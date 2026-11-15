use crate::{config::*, model::hash, platform, process};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{w, PCWSTR},
    Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    },
};

pub fn selected_account<'a>(
    selection: Option<(&str, usize)>,
    accounts: &'a [ChatAccount],
) -> Result<&'a ChatAccount> {
    let Some(("account", index)) = selection else {
        bail!("请先添加账户，并单击列表中的账户，再验证、初始化或获取群列表");
    };
    accounts.get(index).context("账户已变更，请重新选择")
}
pub fn defaults(group: &mut Group, paths: &Paths, executable: &Path) {
    let folder = executable
        .parent()
        .unwrap_or(Path::new("."))
        .join("connectors");
    let wrong_default = group.provider == "qq" && group.executable == folder.join("wx.exe");
    if group.executable.as_os_str().is_empty() || wrong_default {
        group.executable = folder.join(if group.provider == "qq" {
            "qq.exe"
        } else {
            "wx.exe"
        });
        group.sha256.clear();
    }
    if group.profile.as_os_str().is_empty() || group.profile == paths.profile("wechat") {
        group.profile = paths.profile(&format!("{}-{}", group.provider, group.account));
    }
}
pub fn verify(group: &Group) -> Result<String> {
    fs::create_dir_all(&group.profile)?;
    contract_hash(&group.executable, &group.provider, &group.profile)
}
fn contract_hash(executable: &Path, provider: &str, cwd: &Path) -> Result<String> {
    let bytes = process::bounded(
        executable,
        &["--calendar-contract".into()],
        cwd,
        &[],
        None,
        Duration::from_secs(10),
        65536,
    )?;
    let contract: Value = serde_json::from_slice(&bytes).context("CLI 验证响应不是 JSON")?;
    let pins: Value = serde_json::from_str(include_str!("../config/connectors.lock.json"))?;
    if contract["provider"] != provider
        || contract["scoped"] != true
        || contract["revision"] != pins[provider]["revision"]
    {
        bail!("CLI 平台或固定版本不匹配，请使用打包的 qq.exe / wx.exe");
    }
    Ok(hash(fs::read(executable)?))
}
pub(crate) fn bundled_connector(install_dir: &Path, provider: &str) -> Option<PathBuf> {
    let name = match provider {
        "qq" => "qq.exe",
        "wechat" => "wx.exe",
        _ => return None,
    };
    Some(install_dir.join("connectors").join(name))
}
fn same_file(a: &Path, b: &Path) -> bool {
    let fold = |path: &Path| {
        path.to_string_lossy()
            .replace('/', "\\")
            .trim_start_matches(r"\\?\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    fold(a) == fold(b)
}
/// What an already verified account binding does when the installed program changes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AccountBinding {
    Keep,
    Adopt(PathBuf),
}
pub(crate) fn account_binding(
    group: &Group,
    bundled: Option<&Path>,
    current_hash: Option<&str>,
) -> AccountBinding {
    if group.sha256.is_empty() {
        return AccountBinding::Keep;
    }
    if current_hash.is_some_and(|digest| digest.eq_ignore_ascii_case(&group.sha256)) {
        return AccountBinding::Keep;
    }
    match bundled {
        Some(path) if current_hash.is_none() || same_file(&group.executable, path) => {
            AccountBinding::Adopt(path.to_path_buf())
        }
        _ => AccountBinding::Keep,
    }
}
pub fn retain_verified_connectors(settings: &mut Settings, install_dir: &Path) -> bool {
    retain_verified_connectors_with(settings, install_dir, |executable, provider| {
        let cwd = executable.parent().unwrap_or(Path::new("."));
        contract_hash(executable, provider, cwd)
    })
}
fn retain_binding(
    provider: &str,
    executable: &mut PathBuf,
    sha256: &mut String,
    install_dir: &Path,
    trust: &mut impl FnMut(&Path, &str) -> Result<String>,
) -> bool {
    let probe = Group {
        provider: provider.to_string(),
        account: String::new(),
        conversation_id: if provider == "qq" {
            "0".into()
        } else {
            "binding@chatroom".into()
        },
        name: String::new(),
        executable: executable.clone(),
        profile: PathBuf::new(),
        sha256: sha256.clone(),
        attachment_roots: vec![],
        enabled: false,
    };
    let Some(bundled) = bundled_connector(install_dir, provider) else {
        return false;
    };
    let current_hash = if probe.executable.is_file() {
        match fs::read(&probe.executable) {
            Ok(bytes) => Some(hash(bytes)),
            Err(_) => return false,
        }
    } else {
        None
    };
    let AccountBinding::Adopt(candidate) =
        account_binding(&probe, Some(&bundled), current_hash.as_deref())
    else {
        return false;
    };
    if !candidate.is_file() {
        return false;
    }
    let Ok(bytes) = fs::read(&candidate) else {
        return false;
    };
    let file_hash = hash(&bytes);
    let Ok(trusted) = trust(&candidate, provider) else {
        return false;
    };
    if !trusted.eq_ignore_ascii_case(&file_hash) {
        return false;
    }
    if executable != &candidate || !sha256.eq_ignore_ascii_case(&file_hash) {
        *executable = candidate;
        *sha256 = file_hash;
        true
    } else {
        false
    }
}
pub(crate) fn retain_verified_connectors_with(
    settings: &mut Settings,
    install_dir: &Path,
    mut trust: impl FnMut(&Path, &str) -> Result<String>,
) -> bool {
    let mut changed = false;
    for account in &mut settings.chat_accounts {
        changed |= retain_binding(
            &account.provider,
            &mut account.executable,
            &mut account.sha256,
            install_dir,
            &mut trust,
        );
    }
    let owned: Vec<(String, String)> = settings
        .chat_accounts
        .iter()
        .map(|account| (account.provider.clone(), account.account.clone()))
        .collect();
    for group in &mut settings.groups {
        if owned
            .iter()
            .any(|(provider, account)| provider == &group.provider && account == &group.account)
        {
            continue;
        }
        changed |= retain_binding(
            &group.provider,
            &mut group.executable,
            &mut group.sha256,
            install_dir,
            &mut trust,
        );
    }
    changed |= settings.sync_accounts_to_groups();
    changed
}

pub fn initialize(group: &Group, qq_prepare_seconds: u64) -> Result<String> {
    let verified = fs::read(&group.executable).ok().is_some_and(|bytes| {
        !group.sha256.is_empty() && hash(bytes) == group.sha256.to_lowercase()
    });
    if !verified {
        bail!("NeedsSetup: 请先验证 CLI。已保存的账户配置和登录数据仍在");
    }
    fs::create_dir_all(&group.profile)?;
    let located = if group.provider == "qq" {
        bind_qq_database(group, &qq_search_roots())?;
        true
    } else {
        false
    };
    let mut env = vec![
        (
            "CALENDAR_CONNECTOR_HOME",
            group.profile.to_string_lossy().into_owned(),
        ),
        ("CALENDAR_ACCOUNT", group.account.clone()),
    ];
    if group.provider == "qq" {
        if let Some(key) = prepare_qq_key(group, qq_prepare_seconds)? {
            env.push(("QQCLI_DB_KEY", key));
        }
    }
    let args = if group.provider == "qq" {
        vec![
            "init".into(),
            "--account".into(),
            group.account.clone(),
            "--consent-decrypt".into(),
            "--json".into(),
        ]
    } else {
        vec!["init".into(), "--force".into()]
    };
    let wait = if group.provider == "qq" {
        qq_prepare_seconds
    } else {
        180
    };
    let output = process::capture(
        &group.executable,
        &args,
        &group.profile,
        &env,
        None,
        Duration::from_secs(wait),
        ACCOUNT_RESPONSE_LIMIT,
    )?;
    let result = interpret(
        &group.provider,
        &group.account,
        output.success,
        output.code,
        &output.stdout,
        &output.stderr,
    );
    match result {
        Ok(message) => Ok(message),
        Err(error) if located => {
            let ready = load(group)
                .is_ok_and(|setup| !setup.sqlcipher.is_empty() && !setup.key_script.is_empty());
            if ready {
                bail!("{error}。数据库和密钥工具已写入配置；请直接再次点「准备账户」，不必事先打开 QQ");
            }
            bail!(
                "{error}。数据库已按 QQ 号定位；未找到 sqlcipher.exe 或密钥脚本，请在「连接器配置」填写"
            );
        }
        Err(error) => Err(error),
    }
}

/// Whether prepare should leave QQ alone, start it, or replace one the user already opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QqClientPlan {
    SkipSavedKey,
    Launch,
    StopRunningThenLaunch,
}

