use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

pub const CODEX_WEEKLY_WINDOW_MINUTES: i64 = 7 * 24 * 60;
pub const GROK_BILLING_URL: &str =
    "https://grok.com/grok_api_v2.GrokBuildBilling/GetGrokCreditsConfig";
pub const ACCOUNT_RESPONSE_LIMIT: usize = 1024 * 1024;
pub const ACCOUNT_TIMEOUT_SECONDS: u32 = 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub timezone: String,
    pub hotkey: String,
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
    pub deepseek: DeepSeek,
    pub public_sources: Vec<PublicSource>,
    pub theme: Theme,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub courses: Vec<Course>,
    #[serde(default)]
    pub accounts: Accounts,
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
    pub fn discover() -> Result<Self> {
        let root = if let Some(p) = std::env::var_os("CALENDAR_DATA_DIR") {
            PathBuf::from(p)
        } else {
            PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA 不可用")?)
                .join("LightCalendar")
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
        mooc.is_empty()
            || mooc.iter().any(|id| {
                self.courses
                    .iter()
                    .any(|c| c.enabled && **id == format!("mooc:{}:{}", c.id, c.term_id))
            })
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
        let s: Self = toml::from_str(&fs::read_to_string(paths.settings())?)?;
        s.validate()?;
        Ok(s)
    }
    pub fn validate(&self) -> Result<()> {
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
                    || !g.conversation_id.chars().all(|c| c.is_ascii_digit()))
            {
                bail!("QQ 账户与群必须使用完整数字 ID");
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
