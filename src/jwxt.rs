//! Undergraduate timetable from the XJTU dean system.
//! Week dates come from that year's calendar image on the dean's site.
//! Class clocks come from the published 作息时间 table.
//! Timetable, exams, and the calendar page are read through the shared WebVPN session.
//! Nothing here is sent to a model.
use crate::{http, model::*, process, store::Store};
use anyhow::{bail, Context, Result};
use chrono::{Datelike, Duration, NaiveDate, TimeZone, Weekday};
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;

pub const CALENDAR_PAGE: &str = "https://dean.xjtu.edu.cn/xxfw/xl.htm";
pub const TIMETABLE_URL: &str = "https://jwxt.xjtu.edu.cn/jwapp/sys/wdkb/*default/index.do";
/// Undergraduate exam arrangement. Same host and login as the timetable.
const EXAM_PATH: &str = "/jwapp/sys/studentWdksapApp/modules/wdksap/wdksap.do";
const EXAM_ROW_LIMIT: usize = 200;

/// 夏、秋季自 5 月 1 日起，冬、春季自 10 月 1 日起。第 1–10 节是教务处作息表上的时间。
/// 作息表停在第 10 节；第 11 节沿用同样的 10 分钟课间。
const SUMMER: [(u32, u32, u32, u32); 11] = [
    (8, 0, 8, 50),
    (9, 0, 9, 50),
    (10, 10, 11, 0),
    (11, 10, 12, 0),
    (14, 30, 15, 20),
    (15, 30, 16, 20),
    (16, 40, 17, 30),
    (17, 40, 18, 30),
    (19, 40, 20, 30),
    (20, 40, 21, 30),
    (21, 40, 22, 30),
];
const WINTER: [(u32, u32, u32, u32); 11] = [
    (8, 0, 8, 50),
    (9, 0, 9, 50),
    (10, 10, 11, 0),
    (11, 10, 12, 0),
    (14, 0, 14, 50),
    (15, 0, 15, 50),
    (16, 10, 17, 0),
    (17, 10, 18, 0),
    (19, 10, 20, 0),
    (20, 10, 21, 0),
    (21, 10, 22, 0),
];
const WEEKDAY_LABELS: [&str; 7] = [
    "星期一",
    "星期二",
    "星期三",
    "星期四",
    "星期五",
    "星期六",
    "星期日",
];

pub fn timetable_script() -> String {
    let origin = crate::syxt::webvpn_url("https://jwxt.xjtu.edu.cn/")
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_string();
    include_str!("../assets/jwxt_schedule.js").replace("__JWXT_ORIGIN__", &origin)
}

pub fn import(paths: &crate::config::Paths) -> Result<String> {
    let (value, cookie) = read_timetable(paths)?;
    if let Some(error) = crate::browser::snapshot_failure(&value) {
        bail!("{error}");
    }
    if value["login_window_closed"] == true || value["login"] == true || value["ready"] != true {
        bail!("NeedsLogin: 没有读到本研课表。WebVPN 会话还在，教务认证未完成");
    }
    let mut cookie = cookie.context("没有 WebVPN 登录")?;
    let term = value["term"].as_str().unwrap_or("").trim();
    let (year, index) = parse_term(term)?;
    let term_start = value["termStart"].as_str().and_then(parse_term_start);
    let rows = value["rows"].as_array().context("课表没有课程行")?;
    if rows.is_empty() {
        bail!("本学期课表是空的");
    }
    if rows.len() > 300 {
        bail!("课表行数异常");
    }
    let page_url = crate::syxt::webvpn_url(CALENDAR_PAGE)?;
    let page = school_get(&mut cookie, &page_url, 20, 2_000_000)?;
    if page.status != 200 {
        bail!("校历页面无法打开");
    }
    let html = String::from_utf8_lossy(&page.bytes);
    let images = parse_calendar_images(&html, CALENDAR_PAGE);
    let image = calendar_image(&images, &year)?;
    let image_url = crate::syxt::webvpn_url(&image.url)?;
    let picture = school_get(&mut cookie, &image_url, 30, 8_000_000)?;
    if picture.status != 200 || !is_image(&picture.bytes) {
        bail!("校历图片无法下载");
    }
    let words = recognize_calendar(&picture.bytes)?;
    let semesters = teaching_semesters(&words, &year)?;
    let semester = semester_at(&semesters, index)?;
    if let Some(start) = term_start {
        reject_term_start(semester.weeks[0].days[0], start)?;
    }
    let now = chrono::Utc::now().with_timezone(&chrono_tz::Asia::Shanghai);
    let events = meetings_to_events(rows, semester, term, now.naive_local())?;
    let _lock = process::UpdateLock::acquire(&paths.root)?;
    let mut db = Store::open(&paths.db())?;
    db.commit_jwxt(term, &events)?;
    let exams = (|| -> Result<usize> {
        let exams = read_term_exams(&mut cookie, term, now.naive_local())?;
        db.commit_jwxt_exams(term, &exams)?;
        Ok(exams.len())
    })();
    persist_cookie(paths, &cookie);
    let message = format!(
        "{} {} 节课{}",
        term_label(term),
        events.len(),
        exam_clause(exams)
    );
    db.status("jwxt", "Ok", &message)?;
    Ok(message)
}

fn read_timetable(paths: &crate::config::Paths) -> Result<(Value, Option<SchoolCookie>)> {
    if let Some(found) = read_saved_timetable(paths) {
        return Ok((found.0, Some(found.1)));
    }
    let page = crate::syxt::webvpn_url(TIMETABLE_URL)?;
    let mut launch = vec!["--login".into(), "jwxt".into(), page];
    if crate::syxt::credentials_ready(paths) {
        launch.push("autofill".into());
    }
    let bytes = process::bounded(
        &std::env::current_exe()?,
        &launch,
        &paths.root,
        &[],
        Some(timetable_script()),
        std::time::Duration::from_secs(660),
        8 * 1024 * 1024,
    )?;
    let value: Value = serde_json::from_slice(&bytes)?;
    if value["ready"] != true || value["login"] == true {
        return Ok((value, None));
    }
    Ok((value, session_after_browser(paths)))
}

pub const COOKIE_HOST: &str = crate::syxt::COOKIE_HOST;

fn proxied_page(url: &str) -> String {
    crate::syxt::webvpn_url(url).unwrap_or_else(|_| url.to_string())
}

pub fn session_file(paths: &crate::config::Paths) -> std::path::PathBuf {
    paths.profile("jwxt").join("session.protected")
}

enum FetchFail {
    Auth,
    Other,
}

enum SchoolCookie {
    Jar {
        cookies: Vec<crate::syxt::SavedCookie>,
        sealed: String,
    },
    Header {
        header: String,
        sealed: String,
    },
}

impl SchoolCookie {
    fn header_for(&self, url: &str) -> Option<String> {
        match self {
            Self::Jar { cookies, .. } => crate::syxt::cookies_for_url(cookies, url),
            Self::Header { header, .. } if !header.is_empty() => Some(header.clone()),
            Self::Header { .. } => None,
        }
    }

    fn absorb(&mut self, lines: &[String]) {
        match self {
            Self::Jar { cookies, .. } => crate::syxt::absorb_set_cookies(cookies, lines),
            Self::Header { header, .. } => {
                if let Some(updated) = merge_set_cookies(header, lines) {
                    *header = updated;
                }
            }
        }
    }
}

fn load_syxt_cookie(paths: &crate::config::Paths) -> Option<SchoolCookie> {
    let sealed = crate::platform::unseal(&crate::syxt::session_file(paths)).ok()?;
    let cookies = crate::syxt::decode_saved_cookies(&sealed, crate::syxt::COOKIE_HOST);
    if cookies.is_empty() {
        return None;
    }
    let probe = crate::syxt::webvpn_url("https://jwxt.xjtu.edu.cn/").ok()?;
    crate::syxt::cookies_for_url(&cookies, &probe)?;
    Some(SchoolCookie::Jar { cookies, sealed })
}

fn load_jwxt_header(paths: &crate::config::Paths) -> Option<SchoolCookie> {
    let sealed = crate::platform::unseal(&session_file(paths)).ok()?;
    let header = sealed.trim().to_string();
    if header.is_empty() || header.starts_with('{') {
        return None;
    }
    Some(SchoolCookie::Header {
        header: header.clone(),
        sealed: header,
    })
}

fn session_after_browser(paths: &crate::config::Paths) -> Option<SchoolCookie> {
    load_jwxt_header(paths).or_else(|| load_syxt_cookie(paths))
}

#[cfg(test)]
pub(crate) fn timetable_from_saved_session(paths: &crate::config::Paths) -> Option<Value> {
    read_saved_timetable(paths).map(|(value, _)| value)
}

fn read_saved_timetable(paths: &crate::config::Paths) -> Option<(Value, SchoolCookie)> {
    if let Some(mut cookie) = load_syxt_cookie(paths) {
        match fetch_timetable(&mut cookie) {
            Ok(value) => {
                persist_cookie(paths, &cookie);
                return Some((value, cookie));
            }
            Err(FetchFail::Auth) => {}
            Err(FetchFail::Other) => return None,
        }
    }
    let mut cookie = load_jwxt_header(paths)?;
    match fetch_timetable(&mut cookie) {
        Ok(value) => {
            persist_cookie(paths, &cookie);
            Some((value, cookie))
        }
        Err(FetchFail::Auth) => {
            let _ = std::fs::remove_file(session_file(paths));
            None
        }
        Err(FetchFail::Other) => None,
    }
}

fn fetch_timetable(cookie: &mut SchoolCookie) -> Result<Value, FetchFail> {
    let term = post_form(cookie, "/jwapp/sys/wdkb/modules/jshkcb/dqxnxq.do", "")
        .map_err(|_| FetchFail::Other)?;
    let term_body = String::from_utf8_lossy(&term.bytes).into_owned();
    if auth_rejected(term.status, &term_body) {
        return Err(FetchFail::Auth);
    }
    let schedule_term = match current_term(&term_body) {
        Ok(term) => term,
        Err(error) if error.to_string().contains("NeedsLogin") => return Err(FetchFail::Auth),
        Err(_) => return Err(FetchFail::Other),
    };
    let Some((year, semester)) = term_query(&schedule_term) else {
        return Err(FetchFail::Other);
    };
    let schedule = post_form(
        cookie,
        "/jwapp/sys/wdkb/modules/xskcb/xskcb.do",
        &format!("XNXQDM={}", form_escape(&schedule_term)),
    )
    .map_err(|_| FetchFail::Other)?;
    let schedule_body = String::from_utf8_lossy(&schedule.bytes).into_owned();
    if auth_rejected(schedule.status, &schedule_body) {
        return Err(FetchFail::Auth);
    }
    let start = post_form(
        cookie,
        "/jwapp/sys/wdkb/modules/jshkcb/cxjcs.do",
        &format!("XN={}&XQ={}", form_escape(&year), form_escape(&semester)),
    )
    .ok();
    let start_body = start
        .as_ref()
        .filter(|response| {
            !auth_rejected(response.status, &String::from_utf8_lossy(&response.bytes))
        })
        .map(|response| String::from_utf8_lossy(&response.bytes).into_owned());
    let value = match timetable_from_bodies(
        term.status,
        &term_body,
        schedule.status,
        &schedule_body,
        start_body.as_deref(),
    ) {
        Ok(value) => value,
        Err(error) if error.to_string().contains("NeedsLogin") => return Err(FetchFail::Auth),
        Err(_) => return Err(FetchFail::Other),
    };
    let mut lines = term.set_cookies;
    lines.extend(schedule.set_cookies);
    if let Some(start) = start.as_ref().filter(|response| {
        !auth_rejected(response.status, &String::from_utf8_lossy(&response.bytes))
    }) {
        lines.extend(start.set_cookies.clone());
    }
    cookie.absorb(&lines);
    Ok(value)
}