pub(crate) fn plan_qq_client(saved_key: bool, running: bool) -> QqClientPlan {
    if saved_key {
        QqClientPlan::SkipSavedKey
    } else if running {
        QqClientPlan::StopRunningThenLaunch
    } else {
        QqClientPlan::Launch
    }
}

fn is_qq_key(value: &str) -> bool {
    value.len() == 16
        && value
            .chars()
            .all(|c| c.is_ascii_graphic() && !c.is_ascii_whitespace())
}

/// Read only the marker line written by the calendar wrapper. Other script text is ignored.
pub(crate) fn parse_qq_key_script(stdout: &str) -> Result<Option<String>> {
    let mut found = None;
    for line in stdout.lines() {
        let Some(value) = line.trim().strip_prefix("CALENDAR_QQ_KEY=") else {
            continue;
        };
        let value = value.trim();
        if !is_qq_key(value) {
            bail!("密钥脚本返回了无法使用的结果");
        }
        if let Some(previous) = &found {
            if previous != value {
                bail!("密钥脚本返回了多份结果");
            }
        }
        found = Some(value.to_string());
    }
    Ok(found)
}

pub(crate) fn redact_qq_tool_output(text: &str) -> String {
    text.lines()
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            !line.contains("密钥")
                && !line.contains("CALENDAR_QQ_KEY")
                && !lower.contains("key")
                && !line.split_whitespace().any(is_qq_key)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn qq_key_from_script(code: i32, stdout: &str, stderr: &str) -> Result<String> {
    if let Some(key) = parse_qq_key_script(stdout)? {
        return Ok(key);
    }
    // Exit 0 with no marker is a lost result, not proof that login was skipped.
    if stdout.contains("CALENDAR_QQ_KEY_STATUS=missing") {
        bail!("没有读到 QQ 密钥。程序会自己启动 QQ；请在弹出的窗口登录，不要另外打开 QQ");
    }
    let detail = redact_qq_tool_output(stderr);
    let detail: String = detail.chars().take(180).collect();
    if detail.is_empty() {
        bail!("QQ 密钥脚本没有完成（退出码 {code}）。请直接再次点「准备账户」，不要事先打开 QQ");
    }
    bail!("QQ 密钥脚本没有完成（退出码 {code}）：{detail}")
}

fn qq_protected_key_present(group: &Group) -> bool {
    let file = group.profile.join("config.toml");
    let Ok(text) = fs::read_to_string(file) else {
        return false;
    };
    toml::from_str::<toml::Value>(&text)
        .ok()
        .and_then(|value| {
            value
                .get("db_key_protected")
                .and_then(toml::Value::as_str)
                .map(|key| !key.is_empty())
        })
        .unwrap_or(false)
}

fn qq_client_running() -> Result<bool> {
    let output = Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq QQ.exe", "/FO", "CSV", "/NH"])
        .output()
        .context("无法检查 QQ 是否已打开")?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .lines()
        .any(|line| line.to_ascii_lowercase().contains("\"qq.exe\"")))
}

