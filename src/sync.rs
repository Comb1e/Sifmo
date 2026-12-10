use crate::{
    config::*,
    connectors::{self, Connector},
    model::*,
    store::Store,
};
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshScope {
    All,
    Wechat,
    Qq,
    Mooc,
    Accounts,
    Public,
    Syxt,
}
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
            db.status(scope, failure_state(&message), &message)?;
            report.failures.push(format!("{scope}: {message}"));
        }
    }
    Ok(())
}
pub fn refresh(paths: &Paths, settings: &Settings) -> Result<Report> {
    refresh_scoped(paths, settings, RefreshScope::All)
}
pub fn refresh_scoped(paths: &Paths, settings: &Settings, scope: RefreshScope) -> Result<Report> {
    refresh_reporting(paths, settings, scope, &mut || {})
}
pub(crate) fn refresh_reporting(
    paths: &Paths,
    settings: &Settings,
    scope: RefreshScope,
    progress: &mut dyn FnMut(),
) -> Result<Report> {
    let _update_lock = crate::process::UpdateLock::acquire(&paths.root)?;
    let mut db = Store::open(&paths.db())?;
    let mut phase = Phase::Idle;
    phase.transition(Phase::Collecting)?;
    db.set_meta("phase", "Collecting")?;
    let mut report = Report::default();
    let key = crate::platform::unprotect(paths).ok();
    for g in settings
        .groups
        .iter()
        .filter(|g| g.enabled && collects_chat(scope, &g.provider))
    {
        let chat = connectors::Chat { group: g, settings };
        let chat_scope = chat.scope();
        let result = chat.collect(&db);
        record(&mut db, &chat_scope, result, &mut report)?;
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
    if matches!(scope, RefreshScope::All | RefreshScope::Mooc) {
        for c in settings.courses.iter().filter(|c| c.enabled) {
            let course_scope = format!("mooc:{}:{}", c.id, c.term_id);
            let result = connectors::course(paths, c);
            record(&mut db, &course_scope, result, &mut report)?;
        }
    }
    // One public source finishes analysis and its own status before the next fetch starts.
    if matches!(scope, RefreshScope::All | RefreshScope::Public) {
        for p in settings.public_sources.iter().filter(|p| p.enabled) {
            let fetched = connectors::public(settings, p, key.as_deref());
            settle_one_public(
                &mut db,
                &mut report,
                PublicJob {
                    settings,
                    scope: &p.id,
                    key: key.as_deref(),
                },
                fetched,
                &mut |store, batch, report| {
                    let Some(api_key) = key.as_deref() else {
                        return Ok(Analysis::Held(
                            "请在设置中保存 DeepSeek API Key；待分析内容已保留".into(),
                        ));
                    };
                    analyze_split(paths, settings, api_key, store, batch, report)
                },
                progress,
            )?;
        }
    }
    if matches!(scope, RefreshScope::All | RefreshScope::Accounts) {
        for entry in settings
            .subscriptions
            .iter()
            .filter(|e| e.enabled && !e.archived)
        {
            if let Err(e) = crate::subscriptions::refresh_one(entry, paths) {
                report.failures.push(format!("{}: {e}", entry.name()));
            }
            progress();
        }
    }
    if settings.syxt && matches!(scope, RefreshScope::All | RefreshScope::Syxt) {
        record_syxt(&mut db, crate::syxt::collect(paths), &mut report)?;
    }
    if scope == RefreshScope::Accounts {
        phase.transition(Phase::Committing)?;
        db.set_meta("phase", "Committing")?;
        phase.transition(Phase::Idle)?;
        db.set_meta("phase", "Idle")?;
        paths.clean_tmp()?;
        return Ok(report);
    }
    phase.transition(Phase::Extracting)?;
    db.set_meta("phase", "Extracting")?;
    let pending: Vec<_> = db
        .pending()?
        .into_iter()
        .filter(|i| scope_selected(i, settings, scope) && shared_model_item(i))
        .collect();
    let other_start =
        connectors::lookback_date(Utc::now().timestamp(), crate::config::OTHER_LOOKBACK_MONTHS);
    let (pending, stale): (Vec<_>, Vec<_>) = pending
        .into_iter()
        .partition(|item| connectors::within_lookback(item, other_start));
    if !stale.is_empty() {
        db.commit_analysis(&stale, &[])?;
    }
    if !pending.is_empty() {
        if let Some(key) = key {
            for batch in split_batches(pending, settings.batch_characters) {
                if let Analysis::Held(message) =
                    analyze_split(paths, settings, &key, &mut db, &batch, &mut report)?
                {
                    report.failures.push(format!("分析未完成：{message}"));
                }
            }
        } else {
            report
                .failures
                .push("请在设置中保存 DeepSeek API Key；待分析内容已保留".into());
        }
    }
    if matches!(scope, RefreshScope::All | RefreshScope::Mooc) {
        sync_mooc_completion(&db)?;
    }
    phase.transition(Phase::Committing)?;
    db.set_meta("phase", "Committing")?;
    if scope == RefreshScope::All {
        db.set_meta("last_refresh", &Utc::now().timestamp().to_string())?;
        db.set_meta("last_report", &serde_json::to_string(&report)?)?;
    }
    phase.transition(Phase::Idle)?;
    db.set_meta("phase", "Idle")?;
    crate::platform::log(
        paths,
        &format!(
            "refresh scope={} collected={} changed={} events={} failures={}",
            scope_name(scope),
            report.collected,
            report.changed,
            report.events,
            report.failures.len()
        ),
    );
    paths.clean_tmp()?;
    Ok(report)
}
/// The widget header reads 思源 todos and account dates. Chat, courses and
/// public sources stay on the tray's full refresh and the section buttons.
pub(crate) fn widget_refresh_scopes(settings: &Settings) -> &'static [RefreshScope] {
    match (
        refresh_targets(settings, RefreshScope::Syxt),
        refresh_targets(settings, RefreshScope::Accounts),
    ) {
        (false, false) => &[],
        (true, false) => &[RefreshScope::Syxt],
        (false, true) => &[RefreshScope::Accounts],
        (true, true) => &[RefreshScope::Syxt, RefreshScope::Accounts],
    }
}
pub(crate) fn refresh_targets(settings: &Settings, scope: RefreshScope) -> bool {
    match scope {
        RefreshScope::All => true,
        RefreshScope::Wechat => settings
            .groups
            .iter()
            .any(|g| g.enabled && g.provider == "wechat"),
        RefreshScope::Qq => settings
            .groups
            .iter()
            .any(|g| g.enabled && g.provider == "qq"),
        RefreshScope::Mooc => settings.courses.iter().any(|c| c.enabled),
        RefreshScope::Accounts => settings
            .subscriptions
            .iter()
            .any(|e| e.enabled && !e.archived),
        RefreshScope::Public => settings.public_sources.iter().any(|p| p.enabled),
        RefreshScope::Syxt => settings.syxt,
    }
}
pub(crate) fn scope_selected(item: &SourceItem, settings: &Settings, scope: RefreshScope) -> bool {
    if !scope_allowed(item, settings) {
        return false;
    }
    match scope {
        RefreshScope::All => true,
        RefreshScope::Wechat => item.scope.starts_with("wechat:"),
        RefreshScope::Qq => item.scope.starts_with("qq:"),
        RefreshScope::Mooc => item.id.starts_with("mooc:"),
        RefreshScope::Public => !item.id.starts_with("chat:") && !item.id.starts_with("mooc:"),
        RefreshScope::Accounts | RefreshScope::Syxt => false,
    }
}
fn collects_chat(scope: RefreshScope, provider: &str) -> bool {
    match scope {
        RefreshScope::All => true,
        RefreshScope::Wechat => provider == "wechat",
        RefreshScope::Qq => provider == "qq",
        RefreshScope::Mooc | RefreshScope::Accounts | RefreshScope::Public | RefreshScope::Syxt => {
            false
        }
    }
}
fn scope_name(scope: RefreshScope) -> &'static str {
    match scope {
        RefreshScope::All => "all",
        RefreshScope::Wechat => "wechat",
        RefreshScope::Qq => "qq",
        RefreshScope::Mooc => "mooc",
        RefreshScope::Accounts => "accounts",
        RefreshScope::Public => "public",
        RefreshScope::Syxt => "syxt",
    }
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
pub(crate) enum Analysis {
    Committed,
    Held(String),
    Skipped,
}
pub(crate) type AnalyzeBatch<'a> =
    dyn FnMut(&mut Store, &[SourceItem], &mut Report) -> Result<Analysis> + 'a;