fn persist_cookie(paths: &crate::config::Paths, cookie: &SchoolCookie) {
    match cookie {
        SchoolCookie::Jar { cookies, sealed } => {
            let Some(text) = crate::syxt::encode_saved_cookies(cookies) else {
                return;
            };
            if text != *sealed {
                let _ =
                    crate::platform::seal(crate::syxt::session_file(paths), &text, "Sifmo Syxt");
            }
        }
        SchoolCookie::Header { header, sealed } => {
            if header != sealed && !header.is_empty() {
                let _ = crate::platform::seal(session_file(paths), header, "Sifmo Jwxt");
            }
        }
    }
}

fn school_get(
    cookie: &mut SchoolCookie,
    url: &str,
    timeout: u32,
    limit: usize,
) -> Result<crate::http::Response> {
    let mut current = url.to_string();
    for _ in 0..3 {
        let header = cookie.header_for(&current).context("没有 WebVPN 登录")?;
        let response = http::request_without_redirect(
            "GET",
            &current,
            &[
                (
                    "Accept",
                    "text/html,application/xhtml+xml,image/*,*/*".into(),
                ),
                ("Cookie", header),
            ],
            &[],
            timeout,
            limit,
        )?;
        match crate::syxt::classify_replay(response.status, &response.location) {
            crate::syxt::ReplayHop::Follow(next) => {
                cookie.absorb(&response.set_cookies);
                current = next;
            }
            crate::syxt::ReplayHop::ReadBody => {
                cookie.absorb(&response.set_cookies);
                return Ok(response);
            }
            crate::syxt::ReplayHop::AuthRejected => {
                bail!("NeedsLogin: 校历需要 WebVPN 登录");
            }
            crate::syxt::ReplayHop::Unavailable => bail!("校历页面无法打开"),
        }
    }
    bail!("校历页面无法打开")
}

fn post_form(cookie: &SchoolCookie, path: &str, body: &str) -> Result<crate::http::Response> {
    let url = crate::syxt::webvpn_url(&format!("https://jwxt.xjtu.edu.cn{path}"))?;
    let header = cookie.header_for(&url).context("没有 WebVPN 登录")?;
    http::request_without_redirect(
        "POST",
        &url,
        &[
            (
                "Accept",
                "application/json, text/javascript, */*; q=0.01".into(),
            ),
            (
                "Content-Type",
                "application/x-www-form-urlencoded; charset=UTF-8".into(),
            ),
            ("Cookie", header),
        ],
        body.as_bytes(),
        20,
        2_000_000,
    )
}

pub(crate) fn auth_rejected(status: u32, body: &str) -> bool {
    status == 401 || status == 403 || (300..400).contains(&status) || looks_like_login_page(body)
}

fn looks_like_login_page(body: &str) -> bool {
    let trimmed = body.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('{') || trimmed.starts_with('[') {
        return false;
    }
    let head: String = trimmed.chars().take(1500).collect();
    trimmed.starts_with('<') && (head.contains("登录") || head.contains("统一身份认证"))
}