fn stop_qq_client() -> Result<()> {
    let status = Command::new("taskkill")
        .args(["/IM", "QQ.exe", "/T", "/F"])
        .status()
        .context("无法关闭已打开的 QQ")?;
    if !status.success() && !matches!(status.code(), Some(1 | 128 | 255)) {
        bail!(
            "无法关闭已打开的 QQ（退出码 {}）",
            status.code().unwrap_or(-1)
        );
    }
    let start = Instant::now();
    while qq_client_running()? {
        if start.elapsed() > Duration::from_secs(8) {
            bail!("已尝试关闭正在运行的 QQ，但它仍未退出。请先结束 QQ 后再点「准备账户」");
        }
        thread::sleep(Duration::from_millis(200));
    }
    thread::sleep(Duration::from_millis(400));
    Ok(())
}

/// Stdin for `powershell.exe -Command -`. A `{` in that stream makes Windows
/// PowerShell 5.1 exit 0 and drop every later line, including the key marker.
pub(crate) fn qq_key_wrapper(script: &str) -> String {
    let script = script.replace('\'', "''");
    format!(
        "$ErrorActionPreference = 'Stop'\n\
$path = '{script}'\n\
$block = [scriptblock]::Create([System.IO.File]::ReadAllText($path, [System.Text.Encoding]::UTF8))\n\
$result = @(& $block)\n\
$item = @($result | Where-Object Key)[-1]\n\
$keyText = [string]$item.Key\n\
$ok = -not [string]::IsNullOrEmpty($keyText)\n\
$lines = @('CALENDAR_QQ_KEY_STATUS=missing', ('CALENDAR_QQ_KEY=' + $keyText))\n\
$codes = @(3, 0)\n\
[Console]::Out.WriteLine($lines[[int]$ok])\n\
[Console]::Out.Flush()\n\
exit $codes[[int]$ok]\n"
    )
}