pub(crate) struct PublicJob<'a> {
    pub settings: &'a Settings,
    pub scope: &'a str,
    pub key: Option<&'a str>,
}
pub(crate) fn shared_model_item(item: &SourceItem) -> bool {
    item.id.starts_with("chat:") || item.id.starts_with("mooc:")
}
pub(crate) fn settle_one_public(
    db: &mut Store,
    report: &mut Report,
    job: PublicJob<'_>,
    fetched: anyhow::Result<connectors::Collected>,
    analyze: &mut AnalyzeBatch<'_>,
    progress: &mut dyn FnMut(),
) -> Result<()> {
    let PublicJob {
        settings,
        scope,
        key,
    } = job;
    let batch = match fetched {
        Ok(batch) => batch,
        Err(error) => {
            let message = error.to_string();
            db.status(scope, failure_state(&message), &message)?;
            report.failures.push(format!("{scope}: {message}"));
            progress();
            return Ok(());
        }
    };
    report.collected += batch.items.len();
    report.changed += db.enqueue(&batch.items)?;
    if let Some(cursor) = &batch.chat_cursor {
        db.set_chat_cursor(scope, cursor)?;
    }
    db.set_checkpoint(scope, batch.checkpoint)?;
    let pending: Vec<_> = db
        .pending()?
        .into_iter()
        .filter(|item| item.scope == scope && scope_allowed(item, settings))
        .collect();
    let start = connectors::lookback_date(
        Utc::now().timestamp(),
        crate::config::PUBLIC_LOOKBACK_MONTHS,
    );
    let (pending, stale): (Vec<_>, Vec<_>) = pending
        .into_iter()
        .partition(|item| connectors::within_lookback(item, start));
    if !stale.is_empty() {
        db.commit_analysis(&stale, &[])?;
    }
    if pending.is_empty() {
        if db.pending()?.into_iter().any(|item| item.scope == scope) {
            mark_public_incomplete(db, scope, "来源已变更", report)?;
        } else {
            db.status(scope, "Ok", "已分析")?;
        }
        progress();
        return Ok(());
    }
    if key.is_none() {
        mark_public_incomplete(
            db,
            scope,
            "请在设置中保存 DeepSeek API Key；待分析内容已保留",
            report,
        )?;
        progress();
        return Ok(());
    }
    db.status(scope, "Running", "")?;
    progress();
    let mut held = None;
    let mut skipped = false;
    for batch in split_batches(pending, settings.batch_characters) {
        match analyze(db, &batch, report)? {
            Analysis::Committed => {}
            Analysis::Skipped => skipped = true,
            Analysis::Held(message) => {
                report
                    .failures
                    .push(format!("{scope}: 公开活动未完成：{message}"));
                if held.is_none() {
                    held = Some(message);
                }
            }
        }
    }
    if let Some(message) = held {
        db.status(scope, "Incomplete", &format!("公开活动未完成：{message}"))?;
    } else if db
        .pending()?
        .into_iter()
        .any(|item| item.scope == scope && scope_allowed(&item, settings))
    {
        let detail = if skipped {
            "来源已变更"
        } else {
            "内容已变化"
        };
        mark_public_incomplete(db, scope, detail, report)?;
    } else {
        db.status(scope, "Ok", "已分析")?;
    }
    progress();
    Ok(())
}
fn mark_public_incomplete(
    db: &Store,
    scope: &str,
    detail: &str,
    report: &mut Report,
) -> Result<()> {
    let message = format!("公开活动未完成：{detail}");
    db.status(scope, "Incomplete", &message)?;
    report.failures.push(format!("{scope}: {message}"));
    Ok(())
}
fn failure_state(message: &str) -> &'static str {
    if message.contains("NeedsLogin") {
        "NeedsLogin"
    } else if message.contains("NeedsSetup") {
        "NeedsSetup"
    } else {
        "Failed"
    }
}
fn split_batches(items: Vec<SourceItem>, limit: usize) -> Vec<Vec<SourceItem>> {
    let mut batches = Vec::new();
    let mut batch = Vec::new();
    let mut length = 0usize;
    for item in items {
        let next = item.text.chars().count();
        if !batch.is_empty() && length.saturating_add(next) > limit {
            batches.push(std::mem::take(&mut batch));
            length = 0;
        }
        length = length.saturating_add(next);
        batch.push(item);
    }
    if !batch.is_empty() {
        batches.push(batch);
    }
    batches
}
fn analyze_split(
    paths: &Paths,
    s: &Settings,
    key: &str,
    db: &mut Store,
    batch: &[SourceItem],
    report: &mut Report,
) -> Result<Analysis> {
    if batch.is_empty() {
        return Ok(Analysis::Skipped);
    }
    match analyze(paths, s, key, db, batch, report)? {
        Analysis::Held(message) if batch.len() > 1 && !message.contains("附件未处理") => {
            let mid = batch.len() / 2;
            let left = analyze_split(paths, s, key, db, &batch[..mid], report)?;
            let right = analyze_split(paths, s, key, db, &batch[mid..], report)?;
            Ok(combine_analysis(left, right))
        }
        other => Ok(other),
    }
}
fn combine_analysis(left: Analysis, right: Analysis) -> Analysis {
    match left {
        Analysis::Held(message) => Analysis::Held(message),
        Analysis::Committed => match right {
            Analysis::Held(message) => Analysis::Held(message),
            _ => Analysis::Committed,
        },
        Analysis::Skipped => right,
    }
}
fn analyze(
    paths: &Paths,
    s: &Settings,
    key: &str,
    db: &mut Store,
    original: &[SourceItem],
    report: &mut Report,
) -> Result<Analysis> {
    let current = Settings::load(paths)?;
    let batch: Vec<_> = original
        .iter()
        .filter(|i| scope_allowed(i, &current))
        .cloned()
        .collect();
    if batch.is_empty() {
        return Ok(Analysis::Skipped);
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
                    return Ok(Analysis::Held(format!("{}: 附件未处理：{e}", item.scope)));
                }
            }
        }
    }
    let mut events = match crate::deepseek::extract(s, key, &enriched, &db.events()?) {
        Ok(e) => e,
        Err(e) => return Ok(Analysis::Held(e.to_string())),
    };
    // Permissions can change while the network request is in flight.
    let current = Settings::load(paths)?;
    if batch.iter().any(|i| !scope_allowed(i, &current)) {
        return Ok(Analysis::Skipped);
    }
    connectors::collapse_mooc_batch(&mut events);
    connectors::apply_mooc_completion(&mut events, &batch);
    db.commit_analysis(&batch, &events)?;
    report.events += events.len();
    Ok(Analysis::Committed)
}
fn persist_mooc_status(db: &Store, events: &[Event], previous: &[String]) -> Result<()> {
    for (event, status) in events.iter().zip(previous) {
        if event.status != *status {
            if event.manually_edited {
                db.save_settled(event)?;
            } else {
                db.save_generated(event)?;
            }
        }
    }
    Ok(())
}
/// Hides stored copies of one MOOC task. Runs before the window is shown, so
/// a copy already marked complete does not wait for the next course read.
pub(crate) fn settle_stored_mooc(db: &Store) -> Result<()> {
    let mut events = db.events()?;
    let previous: Vec<String> = events.iter().map(|event| event.status.clone()).collect();
    connectors::settle_mooc_duplicates(&mut events);
    persist_mooc_status(db, &events, &previous)
}
fn sync_mooc_completion(db: &Store) -> Result<()> {
    let items = db.all_items()?;
    let mut events = db.events()?;
    let previous: Vec<String> = events.iter().map(|event| event.status.clone()).collect();
    connectors::settle_mooc_duplicates(&mut events);
    connectors::apply_mooc_completion(&mut events, &items);
    persist_mooc_status(db, &events, &previous)
}
