use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

pub const APP_NAME: &str = "Sifmo";
pub const APP_ID: &str = "sifmo";
pub const APP_ICON_RESOURCE_ID: u16 = 1;
pub const USER_AGENT: &str = concat!("Sifmo/", env!("CARGO_PKG_VERSION"));
pub const DATA_DIR_ENV: &str = "SIFMO_DATA_DIR";
pub const LEGACY_DATA_DIR_ENV: &str = "CALENDAR_DATA_DIR";
pub const LEGACY_APP_NAME: &str = "LightCalendar";
pub const WIDGET_CLASS: &str = "SifmoWidget";
pub const MONTH_CLASS: &str = "SifmoMonth";
pub const SETTINGS_CLASS: &str = "SifmoSettings";
pub const FORM_CLASS: &str = "SifmoForm";
pub const COURSES_CLASS: &str = "SifmoCourses";
pub const GROUPS_CLASS: &str = "SifmoGroups";
pub const WEB_SESSION_CLASS: &str = "SifmoWebSession";

pub const CODEX_WEEKLY_WINDOW_MINUTES: i64 = 7 * 24 * 60;
pub const GROK_BILLING_URL: &str =
    "https://grok.com/grok_api_v2.GrokBuildBilling/GetGrokCreditsConfig";
pub const ACCOUNT_RESPONSE_LIMIT: usize = 1024 * 1024;
pub const ACCOUNT_TIMEOUT_SECONDS: u32 = 20;
pub const SYXT_TODO_LIMIT: usize = 500;
pub const SYXT_HTTP_TIMEOUT_SECONDS: u32 = 20;
pub const SYXT_BROWSER_TIMEOUT_SECONDS: u64 = 90;
/// After an automatic password submit, wait before showing the login window.
pub const SYXT_LOGIN_SUBMIT_WAIT_MS: u64 = 8_000;
/// Hidden attempts to fill the login form before the window is shown.
pub const SYXT_LOGIN_FILL_ATTEMPTS: u32 = 3;
/// WebVPN issues the login ticket as a session cookie. Keep a local copy this long
/// so a later process, including one started after a program update, can reuse it.
pub const SYXT_SESSION_COOKIE_SECONDS: u32 = 30 * 24 * 60 * 60;
/// Public bulletins are kept only inside this many calendar months.
pub const PUBLIC_LOOKBACK_MONTHS: u32 = 1;
/// Chat, courses, and other collected items stop at this many calendar months.
pub const OTHER_LOOKBACK_MONTHS: u32 = 12;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub timezone: String,
    pub hotkey: String,
    /// Kept so older settings files still open. Chat reads use each group's cursor.
    pub backfill_days: i64,
    pub overlap_hours: i64,
    pub startup: bool,
    pub widget_width: i32,
    pub widget_height: i32,
    pub request_timeout_seconds: u32,
    pub max_response_bytes: usize,
    pub max_attachment_bytes: usize,
    pub batch_characters: usize,
    pub max_items_per_run: usize,
    pub max_source_items: usize,
    #[serde(default = "default_max_chat_groups")]
    pub max_chat_groups: usize,
    #[serde(default = "default_tool_search_depth")]
    pub tool_search_depth: usize,
    #[serde(default = "default_tool_search_dirs")]
    pub tool_search_dirs: usize,
    /// How long one QQ prepare may wait while the program starts QQ and decrypts.
    #[serde(default = "default_qq_prepare_seconds")]
    pub qq_prepare_seconds: u64,
    pub deepseek: DeepSeek,
    pub public_sources: Vec<PublicSource>,
    pub theme: Theme,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub chat_accounts: Vec<ChatAccount>,
    #[serde(default)]
    pub courses: Vec<Course>,
    #[serde(default)]
    pub accounts: Accounts,
    #[serde(default)]
    pub subscriptions: Vec<crate::subscriptions::Entry>,
    #[serde(default)]
    pub subscriptions_migrated: bool,
    /// 思源学堂 2.0 todos through WebVPN. Missing settings stay enabled.
    #[serde(default = "default_syxt")]
    pub syxt: bool,
    #[serde(default)]
    pub configured: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeepSeek {
    pub base_url: String,
    pub model: String,
    pub discovery: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Theme {
    #[serde(default = "serif_font")]
    pub font_family: String,
    #[serde(default = "bold_font_weight")]
    pub font_weight: i32,
    pub background: String,
    pub card: String,
    pub text: String,
    pub muted: String,
    pub blue: String,
    pub lavender: String,
    pub amber: String,
    pub border: String,
    #[serde(default)]
    pub buttons: ButtonTheme,
}
fn serif_font() -> String {
    "Noto Serif SC".into()
}
fn bold_font_weight() -> i32 {
    700
}
impl Theme {
    pub fn text_weight(&self, emphasized: bool) -> i32 {
        self.font_weight.max(if emphasized { 700 } else { 100 })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ButtonTheme {
    pub radius: i32,
    pub hover: String,
    pub pressed: String,
    pub primary_hover: String,
    pub primary_pressed: String,
    pub height: i32,
}
impl Default for ButtonTheme {
    fn default() -> Self {
        Self {
            radius: 10,
            hover: "#EEF3FE".into(),
            pressed: "#E2EAFB".into(),
            primary_hover: "#648DE1".into(),
            primary_pressed: "#416BC2".into(),
            height: 38,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicSource {
    pub id: String,
    pub name: String,
    pub url: String,
    pub domains: Vec<String>,
    pub query: String,
    pub enabled: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    pub provider: String,
    pub account: String,
    pub conversation_id: String,
    pub name: String,
    pub executable: PathBuf,
    pub profile: PathBuf,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub attachment_roots: Vec<PathBuf>,
    #[serde(default)]
    pub enabled: bool,
}
impl Group {
    pub fn scope(&self) -> String {
        format!(
            "{}:{}:{}",
            self.provider, self.account, self.conversation_id
        )
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatAccount {
    pub provider: String,
    pub account: String,
    pub executable: PathBuf,
    pub profile: PathBuf,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub attachment_roots: Vec<PathBuf>,
}
impl ChatAccount {
    pub fn scope(&self) -> String {
        format!("account:{}:{}", self.provider, self.account)
    }
    pub fn to_group(&self) -> Group {
        Group {
            provider: self.provider.clone(),
            account: self.account.clone(),
            conversation_id: if self.provider == "qq" {
                "0".into()
            } else {
                "account@chatroom".into()
            },
            name: self.account.clone(),
            executable: self.executable.clone(),
            profile: self.profile.clone(),
            sha256: self.sha256.clone(),
            attachment_roots: self.attachment_roots.clone(),
            enabled: false,
        }
    }
    pub fn apply_defaults(&mut self, paths: &Paths, executable: &std::path::Path) {
        let mut group = self.to_group();
        crate::chat_setup::defaults(&mut group, paths, executable);
        self.executable = group.executable;
        self.profile = group.profile;
        self.sha256 = group.sha256;
    }
}
fn default_max_chat_groups() -> usize {
    5000
}
fn default_tool_search_depth() -> usize {
    4
}
fn default_tool_search_dirs() -> usize {
    4000
}
fn default_qq_prepare_seconds() -> u64 {
    600
}
fn default_syxt() -> bool {
    true
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Course {
    pub id: String,
    pub term_id: String,
    pub name: String,
    pub url: String,
    pub enabled: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Accounts {
    pub codex: bool,
    pub codex_executable: PathBuf,
    pub grok: bool,
    pub grok_auth_file: PathBuf,
}
impl Default for Accounts {
    fn default() -> Self {
        Self {
            codex: false,
            codex_executable: crate::accounts::default_codex_executable(),
            grok: false,
            grok_auth_file: PathBuf::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub root: PathBuf,
}
impl Paths {
    pub fn data_dir_override() -> Option<std::ffi::OsString> {
        std::env::var_os(DATA_DIR_ENV).or_else(|| std::env::var_os(LEGACY_DATA_DIR_ENV))
    }
    /// Reuse an existing Calendar installation in place: absolute connector paths,
    /// browser profiles, protected credentials and checkpoints stay valid.
    pub fn default_root(local_data: &std::path::Path) -> PathBuf {
        let preferred = local_data.join(APP_NAME);
        let legacy = local_data.join(LEGACY_APP_NAME);
        let has_data = |root: &std::path::Path| {
            root.join("settings.toml").is_file() || root.join("events.sqlite").is_file()
        };
        if !has_data(&preferred) && has_data(&legacy) {
            legacy
        } else {
            preferred
        }
    }
    pub fn discover() -> Result<Self> {
        let root = if let Some(p) = Self::data_dir_override() {
            PathBuf::from(p)
        } else {
            Self::default_root(&PathBuf::from(
                std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA 不可用")?,
            ))
        };
        fs::create_dir_all(&root)?;
        for sub in ["profiles", "tmp", "logs"] {
            fs::create_dir_all(root.join(sub))?;
        }
        Ok(Self { root })
    }
    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.toml")
    }
    pub fn db(&self) -> PathBuf {
        self.root.join("events.sqlite")
    }
    pub fn secret(&self) -> PathBuf {
        self.root.join("deepseek.protected")
    }
    pub fn profile(&self, name: &str) -> PathBuf {
        self.root.join("profiles").join(name)
    }
    pub fn clean_tmp(&self) -> Result<()> {
        let tmp = fs::canonicalize(self.root.join("tmp"))?;
        let root = fs::canonicalize(&self.root)?;
        if !tmp.starts_with(&root) {
            bail!("临时目录超出应用目录");
        }
        for item in fs::read_dir(tmp)? {
            let p = item?.path();
            if p.is_file() {
                fs::remove_file(p)?;
            }
        }
        Ok(())
    }
}
impl Settings {
    pub fn event_visible(&self, event: &crate::model::Event) -> bool {
        let mooc: Vec<_> = event
            .source_ids
            .iter()
            .filter(|id| id.starts_with("mooc:"))
            .collect();
        if let Some(id) = event
            .source_ids
            .iter()
            .find_map(|id| id.strip_prefix("subscription:"))
        {
            return self
                .subscriptions
                .iter()
                .any(|entry| entry.id == id && entry.enabled && !entry.archived);
        }
        let mooc_visible = mooc.is_empty()
            || mooc.iter().any(|id| {
                self.courses
                    .iter()
                    .any(|c| c.enabled && **id == format!("mooc:{}:{}", c.id, c.term_id))
            });
        let syxt_event =
            event.id.starts_with("syxt:") || event.source_ids.iter().any(|id| id == "syxt");
        mooc_visible && (!syxt_event || self.syxt)
    }
    pub fn merge_discovered_courses(&mut self, courses: Vec<Course>) {
        for mut course in courses {
            if let Some(existing) = self
                .courses
                .iter_mut()
                .find(|c| c.id == course.id && c.term_id == course.term_id)
            {
                existing.name = course.name;
                existing.url = course.url;
            } else {
                course.enabled = false;
                self.courses.push(course);
            }
        }
    }
    pub fn defaults() -> Self {
        toml::from_str(include_str!("../config/defaults.toml")).expect("embedded defaults")
    }
    pub fn load(paths: &Paths) -> Result<Self> {
        if !paths.settings().exists() {
            let s = Self::defaults();
            s.save(paths)?;
            return Ok(s);
        }
        let mut s: Self = toml::from_str(&fs::read_to_string(paths.settings())?)?;
        let migrated = crate::subscriptions::migrate_settings(&mut s, paths)?;
        let before = s.chat_accounts.len();
        s.adopt_accounts_from_groups();
        let synced = s.sync_accounts_to_groups();
        let sources = s.merge_default_public_sources();
        s.validate()?;
        if s.chat_accounts.len() > before || synced || sources || migrated {
            s.save(paths)?;
        }
        Ok(s)
    }
    pub fn merge_default_public_sources(&mut self) -> bool {
        let defaults = Self::defaults().public_sources;
        let mut changed = false;
        for source in &defaults {
            let Some(existing) = self
                .public_sources
                .iter_mut()
                .find(|item| item.id == source.id)
            else {
                continue;
            };
            let previous = builtin_source_upgrade(&source.id);
            if previous.is_some_and(|url| existing.url == url && existing.url != source.url) {
                existing.name = source.name.clone();
                existing.url = source.url.clone();
                existing.domains = source.domains.clone();
                existing.query = source.query.clone();
                changed = true;
            }
        }
        for source in defaults {
            if self.public_sources.iter().any(|item| item.id == source.id) {
                continue;
            }
            self.public_sources.push(source);
            changed = true;
        }
        changed
    }
    pub fn adopt_accounts_from_groups(&mut self) {
        for group in &self.groups {
            if self.chat_accounts.iter().any(|account| {
                account.provider == group.provider && account.account == group.account
            }) {
                continue;
            }
            self.chat_accounts.push(ChatAccount {
                provider: group.provider.clone(),
                account: group.account.clone(),
                executable: group.executable.clone(),
                profile: group.profile.clone(),
                sha256: group.sha256.clone(),
                attachment_roots: group.attachment_roots.clone(),
            });
        }
    }
    pub fn sync_accounts_to_groups(&mut self) -> bool {
        let mut changed = false;
        for group in &mut self.groups {
            let Some(account) = self.chat_accounts.iter().find(|account| {
                account.provider == group.provider && account.account == group.account
            }) else {
                continue;
            };
            if group.executable != account.executable {
                group.executable = account.executable.clone();
                changed = true;
            }
            if group.profile != account.profile {
                group.profile = account.profile.clone();
                changed = true;
            }
            if group.sha256 != account.sha256 {
                group.sha256 = account.sha256.clone();
                changed = true;
            }
            if group.attachment_roots != account.attachment_roots {
                group.attachment_roots = account.attachment_roots.clone();
                changed = true;
            }
        }
        changed
    }
    pub fn validate(&self) -> Result<()> {
        let mut subscription_ids = std::collections::HashSet::new();
        for entry in &self.subscriptions {
            entry.validate()?;
            if !subscription_ids.insert(&entry.id) {
                bail!("订阅标识重复");
            }
        }
        if !(100..=900).contains(&self.theme.font_weight) {
            bail!("字体粗细应为 100–900");
        }
        if self.timezone != "Asia/Shanghai" {
            bail!("当前版本的显示时区固定为 Asia/Shanghai");
        }
        crate::platform::parse_hotkey(&self.hotkey)?;
        if !(1..=3650).contains(&self.backfill_days) || !(0..=720).contains(&self.overlap_hours) {
            bail!("回溯范围无效");
        }
        if !(1..=20000).contains(&self.max_chat_groups) {
            bail!("群列表上限无效");
        }
        if !(1..=8).contains(&self.tool_search_depth)
            || !(100..=50000).contains(&self.tool_search_dirs)
        {
            bail!("连接器查找范围无效");
        }
        if !(60..=1800).contains(&self.qq_prepare_seconds) {
            bail!("QQ 准备时间无效");
        }
        if !(1000..=100000).contains(&self.batch_characters)
            || self.max_items_per_run == 0
            || self.request_timeout_seconds == 0
        {
            bail!("更新限制无效");
        }
        let endpoint = url::Url::parse(&self.deepseek.base_url)?;
        if endpoint.scheme() != "https" {
            bail!("DeepSeek 地址必须使用 HTTPS");
        }
        for (i, account) in self.chat_accounts.iter().enumerate() {
            if !["qq", "wechat"].contains(&account.provider.as_str())
                || account.account.is_empty()
                || account.account.contains(['/', '\\'])
                || account.profile.as_os_str().is_empty()
            {
                bail!("聊天账户不完整");
            }
            if account.provider == "qq" && !account.account.chars().all(|c| c.is_ascii_digit()) {
                bail!("QQ 账户必须使用完整数字 ID");
            }
            if self.chat_accounts[..i]
                .iter()
                .any(|other| other.provider == account.provider && other.account == account.account)
            {
                bail!("聊天账户重复");
            }
            if self.chat_accounts[..i].iter().any(|other| {
                other.profile == account.profile
                    && (other.provider != account.provider || other.account != account.account)
            }) {
                bail!("不同账户必须使用不同的连接器配置目录");
            }
        }
        for (i, g) in self.groups.iter().enumerate() {
            if !["qq", "wechat"].contains(&g.provider.as_str())
                || g.account.is_empty()
                || g.conversation_id.is_empty()
            {
                bail!("群权限绑定不完整");
            }
            if g.account.contains(['/', '\\']) || g.profile.as_os_str().is_empty() {
                bail!("账户 ID 或独立配置目录无效");
            }
            if g.provider == "qq"
                && (!g.account.chars().all(|c| c.is_ascii_digit())
                    || !valid_qq_group(&g.conversation_id))
            {
                bail!("QQ 账户必须使用完整数字 ID，群标识只能是精确群号或连接器返回的群 ID");
            }
            if self.groups[..i].iter().any(|other| {
                other.profile == g.profile
                    && (other.provider != g.provider || other.account != g.account)
            }) {
                bail!("不同账户必须使用不同的连接器配置目录");
            }
            if self.groups[..i]
                .iter()
                .any(|other| other.scope() == g.scope())
            {
                bail!("群绑定重复");
            }
            if g.provider == "wechat" && !valid_wechat_group(&g.conversation_id) {
                bail!("微信请填写与聊天列表完全一致的群名，或精确的 @chatroom 群 ID");
            }
        }
        for (i, source) in self.public_sources.iter().enumerate() {
            if source.id.is_empty()
                || !source
                    .id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                || source.name.is_empty()
                || source.domains.is_empty()
                || source.domains.iter().any(|domain| {
                    domain.is_empty()
                        || domain.contains(['/', ':', ' '])
                        || domain.starts_with('.')
                        || domain.ends_with('.')
                })
            {
                bail!("公开来源不完整");
            }
            let page = url::Url::parse(&source.url)?;
            if page.scheme() != "https" {
                bail!("公开来源必须使用 HTTPS");
            }
            if self.public_sources[..i]
                .iter()
                .any(|other| other.id == source.id)
            {
                bail!("公开来源重复");
            }
        }
        for c in &self.courses {
            let u = url::Url::parse(&c.url)?;
            if u.scheme() != "https"
                || u.host_str() != Some("www.icourse163.org")
                || c.term_id.is_empty()
                || !c.term_id.chars().all(|x| x.is_ascii_digit())
            {
                bail!("MOOC 必须指定 icourse163.org 课程及数字学期 ID");
            }
        }
        Ok(())
    }
}
fn builtin_source_upgrade(id: &str) -> Option<&'static str> {
    match id {
        "glm" => Some("https://docs.z.ai/release-notes/new-released"),
        _ => None,
    }
}
pub fn valid_qq_group(id: &str) -> bool {
    let count = id.chars().count();
    (1..=120).contains(&count)
        && id == id.trim()
        && !id.contains(['*', '%', '?', '/', '\\'])
        && !id.chars().any(|c| c.is_control())
}
pub fn valid_wechat_group(id: &str) -> bool {
    if id.is_empty()
        || id != id.trim()
        || id.chars().count() > 80
        || id.contains(['*', '%', '?', '/', '\\'])
        || id.chars().any(|c| c.is_control())
    {
        return false;
    }
    if let Some(prefix) = id.strip_suffix("@chatroom") {
        return !prefix.is_empty() && !prefix.chars().any(|c| c.is_whitespace());
    }
    id.chars().any(|c| !c.is_whitespace())
}
impl Settings {
    pub fn save(&self, paths: &Paths) -> Result<()> {
        self.validate()?;
        let tmp = paths.root.join("settings.pending");
        fs::write(&tmp, toml::to_string_pretty(self)?)?;
        crate::platform::replace_file(&tmp, &paths.settings())
    }
}