fn prepare_qq_key(group: &Group, wait_seconds: u64) -> Result<Option<String>> {
    let saved = qq_protected_key_present(group);
    let running = if saved { false } else { qq_client_running()? };
    if matches!(plan_qq_client(saved, running), QqClientPlan::SkipSavedKey) {
        return Ok(None);
    }
    // QQ exits immediately when this directory is the account profile. Resolve it
    // before closing a client the user already opened.
    let install_dir = qq_install_dir()?;
    if matches!(
        plan_qq_client(saved, running),
        QqClientPlan::StopRunningThenLaunch
    ) {
        stop_qq_client()?;
    }
    let setup = load(group)?;
    if setup.key_script.is_empty() {
        bail!("未找到密钥脚本。请在「连接器配置」填写 windows_ntqq_get_key.ps1");
    }
    let wrapper = qq_key_wrapper(&setup.key_script);
    let output = process::capture(
        Path::new("powershell.exe"),
        &[
            "-NoProfile".into(),
            "-ExecutionPolicy".into(),
            "Bypass".into(),
            "-Command".into(),
            "-".into(),
        ],
        &install_dir,
        &[],
        Some(wrapper),
        Duration::from_secs(wait_seconds),
        ACCOUNT_RESPONSE_LIMIT,
    )?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    qq_key_from_script(output.code, &stdout, &stderr).map(Some)
}

pub(crate) fn qq_install_dir_from_uninstall(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    let executable = if let Some(rest) = text.strip_prefix('"') {
        let end = rest.find('"')?;
        rest[..end].trim()
    } else {
        let lower = text.to_ascii_lowercase();
        let end = lower.find(".exe")? + 4;
        text[..end].trim()
    };
    if executable.is_empty() {
        return None;
    }
    Path::new(executable)
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

fn registry_uninstall_string(subkey: &str) -> Option<String> {
    unsafe {
        let mut buffer = vec![0u16; 2048];
        let mut size = (buffer.len() * 2) as u32;
        let status = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(platform::wide(subkey).as_ptr()),
            w!("UninstallString"),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        );
        if status.is_err() || size < 2 {
            return None;
        }
        let mut chars = (size as usize) / 2;
        if chars > buffer.len() {
            chars = buffer.len();
        }
        if chars > 0 && buffer[chars - 1] == 0 {
            chars -= 1;
        }
        Some(String::from_utf16_lossy(&buffer[..chars]))
    }
}

pub(crate) fn qq_install_dir() -> Result<PathBuf> {
    const KEYS: [&str; 3] = [
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\QQ",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\NTQQ",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\QQ",
    ];
    for key in KEYS {
        let Some(text) = registry_uninstall_string(key) else {
            continue;
        };
        let Some(dir) = qq_install_dir_from_uninstall(&text) else {
            continue;
        };
        if dir.join("QQ.exe").is_file() {
            return Ok(dir);
        }
    }
    bail!("未找到 QQ 安装目录。请确认 QQ NT 已安装后再准备账户")
}

