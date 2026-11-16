#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(clippy::too_many_arguments)]
mod accounts;
mod browser;
mod chat_setup;
mod chromium;
mod config;
mod connectors;
mod deepseek;
mod grok;
mod http;
mod jwxt;
mod model;
mod platform;
mod process;
mod store;
mod sync;
mod syxt;
#[cfg(test)]
mod tests;
mod ui;

fn main() {
    if let Err(error) = run() {
        eprintln!("{error:#}");
        if std::env::args().len() == 1 {
            unsafe {
                use windows::{core::PCWSTR, Win32::UI::WindowsAndMessaging::*};
                let _ = MessageBoxW(
                    None,
                    PCWSTR(platform::wide(&error.to_string()).as_ptr()),
                    windows::core::w!("日历启动失败"),
                    MB_OK | MB_ICONERROR,
                );
            }
        }
        std::process::exit(1);
    }
}
fn run() -> anyhow::Result<()> {
    let paths = config::Paths::discover()?;
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--web-snapshot") => {
            use std::io::Read;
            let mut script = String::new();
            std::io::stdin()
                .take(1024 * 1024)
                .read_to_string(&mut script)?;
            let result = browser::snapshot(
                &paths,
                args.get(2)
                    .ok_or_else(|| anyhow::anyhow!("missing profile"))?,
                args.get(3).ok_or_else(|| anyhow::anyhow!("missing URL"))?,
                &script,
                false,
            );
            match result {
                Ok(value) => println!("{value}"),
                Err(e) => println!("{}", serde_json::json!({"error":e.to_string()})),
            };
            Ok(())
        }
        Some("--login") => {
            use std::io::Read;
            let mut script = String::new();
            let _ = std::io::stdin()
                .take(1024 * 1024)
                .read_to_string(&mut script);
            let result = browser::snapshot(
                &paths,
                args.get(2)
                    .ok_or_else(|| anyhow::anyhow!("missing profile"))?,
                args.get(3).ok_or_else(|| anyhow::anyhow!("missing URL"))?,
                &script,
                true,
            );
            match result {
                Ok(value) => println!("{value}"),
                Err(error) => println!("{}", serde_json::json!({"error":error.to_string()})),
            }
            Ok(())
        }
        Some("--discover-courses") => {
            let _lock = process::UpdateLock::acquire(&paths.root)?;
            let courses = connectors::discover_courses(&paths)?;
            let count = courses.len();
            let mut settings = config::Settings::load(&paths)?;
            settings.merge_discovered_courses(courses);
            settings.save(&paths)?;
            store::Store::open(&paths.db())?.status(
                "MOOC",
                "Ok",
                &format!("已读取 {count} 个课程学期；新课程默认不提醒"),
            )?;
            println!(
                "{}",
                serde_json::json!({"courses":count,"new_courses_enabled":false})
            );
            Ok(())
        }
        Some("--refresh") => {
            let settings = preserve_account_logins(&paths, config::Settings::load(&paths)?)?;
            let report = sync::refresh(&paths, &settings)?;
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        Some("--refresh-codex") => {
            let mut settings = config::Settings::load(&paths)?;
            if !settings.accounts.codex_executable.is_file() {
                settings.accounts.codex_executable = accounts::default_codex_executable();
            }
            let _lock = process::UpdateLock::acquire(&paths.root)?;
            let account = accounts::codex(&settings, &paths)?;
            let db = store::Store::open(&paths.db())?;
            db.account(&account)?;
            db.status("Codex", "Ok", "已读取每周额度；五小时窗口不显示")?;
            settings.accounts.codex = true;
            settings.save(&paths)?;
            println!(
                "{}",
                serde_json::json!({"provider":"Codex","weekly_resets":account.resets.iter().map(|q| model::Moment::instant(q.resets_at).label(chrono_tz::Asia::Shanghai)).collect::<Vec<_>>()})
            );
            Ok(())
        }
        Some("--refresh-syxt") => {
            let _lock = process::UpdateLock::acquire(&paths.root)?;
            let count = syxt::commit(&paths)?;
            println!("{}", serde_json::json!({"todos": count}));
            Ok(())
        }
        Some("--refresh-grok") => {
            let _lock = process::UpdateLock::acquire(&paths.root)?;
            let account = accounts::grok(&paths)?;
            let db = store::Store::open(&paths.db())?;
            db.account(&account)?;
            db.status("Grok", "Ok", "已读取账户返回的重置时间")?;
            let mut settings = config::Settings::load(&paths)?;
            settings.accounts.grok = true;
            settings.save(&paths)?;
            println!(
                "{}",
                serde_json::json!({"provider":"Grok","resets":account.resets.iter()
                .map(|q| model::Moment::instant(q.resets_at).label(chrono_tz::Asia::Shanghai)).collect::<Vec<_>>() })
            );
            Ok(())
        }
        Some("--check") => {
            let settings = config::Settings::load(&paths)?;
            settings.validate()?;
            let db = store::Store::open(&paths.db())?;
            println!(
                "{}",
                serde_json::json!({"ok":true,"data_dir":paths.root,"events":db.events()?.len(),"configured":settings.configured,"statuses":db.statuses()?})
            );
            Ok(())
        }
        Some("--verify-api") => {
            let settings = config::Settings::load(&paths)?;
            deepseek::check_key(&settings, &platform::unprotect(&paths)?)?;
            println!("API verified");
            Ok(())
        }
        Some("--demo") => {
            demo(&paths)?;
            let mut settings = preserve_account_logins(&paths, config::Settings::load(&paths)?)?;
            settings.configured = true;
            settings.startup = false;
            ui::run(paths, settings)
        }
        _ => {
            let settings = preserve_account_logins(&paths, config::Settings::load(&paths)?)?;
            ui::run(paths, settings)
        }
    }
}

