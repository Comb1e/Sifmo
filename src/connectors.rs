use crate::{
    config::*,
    model::*,
    store::{ChatCursor, Store},
};
use anyhow::{bail, Context, Result};
use chrono::{Datelike, Days, FixedOffset, Months, NaiveDate, TimeZone, Utc};
use regex::Regex;
use serde_json::{json, Value};
use std::{fs, sync::OnceLock, time::Duration as Timeout};

pub struct Collected {
    pub items: Vec<SourceItem>,
    pub checkpoint: i64,
    pub chat_cursor: Option<ChatCursor>,
    pub note: String,
}
pub struct ChatWindow {
    pub since: i64,
    pub until: i64,
}
pub fn next_chat_window(cursor: Option<&ChatCursor>, now: i64, floor: i64) -> ChatWindow {
    let floor = floor.max(0);
    match cursor {
        None => ChatWindow {
            since: floor,
            until: now.max(floor),
        },
        Some(cursor) => ChatWindow {
            since: cursor.covered_through.max(0).max(floor),
            until: cursor
                .pending_before
                .map(|bound| bound.saturating_sub(1))
                .unwrap_or(now),
        },
    }
}
pub(crate) fn lookback_date(now: i64, months: u32) -> NaiveDate {
    let today = shanghai_date(now).unwrap_or_else(|| Utc::now().date_naive());
    today
        .checked_sub_months(Months::new(months))
        .unwrap_or(today)
}
pub(crate) fn lookback_floor(now: i64, months: u32) -> i64 {
    let date = lookback_date(now, months);
    shanghai_midnight(date.year() as u32, date.month(), date.day())
}
pub(crate) fn within_lookback(item: &SourceItem, start: NaiveDate) -> bool {
    if item.timestamp > 0 {
        return shanghai_date(item.timestamp).is_some_and(|day| day >= start);
    }
    match heading_horizon(&item.title) {
        Some(day) => day >= start,
        None => true,
    }
}
fn shanghai_date(timestamp: i64) -> Option<NaiveDate> {
    let offset = FixedOffset::east_opt(8 * 3600)?;
    chrono::DateTime::from_timestamp(timestamp, 0)
        .map(|instant| instant.with_timezone(&offset).date_naive())
}
pub fn advance_chat_cursor(
    previous: Option<&ChatCursor>,
    until: i64,
    timestamps: &[i64],
    reached_end: bool,
) -> ChatCursor {
    let pending = previous.and_then(|cursor| cursor.pending_before);
    let no_progress = pending.is_some_and(|bound| timestamps.iter().all(|stamp| *stamp >= bound));
    if reached_end || timestamps.is_empty() || no_progress {
        let held = previous
            .and_then(|cursor| cursor.held_through)
            .unwrap_or(until);
        let newest = timestamps.iter().copied().max().unwrap_or(held);
        let covered = previous.map(|cursor| cursor.covered_through).unwrap_or(0);
        ChatCursor {
            covered_through: held.max(newest).max(covered),
            pending_before: None,
            held_through: None,
        }
    } else {
        let oldest = timestamps.iter().copied().min().unwrap_or(until);
        let newest = timestamps.iter().copied().max().unwrap_or(oldest);
        let held = previous
            .and_then(|cursor| cursor.held_through)
            .unwrap_or(newest)
            .max(newest);
        ChatCursor {
            covered_through: previous.map(|cursor| cursor.covered_through).unwrap_or(0),
            pending_before: Some(oldest),
            held_through: Some(held),
        }
    }
}
pub fn format_chat_read(cursor: Option<&ChatCursor>, zone: chrono_tz::Tz) -> String {
    let Some(cursor) = cursor else {
        return "尚未读取".into();
    };
    if cursor.pending_before.is_some() {
        let stamp = cursor.held_through.unwrap_or(cursor.covered_through);
        if stamp <= 0 {
            return "更早的记录仍在读取".into();
        }
        return format!(
            "已读到 {}，更早的仍在读取",
            Moment::instant(stamp).label(zone)
        );
    }
    if cursor.covered_through <= 0 {
        return "尚未读取".into();
    }
    format!(
        "已读到 {}",
        Moment::instant(cursor.covered_through).label(zone)
    )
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
        if g.provider == "qq" {
            refresh_qq_database(
                g,
                Timeout::from_secs(s.qq_prepare_seconds),
                s.max_response_bytes,
            )?;
        }
        let scope = self.scope();
        let previous = db.chat_cursor(&scope)?;
        let until_now = Utc::now().timestamp();
        let floor = lookback_floor(until_now, crate::config::OTHER_LOOKBACK_MONTHS);
        let window = next_chat_window(previous.as_ref(), until_now, floor);
        if window.until < window.since {
            let cursor = advance_chat_cursor(previous.as_ref(), window.since, &[], true);
            return Ok(Collected {
                items: Vec::new(),
                checkpoint: cursor.covered_through,
                chat_cursor: Some(cursor),
                note: "更早的记录已超出一年，不再追溯".into(),
            });
        }
        let since = window.since;
        let until = window.until;
        let date = since.to_string();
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
        let mut seen = Vec::new();
        let mut offset = 0;
        let mut reached_end = false;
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
                if timestamp > until || (since > 0 && timestamp < since) {
                    continue;
                }
                let identity = message_identity(&scope, &mid, timestamp, m);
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
                seen.push(timestamp);
            }
            if messages.len() < 200 {
                reached_end = true;
                break;
            }
            offset += 200;
            if offset >= s.max_items_per_run {
                break;
            }
        }
        let mut skipped_images = 0;
        if g.provider == "wechat" {
            let (images, skipped) = wechat_images(g, s, &environment, since, until)?;
            items.extend(images);
            skipped_images = skipped;
        }
        let cursor = advance_chat_cursor(previous.as_ref(), until, &seen, reached_end);
        let mut note = if cursor.pending_before.is_some() {
            "本次读取达到上限，已记下进度，下次继续更早的记录".to_string()
        } else {
            let label = Moment::instant(cursor.covered_through).label(chrono_tz::Asia::Shanghai);
            format!("已读到 {label}，之后只读取新的消息")
        };
        if skipped_images > 0 {
            note.push_str(&format!("；{skipped_images} 张图片因缺少解码密钥未收入"));
        }
        let checkpoint = cursor.covered_through;
        Ok(Collected {
            items,
            checkpoint,
            chat_cursor: Some(cursor),
            note,
        })
    }
}
pub(crate) fn cli_failure(g: &Group, output: &crate::process::Captured) -> String {
    if g.provider != "wechat" {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail =
            if stderr.contains("file is not a database") || stderr.contains("already exists") {
                "数据库副本已过期"
            } else if stderr.contains("解密失败") || stderr.contains("sqlcipher") {
                "数据库解密失败，请重新准备账户"
            } else {
                "请完成本地初始化或重新登录"
            };
        return format!("NeedsSetup: 连接器退出码 {}，{detail}", output.code);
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
#[derive(serde::Deserialize)]
struct QqBinding {
    source_path: String,
    source_size: u64,
    source_modified_secs: Option<u64>,
}
/// The decrypted copy matches the live QQ database. A newer write with the same
/// size still counts as stale, because QQ preallocates the file.
pub(crate) fn qq_decrypt_is_current(profile: &std::path::Path) -> bool {
    let decrypted = profile.join("decrypted").join("nt_msg_decrypted.db");
    let binding_path = profile
        .join("decrypted")
        .join("nt_msg_decrypted.binding.json");
    if !decrypted.is_file() {
        return false;
    }
    let Some(binding) = fs::read_to_string(&binding_path)
        .ok()
        .and_then(|text| serde_json::from_str::<QqBinding>(&text).ok())
    else {
        return false;
    };
    let source = std::path::Path::new(&binding.source_path);
    let Ok(meta) = fs::metadata(source) else {
        return false;
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs());
    let canonical = fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
    canonical.to_string_lossy() == binding.source_path
        && meta.len() == binding.source_size
        && modified == binding.source_modified_secs
}
pub(crate) fn qq_decrypt_sidecars(profile: &std::path::Path) -> [std::path::PathBuf; 3] {
    let decrypted = profile.join("decrypted").join("nt_msg_decrypted.db");
    [
        decrypted.clone(),
        std::path::PathBuf::from(format!("{}-wal", decrypted.display())),
        std::path::PathBuf::from(format!("{}-shm", decrypted.display())),
    ]
}
/// Move a stale plaintext database aside. `sqlcipher_export` fails when the
/// destination already has tables, and a failed export must not discard the
/// previous copy.
pub(crate) fn park_stale_qq_decrypt(
    profile: &std::path::Path,
) -> Result<Vec<(std::path::PathBuf, std::path::PathBuf)>> {
    let mut parked = Vec::new();
    for path in qq_decrypt_sidecars(profile) {
        if !path.is_file() {
            continue;
        }
        let aside = std::path::PathBuf::from(format!("{}.stale", path.display()));
        if aside.is_file() {
            fs::remove_file(&aside)?;
        }
        fs::rename(&path, &aside)?;
        parked.push((path, aside));
    }
    Ok(parked)
}
pub(crate) fn restore_parked_files(parked: &[(std::path::PathBuf, std::path::PathBuf)]) {
    for (path, aside) in parked.iter().rev() {
        if path.is_file() {
            let _ = fs::remove_file(path);
        }
        let _ = fs::rename(aside, path);
    }
}
fn refresh_qq_database(group: &Group, timeout: Timeout, limit: usize) -> Result<()> {
    if qq_decrypt_is_current(&group.profile) {
        return Ok(());
    }
    let parked = park_stale_qq_decrypt(&group.profile)?;
    // Init is not a group history query, so it must not carry the group gate.
    let output = crate::process::capture(
        &group.executable,
        &[
            "init".into(),
            "--account".into(),
            group.account.clone(),
            "--consent-decrypt".into(),
            "--json".into(),
        ],
        &group.profile,
        &[
            (
                "CALENDAR_CONNECTOR_HOME",
                group.profile.to_string_lossy().into_owned(),
            ),
            ("CALENDAR_ACCOUNT", group.account.clone()),
        ],
        None,
        timeout,
        limit,
    );
    let current = qq_decrypt_is_current(&group.profile);
    if !current {
        restore_parked_files(&parked);
    } else {
        for (_, aside) in &parked {
            let _ = fs::remove_file(aside);
        }
    }
    match output {
        Ok(captured) if captured.success && current => Ok(()),
        Ok(captured) => bail!("{}", cli_failure(group, &captured)),
        Err(error) => Err(error),
    }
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedGroup {
    pub conversation_id: String,
    pub name: String,
}
pub fn parse_group_list(provider: &str, value: &Value, limit: usize) -> Result<Vec<ListedGroup>> {
    let (rows, total) = if let Some(rows) = value.as_array() {
        (rows, rows.len())
    } else {
        let rows = value
            .get("groups")
            .and_then(Value::as_array)
            .or_else(|| value.get("contacts").and_then(Value::as_array))
            .context("群列表缺少数组")?;
        let total = value
            .get("total")
            .and_then(Value::as_u64)
            .map(|count| count as usize)
            .unwrap_or(rows.len());
        (rows, total)
    };
    if limit == 0 || rows.len() >= limit || total > rows.len() {
        bail!("群列表达到上限，未保存不完整的列表");
    }
    let mut listed = Vec::new();
    for row in rows {
        let Some((id, name)) = listed_identity(provider, row) else {
            continue;
        };
        if listed
            .iter()
            .any(|group: &ListedGroup| group.conversation_id == id)
        {
            continue;
        }
        listed.push(ListedGroup {
            conversation_id: id,
            name,
        });
    }
    Ok(listed)
}
fn listed_identity(provider: &str, row: &Value) -> Option<(String, String)> {
    if provider == "wechat" {
        let username = row
            .get("username")
            .and_then(Value::as_str)
            .or_else(|| row.get("id").and_then(Value::as_str))?;
        if !username.ends_with("@chatroom") || !valid_wechat_group(username) {
            return None;
        }
        let display = row
            .get("display")
            .and_then(Value::as_str)
            .or_else(|| row.get("name").and_then(Value::as_str))
            .unwrap_or(username)
            .trim();
        let name = if display.is_empty() {
            username.to_string()
        } else {
            display.to_string()
        };
        return Some((username.to_string(), name));
    }
    if row
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind != "group")
    {
        return None;
    }
    let raw = row.get("id").and_then(Value::as_str)?;
    let id = raw.strip_prefix("group:").unwrap_or(raw).to_string();
    if !valid_qq_group(&id) {
        return None;
    }
    let name = row
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .trim();
    let name = if name.is_empty() {
        id.clone()
    } else {
        name.to_string()
    };
    Some((id, name))
}
fn apply_listed_account(group: &mut Group, account: &ChatAccount, name: &str) {
    group.name = name.to_string();
    group.executable = account.executable.clone();
    group.profile = account.profile.clone();
    group.sha256 = account.sha256.clone();
    group.attachment_roots = account.attachment_roots.clone();
}
fn unique_wechat_name(
    groups: &[Group],
    account: &ChatAccount,
    item: &ListedGroup,
) -> Option<usize> {
    if account.provider != "wechat" {
        return None;
    }
    let mut matches = groups.iter().enumerate().filter(|(_, group)| {
        group.provider == account.provider
            && group.account == account.account
            && !group.conversation_id.ends_with("@chatroom")
            && group.conversation_id.trim() == item.name
    });
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index)
}
pub fn merge_listed_groups(groups: &mut Vec<Group>, account: &ChatAccount, listed: &[ListedGroup]) {
    // An empty result is a failed read, not proof the account has no groups.
    if !listed.is_empty() {
        groups.retain(|group| {
            group.provider != account.provider
                || group.account != account.account
                || group.enabled
                || listed
                    .iter()
                    .any(|item| item.conversation_id == group.conversation_id)
        });
    }
    for item in listed {
        if let Some(existing) = groups.iter_mut().find(|group| {
            group.provider == account.provider
                && group.account == account.account
                && group.conversation_id == item.conversation_id
        }) {
            apply_listed_account(existing, account, &item.name);
        } else if let Some(index) = unique_wechat_name(groups, account, item) {
            groups[index].conversation_id = item.conversation_id.clone();
            apply_listed_account(&mut groups[index], account, &item.name);
        } else {
            groups.push(Group {
                provider: account.provider.clone(),
                account: account.account.clone(),
                conversation_id: item.conversation_id.clone(),
                name: item.name.clone(),
                executable: account.executable.clone(),
                profile: account.profile.clone(),
                sha256: account.sha256.clone(),
                attachment_roots: account.attachment_roots.clone(),
                enabled: false,
            });
        }
    }
}
pub fn list_groups(
    account: &ChatAccount,
    limit: usize,
    max_bytes: usize,
) -> Result<Vec<ListedGroup>> {
    let limit_text = limit.to_string();
    let args = if account.provider == "qq" {
        vec![
            "contacts".into(),
            "--kind".into(),
            "group".into(),
            "--limit".into(),
            limit_text,
            "--json".into(),
        ]
    } else if account.provider == "wechat" {
        vec![
            "groups".into(),
            "--limit".into(),
            limit_text,
            "--json".into(),
        ]
    } else {
        bail!("未知聊天平台");
    };
    let home = account.profile.to_string_lossy().into_owned();
    let output = crate::process::capture(
        &account.executable,
        &args,
        &account.profile,
        &[
            ("CALENDAR_CONNECTOR_HOME", home.clone()),
            ("CALENDAR_ACCOUNT", account.account.clone()),
        ],
        None,
        Timeout::from_secs(120),
        max_bytes,
    );
    if account.provider == "wechat" {
        let _ = crate::process::bounded(
            &account.executable,
            &["daemon".into(), "stop".into()],
            &account.profile,
            &[("CALENDAR_CONNECTOR_HOME", home)],
            None,
            Timeout::from_secs(5),
            65536,
        );
    }
    let output = output?;
    if !output.success {
        bail!(
            "NeedsSetup: 获取群列表失败（退出码 {}），请先初始化并登录该账户",
            output.code
        );
    }
    let value: Value = serde_json::from_slice(&output.stdout).context("群列表不是 JSON")?;
    parse_group_list(&account.provider, &value, limit)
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

pub(crate) fn wechat_image_skipped(stderr: &str) -> bool {
    stderr.contains("image AES key") || stderr.contains("V2 .dat")
}
fn wechat_images(
    g: &Group,
    s: &Settings,
    environment: &[(&str, String)],
    since: i64,
    until: i64,
) -> Result<(Vec<SourceItem>, usize)> {
    let mut items = Vec::new();
    let mut skipped = 0;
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
                let extracted = crate::process::capture(
                    &g.executable,
                    &args,
                    &g.profile,
                    environment,
                    None,
                    Timeout::from_secs(60),
                    s.max_response_bytes,
                )?;
                if !extracted.success {
                    if wechat_image_skipped(&String::from_utf8_lossy(&extracted.stderr)) {
                        skipped += 1;
                        continue;
                    }
                    bail!("微信图片未解码，保留检查点等待重试");
                }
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
            break;
        }
    }
    Ok((items, skipped))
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
            items = items_from_body(
                &String::from_utf8_lossy(&r.bytes),
                source,
                s.max_source_items,
            );
        }
    }
    // A real bulletin already has its own items. Search only fills a thin page.
    if items.len() < 2 && s.deepseek.discovery {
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
    let start = lookback_date(now, crate::config::PUBLIC_LOOKBACK_MONTHS);
    items.retain(|item| within_lookback(item, start));
    Ok(Collected {
        items,
        checkpoint: now,
        chat_cursor: None,
        note: String::new(),
    })
}
pub(crate) fn items_from_body(body: &str, source: &PublicSource, limit: usize) -> Vec<SourceItem> {
    if limit == 0 {
        return Vec::new();
    }
    let body = body.trim_start_matches('\u{feff}').trim();
    if let Some(items) = feed_items(body, source, limit) {
        return items;
    }
    html_items(body, source, limit)
}
fn feed_items(body: &str, source: &PublicSource, limit: usize) -> Option<Vec<SourceItem>> {
    let doc = roxmltree::Document::parse(body).ok()?;
    let root = doc.root_element();
    if !root.has_tag_name("rss") && !root.has_tag_name("feed") {
        return None;
    }
    let mut items = Vec::new();
    for node in doc
        .descendants()
        .filter(|node| node.has_tag_name("item") || node.has_tag_name("entry"))
    {
        if items.len() >= limit {
            break;
        }
        let title = xml_text(node, &["title"]);
        let url = xml_link(node);
        if title.is_empty() || !official_url(&url, &source.domains) {
            continue;
        }
        let detail = html_text(&xml_text(node, &["description", "summary", "content"]));
        items.push(source_item(
            source,
            &format!("public:{}:{}", source.id, hash(&url)),
            &title,
            &format!("{title}\n{detail}"),
            xml_time(node),
            &url,
        ));
    }
    Some(items)
}
fn html_items(body: &str, source: &PublicSource, limit: usize) -> Vec<SourceItem> {
    let doc = scraper::Html::parse_document(body);
    let cards = update_cards(&doc, source, limit);
    if cards.len() >= 2 {
        return cards;
    }
    let region = content_html(&doc);
    let sections = dated_sections(&region, source, limit);
    if sections.len() >= 2 {
        return sections;
    }
    let months = month_releases(&doc, source, limit);
    if months.len() >= 2 {
        return months;
    }
    let links = news_links(&doc, source, limit);
    if links.len() >= 2 {
        return links;
    }
    let text = {
        let focused = scraper::Html::parse_document(&region);
        let selector = scraper::Selector::parse("body").unwrap();
        focused
            .select(&selector)
            .next()
            .map(visible_text)
            .unwrap_or_else(|| html_text(&region))
    };
    if text.chars().count() > 150 {
        vec![source_item(
            source,
            &format!("public:{}:listing", source.id),
            &source.name,
            &truncate(&text, 45000),
            0,
            &source.url,
        )]
    } else {
        Vec::new()
    }
}
fn update_cards(doc: &scraper::Html, source: &PublicSource, limit: usize) -> Vec<SourceItem> {
    let selector = scraper::Selector::parse("[data-component-part]").unwrap();
    let mut label = String::new();
    let mut title = None;
    let mut items = Vec::new();
    for element in doc.select(&selector) {
        match element.value().attr("data-component-part") {
            Some("update-label") => label = element_text(element),
            Some("update-description") => title = Some(element_text(element)),
            Some("update-content") => {
                let heading = title.take();
                let body = element_text(element);
                let stamp = announcement_time(&format!(
                    "{label} {} {body}",
                    heading.as_deref().unwrap_or("")
                ));
                label.clear();
                let Some(heading) = heading else {
                    continue;
                };
                if heading.chars().count() < 4 || body.chars().count() < 20 {
                    continue;
                }
                items.push(source_item(
                    source,
                    &format!(
                        "public:{}:{}",
                        source.id,
                        hash(format!("{}\n{heading}", source.url))
                    ),
                    &truncate(&heading, 120),
                    &truncate(&format!("{heading}\n{body}"), 4000),
                    stamp,
                    &source.url,
                ));
                if items.len() >= limit {
                    break;
                }
            }
            _ => {}
        }
    }
    items
}
fn news_links(doc: &scraper::Html, source: &PublicSource, limit: usize) -> Vec<SourceItem> {
    let selector = scraper::Selector::parse("a[href]").unwrap();
    let mut seen = std::collections::HashSet::new();
    let mut items = Vec::new();
    for anchor in doc.select(&selector) {
        let Some(href) = anchor.value().attr("href") else {
            continue;
        };
        let Some(url) = resolve_https(&source.url, href) else {
            continue;
        };
        if !seen.insert(url.clone()) || !official_url(&url, &source.domains) || !article_path(&url)
        {
            continue;
        }
        let title = element_text(anchor);
        let length = title.chars().count();
        if !(12..=160).contains(&length) {
            continue;
        }
        items.push(source_item(
            source,
            &format!("public:{}:{}", source.id, hash(&url)),
            &title,
            &title,
            announcement_time(&title),
            &url,
        ));
        if items.len() >= limit {
            break;
        }
    }
    items
}
fn dated_sections(html: &str, source: &PublicSource, limit: usize) -> Vec<SourceItem> {
    let doc = scraper::Html::parse_document(html);
    let headings = heading_nodes(&doc);
    let dated: Vec<usize> = headings
        .iter()
        .enumerate()
        .filter(|(_, heading)| is_dated_heading(**heading))
        .map(|(index, _)| index)
        .collect();
    let mut items = Vec::new();
    for (slot, index) in dated.iter().enumerate() {
        let title = element_text(headings[*index]);
        let stop = dated.get(slot + 1).copied().map(|next| headings[next]);
        let body = text_until(headings[*index], stop, false);
        if body.chars().count() < 30 {
            continue;
        }
        items.push(bulletin_item(
            source,
            &title,
            &body,
            announcement_time(&title),
        ));
        if items.len() >= limit {
            break;
        }
    }
    items
}
fn month_releases(doc: &scraper::Html, source: &PublicSource, limit: usize) -> Vec<SourceItem> {
    let nodes = heading_nodes(doc);
    let mut months = Vec::new();
    for (index, heading) in nodes.iter().enumerate() {
        if heading.value().name() != "h2" {
            continue;
        }
        if let Some((month, year)) = english_month_heading(&element_text(*heading)) {
            months.push((index, month, year));
        }
    }
    if months.len() < 2 {
        return Vec::new();
    }
    // Month headings run newest first. A bare month above "December 2025" is the next year.
    fill_month_years(&mut months);
    let mut items = Vec::new();
    for (slot, (index, month, year)) in months.iter().enumerate() {
        let end = months
            .get(slot + 1)
            .map(|(next, _, _)| *next)
            .unwrap_or(nodes.len());
        let group: Vec<_> = nodes.iter().take(end).skip(index + 1).copied().collect();
        for (offset, heading) in group.iter().enumerate() {
            if heading.value().name() != "h3" {
                continue;
            }
            let title = element_text(*heading);
            if !(4..=120).contains(&title.chars().count())
                || english_month_heading(&title).is_some()
            {
                continue;
            }
            let stop = group
                .iter()
                .skip(offset + 1)
                .find(|el| el.value().name() == "h3")
                .copied();
            let body = text_until(*heading, stop, true);
            if body.chars().count() < 30 {
                continue;
            }
            let stamp = match (year, day_near(*heading, *month)) {
                (Some(year), Some(day)) if *year > 0 => {
                    shanghai_midnight(*year as u32, *month, day)
                }
                _ => 0,
            };
            items.push(bulletin_item(source, &title, &body, stamp));
            if items.len() >= limit {
                return items;
            }
        }
    }
    items
}
fn bulletin_item(source: &PublicSource, title: &str, body: &str, timestamp: i64) -> SourceItem {
    let prefix: String = body.chars().take(80).collect();
    source_item(
        source,
        &format!(
            "public:{}:{}",
            source.id,
            hash(format!("{}\n{title}\n{prefix}", source.url))
        ),
        title,
        &truncate(&format!("{title}\n{body}"), 4000),
        timestamp,
        &source.url,
    )
}
fn fill_month_years(months: &mut [(usize, u32, Option<i32>)]) {
    let Some(boundary) = months.iter().position(|(_, _, year)| year.is_some()) else {
        return;
    };
    let mut year = months[boundary].2.unwrap_or(0);
    let mut month = months[boundary].1;
    for slot in months[..boundary].iter_mut().rev() {
        if slot.1 < month {
            year += 1;
        }
        slot.2 = Some(year);
        month = slot.1;
    }
    let mut year = months[boundary].2.unwrap_or(0);
    let mut month = months[boundary].1;
    for slot in months.iter_mut().skip(boundary + 1) {
        if let Some(explicit) = slot.2 {
            year = explicit;
            month = slot.1;
            continue;
        }
        if slot.1 > month {
            year -= 1;
        }
        slot.2 = Some(year);
        month = slot.1;
    }
}
fn heading_nodes(doc: &scraper::Html) -> Vec<scraper::ElementRef<'_>> {
    let selector = scraper::Selector::parse(
        "h1, h2, h3, [class~='heading-h1'], [class~='heading-h2'], [class~='heading-h3']",
    )
    .unwrap();
    doc.select(&selector).filter(|el| !in_chrome(*el)).collect()
}
fn is_dated_heading(el: scraper::ElementRef) -> bool {
    is_heading_element(el) && {
        let title = element_text(el);
        title.chars().count() <= 80 && date_hits(&title) > 0
    }
}
fn is_heading_element(el: scraper::ElementRef) -> bool {
    matches!(el.value().name(), "h1" | "h2" | "h3")
        || ["heading-h1", "heading-h2", "heading-h3"]
            .iter()
            .any(|class| has_class(el, class))
}
fn has_class(el: scraper::ElementRef, class: &str) -> bool {
    el.value()
        .attr("class")
        .is_some_and(|value| value.split_whitespace().any(|token| token == class))
}
fn in_chrome(el: scraper::ElementRef) -> bool {
    el.ancestors().any(|ancestor| {
        ancestor.value().as_element().is_some_and(|element| {
            ["script", "style", "noscript", "nav", "footer", "header"].contains(&element.name())
        })
    })
}
fn text_until(
    heading: scraper::ElementRef,
    stop: Option<scraper::ElementRef>,
    stop_at_headings: bool,
) -> String {
    let mut parts = Vec::new();
    let mut cursor = heading;
    for _ in 0..8 {
        let mut sibling = next_element(cursor);
        while let Some(current) = sibling {
            if stop.is_some_and(|end| current.id() == end.id())
                || stops_section(current, stop_at_headings)
            {
                return clean_text(&parts.join(" "));
            }
            if contains_section_end(current, stop, stop_at_headings) {
                return clean_text(&parts.join(" "));
            }
            let text = element_text(current);
            if !text.is_empty() {
                parts.push(text);
            }
            if parts.iter().map(String::len).sum::<usize>() > 12000 {
                return clean_text(&parts.join(" "));
            }
            sibling = next_element(current);
        }
        let Some(parent) = parent_element(cursor) else {
            break;
        };
        cursor = parent;
    }
    clean_text(&parts.join(" "))
}
fn stops_section(el: scraper::ElementRef, stop_at_headings: bool) -> bool {
    is_dated_heading(el) || (stop_at_headings && matches!(el.value().name(), "h2" | "h3"))
}
fn contains_section_end(
    el: scraper::ElementRef,
    stop: Option<scraper::ElementRef>,
    stop_at_headings: bool,
) -> bool {
    el.descendants()
        .filter_map(scraper::ElementRef::wrap)
        .any(|child| {
            stop.is_some_and(|end| child.id() == end.id()) || stops_section(child, stop_at_headings)
        })
}
fn next_element(el: scraper::ElementRef) -> Option<scraper::ElementRef> {
    el.next_siblings().find_map(scraper::ElementRef::wrap)
}
fn parent_element(el: scraper::ElementRef) -> Option<scraper::ElementRef> {
    el.parent().and_then(scraper::ElementRef::wrap)
}
fn day_near(heading: scraper::ElementRef, month: u32) -> Option<u32> {
    let mut node = heading;
    for _ in 0..5 {
        if let Some(day) = month_day(&previous_text(node), month) {
            return Some(day);
        }
        node = parent_element(node)?;
    }
    None
}
fn previous_text(el: scraper::ElementRef) -> String {
    el.prev_siblings()
        .find_map(scraper::ElementRef::wrap)
        .map(element_text)
        .unwrap_or_default()
}
fn month_day(text: &str, month: u32) -> Option<u32> {
    let name = MONTH_NAMES
        .get(month.wrapping_sub(1) as usize)?
        .to_ascii_lowercase();
    let lower = text.to_ascii_lowercase();
    let at = lower.rfind(&name)?;
    let rest = text.get(at + name.len()..)?.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let day = digits.parse::<u32>().ok()?;
    (1..=31).contains(&day).then_some(day)
}
fn english_month_heading(text: &str) -> Option<(u32, Option<i32>)> {
    let mut parts = text.split_whitespace();
    let name = parts.next()?;
    let month = MONTH_NAMES
        .iter()
        .position(|month| month.eq_ignore_ascii_case(name))? as u32
        + 1;
    let year = match parts.next() {
        None => None,
        Some(token) if token.len() == 4 && parts.next().is_none() => {
            Some(token.parse::<i32>().ok()?)
        }
        Some(_) => return None,
    };
    Some((month, year))
}
const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
fn content_html(doc: &scraper::Html) -> String {
    let selector = scraper::Selector::parse(
        "[data-reader-article], article, main, .markdown-body, .doc-content, .article-content, .doc-article, .doc-article-content",
    )
    .unwrap();
    let mut best: Option<(usize, usize, String)> = None;
    for node in doc.select(&selector) {
        let text = visible_text(node);
        let hits = date_hits(&text);
        let len = text.chars().count();
        if len < 200 {
            continue;
        }
        let tighter = best.as_ref().is_none_or(|(best_hits, best_len, _)| {
            hits > *best_hits || (hits == *best_hits && len < *best_len)
        });
        if tighter {
            best = Some((hits, len, node.inner_html()));
        }
    }
    best.filter(|item| item.0 >= 1)
        .map(|item| item.2)
        .unwrap_or_else(|| doc.root_element().inner_html())
}
fn source_item(
    source: &PublicSource,
    id: &str,
    title: &str,
    text: &str,
    timestamp: i64,
    url: &str,
) -> SourceItem {
    SourceItem {
        id: id.to_string(),
        scope: source.id.clone(),
        title: title.trim().to_string(),
        text: text.trim().to_string(),
        timestamp,
        timezone: default_zone(),
        url: url.to_string(),
        attachments: vec![],
    }
}
fn xml_raw(node: roxmltree::Node) -> String {
    let mut out = String::new();
    for child in node.children() {
        if let Some(text) = child.text() {
            out.push_str(text);
        } else if child.is_element() {
            out.push_str(&xml_raw(child));
        }
    }
    out
}
fn xml_text(node: roxmltree::Node, names: &[&str]) -> String {
    node.children()
        .find(|child| names.iter().any(|name| child.has_tag_name(*name)))
        .map(xml_raw)
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn xml_link(node: roxmltree::Node) -> String {
    for child in node.children().filter(|child| child.has_tag_name("link")) {
        let text = xml_raw(child)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("");
        if text.starts_with("https://") {
            return text;
        }
        if let Some(href) = child
            .attribute("href")
            .filter(|href| href.starts_with("https://"))
        {
            return href.to_string();
        }
    }
    String::new()
}
fn xml_time(node: roxmltree::Node) -> i64 {
    for name in ["pubDate", "updated", "published", "date"] {
        let text = xml_text(node, &[name]);
        if text.is_empty() {
            continue;
        }
        if let Ok(parsed) = chrono::DateTime::parse_from_rfc2822(&text) {
            return parsed.timestamp();
        }
        if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(&text) {
            return parsed.timestamp();
        }
    }
    0
}
fn resolve_https(base: &str, href: &str) -> Option<String> {
    if href.starts_with('#') || href.starts_with("javascript:") {
        return None;
    }
    let joined = url::Url::parse(base).ok()?.join(href).ok()?;
    if joined.scheme() != "https" {
        return None;
    }
    let mut clean = joined;
    clean.set_fragment(None);
    Some(clean.to_string())
}
fn article_path(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|parts| parts.filter(|part| !part.is_empty()).collect())
        .unwrap_or_default();
    let markers = [
        "news",
        "blog",
        "posts",
        "articles",
        "stories",
        "announcement",
        "announcements",
    ];
    let Some(position) = segments.iter().position(|part| {
        markers
            .iter()
            .any(|marker| part.eq_ignore_ascii_case(marker))
    }) else {
        return false;
    };
    let Some(slug) = segments.get(position + 1) else {
        return false;
    };
    let slug = slug.to_ascii_lowercase();
    slug.len() >= 8
        && !slug.ends_with(".xml")
        && !slug.ends_with(".rss")
        && ![
            "announcements",
            "features",
            "index",
            "product",
            "policy",
            "partnerships",
            "rss",
            "feed",
        ]
        .contains(&slug.as_str())
}
fn heading_horizon(title: &str) -> Option<NaiveDate> {
    let found = bulletin_dates().find(title)?;
    let value = found.as_str();
    if !value.contains(['-', '年', '.']) && value.len() == 6 {
        let year: i32 = value.get(..4)?.parse().ok()?;
        let month: u32 = value.get(4..)?.parse().ok()?;
        return month_end(year, month);
    }
    let numbers: Vec<u32> = Regex::new(r"\d+")
        .unwrap()
        .find_iter(value)
        .filter_map(|part| part.as_str().parse().ok())
        .collect();
    if numbers.len() >= 3 {
        return NaiveDate::from_ymd_opt(numbers[0] as i32, numbers[1], numbers[2]);
    }
    if numbers.len() == 2 {
        return month_end(numbers[0] as i32, numbers[1]);
    }
    None
}
fn month_end(year: i32, month: u32) -> Option<NaiveDate> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    first
        .checked_add_months(Months::new(1))?
        .checked_sub_days(Days::new(1))
}
fn announcement_time(text: &str) -> i64 {
    let Some((start, end)) = dated_spans(text).into_iter().next() else {
        return 0;
    };
    let value = &text[start..end];
    let numbers: Vec<u32> = Regex::new(r"\d+")
        .unwrap()
        .find_iter(value)
        .filter_map(|part| part.as_str().parse().ok())
        .collect();
    if numbers.len() < 3 {
        return 0;
    }
    shanghai_midnight(numbers[0], numbers[1], numbers[2])
}
fn shanghai_midnight(year: u32, month: u32, day: u32) -> i64 {
    let Some(date) = NaiveDate::from_ymd_opt(year as i32, month, day) else {
        return 0;
    };
    let Some(time) = date.and_hms_opt(0, 0, 0) else {
        return 0;
    };
    let Some(offset) = FixedOffset::east_opt(8 * 3600) else {
        return 0;
    };
    offset
        .from_local_datetime(&time)
        .single()
        .map(|instant| instant.timestamp())
        .unwrap_or(0)
}
fn date_hits(text: &str) -> usize {
    dated_spans(text).len()
}
fn dated_spans(text: &str) -> Vec<(usize, usize)> {
    bulletin_dates()
        .find_iter(text)
        .filter(|found| {
            let value = found.as_str();
            if value.contains(['-', '年', '.']) {
                return true;
            }
            text[found.end()..]
                .chars()
                .next()
                .is_none_or(|next| !next.is_ascii_digit())
        })
        .map(|found| (found.start(), found.end()))
        .collect()
}
fn bulletin_dates() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(concat!(
            r"\d{4}-\d{1,2}-\d{1,2}",
            r"|\d{4}\s*年\s*\d{1,2}\s*月\s*\d{1,2}\s*日",
            r"|\d{4}\s*年\s*\d{1,2}\s*月",
            r"|\d{4}\.\d{1,2}\.\d{1,2}",
            r"|20\d{2}(?:0[1-9]|1[0-2])"
        ))
        .unwrap()
    })
}
fn element_text(element: scraper::ElementRef) -> String {
    clean_text(&visible_text(element))
}
fn clean_text(text: &str) -> String {
    text.replace(['\u{200b}', '\u{feff}'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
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
    doc.select(&selector)
        .next()
        .map(visible_text)
        .unwrap_or_else(|| visible_text(doc.root_element()))
}
fn visible_text(root: scraper::ElementRef) -> String {
    root.descendants()
        .filter_map(|node| {
            if node.ancestors().any(|ancestor| {
                ancestor.value().as_element().is_some_and(|element| {
                    ["script", "style", "noscript", "nav", "footer", "header"]
                        .contains(&element.name())
                })
            }) {
                None
            } else {
                node.value()
                    .as_text()
                    .map(|text| text.trim())
                    .filter(|text| !text.is_empty())
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}
pub fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn is_mooc_event(event: &Event) -> bool {
    event.source_ids.iter().any(|id| id.starts_with("mooc:"))
}
fn canonical_mooc_title(title: &str) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    title
        .rsplit_once(" MOOC ")
        .map(|(_, rest)| rest.trim())
        .filter(|rest| rest.chars().count() >= 2)
        .unwrap_or(&title)
        .to_string()
}
#[derive(Clone, PartialEq, Eq)]
enum MoocTime {
    Instant(i64),
    Date(String),
}
fn mooc_zone(event: &Event) -> chrono_tz::Tz {
    event.timezone.parse().unwrap_or(chrono_tz::Asia::Shanghai)
}
fn mooc_moment(moment: &Moment, zone: chrono_tz::Tz) -> Option<MoocTime> {
    if moment.date_only {
        return Some(MoocTime::Date(moment.value.trim().to_string()));
    }
    moment.timestamp(zone).ok().map(MoocTime::Instant)
}
fn mooc_field(moment: &Option<Moment>, zone: chrono_tz::Tz) -> Option<MoocTime> {
    moment.as_ref().and_then(|moment| mooc_moment(moment, zone))
}
fn mooc_due(end: &Option<MoocTime>, deadline: &Option<MoocTime>) -> Option<MoocTime> {
    end.clone().or_else(|| deadline.clone())
}
/// The same course task, including a second copy whose clock is written as
/// `Z`, `+00:00`, or Beijing time, or whose title repeats the course name.
fn same_mooc_task(a: &Event, b: &Event) -> bool {
    if a.category != b.category || !is_mooc_event(a) || !is_mooc_event(b) {
        return false;
    }
    let share_source = a
        .source_ids
        .iter()
        .any(|id| id.starts_with("mooc:") && b.source_ids.iter().any(|other| other == id));
    if !share_source || canonical_mooc_title(&a.title) != canonical_mooc_title(&b.title) {
        return false;
    }
    let zone_a = mooc_zone(a);
    let zone_b = mooc_zone(b);
    let fields = [
        (mooc_field(&a.start, zone_a), mooc_field(&b.start, zone_b)),
        (mooc_field(&a.end, zone_a), mooc_field(&b.end, zone_b)),
        (
            mooc_field(&a.deadline, zone_a),
            mooc_field(&b.deadline, zone_b),
        ),
    ];
    let mut shared = false;
    for (left, right) in &fields {
        match (left, right) {
            (Some(left), Some(right)) if left != right => return false,
            (Some(_), Some(_)) => shared = true,
            _ => {}
        }
    }
    if shared
        || fields
            .iter()
            .all(|(left, right)| left.is_none() && right.is_none())
    {
        return true;
    }
    matches!(
        (
            mooc_due(&fields[1].0, &fields[2].0),
            mooc_due(&fields[1].1, &fields[2].1)
        ),
        (Some(left), Some(right)) if left == right
    )
}
fn mooc_time_token(event: &Event) -> String {
    let zone = mooc_zone(event);
    let start = mooc_field(&event.start, zone);
    let end = mooc_field(&event.end, zone);
    let deadline = mooc_field(&event.deadline, zone);
    let due = mooc_due(&end, &deadline);
    let extra = match (&end, &deadline) {
        (Some(end), Some(deadline)) if end != deadline => Some(deadline.clone()),
        _ => None,
    };
    format!(
        "{}|{}|{}",
        mooc_time_label(start.as_ref()),
        mooc_time_label(due.as_ref()),
        mooc_time_label(extra.as_ref())
    )
}
fn mooc_time_label(time: Option<&MoocTime>) -> String {
    match time {
        Some(MoocTime::Instant(time)) => format!("t:{time}"),
        Some(MoocTime::Date(date)) => format!("d:{date}"),
        None => "-".into(),
    }
}
pub(crate) fn stable_mooc_id(event: &Event) -> String {
    let mut sources: Vec<_> = event
        .source_ids
        .iter()
        .filter(|id| id.starts_with("mooc:"))
        .cloned()
        .collect();
    sources.sort();
    let category = serde_json::to_string(&event.category).unwrap_or_default();
    format!(
        "extracted:{}",
        hash(format!(
            "{}|{category}|{}|{}",
            sources.join(","),
            canonical_mooc_title(&event.title),
            mooc_time_token(event)
        ))
    )
}
fn find_mooc_root(parent: &mut [usize], mut index: usize) -> usize {
    while parent[index] != index {
        let next = parent[parent[index]];
        parent[index] = next;
        index = parent[index];
    }
    index
}
fn mooc_groups(events: &[Event]) -> Vec<Vec<usize>> {
    let indexes: Vec<usize> = (0..events.len())
        .filter(|&index| is_mooc_event(&events[index]))
        .collect();
    let mut parent: Vec<usize> = (0..indexes.len()).collect();
    for left in 0..indexes.len() {
        for right in (left + 1)..indexes.len() {
            if same_mooc_task(&events[indexes[left]], &events[indexes[right]]) {
                let root = find_mooc_root(&mut parent, left);
                let child = find_mooc_root(&mut parent, right);
                parent[child] = root;
            }
        }
    }
    let mut groups = vec![Vec::new(); indexes.len()];
    for index in 0..indexes.len() {
        groups[find_mooc_root(&mut parent, index)].push(indexes[index]);
    }
    groups.retain(|group| !group.is_empty());
    groups
}
fn filled_mooc_times(event: &Event) -> u8 {
    u8::from(event.start.is_some())
        + u8::from(event.end.is_some())
        + u8::from(event.deadline.is_some())
}
fn preferred_mooc_index(events: &[Event], group: &[usize], prefer_stable: bool) -> usize {
    group
        .iter()
        .copied()
        .max_by(|&left, &right| {
            let rank = |index: usize| {
                let event = &events[index];
                (
                    u8::from(event.manually_edited),
                    u8::from(event.status != "dismissed"),
                    u8::from(prefer_stable && event.id == stable_mooc_id(event)),
                    filled_mooc_times(event),
                    event.title.chars().count(),
                    event.notes.chars().count(),
                )
            };
            rank(left)
                .cmp(&rank(right))
                .then(events[right].id.cmp(&events[left].id))
        })
        .unwrap_or(group[0])
}
/// One model reply can describe the outline and the course page as two tasks.
/// Both copies become one row whose id no longer depends on that reply's order.
pub(crate) fn collapse_mooc_batch(events: &mut Vec<Event>) {
    let groups = mooc_groups(events);
    let mut skip = vec![false; events.len()];
    for group in groups {
        let keep = preferred_mooc_index(events, &group, false);
        let preserved = group.iter().find_map(|&index| {
            let id = &events[index].id;
            (!id.is_empty() && !id.starts_with("extracted:")).then(|| id.clone())
        });
        events[keep].id = preserved.unwrap_or_else(|| stable_mooc_id(&events[keep]));
        for index in group {
            if index != keep {
                skip[index] = true;
            }
        }
    }
    let mut index = 0;
    events.retain(|_| {
        let keep = !skip[index];
        index += 1;
        keep
    });
}
/// Older reads stored the same task once per spelling of its clock. Leave one
/// row and hide the rest, including a copy already marked complete by hand.
/// A completed copy keeps the task completed unless that surviving row was edited.
pub(crate) fn settle_mooc_duplicates(events: &mut [Event]) {
    for group in mooc_groups(events) {
        if group.len() < 2 {
            continue;
        }
        let keep = preferred_mooc_index(events, &group, true);
        let completed = group
            .iter()
            .any(|&index| !events[index].manually_edited && events[index].status == "completed");
        if completed
            && !events[keep].manually_edited
            && matches!(events[keep].status.as_str(), "active" | "review")
        {
            events[keep].status = "completed".into();
            events[keep].uncertain = false;
        }
        let keep_id = events[keep].id.clone();
        for index in group {
            if events[index].id != keep_id && events[index].status != "dismissed" {
                events[index].status = "dismissed".into();
            }
        }
    }
}
pub(crate) fn apply_mooc_completion(events: &mut [Event], items: &[SourceItem]) {
    for event in events {
        if event.manually_edited {
            continue;
        }
        // Peer review is a window. Submitting the homework does not complete it,
        // and an earlier completion pass is cleared on the next MOOC read.
        if event.category == Category::PeerReview {
            if event.status == "completed" {
                event.status = "active".into();
            }
            continue;
        }
        if !matches!(event.status.as_str(), "active" | "review")
            || !event.source_ids.iter().any(|id| id.starts_with("mooc:"))
            || !matches!(
                event.category,
                Category::MoocQuiz | Category::MoocAssignment | Category::Exam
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
        chat_cursor: None,
        note: String::new(),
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
