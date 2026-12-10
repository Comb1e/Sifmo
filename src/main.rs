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
mod subscriptions;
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
                    windows::core::w!("Sifmo 启动失败"),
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
            let profile = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("missing profile"))?;
            let quiet = profile == "syxt" && args.get(4).is_some_and(|flag| flag == "quiet");
            let result = browser::snapshot(
                &paths,
                profile,
                args.get(3).ok_or_else(|| anyhow::anyhow!("missing URL"))?,
                &script,
                false,
                quiet,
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
            let profile = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("missing profile"))?;
            let autofill = (profile == "jwxt" || profile == "syxt")
                && args.get(4).is_some_and(|flag| flag == "autofill");
            let result = browser::snapshot(
                &paths,
                profile,
                args.get(3).ok_or_else(|| anyhow::anyhow!("missing URL"))?,
                &script,
                true,
                false,
                autofill,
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
        Some("--refresh-codex") => refresh_subscription_provider(&paths, "codex"),
        Some("--refresh-subscription") => {
            let id = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("请指定订阅标识"))?;
            let settings = config::Settings::load(&paths)?;
            let entry = settings
                .subscriptions
                .iter()
                .find(|e| &e.id == id && !e.archived)
                .ok_or_else(|| anyhow::anyhow!("未找到订阅"))?;
            let _lock = process::UpdateLock::acquire(&paths.root)?;
            subscriptions::refresh_one(entry, &paths)?;
            println!("{}", serde_json::json!({"ok":true,"subscription":id}));
            Ok(())
        }
        Some("--syxt-relogin") => {
            let result = browser::snapshot(
                &paths,
                "syxt",
                &syxt::login_url(),
                &syxt::login_script(),
                false,
                false,
                true,
            );
            match result {
                Ok(value) => println!("{value}"),
                Err(error) => println!("{}", serde_json::json!({"error": error.to_string()})),
            }
            Ok(())
        }
        Some("--refresh-syxt") => {
            let _lock = process::UpdateLock::acquire(&paths.root)?;
            let count = syxt::commit(&paths)?;
            println!("{}", serde_json::json!({"todos": count}));
            Ok(())
        }
        Some("--refresh-grok") => refresh_subscription_provider(&paths, "grok"),
        Some("--check") => {
            let settings = config::Settings::load(&paths)?;
            settings.validate()?;
            let db = store::Store::open(&paths.db())?;
            println!(
                "{}",
                serde_json::json!({"ok":true,"data_dir":paths.root,"events":db.events()?.len(),"configured":settings.configured,"subscriptions":settings.subscriptions.iter().filter(|e|!e.archived).count(),"subscription_reference":subscriptions::registry().reference_revision,"statuses":db.statuses()?})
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

fn refresh_subscription_provider(paths: &config::Paths, provider: &str) -> anyhow::Result<()> {
    let _lock = process::UpdateLock::acquire(&paths.root)?;
    let mut settings = config::Settings::load(paths)?;
    if !settings
        .subscriptions
        .iter()
        .any(|e| e.provider == provider && !e.archived)
    {
        settings.subscriptions.push(subscriptions::Entry {
            id: format!("legacy-{provider}"),
            provider: provider.into(),
            ..Default::default()
        });
        settings.subscriptions_migrated = true;
        settings.save(paths)?;
    }
    let mut failures = Vec::new();
    for entry in settings
        .subscriptions
        .iter()
        .filter(|e| e.provider == provider && !e.archived)
    {
        if let Err(e) = subscriptions::refresh_one(entry, paths) {
            failures.push(format!("{}: {e}", entry.name()));
        }
    }
    println!(
        "{}",
        serde_json::json!({"provider":provider,"failures":failures})
    );
    if !failures.is_empty() {
        anyhow::bail!("部分账户读取失败；缓存已保留");
    }
    Ok(())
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
    if config::Paths::data_dir_override().is_none() {
        anyhow::bail!("演示模式需要独立 SIFMO_DATA_DIR，避免混入真实日程");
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
