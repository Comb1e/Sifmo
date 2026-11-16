use crate::{
    config::*,
    connectors::{self, Connector},
    model::*,
    store::Store,
};
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Report {
    pub collected: usize,
    pub changed: usize,
    pub events: usize,
    pub failures: Vec<String>,
}
fn record_syxt(
    db: &mut Store,
    result: anyhow::Result<Vec<Event>>,
    report: &mut Report,
) -> Result<()> {
    match result {
        Ok(events) => {
            let count = events.len();
            db.commit_syxt(&events)?;
            db.status("syxt", "Ok", &format!("待办 {count} 项"))?;
            report.events += count;
        }
        Err(error) => {
            let message = error.to_string();
            let state = if message.contains("NeedsLogin") {
                "NeedsLogin"
            } else {
                "Failed"
            };
            db.status("syxt", state, &message)?;
            report.failures.push(format!("syxt: {message}"));
        }
    }
    Ok(())
}
fn record(
    db: &mut Store,
    scope: &str,
    result: anyhow::Result<connectors::Collected>,
    report: &mut Report,
) -> Result<()> {
    match result {
        Ok(batch) => {
            report.collected += batch.items.len();
            report.changed += db.enqueue(&batch.items)?;
            if let Some(cursor) = &batch.chat_cursor {
                db.set_chat_cursor(scope, cursor)?;
            }
            db.set_checkpoint(scope, batch.checkpoint)?;
            let message = if batch.note.is_empty() {
                "已读取；新内容已保存到待分析队列".to_string()
            } else {
                batch.note
            };
            db.status(scope, "Ok", &message)?;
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
            db.status(scope, state, &message)?;
            report.failures.push(format!("{scope}: {message}"));
        }
    }
    Ok(())
}
pub fn refresh(paths: &Paths, settings: &Settings) -> Result<Report> {
    let _update_lock = crate::process::UpdateLock::acquire(&paths.root)?;
    let mut db = Store::open(&paths.db())?;
    let mut phase = Phase::Idle;
    phase.transition(Phase::Collecting)?;
    db.set_meta("phase", "Collecting")?;
    let mut report = Report::default();
    let key = crate::platform::unprotect(paths).ok();
    for g in settings.groups.iter().filter(|g| g.enabled) {
        let chat = connectors::Chat { group: g, settings };
        let scope = chat.scope();
        let result = chat.collect(&db);
        record(&mut db, &scope, result, &mut report)?;
        if g.provider == "wechat" {
            // The app's patched CLI uses its own profile/pipe. Never stop an unrelated daemon.
            let _ = crate::process::bounded(
                &g.executable,
                &["daemon".into(), "stop".into()],
                &g.profile,
                &[(
                    "CALENDAR_CONNECTOR_HOME",
                    g.profile.to_string_lossy().into_owned(),
                )],
                None,
                std::time::Duration::from_secs(5),
                65536,
            );
        }
    }
    for c in settings.courses.iter().filter(|c| c.enabled) {
        let scope = format!("mooc:{}:{}", c.id, c.term_id);
        let result = connectors::course(paths, c);
        record(&mut db, &scope, result, &mut report)?;
    }
    for p in settings.public_sources.iter().filter(|p| p.enabled) {
        let result = connectors::public(settings, p, key.as_deref());
        record(&mut db, &p.id, result, &mut report)?;
    }
    if settings.accounts.codex {
        store_account(
            &mut db,
            "Codex",
            crate::accounts::codex(settings, paths),
            &mut report,
        )?;
    }
    if settings.accounts.grok {
        store_account(&mut db, "Grok", crate::accounts::grok(paths), &mut report)?;
    }
    if settings.syxt {
        record_syxt(&mut db, crate::syxt::collect(paths), &mut report)?;
    }
    phase.transition(Phase::Extracting)?;
    db.set_meta("phase", "Extracting")?;
    let pending: Vec<_> = db
        .pending()?
        .into_iter()
        .filter(|i| scope_allowed(i, settings))
        .collect();
    if !pending.is_empty() {
        if let Some(key) = key {
            let mut batch = Vec::new();
            let mut length = 0;
            for item in pending {
                if !batch.is_empty()
                    && length + item.text.chars().count() > settings.batch_characters
                {
                    analyze(paths, settings, &key, &mut db, &batch, &mut report)?;
                    batch.clear();
                    length = 0;
                }
                length += item.text.chars().count();
                batch.push(item);
            }
            if !batch.is_empty() {
                analyze(paths, settings, &key, &mut db, &batch, &mut report)?;
            }
        } else {
            report
                .failures
                .push("请在设置中保存 DeepSeek API Key；待分析内容已保留".into());
        }
    }
    sync_mooc_completion(&db)?;
    phase.transition(Phase::Committing)?;
    db.set_meta("phase", "Committing")?;
    db.set_meta("last_refresh", &Utc::now().timestamp().to_string())?;
    db.set_meta("last_report", &serde_json::to_string(&report)?)?;
    phase.transition(Phase::Idle)?;
    db.set_meta("phase", "Idle")?;
    crate::platform::log(
        paths,
        &format!(
            "refresh collected={} changed={} events={} failures={}",
            report.collected,
            report.changed,
            report.events,
            report.failures.len()
        ),
    );
    paths.clean_tmp()?;
    Ok(report)
}
pub(crate) fn scope_allowed(item: &SourceItem, s: &Settings) -> bool {
    if item.id.starts_with("chat:") {
        s.groups
            .iter()
            .any(|g| g.enabled && g.scope() == item.scope)
    } else if item.id.starts_with("mooc:") {
        s.courses
            .iter()
            .any(|c| c.enabled && format!("mooc:{}:{}", c.id, c.term_id) == item.scope)
    } else {
        s.public_sources
            .iter()
            .any(|p| p.enabled && p.id == item.scope)
    }
}
fn analyze(
    paths: &Paths,
    s: &Settings,
    key: &str,
    db: &mut Store,
    original: &[SourceItem],
    report: &mut Report,
) -> Result<()> {
    let current = Settings::load(paths)?;
    let batch: Vec<_> = original
        .iter()
        .filter(|i| scope_allowed(i, &current))
        .cloned()
        .collect();
    if batch.is_empty() {
        return Ok(());
    }
    let mut enriched = batch.clone();
    for item in &mut enriched {
        for attachment in &item.attachments {
            match crate::deepseek::attachment_text(s, key, db, attachment) {
                Ok(text) => {
                    item.text.push_str("\n[附件文本]\n");
                    item.text.push_str(&text);
                }
                Err(e) => {
                    db.status(&item.scope, "Failed", &format!("附件未处理：{e}"))?;
                    // Leave this item pending: never mark a partially read attachment complete.
                    report.failures.push(format!("{}: 附件未处理", item.scope));
                    return Ok(());
                }
            }
        }
    }
    let mut events = match crate::deepseek::extract(s, key, &enriched, &db.events()?) {
        Ok(e) => e,
        Err(e) => {
            report.failures.push(format!("分析未完成：{e}"));
            return Ok(());
        }
    };
    // Permissions can change while the network request is in flight.
    let current = Settings::load(paths)?;
    if batch.iter().any(|i| !scope_allowed(i, &current)) {
        return Ok(());
    }
    connectors::apply_mooc_completion(&mut events, &batch);
    db.commit_analysis(&batch, &events)?;
    report.events += events.len();
    Ok(())
}
fn sync_mooc_completion(db: &Store) -> Result<()> {
    let items = db.all_items()?;
    let mut events = db.events()?;
    let previous: Vec<String> = events.iter().map(|event| event.status.clone()).collect();
    connectors::apply_mooc_completion(&mut events, &items);
    for (event, status) in events.iter().zip(previous) {
        if event.status != status {
            db.save_generated(event)?;
        }
    }
    Ok(())
}
fn store_account(
    db: &mut Store,
    provider: &str,
    result: anyhow::Result<AccountSnapshot>,
    report: &mut Report,
) -> Result<()> {
    match result {
        Ok(mut a) => {
            if let Some(old) = db
                .accounts()?
                .into_iter()
                .find(|old| old.provider == provider)
            {
                if a.membership_date.is_none() {
                    a.membership_date = old.membership_date;
                    a.membership_kind = old.membership_kind;
                    a.period_start = old.period_start;
                }
            }
            db.account(&a)?;
            db.status(provider, "Ok", "已读取账户快照")?;
        }
        Err(e) => {
            db.status(
                provider,
                if e.to_string().contains("NeedsLogin") {
                    "NeedsLogin"
                } else {
                    "Failed"
                },
                &e.to_string(),
            )?;
            report.failures.push(format!("{provider}: {e}"));
            if let Some(mut a) = db.accounts()?.into_iter().find(|a| a.provider == provider) {
                a.stale = true;
                db.account(&a)?;
            }
        }
    }
    Ok(())
}