pub fn qq_account_from_db(path: &Path) -> Option<String> {
    path.ancestors()
        .nth(3)
        .and_then(|dir| dir.file_name())
        .and_then(|name| name.to_str())
        .filter(|uin| !uin.is_empty() && uin.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_string)
}
pub fn find_qq_databases(roots: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    for root in roots {
        let Ok(accounts) = fs::read_dir(root) else {
            continue;
        };
        for account in accounts.flatten() {
            let db = account.path().join("nt_qq").join("nt_db").join("nt_msg.db");
            if db.is_file() {
                if let Some(id) = qq_account_from_db(&db) {
                    found.push((id, db));
                }
            }
        }
    }
    found.sort();
    found.dedup();
    found
}
pub fn qq_search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let profile = PathBuf::from(profile);
        roots.push(profile.join("Documents").join("Tencent Files"));
        roots.push(
            profile
                .join("OneDrive")
                .join("Documents")
                .join("Tencent Files"),
        );
    }
    for letter in 'C'..='Z' {
        let drive = PathBuf::from(format!("{letter}:\\"));
        if !drive.is_dir() {
            continue;
        }
        if let Ok(children) = fs::read_dir(&drive) {
            for child in children.flatten() {
                let path = child.path();
                if path.is_dir() {
                    let nested = path.join("Tencent Files");
                    if nested.is_dir() {
                        roots.push(nested);
                    }
                }
            }
        }
        let direct = drive.join("Tencent Files");
        if direct.is_dir() {
            roots.push(direct);
        }
    }
    roots.sort();
    roots.dedup();
    roots
}
pub fn wechat_search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let names = ["xwechat_files", "WeChat Files"];
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let profile = PathBuf::from(profile);
        for name in names {
            roots.push(profile.join("Documents").join(name));
            roots.push(profile.join("OneDrive").join("Documents").join(name));
            roots.push(profile.join(name));
        }
    }
    for letter in 'C'..='Z' {
        let drive = PathBuf::from(format!("{letter}:\\"));
        if !drive.is_dir() {
            continue;
        }
        for name in names {
            let direct = drive.join(name);
            if direct.is_dir() {
                roots.push(direct);
            }
        }
        let Ok(children) = fs::read_dir(&drive) else {
            continue;
        };
        for child in children.flatten() {
            let path = child.path();
            if !path.is_dir() {
                continue;
            }
            for name in names {
                let nested = path.join(name);
                if nested.is_dir() {
                    roots.push(nested);
                }
            }
        }
    }
    roots.sort();
    roots.dedup();
    roots
}
pub fn bind_qq_database(group: &Group, roots: &[PathBuf]) -> Result<PathBuf> {
    let mut setup = load(group)?;
    if !setup.database.is_empty() {
        let path = PathBuf::from(&setup.database);
        if !path.is_file() {
            bail!("指定的 nt_msg.db 不存在：{}", setup.database);
        }
        if qq_account_from_db(&path).as_deref() != Some(group.account.as_str()) {
            bail!(
                "nt_msg.db 路径与 QQ 号不一致。请使用 …\\{}\\nt_qq\\nt_db\\nt_msg.db",
                group.account
            );
        }
        return Ok(path);
    }
    let found = find_qq_databases(roots);
    let mine: Vec<_> = found
        .iter()
        .filter(|(id, _)| id == &group.account)
        .collect();
    match mine.len() {
        1 => {
            setup.database = mine[0].1.to_string_lossy().into_owned();
            save(group, &setup)?;
            Ok(mine[0].1.clone())
        }
        0 => {
            let others: Vec<_> = found.iter().map(|(id, _)| id.as_str()).collect();
            if others.is_empty() {
                bail!(
                    "未找到 QQ 号 {} 的 nt_msg.db。已查找文档目录和各磁盘浅层的 Tencent Files。请在「连接器配置」填写 nt_msg.db 的完整路径",
                    group.account
                );
            }
            bail!(
                "未找到 QQ 号 {} 的 nt_msg.db。本机已有这些账号的数据库：{}。请核对 QQ 号，或在「连接器配置」填写完整路径",
                group.account,
                others.join("、")
            );
        }
        _ => bail!(
            "QQ 号 {} 对应多个 nt_msg.db，请在「连接器配置」指定其中一个完整路径",
            group.account
        ),
    }
}

