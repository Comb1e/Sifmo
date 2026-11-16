//! 思源学堂 2.0 todos, read through the XJTU WebVPN session.
use crate::{config::SYXT_TODO_LIMIT, model::*};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone};
use serde_json::Value;
use std::collections::HashSet;

/// Published WebVPN host ciphertext for `lms.xjtu.edu.cn`.
/// The prefix is the hex IV `wrdvpnisthebest!`; the suffix is the ohmyXJTU test vector.
const LMS_CIPHER: &str = "77726476706e69737468656265737421fcfa52d23f3a7c45300d8db9d6562d";

pub fn login_url() -> String {
    proxied("/user/index")
}

pub fn todos_url() -> String {
    proxied("/api/todos?no-intercept=true")
}

fn proxied(path: &str) -> String {
    format!("https://webvpn.xjtu.edu.cn/https/{LMS_CIPHER}{path}")
}

pub fn collect(paths: &crate::config::Paths) -> Result<Vec<Event>> {
    let script = include_str!("../assets/syxt_todos.js").replace("__SYXT_TODO_URL__", &todos_url());
    let result = crate::browser::run(paths, "syxt", &login_url(), &script)?;
    if result["login"] == true {
        bail!("NeedsLogin: 请在设置中连接思源学堂");
    }
    if result["ready"] != true {
        bail!("思源学堂待办未加载");
    }
    if let Some(error) = result["error"].as_str() {
        if !error.is_empty() {
            bail!("待办读取失败");
        }
    }
    events_from_todo_body(
        result["status"].as_i64().unwrap_or(0),
        result["body"].as_str().unwrap_or(""),
        result["truncated"] == true,
    )
}

pub fn events_from_todo_body(status: i64, body: &str, truncated: bool) -> Result<Vec<Event>> {
    if truncated {
        bail!("待办列表不完整，未保存");
    }
    if status == 401 || status == 403 || looks_like_login(body) {
        bail!("NeedsLogin: 请在设置中连接思源学堂");
    }
    let value: Value = serde_json::from_str(body).context("待办接口没有返回列表")?;
    let rows = todo_rows(&value)?;
    if rows.len() > SYXT_TODO_LIMIT {
        bail!("待办超过上限，未保存不完整的列表");
    }
    let mut events = Vec::with_capacity(rows.len());
    let mut seen = HashSet::new();
    for (index, row) in rows.iter().enumerate() {
        let event = one_todo(index + 1, row)?;
        if !seen.insert(event.id.clone()) {
            bail!("待办标识重复，未保存");
        }
        events.push(event);
    }
    Ok(events)
}

fn looks_like_login(body: &str) -> bool {
    let trimmed = body.trim_start();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return false;
    }
    let head: String = trimmed.chars().take(1500).collect();
    head.contains("登录")
        || head.contains("统一身份认证")
        || head.to_ascii_lowercase().contains("webvpn")
}

fn todo_rows(value: &Value) -> Result<&Vec<Value>> {
    if let Some(rows) = value.as_array() {
        return Ok(rows);
    }
    let object = value.as_object().context("待办列表缺失，未保存")?;
    for key in ["todo_list", "todos", "todo"] {
        if let Some(rows) = object.get(key) {
            return rows.as_array().context("待办列表缺失，未保存");
        }
    }
    bail!("待办列表缺失，未保存")
}

