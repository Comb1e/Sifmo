use crate::{config::*, model::*};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde_json::{json, Value};
use std::os::windows::process::CommandExt;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

pub fn default_codex_executable() -> std::path::PathBuf {
    // Package APIs work without permission to enumerate Program Files\WindowsApps.
    unsafe {
        use windows::{
            core::{w, PCWSTR, PWSTR},
            Win32::{Foundation::*, Storage::Packaging::Appx::*},
        };
        let (mut count, mut length) = (0, 0);
        if GetPackagesByPackageFamily(
            w!("OpenAI.Codex_2p2nqsd0c76g0"),
            &mut count,
            None,
            &mut length,
            None,
        ) == ERROR_INSUFFICIENT_BUFFER
        {
            let mut names = vec![PWSTR::null(); count as usize];
            let mut buffer = vec![0u16; length as usize];
            if GetPackagesByPackageFamily(
                w!("OpenAI.Codex_2p2nqsd0c76g0"),
                &mut count,
                Some(names.as_mut_ptr()),
                &mut length,
                Some(PWSTR(buffer.as_mut_ptr())),
            ) == ERROR_SUCCESS
            {
                for name in names {
                    let mut size = 0;
                    if GetPackagePathByFullName(PCWSTR(name.0), &mut size, None)
                        != ERROR_INSUFFICIENT_BUFFER
                    {
                        continue;
                    }
                    let mut path = vec![0u16; size as usize];
                    if GetPackagePathByFullName(
                        PCWSTR(name.0),
                        &mut size,
                        Some(PWSTR(path.as_mut_ptr())),
                    ) == ERROR_SUCCESS
                    {
                        let exe = std::path::PathBuf::from(String::from_utf16_lossy(
                            &path[..path.iter().position(|c| *c == 0).unwrap_or(path.len())],
                        ))
                        .join("app/resources/codex.exe");
                        if exe.is_file() {
                            return exe;
                        }
                    }
                }
            }
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for folder in std::env::split_paths(&paths) {
            let exe = folder.join("codex.exe");
            if exe.is_file() {
                return exe;
            }
        }
    }
    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        if let Ok(entries) =
            std::fs::read_dir(std::path::PathBuf::from(program_files).join("WindowsApps"))
        {
            let mut found: Vec<_> = entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("OpenAI.Codex_"))
                .map(|e| e.path().join("app/resources/codex.exe"))
                .filter(|p| p.is_file())
                .collect();
            found.sort();
            if let Some(exe) = found.pop() {
                return exe;
            }
        }
    }
    "codex".into()
}

pub fn choose_executable(
    configured: &std::path::Path,
    fallback: &std::path::Path,
) -> std::path::PathBuf {
    if configured.is_file() {
        configured.to_path_buf()
    } else if fallback.is_file() {
        fallback.to_path_buf()
    } else {
        configured.to_path_buf()
    }
}

/// A saved Codex package path expires when the Store updates the folder name.
pub fn usable_codex_executable(configured: &std::path::Path) -> std::path::PathBuf {
    choose_executable(configured, &default_codex_executable())
}