const SQLCIPHER_FILE: &str = "sqlcipher.exe";
const KEY_SCRIPT_FILE: &str = "windows_ntqq_get_key.ps1";
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "target",
    "windows",
    "winsxs",
    "$recycle.bin",
    "system volume information",
    "appdata",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreparePhase {
    Discover,
    Verify,
    Initialize,
    ListGroups,
    Done,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrepareEvent {
    Discovered { blocked: bool },
    Verified,
    Initialized,
    Listed,
}
#[derive(Debug, PartialEq, Eq)]
pub enum PrepareStep {
    Run(PreparePhase),
    Halt,
}
pub fn advance_prepare(phase: PreparePhase, event: PrepareEvent) -> Result<PrepareStep> {
    match (phase, event) {
        (PreparePhase::Discover, PrepareEvent::Discovered { blocked: true }) => {
            Ok(PrepareStep::Halt)
        }
        (PreparePhase::Discover, PrepareEvent::Discovered { blocked: false }) => {
            Ok(PrepareStep::Run(PreparePhase::Verify))
        }
        (PreparePhase::Verify, PrepareEvent::Verified) => {
            Ok(PrepareStep::Run(PreparePhase::Initialize))
        }
        (PreparePhase::Initialize, PrepareEvent::Initialized) => {
            Ok(PrepareStep::Run(PreparePhase::ListGroups))
        }
        (PreparePhase::ListGroups, PrepareEvent::Listed) => {
            Ok(PrepareStep::Run(PreparePhase::Done))
        }
        _ => bail!("准备步骤不匹配"),
    }
}

#[derive(Default)]
pub struct DiscoverHints {
    pub qq_roots: Vec<PathBuf>,
    pub wechat_roots: Vec<PathBuf>,
    pub tool_roots: Vec<PathBuf>,
    pub path_dirs: Vec<PathBuf>,
    pub depth: usize,
    pub max_dirs: usize,
}
pub fn machine_hints(install_dir: &Path, depth: usize, max_dirs: usize) -> DiscoverHints {
    let mut tool_roots = vec![install_dir.to_path_buf(), install_dir.join("connectors")];
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let profile = PathBuf::from(profile);
        for name in ["Downloads", "Desktop", "Documents"] {
            tool_roots.push(profile.join(name));
        }
    }
    let path_dirs = std::env::var("PATH")
        .unwrap_or_default()
        .split(';')
        .filter(|entry| !entry.is_empty())
        .map(PathBuf::from)
        .collect();
    DiscoverHints {
        qq_roots: qq_search_roots(),
        wechat_roots: wechat_search_roots(),
        tool_roots,
        path_dirs,
        depth,
        max_dirs,
    }
}
#[derive(Default)]
pub struct SetupDiscovery {
    pub notes: Vec<String>,
    pub blockers: Vec<String>,
}
impl SetupDiscovery {
    pub fn blocked(&self) -> bool {
        !self.blockers.is_empty()
    }
    pub fn summary(&self) -> String {
        let mut lines = self.notes.clone();
        lines.extend(self.blockers.iter().cloned());
        lines.join("；")
    }
}
pub fn fill_missing_setup(group: &Group, hints: &DiscoverHints) -> Result<SetupDiscovery> {
    let mut setup = load(group)?;
    let mut report = SetupDiscovery::default();
    let mut changed = false;
    let database = if group.provider == "qq" {
        let candidates = if qq_database_ok(&group.account, &setup.database) {
            Vec::new()
        } else {
            find_qq_databases(&hints.qq_roots)
                .into_iter()
                .filter(|(id, _)| id == &group.account)
                .map(|(_, path)| path)
                .collect()
        };
        resolve_path(
            &setup.database,
            &candidates,
            false,
            "nt_msg.db",
            |path| qq_database_ok(&group.account, &path.to_string_lossy()),
            true,
        )
    } else {
        let candidates = if wechat_database_ok(&group.account, &setup.database) {
            Vec::new()
        } else {
            wechat_databases(&group.account, &hints.wechat_roots)
        };
        resolve_path(
            &setup.database,
            &candidates,
            false,
            "db_storage",
            |path| wechat_database_ok(&group.account, &path.to_string_lossy()),
            false,
        )
    };
    changed |= database.value != setup.database;
    setup.database = database.value;
    report.notes.extend(database.note);
    report.blockers.extend(database.blocker);
    if group.provider == "qq" {
        let need_tools =
            !Path::new(&setup.sqlcipher).is_file() || !Path::new(&setup.key_script).is_file();
        let (sql_hits, key_hits, truncated) = if need_tools {
            find_tools(hints)
        } else {
            (Vec::new(), Vec::new(), false)
        };
        let sqlcipher = setup.sqlcipher.clone();
        let key_script = setup.key_script.clone();
        for (current, hits, label) in [
            (sqlcipher, sql_hits, "sqlcipher.exe"),
            (key_script, key_hits, "密钥脚本"),
        ] {
            let choice = resolve_path(
                &current,
                &hits,
                truncated,
                label,
                |path| path.is_file(),
                true,
            );
            changed |= choice.value != current;
            if label == "sqlcipher.exe" {
                setup.sqlcipher = choice.value;
            } else {
                setup.key_script = choice.value;
            }
            report.notes.extend(choice.note);
            report.blockers.extend(choice.blocker);
        }
    }
    if changed {
        save(group, &setup)?;
    }
    Ok(report)
}

