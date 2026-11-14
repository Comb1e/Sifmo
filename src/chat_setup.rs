use crate::{config::*, model::hash, process};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

pub fn selected<'a>(selection: Option<(&str, usize)>, groups: &'a [Group]) -> Result<&'a Group> {
    let Some(("group", index)) = selection else {
        bail!("请先添加授权群，并单击列表中的群，再验证或初始化账户");
    };
    groups.get(index).context("授权群已变更，请重新选择")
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
    let bytes = process::bounded(
        &group.executable,
        &["--calendar-contract".into()],
        &group.profile,
        &[],
        None,
        Duration::from_secs(10),
        65536,
    )?;
    let contract: Value = serde_json::from_slice(&bytes).context("CLI 验证响应不是 JSON")?;
    let pins: Value = serde_json::from_str(include_str!("../config/connectors.lock.json"))?;
    if contract["provider"] != group.provider
        || contract["scoped"] != true
        || contract["revision"] != pins[&group.provider]["revision"]
    {
        bail!("CLI 平台或固定版本不匹配，请使用打包的 qq.exe / wx.exe");
    }
    Ok(hash(fs::read(&group.executable)?))
}

pub fn initialize(group: &Group) -> Result<String> {
    if group.sha256.is_empty() || hash(fs::read(&group.executable)?) != group.sha256 {
        bail!("NeedsSetup: 请先验证 CLI（升级连接器后需重新验证）");
    }
    fs::create_dir_all(&group.profile)?;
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
    interpret(
        &group.provider,
        &group.account,
        output.success,
        output.code,
        &output.stdout,
        &output.stderr,
    )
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
            return Ok("QQ 初始化完成；后续只读取已授权群".into());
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
        return Ok("微信初始化完成；后续只读取已授权群".into());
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