fn preserve_account_logins(
    paths: &config::Paths,
    mut settings: config::Settings,
) -> anyhow::Result<config::Settings> {
    let install = std::env::current_exe()?
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let codex = accounts::usable_codex_executable(&settings.accounts.codex_executable);
    let mut changed = chat_setup::retain_verified_connectors(&mut settings, &install);
    if codex != settings.accounts.codex_executable {
        settings.accounts.codex_executable = codex;
        changed = true;
    }
    if changed {
        settings.save(paths)?;
    }
    Ok(settings)
}

fn demo(paths: &config::Paths) -> anyhow::Result<()> {
    use model::*;
    if std::env::var_os("CALENDAR_DATA_DIR").is_none() {
        anyhow::bail!("演示模式需要独立 CALENDAR_DATA_DIR，避免混入真实日程");
    }
    let db = store::Store::open(&paths.db())?;
    let tomorrow = today() + chrono::Duration::days(1);
    for (i, (title, category, days)) in [
        ("物理实验 · 光电效应报告", Category::LabReport, 0),
        ("线性代数 · 单元测验", Category::MoocQuiz, 1),
        ("算法课程 · 课程时间调整", Category::ClassChange, 2),
        ("实习招聘 · 技术交流活动", Category::Internship, 1),
        ("模型 API · 限时体验额度", Category::TokenGiveaway, 2),
    ]
    .into_iter()
    .enumerate()
    {
        let date = (tomorrow + chrono::Duration::days(days)).to_string();
        db.save_event(&Event {
            id: format!("demo:{i}"),
            title: format!("[演示] {title}"),
            category,
            start: if i == 0 {
                None
            } else {
                Some(Moment {
                    value: tomorrow.to_string(),
                    date_only: true,
                })
            },
            end: Some(Moment {
                value: date.clone(),
                date_only: true,
            }),
            deadline: if i == 0 || i == 1 {
                crate::ui::input_moment(&format!("{date} 23:30"))?
            } else {
                None
            },
            quota_window_minutes: None,
            timezone: default_zone(),
            status: "active".into(),
            uncertain: false,
            notes: "仅供界面验证的演示数据".into(),
            source_ids: vec![],
            source_url: String::new(),
            manually_edited: false,
        })?;
    }
    // Never manufacture an account reset, including during visual verification.
    db.db
        .execute("DELETE FROM accounts WHERE body LIKE '%演示账户%'", [])?;
    db.db.execute("DELETE FROM events WHERE id LIKE 'account:Codex:演示账户:%' OR id LIKE 'membership:Codex:演示账户:%'", [])?;
    Ok(())
}