struct PathChoice {
    value: String,
    note: Option<String>,
    blocker: Option<String>,
}
fn resolve_path(
    current: &str,
    found: &[PathBuf],
    truncated: bool,
    label: &str,
    acceptable: impl Fn(&Path) -> bool,
    required: bool,
) -> PathChoice {
    if !current.is_empty() && acceptable(Path::new(current)) {
        return PathChoice {
            value: current.to_string(),
            note: None,
            blocker: None,
        };
    }
    let found = unique_paths(found.iter().filter(|&path| acceptable(path)).cloned());
    match found.len() {
        1 => PathChoice {
            value: found[0].to_string_lossy().into_owned(),
            note: Some(format!("已找到{label}")),
            blocker: None,
        },
        0 if !required => PathChoice {
            value: String::new(),
            note: Some(if current.is_empty() {
                format!("未找到{label}，初始化时按账户目录继续查找")
            } else {
                format!("已保存的{label}不存在：{current}")
            }),
            blocker: None,
        },
        0 => PathChoice {
            value: String::new(),
            note: None,
            blocker: Some(if truncated {
                format!("未找到{label}。查找达到目录上限，请在「连接器配置」填写")
            } else if current.is_empty() {
                format!("未找到{label}。已查找程序目录、下载、桌面、文档和 PATH")
            } else {
                format!("已保存的{label}不存在，也未找到其他副本：{current}")
            }),
        },
        _ => PathChoice {
            value: String::new(),
            note: None,
            blocker: Some(format!(
                "找到多个{label}：{}。请在「连接器配置」指定一个",
                join_paths(&found)
            )),
        },
    }
}
fn qq_database_ok(account: &str, path: &str) -> bool {
    let path = Path::new(path);
    path.is_file() && qq_account_from_db(path).as_deref() == Some(account)
}
fn wechat_database_ok(account: &str, path: &str) -> bool {
    let path = Path::new(path);
    !account.is_empty()
        && path.is_dir()
        && path
            .components()
            .any(|component| component.as_os_str().to_string_lossy() == account)
}
fn wechat_databases(account: &str, roots: &[PathBuf]) -> Vec<PathBuf> {
    unique_paths(
        roots
            .iter()
            .map(|root| root.join(account).join("db_storage"))
            .filter(|path| path.is_dir()),
    )
}
fn find_tools(hints: &DiscoverHints) -> (Vec<PathBuf>, Vec<PathBuf>, bool) {
    let mut budget = hints.max_dirs;
    let mut files = Vec::new();
    let mut truncated = walk_named(
        &hints.tool_roots,
        hints.depth,
        &mut budget,
        &[SQLCIPHER_FILE, KEY_SCRIPT_FILE],
        &mut files,
    );
    truncated |= walk_named(
        &hints.path_dirs,
        0,
        &mut budget,
        &[SQLCIPHER_FILE, KEY_SCRIPT_FILE],
        &mut files,
    );
    let files = unique_paths(files);
    let sqlcipher = files
        .iter()
        .filter(|path| file_name_is(path, SQLCIPHER_FILE))
        .cloned()
        .collect();
    let key_script = files
        .iter()
        .filter(|path| file_name_is(path, KEY_SCRIPT_FILE))
        .cloned()
        .collect();
    (sqlcipher, key_script, truncated)
}
fn walk_named(
    roots: &[PathBuf],
    depth: usize,
    budget: &mut usize,
    names: &[&str],
    found: &mut Vec<PathBuf>,
) -> bool {
    let mut truncated = false;
    let mut seen = HashSet::new();
    let mut stack: Vec<(PathBuf, usize)> =
        roots.iter().rev().cloned().map(|path| (path, 0)).collect();
    while let Some((dir, level)) = stack.pop() {
        if !seen.insert(path_key(&dir)) {
            continue;
        }
        if *budget == 0 {
            truncated = true;
            break;
        }
        *budget -= 1;
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let label = name.to_string_lossy();
            if names
                .iter()
                .any(|expected| label.eq_ignore_ascii_case(expected))
                && path.is_file()
            {
                found.push(path);
            } else if path.is_dir()
                && level < depth
                && !SKIP_DIRS
                    .iter()
                    .any(|skip| label.eq_ignore_ascii_case(skip))
            {
                stack.push((path, level + 1));
            }
        }
    }
    truncated
}
fn unique_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = paths.into_iter().collect();
    found.sort_by_key(|path| path_key(path));
    found.dedup_by(|left, right| path_key(left) == path_key(right));
    found
}
fn file_name_is(path: &Path, expected: &str) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(expected))
}
fn path_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_start_matches(r"\\?\")
        .trim_end_matches('\\')
        .to_lowercase()
}
fn join_paths(paths: &[PathBuf]) -> String {
    let shown: Vec<_> = paths
        .iter()
        .take(3)
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    if paths.len() > 3 {
        format!("{} 等 {} 个", shown.join("、"), paths.len())
    } else {
        shown.join("、")
    }
}

