//! Account-scoped, native subscription readers. No model or resident helper.
use crate::{config::*, model::*, store::Store};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, sync::OnceLock};

mod readers;
#[cfg(test)]
mod tests;

#[derive(Debug, Deserialize)]
pub struct Registry {
    pub reference_revision: String,
    pub card_height: i32,
    pub card_gap: i32,
    pub visible_cards: usize,
    pub copilot_client_id: String,
    pub providers: Vec<Provider>,
}
#[derive(Debug, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub base: String,
    pub billing: String,
}
pub fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        serde_json::from_str(include_str!("../config/subscriptions.json"))
            .expect("subscription registry")
    })
}
pub fn provider(id: &str) -> Result<&'static Provider> {
    registry()
        .providers
        .iter()
        .find(|p| p.id == id)
        .context("NeedsSetup: 未知订阅供应商")
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    pub provider: String,
    pub alias: String,
    pub enabled: bool,
    pub visible: bool,
    pub archived: bool,
    pub base_url: String,
    pub auth_file: PathBuf,
    pub executable: PathBuf,
    pub organization: String,
    pub project: String,
    pub identity: String,
    pub revision: u64,
    pub billing_profile: String,
}
impl Default for Entry {
    fn default() -> Self {
        Self {
            id: String::new(),
            provider: String::new(),
            alias: String::new(),
            enabled: true,
            visible: true,
            archived: false,
            base_url: String::new(),
            auth_file: PathBuf::new(),
            executable: PathBuf::new(),
            organization: String::new(),
            project: String::new(),
            identity: String::new(),
            revision: 0,
            billing_profile: String::new(),
        }
    }
}
impl Entry {
    pub fn name(&self) -> String {
        let name = provider(&self.provider)
            .map(|p| p.name.as_str())
            .unwrap_or(&self.provider);
        if self.alias.is_empty() {
            name.into()
        } else {
            format!("{name} · {}", self.alias)
        }
    }
    pub fn scope(&self) -> String {
        format!("subscription:{}", self.id)
    }
    pub fn balance_only(&self, snapshot: &Snapshot) -> bool {
        // GLM can fall back to a currency balance even though it is configured as a plan.
        provider(&self.provider).is_ok_and(|p| p.kind == "balance")
            || (snapshot.membership.renews_at.is_none()
                && snapshot.membership.expires_at.is_none()
                && !snapshot.metrics.is_empty()
                && snapshot.metrics.iter().all(|m| {
                    matches!(m.unit.as_str(), "CNY" | "USD")
                        && m.remaining.is_some()
                        && m.total.is_none()
                        && m.used_percent.is_none()
                        && !m.unlimited
                        && m.resets_at.is_none()
                        && m.reset_date.is_none()
                }))
    }
    pub fn profile(&self) -> String {
        if self.billing_profile.is_empty() {
            format!("subscription-{}", self.id)
        } else {
            self.billing_profile.clone()
        }
    }
    pub fn secret_path(&self, paths: &Paths) -> PathBuf {
        paths
            .root
            .join("profiles")
            .join(format!("subscription-{}.protected", self.id))
    }
    pub fn validate(&self) -> Result<()> {
        provider(&self.provider)?;
        if !self.billing_profile.is_empty()
            && !self
                .billing_profile
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            bail!("账单资料目录标识无效");
        }
        if self.id.is_empty()
            || self.id.len() > 80
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            bail!("订阅标识无效");
        }
        if self.base_url.contains(['\r', '\n']) {
            bail!("接口地址无效");
        }
        if !self.base_url.is_empty() && url::Url::parse(&self.base_url)?.scheme() != "https" {
            bail!("接口仅支持 HTTPS");
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Metric {
    pub id: String,
    pub label: String,
    pub remaining: Option<f64>,
    pub total: Option<f64>,
    pub unit: String,
    pub used_percent: Option<f64>,
    pub resets_at: Option<i64>,
    pub reset_date: Option<Moment>,
    pub unlimited: bool,
    pub window_minutes: Option<i64>,
}
impl Metric {
    fn reset_key(&self) -> Option<i64> {
        self.resets_at.or_else(|| {
            self.reset_date
                .as_ref()?
                .timestamp(chrono_tz::Asia::Shanghai)
                .ok()
        })
    }
    fn reset_moment(&self) -> Option<Moment> {
        self.resets_at
            .map(Moment::instant)
            .or_else(|| self.reset_date.clone())
    }
    fn weekly(&self) -> bool {
        self.window_minutes.map_or_else(
            || matches!(self.id.as_str(), "weekly" | "每周"),
            |minutes| minutes == CODEX_WEEKLY_WINDOW_MINUTES,
        )
    }
    fn elapsed(&self, now: i64) -> bool {
        if let Some(date) = &self.reset_date {
            date.value
                < DateTime::from_timestamp(now, 0)
                    .unwrap_or_default()
                    .with_timezone(&chrono_tz::Asia::Shanghai)
                    .date_naive()
                    .to_string()
        } else {
            self.resets_at.is_some_and(|t| t <= now)
        }
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Membership {
    pub renews_at: Option<Moment>,
    pub expires_at: Option<Moment>,
    pub observed_at: i64,
    pub source: String,
    /// A valid empty response revokes previous dates; unavailable does not.
    pub verified: bool,
    pub unavailable: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub entry_id: String,
    pub identity: String,
    #[serde(default)]
    pub account_id: String,
    pub plan: String,
    pub fetched_at: i64,
    pub metrics: Vec<Metric>,
    pub membership: Membership,
    pub stale: bool,
    pub state: String,
    pub message: String,
    pub revision: u64,
}
impl Snapshot {
    pub fn reset(&self, now: i64) -> Option<&Metric> {
        self.metrics
            .iter()
            .filter(|m| m.reset_key().is_some() && !m.elapsed(now))
            .min_by_key(|m| m.reset_key())
            .or_else(|| {
                self.metrics
                    .iter()
                    .filter(|m| m.reset_key().is_some())
                    .max_by_key(|m| m.reset_key())
            })
    }
    pub fn summary(&self, now: i64) -> String {
        let metric = self.reset(now).or_else(|| self.metrics.first());
        if let Some(m) = metric {
            if m.unlimited {
                return "不限量".into();
            }
            if let Some(n) = m.remaining {
                return format!("余 {n:.2} {}", m.unit);
            }
            if let Some(n) = m.used_percent {
                return format!("余 {:.0}%", (100.0 - n).clamp(0.0, 100.0));
            }
        }
        match self.state.as_str() {
            "NeedsLogin" => "需要登录",
            "NeedsSetup" => "待配置",
            "Failed" => "读取失败",
            _ => "用量未提供",
        }
        .into()
    }
    fn reset_line(&self, now: i64) -> Option<String> {
        let metric = self.reset(now)?;
        let label = if metric.weekly() {
            "周重置"
        } else {
            "重置"
        };
        if metric.elapsed(now) {
            return Some(format!("{label}已过"));
        }
        if let (true, Some(at)) = (metric.weekly(), metric.resets_at) {
            let hours = at.saturating_sub(now) / 3600;
            return Some(if hours == 0 {
                "周重置还剩 <1 h".into()
            } else {
                format!("周重置还剩 {hours} h")
            });
        }
        let date = short_date(&metric.reset_moment()?, true)?;
        Some(format!("{label} {date}"))
    }
    fn membership_line(&self) -> Option<String> {
        let m = &self.membership;
        let (label, date) = if let Some(date) = &m.expires_at {
            ("到期", short_date(date, true)?)
        } else {
            ("续费", short_date(m.renews_at.as_ref()?, false)?)
        };
        let cached = if !self.stale && !m.unavailable.is_empty() {
            " 缓存"
        } else {
            ""
        };
        Some(format!("{label} {date}{cached}"))
    }
    pub fn card_summary(&self, entry: &Entry, now: i64) -> String {
        let mut summary = self.summary(now);
        if !entry.balance_only(self) {
            for detail in [self.reset_line(now), self.membership_line()]
                .into_iter()
                .flatten()
            {
                summary.push_str(" · ");
                summary.push_str(&detail);
            }
        }
        if self.stale && (!self.metrics.is_empty() || self.membership.verified) {
            summary.push_str(" 缓存");
        }
        summary
    }
    pub fn events(&self, entry: &Entry) -> Vec<Event> {
        let mut events = Vec::new();
        let mut add = |key: String, title: String, date: Moment, category: Category| {
            events.push(Event {
                id: format!("subscription:{}:{key}", entry.id),
                title,
                category,
                start: None,
                end: None,
                deadline: Some(date),
                quota_window_minutes: None,
                timezone: "Asia/Shanghai".into(),
                status: "active".into(),
                uncertain: false,
                notes: format!("自动读取的账户日期；账户：{}", self.identity),
                source_ids: vec![entry.scope()],
                source_url: provider(&entry.provider)
                    .map(|p| p.billing.clone())
                    .unwrap_or_default(),
                manually_edited: false,
            });
        };
        for metric in &self.metrics {
            if let Some(date) = metric.reset_moment() {
                if entry.provider == "codex"
                    && metric.window_minutes != Some(CODEX_WEEKLY_WINDOW_MINUTES)
                {
                    continue;
                }
                add(
                    format!("reset:{}:{}", metric.id, date.value),
                    format!("{} · {} 重置", entry.name(), metric.label),
                    date,
                    Category::QuotaReset,
                );
            }
        }
        if self.membership.verified {
            for (kind, label, date) in [
                ("expiry", "到期", &self.membership.expires_at),
                ("renewal", "续费", &self.membership.renews_at),
            ] {
                if let Some(date) = date {
                    add(
                        format!("{kind}:{}", date.value),
                        format!("{} 会员{label}", entry.name()),
                        date.clone(),
                        Category::Membership,
                    );
                }
            }
        }
        events
    }
}

fn short_date(date: &Moment, include_time: bool) -> Option<String> {
    if date.date_only {
        let day = NaiveDate::parse_from_str(&date.value, "%Y-%m-%d").ok()?;
        return Some(day.format("%m/%d").to_string());
    }
    let local = DateTime::parse_from_rfc3339(&date.value)
        .ok()?
        .with_timezone(&chrono_tz::Asia::Shanghai);
    let format = if include_time { "%m/%d %H:%M" } else { "%m/%d" };
    Some(local.format(format).to_string())
}

pub fn migrate_settings(settings: &mut Settings, paths: &Paths) -> Result<bool> {
    if settings.subscriptions_migrated {
        return Ok(false);
    }
    let backup = paths.root.join("backups").join("subscriptions-v1.toml");
    if paths.settings().is_file() && !backup.exists() {
        fs::create_dir_all(backup.parent().unwrap())?;
        fs::copy(paths.settings(), &backup)?;
    }
    let db = Store::open(&paths.db())?;
    for (id, name, enabled) in [
        ("codex", "Codex", settings.accounts.codex),
        ("grok", "Grok", settings.accounts.grok),
    ] {
        let previous = db.accounts()?.into_iter().find(|a| a.provider == name);
        if enabled || previous.is_some() {
            let entry = Entry {
                id: format!("legacy-{id}"),
                provider: id.into(),
                enabled,
                executable: if id == "codex" {
                    settings.accounts.codex_executable.clone()
                } else {
                    PathBuf::new()
                },
                auth_file: if id == "grok" {
                    settings.accounts.grok_auth_file.clone()
                } else {
                    PathBuf::new()
                },
                billing_profile: if id == "grok" {
                    "grok"
                } else {
                    "codex-billing"
                }
                .into(),
                ..Default::default()
            };
            if !settings.subscriptions.iter().any(|e| e.id == entry.id) {
                if let Some(a) = previous {
                    let mut snapshot = from_legacy(&a);
                    snapshot.entry_id = entry.id.clone();
                    db.migrate_subscription(&entry, &snapshot)?;
                }
                settings.subscriptions.push(entry);
            }
        }
    }
    settings.subscriptions_migrated = true;
    Ok(true)
}
pub fn from_legacy(a: &AccountSnapshot) -> Snapshot {
    Snapshot {
        identity: a.account.clone(),
        fetched_at: a.fetched_at,
        metrics: a
            .resets
            .iter()
            .filter(|q| {
                a.provider != "Codex" || q.window_minutes == Some(CODEX_WEEKLY_WINDOW_MINUTES)
            })
            .map(|q| Metric {
                id: q.id.clone(),
                label: q.label.clone(),
                resets_at: Some(q.resets_at),
                window_minutes: q.window_minutes,
                used_percent: q.used_percent,
                ..Default::default()
            })
            .collect(),
        stale: a.stale,
        state: "Ok".into(),
        ..Default::default()
    }
}
pub fn read_json(path: &std::path::Path) -> Result<Value> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .context("NeedsSetup: 请指定已登录的 CLI 凭据文件")?
        .take(ACCOUNT_RESPONSE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > ACCOUNT_RESPONSE_LIMIT {
        bail!("凭据文件超过上限");
    }
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("NeedsSetup: 凭据文件格式错误"))
}
pub fn timestamp(v: &Value) -> Option<i64> {
    let t = if let Some(s) = v.as_str() {
        if let Ok(d) = DateTime::parse_from_rfc3339(s) {
            d.timestamp()
        } else {
            return None;
        }
    } else {
        let n = v.as_i64()?;
        if n > 10_000_000_000 {
            n / 1000
        } else {
            n
        }
    };
    (t > 0 && DateTime::from_timestamp(t, 0).is_some()).then_some(t)
}
pub fn http_json(
    method: &str,
    url: &str,
    headers: &[(&str, String)],
    body: &Value,
) -> Result<Value> {
    let bytes = if method == "GET" {
        Vec::new()
    } else {
        serde_json::to_vec(body)?
    };
    let mut headers = headers.to_vec();
    headers.push(("Content-Type", "application/json".into()));
    headers.push(("Accept", "application/json".into()));
    let response = crate::http::request_without_redirect(
        method,
        url,
        &headers,
        &bytes,
        ACCOUNT_TIMEOUT_SECONDS,
        ACCOUNT_RESPONSE_LIMIT,
    )?;
    if matches!(response.status, 401 | 403) {
        bail!("NeedsLogin: 登录或访问权限已失效");
    }
    if !(200..300).contains(&response.status) {
        bail!("账户接口 HTTP {}", response.status);
    }
    serde_json::from_slice(&response.bytes).context("账户接口未返回有效 JSON")
}
pub fn collect(entry: &Entry, paths: &Paths) -> Result<Snapshot> {
    entry.validate()?;
    let mut s = readers::collect(entry, paths)?;
    s.entry_id = entry.id.clone();
    s.revision = entry.revision;
    s.fetched_at = Utc::now().timestamp();
    s.state = "Ok".into();
    if !entry.identity.is_empty() && entry.identity != s.identity {
        bail!("NeedsLogin: 凭据账户已改变，请重新连接并确认账户");
    }
    Ok(s)
}
pub fn refresh_one(entry: &Entry, paths: &Paths) -> Result<()> {
    let db = Store::open(&paths.db())?;
    let phase_key = format!("phase:{}", entry.scope());
    db.set_meta(&phase_key, "Collecting")?;
    db.status(&entry.scope(), "Running", "正在读取")?;
    let result = collect(entry, paths).and_then(|s| {
        // Reload after network work: an edit/removal must invalidate an in-flight result.
        let settings = Settings::load(paths)?;
        let current = settings
            .subscriptions
            .iter()
            .find(|e| e.id == entry.id && !e.archived)
            .context("订阅已移除")?;
        if current.revision != entry.revision || current.enabled != entry.enabled {
            bail!("订阅配置已变更，请重新刷新");
        }
        Ok(s)
    });
    db.set_meta(&phase_key, "Committing")?;
    let result = result.and_then(|s| {
        db.commit_subscription(entry, &s)?;
        Ok(s)
    });
    db.set_meta(&phase_key, "Idle")?;
    match result {
        Ok(s) => {
            db.status(
                &entry.scope(),
                "Ok",
                if s.membership.unavailable.is_empty() {
                    "已读取"
                } else {
                    "用量已读取；会员日期未提供"
                },
            )?;
            Ok(())
        }
        Err(e) => {
            let message = e.to_string();
            let state = if message.contains("NeedsLogin") {
                "NeedsLogin"
            } else if message.contains("NeedsSetup") {
                "NeedsSetup"
            } else {
                "Failed"
            };
            db.fail_subscription(entry, state, &message)?;
            Err(e)
        }
    }
}
pub fn secret(entry: &Entry, paths: &Paths) -> Result<Value> {
    let raw =
        crate::platform::unseal(&entry.secret_path(paths)).context("NeedsSetup: 请填写连接凭据")?;
    serde_json::from_str(&raw).context("NeedsSetup: 连接凭据格式错误")
}
pub fn connect_copilot(entry: &Entry, paths: &Paths) -> Result<()> {
    use std::time::{Duration, Instant};
    use windows::{
        core::PCWSTR,
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
    };
    let client = &registry().copilot_client_id;
    let start = Instant::now();
    let device = http_json(
        "POST",
        "https://github.com/login/device/code",
        &[],
        &json!({"client_id":client,"scope":"read:user"}),
    )?;
    let code = device["device_code"]
        .as_str()
        .context("GitHub 未返回设备码")?;
    let user = device["user_code"]
        .as_str()
        .context("GitHub 未返回验证码")?;
    let expires = Duration::from_secs(device["expires_in"].as_u64().unwrap_or(600).min(900));
    let mut interval = device["interval"].as_u64().unwrap_or(5).clamp(5, 60);
    unsafe {
        let message=crate::platform::wide(&format!("GitHub 验证码：{user}\n\n点击确定后在 GitHub 页面输入此码并授权，Sifmo 将等待登录完成。"));
        let title = crate::platform::wide("Sifmo · 连接 GitHub Copilot");
        if MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OKCANCEL,
        ) != IDOK
        {
            bail!("已取消连接");
        }
        let url = crate::platform::wide("https://github.com/login/device");
        ShellExecuteW(
            None,
            windows::core::w!("open"),
            PCWSTR(url.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
    while start.elapsed() < expires {
        std::thread::sleep(Duration::from_secs(interval));
        let v = http_json(
            "POST",
            "https://github.com/login/oauth/access_token",
            &[],
            &json!({"client_id":client,"device_code":code,"grant_type":"urn:ietf:params:oauth:grant-type:device_code"}),
        )?;
        if let Some(token) = v["access_token"].as_str() {
            crate::platform::seal(
                entry.secret_path(paths),
                &json!({"key":token}).to_string(),
                "Sifmo GitHub Copilot",
            )?;
            return Ok(());
        }
        match v["error"].as_str() {
            Some("authorization_pending") => {}
            Some("slow_down") => interval = (interval + 5).min(60),
            _ => bail!("NeedsLogin: GitHub 登录未完成或已取消"),
        }
    }
    bail!("NeedsLogin: GitHub 验证码已过期")
}
pub fn details(entry: &Entry, s: &Snapshot) -> String {
    let mut text = format!(
        "{}\n账户：{}\n套餐：{}\n状态：{} {}\n",
        entry.name(),
        s.identity,
        s.plan,
        s.state,
        s.message
    );
    let balance_only = entry.balance_only(s);
    for m in &s.metrics {
        if balance_only {
            if let Some(remaining) = m.remaining {
                text.push_str(&format!("\n余额：{remaining:.2} {}\n", m.unit));
            }
            continue;
        }
        text.push_str(&format!(
            "\n{}：{}{}  已用 {}\n总额：{}{}\n重置：{}\n",
            m.label,
            if m.unlimited {
                Some("不限量".into())
            } else {
                m.remaining.map(|n| format!("{n:.2}"))
            }
            .unwrap_or_else(|| "未提供".into()),
            m.unit,
            m.used_percent
                .map(|p| format!("{p:.1}%"))
                .unwrap_or_else(|| "未提供".into()),
            m.total
                .map(|n| format!("{n:.2}"))
                .unwrap_or_else(|| "未提供".into()),
            m.unit,
            m.reset_moment()
                .map(|d| d.label(chrono_tz::Asia::Shanghai))
                .unwrap_or_else(|| "未提供".into())
        ));
    }
    text.push_str(&format!(
        "\n用量来源：{}\n用量读取：{}{}",
        provider(&entry.provider)
            .map(|p| p.base.as_str())
            .unwrap_or("未提供"),
        if s.fetched_at > 0 {
            Moment::instant(s.fetched_at).label(chrono_tz::Asia::Shanghai)
        } else {
            "未读取".into()
        },
        if s.stale { " · 缓存" } else { "" }
    ));
    if !balance_only {
        let membership = &s.membership;
        text.push_str(&format!(
            "\n\n访问到期：{}\n自动续费：{}\n会员来源：{}\n会员读取：{}\n{}",
            membership
                .expires_at
                .as_ref()
                .map(|date| date.label(chrono_tz::Asia::Shanghai))
                .unwrap_or_else(|| "未提供".into()),
            membership
                .renews_at
                .as_ref()
                .and_then(|date| short_date(date, false))
                .unwrap_or_else(|| "未提供".into()),
            membership.source,
            if membership.observed_at > 0 {
                Moment::instant(membership.observed_at).label(chrono_tz::Asia::Shanghai)
            } else {
                "未读取".into()
            },
            membership.unavailable,
        ));
    }
    text
}