fn current_term(body: &str) -> Result<String> {
    let value: Value = serde_json::from_str(body).context("课表接口没有返回学期")?;
    let term = value["datas"]["dqxnxq"]["rows"][0]["DM"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if term.is_empty() {
        bail!("NeedsLogin: 没有读到本研课表。请在 WebVPN 的综合教学服务平台登录后再试");
    }
    Ok(term)
}

fn term_query(term: &str) -> Option<(String, String)> {
    let mut parts = term.split('-');
    let start = parts.next()?;
    let end = parts.next()?;
    let semester = parts.next()?;
    if parts.next().is_some() || start.is_empty() || end.is_empty() || semester.is_empty() {
        return None;
    }
    Some((format!("{start}-{end}"), semester.to_string()))
}

fn form_escape(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(crate) fn timetable_from_bodies(
    term_status: u32,
    term_body: &str,
    schedule_status: u32,
    schedule_body: &str,
    start_body: Option<&str>,
) -> Result<Value> {
    if auth_rejected(term_status, term_body) || auth_rejected(schedule_status, schedule_body) {
        bail!("NeedsLogin: 没有读到本研课表。请在综合教学服务平台登录后再试");
    }
    let term = current_term(term_body)?;
    let schedule: Value = serde_json::from_str(schedule_body).context("课表接口没有返回课程")?;
    let source = schedule["datas"]["xskcb"]["rows"]
        .as_array()
        .context("课表接口没有返回课程")?;
    let rows: Vec<Value> = source
        .iter()
        .take(300)
        .map(|row| {
            serde_json::json!({
                "KCM": row["KCM"].as_str().unwrap_or(""),
                "SKZC": match &row["SKZC"] {
                    Value::String(text) => Value::String(text.clone()),
                    Value::Array(items) => Value::Array(items.clone()),
                    _ => Value::String(String::new()),
                },
                "SKXQ": row["SKXQ"].clone(),
                "KSJC": row["KSJC"].clone(),
                "JSJC": row["JSJC"].clone(),
                "JASMC": row["JASMC"].as_str().unwrap_or(""),
                "SKJS": row["SKJS"].as_str().unwrap_or(""),
            })
        })
        .collect();
    let term_start = start_body
        .and_then(|body| serde_json::from_str::<Value>(body).ok())
        .and_then(|value| {
            value["datas"]["cxjcs"]["rows"][0]["XQKSRQ"]
                .as_str()
                .map(str::to_string)
        })
        .unwrap_or_default();
    Ok(serde_json::json!({
        "ready": true,
        "login": false,
        "term": term,
        "termStart": term_start,
        "rows": rows,
    }))
}

/// Fold `Set-Cookie` lines into the sealed header. A line that is not a safe
/// cookie is left out, and the previous value of that name stays.
pub(crate) fn merge_set_cookies(header: &str, lines: &[String]) -> Option<String> {
    let mut pairs = crate::syxt::cookie_pairs(header);
    for line in lines {
        let Some((name, rest)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let value = rest.split(';').next().unwrap_or("").trim();
        if crate::syxt::cookie_header(&[(name.to_string(), value.to_string())]).is_none() {
            continue;
        }
        if let Some(slot) = pairs.iter_mut().find(|(found, _)| found == name) {
            slot.1 = value.to_string();
        } else {
            pairs.push((name.to_string(), value.to_string()));
        }
    }
    crate::syxt::cookie_header(&pairs)
}

pub(crate) fn parse_term(term: &str) -> Result<(String, usize)> {
    let parts: Vec<&str> = term.split('-').collect();
    if parts.len() != 3
        || parts[0].len() != 4
        || parts[1].len() != 4
        || parts
            .iter()
            .any(|part| !part.chars().all(|ch| ch.is_ascii_digit()))
    {
        bail!("学期编号无法识别");
    }
    let index = match parts[2] {
        "1" => 0,
        "2" => 1,
        "3" => 2,
        _ => bail!("学期编号无法识别"),
    };
    let start: i32 = parts[0].parse()?;
    let end: i32 = parts[1].parse()?;
    if end != start + 1 {
        bail!("学期编号无法识别");
    }
    Ok((format!("{start}-{end}"), index))
}

pub(crate) fn term_label(term: &str) -> String {
    let (year, index) = parse_term(term).unwrap_or_else(|_| (term.to_string(), 0));
    let which = ["第一学期", "第二学期", "小学期"];
    format!("{year}学年{}", which.get(index).copied().unwrap_or("学期"))
}

fn parse_term_start(text: &str) -> Option<NaiveDate> {
    let date = text.trim().split([' ', 'T']).next().unwrap_or("");
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

/// The dean's term-start date should be week 1's Monday, or sit in the two days just before 开学.
pub(crate) fn term_start_agrees(monday: NaiveDate, term_start: NaiveDate) -> bool {
    let earliest = monday - Duration::days(2);
    let sunday = monday + Duration::days(6);
    term_start >= earliest && term_start <= sunday
}

pub(crate) fn reject_term_start(monday: NaiveDate, term_start: NaiveDate) -> Result<()> {
    if term_start_agrees(monday, term_start) {
        Ok(())
    } else {
        bail!("校历第 1 周周一是 {monday}，教务学期开始日期是 {term_start}");
    }
}

pub(crate) fn semester_at(semesters: &[Semester], index: usize) -> Result<&Semester> {
    semesters.get(index).with_context(|| {
        if index == 2 {
            "校历图片里没有小学期".to_string()
        } else {
            format!("校历图片里没有第 {} 学期", index + 1)
        }
    })
}

pub(crate) fn summer_timetable(date: NaiveDate) -> bool {
    let month_day = (date.month(), date.day());
    ((5, 1)..(10, 1)).contains(&month_day)
}

pub(crate) fn period_bounds(period: u8, summer: bool) -> Result<(u32, u32, u32, u32)> {
    let table = if summer { &SUMMER } else { &WINTER };
    let index = usize::from(period.checked_sub(1).context("节次超出作息表")?);
    table.get(index).copied().context("节次超出作息表")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CalendarImage {
    pub year: Option<String>,
    pub url: String,
}

pub(crate) fn calendar_image<'a>(
    images: &'a [CalendarImage],
    year: &str,
) -> Result<&'a CalendarImage> {
    images
        .iter()
        .find(|image| image.year.as_deref() == Some(year))
        .with_context(|| format!("教务处校历页没有 {year} 学年的图片"))
}

pub(crate) fn parse_calendar_images(html: &str, page_url: &str) -> Vec<CalendarImage> {
    let anchor = Regex::new(r#"(?is)<a\b([^>]*)>(.*?)</a>"#).expect("anchor");
    let href_re = Regex::new(r#"(?i)href=["']([^"']+)["']"#).expect("href");
    let title_re = Regex::new(r#"(?i)title=["']([^"']*)["']"#).expect("title");
    let image_re = Regex::new(r"(?i)\.(?:jpe?g|png)(?:\?|$)").expect("image");
    let mut images = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for capture in anchor.captures_iter(html) {
        let attributes = capture.get(1).map(|item| item.as_str()).unwrap_or("");
        let inner = capture.get(2).map(|item| item.as_str()).unwrap_or("");
        if !inner.to_ascii_lowercase().contains("<img") {
            continue;
        }
        let Some(href) = href_re.captures(attributes).and_then(|item| item.get(1)) else {
            continue;
        };
        let url = absolute_url(page_url, href.as_str());
        if !image_re.is_match(&url) || !seen.insert(url.clone()) {
            continue;
        }
        let title = title_re
            .captures(attributes)
            .and_then(|item| item.get(1))
            .map(|item| item.as_str())
            .unwrap_or("");
        images.push(CalendarImage {
            year: extract_year(title, &url),
            url,
        });
    }
    infer_years(images)
}

fn extract_year(title: &str, url: &str) -> Option<String> {
    let year = Regex::new(r"(\d{4})-(\d{4})").ok()?;
    let file_name = url
        .split('?')
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or(url);
    let matched = year.captures(title).or_else(|| year.captures(file_name))?;
    Some(format!("{}-{}", &matched[1], &matched[2]))
}

fn shift_year(year: &str, delta: i32) -> Option<String> {
    let (start, end) = year.split_once('-')?;
    Some(format!(
        "{}-{}",
        start.parse::<i32>().ok()? + delta,
        end.parse::<i32>().ok()? + delta
    ))
}

fn infer_years(images: Vec<CalendarImage>) -> Vec<CalendarImage> {
    let mut resolved: Vec<Option<String>> = images.iter().map(|image| image.year.clone()).collect();
    let mut expected = None;
    for year in &mut resolved {
        if year.is_none() {
            *year = expected.clone();
        }
        expected = year.as_deref().and_then(|item| shift_year(item, -1));
    }
    if let Some(first) = resolved.iter().position(|year| year.is_some()) {
        for index in (0..first).rev() {
            resolved[index] = resolved[index + 1]
                .as_deref()
                .and_then(|year| shift_year(year, 1));
        }
    }
    images
        .into_iter()
        .zip(resolved)
        .map(|(image, year)| CalendarImage {
            year,
            url: image.url,
        })
        .collect()
}

fn absolute_url(page: &str, href: &str) -> String {
    let joined = if href.starts_with("http://") || href.starts_with("https://") {
        href.to_string()
    } else {
        url::Url::parse(page)
            .ok()
            .and_then(|base| base.join(href).ok())
            .map(|item| item.to_string())
            .unwrap_or_else(|| href.to_string())
    };
    if let Some(rest) = joined.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        joined
    }
}

fn is_image(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8, 0xFF]) || bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Word {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Word {
    fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TeachingWeek {
    pub days: [NaiveDate; 7],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Semester {
    pub weeks: Vec<TeachingWeek>,
}

pub(crate) fn teaching_semesters(words: &[Word], year: &str) -> Result<Vec<Semester>> {
    let (start_year, end_year) = year
        .split_once('-')
        .and_then(|(start, end)| Some((start.parse::<i32>().ok()?, end.parse::<i32>().ok()?)))
        .context("学年无法识别")?;
    if end_year != start_year + 1 {
        bail!("学年无法识别");
    }
    let mut owned = words.to_vec();
    for word in &mut owned {
        if word.text.trim() == "巧" {
            word.text = "15".to_string();
        }
    }
    let words = normalize_ocr_words(&owned);
    let words = explode_number_runs(&words);
    confirm_printed_year(&words, year)?;
    let weekday_y = weekday_rows(&words)?;
    let pitch = row_pitch(&weekday_y)?;
    let week_y = week_row_y(&words, weekday_y[6], pitch)?;
    let months = month_headers(&words, weekday_y[0], pitch, start_year)?;
    let columns = week_columns(&words, week_y, pitch)?;
    let mut semesters = Vec::new();
    for group in split_semesters(&columns) {
        match build_semester(&words, &group, &weekday_y, pitch, week_y, &months) {
            Ok(semester) => semesters.push(semester),
            Err(error) => {
                // The two long terms are enough. A later short run that does not
                // chain, such as a misread 小学期 Sunday, is left unread.
                if semesters.len() < 2 {
                    return Err(error);
                }
                break;
            }
        }
    }
    if semesters.is_empty() {
        bail!("校历图片没有读出教学周");
    }
    Ok(semesters)
}

fn normalize_ocr_words(words: &[Word]) -> Vec<Word> {
    let mut ordered = words.to_vec();
    ordered.sort_by_key(|word| word.center().1);
    let mut rows: Vec<Vec<Word>> = Vec::new();
    for word in ordered {
        let same_row = rows.last().is_some_and(|row| {
            let anchor = row[0].center().1;
            (word.center().1 - anchor).abs() <= word.h.max(row[0].h).max(8)
        });
        if same_row {
            rows.last_mut().unwrap().push(word);
        } else {
            rows.push(vec![word]);
        }
    }
    let mut joined = Vec::new();
    for mut row in rows {
        row.sort_by_key(|word| word.x);
        let mut kept: Vec<Word> = Vec::new();
        for word in row {
            if let Some(last) = kept.last_mut() {
                if let Some(text) = join_ocr_pair(last, &word) {
                    let right = word.x + word.w;
                    last.w = (right - last.x).max(1);
                    last.h = last.h.max(word.h);
                    last.y = last.y.min(word.y);
                    last.text = text;
                    continue;
                }
            }
            kept.push(word);
        }
        joined.extend(kept);
    }
    joined
}

fn join_ocr_pair(left: &Word, right: &Word) -> Option<String> {
    let gap = right.x - (left.x + left.w);
    let height = left.h.max(right.h).max(1);
    if (left.center().1 - right.center().1).abs() > height {
        return None;
    }
    let tight = (-height / 2..=height).contains(&gap);
    // 周 and 次 are often a fraction of a glyph farther apart than two strokes of 星期.
    let caption = (-height / 2..=height + height / 2).contains(&gap);
    let digits = |text: &str| text.chars().all(|ch| ch.is_ascii_digit()) && !text.is_empty();
    let narrow = |word: &Word| word.w * 2 <= word.h.max(1) * 3;
    if digits(&left.text) && digits(&right.text) {
        if !tight {
            return None;
        }
        if left.text.len() == 1 && right.text.len() == 1 && narrow(left) && narrow(right) {
            let text = format!("{}{}", left.text, right.text);
            return text
                .parse::<u8>()
                .ok()
                .filter(|number| (1..=31).contains(number))
                .map(|_| text);
        }
        return None;
    }
    if digits(&left.text) && right.text.trim() == "月" {
        if !caption {
            return None;
        }
        return left
            .text
            .parse::<u8>()
            .ok()
            .filter(|month| (1..=12).contains(month))
            .map(|_| format!("{}月", left.text));
    }
    if !digits(&left.text) && !digits(&right.text) && caption {
        return Some(format!("{}{}", left.text, right.text));
    }
    None
}

fn explode_number_runs(words: &[Word]) -> Vec<Word> {
    let mut exploded = Vec::new();
    for word in words {
        let parts: Vec<&str> = word.text.split_whitespace().collect();
        if parts.len() > 1
            && parts.iter().all(|part| {
                part.parse::<u8>()
                    .ok()
                    .is_some_and(|n| (1..=31).contains(&n))
            })
        {
            let width = (word.w / parts.len() as i32).max(1);
            for (index, part) in parts.iter().enumerate() {
                exploded.push(Word {
                    text: (*part).to_string(),
                    x: word.x + width * index as i32,
                    y: word.y,
                    w: width,
                    h: word.h,
                });
            }
        } else {
            exploded.push(word.clone());
        }
    }
    exploded
}

fn confirm_printed_year(words: &[Word], year: &str) -> Result<()> {
    let year_re = Regex::new(r"(\d{4})\s*[-–]\s*(\d{4})").expect("year");
    for word in words {
        if let Some(matched) = year_re.captures(&word.text) {
            let printed = format!("{}-{}", &matched[1], &matched[2]);
            if printed != year {
                bail!("校历图片是 {printed} 学年，课表学期是 {year}");
            }
            return Ok(());
        }
    }
    Ok(())
}

fn weekday_rows(words: &[Word]) -> Result<[i32; 7]> {
    let day_marks = ["一", "二", "三", "四", "五", "六", "日"];
    let month_row = |word: &Word| {
        words.iter().any(|other| {
            (other.center().1 - word.center().1).abs() <= word.h.max(other.h).max(8)
                && (other.text.ends_with('月') || other.text == "月")
        })
    };
    let mut found = [None; 7];
    for (index, label) in WEEKDAY_LABELS.iter().enumerate() {
        let exact = words
            .iter()
            .filter(|word| word.text.contains(label) && !month_row(word))
            .min_by_key(|word| word.x);
        let repaired = exact.or_else(|| {
            words
                .iter()
                .filter(|word| {
                    word.text.contains('星')
                        && word.text.contains(day_marks[index])
                        && !month_row(word)
                })
                .min_by_key(|word| word.x)
        });
        found[index] = repaired.map(|word| word.center().1);
    }
    let known: Vec<(usize, i32)> = found
        .iter()
        .enumerate()
        .filter_map(|(index, y)| y.map(|y| (index, y)))
        .collect();
    if known.is_empty() {
        bail!("校历图片没有星期一");
    }
    let mut steps = Vec::new();
    for pair in known.windows(2) {
        let rows = pair[1].0 - pair[0].0;
        if rows > 0 {
            steps.push((pair[1].1 - pair[0].1) / rows as i32);
        }
    }
    let pitch = if steps.is_empty() {
        0
    } else {
        steps.sort_unstable();
        steps[steps.len() / 2]
    };
    let monday = found[0].or_else(|| {
        (pitch >= 8).then(|| {
            let (index, y) = known[0];
            y - index as i32 * pitch
        })
    });
    let Some(monday) = monday else {
        bail!("校历图片没有星期一");
    };
    if found.iter().any(|row| row.is_none()) && pitch < 8 {
        let missing = found.iter().position(|row| row.is_none()).unwrap_or(0);
        bail!("校历图片没有{}", WEEKDAY_LABELS[missing]);
    }
    let mut rows = [0; 7];
    for index in 0..7 {
        rows[index] = found[index].unwrap_or(monday + index as i32 * pitch);
    }
    if !rows.windows(2).all(|pair| pair[1] > pair[0]) {
        bail!("校历星期行顺序无法识别");
    }
    Ok(rows)
}

fn row_pitch(rows: &[i32; 7]) -> Result<i32> {
    let mut gaps: Vec<i32> = rows.windows(2).map(|pair| pair[1] - pair[0]).collect();
    gaps.sort_unstable();
    let pitch = gaps[gaps.len() / 2];
    if pitch < 8 {
        bail!("校历行距无法识别");
    }
    Ok(pitch)
}

fn week_row_y(words: &[Word], sunday_y: i32, pitch: i32) -> Result<i32> {
    let below = |y: i32| y > sunday_y && y - sunday_y < pitch * 4;
    if let Some(y) = words
        .iter()
        .filter(|word| word.text.contains("周次"))
        .map(|word| word.center().1)
        .filter(|y| below(*y))
        .min()
    {
        return Ok(y);
    }
    words
        .iter()
        .filter(|word| word.text.contains('周') && !word.text.contains('星'))
        .filter_map(|zhou| {
            let zy = zhou.center().1;
            let close = words.iter().any(|ci| {
                ci.text.contains('次')
                    && (ci.center().1 - zy).abs() <= pitch / 2
                    && ci.x + ci.w >= zhou.x
                    && ci.x - (zhou.x + zhou.w) < zhou.h.max(1) * 3
            });
            close.then_some(zy)
        })
        .filter(|y| below(*y))
        .min()
        .or_else(|| week_number_row(words, sunday_y, pitch))
        .context("校历图片没有周次行")
}

fn week_number_row(words: &[Word], sunday_y: i32, pitch: i32) -> Option<i32> {
    let mut numbers: Vec<(i32, i32)> = words
        .iter()
        .filter_map(|word| {
            let (x, y) = word.center();
            if y <= sunday_y || y - sunday_y >= pitch * 4 {
                return None;
            }
            let week = word.text.trim().parse::<u8>().ok()?;
            (1..=24).contains(&week).then_some((y, x))
        })
        .collect();
    numbers.sort_by_key(|(y, _)| *y);
    let mut best: Vec<(i32, i32)> = Vec::new();
    let mut group = Vec::new();
    for number in numbers {
        if group.last().is_some_and(|(y, _)| number.0 - y > pitch / 2) {
            if group.len() > best.len() {
                best = std::mem::take(&mut group);
            } else {
                group.clear();
            }
        }
        group.push(number);
    }
    if group.len() > best.len() {
        best = group;
    }
    if best.len() < 8 {
        return None;
    }
    best.sort_by_key(|(y, _)| *y);
    Some(best[best.len() / 2].0)
}

fn month_headers(
    words: &[Word],
    monday_y: i32,
    pitch: i32,
    start_year: i32,
) -> Result<Vec<(i32, u32, i32)>> {
    let month_re = Regex::new(r"^(\d{1,2})月$").expect("month");
    let mut headers = Vec::new();
    let mut index = 0;
    while index < words.len() {
        let word = &words[index];
        let (cx, cy) = word.center();
        if cy < monday_y - pitch / 5 && cy > monday_y - pitch * 6 {
            if let Some(matched) = month_re.captures(word.text.trim()) {
                headers.push((cx, matched[1].parse::<u32>().unwrap_or(0), cy));
            } else if let Ok(month) = word.text.trim().parse::<u32>() {
                if (1..=12).contains(&month) {
                    if let Some(next) = words.get(index + 1) {
                        if next.text.trim() == "月"
                            && (next.center().1 - cy).abs() <= pitch / 2
                            && next.x >= word.x
                        {
                            headers.push(((cx + next.center().0) / 2, month, cy));
                            index += 1;
                        }
                    }
                }
            }
        }
        index += 1;
    }
    headers.retain(|(_, month, _)| (1..=12).contains(month));
    headers.sort_by_key(|header| header.0);
    if headers.is_empty() {
        bail!("校历图片没有月份");
    }
    let mut year = start_year;
    let mut previous = 0;
    let mut dated = Vec::new();
    for (x, month, _) in headers {
        if previous > 0 && month < previous {
            year += 1;
        }
        previous = month;
        dated.push((x, month, year));
    }
    Ok(dated)
}

fn week_columns(words: &[Word], week_y: i32, pitch: i32) -> Result<Vec<(u8, i32)>> {
    let mut columns: Vec<(u8, i32)> = words
        .iter()
        .filter_map(|word| {
            let (x, y) = word.center();
            if (y - week_y).abs() > pitch * 3 / 5 {
                return None;
            }
            let week = week_token(&word.text)?;
            Some((week, x))
        })
        .collect();
    columns.sort_by_key(|(_, x)| *x);
    let mut merged: Vec<(u8, i32)> = Vec::new();
    for column in columns {
        if let Some(previous) = merged.last() {
            if column.1 - previous.1 < 8 {
                continue;
            }
        }
        merged.push(column);
    }
    if merged.len() < 4 {
        bail!("校历图片没有读出教学周");
    }
    Ok(merged)
}

fn split_semesters(columns: &[(u8, i32)]) -> Vec<Vec<(u8, i32)>> {
    let mut gaps: Vec<i32> = columns
        .windows(2)
        .map(|pair| pair[1].1 - pair[0].1)
        .filter(|gap| *gap > 0)
        .collect();
    gaps.sort_unstable();
    let pitch = gaps.get(gaps.len() / 2).copied().unwrap_or(40).max(8);
    let mut groups = Vec::new();
    let mut current: Vec<(u8, i32)> = Vec::new();
    for (index, column) in columns.iter().enumerate() {
        if let Some(previous) = current.last().copied() {
            let gap = column.1 - previous.1;
            let follows = columns.get(index + 1).copied();
            let repaired = follows.is_some_and(|(number, x)| {
                number == previous.0.saturating_add(2)
                    && x - column.1 < pitch * 2
                    && gap < pitch * 2
                    && column.0 != previous.0.saturating_add(1)
            });
            let restart = column.0 == 1
                && follows.is_some_and(|(number, _)| number == 2)
                && columns
                    .get(index + 2)
                    .is_some_and(|(number, _)| *number == 3);
            if repaired {
                current.push((previous.0.saturating_add(1), column.1));
                continue;
            }
            if restart || (column.0 < previous.0 && gap > pitch / 2) {
                groups.push(std::mem::take(&mut current));
            }
        }
        current.push(*column);
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups.retain(|group| {
        group.len() >= 4 && group[0].0 == 1 && group.iter().all(|(week, _)| *week <= 24)
    });
    // 寒假 is numbered too, and it sits between the two long terms.
    if groups.len() >= 3 {
        let mut kept = Vec::new();
        for (index, group) in groups.iter().enumerate() {
            let break_weeks = index > 0
                && index + 1 < groups.len()
                && group.len() < 12
                && groups[index - 1].len() >= 12
                && groups[index + 1].len() >= 12;
            if !break_weeks {
                kept.push(group.clone());
            }
        }
        groups = kept;
    }
    groups
}

fn week_token(text: &str) -> Option<u8> {
    match text.trim() {
        "ll" | "II" | "Il" | "lI" => Some(11),
        text => text.parse().ok(),
    }
    .filter(|week| (1..=24).contains(week))
}

fn build_semester(
    words: &[Word],
    columns: &[(u8, i32)],
    weekday_y: &[i32; 7],
    pitch: i32,
    week_y: i32,
    months: &[(i32, u32, i32)],
) -> Result<Semester> {
    let gaps: Vec<i32> = columns
        .windows(2)
        .map(|pair| pair[1].1 - pair[0].1)
        .filter(|gap| *gap > 0)
        .collect();
    let mut sorted = gaps.clone();
    sorted.sort_unstable();
    let column_pitch = sorted.get(sorted.len() / 2).copied().unwrap_or(pitch);
    if columns
        .iter()
        .enumerate()
        .any(|(index, column)| column.0 as usize != index + 1)
    {
        bail!("校历周次不是从第 1 周连续排下来的");
    }
    let mut weeks = Vec::new();
    for column in columns {
        let mut days = [None; 7];
        let mut blocked = [false; 7];
        for word in words {
            let Some(day) = word
                .text
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|day| (1..=31).contains(day))
            else {
                continue;
            };
            let (x, y) = word.center();
            if y >= week_y - pitch / 3 {
                continue;
            }
            let row = nearest(weekday_y, y);
            if (weekday_y[row] - y).abs() > pitch * 2 / 5 {
                continue;
            }
            if (x - column.1).abs() > column_pitch * 11 / 20 {
                continue;
            }
            let Some(date) = date_for_cell(x, day, row, months) else {
                continue;
            };
            if blocked[row] {
                continue;
            }
            if days[row].is_some_and(|existing| existing != date) {
                // Two readings in one cell. Drop both and let the other days
                // of this week decide, instead of failing on the first slip.
                days[row] = None;
                blocked[row] = true;
                continue;
            }
            days[row] = Some(date);
        }
        let dated = if let Some(dated) = agreed_week(&days) {
            dated
        } else {
            let mut dated = [NaiveDate::from_ymd_opt(1970, 1, 1).expect("epoch"); 7];
            for (row, day) in days.iter().enumerate() {
                dated[row] = day.with_context(|| {
                    format!("校历第 {} 周{}没有读出日期", column.0, WEEKDAY_LABELS[row])
                })?;
            }
            let monday = dated[0];
            for (offset, date) in dated.iter().enumerate() {
                if *date != monday + Duration::days(offset as i64) {
                    bail!("校历第 {} 周的日期不连续", column.0);
                }
            }
            dated
        };
        weeks.push(TeachingWeek { days: dated });
    }
    for pair in weeks.windows(2) {
        if pair[1].days[0] != pair[0].days[0] + Duration::days(7) {
            bail!("校历相邻教学周不是相差 7 天");
        }
    }
    Ok(Semester { weeks })
}

/// A week is kept when five of its seven dates name the same Monday and the
/// next candidate is at least two votes behind. The empty cells are that
/// Monday plus the weekday offset. A split vote writes nothing for the week.
fn agreed_week(days: &[Option<NaiveDate>; 7]) -> Option<[NaiveDate; 7]> {
    let mut votes: Vec<(NaiveDate, u8)> = Vec::new();
    for (row, day) in days.iter().enumerate() {
        let Some(date) = *day else {
            continue;
        };
        let Some(monday) = date.checked_sub_signed(Duration::days(row as i64)) else {
            continue;
        };
        if let Some(slot) = votes.iter_mut().find(|(found, _)| *found == monday) {
            slot.1 = slot.1.saturating_add(1);
        } else {
            votes.push((monday, 1));
        }
    }
    votes.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let (monday, count) = votes.first().copied()?;
    let runner = votes.get(1).map(|(_, count)| *count).unwrap_or(0);
    if count < 5 || count < runner.saturating_add(2) {
        return None;
    }
    let mut dated = [monday; 7];
    for (offset, day) in dated.iter_mut().enumerate() {
        *day = monday + Duration::days(offset as i64);
    }
    Some(dated)
}

fn nearest(rows: &[i32; 7], y: i32) -> usize {
    rows.iter()
        .enumerate()
        .min_by_key(|(_, row)| (*row - y).abs())
        .map(|(index, _)| index)
        .unwrap_or(0)
}

fn date_for_cell(x: i32, day: u8, row: usize, months: &[(i32, u32, i32)]) -> Option<NaiveDate> {
    let wanted = WEEKDAY_LABELS_WEEKDAY[row];
    let mut candidates: Vec<(i32, NaiveDate)> = months
        .iter()
        .filter_map(|(month_x, month, year)| {
            let date = NaiveDate::from_ymd_opt(*year, *month, u32::from(day))?;
            (date.weekday() == wanted).then_some(((month_x - x).abs(), date))
        })
        .collect();
    candidates.sort_by_key(|(distance, _)| *distance);
    candidates.first().map(|(_, date)| *date)
}

const WEEKDAY_LABELS_WEEKDAY: [Weekday; 7] = [
    Weekday::Mon,
    Weekday::Tue,
    Weekday::Wed,
    Weekday::Thu,
    Weekday::Fri,
    Weekday::Sat,
    Weekday::Sun,
];

pub(crate) fn meetings_to_events(
    rows: &[Value],
    semester: &Semester,
    term: &str,
    now: chrono::NaiveDateTime,
) -> Result<Vec<Event>> {
    let mut events = BTreeMap::new();
    for row in rows {
        let name = row["KCM"].as_str().unwrap_or("").trim();
        if name.is_empty() || name.len() > 1000 {
            bail!("课表里有一节课没有课程名");
        }
        let day = json_u8(&row["SKXQ"])
            .filter(|day| (1..=7).contains(day))
            .context("上课星期无法识别")?;
        let start_period = json_u8(&row["KSJC"]).context("开始节次无法识别")?;
        let end_period = json_u8(&row["JSJC"]).context("结束节次无法识别")?;
        if end_period < start_period {
            bail!("{name} 的结束节次早于开始节次");
        }
        let place = clip(&row["JASMC"]);
        let teacher = clip(&row["SKJS"]);
        for week in week_numbers(&row["SKZC"])? {
            let teaching = semester
                .weeks
                .get(week as usize - 1)
                .with_context(|| format!("{name} 的第 {week} 周不在校历上"))?;
            let date = teaching.days[day as usize - 1];
            let summer = summer_timetable(date);
            let (sh, sm, _, _) = period_bounds(start_period, summer)?;
            let (_, _, eh, em) = period_bounds(end_period, summer)?;
            let start = shanghai(date, sh, sm);
            let end = shanghai(date, eh, em);
            let ended = shanghai_stamp(&end)? < shanghai_now_stamp(now);
            let id = format!(
                "jwxt:{term}:{}",
                &hash(format!(
                    "{name}\u{1}{day}\u{1}{start_period}\u{1}{end_period}\u{1}{week}"
                ))[..16]
            );
            let event = Event {
                id,
                title: name.to_string(),
                category: Category::Course,
                start: Some(start),
                end: Some(end),
                deadline: None,
                quota_window_minutes: None,
                timezone: default_zone(),
                status: if ended { "completed" } else { "active" }.into(),
                uncertain: false,
                notes: meeting_note(term, week, &place, &teacher),
                source_ids: vec![format!("jwxt:{term}")],
                source_url: proxied_page(TIMETABLE_URL),
                manually_edited: false,
            };
            event.validate()?;
            events.entry(event.id.clone()).or_insert(event);
        }
    }
    if events.is_empty() {
        bail!("课表没有标出上课周");
    }
    Ok(events.into_values().collect())
}

fn exam_clause(result: Result<usize>) -> String {
    match result {
        Ok(0) => "，本学期没有已排考试".into(),
        Ok(count) => format!("，考试 {count} 场"),
        Err(error) => {
            let text: String = error.to_string().chars().take(80).collect();
            format!("，考试安排未写入：{text}")
        }
    }
}

fn read_term_exams(
    cookie: &mut SchoolCookie,
    term: &str,
    now: chrono::NaiveDateTime,
) -> Result<Vec<Event>> {
    let response = post_form(
        cookie,
        EXAM_PATH,
        &format!("XNXQDM={}&%2Aorder=-KSRQ%2C-KSSJMS", form_escape(term)),
    )?;
    let body = String::from_utf8_lossy(&response.bytes).into_owned();
    if auth_rejected(response.status, &body) {
        bail!("NeedsLogin: 没有读到考试安排");
    }
    cookie.absorb(&response.set_cookies);
    exams_from_body(response.status, &body, term, now)
}

/// Keep a row only when the school returned both a same-day clock span and a room.
/// A missing clock, a 待定 row, or an empty room is left out. Nothing here is guessed.
pub(crate) fn exams_from_body(
    status: u32,
    body: &str,
    term: &str,
    now: chrono::NaiveDateTime,
) -> Result<Vec<Event>> {
    if auth_rejected(status, body) {
        bail!("NeedsLogin: 没有读到考试安排");
    }
    if status != 200 {
        bail!("考试安排没有返回");
    }
    let value: Value = serde_json::from_str(body).context("考试安排没有返回")?;
    let rows = value["datas"]["wdksap"]["rows"]
        .as_array()
        .context("考试安排没有返回")?;
    if rows.len() > EXAM_ROW_LIMIT {
        bail!("考试安排行数异常");
    }
    let mut events = BTreeMap::new();
    for row in rows {
        let Some(event) = exam_event(row, term, now)? else {
            continue;
        };
        events.entry(event.id.clone()).or_insert(event);
    }
    Ok(events.into_values().collect())
}

fn exam_event(row: &Value, term: &str, now: chrono::NaiveDateTime) -> Result<Option<Event>> {
    if let Some(row_term) = row["XNXQDM"].as_str().map(str::trim) {
        if !row_term.is_empty() && row_term != term {
            return Ok(None);
        }
    }
    let name = row["KCM"].as_str().unwrap_or("").trim();
    if name.is_empty() || name.chars().count() > 200 {
        return Ok(None);
    }
    let Some(place) = published_place(&row["JASMC"]) else {
        return Ok(None);
    };
    let Some((date, sh, sm, eh, em)) = parse_exam_clock(row["KSSJMS"].as_str().unwrap_or(""))
    else {
        return Ok(None);
    };
    let start = shanghai(date, sh, sm);
    let end = shanghai(date, eh, em);
    let ended = shanghai_stamp(&end)? < shanghai_now_stamp(now);
    let id = format!(
        "jwxt-exam:{term}:{}",
        &hash(format!(
            "{name}\u{1}{}\u{1}{}\u{1}{place}",
            start.value, end.value
        ))[..16]
    );
    let event = Event {
        id,
        title: exam_title(name, &place),
        category: Category::Exam,
        start: Some(start),
        end: Some(end),
        deadline: None,
        quota_window_minutes: None,
        timezone: default_zone(),
        status: if ended { "completed" } else { "active" }.into(),
        uncertain: false,
        notes: place,
        source_ids: vec![format!("jwxt-exam:{term}")],
        source_url: proxied_page(&format!("https://jwxt.xjtu.edu.cn{EXAM_PATH}")),
        manually_edited: false,
    };
    event.validate()?;
    Ok(Some(event))
}

fn exam_title(name: &str, place: &str) -> String {
    let name = if name.ends_with("考试") {
        name.to_string()
    } else {
        format!("{name}考试")
    };
    format!("{name} · {place}")
}

fn published_place(value: &Value) -> Option<String> {
    let place = clip(value);
    if place.is_empty() || missing_place(&place) {
        None
    } else {
        Some(place)
    }
}

fn missing_place(place: &str) -> bool {
    matches!(
        place,
        "待定" | "未安排" | "暂无" | "无" | "-" | "—" | "－" | "TBD" | "tbd" | "null" | "NULL"
    )
}

/// `KSSJMS` is one calendar day and two clocks, for example `2026-12-20 14:00-16:00`.
/// A parenthetical note may follow. Any other shape, including 待定, is not a time.
fn parse_exam_clock(raw: &str) -> Option<(NaiveDate, u32, u32, u32, u32)> {
    let text = normalize_exam_text(raw);
    let mut rest = text.trim();
    let date = take_date(&mut rest)?;
    rest = rest.trim_start();
    let (sh, sm) = take_clock(&mut rest)?;
    rest = rest.trim_start();
    let mut chars = rest.chars();
    if chars.next() != Some('-') {
        return None;
    }
    rest = chars.as_str().trim_start();
    let (eh, em) = take_clock(&mut rest)?;
    rest = rest.trim_start();
    if let Some(stripped) = rest.strip_prefix('(') {
        let end = stripped.find(')')?;
        rest = stripped[end + 1..].trim_start();
    }
    if !rest.is_empty() || (eh, em) <= (sh, sm) {
        return None;
    }
    Some((date, sh, sm, eh, em))
}

fn normalize_exam_text(raw: &str) -> String {
    raw.chars()
        .map(|ch| match ch {
            '０'..='９' => {
                char::from_u32(u32::from('0') + (u32::from(ch) - u32::from('０'))).unwrap()
            }
            '：' => ':',
            '－' | '—' | '–' | '~' | '～' | '至' => '-',
            '（' => '(',
            '）' => ')',
            '　' => ' ',
            other => other,
        })
        .collect()
}

fn take_date(rest: &mut &str) -> Option<NaiveDate> {
    let (year, cursor) = take_digits(rest, 4)?;
    let cursor = cursor.strip_prefix('-')?;
    let (month, cursor) = take_digits(cursor, 2)?;
    let cursor = cursor.strip_prefix('-')?;
    let (day, cursor) = take_digits(cursor, 2)?;
    *rest = cursor;
    NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)
}

fn take_clock(rest: &mut &str) -> Option<(u32, u32)> {
    let (hour, cursor) = take_digits_n(rest, 1, 2)?;
    let cursor = cursor.strip_prefix(':')?.trim_start();
    let (minute, cursor) = take_digits(cursor, 2)?;
    if hour > 23 || minute > 59 {
        return None;
    }
    *rest = cursor;
    Some((hour, minute))
}

fn take_digits(rest: &str, width: usize) -> Option<(u32, &str)> {
    take_digits_n(rest, width, width)
}

fn take_digits_n(rest: &str, min: usize, max: usize) -> Option<(u32, &str)> {
    let count = rest
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .take(max)
        .count();
    if count < min {
        return None;
    }
    let (digits, after) = rest.split_at(count);
    Some((digits.parse().ok()?, after))
}

fn meeting_note(term: &str, week: u8, place: &str, teacher: &str) -> String {
    let mut note = format!("{}第{week}周", term_label(term));
    if !place.is_empty() {
        note.push_str(" · ");
        note.push_str(place);
    }
    if !teacher.is_empty() {
        note.push_str(" · ");
        note.push_str(teacher);
    }
    note
}

fn clip(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or("")
        .trim()
        .chars()
        .take(80)
        .collect()
}

fn json_u8(value: &Value) -> Option<u8> {
    value
        .as_u64()
        .and_then(|number| u8::try_from(number).ok())
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

fn week_numbers(value: &Value) -> Result<Vec<u8>> {
    let mut weeks = Vec::new();
    match value {
        Value::String(text) => {
            if text.is_empty() || !text.chars().all(|ch| ch == '0' || ch == '1') {
                bail!("上课周格式无法识别");
            }
            for (index, ch) in text.chars().enumerate() {
                if ch == '1' {
                    let week = u8::try_from(index + 1)
                        .ok()
                        .filter(|week| (1..=24).contains(week));
                    let Some(week) = week else {
                        bail!("上课周超出校历");
                    };
                    weeks.push(week);
                }
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                let mark = json_u8(item).context("上课周格式无法识别")?;
                if mark == 1 {
                    let week = u8::try_from(index + 1)
                        .ok()
                        .filter(|week| (1..=24).contains(week));
                    let Some(week) = week else {
                        bail!("上课周超出校历");
                    };
                    weeks.push(week);
                } else if mark != 0 {
                    bail!("上课周格式无法识别");
                }
            }
        }
        _ => bail!("上课周格式无法识别"),
    }
    Ok(weeks)
}

fn shanghai(date: NaiveDate, hour: u32, minute: u32) -> Moment {
    let local = date.and_hms_opt(hour, minute, 0).expect("clock");
    let zoned = chrono_tz::Asia::Shanghai
        .from_local_datetime(&local)
        .single()
        .expect("shanghai");
    Moment {
        value: zoned.to_rfc3339(),
        date_only: false,
    }
}

fn shanghai_stamp(moment: &Moment) -> Result<i64> {
    moment.timestamp(chrono_tz::Asia::Shanghai)
}

fn shanghai_now_stamp(now: chrono::NaiveDateTime) -> i64 {
    chrono_tz::Asia::Shanghai
        .from_local_datetime(&now)
        .single()
        .map(|value| value.timestamp())
        .unwrap_or(i64::MAX)
}

fn recognize_calendar(bytes: &[u8]) -> Result<Vec<Word>> {
    unsafe { recognize_calendar_ocr(bytes) }
}

unsafe fn recognize_calendar_ocr(bytes: &[u8]) -> Result<Vec<Word>> {
    use windows::{
        core::HSTRING,
        Globalization::Language,
        Graphics::Imaging::{
            BitmapAlphaMode, BitmapBounds, BitmapDecoder, BitmapPixelFormat, BitmapTransform,
            ColorManagementMode, ExifOrientationMode,
        },
        Media::Ocr::OcrEngine,
        Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
        Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED},
    };
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream.GetOutputStreamAt(0)?)?;
    writer.WriteBytes(bytes)?;
    wait_async(writer.StoreAsync()?, "校历图片无法写入")?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    let decoder = wait_async(BitmapDecoder::CreateAsync(&stream)?, "校历图片无法打开")?;
    let width = decoder.PixelWidth()?;
    let height = decoder.PixelHeight()?;
    let language = Language::CreateLanguage(&HSTRING::from("zh-Hans"))?;
    let engine = if OcrEngine::IsLanguageSupported(&language)? {
        OcrEngine::TryCreateFromLanguage(&language)
    } else {
        OcrEngine::TryCreateFromUserProfileLanguages()
    }
    .context("本机没有可用的文字识别")?;
    // Shrinking the poster fuses adjacent day cells. Small scans are enlarged;
    // large ones are tiled at their own resolution. Holiday circles change color
    // every year, so only pixels darker than the paper are kept.
    let engine_limit = OcrEngine::MaxImageDimension()?.clamp(512, 4096);
    // Holiday circles change color every year. Row pitch does not, so each text
    // row is read as its own strip instead of keying a single year's hue.
    let full = BitmapTransform::new()?;
    full.SetBounds(BitmapBounds {
        X: 0,
        Y: 0,
        Width: width,
        Height: height,
    })?;
    let bitmap = wait_async(
        decoder.GetSoftwareBitmapTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &full,
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?,
        "校历图片无法打开",
    )?;
    let (ink, dark) = row_density(&bitmap)?;
    drop(bitmap);
    let mut words = Vec::new();
    if let Some(strips) = row_strips(&ink, &dark) {
        for (top, strip_height) in strips {
            let (scale, source_limit) = strip_scale(strip_height, engine_limit);
            if let Ok(found) = ocr_region(
                &decoder,
                &engine,
                width,
                top,
                strip_height,
                scale,
                source_limit,
            ) {
                add_missing(&mut words, found);
            }
        }
    }
    if words.len() < 20 {
        let scale = poster_scale(width, height);
        let source_limit = (OCR_TILE / scale).clamp(240, engine_limit);
        words = ocr_region(&decoder, &engine, width, 0, height, scale, source_limit)?;
    }
    if words.is_empty() {
        bail!("校历图片没有识别出文字");
    }
    Ok(words)
}

unsafe fn ocr_region(
    decoder: &windows::Graphics::Imaging::BitmapDecoder,
    engine: &windows::Media::Ocr::OcrEngine,
    width: u32,
    origin_y: u32,
    region_height: u32,
    scale: u32,
    source_limit: u32,
) -> Result<Vec<Word>> {
    use windows::Graphics::Imaging::{
        BitmapAlphaMode, BitmapBounds, BitmapPixelFormat, BitmapTransform, ColorManagementMode,
        ExifOrientationMode, SoftwareBitmap,
    };
    let mut words = Vec::new();
    for (left, top, tile_w, tile_h, own_x0, own_x1, own_y0, own_y1) in
        ocr_tiles(width, region_height, source_limit)
    {
        let transform = BitmapTransform::new()?;
        transform.SetBounds(BitmapBounds {
            X: left,
            Y: origin_y.saturating_add(top),
            Width: tile_w,
            Height: tile_h,
        })?;
        let decoded = wait_async(
            decoder.GetSoftwareBitmapTransformedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
                &transform,
                ExifOrientationMode::IgnoreExifOrientation,
                ColorManagementMode::DoNotColorManage,
            )?,
            "校历图片无法裁剪",
        )?;
        let color_native = SoftwareBitmap::Convert(&decoded, BitmapPixelFormat::Bgra8)?;
        let ink_native = SoftwareBitmap::Convert(&decoded, BitmapPixelFormat::Bgra8)?;
        keep_dark_ink(&ink_native)?;
        let color_bitmap = if scale > 1 {
            enlarge_nearest(&color_native, scale)?
        } else {
            color_native
        };
        let ink_bitmap = if scale > 1 {
            enlarge_nearest(&ink_native, scale)?
        } else {
            ink_native
        };
        let ink_words = read_tile_words(
            engine,
            &ink_bitmap,
            left,
            origin_y.saturating_add(top),
            scale,
            own_x0,
            own_x1,
            own_y0 + origin_y as i32,
            own_y1 + origin_y as i32,
        )?;
        let color_words = read_tile_words(
            engine,
            &color_bitmap,
            left,
            origin_y.saturating_add(top),
            scale,
            own_x0,
            own_x1,
            own_y0 + origin_y as i32,
            own_y1 + origin_y as i32,
        )?;
        words.extend(merge_ocr(ink_words, color_words));
    }
    Ok(words)
}

const OCR_TILE: u32 = 1500;

fn poster_scale(width: u32, height: u32) -> u32 {
    let short = width.min(height).max(1);
    if short >= 1000 {
        1
    } else {
        1600_u32.div_ceil(short).clamp(2, 4)
    }
}

fn strip_scale(height: u32, engine_limit: u32) -> (u32, u32) {
    let height = height.max(1);
    let mut scale = 200_u32.div_ceil(height).clamp(1, 8);
    let tile = OCR_TILE.min(engine_limit);
    while scale > 1 && height.saturating_mul(scale) > tile {
        scale -= 1;
    }
    let source_limit = (tile / scale.max(1)).clamp(64, engine_limit);
    (scale.max(1), source_limit)
}

fn row_density(
    bitmap: &windows::Graphics::Imaging::SoftwareBitmap,
) -> Result<(Vec<f64>, Vec<f64>)> {
    use windows::core::Interface;
    use windows::Graphics::Imaging::BitmapBufferAccessMode;
    use windows::Win32::System::WinRT::IMemoryBufferByteAccess;
    let buffer = bitmap
        .LockBuffer(BitmapBufferAccessMode::Read)
        .context("校历图片无法处理")?;
    let plane = buffer.GetPlaneDescription(0)?;
    let reference = buffer.CreateReference()?;
    let access = Interface::cast::<IMemoryBufferByteAccess>(&reference)?;
    let mut data = std::ptr::null_mut();
    let mut capacity = 0u32;
    unsafe { access.GetBuffer(&mut data, &mut capacity)? };
    let start = usize::try_from(plane.StartIndex).unwrap_or(0);
    let stride = usize::try_from(plane.Stride).unwrap_or(0);
    let width = usize::try_from(plane.Width).unwrap_or(0);
    let height = usize::try_from(plane.Height).unwrap_or(0);
    let end = start
        .checked_add(height.saturating_sub(1).saturating_mul(stride))
        .and_then(|row| row.checked_add(width.saturating_mul(4)))
        .unwrap_or(usize::MAX);
    if width == 0
        || height == 0
        || stride < width.saturating_mul(4)
        || data.is_null()
        || end > capacity as usize
    {
        bail!("校历图片无法处理");
    }
    let pixel = |x: usize, y: usize| unsafe {
        let p = data.add(start + y * stride + x * 4);
        let alpha = *p.add(3) as u32;
        let blue = (*p as u32).saturating_add(255 - alpha).min(255);
        let green = (*p.add(1) as u32).saturating_add(255 - alpha).min(255);
        let red = (*p.add(2) as u32).saturating_add(255 - alpha).min(255);
        let luma = (red * 54 + green * 183 + blue * 19) >> 8;
        let chroma = red.max(green).max(blue) - red.min(green).min(blue);
        (luma, chroma)
    };
    let mut hist = [0u32; 256];
    for y in (0..height).step_by(2) {
        for x in (0..width).step_by(4) {
            hist[pixel(x, y).0 as usize] += 1;
        }
    }
    let total = hist.iter().sum::<u32>().max(1);
    let mut seen = 0u32;
    let mut paper = 255u32;
    for (luma, count) in hist.iter().enumerate() {
        seen += count;
        if seen.saturating_mul(10) >= total.saturating_mul(9) {
            paper = luma as u32;
            break;
        }
    }
    let threshold = (paper * 3 / 5).clamp(96, 168);
    let mut ink = vec![0.0; height];
    let mut dark = vec![0.0; height];
    for y in 0..height {
        let mut ink_count = 0u32;
        let mut dark_count = 0u32;
        for x in (0..width).step_by(2) {
            let (luma, chroma) = pixel(x, y);
            if luma < threshold {
                dark_count += 1;
                if chroma < 48 {
                    ink_count += 1;
                }
            }
        }
        let samples = width.div_ceil(2) as f64;
        ink[y] = ink_count as f64 / samples;
        dark[y] = dark_count as f64 / samples;
    }
    drop(access);
    drop(reference);
    drop(buffer);
    Ok((ink, dark))
}

fn row_correlation(row: &[f64], mean: f64, lag: usize) -> f64 {
    let mut sum = 0.0;
    for index in 0..row.len() - lag {
        sum += (row[index] - mean) * (row[index + lag] - mean);
    }
    sum
}

fn middle(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    sorted[sorted.len() / 2]
}

/// The table is the strongest run of equal row spacing. Black rules separate
/// cells; when the rules are tinted, the lock sits on the glyphs instead.
fn row_strips(ink: &[f64], dark: &[f64]) -> Option<Vec<(u32, u32)>> {
    if ink.len() != dark.len() || ink.len() < 80 {
        return None;
    }
    let height = ink.len();
    let mean = ink.iter().sum::<f64>() / height as f64;
    let energy = row_correlation(ink, mean, 0).max(1.0e-9);
    let lo = (height / 80).max(8);
    let hi = (height / 8).max(lo + 2).min(height);
    if hi <= lo {
        return None;
    }
    let mut pitch = lo;
    let mut best = f64::MIN;
    for lag in lo..hi {
        let score = row_correlation(ink, mean, lag);
        if score > best {
            best = score;
            pitch = lag;
        }
    }
    let half = pitch / 2;
    if half >= lo && row_correlation(ink, mean, half) > best * 0.72 {
        pitch = half;
        best = row_correlation(ink, mean, pitch);
    }
    if pitch < 8 || best < energy * 0.05 {
        return None;
    }
    let mut offset = 0;
    let mut phase = f64::MIN;
    for candidate in 0..pitch {
        let mut score = 0.0;
        let mut y = candidate;
        while y < height {
            score += ink[y];
            y += pitch;
        }
        if score > phase {
            phase = score;
            offset = candidate;
        }
    }
    let mut peaks = Vec::new();
    let mut y = offset;
    while y + 2 < height {
        let y0 = y.saturating_sub(pitch / 8);
        let y1 = (y + pitch / 8 + 1).min(height);
        let peak = ink[y0..y1].iter().copied().fold(0.0_f64, f64::max);
        peaks.push((y, peak));
        y += pitch;
    }
    if peaks.len() < 8 {
        return None;
    }
    let mut best_index = 0;
    let mut best_sum = f64::MIN;
    for index in 0..=peaks.len() - 8 {
        let total: f64 = peaks[index..index + 8].iter().map(|(_, peak)| *peak).sum();
        if total > best_sum {
            best_sum = total;
            best_index = index;
        }
    }
    let anchor: Vec<f64> = peaks[best_index..best_index + 8]
        .iter()
        .map(|(_, peak)| *peak)
        .collect();
    let floor = middle(&anchor) * 0.42;
    let mut left = best_index;
    let mut right = best_index + 8;
    while left > 0 && peaks[left - 1].1 > floor {
        left -= 1;
    }
    while right < peaks.len() && peaks[right].1 > floor {
        right += 1;
    }
    let mut centers: Vec<usize> = peaks[left..right].iter().map(|(y, _)| *y).collect();
    if centers.len() < 8 {
        return None;
    }
    let strengths: Vec<f64> = centers
        .iter()
        .map(|y| {
            let y0 = y.saturating_sub(2);
            let y1 = (y + 3).min(height);
            dark[y0..y1].iter().copied().fold(0.0_f64, f64::max)
        })
        .collect();
    let line = middle(&strengths);
    // A near-zero lock is the gap between tinted rules. Crop between locks
    // either way; only a mid-strength lock is sitting on the glyphs.
    let between = !(0.05..0.35).contains(&line);
    if !between {
        let known: Vec<f64> = centers
            .iter()
            .map(|y| {
                let y0 = y.saturating_sub(pitch / 6);
                let y1 = (y + pitch / 6 + 1).min(height);
                middle(&dark[y0..y1])
            })
            .collect();
        let extend = middle(&known) * 0.55;
        let mut next = centers[centers.len() - 1] + pitch;
        let mut added = 0;
        while added < 4 && next + 2 < height {
            let y0 = next.saturating_sub(pitch / 6);
            let y1 = (next + pitch / 6 + 1).min(height);
            let band = middle(&dark[y0..y1]);
            if band < extend || dark[next] > 0.45 {
                break;
            }
            centers.push(next);
            next += pitch;
            added += 1;
        }
        // A blank 安排 row often sits between Sunday and 周次, and that row is
        // too light to extend the grid. Read the next two pitches anyway.
        for _ in 0..2 {
            let next = centers[centers.len() - 1] + pitch;
            if next + 2 >= height {
                break;
            }
            centers.push(next);
        }
    }
    let mut strips = Vec::new();
    if between {
        for pair in centers.windows(2) {
            let top = pair[0] + 1;
            let bottom = pair[1].saturating_sub(1);
            if bottom > top && bottom - top >= 6 {
                strips.push((top as u32, (bottom - top) as u32));
            }
        }
    } else {
        // Glyphs sit low in the row. A tight crop cuts them off and the
        // recognizer drops the month name or the 周次 label.
        let half = pitch * 58 / 100;
        for y in centers {
            let top = y.saturating_sub(half);
            let bottom = (y + half).min(height - 1);
            if bottom > top {
                strips.push((top as u32, (bottom - top) as u32));
            }
        }
    }
    (strips.len() >= 8).then_some(strips)
}

fn read_tile_words(
    engine: &windows::Media::Ocr::OcrEngine,
    bitmap: &windows::Graphics::Imaging::SoftwareBitmap,
    left: u32,
    top: u32,
    scale: u32,
    own_x0: i32,
    own_x1: i32,
    own_y0: i32,
    own_y1: i32,
) -> Result<Vec<Word>> {
    let scale = scale.max(1) as i32;
    let mut words = Vec::new();
    for word in ocr_words(engine, bitmap)? {
        let (x, y) = word.center();
        let x = left as i32 + x / scale;
        let y = top as i32 + y / scale;
        if x >= own_x0 && x < own_x1 && y >= own_y0 && y < own_y1 {
            words.push(Word {
                x: left as i32 + word.x / scale,
                y: top as i32 + word.y / scale,
                w: (word.w / scale).max(1),
                h: (word.h / scale).max(1),
                text: word.text,
            });
        }
    }
    Ok(words)
}

fn merge_ocr(ink: Vec<Word>, color: Vec<Word>) -> Vec<Word> {
    let number = |text: &str| {
        text.trim()
            .parse::<u8>()
            .ok()
            .is_some_and(|value| (1..=31).contains(&value))
    };
    let mut words = ink;
    for word in color {
        let (x, y) = word.center();
        if let Some(index) = words.iter().position(|kept| {
            let (kx, ky) = kept.center();
            (x - kx).abs() * 2 <= kept.w.max(word.w).max(8)
                && (y - ky).abs() * 2 <= kept.h.max(word.h).max(8)
        }) {
            if number(&word.text) && !number(&words[index].text) {
                words[index] = word;
            }
        } else {
            words.push(word);
        }
    }
    words
}

fn add_missing(words: &mut Vec<Word>, extra: Vec<Word>) {
    for word in extra {
        let (x, y) = word.center();
        let covered = words.iter().any(|kept| {
            let (kx, ky) = kept.center();
            let span = kept.w.max(word.w).max(kept.h).max(word.h).max(8);
            (x - kx).abs() * 2 <= span && (y - ky).abs() * 2 <= span
        });
        if !covered {
            words.push(word);
        }
    }
}

fn keep_dark_ink(bitmap: &windows::Graphics::Imaging::SoftwareBitmap) -> Result<()> {
    use windows::core::Interface;
    use windows::Graphics::Imaging::BitmapBufferAccessMode;
    use windows::Win32::System::WinRT::IMemoryBufferByteAccess;
    let buffer = bitmap
        .LockBuffer(BitmapBufferAccessMode::ReadWrite)
        .context("校历图片无法处理")?;
    let plane = buffer.GetPlaneDescription(0)?;
    let reference = buffer.CreateReference()?;
    let access = Interface::cast::<IMemoryBufferByteAccess>(&reference)?;
    let mut data = std::ptr::null_mut();
    let mut capacity = 0u32;
    unsafe { access.GetBuffer(&mut data, &mut capacity)? };
    let start = usize::try_from(plane.StartIndex).unwrap_or(0);
    let stride = usize::try_from(plane.Stride).unwrap_or(0);
    let width = usize::try_from(plane.Width).unwrap_or(0);
    let height = usize::try_from(plane.Height).unwrap_or(0);
    let end = start
        .checked_add(height.saturating_sub(1).saturating_mul(stride))
        .and_then(|row| row.checked_add(width.saturating_mul(4)))
        .unwrap_or(usize::MAX);
    if width == 0
        || height == 0
        || stride < width.saturating_mul(4)
        || data.is_null()
        || end > capacity as usize
    {
        bail!("校历图片无法处理");
    }
    let luma_at = |pixel: *const u8| unsafe {
        let alpha = *pixel.add(3) as u32;
        let blue = (*pixel as u32).saturating_add(255 - alpha).min(255);
        let green = (*pixel.add(1) as u32).saturating_add(255 - alpha).min(255);
        let red = (*pixel.add(2) as u32).saturating_add(255 - alpha).min(255);
        (red * 54 + green * 183 + blue * 19) >> 8
    };
    let mut hist = [0u32; 256];
    unsafe {
        for y in 0..height {
            let row = data.add(start + y * stride);
            for x in 0..width {
                hist[luma_at(row.add(x * 4)) as usize] += 1;
            }
        }
        let total = (width as u32).saturating_mul(height as u32).max(1);
        let mut seen = 0u32;
        let mut paper = 255u32;
        for (luma, count) in hist.iter().enumerate() {
            seen += count;
            if seen.saturating_mul(10) >= total.saturating_mul(9) {
                paper = luma as u32;
                break;
            }
        }
        let threshold = (paper * 3 / 5).clamp(96, 168);
        for y in 0..height {
            let row = data.add(start + y * stride);
            for x in 0..width {
                let pixel = row.add(x * 4);
                let ink = if luma_at(pixel) < threshold { 0 } else { 255 };
                *pixel = ink;
                *pixel.add(1) = ink;
                *pixel.add(2) = ink;
                *pixel.add(3) = 255;
            }
        }
    }
    drop(access);
    drop(reference);
    drop(buffer);
    Ok(())
}

fn enlarge_nearest(
    source: &windows::Graphics::Imaging::SoftwareBitmap,
    scale: u32,
) -> Result<windows::Graphics::Imaging::SoftwareBitmap> {
    use windows::core::Interface;
    use windows::Graphics::Imaging::{BitmapBufferAccessMode, BitmapPixelFormat, SoftwareBitmap};
    use windows::Win32::System::WinRT::IMemoryBufferByteAccess;
    let scale = i32::try_from(scale).unwrap_or(1).max(1);
    let src_w = source.PixelWidth()?;
    let src_h = source.PixelHeight()?;
    let dest = SoftwareBitmap::Create(
        BitmapPixelFormat::Bgra8,
        src_w.saturating_mul(scale).max(1),
        src_h.saturating_mul(scale).max(1),
    )
    .context("校历图片无法处理")?;
    let src_buf = source
        .LockBuffer(BitmapBufferAccessMode::Read)
        .context("校历图片无法处理")?;
    let dst_buf = dest
        .LockBuffer(BitmapBufferAccessMode::ReadWrite)
        .context("校历图片无法处理")?;
    let src_plane = src_buf.GetPlaneDescription(0)?;
    let dst_plane = dst_buf.GetPlaneDescription(0)?;
    let src_ref = src_buf.CreateReference()?;
    let dst_ref = dst_buf.CreateReference()?;
    let src_access = Interface::cast::<IMemoryBufferByteAccess>(&src_ref)?;
    let dst_access = Interface::cast::<IMemoryBufferByteAccess>(&dst_ref)?;
    let mut src_data = std::ptr::null_mut();
    let mut dst_data = std::ptr::null_mut();
    let mut src_cap = 0u32;
    let mut dst_cap = 0u32;
    unsafe {
        src_access.GetBuffer(&mut src_data, &mut src_cap)?;
        dst_access.GetBuffer(&mut dst_data, &mut dst_cap)?;
        let src_stride = usize::try_from(src_plane.Stride).unwrap_or(0);
        let dst_stride = usize::try_from(dst_plane.Stride).unwrap_or(0);
        let src_start = usize::try_from(src_plane.StartIndex).unwrap_or(0);
        let dst_start = usize::try_from(dst_plane.StartIndex).unwrap_or(0);
        for y in 0..src_h {
            for x in 0..src_w {
                let src_i = src_start
                    + usize::try_from(y).unwrap_or(0) * src_stride
                    + usize::try_from(x).unwrap_or(0) * 4;
                if src_i + 4 > src_cap as usize || src_data.is_null() {
                    bail!("校历图片无法处理");
                }
                let pixel = [
                    *src_data.add(src_i),
                    *src_data.add(src_i + 1),
                    *src_data.add(src_i + 2),
                    *src_data.add(src_i + 3),
                ];
                for dy in 0..scale {
                    for dx in 0..scale {
                        let dst_i = dst_start
                            + usize::try_from(y * scale + dy).unwrap_or(0) * dst_stride
                            + usize::try_from(x * scale + dx).unwrap_or(0) * 4;
                        if dst_i + 4 > dst_cap as usize || dst_data.is_null() {
                            bail!("校历图片无法处理");
                        }
                        *dst_data.add(dst_i) = pixel[0];
                        *dst_data.add(dst_i + 1) = pixel[1];
                        *dst_data.add(dst_i + 2) = pixel[2];
                        *dst_data.add(dst_i + 3) = pixel[3];
                    }
                }
            }
        }
    }
    drop(src_access);
    drop(dst_access);
    drop(src_ref);
    drop(dst_ref);
    drop(src_buf);
    drop(dst_buf);
    Ok(dest)
}

type OcrTile = (u32, u32, u32, u32, i32, i32, i32, i32);

fn ocr_tiles(width: u32, height: u32, limit: u32) -> Vec<OcrTile> {
    let horizontal = tile_axis(width, limit);
    let vertical = tile_axis(height, limit);
    let mut tiles = Vec::new();
    for (left, tile_w, own_x0, own_x1) in horizontal {
        for (top, tile_h, own_y0, own_y1) in &vertical {
            tiles.push((
                left, *top, tile_w, *tile_h, own_x0, own_x1, *own_y0, *own_y1,
            ));
        }
    }
    tiles
}

fn tile_axis(length: u32, limit: u32) -> Vec<(u32, u32, i32, i32)> {
    let overlap = 160u32.min(limit / 4);
    if length <= limit {
        return vec![(0, length, 0, length as i32)];
    }
    let step = limit - overlap;
    let pad = i32::try_from(overlap / 2).unwrap_or(80);
    let mut origin = 0u32;
    let mut own_start = 0i32;
    let mut tiles = Vec::new();
    loop {
        let size = (length - origin).min(limit);
        let end = origin + size;
        let own_end = if end >= length {
            i32::try_from(length).unwrap_or(i32::MAX)
        } else {
            i32::try_from(origin).unwrap_or(0) + i32::try_from(step).unwrap_or(0) + pad
        };
        tiles.push((origin, size, own_start, own_end.max(own_start + 1)));
        if end >= length {
            break;
        }
        origin += step.max(1);
        own_start = own_end;
    }
    tiles
}

fn ocr_words(
    engine: &windows::Media::Ocr::OcrEngine,
    bitmap: &windows::Graphics::Imaging::SoftwareBitmap,
) -> Result<Vec<Word>> {
    let result = wait_async(engine.RecognizeAsync(bitmap)?, "校历识别超时")?;
    let lines = result.Lines()?;
    let mut words = Vec::new();
    for index in 0..lines.Size()? {
        let line = lines.GetAt(index)?;
        let line_words = line.Words()?;
        for word_index in 0..line_words.Size()? {
            let word = line_words.GetAt(word_index)?;
            let rect = word.BoundingRect()?;
            words.push(Word {
                text: word.Text()?.to_string(),
                x: rect.X.round() as i32,
                y: rect.Y.round() as i32,
                w: rect.Width.round().max(1.0) as i32,
                h: rect.Height.round().max(1.0) as i32,
            });
        }
    }
    Ok(words)
}

fn wait_async<T>(operation: windows_future::IAsyncOperation<T>, failure: &'static str) -> Result<T>
where
    T: windows::core::RuntimeType + 'static,
{
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, MSG,
        PM_REMOVE, QS_ALLINPUT,
    };
    if operation.Status()? == windows_future::AsyncStatus::Started {
        let (tx, rx) = std::sync::mpsc::channel();
        operation.SetCompleted(&windows_future::AsyncOperationCompletedHandler::new(
            move |_, _| {
                let _ = tx.send(());
                Ok(())
            },
        ))?;
        let start = std::time::Instant::now();
        loop {
            if rx.try_recv().is_ok() {
                break;
            }
            if start.elapsed() > std::time::Duration::from_secs(40) {
                bail!("{failure}");
            }
            unsafe {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                let _ = MsgWaitForMultipleObjects(None, false, 40, QS_ALLINPUT);
            }
        }
    }
    operation.GetResults().context(failure)
}

#[cfg(test)]
mod calendar_grid {
    use super::row_strips;

    fn impulse(height: usize, rows: &[usize], value: f64) -> Vec<f64> {
        let mut signal = vec![0.01; height];
        for row in rows {
            signal[*row] = value;
        }
        signal
    }

    #[test]
    fn ruled_calendar_strips_fall_between_the_lines() {
        let rows: Vec<usize> = (0..11).map(|index| 100 + index * 20).collect();
        let ink = impulse(800, &rows, 0.9);
        let dark = impulse(800, &rows, 1.0);
        let strips = row_strips(&ink, &dark).expect("strips");
        assert_eq!(strips.len(), 10);
        assert!(strips[0].0 > 100);
        assert!(strips[0].0 + strips[0].1 < 120);
        assert!(strips[9].0 + strips[9].1 < 300);
    }

    #[test]
    fn tinted_rows_extend_past_the_black_ink() {
        let ink_rows: Vec<usize> = (0..8).map(|index| 200 + index * 30).collect();
        let mut ink = vec![0.01; 900];
        let mut dark = vec![0.02; 900];
        for row in &ink_rows {
            let start = row.saturating_sub(8);
            let end = (row + 8).min(ink.len() - 1);
            ink[start..=end].fill(0.22);
            dark[start..=end].fill(0.16);
        }
        for index in 0..3 {
            let row = 200 + (8 + index) * 30usize;
            let start = row.saturating_sub(8);
            let end = (row + 8).min(dark.len() - 1);
            dark[start..=end].fill(0.16);
        }
        let strips = row_strips(&ink, &dark).expect("strips");
        assert_eq!(strips.len(), 13);
        assert!(strips[0].0 < 200);
        assert!(strips[10].0 + strips[10].1 > 200 + 10 * 30);
    }

    #[test]
    fn a_flat_page_has_no_calendar_grid() {
        let flat = vec![0.2; 600];
        assert!(row_strips(&flat, &flat).is_none());
    }

    #[test]
    fn a_numbered_break_between_two_terms_is_dropped() {
        let mut columns = Vec::new();
        let mut x = 0i32;
        for run in [18u8, 5, 18, 4, 6] {
            for week in 1..=run {
                columns.push((week, x));
                x += 40;
            }
        }
        let groups = super::split_semesters(&columns);
        assert_eq!(groups.len(), 4);
        assert_eq!(groups[0].len(), 18);
        assert_eq!(groups[1].len(), 18);
        assert_eq!(groups[2].len(), 4);
        assert_eq!(groups[3].len(), 6);
    }

    #[test]
    fn half_period_does_not_replace_the_row_pitch() {
        let rows: Vec<usize> = (0..12).map(|index| 80 + index * 24).collect();
        let ink = impulse(900, &rows, 1.0);
        let strips = row_strips(&ink, &ink).expect("strips");
        let gap = strips[1].0 - strips[0].0;
        assert!((20..30).contains(&gap), "{gap}");
    }
}
