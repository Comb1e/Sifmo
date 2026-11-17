"""Build audited, pinned CLI adapters. Python is a build tool, never an app runtime."""
# CALENDAR_* flags/environment, pipe names and CalendarDPAPI1 are the existing
# adapter wire/storage protocol. Sifmo retains them for verified older helpers
# and encrypted account profiles; they are not application branding.
import hashlib
import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
BUILD = ROOT / ".build" / "connectors"
OUT = ROOT / "dist" / "connectors"
LOCK = json.loads((ROOT / "config" / "connectors.lock.json").read_text())


def run(args, cwd=None):
    subprocess.run(args, cwd=cwd, check=True)


def replace(path, old, new):
    text = path.read_text(encoding="utf-8")
    if old not in text:
        raise RuntimeError(f"Pinned patch no longer matches: {path.name}: {old[:60]}")
    path.write_text(text.replace(old, new, 1), encoding="utf-8")


def prepare(provider):
    spec = LOCK[provider]
    dest = BUILD / provider
    dest.parent.mkdir(parents=True, exist_ok=True)
    if not (dest / ".git").exists():
        run(["git", "clone", "--filter=blob:none", "--no-checkout", spec["repository"], str(dest)])
    run(["git", "checkout", "--force", spec["revision"]], dest)
    # Restore exactly the pinned files on repeated builds; do not touch untracked/user paths.
    run(["git", "restore", "--source=" + spec["revision"], "--worktree", "."], dest)
    main = dest / "src" / "main.rs"
    gate = r'''
    if std::env::args().any(|arg| arg == "--calendar-contract") {
        println!("{}", r#"CONTRACT"#); return;
    }
    if let Some(expected) = std::env::var("CALENDAR_GROUP_ID").ok().filter(|_| std::env::var("WX_DAEMON_MODE").is_err()) {
        let args: Vec<String> = std::env::args().collect();
        let wanted = if "PROVIDER" == "qq" { format!("group:{}", expected) } else { expected.clone() };
        let extract_ok = if "PROVIDER" == "wechat" && args.get(1).map(String::as_str) == Some("extract") {
            args.get(2).and_then(|s| crate::attachment::AttachmentId::decode(s).ok()).is_some_and(|id| id.chat == expected || std::env::var("CALENDAR_GROUP_USERNAME").ok().as_deref() == Some(id.chat.as_str()))
        } else { false };
        if !extract_ok && (!["history", "attachments"].contains(&args.get(1).map(String::as_str).unwrap_or("")) || args.get(2) != Some(&wanted)) {
            eprintln!("Sifmo scope denied: exact history query required"); std::process::exit(4);
        }
    }
'''.replace("CONTRACT", json.dumps({"provider": provider, "revision": spec["revision"], "scoped": True})).replace("PROVIDER", provider)
    if provider == "qq":
        # The QQ crate has no WeChat AttachmentId type: eliminate that branch before compiling.
        start = gate.index("        let extract_ok =")
        end = gate.index("        if !extract_ok", start)
        gate = gate[:start] + "        let extract_ok = false;\n" + gate[end:]
    replace(main, "fn main() {", "fn main() {\n" + gate)
    if provider == "wechat":
        config = dest / "src" / "config.rs"
        replace(config, "pub fn cli_dir() -> PathBuf {", "pub fn cli_dir() -> PathBuf {\n    if let Ok(root) = std::env::var(\"CALENDAR_CONNECTOR_HOME\") { return PathBuf::from(root); }")
        replace(config, "fn find_config_file() -> Result<PathBuf> {", "fn find_config_file() -> Result<PathBuf> {\n    if let Ok(root) = std::env::var(\"CALENDAR_CONNECTOR_HOME\") { return Ok(PathBuf::from(root).join(\"config.json\")); }")
        replace(config, "    Ok(Config {", '''    if let Ok(account) = std::env::var("CALENDAR_ACCOUNT") {
        if !db_dir.components().any(|p| p.as_os_str().to_string_lossy() == account) {
            anyhow::bail!("Sifmo account binding does not match db_dir");
        }
    }
    Ok(Config {''')
        query = dest / "src" / "daemon" / "query.rs"
        replace(query, "fn resolve_username(chat_name: &str, names: &Names) -> Option<String> {", '''fn resolve_username(chat_name: &str, names: &Names) -> Option<String> {
    if std::env::var("CALENDAR_CONNECTOR_HOME").is_ok() {
        let Ok(expected) = std::env::var("CALENDAR_GROUP_ID") else { return None; };
        if chat_name != expected { return None; }
        if expected.ends_with("@chatroom") { return Some(expected); }
        let mut matches: Vec<&String> = names.map.iter().filter(|(uname, display)| uname.ends_with("@chatroom") && display.trim() == expected).map(|(uname, _)| uname).collect();
        matches.sort();
        matches.dedup();
        return (matches.len() == 1).then(|| matches[0].clone());
    }''')
        # Numeric timestamps eliminate host-timezone ambiguity, and stable tie breaks protect paging.
        history = dest / "src" / "cli" / "history.rs"
        replace(history, "pub fn parse_time(s: &str) -> Result<i64> {", "pub fn parse_time(s: &str) -> Result<i64> {\n    if let Ok(t) = s.parse::<i64>() { return Ok(t); }")
        text = query.read_text(encoding="utf-8")
        text = text.replace("ORDER BY create_time DESC", "ORDER BY create_time DESC, local_id DESC")
        text = text.replace("all_rows.sort_by_key(|r| std::cmp::Reverse(r.6));", "all_rows.sort_by_key(|r| std::cmp::Reverse((r.6, r.0, r.7)));")
        text = text.replace('all_msgs.sort_by_key(|m| std::cmp::Reverse(m["timestamp"].as_i64().unwrap_or(0)));', 'all_msgs.sort_by_key(|m| std::cmp::Reverse((m["timestamp"].as_i64().unwrap_or(0), m["local_id"].as_i64().unwrap_or(0))));')
        query.write_text(text, encoding="utf-8")
        # Group picker: id and display name only. No message text, summaries, or private chats.
        replace(query, "// ─── 内部辅助函数", '''pub(crate) fn is_current_wechat_group(local_type: i64, delete_flag: i64, in_room: i64, flag: i64) -> bool {
    // wechat-profile: a room still joined is local_type 2, not deleted, is_in_chat_room 1, and flag bit 1.
    // Leave writes is_in_chat_room = 2. Zero means the account is not in that room.
    local_type == 2 && delete_flag == 0 && in_room == 1 && (flag & 2) != 0
}

#[cfg(test)]
mod current_group_tests {
    use super::is_current_wechat_group;

    #[test]
    fn joined_room_is_kept_and_left_rooms_are_not() {
        assert!(is_current_wechat_group(2, 0, 1, 2));
        assert!(is_current_wechat_group(2, 0, 1, 3));
        assert!(!is_current_wechat_group(2, 0, 2, 2));
        assert!(!is_current_wechat_group(2, 0, 0, 2));
        assert!(!is_current_wechat_group(1, 0, 1, 2));
        assert!(!is_current_wechat_group(2, 1, 1, 2));
        assert!(!is_current_wechat_group(2, 0, 1, 1));
        assert!(!is_current_wechat_group(2, 0, 1, 0));
    }
}

pub async fn q_groups(names: &Names, limit: usize) -> Result<Value> {
    let mut groups: Vec<Value> = names
        .map
        .iter()
        .filter(|(username, _)| names.current_groups.contains(username.as_str()))
        .map(|(username, display)| json!({ "username": username, "display": display.trim() }))
        .collect();
    groups.sort_by(|a, b| a["display"].as_str().unwrap_or("").cmp(b["display"].as_str().unwrap_or("")));
    let total = groups.len();
    groups.truncate(limit);
    Ok(json!({ "groups": groups, "total": total }))
}

// ─── 内部辅助函数''')
        replace(
            query,
            '''pub struct Names {
    /// username -> display_name
    pub map: HashMap<String, String>,
''',
            '''pub struct Names {
    /// username -> display_name
    pub map: HashMap<String, String>,
    /// Chat rooms the account is still in. Left rooms remain in contact until this says otherwise.
    pub current_groups: HashSet<String>,
''',
        )
        replace(
            query,
            '''        let rows: Vec<(String, String, String, i64)> = tokio::task::spawn_blocking(move || {
            let conn = Connection::open(&p2).context("打开 contact.db 失败")?;
            let mut stmt =
                conn.prepare("SELECT username, nick_name, remark, verify_flag FROM contact")?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1).unwrap_or_default(),
                        row.get::<_, String>(2).unwrap_or_default(),
                        row.get::<_, i64>(3).unwrap_or(0),
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok::<_, anyhow::Error>(rows)
        })
        .await??;

        for (uname, nick, remark, vf) in rows {''',
            '''        let loaded: (Vec<(String, String, String, i64)>, HashSet<String>) = tokio::task::spawn_blocking(move || {
            let conn = Connection::open(&p2).context("打开 contact.db 失败")?;
            let mut stmt =
                conn.prepare("SELECT username, nick_name, remark, verify_flag FROM contact")?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1).unwrap_or_default(),
                        row.get::<_, String>(2).unwrap_or_default(),
                        row.get::<_, i64>(3).unwrap_or(0),
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut membership = conn.prepare(
                "SELECT username, local_type, delete_flag, is_in_chat_room, flag FROM contact WHERE username LIKE '%@chatroom'",
            )?;
            let mut current_groups = HashSet::new();
            for row in membership.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1).unwrap_or(0),
                    row.get::<_, i64>(2).unwrap_or(0),
                    row.get::<_, i64>(3).unwrap_or(0),
                    row.get::<_, i64>(4).unwrap_or(0),
                ))
            })? {
                let (username, local_type, delete_flag, in_room, flag) = row?;
                if is_current_wechat_group(local_type, delete_flag, in_room, flag) {
                    current_groups.insert(username);
                }
            }
            Ok::<_, anyhow::Error>((rows, current_groups))
        })
        .await??;
        let (rows, found_groups) = loaded;
        current_groups = found_groups;

        for (uname, nick, remark, vf) in rows {''',
        )
        replace(
            query,
            '''    let mut map = HashMap::new();
    let mut verify_flags: HashMap<String, i64> = HashMap::new();
    if let Some(p) = path {''',
            '''    let mut map = HashMap::new();
    let mut verify_flags: HashMap<String, i64> = HashMap::new();
    let mut current_groups = HashSet::new();
    if let Some(p) = path {''',
        )
        replace(
            query,
            '''        msg_db_keys: Vec::new(),
        biz_msg_db_keys: Vec::new(),
        verify_flags,
    })
}''',
            '''        msg_db_keys: Vec::new(),
        biz_msg_db_keys: Vec::new(),
        verify_flags,
        current_groups,
    })
}''',
        )
        daemon = dest / "src" / "daemon" / "mod.rs"
        replace(daemon, "use std::collections::HashMap;", "use std::collections::{HashMap, HashSet};")
        replace(
            daemon,
            '''            verify_flags: HashMap::new(),
        }''',
            '''            verify_flags: HashMap::new(),
            current_groups: HashSet::new(),
        }''',
        )
        ipc = dest / "src" / "ipc.rs"
        replace(ipc, '''    Contacts {
        #[serde(skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default = "default_limit_50")]
        limit: usize,
    },''', '''    Contacts {
        #[serde(skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default = "default_limit_50")]
        limit: usize,
    },
    Groups {
        #[serde(default = "default_limit_50")]
        limit: usize,
    },''')
        cli = dest / "src" / "cli" / "mod.rs"
        replace(cli, "pub mod contacts;\n", "pub mod contacts;\npub mod groups;\n")
        replace(cli, '''    /// 查看联系人
    Contacts {
        /// 按名字过滤
        #[arg(short = 'q', long)]
        query: Option<String>,
        /// 显示数量
        #[arg(short = 'n', long, default_value = "50")]
        limit: usize,
        /// 输出 JSON（默认 YAML）
        #[arg(long)]
        json: bool,
    },''', '''    /// 查看联系人
    Contacts {
        /// 按名字过滤
        #[arg(short = 'q', long)]
        query: Option<String>,
        /// 显示数量
        #[arg(short = 'n', long, default_value = "50")]
        limit: usize,
        /// 输出 JSON（默认 YAML）
        #[arg(long)]
        json: bool,
    },
    /// 列出群聊，只返回群 ID 和显示名
    Groups {
        /// 显示数量
        #[arg(short = 'n', long, default_value = "50")]
        limit: usize,
        /// 输出 JSON（默认 YAML）
        #[arg(long)]
        json: bool,
    },''')
        replace(
            cli,
            "Commands::Contacts { query, limit, json } => contacts::cmd_contacts(query, limit, json),\n",
            "Commands::Contacts { query, limit, json } => contacts::cmd_contacts(query, limit, json),\n        Commands::Groups { limit, json } => groups::cmd_groups(limit, json),\n",
        )
        server = dest / "src" / "daemon" / "server.rs"
        replace(server, '''        Contacts { query, limit } => {
            match query::q_contacts(&names_arc, query.as_deref(), limit).await {
                Ok(v) => Response::ok(v),
                Err(e) => Response::err(e.to_string()),
            }
        }''', '''        Contacts { query, limit } => {
            match query::q_contacts(&names_arc, query.as_deref(), limit).await {
                Ok(v) => Response::ok(v),
                Err(e) => Response::err(e.to_string()),
            }
        }
        Groups { limit } => {
            match query::q_groups(&names_arc, limit).await {
                Ok(v) => Response::ok(v),
                Err(e) => Response::err(e.to_string()),
            }
        }''')
        (dest / "src" / "cli" / "groups.rs").write_text(
            """use anyhow::Result;
use crate::ipc::Request;
use super::transport;
use super::output::{resolve, print_value};

pub fn cmd_groups(limit: usize, json: bool) -> Result<()> {
    let resp = transport::send(Request::Groups { limit })?;
    print_value(&resp.data, &resolve(json))
}
""",
            encoding="utf-8",
        )
        init = dest / "src" / "cli" / "init.rs"
        replace(init, "fn find_or_create_config_path() -> std::path::PathBuf {", '''fn find_or_create_config_path() -> std::path::PathBuf {
    if let Ok(root) = std::env::var("CALENDAR_CONNECTOR_HOME") {
        return std::path::PathBuf::from(root).join("config.json");
    }''')
        replace(init, "let entries = scanner::scan_keys(&db_dir)?;", '''let entries = scanner::scan_keys(&db_dir)?;
    if entries.is_empty() { anyhow::bail!("没有匹配此账户数据库的密钥，请保持微信登录后重试"); }''')
        replace(config, "pub fn auto_detect_db_dir() -> Option<PathBuf> {", '''pub fn auto_detect_db_dir() -> Option<PathBuf> {
    if let Ok(account) = std::env::var("CALENDAR_ACCOUNT") {
        // Select only the configured account; do not silently choose whichever account is newest.
        let home = dirs::document_dir()?;
        let roots = [home.join("xwechat_files"), home.join("WeChat Files")];
        for root in roots { let path = root.join(&account).join("db_storage"); if path.is_dir() { return Some(path); } }
        if let Ok(cfg) = load_config() { if cfg.db_dir.is_dir() { return Some(cfg.db_dir); } }
        return None;
    }''')
        # Protect the local decryption-key file at rest; decrypt only in the bounded helper.
        cargo = dest / "Cargo.toml"
        replace(cargo, '    "Win32_UI_Shell",', '    "Win32_UI_Shell",\n    "Win32_Security_Cryptography",')
        cipher_src = ROOT / "scripts" / "wechat_windows_cipher.rs"
        (dest / "src" / "scanner" / "windows_cipher.rs").write_text(
            cipher_src.read_text(encoding="utf-8"), encoding="utf-8"
        )
        replace(
            dest / "src" / "scanner" / "mod.rs",
            '#[cfg(target_os = "windows")]\nmod windows;\n',
            '#[cfg(target_os = "windows")]\nmod windows;\n#[cfg(target_os = "windows")]\nmod windows_cipher;\n',
        )
        windows = dest / "src" / "scanner" / "windows.rs"
        replace(windows, "use anyhow::{Context, Result};", "use anyhow::{bail, Result};")
        replace(
            windows,
            '''pub fn scan_keys(db_dir: &Path) -> Result<Vec<KeyEntry>> {
    let pid = find_wechat_pid().context("找不到 Weixin.exe 进程，请确认微信正在运行")?;
    eprintln!("WeChat PID: {}", pid);

    // SAFETY: OpenProcess 请求读取权限
    let process = unsafe {
        OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, false, pid)
            .context("OpenProcess 失败，请以管理员权限运行")?
    };

    let db_salts = collect_db_salts(db_dir);
    eprintln!("找到 {} 个加密数据库", db_salts.len());

    eprintln!("扫描进程内存...");
    let raw_keys = scan_memory(process)?;
    eprintln!("找到 {} 个候选密钥", raw_keys.len());

    // SAFETY: 关闭进程句柄
    unsafe {
        let _ = CloseHandle(process);
    }''',
            '''pub fn scan_keys(db_dir: &Path) -> Result<Vec<KeyEntry>> {
    match super::windows_cipher::scan_config_cipher(db_dir) {
        Ok(entries) if !entries.is_empty() => return Ok(entries),
        Ok(_) => eprintln!("Config.Cipher 未匹配到密钥，继续旧格式扫描"),
        Err(err) => {
            let message = err.to_string();
            if message.contains("管理员") || message.contains("找不到 Weixin.exe") {
                return Err(err);
            }
            eprintln!("Config.Cipher 扫描未完成");
        }
    }
    let mut pids = super::windows_cipher::weixin_pids();
    if pids.is_empty() {
        if let Some(pid) = find_wechat_pid() {
            pids.push(pid);
        }
    }
    if pids.is_empty() {
        bail!("找不到 Weixin.exe 进程，请确认微信正在运行");
    }
    let db_salts = collect_db_salts(db_dir);
    eprintln!("找到 {} 个加密数据库", db_salts.len());
    let mut opened = false;
    let mut raw_keys = Vec::new();
    for pid in pids {
        let process = match unsafe {
            OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, false, pid)
        } {
            Ok(process) => process,
            Err(_) => continue,
        };
        opened = true;
        eprintln!("WeChat PID: {}", pid);
        raw_keys = scan_memory(process)?;
        unsafe {
            let _ = CloseHandle(process);
        }
        if !raw_keys.is_empty() {
            break;
        }
    }
    if !opened {
        bail!("OpenProcess 失败，请以管理员权限运行");
    }
    eprintln!("找到 {} 个候选密钥", raw_keys.len());''',
        )
        replace(init, "std::fs::write(&keys_file_path, serde_json::to_string_pretty(&keys_json)?)", "config::calendar_write_keys(&keys_file_path, &serde_json::to_string_pretty(&keys_json)?)")
        daemon = dest / "src" / "daemon" / "mod.rs"
        replace(daemon, "tokio::fs::read_to_string(&cfg.keys_file)\n        .await", "config::calendar_read_keys(&cfg.keys_file)")
        with config.open("a", encoding="utf-8") as file:
            file.write(r'''
#[cfg(windows)]
pub fn calendar_write_keys(path: &Path, text: &str) -> Result<()> {
    use windows::{core::PCWSTR, Win32::{Security::Cryptography::*, Foundation::*}};
    if std::env::var("CALENDAR_CONNECTOR_HOME").is_err() { std::fs::write(path,text)?; return Ok(()); }
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData:text.len() as u32, pbData:text.as_ptr() as *mut _ };
        let mut output = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(&input, PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output)?;
        let mut bytes = b"CalendarDPAPI1".to_vec();
        bytes.extend_from_slice(std::slice::from_raw_parts(output.pbData,output.cbData as usize));
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        std::fs::write(path,bytes)?;
    }
    Ok(())
}
#[cfg(windows)]
pub fn calendar_read_keys(path: &Path) -> Result<String> {
    use windows::Win32::{Security::Cryptography::*, Foundation::*};
    let bytes = std::fs::read(path)?;
    if !bytes.starts_with(b"CalendarDPAPI1") {
        let text = String::from_utf8(bytes)?;
        calendar_write_keys(path,&text)?;
        return Ok(text);
    }
    unsafe {
        let data = &bytes[b"CalendarDPAPI1".len()..];
        let input = CRYPT_INTEGER_BLOB { cbData:data.len() as u32, pbData:data.as_ptr() as *mut _ };
        let mut output = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(&input,None,None,None,None,CRYPTPROTECT_UI_FORBIDDEN,&mut output)?;
        let text = String::from_utf8(std::slice::from_raw_parts(output.pbData,output.cbData as usize).to_vec());
        std::ptr::write_bytes(output.pbData,0,output.cbData as usize);
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        Ok(text?)
    }
}
''')
        for relative in ["src/daemon/server.rs", "src/cli/transport.rs"]:
            file = dest / relative
            text = file.read_text(encoding="utf-8")
            text = text.replace('"wx-cli-daemon".to_ns_name::<GenericNamespaced>()?', 'crate::config::calendar_pipe_name().to_ns_name::<GenericNamespaced>()?')
            text = text.replace(
                'let name = "wx-cli-daemon"\n        .to_ns_name::<GenericNamespaced>()',
                'let name = crate::config::calendar_pipe_name()\n        .to_ns_name::<GenericNamespaced>()',
            )
            file.write_text(text, encoding="utf-8")
        with config.open("a", encoding="utf-8") as file:
            file.write('''\n#[cfg(windows)]
pub fn calendar_pipe_name() -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    cli_dir().to_string_lossy().to_lowercase().hash(&mut hash);
    format!("calendar-wx-{:x}", hash.finish())
}\n''')
    else:
        config = dest / "src" / "config.rs"
        replace(config, "pub fn config_dir() -> Result<PathBuf> {", "pub fn config_dir() -> Result<PathBuf> {\n    if let Ok(root) = std::env::var(\"CALENDAR_CONNECTOR_HOME\") { let root=PathBuf::from(root); std::fs::create_dir_all(&root)?; return Ok(root); }")
        db = dest / "src" / "db.rs"
        replace(db, "    let mut candidates = if account.is_some() && explicit_path.is_none() {", '''    let bound_path = crate::config::get_config().ok().and_then(|cfg| cfg.db_path)
        .filter(|path| path.is_file() && account.is_some_and(|id| account_from_db_path(path).as_deref() == Some(id)));
    if let Some(path) = bound_path { return Ok(path); }
    let mut candidates = if account.is_some() && explicit_path.is_none() {''')
        replace(db, "pub fn decrypted_db_path(raw_db: &Path) -> PathBuf {", '''pub fn decrypted_db_path(raw_db: &Path) -> PathBuf {
    if let Ok(root) = std::env::var("CALENDAR_CONNECTOR_HOME") {
        return PathBuf::from(root).join("decrypted").join("nt_msg_decrypted.db");
    }''')
        replace(db, "pub fn detect_db_path() -> Result<PathBuf> {", '''pub fn detect_db_path() -> Result<PathBuf> {
    if let Ok(account) = std::env::var("CALENDAR_ACCOUNT") {
        let cfg = crate::config::get_config()?;
        let path = cfg.db_path.as_ref().ok_or_else(|| anyhow::anyhow!("Sifmo account needs initialization"))?;
        if !path.components().any(|p| p.as_os_str().to_string_lossy() == account) {
            anyhow::bail!("Sifmo account binding does not match configured database");
        }
        let decrypted = decrypted_db_path(path);
        if decrypted.exists() && decrypted_copy_is_current(path, &decrypted) { return Ok(decrypted); }
        return Ok(path.clone());
    }''')
        text = db.read_text(encoding="utf-8").replace("ORDER BY {TIMESTAMP} DESC", "ORDER BY {TIMESTAMP} DESC, {MSG_ID} DESC")
        # QQ's column constants differ across versions. Pin the verified id constant.
        db.write_text(text, encoding="utf-8")
        replace(db, "use std::path::{Path, PathBuf};", "use std::collections::{HashMap, HashSet};\nuse std::path::{Path, PathBuf};")
        replace(
            db,
            '''pub fn decrypted_binding_path(decrypted: &Path) -> PathBuf {
    decrypted.with_file_name("nt_msg_decrypted.binding.json")
}''',
            '''pub fn decrypted_binding_path(decrypted: &Path) -> PathBuf {
    let name = decrypted
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("nt_msg_decrypted.db");
    let binding = name
        .strip_suffix(".db")
        .map(|stem| format!("{stem}.binding.json"))
        .unwrap_or_else(|| format!("{name}.binding.json"));
    decrypted.with_file_name(binding)
}''',
        )
        replace(
            db,
            '''pub fn list_contacts(query: Option<&str>, limit: usize, kind: &str) -> Result<Vec<Contact>> {''',
            r'''fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    let mut stmt = conn.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")?;
    let mut rows = stmt.query([name])?;
    Ok(rows.next()?.is_some())
}

fn plaintext_sqlite(path: &Path) -> bool {
    Connection::open(path)
        .and_then(|conn| conn.query_row("PRAGMA schema_version", [], |_| Ok(())))
        .is_ok()
}

/// Group names live in group_info.db, which uses the same NT key as nt_msg.db.
fn group_display_names() -> HashMap<String, String> {
    let Some(path) = open_group_info() else {
        return HashMap::new();
    };
    let Ok(conn) = Connection::open(path) else {
        return HashMap::new();
    };
    let mut names = HashMap::new();
    for table in ["group_detail_info_ver1", "group_list"] {
        let Ok(mut stmt) = conn.prepare(&format!(
            r#"SELECT "60001", "60007" FROM "{table}" WHERE "60001" IS NOT NULL"#
        )) else {
            continue;
        };
        let Ok(mut rows) = stmt.query([]) else {
            continue;
        };
        while let Ok(Some(row)) = rows.next() {
            let id = match row.get_ref(0) {
                Ok(rusqlite::types::ValueRef::Integer(value)) if value > 0 => value.to_string(),
                Ok(rusqlite::types::ValueRef::Text(bytes)) => {
                    let text = String::from_utf8_lossy(bytes).trim().to_string();
                    if text.is_empty() || text == "0" || !text.chars().all(|c| c.is_ascii_digit()) {
                        continue;
                    }
                    text
                }
                _ => continue,
            };
            let Some(name) = row.get::<_, Option<String>>(1).ok().flatten() else {
                continue;
            };
            let name = name.trim().to_string();
            if name.is_empty() {
                continue;
            }
            names.insert(id, name);
        }
    }
    names
}

fn open_group_info() -> Option<PathBuf> {
    let raw = crate::config::get_config().ok()?.db_path?;
    let source = raw.parent()?.join("group_info.db");
    if !source.is_file() {
        return None;
    }
    if plaintext_sqlite(&source) {
        return Some(source);
    }
    let output = if let Ok(root) = std::env::var("CALENDAR_CONNECTOR_HOME") {
        PathBuf::from(root).join("decrypted").join("group_info_decrypted.db")
    } else {
        source.with_file_name("group_info_decrypted.db")
    };
    if output.is_file() && decrypted_copy_is_current(&source, &output) && plaintext_sqlite(&output) {
        return Some(output);
    }
    let key = crate::config::get_key().ok().flatten()?;
    crate::decrypt::decrypt_with_sqlcipher(&source, &output, &key).ok()?;
    plaintext_sqlite(&output).then_some(output)
}

fn current_group_ids() -> Result<Vec<String>> {
    let path = open_group_info().context("没有找到 group_info.db，不能列出仍在的群")?;
    let conn = Connection::open(&path).context("打不开 group_info.db")?;
    if !table_exists(&conn, "group_list")? {
        anyhow::bail!("group_info.db 没有当前群列表");
    }
    let mut stmt = conn.prepare(r#"SELECT "60001" FROM group_list WHERE "60001" IS NOT NULL"#)?;
    let mut rows = stmt.query([])?;
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        let id = match row.get_ref(0) {
            Ok(rusqlite::types::ValueRef::Integer(value)) if value > 0 => value.to_string(),
            Ok(rusqlite::types::ValueRef::Text(bytes)) => {
                let text = String::from_utf8_lossy(bytes).trim().to_string();
                if text.is_empty() || text == "0" || !text.chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                text
            }
            _ => continue,
        };
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn list_named_groups(_conn: &Connection, query: Option<&str>, contacts: &mut Vec<Contact>) -> Result<()> {
    let names = group_display_names();
    let mut ids = current_group_ids()?;
    let needle = query.unwrap_or("").trim().to_lowercase();
    ids.sort_by(|left, right| {
        names
            .get(left)
            .map(String::as_str)
            .unwrap_or(left)
            .cmp(names.get(right).map(String::as_str).unwrap_or(right))
    });
    for id in ids {
        let name = names
            .get(&id)
            .filter(|name| !name.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| id.clone());
        if !needle.is_empty()
            && !id.to_lowercase().contains(&needle)
            && !name.to_lowercase().contains(&needle)
        {
            continue;
        }
        contacts.push(Contact {
            id: format!("group:{id}"),
            name,
            kind: "group".to_string(),
        });
    }
    Ok(())
}

pub fn list_contacts(query: Option<&str>, limit: usize, kind: &str) -> Result<Vec<Contact>> {''',
        )
        replace(
            db,
            '''    if kind == "all" || kind == "group" {
        if let Some(q) = query {
            let pattern = format!("%{}%", q);
            let sql = format!(
                "SELECT DISTINCT {GROUP_NAME}
                 FROM dataline_msg_table
                 WHERE {GROUP_NAME} LIKE ?
                 LIMIT ?"
            );
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(params![pattern, limit as i64])?;
            while let Some(row) = rows.next()? {
                let name: String = row
                    .get::<_, Option<String>>(0)?
                    .unwrap_or_else(|| "未知群聊".to_string());
                contacts.push(Contact {
                    id: format!("group:{}", name),
                    name,
                    kind: "group".to_string(),
                });
            }
        } else {
            let sql = format!("SELECT DISTINCT {GROUP_NAME} FROM dataline_msg_table LIMIT ?");
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query([limit as i64])?;
            while let Some(row) = rows.next()? {
                let name: String = row
                    .get::<_, Option<String>>(0)?
                    .unwrap_or_else(|| "未知群聊".to_string());
                contacts.push(Contact {
                    id: format!("group:{}", name),
                    name,
                    kind: "group".to_string(),
                });
            }
        }
    }''',
            '''    if kind == "all" || kind == "group" {
        list_named_groups(&conn, query, &mut contacts)?;
    }''',
        )
        replace(
            db,
            '''            "SELECT {MSG_ID},{GROUP_SENDER_ID},{C2C_SENDER_NAME},{CONTENT},{TIMESTAMP},{IS_SENDER_ME}
             FROM dataline_msg_table
             WHERE {GROUP_NAME} = ? {} AND {CONTENT} IS NOT NULL
             ORDER BY {TIMESTAMP} DESC, {MSG_ID} DESC
             LIMIT ? OFFSET ?",''',
            '''            "SELECT {MSG_ID},[40033],[40093],{CONTENT},{TIMESTAMP},[40013]
             FROM group_msg_table
             WHERE [40027] = ? {} AND {CONTENT} IS NOT NULL
             ORDER BY {TIMESTAMP} DESC, {MSG_ID} DESC
             LIMIT ? OFFSET ?",''',
        )
        decrypt = dest / "src" / "decrypt.rs"
        replace(
            decrypt,
            '    let clean_path = output.with_file_name("nt_msg_clean.db");',
            '''    let clean_name = output
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix("_decrypted.db"))
        .map(|stem| format!("{stem}_clean.db"))
        .unwrap_or_else(|| "nt_msg_clean.db".to_string());
    let clean_path = output.with_file_name(clean_name);''',
        )
        replace(
            decrypt,
            '''/// 剥离 SQLCipher 1024-byte 头
fn strip_sqlcipher_header(raw: &Path, clean: &Path) -> Result<()> {
    let mut file =
        std::fs::File::open(raw).with_context(|| format!("无法打开: {}", raw.display()))?;

    // 读取前 16 字节检测是否是 SQLCipher 格式
    let mut header = [0u8; 16];
    file.read_exact(&mut header)?;

    let file_size = file.metadata()?.len();

    file.seek(std::io::SeekFrom::Start(0))?;
    let mut all_data = Vec::with_capacity(file_size as usize);
    file.read_to_end(&mut all_data)?;

    if all_data.starts_with(b"SQLite format 3") {
        // 没有 header，直接复制
        std::fs::write(clean, &all_data)
            .with_context(|| format!("写入 clean DB 失败: {}", clean.display()))?;
        eprintln!("  [无 header] 直接复制");
        return Ok(());
    }

    // 有 header，剥离前 1024 字节
    if all_data.len() > 1024 {
        let clean_data = &all_data[1024..];
        if clean_data.starts_with(b"SQLite format 3") {
            std::fs::write(clean, clean_data)
                .with_context(|| format!("写入 clean DB 失败: {}", clean.display()))?;
            eprintln!("  [剥离 1024-byte header] OK");
            return Ok(());
        }
    }

    bail!("无法识别的 DB 格式，前 16 字节: {:02X?}", header);
}''',
            r'''/// 剥离 SQLCipher 1024-byte 头。
/// NTQQ 的伪装头是 "SQLite header 3"，密文从偏移 1024 开始，不会是明文 SQLite。
fn strip_sqlcipher_header(raw: &Path, clean: &Path) -> Result<()> {
    let mut file =
        std::fs::File::open(raw).with_context(|| format!("无法打开: {}", raw.display()))?;
    let mut header = [0u8; 16];
    file.read_exact(&mut header)?;
    let mut output = std::fs::File::create(clean)
        .with_context(|| format!("写入 clean DB 失败: {}", clean.display()))?;
    if header.starts_with(b"SQLite format 3") {
        file.seek(std::io::SeekFrom::Start(0))?;
        std::io::copy(&mut file, &mut output)
            .with_context(|| format!("写入 clean DB 失败: {}", clean.display()))?;
        eprintln!("  [无 header] 直接复制");
        return Ok(());
    }
    if &header == b"SQLite header 3\0" {
        file.seek(std::io::SeekFrom::Start(1024))?;
        let copied = std::io::copy(&mut file, &mut output)
            .with_context(|| format!("写入 clean DB 失败: {}", clean.display()))?;
        if copied == 0 {
            bail!("QQ 数据库在文件头之后没有内容");
        }
        eprintln!("  [剥离 1024-byte header] OK");
        return Ok(());
    }
    bail!("无法识别的 DB 格式");
}''',
        )
        commands = dest / "src" / "commands.rs"
        replace(
            commands,
            '''            let decrypted = decrypt::ensure_decrypted().map_err(|err| {
                err.context(CommandFailure::new(
                    EXIT_REPAIR_REQUIRED,
                    "解密失败。请确认 QQ NT 已登录，并检查 sqlcipher 与密钥提取工具配置。",
                ))
            })?;''',
            '''            let decrypted = decrypt::ensure_decrypted().map_err(|err| {
                let detail = redact_tool_detail(&err.to_string());
                let message = if detail.is_empty() {
                    "解密失败。请确认 QQ NT 已登录，并检查 sqlcipher 与密钥提取工具配置。".to_string()
                } else {
                    format!("解密失败。请确认 QQ NT 已登录，并检查 sqlcipher 与密钥提取工具配置。{detail}")
                };
                anyhow!(CommandFailure::new(EXIT_REPAIR_REQUIRED, message))
            })?;''',
        )
        replace(
            commands,
            '''/// 初始化数据库。交互终端会在用户授权后解密；Agent 必须显式传入授权标志。
pub fn init(''',
            '''fn redact_tool_detail(text: &str) -> String {
    let mut kept = Vec::new();
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if line.contains("密钥") || lower.contains("pragma key") || lower.contains("key =") {
            continue;
        }
        let parts: Vec<&str> = line
            .split_whitespace()
            .filter(|token| {
                let token = token.trim_matches(|c: char| !c.is_ascii_graphic());
                !(token.len() == 16
                    && token
                        .chars()
                        .all(|c| c.is_ascii_graphic() && !c.is_ascii_whitespace()))
            })
            .collect();
        if !parts.is_empty() {
            kept.push(parts.join(" "));
        }
    }
    kept.join(" ").chars().take(160).collect()
}

/// 初始化数据库。交互终端会在用户授权后解密；Agent 必须显式传入授权标志。
pub fn init(''',
        )
        # Sifmo never indexes all conversations. Eliminate DuckDB and its DLL entirely.
        cargo = dest / "Cargo.toml"
        text = cargo.read_text(encoding="utf-8")
        text = "\n".join(line for line in text.splitlines() if not line.startswith("duckdb =")) + "\n"
        cargo.write_text(text, encoding="utf-8")
        (dest / "src" / "db_index.rs").write_text('''use anyhow::{bail, Result};
use serde::Serialize;
use std::path::PathBuf;
#[derive(Serialize)]
pub struct SearchResult { pub chat_name:String, pub chat_id:String, pub sender_name:String, pub content:String, pub time_str:String }
pub fn search(_keyword:&str,_chat:Option<&str>,_limit:usize)->Result<Vec<SearchResult>> {bail!("Sifmo disables global indexing")}
pub fn import_all(_path:&PathBuf,_cache:&crate::cache::ContactCache)->Result<usize> {bail!("Sifmo disables global indexing")}
pub fn get_path()->Result<PathBuf> {bail!("Sifmo disables global indexing")}
''', encoding="utf-8")
    if "--prepare-only" not in sys.argv:
        run(["cargo", "build", "--release"], dest)
        OUT.mkdir(parents=True, exist_ok=True)
        binary = dest / "target" / "release" / spec["binary"]
        output = OUT / spec["binary"]
        output.write_bytes(binary.read_bytes())
        manifest = dict(spec, provider=provider, sha256=hashlib.sha256(output.read_bytes()).hexdigest())
        output.with_suffix(".manifest.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
        (OUT / (provider + "-LICENSE.txt")).write_bytes((dest / "LICENSE").read_bytes())


if __name__ == "__main__":
    providers = [p for p in sys.argv[1:] if p in LOCK] or list(LOCK)
    for provider in providers:
        prepare(provider)
