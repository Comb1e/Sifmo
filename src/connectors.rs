use crate::{config::*, model::*, store::Store};
use anyhow::{bail, Context, Result};
use chrono::{Duration, Utc};
use serde_json::{json, Value};
use std::{fs, time::Duration as Timeout};

pub struct Collected {
    pub items: Vec<SourceItem>,
    pub checkpoint: i64,
}
pub trait Connector {
    fn scope(&self) -> String;
    fn collect(&self, db: &Store) -> Result<Collected>;
}
pub struct Chat<'a> {
    pub group: &'a Group,
    pub settings: &'a Settings,
}
impl Connector for Chat<'_> {
    fn scope(&self) -> String {
        self.group.scope()
    }
    fn collect(&self, db: &Store) -> Result<Collected> {
        let g = self.group;
        let s = self.settings;
        if !g.enabled {
            bail!("群未授权");
        }
        if !g.executable.is_file() {
            bail!("NeedsSetup: 尚未安装聊天 CLI。已保存的账户配置和登录数据仍在");
        }
        if g.sha256.is_empty() || hash(fs::read(&g.executable)?) != g.sha256.to_lowercase() {
            bail!("NeedsSetup: CLI 校验值与设置不符，请重新验证。已保存的账户配置和登录数据仍在");
        }
        fs::create_dir_all(&g.profile)?;
        let scope = self.scope();
        let since = db
            .checkpoint(&scope)?
            .unwrap_or_else(|| (Utc::now() - Duration::days(s.backfill_days)).timestamp())
            - s.overlap_hours * 3600;
        let date = since.to_string();
        let until = Utc::now().timestamp();
        // Bundled patches enforce exact account + group identity before the history query.
        let mut environment = vec![
            (
                "CALENDAR_CONNECTOR_HOME",
                g.profile.to_string_lossy().into_owned(),
            ),
            ("CALENDAR_ACCOUNT", g.account.clone()),
            ("CALENDAR_GROUP_ID", g.conversation_id.clone()),
        ];
        let mut items = Vec::new();
        let mut offset = 0;
        let mut checkpoint = Utc::now().timestamp();
        loop {
            let id = if g.provider == "qq" {
                format!("group:{}", g.conversation_id)
            } else {
                g.conversation_id.clone()
            };
            let args = vec![
                "history".into(),
                id,
                "--since".into(),
                date.clone(),
                "--until".into(),
                until.to_string(),
                "--limit".into(),
                "200".into(),
                "--offset".into(),
                offset.to_string(),
                "--json".into(),
            ];
            let output = crate::process::capture(
                &g.executable,
                &args,
                &g.profile,
                &environment,
                None,
                Timeout::from_secs(60),
                s.max_response_bytes,
            )?;
            if !output.success {
                bail!("{}", cli_failure(g, &output));
            }
            let value: Value =
                serde_json::from_slice(&output.stdout).context("CLI 输出不是 JSON")?;
            if g.provider == "wechat" {
                confirm_wechat_group(g, &value)?;
                if let Some(username) = value["username"].as_str() {
                    if !environment
                        .iter()
                        .any(|(key, _)| *key == "CALENDAR_GROUP_USERNAME")
                    {
                        environment.push(("CALENDAR_GROUP_USERNAME", username.to_string()));
                    }
                }
            }
            let messages = history_messages(&value)?;
            if value["meta"]["status"]
                .as_str()
                .is_some_and(|status| status.contains("stale"))
            {
                bail!("NeedsSetup: 聊天数据库分片可能未同步，请重新初始化 CLI");
            }
            for m in messages {
                let timestamp = m["timestamp"].as_i64().unwrap_or(0);
                let text = m["content"]
                    .as_str()
                    .or_else(|| m["text"].as_str())
                    .unwrap_or("");
                let mid = m["id"]
                    .as_str()
                    .map(String::from)
                    .or_else(|| m["id"].as_i64().map(|x| x.to_string()))
                    .or_else(|| m["local_id"].as_i64().map(|x| x.to_string()))
                    .unwrap_or_default();
                if timestamp == 0 {
                    bail!("CLI 消息缺少时间戳，未推进检查点");
                }
                let identity = message_identity(&scope, &mid, timestamp, m);
                if timestamp < since {
                    continue;
                }
                let attachments = allowed_attachments(g, m, s.max_attachment_bytes);
                items.push(SourceItem {
                    id: format!("chat:{identity}"),
                    scope: scope.clone(),
                    title: g.name.clone(),
                    text: text.into(),
                    timestamp,
                    timezone: default_zone(),
                    url: String::new(),
                    attachments,
                });
                checkpoint = checkpoint.max(timestamp);
            }
            if messages.len() < 200 {
                break;
            }
            offset += 200;
            if offset >= s.max_items_per_run {
                bail!("历史记录超过单次上限，请缩短首次回溯范围；检查点未推进");
            }
        }
        if g.provider == "wechat" {
            items.extend(wechat_images(g, s, &environment, since, until)?);
        }
        Ok(Collected { items, checkpoint })
    }
}
pub(crate) fn cli_failure(g: &Group, output: &crate::process::Captured) -> String {
    if g.provider != "wechat" {
        return format!(
            "NeedsSetup: 连接器退出码 {}，请完成本地初始化或重新登录",
            output.code
        );
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = if stderr.contains("找不到联系人") {
        "没有找到与所填名称完全一致的唯一微信群"
    } else if stderr.contains("OpenProcess")
        || stderr.contains("管理员")
        || stderr.contains("Access is denied")
    {
        "Windows 拒绝读取微信进程；请以管理员身份只重试初始化"
    } else {
        "连接器未能读取该群，请确认已初始化并且名称与聊天列表完全一致"
    };
    format!("NeedsSetup: {detail}")
}
pub(crate) fn confirm_wechat_group(group: &Group, value: &Value) -> Result<()> {
    let expected = group.conversation_id.as_str();
    let username = value["username"].as_str().unwrap_or("");
    let grouped = value
        .get("is_group")
        .is_none_or(|flag| flag.as_bool() != Some(false));
    let matched = if expected.ends_with("@chatroom") {
        username == expected && grouped
    } else {
        value["chat"]
            .as_str()
            .is_some_and(|chat| chat.trim() == expected)
            && username.ends_with("@chatroom")
            && grouped
    };
    if matched {
        Ok(())
    } else {
        bail!("NeedsSetup: 没有找到与所填名称完全一致的唯一微信群")
    }
}
pub fn history_messages(value: &Value) -> Result<&Vec<Value>> {
    value
        .as_array()
        .or_else(|| value["messages"].as_array())
        .or_else(|| value["results"].as_array())
        .or_else(|| value["data"]["messages"].as_array())
        .or_else(|| value["data"].as_array())
        .context("CLI 缺少消息数组")
}
pub(crate) fn allowed_attachments(g: &Group, m: &Value, max_bytes: usize) -> Vec<Attachment> {
    let mut out = Vec::new();
    let mut candidates = m["attachments"].as_array().cloned().unwrap_or_default();
    if let Some(segments) = m["segments"].as_array() {
        candidates.extend(
            segments
                .iter()
                .filter_map(|segment| segment["local_path"].as_str().map(|p| json!({"path":p}))),
        );
    }
    // Resolve only explicitly named local files in the allowed directories, never scan them.
    if let Some(text) = m["content"].as_str().or_else(|| m["text"].as_str()) {
        let names = regex::Regex::new(
            r"(?:\[文件\]|\[uploaded_file_name:)([^\r\n\]]+\.(?:pdf|docx?|png|jpe?g))",
        )
        .unwrap();
        for matched in names.captures_iter(text) {
            let filename = std::path::Path::new(matched[1].trim());
            if filename.components().count() == 1 {
                candidates.extend(
                    g.attachment_roots
                        .iter()
                        .map(|root| json!({"path": root.join(filename)})),
                );
            }
        }
    }
    for a in candidates {
        let Some(p) = a["path"].as_str().and_then(|s| fs::canonicalize(s).ok()) else {
            continue;
        };
        if !g
            .attachment_roots
            .iter()
            .any(|r| fs::canonicalize(r).is_ok_and(|r| p.starts_with(r)))
        {
            continue;
        }
        if !fs::metadata(&p).is_ok_and(|m| m.len() <= max_bytes as u64) {
            continue;
        }
        let extension = p
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_lowercase();
        if [
            "png", "jpg", "jpeg", "webp", "gif", "bmp", "tiff", "pdf", "doc", "docx",
        ]
        .contains(&extension.as_str())
        {
            out.push(Attachment {
                path: p.to_string_lossy().into_owned(),
                name: p.file_name().unwrap().to_string_lossy().into_owned(),
                content_hash: fs::read(&p).map(hash).unwrap_or_default(),
            });
        }
    }
    out
}

fn wechat_images(
    g: &Group,
    s: &Settings,
    environment: &[(&str, String)],
    since: i64,
    until: i64,
) -> Result<Vec<SourceItem>> {
    let mut items = Vec::new();
    let folder = g.profile.join("attachments");
    fs::create_dir_all(&folder)?;
    let mut offset = 0;
    loop {
        let args = vec![
            "attachments".into(),
            g.conversation_id.clone(),
            "--since".into(),
            since.to_string(),
            "--until".into(),
            until.to_string(),
            "--limit".into(),
            "200".into(),
            "--offset".into(),
            offset.to_string(),
            "--json".into(),
        ];
        let output = crate::process::bounded(
            &g.executable,
            &args,
            &g.profile,
            environment,
            None,
            Timeout::from_secs(60),
            s.max_response_bytes,
        )?;
        let value: Value = serde_json::from_slice(&output)?;
        let rows = value["attachments"]
            .as_array()
            .context("CLI 缺少附件列表")?;
        for row in rows {
            let id = row["attachment_id"]
                .as_str()
                .context("附件缺少精确资源 ID")?;
            let timestamp = row["timestamp"]
                .as_i64()
                .filter(|t| *t >= since && *t <= until)
                .context("附件时间戳无效")?;
            let identity = hash(format!("{}:{id}", g.scope()));
            let path = folder.join(format!("{identity}.jpg"));
            if !path.exists() {
                let args = vec![
                    "extract".into(),
                    id.into(),
                    "--output".into(),
                    path.to_string_lossy().into_owned(),
                    "--json".into(),
                ];
                crate::process::bounded(
                    &g.executable,
                    &args,
                    &g.profile,
                    environment,
                    None,
                    Timeout::from_secs(60),
                    s.max_response_bytes,
                )
                .context("微信图片未解码，保留检查点等待重试")?;
            }
            if fs::metadata(&path)?.len() > s.max_attachment_bytes as u64 {
                bail!("微信图片超过附件上限");
            }
            items.push(SourceItem {
                id: format!("chat:media:{identity}"),
                scope: g.scope(),
                title: g.name.clone(),
                text: format!("群消息图片附件 · {}", row["sender"].as_str().unwrap_or("")),
                timestamp,
                timezone: default_zone(),
                url: String::new(),
                attachments: vec![Attachment {
                    path: path.to_string_lossy().into_owned(),
                    name: format!("{identity}.jpg"),
                    content_hash: hash(fs::read(&path)?),
                }],
            });
        }
        if rows.len() < 200 {
            break;
        }
        offset += 200;
        if offset >= s.max_items_per_run {
            bail!("微信图片超过单次上限，未推进检查点");
        }
    }
    Ok(items)
}
pub fn public(s: &Settings, source: &PublicSource, key: Option<&str>) -> Result<Collected> {
    let response = crate::http::request(
        "GET",
        &source.url,
        &[],
        &[],
        s.request_timeout_seconds,
        s.max_response_bytes,
    );
    let mut items = Vec::new();
    let now = Utc::now().timestamp();
    if let Ok(r) = response {
        if r.status == 200 {
            let body = String::from_utf8_lossy(&r.bytes);
            if body.contains("<rss") || body.contains("<feed") {
                if let Ok(doc) = roxmltree::Document::parse(&body) {
                    for node in doc
                        .descendants()
                        .filter(|n| n.has_tag_name("item") || n.has_tag_name("entry"))
                        .take(s.max_source_items)
                    {
                        let field = |names: &[&str]| {
                            node.children()
                                .find(|n| names.iter().any(|name| n.has_tag_name(*name)))
                                .and_then(|n| n.text())
                                .unwrap_or("")
                                .to_string()
                        };
                        let url = field(&["link"]);
                        let title = field(&["title"]);
                        let text = format!(
                            "{}\n{}",
                            title,
                            html_text(&field(&["description", "summary", "content"]))
                        );
                        let stamp = chrono::DateTime::parse_from_rfc2822(&field(&["pubDate"]))
                            .map(|d| d.timestamp())
                            .unwrap_or(0);
                        if !url.is_empty() {
                            items.push(SourceItem {
                                id: format!("public:{}:{}", source.id, hash(&url)),
                                scope: source.id.clone(),
                                title,
                                text,
                                timestamp: stamp,
                                timezone: default_zone(),
                                url,
                                attachments: vec![],
                            });
                        }
                    }
                }
            } else {
                let text = html_text(&body);
                if text.chars().count() > 150 {
                    items.push(SourceItem {
                        id: format!("public:{}:listing", source.id),
                        scope: source.id.clone(),
                        title: source.name.clone(),
                        text: truncate(&text, 45000),
                        timestamp: 0,
                        timezone: default_zone(),
                        url: source.url.clone(),
                        attachments: vec![],
                    });
                }
            }
        }
    }
    if s.deepseek.discovery {
        if let Some(key) = key {
            match discover(s, source, key) {
                Ok(mut discovered) => items.append(&mut discovered),
                Err(e) if items.is_empty() => return Err(e),
                Err(_) => {}
            }
        }
    }
    if items.is_empty() {
        bail!("该来源未返回可用内容（可能需要登录或页面已变更）");
    }
    Ok(Collected {
        items,
        checkpoint: now,
    })
}
fn discover(s: &Settings, source: &PublicSource, key: &str) -> Result<Vec<SourceItem>> {
    let query = truncate(
        &format!(
            "{} {}",
            source.query,
            source
                .domains
                .iter()
                .map(|d| format!("site:{d}"))
                .collect::<Vec<_>>()
                .join(" OR ")
        ),
        128,
    );
    let response = crate::http::json(
        s,
        "/v1/tools/search",
        &json!({"query":query,"count":8,"need_content":true}),
        key,
    )?;
    let candidates = response["results"]
        .as_array()
        .or_else(|| response["data"].as_array())
        .context("检索结果格式已变化")?;
    let mut out = Vec::new();
    for result in candidates {
        let Some(url) = result["url"].as_str() else {
            continue;
        };
        if !official_url(url, &source.domains) {
            continue;
        }
        let title = result["title"].as_str().unwrap_or("");
        let snippet = result["snippet"]
            .as_str()
            .or_else(|| result["content"].as_str())
            .unwrap_or("");
        let text = if let Some(content) = result["content"].as_str().filter(|s| !s.is_empty()) {
            content.into()
        } else {
            match crate::http::request(
                "GET",
                url,
                &[],
                &[],
                s.request_timeout_seconds,
                s.max_response_bytes,
            ) {
                Ok(r) if r.status == 200 => html_text(&String::from_utf8_lossy(&r.bytes)),
                _ => snippet.into(),
            }
        };
        let timestamp = result["date"]
            .as_str()
            .and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok())
            .map(|d| d.timestamp())
            .unwrap_or(0);
        out.push(SourceItem {
            id: format!("public:{}:{}", source.id, hash(url)),
            scope: source.id.clone(),
            title: title.into(),
            text: truncate(&format!("{title}\n{text}"), 30000),
            timestamp,
            timezone: default_zone(),
            url: url.into(),
            attachments: vec![],
        });
    }
    Ok(out)
}
pub fn official_url(url: &str, domains: &[String]) -> bool {
    url::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str().is_some_and(|host| {
                domains
                    .iter()
                    .any(|d| host == d || host.ends_with(&format!(".{d}")))
            })
    })
}
pub fn html_text(body: &str) -> String {
    let doc = scraper::Html::parse_document(body);
    let selector = scraper::Selector::parse("body").unwrap();
    let root = doc
        .select(&selector)
        .next()
        .unwrap_or_else(|| doc.root_element());
    root.descendants()
        .filter_map(|n| {
            if n.ancestors().any(|a| {
                a.value().as_element().is_some_and(|e| {
                    ["script", "style", "noscript", "nav", "footer", "header"].contains(&e.name())
                })
            }) {
                None
            } else {
                n.value()
                    .as_text()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}
pub fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub(crate) fn apply_mooc_completion(events: &mut [Event], items: &[SourceItem]) {
    for event in events {
        if event.manually_edited
            || !matches!(event.status.as_str(), "active" | "review")
            || !event.source_ids.iter().any(|id| id.starts_with("mooc:"))
            || !matches!(
                event.category,
                Category::MoocQuiz
                    | Category::MoocAssignment
                    | Category::Exam
                    | Category::PeerReview
            )
        {
            continue;
        }
        let mut known = None;
        for item in items
            .iter()
            .filter(|item| event.source_ids.iter().any(|id| id == &item.id))
        {
            if let Some(attempts) = attempts_for_event(&event.title, &item.text) {
                known = Some(known.map_or(attempts, |current: u32| current.max(attempts)));
            }
        }
        if known.is_some_and(|attempts| attempts >= 1) {
            event.status = "completed".into();
            event.uncertain = false;
        }
    }
}
pub(crate) fn attempts_for_event(title: &str, text: &str) -> Option<u32> {
    let (rows, page) = split_mooc_text(text);
    let mut best_len = 0usize;
    let mut hits: Vec<(Option<u32>, String)> = Vec::new();
    let mut anchors = Vec::new();
    if let Some(rows) = &rows {
        for row in rows {
            let attempts = used_attempts(row);
            for key in ["pathTitle", "title"] {
                let needle = row.get(key).and_then(Value::as_str).unwrap_or("").trim();
                if needle.is_empty() {
                    continue;
                }
                anchors.push(needle.to_string());
                if !loose_contains(title, needle) {
                    continue;
                }
                let len = loose_len(needle);
                if len > best_len {
                    best_len = len;
                    hits.clear();
                    hits.push((attempts, needle.to_string()));
                } else if len == best_len {
                    hits.push((attempts, needle.to_string()));
                }
            }
        }
    }
    if hits.is_empty() {
        if rows.as_ref().is_some_and(|rows| !rows.is_empty()) || title.trim().is_empty() {
            return None;
        }
        return page_attempts(page, title.trim(), &[]);
    }
    let mut combined = None;
    for (json_attempts, needle) in &hits {
        let others: Vec<&str> = anchors
            .iter()
            .map(String::as_str)
            .filter(|anchor| anchor.trim() != needle.as_str())
            .collect();
        let page_attempts = page_attempts(page, needle, &others);
        let attempts = match (json_attempts, page_attempts) {
            (Some(left), Some(right)) => Some((*left).max(right)),
            (Some(left), None) => Some(*left),
            (None, Some(right)) => Some(right),
            (None, None) => None,
        };
        if let Some(attempts) = attempts {
            combined = Some(combined.map_or(attempts, |current: u32| current.max(attempts)));
        }
    }
    combined
}
fn split_mooc_text(text: &str) -> (Option<Vec<Value>>, &str) {
    let (head, page) = text.split_once("\n\n").unwrap_or((text, ""));
    let head = head.trim();
    if head.starts_with('[') {
        if let Ok(rows) = serde_json::from_str::<Vec<Value>>(head) {
            return (Some(rows), page);
        }
    }
    (None, text)
}
fn used_attempts(row: &Value) -> Option<u32> {
    const KEYS: [&str; 7] = [
        "usedTryCount",
        "usedTimes",
        "submitCount",
        "userSubmitCount",
        "answerFormCount",
        "finishedTimes",
        "userTryCount",
    ];
    let source = if row.get("attempts").is_some() {
        &row["attempts"]
    } else {
        row
    };
    let mut best = None;
    for key in KEYS {
        let Some(value) = source.get(key) else {
            continue;
        };
        let parsed = value
            .as_u64()
            .map(|n| n.min(u64::from(u32::MAX)) as u32)
            .or_else(|| value.as_i64().filter(|n| *n >= 0).map(|n| n as u32))
            .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()));
        if let Some(attempts) = parsed {
            best = Some(best.map_or(attempts, |current: u32| current.max(attempts)));
        }
    }
    best
}
fn loose_contains(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    !needle.is_empty()
        && (haystack.contains(needle) || {
            let folded = fold_space(haystack);
            let probe = fold_space(needle);
            !probe.is_empty() && folded.contains(&probe)
        })
}
fn loose_len(needle: &str) -> usize {
    needle.trim().chars().filter(|c| !c.is_whitespace()).count()
}
fn fold_space(value: &str) -> String {
    value.chars().filter(|c| !c.is_whitespace()).collect()
}
fn find_span(haystack: &str, needle: &str) -> Option<(usize, usize)> {
    let needle = needle.trim();
    if needle.is_empty() {
        return None;
    }
    if let Some(start) = haystack.find(needle) {
        return Some((start, start + needle.len()));
    }
    let pattern = needle
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| regex::escape(&c.to_string()))
        .collect::<Vec<_>>()
        .join(r"\s*");
    if pattern.is_empty() {
        return None;
    }
    regex::Regex::new(&pattern)
        .ok()?
        .find(haystack)
        .map(|found| (found.start(), found.end()))
}
fn page_attempts(page: &str, needle: &str, others: &[&str]) -> Option<u32> {
    let (_, end) = find_span(page, needle)?;
    let rest = page.get(end..)?;
    let limit = rest
        .char_indices()
        .nth(80)
        .map(|(index, _)| end + index)
        .unwrap_or(page.len());
    let mut stop = limit;
    for other in others {
        if let Some((start, _)) = find_span(rest, other) {
            stop = stop.min(end + start);
        }
    }
    attempts_in_page(page.get(end..stop).unwrap_or(""))
}
fn attempts_in_page(window: &str) -> Option<u32> {
    let numbered =
        regex::Regex::new(r"(?:已作答|作答次数|提交次数|有效提交)\s*[:：]?\s*(\d+)\s*次?").ok()?;
    let mut best = None;
    for matched in numbered.captures_iter(window) {
        if let Ok(attempts) = matched[1].parse::<u32>() {
            best = Some(best.map_or(attempts, |current: u32| current.max(attempts)));
        }
    }
    if best.is_some() {
        return best;
    }
    if window.contains("未作答") || window.contains("尚未作答") {
        return Some(0);
    }
    if window.contains("已作答") || window.contains("已提交") || window.contains("查看答卷")
    {
        return Some(1);
    }
    None
}
pub fn course(paths: &Paths, c: &Course) -> Result<Collected> {
    if !c.enabled {
        bail!("课程未选中，不读取课程内容");
    }
    let mut url = url::Url::parse(&c.url)?;
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| k != "tid")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    url.set_query(None);
    url.query_pairs_mut()
        .extend_pairs(pairs)
        .append_pair("tid", &c.term_id);
    let result = crate::browser::run(
        paths,
        "mooc",
        url.as_str(),
        include_str!("../assets/mooc.js"),
    )?;
    if result["login"] == true {
        bail!("NeedsLogin: 请在设置中连接 MOOC 账户");
    }
    if result["ready"] != true {
        bail!("课程元数据未加载，请检查学期、选课状态或登录");
    }
    if result["term"].as_str() != Some(&c.term_id) {
        bail!("课程学期与授权不符");
    }
    if result["truncated"] == true {
        bail!("课程元数据超出上限，未提交不完整内容");
    }
    let text = result["text"].as_str().context("课程页面没有元数据")?;
    // Persist content independently of fetch time, so an unchanged course costs no model tokens.
    Ok(Collected {
        items: vec![SourceItem {
            id: format!("mooc:{}:{}", c.id, c.term_id),
            scope: format!("mooc:{}:{}", c.id, c.term_id),
            title: c.name.clone(),
            text: text.into(),
            timestamp: 0,
            timezone: default_zone(),
            url: url.into(),
            attachments: vec![],
        }],
        checkpoint: Utc::now().timestamp(),
    })
}