fn one_todo(index: usize, row: &Value) -> Result<Event> {
    let row = row
        .as_object()
        .with_context(|| format!("第 {index} 项不是待办，未保存"))?;
    let id = token(row.get("id")).with_context(|| format!("第 {index} 项缺少标识，未保存"))?;
    let kind = match row.get("type") {
        None | Some(Value::Null) => "todo".to_string(),
        Some(value) => {
            token(Some(value)).with_context(|| format!("第 {index} 项类型无效，未保存"))?
        }
    };
    let title = text_field(row.get("title"));
    if title.is_empty() {
        bail!("第 {index} 项缺少标题，未保存");
    }
    let course = text_field(row.get("course_name").or_else(|| row.get("course")));
    let full = if course.is_empty() {
        title
    } else {
        format!("{course} · {title}")
    };
    if full.chars().count() > 1000 {
        bail!("第 {index} 项标题过长，未保存");
    }
    let deadline = optional_moment(row.get("end_time").or_else(|| row.get("deadline")))
        .with_context(|| format!("第 {index} 项截止时间无法识别，未保存"))?;
    let start = optional_moment(row.get("start_time"))
        .with_context(|| format!("第 {index} 项开始时间无法识别，未保存"))?;
    let course_id = row.get("course_id").and_then(|value| token(Some(value)));
    let source_url = match course_id.as_deref() {
        Some(course_id)
            if course_id.chars().all(|c| c.is_ascii_digit())
                && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            proxied(&format!("/course/{course_id}/learning-activity#/{id}"))
        }
        _ => login_url(),
    };
    let event = Event {
        id: format!("syxt:{kind}:{id}"),
        title: full,
        category: Category::SyxtTodo,
        start,
        end: None,
        deadline,
        quota_window_minutes: None,
        timezone: default_zone(),
        status: if marked_done(row) {
            "completed".into()
        } else {
            "active".into()
        },
        uncertain: false,
        notes: type_label(&kind).into(),
        source_ids: vec!["syxt".into()],
        source_url,
        manually_edited: false,
    };
    event.validate()?;
    Ok(event)
}

fn text_field(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn token(value: Option<&Value>) -> Option<String> {
    let text = match value? {
        Value::String(text) => text.trim().to_string(),
        Value::Number(number) => number.as_i64().filter(|n| *n >= 0).map(|n| n.to_string())?,
        _ => return None,
    };
    if (1..=64).contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Some(text)
    } else {
        None
    }
}

fn optional_moment(value: Option<&Value>) -> Result<Option<Moment>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => parse_moment_text(text),
        Some(Value::Number(number)) => {
            let raw = number.as_i64().context("待办时间无法识别，未保存")?;
            if raw == 0 {
                return Ok(None);
            }
            if raw < 0 {
                bail!("待办时间无法识别，未保存");
            }
            let seconds = if raw > 10_000_000_000 {
                raw / 1000
            } else {
                raw
            };
            Ok(Some(Moment::instant(seconds)))
        }
        _ => bail!("待办时间无法识别，未保存"),
    }
}

fn parse_moment_text(text: &str) -> Result<Option<Moment>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.len() == 10 && NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok() {
        return Ok(Some(Moment {
            value: text.to_string(),
            date_only: true,
        }));
    }
    if let Ok(parsed) = DateTime::parse_from_rfc3339(text) {
        return Ok(Some(Moment {
            value: parsed.to_rfc3339(),
            date_only: false,
        }));
    }
    let naive = [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ]
    .iter()
    .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok());
    let Some(naive) = naive else {
        bail!("待办时间无法识别，未保存");
    };
    let aware = chrono_tz::Asia::Shanghai
        .from_local_datetime(&naive)
        .single()
        .context("待办时间在时区中有歧义，未保存")?;
    Ok(Some(Moment {
        value: aware.to_rfc3339(),
        date_only: false,
    }))
}

fn marked_done(row: &serde_json::Map<String, Value>) -> bool {
    ["completed", "is_submitted", "submitted"]
        .into_iter()
        .any(|key| flag(row.get(key)))
        || ["user_submit_count", "submit_count"]
            .into_iter()
            .any(|key| row.get(key).and_then(Value::as_i64).unwrap_or(0) > 0)
        || ["submission_status", "submit_status"]
            .into_iter()
            .any(|key| done_word(row.get(key).and_then(Value::as_str).unwrap_or("")))
}

fn flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(done)) => *done,
        Some(Value::Number(number)) => number.as_i64().unwrap_or(0) > 0,
        Some(Value::String(text)) => done_word(text),
        _ => false,
    }
}

fn done_word(text: &str) -> bool {
    matches!(
        text.trim(),
        "submitted" | "finished" | "done" | "completed" | "已提交" | "已完成" | "已交"
    )
}

fn type_label(kind: &str) -> &'static str {
    match kind {
        "homework" => "作业",
        "exam" => "测试",
        "forum" => "讨论",
        "questionnaire" => "问卷",
        "material" => "资料",
        "rollcall" => "签到",
        "classroom" => "课堂",
        _ => "待办",
    }
}