pub fn codex(settings: &Settings, paths: &Paths) -> Result<AccountSnapshot> {
    codex_scoped(settings, paths, None)
}
pub fn codex_scoped(
    settings: &Settings,
    paths: &Paths,
    home: Option<&std::path::Path>,
) -> Result<AccountSnapshot> {
    let executable = usable_codex_executable(&settings.accounts.codex_executable);
    let mut command = Command::new(&executable);
    if let Some(home) = home {
        command.env("CODEX_HOME", home);
    }
    let mut child = command
        .args(["app-server", "--listen", "stdio://"])
        .current_dir(&paths.root)
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("NeedsSetup: 未找到可用的 Codex CLI")?;
    let job = match crate::process::ProcessJob::attach(&child) {
        Ok(job) => job,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    let result = (|| -> Result<AccountSnapshot> {
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                if line.len() > 1024 * 1024 {
                    break;
                }
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if tx.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        let mut request = |id: u32, method: &str, params: Value| -> Result<Value> {
            writeln!(
                stdin,
                "{}",
                json!({"id":id,"method":method,"params":params})
            )?;
            stdin.flush()?;
            let start = Instant::now();
            loop {
                let v = rx
                    .recv_timeout(Duration::from_secs(25).saturating_sub(start.elapsed()))
                    .context("Codex 账户读取超时")?;
                if v["id"].as_u64() == Some(id as u64) {
                    if v.get("error").is_some() {
                        bail!("Codex 账户接口不可用，请重新登录或更新 CLI");
                    }
                    if id == 1 {
                        writeln!(stdin, "{}", json!({"method":"initialized","params":{}}))?;
                        stdin.flush()?;
                    }
                    return Ok(v["result"].clone());
                }
                if start.elapsed() > Duration::from_secs(25) {
                    bail!("Codex 账户读取超时");
                }
            }
        };
        request(
            1,
            "initialize",
            json!({"clientInfo":{"name":crate::config::APP_ID,"title":crate::config::APP_NAME,"version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":false}}),
        )?;
        let account = request(2, "account/read", json!({"refreshToken":false}))?;
        if account["account"].is_null() || account["account"]["type"] == "apiKey" {
            bail!("NeedsLogin: Codex 需要 ChatGPT 账户登录");
        }
        let limits = request(3, "account/rateLimits/read", json!({}))?;
        let name = account["account"]["email"]
            .as_str()
            .unwrap_or("已连接账户")
            .to_string();
        let mut snapshot = parse_codex_limits(&limits, &name, Utc::now().timestamp())?;
        if home.is_none() && paths.profile("codex-billing").exists() {
            if let Ok(page) = crate::browser::run(
                paths,
                "codex-billing",
                "https://chatgpt.com/#settings/Account",
                include_str!("../assets/account.js"),
            ) {
                if page["login"] != true {
                    if let Ok(billing) =
                        parse_account_evidence("Codex", &[page], snapshot.fetched_at)
                    {
                        snapshot.membership_date = billing.membership_date;
                        snapshot.membership_kind = billing.membership_kind;
                        snapshot.period_start = billing.period_start;
                    }
                }
            }
        }
        Ok(snapshot)
    })();
    job.terminate();
    let _ = child.wait();
    result
}
pub fn parse_codex_limits(value: &Value, account: &str, now: i64) -> Result<AccountSnapshot> {
    let mut resets = Vec::new();
    let buckets: Vec<(&str, &Value)> = if let Some(map) = value["rateLimitsByLimitId"].as_object() {
        map.iter().map(|(k, v)| (k.as_str(), v)).collect()
    } else if !value["rateLimits"].is_null() {
        vec![("codex", &value["rateLimits"])]
    } else {
        bail!("Codex 没有返回订阅额度窗口");
    };
    for (id, bucket) in buckets {
        for (window, label) in [("primary", "主额度"), ("secondary", "附加额度")] {
            // Identify the weekly window by its returned duration, never by bucket position.
            if bucket[window]["windowDurationMins"].as_i64() != Some(CODEX_WEEKLY_WINDOW_MINUTES) {
                continue;
            }
            if let Some(reset) = bucket[window]["resetsAt"]
                .as_i64()
                .filter(|r| *r > 0 && DateTime::from_timestamp(*r, 0).is_some())
            {
                resets.push(Quota {
                    id: format!("{id}:{window}"),
                    label: format!(
                        "{} · 每周额度 · {label}",
                        bucket["limitName"].as_str().unwrap_or(id)
                    ),
                    resets_at: reset,
                    window_minutes: bucket[window]["windowDurationMins"].as_i64(),
                    used_percent: bucket[window]["usedPercent"].as_f64(),
                });
            }
        }
    }
    Ok(AccountSnapshot {
        provider: "Codex".into(),
        account: account.into(),
        fetched_at: now,
        resets,
        ..Default::default()
    })
}
pub fn grok(paths: &Paths) -> Result<AccountSnapshot> {
    let settings = Settings::load(paths)?;
    let auth = crate::grok::auth_path(&settings.accounts)?;
    if auth.is_file() {
        return crate::grok::read(&auth);
    }
    if !settings.accounts.grok_auth_file.as_os_str().is_empty() {
        bail!("NeedsSetup: 找不到指定的 Grok auth.json，请检查账户配置");
    }
    let mut evidence = Vec::new();
    let mut any = false;
    let mut login_required = false;
    let mut first_error = None;
    for url in [
        "https://grok.com/?_s=usage",
        "https://grok.com/?_s=billing",
        "https://grok.com/dashboard/billing",
    ] {
        match crate::browser::run(paths, "grok", url, include_str!("../assets/account.js")) {
            Ok(v) => {
                if v["login"] == true {
                    login_required = true;
                    continue;
                }
                any = true;
                evidence.push(v);
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if !any {
        if !login_required {
            if let Some(error) = first_error {
                bail!("Grok 页面读取失败：{error}");
            }
        }
        bail!("NeedsLogin: 请连接 grok.com 账户");
    }
    parse_account_evidence("Grok", &evidence, Utc::now().timestamp())
}
pub fn parse_account_evidence(
    provider: &str,
    pages: &[Value],
    now: i64,
) -> Result<AccountSnapshot> {
    let mut account = AccountSnapshot {
        provider: provider.into(),
        account: "已连接账户".into(),
        fetched_at: now,
        ..Default::default()
    };
    for page in pages {
        if let Some(times) = page["times"].as_array() {
            for time in times {
                if let (Some(raw), Some(context)) =
                    (time["value"].as_str(), time["context"].as_str())
                {
                    if let Ok(date) = DateTime::parse_from_rfc3339(raw) {
                        apply_evidence(&mut account, context, Moment::instant(date.timestamp()));
                    } else if NaiveDate::parse_from_str(raw, "%Y-%m-%d").is_ok() {
                        apply_evidence(
                            &mut account,
                            context,
                            Moment {
                                value: raw.into(),
                                date_only: true,
                            },
                        );
                    }
                }
            }
        }
        if let Some(lines) = page["evidence"].as_array() {
            for line in lines.iter().filter_map(Value::as_str) {
                if let Some(date) = parse_account_date(line) {
                    apply_evidence(&mut account, line, date);
                }
            }
        }
    }
    account.resets.sort_by_key(|q| q.resets_at);
    account.resets.dedup_by_key(|q| q.resets_at);
    if account.resets.is_empty() && account.membership_date.is_none() {
        bail!("账户页面没有可确定的日期，请使用手动账户日期");
    }
    Ok(account)
}
fn apply_evidence(a: &mut AccountSnapshot, text: &str, m: Moment) {
    let lower = text.to_lowercase();
    if lower.contains("reset") || lower.contains("重置") {
        if m.date_only {
            return;
        }
        if let Ok(t) = m.timestamp(chrono_tz::Asia::Shanghai) {
            a.resets.push(Quota {
                id: format!("observed:{t}"),
                label: "用量额度".into(),
                resets_at: t,
                window_minutes: None,
                used_percent: None,
            });
        }
    } else if lower.contains("renew") || lower.contains("billing") || lower.contains("续费") {
        a.membership_date = Some(m);
        a.membership_kind = "renewal".into();
    } else if lower.contains("expir") || lower.contains("access until") || lower.contains("到期")
    {
        a.membership_date = Some(m);
        a.membership_kind = "expiry".into();
    }
}
pub fn parse_account_date(text: &str) -> Option<Moment> {
    let iso = regex::Regex::new(
        r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:\d{2})",
    )
    .unwrap();
    if let Some(m) = iso.find(text) {
        return DateTime::parse_from_rfc3339(m.as_str())
            .ok()
            .map(|d| Moment::instant(d.timestamp()));
    }
    let numeric =
        regex::Regex::new(r"(\d{4})[-年](\d{1,2})[-月](\d{1,2})(?:日)?(?:[ ,]+(\d{1,2}):(\d{2}))?")
            .unwrap();
    if let Some(c) = numeric.captures(text) {
        let date =
            NaiveDate::from_ymd_opt(c[1].parse().ok()?, c[2].parse().ok()?, c[3].parse().ok()?)?;
        if c.get(4).is_none() {
            return Some(Moment {
                value: date.to_string(),
                date_only: true,
            });
        }
        // A timed page value must explicitly declare its timezone to be trustworthy.
        let offset = if text.contains("UTC") || text.contains("GMT") {
            chrono_tz::UTC
        } else if text.contains("北京时间") || text.contains("CST") {
            chrono_tz::Asia::Shanghai
        } else {
            return None;
        };
        let dt = date.and_hms_opt(c[4].parse().ok()?, c[5].parse().ok()?, 0)?;
        return offset
            .from_local_datetime(&dt)
            .single()
            .map(|d| Moment::instant(d.timestamp()));
    }
    if regex::Regex::new(r"\d{1,2}:\d{2}").unwrap().is_match(text) {
        return None;
    }
    let english = regex::Regex::new(r"[A-Za-z]+ \d{1,2}, \d{4}").unwrap();
    for fmt in ["%B %d, %Y", "%b %d, %Y"] {
        if let Some(m) = english.find(text) {
            if let Ok(date) = NaiveDate::parse_from_str(m.as_str(), fmt) {
                return Some(Moment {
                    value: date.to_string(),
                    date_only: true,
                });
            }
        }
    }
    None
}