pub(crate) fn message_identity(scope: &str, mid: &str, timestamp: i64, m: &Value) -> String {
    let sender = m
        .get("sender_id")
        .or_else(|| m.get("sender_username"))
        .unwrap_or(&Value::Null);
    if mid.is_empty() {
        hash(format!(
            "{scope}|{timestamp}|{sender}|{}",
            m.get("content")
                .or_else(|| m.get("text"))
                .unwrap_or(&Value::Null)
        ))
    } else {
        hash(format!("{scope}|{mid}|{timestamp}|{sender}"))
    }
}

pub fn discover_courses(paths: &Paths) -> Result<Vec<Course>> {
    let result = crate::browser::run(
        paths,
        "mooc",
        "https://www.icourse163.org/home.htm#/home/course",
        include_str!("../assets/mooc_courses.js"),
    )?;
    if result["login"] == true {
        bail!("NeedsLogin: 请先连接 MOOC 并登录，再读取课程列表");
    }
    if let Some(error) = result["error"].as_str() {
        bail!("{error}");
    }
    if result["ready"] != true || result["truncated"] == true {
        bail!("课程列表未完整加载，可在 MOOC 页面确认登录或手动添加课程链接");
    }
    let courses: Vec<Course> = serde_json::from_value(result["courses"].clone())?;
    let mut validation = Settings::defaults();
    validation.courses = courses.clone();
    validation.validate()?;
    Ok(courses)
}
