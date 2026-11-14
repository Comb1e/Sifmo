use crate::{config::*, model::hash, process};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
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

pub fn initialize(group: &Group) -> Result<String> {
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
    let output = process::capture(
        &group.executable,
        &args,
        &group.profile,
        &[
            (
                "CALENDAR_CONNECTOR_HOME",
                group.profile.to_string_lossy().into_owned(),
            ),
            ("CALENDAR_ACCOUNT", group.account.clone()),
        ],
        None,
        Duration::from_secs(180),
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
        Err(error) if located => bail!(
            "{error}。数据库已按 QQ 号定位；请保持 QQ 登录，并在「连接器配置」填写 sqlcipher.exe 与密钥脚本"
        ),
        Err(error) => Err(error),
    }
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
            Some("decrypt_setup_required") => "请点「连接器配置」填写 sqlcipher.exe 和密钥提取脚本路径，并保持 QQ 登录",
            Some("database_not_found" | "selection_required") => "未找到指定 QQ 账户的数据库；请检查账户 ID，或在「连接器配置」填写 nt_msg.db 的完整路径",
            Some("consent_required") => "QQ 尚未取得本次初始化授权，请重新点击初始化并确认",
            Some("ready_legacy_cache") => "旧版缓存没有账户绑定，请配置指定账户的原始 nt_msg.db 后重新初始化",
            _ => "QQ 初始化失败；请保持 QQ 登录，并检查「连接器配置」中的账户数据库、sqlcipher 和密钥脚本",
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
        "未找到指定微信账户目录；账户 ID 应与 xwechat_files 下的完整目录名一致，也可在「连接器配置」填写 db_storage 路径"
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