pub(crate) fn interpret(
    provider: &str,
    expected_account: &str,
    success: bool,
    code: i32,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<String> {
    if provider == "qq" {
        let value: Value = serde_json::from_slice(stdout).unwrap_or_default();
        if success
            && value["status"] == "ready"
            && value["account"].as_str() == Some(expected_account)
        {
            return Ok("QQ 初始化完成；后续只读取已监视的群".into());
        }
        let message = match value["status"].as_str() {
            Some("decrypt_setup_required") => "准备账户会自动查找 sqlcipher.exe 和密钥脚本，并自己启动 QQ；找不到工具时再打开「连接器配置」".to_string(),
            Some("database_not_found" | "selection_required") => "未找到指定 QQ 账户的数据库；请检查 QQ 号，或在「连接器配置」填写 nt_msg.db 的完整路径".to_string(),
            Some("consent_required") => "QQ 尚未取得本次初始化授权，请再次点「准备账户」并确认".to_string(),
            Some("ready_legacy_cache") => "旧版缓存没有账户绑定，请配置指定账户的原始 nt_msg.db 后再次准备账户".to_string(),
            _ => {
                let detail = redact_qq_tool_output(&String::from_utf8_lossy(stderr));
                let detail: String = detail.chars().take(160).collect();
                if detail.is_empty() {
                    "QQ 初始化失败。不必事先打开 QQ；准备账户会自己启动 QQ 并读取密钥".to_string()
                } else {
                    format!(
                        "QQ 初始化失败。不必事先打开 QQ；准备账户会自己启动 QQ 并读取密钥。{detail}"
                    )
                }
            }
        };
        bail!("NeedsSetup: {message}（退出码 {code}）");
    }
    let diagnostic = format!(
        "{}\n{}",
        String::from_utf8_lossy(stdout),
        String::from_utf8_lossy(stderr)
    );
    // Only known diagnostics reach the UI; raw process output may contain local keys.
    let message = if diagnostic.contains("OpenProcess")
        || diagnostic.contains("管理员")
        || diagnostic.contains("Access is denied")
    {
        "Windows 拒绝读取微信进程；请关闭日历，以管理员身份运行日历后只重试初始化，完成后可恢复普通启动"
    } else if diagnostic.contains("找不到 Weixin.exe") {
        "请先运行并登录 Windows 微信 4.x（Weixin.exe）再初始化"
    } else if diagnostic.contains("未能自动检测") || diagnostic.contains("binding") {
        "未找到指定微信账户目录；准备账户会按账户名查找 db_storage，也可在「连接器配置」填写"
    } else if diagnostic.contains("没有匹配") || diagnostic.contains("no matching") {
        "未找到此账户的数据库密钥；请确认微信已登录该账户，重新打开目标群后再初始化"
    } else if success && (diagnostic.contains("初始化完成") || diagnostic.contains("已初始化"))
    {
        return Ok("微信初始化完成；后续只读取已监视的群".into());
    } else {
        "微信初始化失败；请检查登录账户、数据库目录、客户端版本及读取权限"
    };
    bail!("NeedsSetup: {message}（退出码 {code}）")
}

#[derive(Default)]
pub struct Setup {
    pub database: String,
    pub sqlcipher: String,
    pub key_script: String,
}
pub fn load(group: &Group) -> Result<Setup> {
    let file = group.profile.join(if group.provider == "qq" {
        "config.toml"
    } else {
        "config.json"
    });
    if !file.exists() {
        return Ok(Setup::default());
    }
    if group.provider == "qq" {
        let v: toml::Value = toml::from_str(&fs::read_to_string(file)?)?;
        let get = |key| {
            v.get(key)
                .and_then(toml::Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        Ok(Setup {
            database: get("db_path"),
            sqlcipher: get("sqlcipher_bin"),
            key_script: get("key_script"),
        })
    } else {
        let v: Value = serde_json::from_slice(&fs::read(file)?)?;
        Ok(Setup {
            database: v["db_dir"].as_str().unwrap_or("").into(),
            ..Default::default()
        })
    }
}
pub fn save(group: &Group, setup: &Setup) -> Result<()> {
    if !setup.database.is_empty() {
        let p = PathBuf::from(&setup.database);
        if !p.is_absolute()
            || !p
                .components()
                .any(|c| c.as_os_str().to_string_lossy() == group.account)
        {
            bail!("数据库路径必须包含此账户的精确目录名，不能绑定其他账户");
        }
        if (group.provider == "qq" && !p.is_file()) || (group.provider != "qq" && !p.is_dir()) {
            bail!("指定的账户数据库路径不存在");
        }
    }
    fs::create_dir_all(&group.profile)?;
    if group.provider == "qq" {
        let file = group.profile.join("config.toml");
        let mut v: toml::Table = if file.exists() {
            toml::from_str(&fs::read_to_string(&file)?)?
        } else {
            toml::Table::new()
        };
        for (key, value) in [
            ("db_path", &setup.database),
            ("sqlcipher_bin", &setup.sqlcipher),
            ("key_script", &setup.key_script),
        ] {
            if value.is_empty() {
                v.remove(key);
            } else {
                v.insert(key.into(), toml::Value::String(value.clone()));
            }
        }
        v.insert("db_uin".into(), toml::Value::String(group.account.clone()));
        fs::write(file, toml::to_string_pretty(&v)?)?;
    } else {
        let file = group.profile.join("config.json");
        let mut v: Value = if file.exists() {
            serde_json::from_slice(&fs::read(&file)?)?
        } else {
            serde_json::json!({})
        };
        if !v.is_object() {
            bail!("微信连接器配置应为 JSON 对象");
        }
        if setup.database.is_empty() {
            v.as_object_mut().unwrap().remove("db_dir");
        } else {
            v["db_dir"] = setup.database.clone().into();
        }
        v["keys_file"] = "all_keys.json".into();
        v["decrypted_dir"] = "decrypted".into();
        fs::write(file, serde_json::to_vec_pretty(&v)?)?;
    }
    Ok(())
}
