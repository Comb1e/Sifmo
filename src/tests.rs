//! Persistent verification belongs to CI; no local-only test scripts are retained.
use crate::{
    accounts, browser, config::*, connectors, deepseek, jwxt, model::*, store::Store, sync, syxt,
    ui,
};
use chrono::{Datelike, Duration, NaiveDate, TimeZone};
use serde_json::json;

fn date(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

#[test]
fn sifmo_reuses_saved_calendar_data_without_moving_profiles() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!("sifmo-data-ci-{}", std::process::id()));
    assert!(!root.exists());
    std::fs::create_dir_all(&root).unwrap();
    let result = std::panic::catch_unwind(|| {
        let current = root.join("Sifmo");
        let legacy = root.join("LightCalendar");
        assert_eq!(Paths::default_root(&root), current);
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("events.sqlite"), b"fixture").unwrap();
        assert_eq!(Paths::default_root(&root), legacy);
        std::fs::create_dir_all(&current).unwrap();
        // An empty new directory must not hide the user's existing data.
        assert_eq!(Paths::default_root(&root), legacy);
        std::fs::write(current.join("settings.toml"), b"fixture").unwrap();
        assert_eq!(Paths::default_root(&root), current);
        // Custom roots and data are never relocated by the path selector.
        assert_eq!(
            std::fs::read(legacy.join("events.sqlite")).unwrap(),
            b"fixture"
        );
    });
    std::fs::remove_dir_all(root).unwrap();
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

#[test]
fn embedded_sifmo_icon_loads_at_both_windows_icon_sizes() {
    use windows::Win32::{Foundation::HINSTANCE, System::LibraryLoader::GetModuleHandleW};
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None).unwrap() }.0);
    for small in [false, true] {
        let icon = crate::platform::app_icon(instance, small).unwrap();
        assert!(!icon.0.is_null());
    }
}
fn moment(s: &str) -> Option<Moment> {
    ui::input_moment(s).unwrap()
}
fn event(start: &str, end: &str) -> Event {
    Event {
        id: "e".into(),
        title: "独立测试事件".into(),
        category: Category::LabReport,
        start: moment(start),
        end: moment(end),
        deadline: None,
        quota_window_minutes: None,
        timezone: default_zone(),
        status: "active".into(),
        uncertain: false,
        notes: String::new(),
        source_ids: vec!["i".into()],
        source_url: String::new(),
        manually_edited: false,
    }
}
fn item(id: &str, text: &str) -> SourceItem {
    SourceItem {
        id: id.into(),
        scope: "allowed".into(),
        title: "测试群".into(),
        text: text.into(),
        timestamp: 100,
        timezone: default_zone(),
        url: String::new(),
        attachments: vec![],
    }
}
fn store() -> Store {
    Store::open(std::path::Path::new(":memory:")).unwrap()
}

#[test]
fn deadline_does_not_invent_start() {
    let zone = chrono_tz::Asia::Shanghai;
    let e = event("", "2026-12-31");
    assert!(e.start.is_none());
    let mark = e.marks_on(date("2026-12-31"), zone);
    assert!(!mark.start);
    assert_eq!(mark.span_label(), Some("结束"));
    assert_eq!(
        e.placement_note(None, zone).as_deref(),
        Some("结束  2026-12-31")
    );
    assert!(e.overlaps(date("2026-12-31"), date("2027-01-01"), zone));
    assert!(!e.overlaps(date("2027-01-01"), date("2027-01-02"), zone));
}
#[test]
fn span_is_only_its_endpoints_across_month_and_midnight() {
    let zone = chrono_tz::Asia::Shanghai;
    let span = event("2026-12-29", "2027-01-02");
    assert_eq!(
        span.marks_on(date("2026-12-29"), zone).span_label(),
        Some("开始")
    );
    assert_eq!(
        span.marks_on(date("2027-01-02"), zone).span_label(),
        Some("结束")
    );
    assert_eq!(
        span.placement_note(Some("开始"), zone).as_deref(),
        Some("开始  2026-12-29 — 2027-01-02")
    );
    assert_eq!(
        span.placement_note(Some("结束"), zone).as_deref(),
        Some("结束  2026-12-29 — 2027-01-02")
    );
    for day in ["2026-12-30", "2026-12-31", "2027-01-01", "2027-01-03"] {
        let d = date(day);
        assert!(!span.marks_on(d, zone).visible(), "{day}");
        assert!(!span.overlaps(d, d + Duration::days(1), zone), "{day}");
    }
    assert!(!span.overlaps(date("2026-12-30"), date("2027-01-02"), zone));
    assert!(span.overlaps(date("2027-01-02"), date("2027-01-04"), zone));
    let midnight = event("2026-12-31 22:00", "2027-01-01 00:00");
    assert_eq!(
        midnight.marks_on(date("2026-12-31"), zone).span_label(),
        Some("开始")
    );
    assert_eq!(
        midnight.marks_on(date("2027-01-01"), zone).span_label(),
        Some("结束")
    );
    assert!(!midnight.overlaps(date("2027-01-02"), date("2027-01-03"), zone));
}
#[test]
fn deadline_inside_a_span_does_not_fill_the_middle() {
    let zone = chrono_tz::Asia::Shanghai;
    let mut span = event("2027-01-01", "2027-01-06");
    span.deadline = moment("2027-01-04 23:30");
    for day in 1..=7 {
        let d = date(&format!("2027-01-{day:02}"));
        let mark = span.marks_on(d, zone);
        assert_eq!(mark.start, day == 1, "{day}");
        assert_eq!(mark.end, day == 6, "{day}");
        assert_eq!(mark.deadline, day == 4, "{day}");
        assert_eq!(mark.visible(), matches!(day, 1 | 4 | 6), "{day}");
    }
    assert_eq!(
        span.placement_note(None, zone).as_deref(),
        Some("开始-结束  2027-01-01 — 2027-01-06")
    );
    assert_eq!(
        span.placement_note(Some("结束"), zone).as_deref(),
        Some("结束  2027-01-01 — 2027-01-06")
    );
    let same_day = event("2027-01-01 09:00", "2027-01-01 18:00");
    assert_eq!(
        same_day.marks_on(date("2027-01-01"), zone).span_label(),
        Some("开始-结束")
    );
    assert!(!same_day.overlaps(date("2027-01-02"), date("2027-01-03"), zone));
    assert_eq!(
        same_day.placement_note(Some("开始-结束"), zone).as_deref(),
        Some("开始-结束  2027-01-01 09:00 — 2027-01-01 18:00")
    );
    assert_eq!(
        event("2027-01-01", "2027-01-01")
            .placement_note(Some("开始-结束"), zone)
            .as_deref(),
        Some("开始-结束  2027-01-01")
    );
    let mut ended = event("", "2027-01-08");
    assert_eq!(
        ended.placement_note(None, zone).as_deref(),
        Some("结束  2027-01-08")
    );
    ended.deadline = moment("2027-01-08 12:00");
    assert!(ended.placement_note(None, zone).is_none());
    assert_eq!(
        ended.marks_on(date("2027-01-08"), zone).span_label(),
        Some("结束")
    );
    span.end = None;
    assert!(span.marks_on(date("2027-01-01"), zone).start);
    assert!(span.marks_on(date("2027-01-04"), zone).deadline);
    assert!(!span.marks_on(date("2027-01-02"), zone).visible());
    assert!(!span.marks_on(date("2027-01-06"), zone).visible());
    assert_eq!(
        span.placement_note(None, zone).as_deref(),
        Some("开始  2027-01-01")
    );
    let mut deadline_only = event("", "");
    deadline_only.deadline = moment("2027-01-04");
    assert!(deadline_only.marks_on(date("2027-01-04"), zone).deadline);
    assert!(deadline_only.placement_note(None, zone).is_none());
    assert_eq!(
        deadline_only
            .marks_on(date("2027-01-04"), zone)
            .span_label(),
        None
    );
}
#[test]
fn peer_review_is_absent_from_every_calendar_day() {
    let zone = chrono_tz::Asia::Shanghai;
    let mut review = event("2027-01-01 09:00", "2027-01-06 18:00");
    review.category = Category::PeerReview;
    review.deadline = moment("2027-01-04 23:30");
    assert!(!review.on_calendar());
    for day in 1..=7 {
        let d = date(&format!("2027-01-{day:02}"));
        assert!(!review.marks_on(d, zone).visible(), "{day}");
    }
    assert!(!review.overlaps(date("2026-12-31"), date("2027-01-08"), zone));
    let mut undated = event("", "");
    undated.category = Category::PeerReview;
    undated.status = "review".into();
    assert!(!undated.marks_on(date("2027-01-01"), zone).visible());
    assert!(!undated.overlaps(date("2027-01-01"), date("2027-01-02"), zone));
    let quiz = event("2027-01-01", "2027-01-06");
    assert!(quiz.on_calendar());
    assert!(quiz.marks_on(date("2027-01-01"), zone).start);
    assert!(quiz.marks_on(date("2027-01-06"), zone).end);
    assert!(!quiz.marks_on(date("2027-01-03"), zone).visible());
    let rows = [review, quiz];
    for column in [
        ScheduleColumn::Open,
        ScheduleColumn::Agenda,
        ScheduleColumn::Done,
        ScheduleColumn::Hot,
    ] {
        let view = schedule_view(&rows, column);
        assert!(view
            .iter()
            .all(|event| event.category != Category::PeerReview));
        match column {
            ScheduleColumn::Agenda => {
                assert_eq!(view.len(), 1);
                assert_eq!(view[0].category, Category::LabReport);
            }
            ScheduleColumn::Open | ScheduleColumn::Done | ScheduleColumn::Hot => {
                assert!(view.is_empty())
            }
        }
    }
}
#[test]
fn instant_on_left_boundary_is_included() {
    let e = event("2027-01-01 00:00", "2027-01-01 00:00");
    assert!(e.overlaps(
        date("2027-01-01"),
        date("2027-01-02"),
        chrono_tz::Asia::Shanghai
    ));
    assert!(!e.overlaps(
        date("2026-12-31"),
        date("2027-01-01"),
        chrono_tz::Asia::Shanghai
    ));
}
#[test]
fn unknown_dates_stay_out_of_date_grid() {
    assert!(!event("", "").overlaps(
        date("2027-01-01"),
        date("2027-01-02"),
        chrono_tz::Asia::Shanghai
    ));
}
#[test]
fn date_only_precision_is_preserved() {
    let m = moment("2028-02-29").unwrap();
    assert!(m.date_only);
    assert_eq!(m.label(chrono_tz::Asia::Shanghai), "2028-02-29");
    assert!(ui::input_moment("2027-02-29").is_err());
}
#[test]
fn reversed_intervals_are_rejected() {
    assert!(event("2027-01-02", "2027-01-01").validate().is_err());
}
#[test]
fn zone_conversion_uses_beijing() {
    let m = Moment {
        value: "2026-11-14T20:00:00-08:00".into(),
        date_only: false,
    };
    assert_eq!(m.label(chrono_tz::Asia::Shanghai), "2026-11-15 12:00");
}
#[test]
fn date_range_oracle_matches_enumerated_days() {
    for a in 1..=6 {
        for b in a..=6 {
            let e = event(&format!("2027-01-{a:02}"), &format!("2027-01-{b:02}"));
            for day in 1..=8 {
                let d = date(&format!("2027-01-{day:02}"));
                let mark = e.marks_on(d, chrono_tz::Asia::Shanghai);
                assert_eq!(mark.start, day == a);
                assert_eq!(mark.end, day == b);
                assert_eq!(mark.visible(), day == a || day == b);
                assert_eq!(
                    mark.span_label(),
                    match (day == a, day == b) {
                        (true, true) => Some("开始-结束"),
                        (true, false) => Some("开始"),
                        (false, true) => Some("结束"),
                        (false, false) => None,
                    }
                );
            }
        }
    }
}
#[test]
fn widget_starts_today_and_covers_four_days() {
    let zone = chrono_tz::Asia::Shanghai;
    let (from, until) = widget_dates();
    let today = today();
    assert_eq!(from, today);
    assert_eq!(until, today + Duration::days(4));
    let on = |day: NaiveDate| event(&day.to_string(), "");
    assert!(on(today).overlaps(from, until, zone));
    assert!(on(today + Duration::days(3)).overlaps(from, until, zone));
    assert!(!on(today - Duration::days(1)).overlaps(from, until, zone));
    assert!(!on(today + Duration::days(4)).overlaps(from, until, zone));
    let mut deadline_last = event("", "");
    deadline_last.deadline = moment(&(today + Duration::days(3)).to_string());
    assert!(deadline_last.overlaps(from, until, zone));
    let mut deadline_after = event("", "");
    deadline_after.deadline = moment(&(today + Duration::days(4)).to_string());
    assert!(!deadline_after.overlaps(from, until, zone));
    let spanning = event(
        &(today - Duration::days(1)).to_string(),
        &(today + Duration::days(4)).to_string(),
    );
    assert!(!spanning.overlaps(from, until, zone));
    let ends_inside = event(
        &(today - Duration::days(2)).to_string(),
        &(today + Duration::days(3)).to_string(),
    );
    assert!(ends_inside.overlaps(from, until, zone));
}
#[test]
fn state_machine_rejects_skipped_phase() {
    let mut p = Phase::Idle;
    assert!(p.transition(Phase::Committing).is_err());
    for n in [
        Phase::Collecting,
        Phase::Extracting,
        Phase::Committing,
        Phase::Idle,
    ] {
        p.transition(n).unwrap();
    }
    assert_eq!(p, Phase::Idle);
}
#[test]
fn boot_refresh_is_claimed_once_until_boot_changes() {
    let mut db = store();
    assert!(db.claim_boot("boot-a").unwrap());
    assert!(!db.claim_boot("boot-a").unwrap());
    db.set_meta(
        "last_refresh",
        "manual refresh does not clear the boot claim",
    )
    .unwrap();
    assert!(!db.claim_boot("boot-a").unwrap());
    assert!(db.claim_boot("boot-b").unwrap());
    assert!(!db.claim_boot("boot-b").unwrap());
}
#[test]
fn unchanged_sources_do_not_reach_analyzer() {
    let mut db = store();
    let items = vec![item("i", "报告周五截止")];
    assert_eq!(db.enqueue(&items).unwrap(), 1);
    let mut model_calls = 0;
    for batch in [items.clone(), items] {
        db.enqueue(&batch).unwrap();
        let pending = db.pending().unwrap();
        if !pending.is_empty() {
            model_calls += 1;
            db.commit_analysis(&pending, &[event("", "2027-01-01")])
                .unwrap();
        }
    }
    assert_eq!(model_calls, 1);
    assert!(db.pending().unwrap().is_empty());
}
#[test]
fn failed_analysis_keeps_pending_queue() {
    let mut db = store();
    db.enqueue(&[item("i", "报告截止")]).unwrap();
    assert_eq!(db.pending().unwrap().len(), 1);
    assert!(db.events().unwrap().is_empty());
    assert_eq!(db.enqueue(&[item("i", "报告截止")]).unwrap(), 0);
    assert_eq!(db.pending().unwrap().len(), 1);
}
#[test]
fn edited_message_is_reanalyzed() {
    let mut db = store();
    let old = item("i", "周五截止");
    db.enqueue(std::slice::from_ref(&old)).unwrap();
    db.commit_analysis(&[old], &[]).unwrap();
    assert_eq!(db.enqueue(&[item("i", "改到周六截止")]).unwrap(), 1);
    assert_eq!(db.pending().unwrap().len(), 1);
}
#[test]
fn invalid_batch_does_not_commit_checkpoints() {
    let mut db = store();
    let i = item("i", "报告");
    db.enqueue(std::slice::from_ref(&i)).unwrap();
    let e = event("2027-01-03", "2027-01-01");
    assert!(db.commit_analysis(&[i], &[e]).is_err());
    assert!(db.events().unwrap().is_empty());
    assert_eq!(db.pending().unwrap().len(), 1);
}
#[test]
fn manual_correction_survives_remote_update() {
    let mut db = store();
    let mut e = event("", "2027-01-02");
    e.manually_edited = true;
    db.save_event(&e).unwrap();
    let i = item("i", "延期");
    db.enqueue(std::slice::from_ref(&i)).unwrap();
    db.commit_analysis(&[i], &[event("", "2027-01-04")])
        .unwrap();
    assert_eq!(db.events().unwrap()[0].end, e.end);
}
#[test]
fn explicit_postponement_updates_one_event() {
    let mut db = store();
    db.save_event(&event("", "2027-01-02")).unwrap();
    let i = item("i", "延期到4日");
    db.enqueue(std::slice::from_ref(&i)).unwrap();
    db.commit_analysis(&[i], &[event("", "2027-01-04")])
        .unwrap();
    let e = db.events().unwrap();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].end, moment("2027-01-04"));
}
#[test]
fn cancellation_is_retained_as_history() {
    let mut db = store();
    db.save_event(&event("2027-01-01", "2027-01-02")).unwrap();
    let mut e = event("2027-01-01", "2027-01-02");
    e.status = "cancelled".into();
    let i = item("i", "取消");
    db.enqueue(std::slice::from_ref(&i)).unwrap();
    db.commit_analysis(&[i], &[e]).unwrap();
    assert_eq!(db.events().unwrap()[0].status, "cancelled");
}
#[test]
fn attachment_cache_is_content_addressed() {
    let db = store();
    let h = hash(b"same bytes");
    db.cache_attachment(&h, "只提取一次").unwrap();
    assert_eq!(
        db.attachment(&hash(b"same bytes")).unwrap().as_deref(),
        Some("只提取一次")
    );
    assert!(db.attachment(&hash(b"different bytes")).unwrap().is_none());
}
#[test]
fn qq_refresh_leaves_other_sources_queued() {
    let mut settings = Settings::defaults();
    for source in &mut settings.public_sources {
        source.enabled = false;
    }
    settings.syxt = false;
    assert!(!sync::refresh_targets(&settings, sync::RefreshScope::Qq));
    assert!(!sync::refresh_targets(
        &settings,
        sync::RefreshScope::Wechat
    ));
    assert!(!sync::refresh_targets(&settings, sync::RefreshScope::Mooc));
    assert!(!sync::refresh_targets(
        &settings,
        sync::RefreshScope::Accounts
    ));
    assert!(!sync::refresh_targets(
        &settings,
        sync::RefreshScope::Public
    ));
    assert!(!sync::refresh_targets(&settings, sync::RefreshScope::Syxt));
    assert!(sync::refresh_targets(&settings, sync::RefreshScope::All));
    settings.groups.push(Group {
        provider: "qq".into(),
        account: "10001".into(),
        conversation_id: "888".into(),
        name: "QQ 群".into(),
        executable: "qq.exe".into(),
        profile: "qq-profile".into(),
        sha256: String::new(),
        attachment_roots: vec![],
        enabled: true,
    });
    settings.groups.push(wechat_group("123@chatroom"));
    settings.courses.push(Course {
        id: "1".into(),
        term_id: "2".into(),
        name: "数学".into(),
        url: "https://www.icourse163.org/learn/A-1?tid=2".into(),
        enabled: false,
    });
    settings.public_sources.push(PublicSource {
        id: "qq".into(),
        name: "同名来源".into(),
        url: "https://example.com/news".into(),
        domains: vec!["example.com".into()],
        query: String::new(),
        enabled: true,
    });
    let mut qq = item("chat:qq-message", "明天交实验");
    qq.scope = "qq:10001:888".into();
    let mut wechat = item("chat:wechat-message", "微信里的截止");
    wechat.scope = "wechat:wxid_fixture:123@chatroom".into();
    let mut course = item("mooc:1:2", "课程作业");
    course.scope = "mooc:1:2".into();
    let mut bulletin = item("public:qq:listing", "模型发布");
    bulletin.scope = "qq".into();
    assert!(sync::scope_selected(&qq, &settings, sync::RefreshScope::Qq));
    assert!(!sync::scope_selected(
        &wechat,
        &settings,
        sync::RefreshScope::Qq
    ));
    assert!(!sync::scope_selected(
        &course,
        &settings,
        sync::RefreshScope::Qq
    ));
    assert!(!sync::scope_selected(
        &bulletin,
        &settings,
        sync::RefreshScope::Qq
    ));
    assert!(sync::scope_selected(
        &wechat,
        &settings,
        sync::RefreshScope::Wechat
    ));
    assert!(!sync::scope_selected(
        &qq,
        &settings,
        sync::RefreshScope::Wechat
    ));
    assert!(sync::scope_selected(
        &bulletin,
        &settings,
        sync::RefreshScope::Public
    ));
    assert!(!sync::scope_selected(
        &qq,
        &settings,
        sync::RefreshScope::Public
    ));
    assert!(!sync::scope_selected(
        &course,
        &settings,
        sync::RefreshScope::Public
    ));
    assert!(!sync::scope_selected(
        &qq,
        &settings,
        sync::RefreshScope::Accounts
    ));
    assert!(!sync::scope_selected(
        &bulletin,
        &settings,
        sync::RefreshScope::Syxt
    ));
    assert!(sync::scope_selected(
        &qq,
        &settings,
        sync::RefreshScope::All
    ));
    settings.groups[0].enabled = false;
    assert!(!sync::scope_selected(
        &qq,
        &settings,
        sync::RefreshScope::Qq
    ));
    assert!(!sync::refresh_targets(&settings, sync::RefreshScope::Qq));
    assert!(sync::refresh_targets(&settings, sync::RefreshScope::Wechat));
    settings.courses[0].enabled = true;
    assert!(sync::scope_selected(
        &course,
        &settings,
        sync::RefreshScope::Mooc
    ));
    assert!(!sync::scope_selected(
        &course,
        &settings,
        sync::RefreshScope::Qq
    ));
    settings.courses[0].enabled = false;
    assert!(!sync::refresh_targets(&settings, sync::RefreshScope::Mooc));
    settings.subscriptions.push(crate::subscriptions::Entry {
        id: "grok-test".into(),
        provider: "grok".into(),
        ..Default::default()
    });
    assert!(sync::refresh_targets(
        &settings,
        sync::RefreshScope::Accounts
    ));
    settings.subscriptions[0].enabled = false;
    settings.accounts.codex = true;
    settings.subscriptions.push(crate::subscriptions::Entry {
        id: "codex-test".into(),
        provider: "codex".into(),
        ..Default::default()
    });
    assert!(sync::refresh_targets(
        &settings,
        sync::RefreshScope::Accounts
    ));
    for entry in &mut settings.subscriptions {
        entry.enabled = false;
    }
    assert!(!sync::refresh_targets(
        &settings,
        sync::RefreshScope::Accounts
    ));
    settings.syxt = true;
    assert!(sync::refresh_targets(&settings, sync::RefreshScope::Syxt));
}
#[test]
fn widget_refresh_reads_syxt_and_accounts_only() {
    let mut settings = Settings::defaults();
    assert_eq!(
        sync::widget_refresh_scopes(&settings),
        &[sync::RefreshScope::Syxt]
    );
    settings.groups.push(wechat_group("123@chatroom"));
    settings.groups.push(Group {
        provider: "qq".into(),
        account: "10001".into(),
        conversation_id: "888".into(),
        name: "QQ 群".into(),
        executable: "qq.exe".into(),
        profile: "qq-profile".into(),
        sha256: String::new(),
        attachment_roots: vec![],
        enabled: true,
    });
    settings.courses.push(Course {
        id: "1".into(),
        term_id: "2".into(),
        name: "数学".into(),
        url: "https://www.icourse163.org/learn/A-1?tid=2".into(),
        enabled: true,
    });
    assert!(settings.public_sources.iter().any(|source| source.enabled));
    assert_eq!(
        sync::widget_refresh_scopes(&settings),
        &[sync::RefreshScope::Syxt]
    );
    assert!(sync::refresh_targets(&settings, sync::RefreshScope::Wechat));
    assert!(sync::refresh_targets(&settings, sync::RefreshScope::Qq));
    assert!(sync::refresh_targets(&settings, sync::RefreshScope::Mooc));
    assert!(sync::refresh_targets(&settings, sync::RefreshScope::Public));
    assert!(sync::refresh_targets(&settings, sync::RefreshScope::All));
    settings.subscriptions.push(crate::subscriptions::Entry {
        id: "grok-widget".into(),
        provider: "grok".into(),
        ..Default::default()
    });
    assert_eq!(
        sync::widget_refresh_scopes(&settings),
        &[sync::RefreshScope::Syxt, sync::RefreshScope::Accounts]
    );
    settings.syxt = false;
    assert_eq!(
        sync::widget_refresh_scopes(&settings),
        &[sync::RefreshScope::Accounts]
    );
    settings.subscriptions[0].archived = true;
    assert!(sync::widget_refresh_scopes(&settings).is_empty());
    settings.subscriptions[0].archived = false;
    settings.subscriptions[0].enabled = false;
    assert!(sync::widget_refresh_scopes(&settings).is_empty());
}
#[test]
fn sealed_syxt_login_still_reads_account_dates() {
    use ui::{syxt_follow, SyxtFollow, WorkAfterSyxt};
    assert_eq!(
        syxt_follow(WorkAfterSyxt::Accounts, 2, true),
        SyxtFollow::ContinueAccounts
    );
    assert_eq!(
        syxt_follow(WorkAfterSyxt::All, 2, true),
        SyxtFollow::ContinueAll
    );
    assert_eq!(
        syxt_follow(WorkAfterSyxt::Accounts, 2, false),
        SyxtFollow::Stop
    );
    assert_eq!(
        syxt_follow(WorkAfterSyxt::All, 2, false),
        SyxtFollow::ResumeAfterLogin
    );
    assert_eq!(syxt_follow(WorkAfterSyxt::None, 2, true), SyxtFollow::Stop);
    assert_eq!(syxt_follow(WorkAfterSyxt::None, 2, false), SyxtFollow::Stop);
    assert_eq!(
        syxt_follow(WorkAfterSyxt::Accounts, 0, true),
        SyxtFollow::ContinueAccounts
    );
    assert_eq!(
        syxt_follow(WorkAfterSyxt::All, 0, false),
        SyxtFollow::ContinueAll
    );
    assert_eq!(
        syxt_follow(WorkAfterSyxt::Accounts, 1, false),
        SyxtFollow::ContinueAccounts
    );
    assert_eq!(syxt_follow(WorkAfterSyxt::None, 0, false), SyxtFollow::Stop);
    assert_eq!(syxt_follow(WorkAfterSyxt::None, 1, true), SyxtFollow::Stop);
}
#[test]
fn public_row_updates_after_that_source_is_analyzed() {
    let mut settings = Settings::defaults();
    for source in &mut settings.public_sources {
        source.enabled = false;
    }
    for (id, enabled) in [
        ("alpha", true),
        ("beta", true),
        ("delta", true),
        ("blank", true),
        ("long", true),
    ] {
        settings.public_sources.push(PublicSource {
            id: id.into(),
            name: id.into(),
            url: format!("https://{id}.example/news"),
            domains: vec![format!("{id}.example")],
            query: String::new(),
            enabled,
        });
    }
    settings.batch_characters = 4;
    let mut db = store();
    let mut chat = item("chat:keep", "群消息");
    chat.scope = "qq:1:2".into();
    db.enqueue(std::slice::from_ref(&chat)).unwrap();
    let mut seen = Vec::new();
    let ticks = std::cell::Cell::new(0);
    let run = |db: &mut Store,
               report: &mut sync::Report,
               scope: &str,
               fetched: anyhow::Result<connectors::Collected>,
               key: Option<&str>,
               analyze: &mut sync::AnalyzeBatch<'_>| {
        sync::settle_one_public(
            db,
            report,
            sync::PublicJob {
                settings: &settings,
                scope,
                key,
            },
            fetched,
            analyze,
            &mut || ticks.set(ticks.get() + 1),
        )
        .unwrap();
    };
    let collected = |items: Vec<SourceItem>| connectors::Collected {
        items,
        checkpoint: 10,
        chat_cursor: None,
        note: String::new(),
    };
    let row = |db: &Store, scope: &str| {
        db.statuses()
            .unwrap()
            .into_iter()
            .find(|row| row.0 == scope)
            .map(|row| (row.1, row.2))
            .unwrap()
    };
    let mut report = sync::Report::default();
    run(
        &mut db,
        &mut report,
        "alpha",
        Ok(collected(vec![
            {
                let mut item = item("public:alpha:a", "一二三四");
                item.scope = "alpha".into();
                item.timestamp = 0;
                item
            },
            {
                let mut item = item("public:alpha:b", "五六七八");
                item.scope = "alpha".into();
                item.timestamp = 0;
                item
            },
        ])),
        Some("key"),
        &mut |store, batch, _| {
            assert!(batch.iter().all(|item| item.scope == "alpha"));
            assert!(batch.iter().all(|item| !sync::shared_model_item(item)));
            seen.push(batch[0].id.clone());
            if batch[0].id.ends_with(":a") {
                Ok(sync::Analysis::Held("input is out of range".into()))
            } else {
                store.commit_analysis(batch, &[])?;
                Ok(sync::Analysis::Committed)
            }
        },
    );
    assert_eq!(seen, ["public:alpha:a", "public:alpha:b"]);
    assert_eq!(ticks.get(), 2);
    assert_eq!(
        row(&db, "alpha"),
        (
            "Incomplete".into(),
            "公开活动未完成：input is out of range".into()
        )
    );
    assert!(db
        .pending()
        .unwrap()
        .iter()
        .any(|item| item.id == "public:alpha:a"));
    assert!(!db
        .pending()
        .unwrap()
        .iter()
        .any(|item| item.id == "public:alpha:b"));
    assert_eq!(
        report.failures,
        vec!["alpha: 公开活动未完成：input is out of range".to_string()]
    );
    let beta = {
        let mut item = item("public:beta:a", "已发布");
        item.scope = "beta".into();
        item.timestamp = 0;
        item
    };
    let failures = report.failures.len();
    run(
        &mut db,
        &mut report,
        "beta",
        Ok(collected(vec![beta.clone()])),
        Some("key"),
        &mut |store, batch, _| {
            seen.push(batch[0].id.clone());
            store.commit_analysis(batch, &[])?;
            Ok(sync::Analysis::Committed)
        },
    );
    assert_eq!(row(&db, "beta").1.as_str(), "已分析");
    assert_eq!(report.failures.len(), failures);
    assert!(!row(&db, "beta").1.contains("待分析队列"));
    assert_eq!(row(&db, "alpha").0, "Incomplete");
    ticks.set(0);
    seen.clear();
    run(
        &mut db,
        &mut report,
        "beta",
        Ok(collected(vec![beta])),
        Some("key"),
        &mut |_, batch, _| {
            seen.push(batch[0].id.clone());
            Ok(sync::Analysis::Committed)
        },
    );
    assert!(seen.is_empty());
    assert_eq!(ticks.get(), 1);
    assert_eq!(row(&db, "beta"), ("Ok".into(), "已分析".into()));
    run(
        &mut db,
        &mut report,
        "gamma",
        Err(anyhow::Error::msg("页面已变更")),
        Some("key"),
        &mut |_, _, _| panic!("读取失败不应分析"),
    );
    assert_eq!(row(&db, "gamma"), ("Failed".into(), "页面已变更".into()));
    run(
        &mut db,
        &mut report,
        "gamma",
        Err(anyhow::Error::msg("NeedsLogin")),
        Some("key"),
        &mut |_, _, _| panic!("读取失败不应分析"),
    );
    assert_eq!(row(&db, "gamma").0, "NeedsLogin");
    let delta = {
        let mut item = item("public:delta:a", "待分析");
        item.scope = "delta".into();
        item.timestamp = 0;
        item
    };
    run(
        &mut db,
        &mut report,
        "delta",
        Ok(collected(vec![delta])),
        None,
        &mut |_, _, _| panic!("没有 API Key 不应分析"),
    );
    assert_eq!(
        row(&db, "delta"),
        (
            "Incomplete".into(),
            "公开活动未完成：请在设置中保存 DeepSeek API Key；待分析内容已保留".into()
        )
    );
    assert!(db
        .pending()
        .unwrap()
        .iter()
        .any(|item| item.id == "public:delta:a"));
    let long = {
        let mut item = item("public:long:a", "一二三四五");
        item.scope = "long".into();
        item.timestamp = 0;
        item
    };
    let mut widths = Vec::new();
    run(
        &mut db,
        &mut report,
        "long",
        Ok(collected(vec![long])),
        Some("key"),
        &mut |store, batch, _| {
            widths.push(batch.len());
            store.commit_analysis(batch, &[])?;
            Ok(sync::Analysis::Committed)
        },
    );
    assert_eq!(widths, [1]);
    assert_eq!(row(&db, "long").1.as_str(), "已分析");
    run(
        &mut db,
        &mut report,
        "blank",
        Ok(collected(vec![])),
        Some("key"),
        &mut |_, _, _| panic!("没有待分析内容时不应请求模型"),
    );
    assert_eq!(row(&db, "blank"), ("Ok".into(), "已分析".into()));
    let omega = {
        let mut item = item("public:omega:a", "停用来源");
        item.scope = "omega".into();
        item.timestamp = 0;
        item
    };
    run(
        &mut db,
        &mut report,
        "omega",
        Ok(collected(vec![omega])),
        Some("key"),
        &mut |_, _, _| panic!("未启用的来源不应分析"),
    );
    assert_eq!(
        row(&db, "omega"),
        ("Incomplete".into(), "公开活动未完成：来源已变更".into())
    );
    assert!(db
        .pending()
        .unwrap()
        .iter()
        .any(|item| item.id == "public:omega:a"));
    let pending = db.pending().unwrap();
    assert!(pending.iter().any(|item| item.id == "chat:keep"));
    assert!(sync::shared_model_item(&chat));
    assert!(!sync::shared_model_item(
        pending
            .iter()
            .find(|item| item.id == "public:alpha:a")
            .unwrap()
    ));
    assert!(row(&db, "alpha").1.contains("公开活动未完成"));
    assert!(!row(&db, "beta").1.contains("待分析"));
}
#[test]
fn source_row_names_an_unfinished_public_source() {
    assert_eq!(ui::source_state_label("Incomplete"), Some("未完成"));
    assert_eq!(ui::source_state_label("Running"), Some("正在分析"));
    assert_eq!(ui::source_state_label("Ok"), Some("已同步"));
    assert_eq!(ui::source_state_label("Failed"), Some("失败"));
    assert_eq!(ui::source_state_label("NeedsLogin"), Some("请登录"));
    assert_eq!(ui::source_state_label("其他"), None);
}
#[test]
fn group_revocation_excludes_pending_messages() {
    let mut s = Settings::defaults();
    let mut i = item("chat:i", "内容");
    i.scope = "wechat:me:123@chatroom".into();
    assert!(!sync::scope_allowed(&i, &s));
    s.groups.push(Group {
        provider: "wechat".into(),
        account: "me".into(),
        conversation_id: "123@chatroom".into(),
        name: "课群".into(),
        executable: "wx.exe".into(),
        profile: "profile".into(),
        sha256: String::new(),
        attachment_roots: vec![],
        enabled: true,
    });
    assert!(sync::scope_allowed(&i, &s));
    s.groups[0].account = "other".into();
    assert!(!sync::scope_allowed(&i, &s));
    s.groups[0].account = "me".into();
    s.groups[0].enabled = false;
    assert!(!sync::scope_allowed(&i, &s));
}
#[test]
fn same_names_do_not_change_scope() {
    let a = Group {
        provider: "qq".into(),
        account: "1".into(),
        conversation_id: "456789".into(),
        name: "同名".into(),
        executable: "qq.exe".into(),
        profile: "x".into(),
        sha256: String::new(),
        attachment_roots: vec![],
        enabled: true,
    };
    let mut b = a.clone();
    b.conversation_id = "987654".into();
    assert_ne!(a.scope(), b.scope());
    b = a.clone();
    b.name = "已改名".into();
    assert_eq!(a.scope(), b.scope());
}
fn wechat_group(id: &str) -> Group {
    Group {
        provider: "wechat".into(),
        account: "wxid_fixture".into(),
        conversation_id: id.into(),
        name: "课程群".into(),
        executable: "wx.exe".into(),
        profile: "profile".into(),
        sha256: String::new(),
        attachment_roots: vec![],
        enabled: true,
    }
}
#[test]
fn wechat_group_names_match_the_chat_list_exactly() {
    assert!(valid_wechat_group("课程群"));
    assert!(valid_wechat_group("123@chatroom"));
    for invalid in [
        "",
        " 课程群",
        "课程群 ",
        "课*",
        "a/b",
        "12 3@chatroom",
        "*@chatroom",
    ] {
        assert!(!valid_wechat_group(invalid), "{invalid}");
    }
    let mut settings = Settings::defaults();
    settings.groups.push(wechat_group("课程群"));
    assert!(settings.validate().is_ok());
    settings.groups[0].conversation_id = "课*".into();
    assert!(settings.validate().is_err());
}
#[test]
fn official_domain_filter_rejects_lookalikes() {
    let domains = vec!["openai.com".into()];
    assert!(connectors::official_url(
        "https://openai.com/news/",
        &domains
    ));
    assert!(connectors::official_url(
        "https://developers.openai.com/",
        &domains
    ));
    assert!(!connectors::official_url(
        "https://openai.com.evil.example/",
        &domains
    ));
    assert!(!connectors::official_url("http://openai.com/", &domains));
}
#[test]
fn codex_keeps_only_weekly_windows_in_any_bucket_position() {
    let a = accounts::parse_codex_limits(&json!({"rateLimitsByLimitId":{
        "a":{"primary":{"resetsAt":2000,"windowDurationMins":300},"secondary":{"resetsAt":3000,"windowDurationMins":10080,"usedPercent":24}},
        "b":{"primary":{"resetsAt":4000,"windowDurationMins":10080},"secondary":{"resetsAt":5000,"windowDurationMins":9999}},
        "c":{"primary":{"resetsAt":6000},"secondary":{"resetsAt":7000,"windowDurationMins":10081}}
    }}), "test",1000).unwrap();
    assert_eq!(a.resets.len(), 2);
    assert_eq!(a.resets[0].resets_at, 3000);
    assert_eq!(a.resets[1].resets_at, 4000);
    assert!(a.resets.iter().all(|q| q.window_minutes == Some(10080)));
    assert_eq!(a.resets[0].used_percent, Some(24.0));
    let legacy = accounts::parse_codex_limits(
        &json!({"rateLimits":{"secondary":{"resetsAt":8000,"windowDurationMins":10080}}}),
        "test",
        1000,
    )
    .unwrap();
    assert_eq!(legacy.resets[0].resets_at, 8000);
    let unknown = accounts::parse_codex_limits(
        &json!({"rateLimits":{"secondary":{"resetsAt":8000}}}),
        "test",
        1000,
    )
    .unwrap();
    assert!(unknown.resets.is_empty());
}
#[test]
fn quota_reset_is_labeled_as_a_deadline() {
    let zone = chrono_tz::Asia::Shanghai;
    let when = moment("2027-01-04 09:30").unwrap();
    let resets_at = when.timestamp(zone).unwrap();
    let snapshot = AccountSnapshot {
        provider: "Codex".into(),
        account: "test".into(),
        resets: vec![Quota {
            id: "weekly".into(),
            label: "每周额度".into(),
            resets_at,
            window_minutes: Some(CODEX_WEEKLY_WINDOW_MINUTES),
            used_percent: None,
        }],
        membership_date: moment("2027-02-01"),
        membership_kind: "expiry".into(),
        ..Default::default()
    };
    let events = snapshot.events();
    let reset = events
        .iter()
        .find(|event| event.category == Category::QuotaReset)
        .unwrap();
    assert!(reset.start.is_none());
    assert!(reset.end.is_none());
    assert_eq!(reset.deadline_label(zone), "2027-01-04 09:30");
    let day = date("2027-01-04");
    let mark = reset.marks_on(day, zone);
    assert!(mark.deadline);
    assert!(!mark.start && !mark.end);
    assert_eq!(mark.span_label(), None);
    assert!(reset.placement_note(Some("开始-结束"), zone).is_none());
    assert!(!reset.overlaps(date("2027-01-05"), date("2027-01-06"), zone));
    assert_eq!(reset.completion_rank().1, resets_at);
    let mut legacy = reset.clone();
    legacy.deadline = None;
    legacy.start = Some(when.clone());
    legacy.end = Some(when);
    assert!(legacy.marks_on(day, zone).deadline);
    assert_eq!(legacy.marks_on(day, zone).span_label(), None);
    assert_eq!(legacy.deadline_label(zone), "2027-01-04 09:30");
    assert!(legacy.placement_note(None, zone).is_none());
    assert_eq!(legacy.completion_rank().1, resets_at);
    let membership = events
        .iter()
        .find(|event| event.category == Category::Membership)
        .unwrap();
    assert!(membership.deadline.is_none());
    assert_eq!(
        membership.marks_on(date("2027-02-01"), zone).span_label(),
        Some("结束")
    );
    let span = event("2027-01-04 09:30", "2027-01-04 09:30");
    assert_eq!(span.marks_on(day, zone).span_label(), Some("开始-结束"));
    assert_eq!(span.deadline_label(zone), "未注明");
}
#[test]
fn cached_short_codex_resets_are_hidden_but_grok_and_membership_remain() {
    let db = store();
    let mut a = AccountSnapshot {
        provider: "Codex".into(),
        account: "test".into(),
        membership_date: moment("2027-01-01"),
        membership_kind: "renewal".into(),
        resets: vec![Quota {
            id: "weekly".into(),
            label: "每周额度".into(),
            resets_at: 3000,
            window_minutes: Some(10080),
            used_percent: None,
        }],
        ..Default::default()
    };
    db.account(&a).unwrap();
    let mut short = a.events()[0].clone();
    short.id = "account:Codex:test:short:2000".into();
    short.quota_window_minutes = Some(300);
    db.save_event(&short).unwrap();
    a.resets.push(Quota {
        id: "short".into(),
        label: "主额度".into(),
        resets_at: 2000,
        window_minutes: Some(300),
        used_percent: None,
    });
    db.db
        .execute(
            "UPDATE accounts SET body=? WHERE provider='Codex'",
            [serde_json::to_string(&a).unwrap()],
        )
        .unwrap();
    assert_eq!(db.accounts().unwrap()[0].resets.len(), 1);
    assert_eq!(db.events().unwrap().len(), 2);
    assert!(db
        .events()
        .unwrap()
        .iter()
        .any(|e| e.title.contains("续费")));
    a.provider = "Grok".into();
    db.account(&a).unwrap();
    assert_eq!(
        db.accounts()
            .unwrap()
            .iter()
            .find(|a| a.provider == "Grok")
            .unwrap()
            .resets
            .len(),
        2
    );
    assert_eq!(db.events().unwrap().len(), 5);
}
#[test]
fn renewal_and_expiry_stay_distinct() {
    let a = accounts::parse_account_evidence(
        "Grok",
        &[json!({"evidence":["Renews on 2027-03-01"]})],
        100,
    )
    .unwrap();
    assert_eq!(a.membership_kind, "renewal");
    assert!(a.events().iter().any(|e| e.title.contains("续费")));
    let b = accounts::parse_account_evidence(
        "Grok",
        &[json!({"evidence":["Expires on 2027-03-01"]})],
        100,
    )
    .unwrap();
    assert_eq!(b.membership_kind, "expiry");
}
#[test]
fn ambiguous_account_times_are_not_guessed() {
    assert!(accounts::parse_account_date("Resets on 2027-01-01 10:00").is_none());
    assert!(accounts::parse_account_date("Resets in 3 hours").is_none());
    assert!(accounts::parse_account_date("Resets on 2027-01-01 10:00 UTC").is_some());
}
#[test]
fn course_permissions_include_term_identity() {
    let mut s = Settings::defaults();
    s.courses.push(Course {
        id: "1".into(),
        term_id: "2".into(),
        name: "数学".into(),
        url: "https://www.icourse163.org/learn/A-1?tid=2".into(),
        enabled: true,
    });
    assert!(s.validate().is_ok());
    let mut i = item("mooc:1:2", "测验");
    i.scope = "mooc:1:2".into();
    assert!(sync::scope_allowed(&i, &s));
    i.scope = "mooc:1:3".into();
    assert!(!sync::scope_allowed(&i, &s));
}

#[test]
fn mooc_selection_hides_cached_events_and_preserves_choices() {
    let mut settings = Settings::defaults();
    let course = Course {
        id: "A-1".into(),
        term_id: "2".into(),
        name: "数学".into(),
        url: "https://www.icourse163.org/learn/A-1?tid=2".into(),
        enabled: true,
    };
    settings.courses.push(course.clone());
    let mut e = event("", "2027-01-01");
    e.source_ids = vec!["mooc:A-1:2".into()];
    assert!(settings.event_visible(&e));
    settings.courses[0].enabled = false;
    assert!(!settings.event_visible(&e));
    assert!(!sync::scope_allowed(
        &SourceItem {
            id: "mooc:A-1:2".into(),
            scope: "mooc:A-1:2".into(),
            ..item("i", "")
        },
        &settings
    ));
    settings.merge_discovered_courses(vec![course.clone()]);
    assert!(!settings.courses[0].enabled);
    let mut new_term = course;
    new_term.term_id = "3".into();
    new_term.url = "https://www.icourse163.org/learn/A-1?tid=3".into();
    settings.merge_discovered_courses(vec![new_term]);
    assert_eq!(settings.courses.len(), 2);
    assert!(settings.courses.iter().all(|c| !c.enabled));
    settings.courses[0].enabled = true;
    assert!(settings.event_visible(&e));
    e.source_ids = vec!["mooc:A-1:3".into()];
    assert!(!settings.event_visible(&e));
    e.source_ids = vec!["chat:permitted".into()];
    assert!(settings.event_visible(&e));
}

#[test]
fn message_revisions_keep_identity_without_collapsing_timestamp_ties() {
    let original = json!({"sender_id":1,"content":"周五截止"});
    let edited = json!({"sender_id":1,"content":"改为周六截止"});
    assert_eq!(
        connectors::message_identity("allowed", "12", 100, &original),
        connectors::message_identity("allowed", "12", 100, &edited)
    );
    assert_ne!(
        connectors::message_identity("allowed", "12", 100, &original),
        connectors::message_identity("allowed", "13", 100, &original)
    );
    assert_ne!(
        connectors::message_identity("allowed", "12", 100, &original),
        connectors::message_identity("other", "12", 100, &original)
    );
}

#[test]
fn update_lock_excludes_other_threads_and_releases_on_drop() {
    let root = std::path::PathBuf::from(format!("calendar-lock-ci-{}", std::process::id()));
    let lock = crate::process::UpdateLock::acquire(&root).unwrap();
    let other = root.clone();
    assert!(
        std::thread::spawn(move || crate::process::UpdateLock::acquire(&other).is_err())
            .join()
            .unwrap()
    );
    drop(lock);
    assert!(
        std::thread::spawn(move || crate::process::UpdateLock::acquire(&root).is_ok())
            .join()
            .unwrap()
    );
}
#[test]
fn checkpoint_only_moves_forward() {
    let db = store();
    db.set_checkpoint("group", 200).unwrap();
    db.set_checkpoint("group", 100).unwrap();
    let stamp: i64 = db
        .db
        .query_row(
            "SELECT stamp FROM checkpoints WHERE scope='group'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stamp, 200);
}
#[test]
fn source_failure_does_not_remove_events() {
    let db = store();
    db.save_event(&event("", "2027-01-01")).unwrap();
    db.status("mooc", "NeedsLogin", "expired").unwrap();
    assert_eq!(db.events().unwrap().len(), 1);
}
#[test]
fn html_scripts_are_not_model_input() {
    let text=connectors::html_text("<html><body><script>secret action()</script><nav>menu</nav><main>实验报告截止</main></body></html>");
    assert_eq!(text, "实验报告截止");
}
#[test]
fn public_bulletins_keep_nested_same_day_and_month_groups() {
    let zone = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
    let shown = |timestamp: i64| {
        chrono::DateTime::from_timestamp(timestamp, 0)
            .unwrap()
            .with_timezone(&zone)
            .format("%Y-%m-%d %H:%M")
            .to_string()
    };
    let source = bulletin_source(
        "qwen",
        "https://www.alibabacloud.com/help/zh/model-studio/newly-released-models",
        &["alibabacloud.com"],
    );
    let page = r#"<html><body>
        <div class="rkb-update"><div class="rkb-update-meta"><h3>2026-11-16</h3></div>
        <div class="rkb-update-body"><h4>qwen4-max</h4><p>Qwen4-Max 在国际地域上线，支持工具调用和结构化输出。</p></div></div>
        <div class="rkb-update"><div class="rkb-update-meta"><h3>2026-11-16</h3></div>
        <div class="rkb-update-body"><h4>mindlab/macaron</h4><p>Macaron 系列在新加坡地域上线，上下文长度达到一百万。</p></div></div>
        <h2>2026 年 10 月 19 日</h2><p>MiniMax H3 Image 图片模型上线，可以理解复杂的画面构想。</p>
        <h2>2026 年 4 月</h2><p>本月只写到月份，没有具体日期，不能补成某一天，也不能补成零点。</p>
        <div class="ace-line heading-h1"><span>202611</span></div>
        <div><p>字节跳动 doubao-seed-evolving 深度思考模型更新，工具调用和事实一致性都有说明。</p></div>
        <div class="heading-h1"><span>202610</span></div>
        <div><p>doubao-seedream 图片模型新发布。正文里的 20261024 不是一条独立公告。</p></div>
        </body></html>"#;
    let items = connectors::items_from_body(page, &source, 40);
    assert_eq!(
        items
            .iter()
            .map(|item| item.title.as_str())
            .collect::<Vec<_>>(),
        vec![
            "2026-11-16",
            "2026-11-16",
            "2026 年 10 月 19 日",
            "2026 年 4 月",
            "202611",
            "202610"
        ]
    );
    assert_ne!(items[0].id, items[1].id);
    assert!(items[0].text.contains("qwen4-max"));
    assert!(items[1].text.contains("mindlab/macaron"));
    assert!(!items[1].text.contains("qwen4-max"));
    assert_eq!(shown(items[0].timestamp), "2026-11-16 00:00");
    assert_eq!(shown(items[2].timestamp), "2026-10-19 00:00");
    assert_eq!(items[3].timestamp, 0);
    assert_eq!(items[4].timestamp, 0);
    assert!(items[4].text.contains("doubao-seed-evolving"));
    assert!(items[5].text.contains("20261024"));
    assert!(items.iter().all(|item| item.title != "20261024"));

    let source = bulletin_source("xai", "https://docs.x.ai/docs/release-notes", &["x.ai"]);
    let notes = r#"<html><body>
        <a href="/news/some-announcement-post"><h3>announcement</h3></a>
        <h2><a href="/november">November</a></h2>
        <div><div>November 2</div><div><span><h3><a href="/grok-4-7">Grok 4.7</a></h3></span>
        <p>Grok 4.7 is available in the API for technical work and long context today.</p></div></div>
        <h2>January</h2>
        <div><div>January 8</div><div><h3>Grok 4.6</h3>
        <p>Grok 4.6 keeps voice responses and image tools on the same public API.</p></div></div>
        <h2>December 2025</h2>
        <div><div>December 3</div><div><h3>Grok 4.5</h3>
        <p>Grok 4.5 shipped with voice and image tools for the public API.</p></div></div>
        </body></html>"#;
    let items = connectors::items_from_body(notes, &source, 40);
    assert_eq!(
        items
            .iter()
            .map(|item| item.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Grok 4.7", "Grok 4.6", "Grok 4.5"]
    );
    assert_eq!(shown(items[0].timestamp), "2026-11-02 00:00");
    assert_eq!(shown(items[1].timestamp), "2026-01-08 00:00");
    assert_eq!(shown(items[2].timestamp), "2025-12-03 00:00");

    let bare = r#"<html><body>
        <h2>November</h2><div>November 2</div><h3>Grok Voice</h3>
        <p>Grok Voice is listed without a year, so the release day stays unknown.</p>
        <h2>October</h2><div>October 1</div><h3>Grok Image</h3>
        <p>Grok Image is also listed without a year and cannot borrow today's year.</p>
        </body></html>"#;
    let items = connectors::items_from_body(bare, &source, 40);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].timestamp, 0);
    assert_eq!(items[1].timestamp, 0);
}
fn bulletin_source(id: &str, url: &str, domains: &[&str]) -> PublicSource {
    PublicSource {
        id: id.into(),
        name: id.into(),
        url: url.into(),
        domains: domains.iter().map(|domain| (*domain).to_string()).collect(),
        query: String::new(),
        enabled: true,
    }
}
#[test]
fn public_feeds_keep_official_items_and_atom_links() {
    let source = bulletin_source(
        "deepmind",
        "https://deepmind.google/blog/rss.xml",
        &["deepmind.google"],
    );
    let rss = r#"<?xml version="1.0"?><rss><channel>
        <item><title><![CDATA[Gemini 4 Hydrogen]]></title><link>https://deepmind.google/blog/gemini-4/</link><description>weights &amp; API</description><pubDate>Thu, 12 Nov 2026 18:00:50 +0000</pubDate></item>
        <item><title>Labs note</title><link>https://labs.deepmind.google/blog/note</link><pubDate>Thu, 12 Nov 2026 18:00:50 +0000</pubDate></item>
        <item><title>Lookalike</title><link>https://deepmind.google.evil.example/news/model-release</link></item>
        <item><title>Elsewhere</title><link>https://evil.example/news/model-release-post</link></item>
        </channel></rss>"#;
    let items = connectors::items_from_body(rss, &source, 40);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].title, "Gemini 4 Hydrogen");
    assert!(items[0].text.contains("weights & API"));
    assert_eq!(
        items[0].timestamp,
        chrono::DateTime::parse_from_rfc2822("Thu, 12 Nov 2026 18:00:50 +0000")
            .unwrap()
            .timestamp()
    );
    assert_eq!(items[1].url, "https://labs.deepmind.google/blog/note");
    assert!(items.iter().all(|item| !item.id.ends_with(":listing")));
    let atom = r#"<feed><entry><title>Claude</title><link href="https://www.anthropic.com/news/claude-fable"/><updated>2026-11-12T00:00:00Z</updated><summary>release</summary></entry>
        <entry><title>Plain</title><link href="http://www.anthropic.com/news/not-secure"/></entry></feed>"#;
    let source = bulletin_source(
        "anthropic",
        "https://www.anthropic.com/news",
        &["anthropic.com"],
    );
    let items = connectors::items_from_body(atom, &source, 40);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].url, "https://www.anthropic.com/news/claude-fable");
    assert_eq!(
        items[0].timestamp,
        chrono::DateTime::parse_from_rfc3339("2026-11-12T00:00:00Z")
            .unwrap()
            .timestamp()
    );
    let empty = r#"<rss><channel><item><title>Elsewhere</title><link>https://evil.example/news/model-release-post</link></item></channel></rss>"#;
    assert!(connectors::items_from_body(empty, &source, 40).is_empty());
}
#[test]
fn public_bulletins_split_cards_dates_and_news_links() {
    let source = bulletin_source(
        "glm",
        "https://docs.bigmodel.cn/cn/update/new-releases",
        &["bigmodel.cn"],
    );
    let cards = r#"<html><body>
        <div data-component-part="update-description">GLM-5.3 上线</div>
        <div data-component-part="update-content">2026-08-26 旗舰模型发布，上下文窗口 1M。</div>
        <div data-component-part="update-description">短</div>
        <div data-component-part="update-content">太短</div>
        <button data-component-part="update-label">2026-8-9</button>
        <div data-component-part="update-description">GLM-5.2 上线</div>
        <div data-component-part="update-content">长上下文版本已在开放平台提供，接口保持兼容。</div>
        </body></html>"#;
    let items = connectors::items_from_body(cards, &source, 40);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].title, "GLM-5.3 上线");
    assert_eq!(items[1].title, "GLM-5.2 上线");
    assert_ne!(items[0].id, items[1].id);
    let zone = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
    let shown = chrono::DateTime::from_timestamp(items[0].timestamp, 0)
        .unwrap()
        .with_timezone(&zone);
    assert_eq!(
        shown.format("%Y-%m-%d %H:%M").to_string(),
        "2026-08-26 00:00"
    );
    let shown = chrono::DateTime::from_timestamp(items[1].timestamp, 0)
        .unwrap()
        .with_timezone(&zone);
    assert_eq!(
        shown.format("%Y-%m-%d %H:%M").to_string(),
        "2026-08-09 00:00"
    );

    let source = bulletin_source(
        "deepseek",
        "https://api-docs.deepseek.com/zh-cn/updates/",
        &["deepseek.com"],
    );
    let page = r#"<html><body>
        <nav><h2>2024-01-01 菜单</h2><p>首页首页首页首页首页首页首页首页首页首页首页</p></nav>
        <a href="/zh-cn/news/news261113"><h3>DeepSeek-V4 正式发布说明</h3></a>
        <a href="/zh-cn/news/news260910"><h3>DeepSeek 搜索 API 发布说明</h3></a>
        <div class="doc-content">
        <h2>时间: 2026-11-13</h2><p>发布 DeepSeek-V4.1-Flash，免费额度持续到下一次调整，原文里的模型名要保留。</p>
        <h3>DeepSeek-V4.1-Flash-1017 更新</h3><p>网页端与 API 已同步到这个版本，调用名保持不变。</p>
        <h2>时间: 2026-13-40</h2><p>这个日期无效，仍然保留原文，不能把它当成一个真实时刻，也不能改成月末。</p>
        <h2>2026年06月</h2><p>本月只写到月份，没有具体日期，不能补成某一天，也不能补成零点。</p>
        <h3>不是日期的小标题</h3><p>这段说明留在页面里，但不单独成为一条公告。</p>
        </div>
        <div>菜单菜单菜单菜单菜单菜单菜单菜单菜单菜单菜单菜单菜单菜单菜单菜单</div>
        </body></html>"#;
    let items = connectors::items_from_body(page, &source, 40);
    assert_eq!(
        items
            .iter()
            .map(|item| item.title.as_str())
            .collect::<Vec<_>>(),
        vec!["时间: 2026-11-13", "时间: 2026-13-40", "2026年06月"]
    );
    assert!(items.iter().all(|item| !item.title.contains("菜单")));
    assert!(items[0].text.contains("DeepSeek-V4.1-Flash"));
    assert!(items[0].text.contains("调用名保持不变"));
    assert!(!items[1].text.contains("调用名保持不变"));
    let shown = chrono::DateTime::from_timestamp(items[0].timestamp, 0)
        .unwrap()
        .with_timezone(&zone);
    assert_eq!(
        shown.format("%Y-%m-%d %H:%M").to_string(),
        "2026-11-13 00:00"
    );
    assert_eq!(items[1].timestamp, 0);
    assert_eq!(items[2].timestamp, 0);

    let source = bulletin_source(
        "anthropic",
        "https://www.anthropic.com/news",
        &["anthropic.com"],
    );
    let news = r#"<html><body>
        <a href="/news/announcements">Announcements</a>
        <a href="/docs/zh/guides/models/step-image-edit-2"><h3>Step Image Edit model documentation page</h3></a>
        <a href="https://evil.example/news/stolen-model-release"><h3>Stolen model release announcement</h3></a>
        <a href="/news/claude-frontier-academy"><h3>Anthropic invests in engineer training</h3></a>
        <a href="/news/claude-fable-release"><h3>Introducing Claude Fable for technical work</h3></a>
        </body></html>"#;
    let items = connectors::items_from_body(news, &source, 40);
    assert_eq!(
        items
            .iter()
            .map(|item| item.url.as_str())
            .collect::<Vec<_>>(),
        vec![
            "https://www.anthropic.com/news/claude-frontier-academy",
            "https://www.anthropic.com/news/claude-fable-release"
        ]
    );
}
#[test]
fn public_page_without_a_bulletin_stays_one_listing_or_empty() {
    let source = bulletin_source("plain", "https://example.com/news", &["example.com"]);
    assert!(
        connectors::items_from_body("<html><body><p>hi</p></body></html>", &source, 40).is_empty()
    );
    let exact: String = "公".repeat(150);
    assert!(connectors::items_from_body(
        &format!("<html><body><p>{exact}</p></body></html>"),
        &source,
        40
    )
    .is_empty());
    let longer: String = "公".repeat(151);
    let items = connectors::items_from_body(
        &format!("<html><body><p>{longer}</p></body></html>"),
        &source,
        40,
    );
    assert_eq!(items.len(), 1);
    assert!(items[0].id.ends_with(":listing"));
    assert_eq!(items[0].timestamp, 0);
    let menu = "菜".repeat(800);
    let note = "说明".repeat(80);
    let page = format!(
        "<html><body><div>{menu}</div><div class=\"doc-content\"><p>2026-11-01 发布 doubao-seed 新版本，上下文和工具调用都有说明。{note}</p><p>2026-11-05 再次更新 doubao-seed-evolving，保留原文日期。</p></div></body></html>"
    );
    let items = connectors::items_from_body(&page, &source, 40);
    assert_eq!(items.len(), 1);
    assert!(items[0].text.contains("doubao-seed-evolving"));
    assert!(!items[0].text.contains('菜'));
    let page = format!(
        "<html><body><div>{menu}</div><div class=\"doc-article-content\"><p>2025-06-25 hunyuan-a13b 混元模型更新，上下文和工具调用都写在正文里。{note}</p></div></body></html>"
    );
    let items = connectors::items_from_body(&page, &source, 40);
    assert_eq!(items.len(), 1);
    assert!(items[0].text.contains("hunyuan-a13b"));
    assert!(!items[0].text.contains('菜'));
    assert!(connectors::items_from_body(&page, &source, 0).is_empty());
}
#[test]
fn saved_public_sources_gain_missing_defaults() {
    assert!(Settings::defaults().validate().is_ok());
    let mut settings = Settings::defaults();
    let custom = bulletin_source("lab", "https://lab.example/news", &["lab.example"]);
    settings
        .public_sources
        .retain(|source| source.id == "openai" || source.id == "glm");
    settings.public_sources[0].enabled = false;
    settings.public_sources[1].url = "https://docs.z.ai/release-notes/new-released".into();
    settings.public_sources[1].enabled = false;
    settings.public_sources.push(custom);
    assert!(settings.merge_default_public_sources());
    let openai = settings
        .public_sources
        .iter()
        .find(|source| source.id == "openai")
        .unwrap();
    assert!(!openai.enabled);
    let glm = settings
        .public_sources
        .iter()
        .find(|source| source.id == "glm")
        .unwrap();
    assert_eq!(glm.url, "https://docs.bigmodel.cn/cn/update/new-releases");
    assert!(!glm.enabled);
    assert!(glm.domains.iter().any(|domain| domain == "bigmodel.cn"));
    assert_eq!(
        settings
            .public_sources
            .iter()
            .filter(|source| source.id == "deepseek")
            .count(),
        1
    );
    assert!(settings
        .public_sources
        .iter()
        .any(|source| source.id == "lab"));
    assert!(!settings.merge_default_public_sources());
    assert_eq!(
        settings
            .public_sources
            .iter()
            .filter(|source| source.id == "deepseek")
            .count(),
        1
    );

    settings
        .public_sources
        .iter_mut()
        .find(|source| source.id == "glm")
        .unwrap()
        .url = "https://docs.bigmodel.cn/custom".into();
    settings
        .public_sources
        .iter_mut()
        .find(|source| source.id == "glm")
        .unwrap()
        .query = "keep".into();
    assert!(!settings.merge_default_public_sources());
    let glm = settings
        .public_sources
        .iter()
        .find(|source| source.id == "glm")
        .unwrap();
    assert_eq!(glm.url, "https://docs.bigmodel.cn/custom");
    assert_eq!(glm.query, "keep");

    settings.public_sources[0].url = "http://openai.com/news/rss.xml".into();
    assert!(settings.validate().is_err());
    settings.public_sources[0].url = "https://openai.com/news/rss.xml".into();
    settings
        .public_sources
        .push(settings.public_sources[0].clone());
    assert!(settings.validate().is_err());
}
#[test]
fn hotkey_validation_requires_modifier() {
    assert!(crate::platform::parse_hotkey("C").is_err());
    assert!(crate::platform::parse_hotkey("Ctrl+Alt+C").is_ok());
    assert!(crate::platform::parse_hotkey("Ctrl+A+B").is_err());
}
#[test]
fn hidden_widget_returns_to_the_current_work_area() {
    use windows::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{
            PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, WTS_SESSION_LOCK,
            WTS_SESSION_UNLOCK,
        },
    };
    let screen = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    let inside = |l, t, r, b| {
        crate::ui::work_area_contains_window(
            RECT {
                left: l,
                top: t,
                right: r,
                bottom: b,
            },
            screen,
        )
    };
    assert!(inside(12, 12, 372, 652));
    assert!(inside(-199, 10, 1, 110));
    assert!(!inside(-200, 10, 0, 110));
    assert!(!inside(10, -100, 210, 0));
    assert!(!inside(1920, 10, 2120, 110));
    assert_eq!(crate::ui::widget_restore_origin(screen), (12, 12));
    let left_monitor = RECT {
        left: -1920,
        top: 0,
        right: 0,
        bottom: 1080,
    };
    assert!(crate::ui::work_area_contains_window(
        RECT {
            left: -100,
            top: 0,
            right: -50,
            bottom: 40
        },
        left_monitor
    ));
    assert!(!crate::ui::work_area_contains_window(
        RECT {
            left: 10,
            top: 10,
            right: 110,
            bottom: 110
        },
        left_monitor
    ));
    assert_eq!(crate::ui::widget_restore_origin(left_monitor), (-1908, 12));
    assert!(crate::ui::hotkey_binding_expired(PBT_APMRESUMEAUTOMATIC));
    assert!(crate::ui::hotkey_binding_expired(PBT_APMRESUMESUSPEND));
    assert!(!crate::ui::hotkey_binding_expired(PBT_APMSUSPEND));
    assert!(!crate::ui::hotkey_binding_expired(0));
    assert!(crate::ui::session_needs_hotkey(WTS_SESSION_UNLOCK));
    assert!(!crate::ui::session_needs_hotkey(WTS_SESSION_LOCK));
}
#[test]
fn browser_endpoint_stays_local_and_uses_only_the_browser_target() {
    assert_eq!(
        crate::chromium::endpoint("54000\n/devtools/browser/fixture\n").unwrap(),
        (54000, "/devtools/browser/fixture".into())
    );
    for bad in [
        "0\n/devtools/browser/x",
        "1234\nws://remote/devtools/browser/x",
        "1234\n/devtools/page/x",
        "1234\n/devtools/browser/x?url=remote",
        "not-a-port",
    ] {
        assert!(crate::chromium::endpoint(bad).is_err(), "{bad}");
    }
}
#[test]
fn ocr_extracts_only_page_text() {
    assert_eq!(
        crate::deepseek::ocr_text(
            &json!({"id":"x","pages":[{"text":"第1页"},{"text":"第2页"}],"usage":{"input_tokens":999}})
        ),
        "第1页\n第2页"
    );
}

#[test]
fn explicit_deadline_is_precise_and_independent() {
    let mut e = event("2026-12-01", "2026-12-02");
    e.deadline = moment("2026-12-03 23:30");
    e.validate().unwrap();
    assert_eq!(
        e.deadline_label(chrono_tz::Asia::Shanghai),
        "2026-12-03 23:30"
    );
    let zone = chrono_tz::Asia::Shanghai;
    let deadline_day = e.marks_on(date("2026-12-03"), zone);
    assert!(deadline_day.deadline);
    assert!(!deadline_day.end);
    assert!(e.overlaps(date("2026-12-03"), date("2026-12-04"), zone));
    assert_eq!(
        e.marks_on(date("2026-12-01"), zone).span_label(),
        Some("开始")
    );
    assert_eq!(
        e.marks_on(date("2026-12-02"), zone).span_label(),
        Some("结束")
    );
    assert!(!e.marks_on(date("2026-12-02"), zone).deadline);
    e.start = None;
    e.end = None;
    assert!(e.overlaps(
        date("2026-12-03"),
        date("2026-12-04"),
        chrono_tz::Asia::Shanghai
    ));
    assert!(!e.overlaps(
        date("2026-12-04"),
        date("2026-12-05"),
        chrono_tz::Asia::Shanghai
    ));
    e.deadline = moment("2026-12-03");
    assert_eq!(
        e.deadline_label(chrono_tz::Asia::Shanghai),
        "2026-12-03 · 时间未注明"
    );
    e.deadline = None;
    assert_eq!(e.deadline_label(chrono_tz::Asia::Shanghai), "未注明");
}

// Independent wire fixtures: only known billing fields may become reset dates.
fn wire_integer(mut n: u64) -> Vec<u8> {
    let mut b = vec![];
    while n >= 128 {
        b.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    b.push(n as u8);
    b
}
fn wire_value(field: u64, value: u64) -> Vec<u8> {
    [wire_integer(field << 3), wire_integer(value)].concat()
}
fn wire_message(field: u64, value: &[u8]) -> Vec<u8> {
    [
        wire_integer((field << 3) | 2),
        wire_integer(value.len() as u64),
        value.to_vec(),
    ]
    .concat()
}
fn wire_frame(flags: u8, value: &[u8]) -> Vec<u8> {
    [
        vec![flags],
        (value.len() as u32).to_be_bytes().to_vec(),
        value.to_vec(),
    ]
    .concat()
}
#[test]
fn grok_billing_prefers_explicit_reset_and_never_invents_next_window() {
    let config = [
        vec![13, 0, 0, 0, 0],
        wire_message(5, &wire_value(1, 1_800_000_001)),
        wire_message(12, &wire_value(1, 1_800_000_000)),
    ]
    .concat();
    let raw = wire_message(1, &config);
    for bytes in [
        raw.clone(),
        [wire_frame(0, &raw), wire_frame(128, b"grpc-status: 0\r\n")].concat(),
    ] {
        let snapshot = crate::grok::parse_billing(&bytes, "fixture", 1_800_000_100).unwrap();
        assert_eq!(snapshot.resets[0].resets_at, 1_800_000_001); // Passed reset stays elapsed.
        assert_eq!(snapshot.resets[0].used_percent, Some(0.0));
        assert_eq!(snapshot.resets[0].window_minutes, None);
        assert!(snapshot.membership_date.is_none());
    }
}
#[test]
fn grok_period_bounds_define_duration_instead_of_time_remaining() {
    let start = 1_800_000_000;
    let end = start + 7 * 86400;
    let period = [
        wire_value(1, 1),
        wire_message(2, &wire_value(1, start)),
        wire_message(3, &wire_value(1, end)),
    ]
    .concat();
    let raw = wire_message(1, &wire_message(8, &period));
    let snapshot = crate::grok::parse_billing(&raw, "fixture", start as i64 + 3600).unwrap();
    assert_eq!(snapshot.resets[0].resets_at, end as i64);
    assert_eq!(snapshot.resets[0].window_minutes, Some(10080));
    assert_eq!(snapshot.resets[0].used_percent, None); // Omitted usage is not a published zero.
}
#[test]
fn grok_rejects_opaque_dates_conflicts_and_malformed_frames() {
    let exact = wire_message(1, &wire_message(5, &wire_value(1, 1_800_000_001)));
    let conflicting = [
        exact.clone(),
        wire_message(1, &wire_message(5, &wire_value(1, 1_800_000_002))),
    ]
    .concat();
    let mut truncated = wire_frame(0, &exact);
    truncated.pop();
    for bytes in [
        vec![],
        vec![0, 0, 0, 0, 255],
        truncated,
        conflicting,
        wire_message(1, &wire_message(13, &wire_value(1, 1_800_000_001))),
        wire_message(
            1,
            &wire_message(5, &[8, 255, 255, 255, 255, 255, 255, 255, 255, 255, 2]),
        ),
        vec![0; ACCOUNT_RESPONSE_LIMIT + 1],
    ] {
        assert!(crate::grok::parse_billing(&bytes, "fixture", 1_700_000_000).is_err());
    }
}
#[test]
fn grok_grpc_errors_override_even_valid_data_and_do_not_echo_tokens() {
    let good = wire_frame(
        0,
        &wire_message(1, &wire_message(5, &wire_value(1, 1_800_000_001))),
    );
    for (status, login) in [("16", true), ("14", false), ("7", false)] {
        let bytes = [
            good.clone(),
            wire_frame(
                128,
                format!("grpc-status: {status}\r\ngrpc-message: fixture-secret\r\n").as_bytes(),
            ),
        ]
        .concat();
        let error = crate::grok::parse_billing(&bytes, "fixture", 1_700_000_000)
            .err()
            .unwrap()
            .to_string();
        assert_eq!(error.contains("NeedsLogin"), login);
        assert!(!error.contains("fixture-secret"));
    }
}
#[test]
fn grok_credentials_select_known_scope_without_ambiguous_accounts() {
    let v = json!({"https://auth.x.ai::fixture":{"key":"oidc","email":"fixture"},
        "https://accounts.x.ai/sign-in":{"key":"legacy"},"unrelated":{"key":"wrong"}});
    assert_eq!(crate::grok::credentials(&v).unwrap().0, "oidc");
    let broken = json!({"https://auth.x.ai::fixture":{"key":""},"https://accounts.x.ai/sign-in":{"key":"legacy"}});
    assert_eq!(crate::grok::credentials(&broken).unwrap().0, "legacy");
    for v in [
        json!({"unrelated":{"key":"wrong"}}),
        json!({"https://auth.x.ai::a":{"key":"a"},"https://auth.x.ai::b":{"key":"b"}}),
        json!({"https://auth.x.ai::a":{"key":"a\r\nextra"}}),
    ] {
        assert!(crate::grok::credentials(&v).is_err());
    }
}
#[test]
fn quota_refresh_preserves_membership_only_for_same_account() {
    let db = store();
    let mut a = AccountSnapshot {
        provider: "Grok".into(),
        account: "fixture".into(),
        membership_date: moment("2027-01-01"),
        membership_kind: "renewal".into(),
        ..Default::default()
    };
    db.account(&a).unwrap();
    a.membership_date = None;
    db.account(&a).unwrap();
    assert!(db.accounts().unwrap()[0].membership_date.is_some());
    a.account = "different".into();
    db.account(&a).unwrap();
    assert!(db.accounts().unwrap()[0].membership_date.is_none());
}
#[test]
fn chat_selection_requires_an_account_and_chooses_platform_defaults() {
    use crate::chat_setup;
    assert!(chat_setup::selected_account(None, &[]).is_err());
    assert!(chat_setup::selected_account(Some(("group", 0)), &[]).is_err());
    assert!(chat_setup::selected_account(Some(("account", 5)), &[]).is_err());
    let paths = Paths {
        root: "E:/fixture/calendar-data".into(),
    };
    let mut account = ChatAccount {
        provider: "qq".into(),
        account: "12345".into(),
        executable: "E:/fixture/connectors/wx.exe".into(),
        profile: paths.profile("wechat"),
        sha256: "previous".into(),
        attachment_roots: vec![],
    };
    account.apply_defaults(&paths, std::path::Path::new("E:/fixture/sifmo.exe"));
    assert_eq!(
        account.executable,
        std::path::Path::new("E:/fixture/connectors/qq.exe")
    );
    assert!(account.sha256.is_empty());
    assert_eq!(account.profile, paths.profile("qq-12345"));
    assert_eq!(
        chat_setup::selected_account(Some(("account", 0)), &[account])
            .unwrap()
            .account,
        "12345"
    );
}
#[test]
fn chat_setup_distinguishes_success_missing_dependencies_and_permission_denial() {
    use crate::chat_setup::interpret;
    assert!(interpret(
        "qq",
        "123",
        true,
        0,
        br#"{"status":"ready","account":"123"}"#,
        b""
    )
    .is_ok());
    assert!(interpret(
        "qq",
        "123",
        true,
        0,
        br#"{"status":"ready","account":"456"}"#,
        b""
    )
    .is_err());
    for status in [
        "decrypt_setup_required",
        "database_not_found",
        "consent_required",
        "ready_legacy_cache",
    ] {
        let result = serde_json::to_vec(&json!({"status":status})).unwrap();
        assert!(interpret("qq", "123", false, 1, &result, b"fixture-secret").is_err());
    }
    assert!(interpret("wechat", "wxid_a", true, 0, "初始化完成".as_bytes(), b"").is_ok());
    let e = interpret(
        "wechat",
        "wxid_a",
        false,
        1,
        b"",
        b"OpenProcess fixture-secret",
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("管理员"));
    assert!(!e.contains("fixture-secret"));
    assert!(interpret(
        "wechat",
        "wxid_a",
        true,
        0,
        "没有匹配此账户数据库的密钥".as_bytes(),
        b""
    )
    .is_err());
    assert!(interpret("wechat", "wxid_a", true, 0, b"", b"").is_err());
    let hidden = interpret(
        "qq",
        "123",
        false,
        1,
        b"",
        "无法识别的 DB 格式\nabcdefghijklmnop\n".as_bytes(),
    )
    .unwrap_err()
    .to_string();
    assert!(hidden.contains("无法识别的 DB 格式"));
    assert!(!hidden.contains("abcdefghijklmnop"));
}
#[test]
fn qq_prepare_starts_its_own_client_and_hides_the_key() {
    use crate::chat_setup::{
        parse_qq_key_script, plan_qq_client, qq_key_from_script, redact_qq_tool_output,
        QqClientPlan,
    };
    let sample = "abcdefghijklmnop";
    assert_eq!(plan_qq_client(true, true), QqClientPlan::SkipSavedKey);
    assert_eq!(plan_qq_client(true, false), QqClientPlan::SkipSavedKey);
    assert_eq!(plan_qq_client(false, false), QqClientPlan::Launch);
    assert_eq!(
        plan_qq_client(false, true),
        QqClientPlan::StopRunningThenLaunch
    );
    assert_eq!(
        parse_qq_key_script(&format!("noise\nCALENDAR_QQ_KEY={sample}\n")).unwrap(),
        Some(sample.to_string())
    );
    assert!(parse_qq_key_script("CALENDAR_QQ_KEY=short\n").is_err());
    assert!(parse_qq_key_script(&format!(
        "CALENDAR_QQ_KEY={sample}\nCALENDAR_QQ_KEY=zzzzzzzzzzzzzzzz\n"
    ))
    .is_err());
    assert_eq!(
        parse_qq_key_script("CALENDAR_QQ_KEY_STATUS=missing\n").unwrap(),
        None
    );
    let leaked = format!("找到密钥: {sample}\nCALENDAR_QQ_KEY={sample}\n普通说明");
    let redacted = redact_qq_tool_output(&leaked);
    assert_eq!(redacted, "普通说明");
    assert!(!redacted.contains(sample));
    let accepted = qq_key_from_script(1, &format!("CALENDAR_QQ_KEY={sample}\n"), &leaked).unwrap();
    assert_eq!(accepted, sample);
    let missing = qq_key_from_script(3, "CALENDAR_QQ_KEY_STATUS=missing\n", &leaked)
        .unwrap_err()
        .to_string();
    assert!(missing.contains("不要另外打开"));
    assert!(!missing.contains(sample));
    let failed = qq_key_from_script(1, "", &leaked).unwrap_err().to_string();
    assert!(failed.contains("退出码 1"));
    assert!(!failed.contains(sample));
    assert!(!failed.contains("事先打开"));
    let bare = qq_key_from_script(0, "progress\n", "")
        .unwrap_err()
        .to_string();
    assert!(bare.contains("退出码 0"));
    assert!(!bare.contains("没有读到"));
    assert!(!bare.contains("另外打开"));
    assert!(!bare.contains(sample));
}
#[test]
fn qq_install_dir_comes_from_the_uninstall_entry() {
    use crate::chat_setup::qq_install_dir_from_uninstall;
    use std::path::PathBuf;
    assert_eq!(
        qq_install_dir_from_uninstall(r#""E:\QQ\Uninstall.exe" /S"#).unwrap(),
        PathBuf::from(r"E:\QQ")
    );
    assert_eq!(
        qq_install_dir_from_uninstall(r"E:\QQ\Uninstall.exe /allusers").unwrap(),
        PathBuf::from(r"E:\QQ")
    );
    assert_eq!(
        qq_install_dir_from_uninstall(r#""C:\Program Files\Tencent\QQ\Uninstall.exe""#).unwrap(),
        PathBuf::from(r"C:\Program Files\Tencent\QQ")
    );
    assert!(qq_install_dir_from_uninstall("not a path").is_none());
    assert!(qq_install_dir_from_uninstall("").is_none());
    assert!(qq_install_dir_from_uninstall(r#""E:\QQ\Uninstall.exe"#).is_none());
}
#[test]
fn serif_theme_is_backward_compatible() {
    let mut settings = serde_json::to_value(Settings::defaults()).unwrap();
    settings["theme"]
        .as_object_mut()
        .unwrap()
        .remove("font_family");
    settings["theme"]
        .as_object_mut()
        .unwrap()
        .remove("font_weight");
    let parsed: Settings = serde_json::from_value(settings).unwrap();
    assert_eq!(parsed.theme.font_family, "Noto Serif SC");
    assert_eq!(parsed.theme.font_weight, 700);
}
#[test]
fn wechat_history_accepts_only_the_named_group() {
    use crate::connectors::{cli_failure, confirm_wechat_group};
    use crate::process::Captured;
    let mut group = wechat_group("课程群");
    let ok = json!({"chat":"课程群","username":"123@chatroom","is_group":true,"messages":[]});
    assert!(confirm_wechat_group(&group, &ok).is_ok());
    let spaced = json!({"chat":" 课程群 ","username":"999@chatroom","messages":[]});
    assert!(confirm_wechat_group(&group, &spaced).is_ok());
    let other = json!({"chat":"其他群","username":"123@chatroom","is_group":true});
    assert!(confirm_wechat_group(&group, &other).is_err());
    let private = json!({"chat":"课程群","username":"wxid_a","is_group":false});
    assert!(confirm_wechat_group(&group, &private).is_err());
    group.conversation_id = "123@chatroom".into();
    let by_id = json!({"chat":"课程群","username":"123@chatroom","is_group":true});
    assert!(confirm_wechat_group(&group, &by_id).is_ok());
    let wrong_id = json!({"chat":"课程群","username":"999@chatroom","is_group":true});
    assert!(confirm_wechat_group(&group, &wrong_id).is_err());
    let missing = cli_failure(
        &wechat_group("课程群"),
        &Captured {
            success: false,
            code: 1,
            stdout: vec![],
            stderr: "找不到联系人: 课程群 secret".into(),
        },
    );
    assert!(missing.contains("完全一致"));
    assert!(!missing.contains("secret"));
    let denied = cli_failure(
        &wechat_group("课程群"),
        &Captured {
            success: false,
            code: 5,
            stdout: vec![],
            stderr: b"OpenProcess secret".to_vec(),
        },
    );
    assert!(denied.contains("管理员"));
    assert!(!denied.contains("secret"));
    let qq = cli_failure(
        &Group {
            provider: "qq".into(),
            ..wechat_group("1")
        },
        &Captured {
            success: false,
            code: 7,
            stdout: vec![],
            stderr: b"secret".to_vec(),
        },
    );
    assert!(qq.contains("退出码 7"));
    assert!(!qq.contains("secret"));
    let stale = cli_failure(
        &Group {
            provider: "qq".into(),
            ..wechat_group("1")
        },
        &Captured {
            success: false,
            code: 1,
            stdout: vec![],
            stderr: b"file is not a database secret".to_vec(),
        },
    );
    assert!(stale.contains("数据库副本已过期"));
    assert!(!stale.contains("secret"));
    assert!(crate::connectors::wechat_image_skipped(
        "错误: V2 .dat: 需要 image AES key（codex 的 image_key 模块尚未填充）"
    ));
    assert!(!crate::connectors::wechat_image_skipped("找不到联系人"));
}
#[test]
fn qq_decrypt_tracks_the_live_database_mtime() {
    use crate::connectors::qq_decrypt_is_current;
    let root = std::env::temp_dir().join(format!("calendar-qq-bind-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let decrypted = root.join("decrypted");
    std::fs::create_dir_all(&decrypted).unwrap();
    let source = root.join("nt_msg.db");
    std::fs::write(&source, b"sqlite-bytes").unwrap();
    std::fs::write(decrypted.join("nt_msg_decrypted.db"), b"plain").unwrap();
    let meta = std::fs::metadata(&source).unwrap();
    let modified = meta
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let canonical = std::fs::canonicalize(&source).unwrap();
    let binding = serde_json::json!({
        "source_path": canonical.to_string_lossy(),
        "source_size": meta.len(),
        "source_modified_secs": modified,
        "account": "1"
    });
    std::fs::write(
        decrypted.join("nt_msg_decrypted.binding.json"),
        binding.to_string(),
    )
    .unwrap();
    assert!(qq_decrypt_is_current(&root));
    let stale = serde_json::json!({
        "source_path": canonical.to_string_lossy(),
        "source_size": meta.len(),
        "source_modified_secs": modified + 10,
        "account": "1"
    });
    std::fs::write(
        decrypted.join("nt_msg_decrypted.binding.json"),
        stale.to_string(),
    )
    .unwrap();
    assert!(!qq_decrypt_is_current(&root));
    std::fs::remove_file(decrypted.join("nt_msg_decrypted.db")).unwrap();
    assert!(!qq_decrypt_is_current(&root));
    let _ = std::fs::remove_dir_all(&root);
}
#[test]
fn stale_qq_decrypt_is_parked_and_restored() {
    use crate::connectors::{park_stale_qq_decrypt, restore_parked_files};
    let root = std::env::temp_dir().join(format!("calendar-qq-park-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let decrypted = root.join("decrypted");
    std::fs::create_dir_all(&decrypted).unwrap();
    let db = decrypted.join("nt_msg_decrypted.db");
    std::fs::write(&db, b"plain").unwrap();
    std::fs::write(format!("{}-wal", db.display()), b"wal").unwrap();
    let parked = park_stale_qq_decrypt(&root).unwrap();
    assert!(!db.exists());
    assert!(std::path::Path::new(&format!("{}.stale", db.display())).is_file());
    std::fs::write(&db, b"partial").unwrap();
    restore_parked_files(&parked);
    assert_eq!(std::fs::read(&db).unwrap(), b"plain");
    assert_eq!(
        std::fs::read(format!("{}-wal", db.display())).unwrap(),
        b"wal"
    );
    assert!(park_stale_qq_decrypt(&root).unwrap().len() == 2);
    let _ = std::fs::remove_dir_all(&root);
}
#[test]
fn missing_codex_executable_uses_the_fallback_file() {
    use crate::accounts::choose_executable;
    let root = std::env::temp_dir().join(format!("calendar-codex-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let missing = root.join("old").join("codex.exe");
    let fallback = root.join("codex.exe");
    std::fs::write(&fallback, b"x").unwrap();
    let absent = root.join("nope.exe");
    assert_eq!(choose_executable(&missing, &fallback), fallback);
    assert_eq!(choose_executable(&fallback, &missing), fallback);
    assert_eq!(choose_executable(&missing, &absent), missing);
    let _ = std::fs::remove_dir_all(&root);
}
#[test]
fn incomplete_refresh_opens_only_the_failed_sources() {
    use crate::ui::{failure_rows, status_view, StatusView};
    assert_eq!(status_view("更新未完成"), Some(StatusView::All));
    assert_eq!(status_view("微信未完成"), Some(StatusView::Wechat));
    assert_eq!(status_view("读取未完成"), Some(StatusView::All));
    assert!(status_view("已更新").is_none());
    assert!(status_view("更新未完成 · 查看来源状态").is_none());
    let mut settings = Settings::defaults();
    settings.groups.push(Group {
        provider: "qq".into(),
        account: "1".into(),
        conversation_id: "9".into(),
        name: "自动化2401".into(),
        executable: std::path::PathBuf::new(),
        profile: std::path::PathBuf::new(),
        sha256: String::new(),
        attachment_roots: vec![],
        enabled: true,
    });
    settings.groups.push(Group {
        provider: "wechat".into(),
        account: "a".into(),
        conversation_id: "b@chatroom".into(),
        name: "自动控制原理".into(),
        executable: std::path::PathBuf::new(),
        profile: std::path::PathBuf::new(),
        sha256: String::new(),
        attachment_roots: vec![],
        enabled: true,
    });
    let statuses = vec![
        (
            "qq:1:9".into(),
            "NeedsSetup".into(),
            "数据库副本已过期".into(),
        ),
        (
            "Codex".into(),
            "NeedsSetup".into(),
            "未找到可用的 Codex CLI".into(),
        ),
        ("openai".into(), "Ok".into(), "已分析".into()),
        (
            "wechat:a:b@chatroom".into(),
            "Failed".into(),
            "微信图片未解码".into(),
        ),
    ];
    let all = failure_rows(&settings, &statuses, StatusView::All);
    assert!(all.iter().any(|row| {
        row.contains("QQ · 自动化2401")
            && row.contains("[待配置]")
            && row.contains("数据库副本已过期")
    }));
    assert!(all.iter().any(|row| row.starts_with("Codex  [待配置]")));
    assert!(all.iter().all(|row| !row.contains("已分析")));
    assert_eq!(failure_rows(&settings, &statuses, StatusView::Qq).len(), 1);
    assert!(failure_rows(&settings, &statuses, StatusView::Wechat)
        .iter()
        .all(|row| row.starts_with("微信 · 自动控制原理")));
    assert!(failure_rows(&settings, &statuses, StatusView::Accounts)
        .iter()
        .all(|row| row.starts_with("Codex")));
    assert!(failure_rows(
        &settings,
        &[("openai".into(), "Ok".into(), "已分析".into())],
        StatusView::All
    )
    .is_empty());
}
#[test]
fn qq_blank_path_binds_only_the_named_account_database() {
    use crate::chat_setup::{bind_qq_database, load, save, Setup};
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("qq-bind-fixture");
    let _ = std::fs::remove_dir_all(&root);
    let db = |account: &str, folder: &str| {
        let path = root
            .join(folder)
            .join("Tencent Files")
            .join(account)
            .join("nt_qq")
            .join("nt_db")
            .join("nt_msg.db");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"not-a-database").unwrap();
        path
    };
    let mine = db("2144267145", "outside-documents");
    let other = db("2576131468", "outside-documents");
    let profile = root.join("profile");
    let group = Group {
        provider: "qq".into(),
        account: "2144267145".into(),
        conversation_id: "10001".into(),
        name: "fixture".into(),
        executable: "qq.exe".into(),
        profile: profile.clone(),
        sha256: String::new(),
        attachment_roots: vec![],
        enabled: true,
    };
    let roots = [root.join("outside-documents").join("Tencent Files")];
    let bound = bind_qq_database(&group, &roots).unwrap();
    assert_eq!(bound, mine);
    assert_eq!(load(&group).unwrap().database, mine.to_string_lossy());
    let mut missing = group.clone();
    missing.account = "000".into();
    missing.profile = root.join("missing-profile");
    let message = bind_qq_database(&missing, &roots).unwrap_err().to_string();
    assert!(message.contains("2576131468"));
    assert!(message.contains("2144267145"));
    assert!(!message.contains("not-a-database"));
    let duplicate = db("2144267145", "second");
    let mut ambiguous = group.clone();
    ambiguous.profile = root.join("ambiguous-profile");
    let both = [roots[0].clone(), root.join("second").join("Tencent Files")];
    assert!(bind_qq_database(&ambiguous, &both)
        .unwrap_err()
        .to_string()
        .contains("多个"));
    assert_ne!(duplicate, other);
    let mut mismatched = group.clone();
    mismatched.profile = root.join("mismatch-profile");
    save(
        &mismatched,
        &Setup {
            database: other.to_string_lossy().into_owned(),
            sqlcipher: String::new(),
            key_script: String::new(),
        },
    )
    .unwrap_err();
    let _ = std::fs::remove_dir_all(&root);
}
#[test]
fn prepare_finds_one_connector_path_and_stops_for_several() {
    use crate::chat_setup::{
        advance_prepare, fill_missing_setup, DiscoverHints, PrepareEvent, PreparePhase, PrepareStep,
    };
    assert!(advance_prepare(PreparePhase::Discover, PrepareEvent::Verified).is_err());
    assert!(advance_prepare(PreparePhase::Verify, PrepareEvent::Listed).is_err());
    assert!(advance_prepare(PreparePhase::Done, PrepareEvent::Listed).is_err());
    assert_eq!(
        advance_prepare(
            PreparePhase::Discover,
            PrepareEvent::Discovered { blocked: true }
        )
        .unwrap(),
        PrepareStep::Halt
    );
    let mut phase = PreparePhase::Discover;
    for event in [
        PrepareEvent::Discovered { blocked: false },
        PrepareEvent::Verified,
        PrepareEvent::Initialized,
        PrepareEvent::Listed,
    ] {
        phase = match advance_prepare(phase, event).unwrap() {
            PrepareStep::Run(next) => next,
            PrepareStep::Halt => panic!("blocked prepare continued"),
        };
    }
    assert_eq!(phase, PreparePhase::Done);
    let mut settings = Settings::defaults();
    assert_eq!(settings.tool_search_depth, 4);
    assert_eq!(settings.tool_search_dirs, 4000);
    assert_eq!(settings.qq_prepare_seconds, 600);
    settings.tool_search_depth = 0;
    assert!(settings.validate().is_err());
    settings.tool_search_depth = 4;
    settings.tool_search_dirs = 50;
    assert!(settings.validate().is_err());
    settings.tool_search_dirs = 4000;
    settings.qq_prepare_seconds = 10;
    assert!(settings.validate().is_err());

    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("setup-discovery-fixture");
    let _ = std::fs::remove_dir_all(&root);
    let secret = b"calendar-secret-token";
    let write = |path: &std::path::Path, bytes: &[u8]| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    let group = |profile: &str, provider: &str, account: &str| Group {
        provider: provider.into(),
        account: account.into(),
        conversation_id: if provider == "qq" {
            "0".into()
        } else {
            "account@chatroom".into()
        },
        name: account.into(),
        executable: root.join("cli.exe"),
        profile: root.join(profile),
        sha256: String::new(),
        attachment_roots: vec![],
        enabled: false,
    };
    let mine = {
        let path = root
            .join("one")
            .join("Tencent Files")
            .join("2144267145")
            .join("nt_qq")
            .join("nt_db")
            .join("nt_msg.db");
        write(&path, b"not-a-database-secret");
        path
    };
    let qq_root = root.join("one").join("Tencent Files");
    let hints = |tools: &std::path::Path, depth: usize, max_dirs: usize| DiscoverHints {
        qq_roots: vec![qq_root.clone()],
        tool_roots: vec![tools.to_path_buf()],
        depth,
        max_dirs,
        ..DiscoverHints::default()
    };
    let tools = root.join("tools");
    let sqlcipher = tools.join("voile").join("sqlcipher.exe");
    let key_script = tools.join("qq-win-db-key").join("windows_ntqq_get_key.ps1");
    write(&sqlcipher, secret);
    write(&key_script, b"echo fixture");
    write(
        &tools.join("node_modules").join("sqlcipher.exe"),
        b"decoy-secret",
    );
    write(&tools.join("sqlcipher.exe.txt"), b"not-the-tool");
    std::fs::create_dir_all(tools.join("sqlcipher.exe")).unwrap();
    let qq = group("qq-unique", "qq", "2144267145");
    let unique = fill_missing_setup(&qq, &hints(&tools, 4, 100)).unwrap();
    assert!(!unique.blocked());
    assert!(unique.summary().contains("已找到sqlcipher.exe"));
    assert!(unique.summary().contains("已找到密钥脚本"));
    assert!(!unique.summary().contains("calendar-secret-token"));
    assert!(!unique.summary().contains("decoy-secret"));
    let loaded = crate::chat_setup::load(&qq).unwrap();
    assert_eq!(loaded.sqlcipher, sqlcipher.to_string_lossy());
    assert_eq!(loaded.key_script, key_script.to_string_lossy());
    assert!(!std::fs::read_to_string(qq.profile.join("config.toml"))
        .unwrap()
        .contains("calendar-secret-token"));

    let ambiguous = group("qq-ambiguous", "qq", "2144267145");
    let second = tools.join("other").join("SQLCIPHER.EXE");
    write(&second, b"other-copy");
    let several = fill_missing_setup(&ambiguous, &hints(&tools, 4, 100)).unwrap();
    assert!(several.blocked());
    assert!(several.summary().contains("多个sqlcipher.exe"));
    assert!(!several.summary().contains("other-copy"));
    let partial = crate::chat_setup::load(&ambiguous).unwrap();
    assert!(partial.sqlcipher.is_empty());
    assert_eq!(partial.key_script, key_script.to_string_lossy());

    let kept = group("qq-kept", "qq", "2144267145");
    crate::chat_setup::save(
        &kept,
        &crate::chat_setup::Setup {
            database: String::new(),
            sqlcipher: sqlcipher.to_string_lossy().into_owned(),
            key_script: String::new(),
        },
    )
    .unwrap();
    let kept_report = fill_missing_setup(&kept, &hints(&tools, 4, 100)).unwrap();
    assert!(kept_report.summary().contains("已找到密钥脚本"));
    assert!(!kept_report.summary().contains("已找到sqlcipher.exe"));
    assert_eq!(
        crate::chat_setup::load(&kept).unwrap().sqlcipher,
        sqlcipher.to_string_lossy()
    );

    let replaced = group("qq-replaced", "qq", "2144267145");
    crate::chat_setup::save(
        &replaced,
        &crate::chat_setup::Setup {
            database: String::new(),
            sqlcipher: tools.join("missing.exe").to_string_lossy().into_owned(),
            key_script: key_script.to_string_lossy().into_owned(),
        },
    )
    .unwrap();
    let only = tools.join("only-sql");
    let only_sql = only.join("sqlcipher.exe");
    write(&only_sql, b"replacement");
    let replaced_report = fill_missing_setup(&replaced, &hints(&only, 2, 100)).unwrap();
    assert!(!replaced_report.blocked());
    assert_eq!(
        crate::chat_setup::load(&replaced).unwrap().sqlcipher,
        only_sql.to_string_lossy()
    );

    let shallow = group("qq-depth", "qq", "2144267145");
    let nested = root.join("nested").join("inner").join("sqlcipher.exe");
    write(&nested, b"deep");
    write(
        &root.join("nested").join("windows_ntqq_get_key.ps1"),
        b"script",
    );
    let missed = fill_missing_setup(&shallow, &hints(&root.join("nested"), 0, 100)).unwrap();
    assert!(missed.blocked());
    assert!(missed.summary().contains("未找到sqlcipher.exe"));
    let seen = fill_missing_setup(&shallow, &hints(&root.join("nested"), 2, 100)).unwrap();
    assert!(!seen.blocked(), "{}", seen.summary());
    let capped = group("qq-cap", "qq", "2144267145");
    let cap = fill_missing_setup(&capped, &hints(&root.join("nested"), 2, 1)).unwrap();
    assert!(cap.blocked());
    assert!(cap.summary().contains("目录上限"));

    write(&only.join("windows_ntqq_get_key.ps1"), b"echo fixture");
    let bound = group("qq-db", "qq", "2144267145");
    let mut db_hints = hints(&only, 2, 100);
    let bound_report = fill_missing_setup(&bound, &db_hints).unwrap();
    assert!(!bound_report.blocked(), "{}", bound_report.summary());
    assert_eq!(
        crate::chat_setup::load(&bound).unwrap().database,
        mine.to_string_lossy()
    );
    assert!(!bound_report.summary().contains("not-a-database-secret"));
    let other = {
        let path = root
            .join("two")
            .join("Tencent Files")
            .join("2144267145")
            .join("nt_qq")
            .join("nt_db")
            .join("nt_msg.db");
        write(&path, b"not-a-database-secret");
        path
    };
    let both = group("qq-two-db", "qq", "2144267145");
    db_hints
        .qq_roots
        .push(root.join("two").join("Tencent Files"));
    let two = fill_missing_setup(&both, &db_hints).unwrap();
    assert!(two.summary().contains("多个nt_msg.db"));
    assert!(crate::chat_setup::load(&both).unwrap().database.is_empty());
    let preset = group("qq-preset-db", "qq", "2144267145");
    crate::chat_setup::save(
        &preset,
        &crate::chat_setup::Setup {
            database: mine.to_string_lossy().into_owned(),
            sqlcipher: only_sql.to_string_lossy().into_owned(),
            key_script: key_script.to_string_lossy().into_owned(),
        },
    )
    .unwrap();
    let preset_report = fill_missing_setup(&preset, &db_hints).unwrap();
    assert!(!preset_report.blocked(), "{}", preset_report.summary());
    assert_eq!(
        crate::chat_setup::load(&preset).unwrap().database,
        mine.to_string_lossy()
    );
    assert_ne!(mine, other);

    let storage = root.join("xwechat_files").join("wxid_a").join("db_storage");
    std::fs::create_dir_all(&storage).unwrap();
    std::fs::create_dir_all(root.join("xwechat_files").join("wxid_b").join("db_storage")).unwrap();
    let wechat = group("wx-one", "wechat", "wxid_a");
    let mut wechat_hints = DiscoverHints {
        wechat_roots: vec![root.join("xwechat_files")],
        max_dirs: 100,
        depth: 4,
        ..DiscoverHints::default()
    };
    let wechat_report = fill_missing_setup(&wechat, &wechat_hints).unwrap();
    assert!(!wechat_report.blocked(), "{}", wechat_report.summary());
    assert_eq!(
        crate::chat_setup::load(&wechat).unwrap().database,
        storage.to_string_lossy()
    );
    let missing_wechat = group("wx-missing", "wechat", "wxid_missing");
    let missing_report = fill_missing_setup(&missing_wechat, &wechat_hints).unwrap();
    assert!(!missing_report.blocked());
    assert!(missing_report.summary().contains("未找到db_storage"));
    let second_storage = root.join("other-wechat").join("wxid_a").join("db_storage");
    std::fs::create_dir_all(&second_storage).unwrap();
    wechat_hints.wechat_roots.push(root.join("other-wechat"));
    let many_wechat = group("wx-many", "wechat", "wxid_a");
    let many_report = fill_missing_setup(&many_wechat, &wechat_hints).unwrap();
    assert!(many_report.blocked());
    assert!(many_report.summary().contains("多个db_storage"));
    assert!(crate::chat_setup::load(&many_wechat)
        .unwrap()
        .database
        .is_empty());
    let _ = std::fs::remove_dir_all(&root);
}
#[test]
fn completion_orders_open_items_before_finished_ones_by_deadline() {
    let mut open_late = event("", "");
    open_late.id = "late".into();
    open_late.deadline = moment("2026-11-20");
    open_late.title = "晚".into();
    let mut open_early = event("", "");
    open_early.id = "early".into();
    open_early.deadline = moment("2026-11-01");
    open_early.title = "早".into();
    let mut open_missing = event("", "");
    open_missing.id = "missing".into();
    open_missing.title = "缺".into();
    let mut done_early = event("", "");
    done_early.id = "done".into();
    done_early.status = "completed".into();
    done_early.deadline = moment("2026-10-01");
    done_early.title = "完成".into();
    let mut rows = [done_early, open_missing, open_late, open_early];
    rows.sort_by_key(Event::completion_rank);
    assert_eq!(
        rows.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        ["early", "late", "missing", "done"]
    );
}
#[test]
fn completion_columns_split_status_and_keep_deadline_order() {
    let mut open_late = event("", "");
    open_late.id = "late".into();
    open_late.deadline = moment("2026-11-20");
    open_late.title = "a".into();
    let mut open_early = event("", "");
    open_early.id = "early".into();
    open_early.deadline = moment("2026-11-01");
    open_early.title = "z".into();
    let mut open_missing = event("", "");
    open_missing.id = "missing".into();
    open_missing.title = "缺".into();
    let mut cancelled = event("", "");
    cancelled.id = "cancelled".into();
    cancelled.status = "cancelled".into();
    cancelled.deadline = moment("2026-10-15");
    cancelled.title = "取消".into();
    let mut review = event("", "");
    review.id = "review".into();
    review.status = "review".into();
    review.title = "待确认".into();
    let mut done_late = event("", "");
    done_late.id = "done-late".into();
    done_late.status = "completed".into();
    done_late.deadline = moment("2026-09-01");
    done_late.title = "a".into();
    let mut done_early = event("", "");
    done_early.id = "done-early".into();
    done_early.status = "completed".into();
    done_early.deadline = moment("2026-08-01");
    done_early.title = "z".into();
    let mut done_missing = event("", "");
    done_missing.id = "done-missing".into();
    done_missing.status = "completed".into();
    done_missing.title = "完成缺".into();
    let mut release_new = event("2026-11-15 10:00", "");
    release_new.id = "release-new".into();
    release_new.category = Category::ModelRelease;
    release_new.status = "completed".into();
    release_new.title = "新模型".into();
    let mut release_old = event("2026-11-01", "");
    release_old.id = "release-old".into();
    release_old.category = Category::ModelRelease;
    release_old.title = "旧模型".into();
    let mut release_undated = event("", "");
    release_undated.id = "release-undated".into();
    release_undated.category = Category::ModelRelease;
    release_undated.status = "review".into();
    release_undated.title = "日期不明".into();
    let mut release_same = event("2026-11-15 10:00", "");
    release_same.id = "release-same".into();
    release_same.category = Category::ModelRelease;
    release_same.title = "同期模型".into();
    let mut token = event("", "");
    token.id = "token".into();
    token.category = Category::TokenGiveaway;
    token.deadline = moment("2026-11-02");
    token.title = "额度".into();
    let mut claimed = event("", "");
    claimed.id = "claimed".into();
    claimed.category = Category::TokenGiveaway;
    claimed.status = "completed".into();
    claimed.deadline = moment("2026-08-15");
    claimed.title = "已领".into();
    let mut quota = event("2026-11-03", "2026-11-03");
    quota.id = "quota".into();
    quota.category = Category::QuotaReset;
    quota.title = "重置".into();
    let mut peer_open = event("", "");
    peer_open.id = "peer-open".into();
    peer_open.category = Category::PeerReview;
    peer_open.deadline = moment("2026-11-20");
    peer_open.title = "互评甲".into();
    let mut peer_done = event("", "");
    peer_done.id = "peer-done".into();
    peer_done.category = Category::PeerReview;
    peer_done.status = "completed".into();
    peer_done.deadline = moment("2026-11-06");
    peer_done.title = "互评乙".into();
    let rows = [
        done_late,
        open_missing,
        open_late,
        cancelled,
        done_missing,
        review,
        done_early,
        open_early,
        release_new,
        release_old,
        release_undated,
        release_same,
        token,
        claimed,
        quota,
        peer_open,
        peer_done,
    ];
    assert!(schedule_column(&[], ScheduleColumn::Open).is_empty());
    assert!(schedule_column(&[], ScheduleColumn::Agenda).is_empty());
    assert!(schedule_column(&[], ScheduleColumn::Done).is_empty());
    assert!(schedule_column(&[], ScheduleColumn::Hot).is_empty());
    assert_eq!(
        schedule_column(&rows, ScheduleColumn::Open)
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["cancelled", "early", "token", "quota", "late"]
    );
    assert_eq!(
        schedule_column(&rows, ScheduleColumn::Agenda)
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["review", "missing"]
    );
    assert_eq!(
        schedule_column(&rows, ScheduleColumn::Done)
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["done-early", "claimed", "done-late", "done-missing"]
    );
    assert_eq!(
        schedule_column(&rows, ScheduleColumn::Hot)
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        [
            "release-same",
            "release-new",
            "release-old",
            "release-undated"
        ]
    );
    let open = schedule_column(&rows, ScheduleColumn::Open);
    let agenda = schedule_column(&rows, ScheduleColumn::Agenda);
    let done = schedule_column(&rows, ScheduleColumn::Done);
    let hot = schedule_column(&rows, ScheduleColumn::Hot);
    assert!(open.iter().all(|event| event.tracks_completion()
        && event.has_deadline()
        && event.status != "completed"));
    assert!(agenda.iter().all(|event| {
        event.tracks_completion() && !event.has_deadline() && event.status != "completed"
    }));
    assert!(done
        .iter()
        .all(|event| event.tracks_completion() && event.status == "completed"));
    assert!(hot.iter().all(Event::is_hotspot));
    assert_eq!(
        open.len() + agenda.len() + done.len() + hot.len() + 2,
        rows.len()
    );
    assert!(hot.iter().any(|event| event.status == "completed"));
    assert!(hot.iter().any(|event| event.status == "review"));
    assert!(!open
        .iter()
        .any(|event| event.category == Category::ModelRelease));
    assert!(!done
        .iter()
        .any(|event| event.category == Category::ModelRelease));
    for column in [
        ScheduleColumn::Open,
        ScheduleColumn::Agenda,
        ScheduleColumn::Done,
        ScheduleColumn::Hot,
    ] {
        let view = schedule_view(&rows, column);
        let column_ids: Vec<_> = schedule_column(&rows, column)
            .iter()
            .map(|event| event.id.clone())
            .collect();
        assert!(column_ids
            .iter()
            .all(|id| id != "peer-open" && id != "peer-done"));
        assert_eq!(
            view.iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>(),
            column_ids.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert!(view
            .iter()
            .all(|event| event.category != Category::PeerReview));
    }
}
#[test]
fn open_column_orders_by_deadline_then_start_then_end() {
    let mut later = event("2026-11-19 16:10", "2026-11-19 18:00");
    later.id = "later".into();
    later.category = Category::Course;
    later.title = "A".into();
    let mut earlier = event("2026-11-19 14:00", "2026-11-19 15:50");
    earlier.id = "earlier".into();
    earlier.category = Category::Course;
    earlier.title = "B".into();
    let mut due = event("2026-11-01", "2026-11-30");
    due.id = "due".into();
    due.deadline = moment("2026-11-19 15:00");
    due.title = "C".into();
    let mut morning_end = event("", "2026-11-19 09:00");
    morning_end.id = "end-only".into();
    morning_end.title = "F".into();
    let mut undated = event("", "");
    undated.id = "undated".into();
    undated.title = "0".into();
    let mut date_only = event("", "");
    date_only.id = "date-only".into();
    date_only.deadline = moment("2026-11-19");
    date_only.title = "日".into();
    let mut long_class = event("2026-11-20 14:00", "2026-11-20 18:00");
    long_class.id = "long".into();
    long_class.category = Category::Course;
    long_class.title = "Z".into();
    let mut short_class = event("2026-11-20 15:00", "2026-11-20 15:30");
    short_class.id = "short".into();
    short_class.category = Category::Course;
    short_class.title = "Y".into();
    let mut contest = event("2026-05-09", "2026-08-07");
    contest.id = "contest".into();
    contest.deadline = moment("2026-07-24");
    contest.title = "D".into();
    let mut june = event("", "");
    june.id = "june".into();
    june.deadline = moment("2026-06-01");
    june.title = "E".into();
    let mut done_course = event("2026-11-19 08:00", "2026-11-19 09:50");
    done_course.id = "done-course".into();
    done_course.category = Category::Course;
    done_course.status = "completed".into();
    done_course.title = "课".into();
    let mut done_due = event("", "");
    done_due.id = "done-due".into();
    done_due.status = "completed".into();
    done_due.deadline = moment("2026-11-19 23:00");
    done_due.title = "完".into();
    let mut peer = event("2026-11-19 08:00", "2026-11-19 09:00");
    peer.id = "peer".into();
    peer.category = Category::PeerReview;
    peer.deadline = moment("2026-11-19 08:30");
    peer.title = "互评".into();
    let zone = chrono_tz::Asia::Shanghai;
    assert!(due.time_bar_label(None, zone).starts_with("截止"));
    assert!(due.time_bar_label(None, zone).contains("15:00"));
    assert!(!due.time_bar_label(None, zone).contains("2026-11-30"));
    assert!(earlier.time_bar_label(None, zone).contains("开始-结束"));
    assert!(!earlier.time_bar_label(None, zone).contains("截止"));
    assert_eq!(undated.time_bar_label(None, zone), "时间未注明");
    let rows = [
        later,
        earlier,
        due,
        morning_end,
        undated,
        date_only,
        long_class,
        short_class,
        contest,
        june,
        done_course,
        done_due,
        peer,
    ];
    assert_eq!(
        schedule_column(&rows, ScheduleColumn::Open)
            .iter()
            .map(|event| event.id.as_str())
            .collect::<Vec<_>>(),
        ["june", "contest", "date-only", "due"]
    );
    assert_eq!(
        schedule_column(&rows, ScheduleColumn::Agenda)
            .iter()
            .map(|event| event.id.as_str())
            .collect::<Vec<_>>(),
        ["end-only", "earlier", "later", "long", "short", "undated"]
    );
    assert_eq!(
        schedule_column(&rows, ScheduleColumn::Done)
            .iter()
            .map(|event| event.id.as_str())
            .collect::<Vec<_>>(),
        ["done-due", "done-course"]
    );
}
#[test]
fn beijing_clock_keeps_seconds_on_an_exact_minute() {
    let zone = chrono_tz::Asia::Shanghai;
    let stamp = zone.with_ymd_and_hms(2026, 11, 17, 8, 5, 9).unwrap();
    assert_eq!(beijing_clock(stamp), "08:05:09");
    assert_eq!(beijing_date_label(stamp), "北京时间  ·  11月17日");
    let on_minute = zone.with_ymd_and_hms(2026, 11, 17, 8, 5, 0).unwrap();
    assert_eq!(beijing_clock(on_minute), "08:05:00");
}
#[test]
fn hotspot_page_is_https_without_credentials() {
    let mut release = event("", "");
    release.category = Category::ModelRelease;
    release.source_url = "https://docs.x.ai/docs/release-notes".into();
    assert_eq!(
        release.page_url(),
        Some("https://docs.x.ai/docs/release-notes")
    );
    for blocked in [
        "http://docs.x.ai/docs/release-notes",
        "https://user:secret@docs.x.ai/docs",
        "https://:secret@docs.x.ai/docs",
        "javascript:alert(1)",
        "chrome://settings",
        "",
    ] {
        release.source_url = blocked.into();
        assert_eq!(release.page_url(), None, "{blocked}");
    }
    release.source_url = "https://www.anthropic.com/news/claude".into();
    release.category = Category::Internship;
    assert_eq!(release.page_url(), None);
}
fn mooc_deadline(title: &str, category: Category, deadline: &str) -> Event {
    let mut event = mooc_event(title, category);
    event.deadline = Some(Moment {
        value: deadline.into(),
        date_only: false,
    });
    event
}
fn mooc_event(title: &str, category: Category) -> Event {
    let mut event = event("", "");
    event.title = title.into();
    event.category = category;
    event.source_ids = vec!["mooc:course:1".into()];
    event
}
#[test]
fn one_mooc_task_is_stored_once_across_clock_spellings() {
    use crate::connectors::{collapse_mooc_batch, settle_mooc_duplicates, stable_mooc_id};
    let mut fresh = vec![
        mooc_deadline(
            "示例课程 MOOC 第1周作业",
            Category::MoocAssignment,
            "2026-10-04T22:00:00+00:00",
        ),
        mooc_deadline(
            "第1周作业",
            Category::MoocAssignment,
            "2026-10-05T06:00:00+08:00",
        ),
        mooc_deadline(
            "第10周作业",
            Category::MoocAssignment,
            "2026-12-06T22:00:00Z",
        ),
        mooc_deadline(
            "第1周作业互评",
            Category::PeerReview,
            "2026-10-08T22:00:00Z",
        ),
    ];
    fresh[0].id = "extracted:old-a".into();
    fresh[1].id = "extracted:old-b".into();
    fresh[2].id = "extracted:week-10".into();
    fresh[3].id = "extracted:review".into();
    let mut review = mooc_event("示例课程 MOOC 第1周作业互评", Category::PeerReview);
    review.id = "extracted:review-window".into();
    review.start = Some(Moment {
        value: "2026-10-04T22:00:00Z".into(),
        date_only: false,
    });
    review.end = Some(Moment {
        value: "2026-10-08T22:00:00Z".into(),
        date_only: false,
    });
    review.deadline = Some(Moment {
        value: "2026-10-08T22:00:00+00:00".into(),
        date_only: false,
    });
    let mut review_again = review.clone();
    review_again.id = "extracted:review-again".into();
    review_again.deadline = None;
    fresh.push(review);
    fresh.push(review_again);
    let mut same_title = fresh[0].clone();
    same_title.id = "extracted:old-c".into();
    same_title.deadline = Some(Moment {
        value: "2026-10-04T22:00:00Z".into(),
        date_only: false,
    });
    fresh.push(same_title);
    let mut other_course = mooc_deadline(
        "第1周作业",
        Category::MoocAssignment,
        "2026-10-04T22:00:00Z",
    );
    other_course.source_ids = vec!["mooc:other:1".into()];
    other_course.id = "extracted:other".into();
    fresh.push(other_course);
    let mut later = mooc_deadline(
        "第1周作业",
        Category::MoocAssignment,
        "2026-11-01T22:00:00Z",
    );
    later.id = "extracted:later".into();
    fresh.push(later);
    let mut quiz = mooc_deadline("第1周作业", Category::MoocQuiz, "2026-10-04T22:00:00Z");
    quiz.id = "extracted:quiz".into();
    fresh.push(quiz);
    let mut day = mooc_event("第1周作业", Category::MoocAssignment);
    day.id = "extracted:day".into();
    day.deadline = Some(Moment {
        value: "2026-10-04".into(),
        date_only: true,
    });
    fresh.push(day);
    collapse_mooc_batch(&mut fresh);
    assert_eq!(
        fresh.len(),
        7,
        "{:?}",
        fresh.iter().map(|event| &event.title).collect::<Vec<_>>()
    );
    let ids: Vec<_> = fresh.iter().map(|event| event.id.clone()).collect();
    collapse_mooc_batch(&mut fresh);
    assert_eq!(
        fresh
            .iter()
            .map(|event| event.id.clone())
            .collect::<Vec<_>>(),
        ids
    );
    assert!(fresh.iter().any(|event| event.title.contains("第10周作业")));
    assert_eq!(
        fresh
            .iter()
            .filter(|event| event.category == Category::PeerReview)
            .count(),
        1
    );
    assert!(fresh
        .iter()
        .any(|event| event.source_ids == vec!["mooc:other:1".to_string()]));
    assert!(fresh
        .iter()
        .any(|event| event.category == Category::MoocQuiz));
    assert!(fresh.iter().any(|event| {
        event
            .deadline
            .as_ref()
            .is_some_and(|moment| moment.value.contains("2026-11-01"))
    }));
    assert!(fresh.iter().any(|event| {
        event
            .deadline
            .as_ref()
            .is_some_and(|moment| moment.date_only)
    }));
    let week = fresh
        .iter()
        .find(|event| {
            event.category == Category::MoocAssignment
                && event.source_ids == ["mooc:course:1".to_string()]
                && event
                    .deadline
                    .as_ref()
                    .is_some_and(|moment| !moment.date_only && moment.value.contains("2026-10-04"))
        })
        .unwrap();
    assert_eq!(week.id, stable_mooc_id(week));
    assert_eq!(
        stable_mooc_id(&mooc_deadline(
            "第1周作业",
            Category::MoocAssignment,
            "2026-10-04T22:00:00Z"
        )),
        week.id
    );
    let mut stored = vec![
        mooc_deadline(
            "第2周作业",
            Category::MoocAssignment,
            "2026-10-11T22:00:00Z",
        ),
        mooc_deadline(
            "示例课程 MOOC 第2周作业",
            Category::MoocAssignment,
            "2026-10-11T22:00:00+00:00",
        ),
        mooc_deadline(
            "第3周作业",
            Category::MoocAssignment,
            "2026-10-18T22:00:00Z",
        ),
    ];
    stored[0].id = "extracted:short".into();
    stored[0].status = "completed".into();
    stored[1].id = stable_mooc_id(&stored[1]);
    stored[2].id = "extracted:week-3".into();
    stored[2].status = "completed".into();
    let mut manual = mooc_deadline(
        "第3周作业",
        Category::MoocAssignment,
        "2026-10-18T22:00:00Z",
    );
    manual.id = "kept-by-hand".into();
    manual.manually_edited = true;
    stored.push(manual);
    settle_mooc_duplicates(&mut stored);
    assert_eq!(stored[0].status, "dismissed");
    assert_eq!(stored[1].status, "completed");
    assert_eq!(stored[2].status, "dismissed");
    assert_eq!(stored[3].status, "active");
    assert!(stored[3].manually_edited);
}
#[test]
fn a_completed_mooc_duplicate_is_hidden_even_after_a_hand_mark() {
    let db = store();
    let mut quiz_long = mooc_deadline(
        "示例课程 MOOC 第3章测试",
        Category::MoocQuiz,
        "2026-12-13T22:00:00+00:00",
    );
    quiz_long.id = "extracted:quiz-a".into();
    quiz_long.status = "completed".into();
    quiz_long.notes = "较长".into();
    db.save_event(&quiz_long).unwrap();
    let mut quiz_z = quiz_long.clone();
    quiz_z.id = "extracted:quiz-b".into();
    quiz_z.notes.clear();
    quiz_z.deadline = Some(Moment {
        value: "2026-12-13T22:00:00Z".into(),
        date_only: false,
    });
    db.save_event(&quiz_z).unwrap();
    let mut quiz_short =
        mooc_deadline("第3章测试", Category::MoocQuiz, "2026-12-14T06:00:00+08:00");
    quiz_short.id = "extracted:quiz-c".into();
    quiz_short.status = "completed".into();
    db.save_event(&quiz_short).unwrap();
    let mut kept = mooc_deadline(
        "示例课程 MOOC 第11周作业",
        Category::MoocAssignment,
        "2026-12-13T22:00:00+00:00",
    );
    kept.id = "extracted:week-a".into();
    kept.status = "completed".into();
    kept.manually_edited = true;
    kept.notes = "保留说明".into();
    db.save_event(&kept).unwrap();
    let mut marked = kept.clone();
    marked.id = "extracted:week-b".into();
    marked.notes.clear();
    marked.deadline = Some(Moment {
        value: "2026-12-13T22:00:00Z".into(),
        date_only: false,
    });
    db.save_event(&marked).unwrap();
    let mut short = mooc_deadline(
        "第11周作业",
        Category::MoocAssignment,
        "2026-12-14T06:00:00+08:00",
    );
    short.id = "extracted:week-c".into();
    short.status = "completed".into();
    db.save_event(&short).unwrap();
    let mut other = mooc_deadline(
        "第11周作业",
        Category::MoocAssignment,
        "2026-12-13T22:00:00Z",
    );
    other.id = "extracted:other-week".into();
    other.status = "completed".into();
    other.source_ids = vec!["mooc:other:1".into()];
    db.save_event(&other).unwrap();
    crate::sync::settle_stored_mooc(&db).unwrap();
    let mut visible: Vec<_> = db
        .events()
        .unwrap()
        .into_iter()
        .filter(|event| event.status != "dismissed")
        .map(|event| event.id)
        .collect();
    visible.sort();
    assert_eq!(
        visible,
        vec![
            "extracted:other-week".to_string(),
            "extracted:quiz-a".to_string(),
            "extracted:week-a".to_string(),
        ]
    );
    let stored = db.events().unwrap();
    assert!(stored
        .iter()
        .find(|event| event.id == "extracted:week-a")
        .is_some_and(|event| event.manually_edited && event.status == "completed"));
    assert!(stored
        .iter()
        .find(|event| event.id == "extracted:week-b")
        .is_some_and(|event| event.status == "dismissed" && event.manually_edited));
}
#[test]
fn one_mooc_attempt_completes_only_the_matching_assessment() {
    use crate::connectors::{apply_mooc_completion, attempts_for_event};
    let chapter = r#"[{"title":"综合测验","pathTitle":"第四章 综合测验","attempts":{"usedTryCount":1,"tryCount":3}},{"title":"综合测验","pathTitle":"第三章 综合测验","attempts":{"usedTryCount":0}}]

第四章 综合测验
已作答1次
第三章 综合测验
未作答"#;
    assert_eq!(attempts_for_event("第四章综合测验", chapter), Some(1));
    let untouched = r#"[{"title":"综合测验","pathTitle":"第四章 综合测验","attempts":{"tryCount":3}},{"title":"综合测验","pathTitle":"第三章 综合测验","attempts":{"usedTryCount":5}}]

第四章 综合测验
可作答 3 次
第三章 综合测验
已作答5次"#;
    assert_eq!(attempts_for_event("第四章综合测验", untouched), None);
    let earlier_attempt = r#"[{"title":"综合测验","pathTitle":"第四章 综合测验","attempts":{"usedTryCount":0}},{"title":"综合测验","pathTitle":"第三章 综合测验","attempts":{"usedTryCount":5}}]

第四章 综合测验
未作答"#;
    assert_eq!(
        attempts_for_event("第四章综合测验", earlier_attempt),
        Some(0)
    );
    assert_eq!(
        attempts_for_event("第四章综合测验", "第四章综合测验\n未作答\n可作答 3 次"),
        Some(0)
    );
    assert_eq!(
        attempts_for_event("第四章综合测验", "第四章综合测验\n已作答"),
        Some(1)
    );
    assert_eq!(
        attempts_for_event(
            "第四章综合测验",
            "[{\"title\":\"综合测验\",\"pathTitle\":\"第四章 综合测验\",\"attempts\":{\"usedTryCount\":0}}]\n\n第四章 综合测验\n已提交"
        ),
        Some(1)
    );
    let mut events = vec![
        mooc_event("第四章综合测验", Category::MoocQuiz),
        mooc_event("其他作业", Category::LabReport),
    ];
    events[1].category = Category::LabReport;
    events[1].source_ids = vec!["mooc:course:1".into()];
    let mut manual = mooc_event("第四章综合测验", Category::MoocQuiz);
    manual.id = "manual".into();
    manual.manually_edited = true;
    events.push(manual);
    let source = item("mooc:course:1", chapter);
    apply_mooc_completion(&mut events, std::slice::from_ref(&source));
    assert_eq!(events[0].status, "completed");
    assert!(!events[0].uncertain);
    assert_eq!(events[1].status, "active");
    assert_eq!(events[2].status, "active");
    let mut review = mooc_event("第四章综合测验", Category::Exam);
    review.status = "review".into();
    review.uncertain = true;
    apply_mooc_completion(
        std::slice::from_mut(&mut review),
        std::slice::from_ref(&source),
    );
    assert_eq!(review.status, "completed");
    assert!(!review.uncertain);
    let zero = item("mooc:course:1", "第四章综合测验\n尚未作答");
    let mut open = mooc_event("第四章综合测验", Category::PeerReview);
    apply_mooc_completion(std::slice::from_mut(&mut open), std::slice::from_ref(&zero));
    assert_eq!(open.status, "active");
    let mut submitted_review = mooc_event("第四章综合测验", Category::PeerReview);
    apply_mooc_completion(
        std::slice::from_mut(&mut submitted_review),
        std::slice::from_ref(&source),
    );
    assert_eq!(submitted_review.status, "active");
    let mut stored_review = mooc_event("第四章综合测验", Category::PeerReview);
    stored_review.status = "completed".into();
    apply_mooc_completion(
        std::slice::from_mut(&mut stored_review),
        std::slice::from_ref(&source),
    );
    assert_eq!(stored_review.status, "active");
    let mut manual_review = mooc_event("第四章综合测验", Category::PeerReview);
    manual_review.status = "completed".into();
    manual_review.manually_edited = true;
    apply_mooc_completion(
        std::slice::from_mut(&mut manual_review),
        std::slice::from_ref(&source),
    );
    assert_eq!(manual_review.status, "completed");
}
#[test]
fn generated_completion_does_not_override_a_manual_event() {
    let db = store();
    let mut event = mooc_event("第四章综合测验", Category::MoocQuiz);
    event.manually_edited = true;
    db.save_event(&event).unwrap();
    event.manually_edited = false;
    event.status = "completed".into();
    assert!(!db.save_generated(&event).unwrap());
    assert_eq!(db.events().unwrap()[0].status, "active");
    event.manually_edited = false;
    event.status = "active".into();
    db.save_event(&event).unwrap();
    event.status = "completed".into();
    assert!(db.save_generated(&event).unwrap());
    assert_eq!(db.events().unwrap()[0].status, "completed");
}
#[test]
fn bundled_connector_update_keeps_the_account_profile() {
    use crate::chat_setup::{
        account_binding, bundled_connector, retain_verified_connectors_with, AccountBinding,
    };
    use std::path::Path;
    assert_eq!(
        bundled_connector(Path::new("E:/app"), "qq").unwrap(),
        Path::new("E:/app/connectors/qq.exe")
    );
    assert_eq!(
        bundled_connector(Path::new("E:/app"), "wechat").unwrap(),
        Path::new("E:/app/connectors/wx.exe")
    );
    assert!(bundled_connector(Path::new("E:/app"), "other").is_none());

    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("retain-login-fixture");
    let _ = std::fs::remove_dir_all(&root);
    let install = root.join("install");
    let bundled = install.join("connectors").join("wx.exe");
    std::fs::create_dir_all(bundled.parent().unwrap()).unwrap();
    std::fs::write(&bundled, b"connector-v2").unwrap();
    let profile = root.join("data").join("profiles").join("wechat-account");
    std::fs::create_dir_all(&profile).unwrap();
    let keys = profile.join("all_keys.json");
    std::fs::write(&keys, b"login-secret").unwrap();
    let group = Group {
        provider: "wechat".into(),
        account: "account".into(),
        conversation_id: "课程群".into(),
        name: "课程群".into(),
        executable: bundled.clone(),
        profile: profile.clone(),
        sha256: hash(b"connector-v1"),
        attachment_roots: vec![],
        enabled: true,
    };
    assert_eq!(
        account_binding(&group, Some(&bundled), Some(&hash(b"connector-v1"))),
        AccountBinding::Keep
    );
    assert_eq!(
        account_binding(
            &group,
            Some(&bundled),
            Some(&hash(b"connector-v1").to_uppercase())
        ),
        AccountBinding::Keep
    );
    assert_eq!(
        account_binding(&group, Some(&bundled), Some("replaced")),
        AccountBinding::Adopt(bundled.clone())
    );
    let slash = Path::new("E:/Calendar/connectors/wx.exe");
    let back = Path::new("E:\\Calendar\\connectors\\wx.exe");
    let mut slashed = group.clone();
    slashed.executable = slash.into();
    assert_eq!(
        account_binding(&slashed, Some(back), Some("replaced")),
        AccountBinding::Adopt(back.into())
    );
    let mut custom = group.clone();
    custom.executable = root.join("custom").join("wx.exe");
    custom.sha256 = hash(b"custom-v1");
    assert_eq!(
        account_binding(&custom, Some(&bundled), Some(&hash(b"custom-v1"))),
        AccountBinding::Keep
    );
    assert_eq!(
        account_binding(&custom, Some(&bundled), Some("replaced")),
        AccountBinding::Keep
    );
    assert_eq!(
        account_binding(&custom, Some(&bundled), None),
        AccountBinding::Adopt(bundled.clone())
    );
    let mut fresh = group.clone();
    fresh.sha256.clear();
    assert_eq!(
        account_binding(&fresh, Some(&bundled), Some("replaced")),
        AccountBinding::Keep
    );

    let mut settings = Settings::defaults();
    settings.groups = vec![group];
    let mut calls = 0;
    let changed = retain_verified_connectors_with(&mut settings, &install, |path, provider| {
        calls += 1;
        assert_eq!(provider, "wechat");
        assert_eq!(path, bundled);
        Ok(hash(b"connector-v2"))
    });
    assert!(changed);
    assert_eq!(calls, 1);
    assert_eq!(settings.groups[0].sha256, hash(b"connector-v2"));
    assert_eq!(settings.groups[0].executable, bundled);
    assert_eq!(settings.groups[0].profile, profile);
    assert_eq!(settings.groups[0].conversation_id, "课程群");
    assert_eq!(std::fs::read(&keys).unwrap(), b"login-secret");
    assert!(!retain_verified_connectors_with(
        &mut settings,
        &install,
        |_, _| { panic!("matching connector must not be rechecked") }
    ));

    std::fs::write(&bundled, b"connector-v3").unwrap();
    assert!(!retain_verified_connectors_with(
        &mut settings,
        &install,
        |_, _| Err(anyhow::anyhow!("not the pinned connector"))
    ));
    assert_eq!(settings.groups[0].sha256, hash(b"connector-v2"));
    assert!(!retain_verified_connectors_with(
        &mut settings,
        &install,
        |_, _| Ok("not-the-file".into())
    ));
    assert_eq!(settings.groups[0].sha256, hash(b"connector-v2"));
    assert_eq!(std::fs::read(&keys).unwrap(), b"login-secret");

    let empty = root.join("empty-install");
    std::fs::create_dir_all(&empty).unwrap();
    settings.groups[0].executable = root.join("gone").join("wx.exe");
    settings.groups[0].sha256 = hash(b"old-custom");
    assert!(!retain_verified_connectors_with(
        &mut settings,
        &empty,
        |_, _| { panic!("missing bundle is not a login reset") }
    ));
    assert_eq!(settings.groups[0].sha256, hash(b"old-custom"));
    assert_eq!(settings.groups[0].profile, profile);

    settings.groups[0].provider = "qq".into();
    settings.groups[0].conversation_id = "10000".into();
    assert!(!retain_verified_connectors_with(
        &mut settings,
        &install,
        |_, _| { panic!("a missing qq.exe must not adopt wx.exe") }
    ));
    settings.groups[0].provider = "wechat".into();
    settings.groups[0].conversation_id = "课程群".into();
    std::fs::write(&bundled, b"connector-v2").unwrap();
    assert!(retain_verified_connectors_with(
        &mut settings,
        &install,
        |path, _| Ok(hash(std::fs::read(path).unwrap()))
    ));
    assert_eq!(settings.groups[0].executable, bundled);
    assert_eq!(settings.groups[0].sha256, hash(b"connector-v2"));
    assert_eq!(settings.groups[0].profile, profile);
    assert_eq!(std::fs::read(&keys).unwrap(), b"login-secret");

    let custom_exe = root.join("custom").join("wx.exe");
    std::fs::create_dir_all(custom_exe.parent().unwrap()).unwrap();
    std::fs::write(&custom_exe, b"custom-v2").unwrap();
    settings.groups[0].executable = custom_exe.clone();
    settings.groups[0].sha256 = hash(b"custom-v1");
    assert!(!retain_verified_connectors_with(
        &mut settings,
        &install,
        |_, _| { panic!("custom connector must stay unverified until the user checks it") }
    ));
    assert_eq!(settings.groups[0].executable, custom_exe);
    assert_eq!(std::fs::read(&keys).unwrap(), b"login-secret");
    let paths = Paths {
        root: root.join("data"),
    };
    assert_eq!(
        paths.profile("mooc"),
        root.join("data").join("profiles").join("mooc")
    );
    assert_eq!(
        paths.profile("grok-browser"),
        root.join("data").join("profiles").join("grok-browser")
    );
    std::fs::remove_dir_all(&root).unwrap();
}
#[test]
fn reopening_the_database_keeps_events_and_a_newer_file_is_not_reset() {
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("retain-data-fixture");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("events.sqlite");
    let db = Store::open(&path).unwrap();
    let mut saved = event("2026-11-01", "2026-11-02");
    saved.status = "completed".into();
    saved.manually_edited = true;
    db.save_event(&saved).unwrap();
    db.account(&AccountSnapshot {
        provider: "Grok".into(),
        account: "keep".into(),
        ..Default::default()
    })
    .unwrap();
    drop(db);
    let db = Store::open(&path).unwrap();
    let loaded = db.events().unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].status, "completed");
    assert!(loaded[0].manually_edited);
    assert_eq!(db.accounts().unwrap()[0].account, "keep");
    db.db.execute_batch("PRAGMA user_version=3").unwrap();
    drop(db);
    let error = match Store::open(&path) {
        Err(error) => error.to_string(),
        Ok(_) => panic!("newer database must stay closed"),
    };
    assert!(error.contains("不会重置"));
    let raw = rusqlite::Connection::open(&path).unwrap();
    let events: i64 = raw
        .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))
        .unwrap();
    let accounts: i64 = raw
        .query_row("SELECT COUNT(*) FROM accounts", [], |row| row.get(0))
        .unwrap();
    let version: i32 = raw
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!((events, accounts, version), (1, 1, 3));
    drop(raw);
    std::fs::remove_dir_all(&root).unwrap();
}
fn qq_group(id: &str) -> Group {
    Group {
        provider: "qq".into(),
        account: "12345".into(),
        conversation_id: id.into(),
        name: "课程群".into(),
        executable: "qq.exe".into(),
        profile: "profile".into(),
        sha256: String::new(),
        attachment_roots: vec![],
        enabled: true,
    }
}
#[test]
fn chat_cursor_reads_from_the_earliest_message_then_only_unread() {
    use crate::connectors::{advance_chat_cursor, format_chat_read, next_chat_window};
    use crate::store::ChatCursor;
    let zone = chrono_tz::Asia::Shanghai;
    let first = next_chat_window(None, 200, 0);
    assert_eq!((first.since, first.until), (0, 200));
    let open = advance_chat_cursor(None, 200, &[], true);
    assert_eq!(open.covered_through, 200);
    assert!(open.pending_before.is_none());
    let short = advance_chat_cursor(None, 200, &[10, 20], true);
    assert_eq!(short.covered_through, 200);
    assert!(short.pending_before.is_none());
    let partial = advance_chat_cursor(None, 200, &[100, 80, 50], false);
    assert_eq!(
        partial,
        ChatCursor {
            covered_through: 0,
            pending_before: Some(50),
            held_through: Some(100),
        }
    );
    let older = next_chat_window(Some(&partial), 900, 0);
    assert_eq!((older.since, older.until), (0, 49));
    assert_ne!(older.since, -24 * 3600);
    let again = advance_chat_cursor(Some(&partial), 49, &[20, 40], false);
    assert_eq!(again.pending_before, Some(20));
    assert_eq!(again.held_through, Some(100));
    assert_eq!(again.covered_through, 0);
    let stuck = advance_chat_cursor(Some(&partial), 49, &[50, 80], false);
    assert!(stuck.pending_before.is_none());
    assert_eq!(stuck.covered_through, 100);
    let finished = advance_chat_cursor(Some(&partial), 49, &[10, 40], true);
    assert_eq!(finished.covered_through, 100);
    assert!(finished.pending_before.is_none());
    let next = next_chat_window(Some(&finished), 300, 0);
    let bounded = next_chat_window(None, 900, 100);
    assert_eq!((bounded.since, bounded.until), (100, 900));
    let stopped = next_chat_window(Some(&partial), 900, 80);
    assert_eq!((stopped.since, stopped.until), (80, 49));
    assert!(stopped.until < stopped.since);
    assert_eq!((next.since, next.until), (100, 300));
    assert_ne!(next.since, 100 - 24 * 3600);
    let stamp = 1_767_225_600;
    let label = Moment::instant(stamp).label(zone);
    assert_eq!(label, "2026-01-01 08:00");
    assert_eq!(format_chat_read(None, zone), "尚未读取");
    assert_eq!(
        format_chat_read(
            Some(&ChatCursor {
                covered_through: stamp,
                pending_before: None,
                held_through: None,
            }),
            zone
        ),
        format!("已读到 {label}")
    );
    assert_eq!(
        format_chat_read(
            Some(&ChatCursor {
                covered_through: 0,
                pending_before: Some(40),
                held_through: Some(stamp),
            }),
            zone
        ),
        format!("已读到 {label}，更早的仍在读取")
    );
}
#[test]
fn lookback_keeps_one_public_month_and_one_year_of_the_rest() {
    use chrono::TimeZone;
    let zone = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
    let now = zone
        .with_ymd_and_hms(2026, 11, 16, 12, 0, 0)
        .unwrap()
        .timestamp();
    let public_start = connectors::lookback_date(now, crate::config::PUBLIC_LOOKBACK_MONTHS);
    let other_start = connectors::lookback_date(now, crate::config::OTHER_LOOKBACK_MONTHS);
    assert_eq!(public_start, NaiveDate::from_ymd_opt(2026, 10, 16).unwrap());
    assert_eq!(other_start, NaiveDate::from_ymd_opt(2025, 11, 16).unwrap());
    let at = |year, month, day| {
        zone.with_ymd_and_hms(year, month, day, 0, 0, 0)
            .unwrap()
            .timestamp()
    };
    let dated = |id: &str, year, month, day| {
        let mut sample = item(id, "公告");
        sample.timestamp = at(year, month, day);
        sample
    };
    let boundary = dated("public:boundary", 2026, 10, 16);
    let day_before = dated("public:before", 2026, 10, 15);
    let year_boundary = dated("chat:year", 2025, 11, 16);
    let year_before = dated("chat:before", 2025, 11, 15);
    assert!(connectors::within_lookback(&boundary, public_start));
    assert!(!connectors::within_lookback(&day_before, public_start));
    assert!(connectors::within_lookback(&day_before, other_start));
    assert!(connectors::within_lookback(&year_boundary, other_start));
    assert!(!connectors::within_lookback(&year_before, other_start));
    assert!(!connectors::within_lookback(&year_before, public_start));
    let mut october = item("public:october", "公告");
    october.timestamp = 0;
    october.title = "2026 年 10 月".into();
    let mut september = item("public:september", "公告");
    september.timestamp = 0;
    september.title = "2026 年 9 月".into();
    let mut february = item("public:february", "公告");
    february.timestamp = 0;
    february.title = "2026 年 2 月".into();
    let mut undated = item("public:plain", "公告");
    undated.timestamp = 0;
    undated.title = "发布说明".into();
    assert!(connectors::within_lookback(&october, public_start));
    assert!(!connectors::within_lookback(&september, public_start));
    assert!(!connectors::within_lookback(&february, public_start));
    assert!(connectors::within_lookback(&undated, public_start));

    let mut settings = Settings::defaults();
    for source in &mut settings.public_sources {
        source.enabled = false;
    }
    settings.public_sources.push(PublicSource {
        id: "news".into(),
        name: "新闻".into(),
        url: "https://news.example/news".into(),
        domains: vec!["news.example".into()],
        query: String::new(),
        enabled: true,
    });
    let mut db = store();
    let floor = connectors::lookback_floor(chrono::Utc::now().timestamp(), 1);
    let mut recent = item("public:news:new", "新公告");
    recent.scope = "news".into();
    recent.timestamp = floor;
    let mut old = item("public:news:old", "旧公告");
    old.scope = "news".into();
    old.timestamp = floor - 24 * 3600;
    let mut chat = item("chat:month", "一个月前的群消息");
    chat.scope = "qq:1:2".into();
    chat.timestamp = old.timestamp;
    db.enqueue(std::slice::from_ref(&chat)).unwrap();
    let mut seen = Vec::new();
    let mut report = sync::Report::default();
    sync::settle_one_public(
        &mut db,
        &mut report,
        sync::PublicJob {
            settings: &settings,
            scope: "news",
            key: Some("key"),
        },
        Ok(connectors::Collected {
            items: vec![recent, old],
            checkpoint: 10,
            chat_cursor: None,
            note: String::new(),
        }),
        &mut |store, batch, _| {
            seen.extend(batch.iter().map(|sample| sample.id.clone()));
            store.commit_analysis(batch, &[])?;
            Ok(sync::Analysis::Committed)
        },
        &mut || {},
    )
    .unwrap();
    assert_eq!(seen, ["public:news:new"]);
    let pending: Vec<_> = db
        .pending()
        .unwrap()
        .into_iter()
        .map(|sample| sample.id)
        .collect();
    assert_eq!(pending, ["chat:month"]);
    let row = db
        .statuses()
        .unwrap()
        .into_iter()
        .find(|row| row.0 == "news")
        .unwrap();
    assert_eq!(row.1, "Ok");
    assert_eq!(row.2, "已分析");
}
#[test]
fn group_rows_keep_unique_names_and_mark_a_shared_name() {
    use crate::ui::{group_name_matches, group_row_title};
    assert_eq!(group_row_title("课程群", "10001", false), "课程群");
    assert_eq!(group_row_title(" 课程群 ", "10001", false), "课程群");
    assert_eq!(group_row_title("课程群", "10001", true), "课程群 · 10001");
    assert_eq!(group_row_title("课程群", "10005", true), "课程群 · 10005");
    assert_eq!(group_row_title("", "10001", true), "10001");
    assert_eq!(group_row_title("   ", "10001", true), "10001");
    assert!(group_name_matches("课程群", ""));
    assert!(group_name_matches("课程群", "  "));
    assert!(group_name_matches("课程群", "课程"));
    assert!(group_name_matches("Course", "course"));
    assert!(!group_name_matches("课程群", "10001"));
    assert!(!group_name_matches("课程群", "其他"));
}
#[test]
fn monitored_groups_sort_before_the_rest() {
    use crate::ui::group_list_order;
    let mut watched_late = wechat_group("200");
    watched_late.name = "z".into();
    let mut watched_early = wechat_group("100");
    watched_early.name = "m".into();
    let mut watched_same = wechat_group("300");
    watched_same.name = "  m ".into();
    let mut idle_first = wechat_group("1");
    idle_first.name = "a".into();
    idle_first.enabled = false;
    let mut idle_empty = wechat_group("9");
    idle_empty.name = "   ".into();
    idle_empty.enabled = false;
    let mut rows = [
        idle_first.clone(),
        watched_late.clone(),
        idle_empty.clone(),
        watched_same.clone(),
        watched_early.clone(),
    ];
    rows.sort_by(group_list_order);
    let order: Vec<_> = rows
        .iter()
        .map(|group| {
            (
                group.enabled,
                group.name.trim().to_string(),
                group.conversation_id.clone(),
            )
        })
        .collect();
    assert_eq!(
        order,
        vec![
            (true, "m".into(), "100".into()),
            (true, "m".into(), "300".into()),
            (true, "z".into(), "200".into()),
            (false, "".into(), "9".into()),
            (false, "a".into(), "1".into()),
        ]
    );
    let mut padded = watched_early.clone();
    padded.name = "  m ".into();
    assert_eq!(
        group_list_order(&padded, &watched_early),
        std::cmp::Ordering::Equal
    );
    assert!(group_list_order(&idle_first, &watched_early).is_gt());
}
#[test]
fn group_lists_keep_exact_ids_and_existing_monitor_choices() {
    use crate::connectors::{merge_listed_groups, parse_group_list, ListedGroup};
    let qq = json!([
        {"id":"100","name":"甲","kind":"friend","summary":"secret"},
        {"id":"group:u_abc","name":"课程群","kind":"group","summary":"secret"},
        {"id":"group:u_abc","name":"重复","kind":"group"},
        {"id":"group:200","name":"数字群","kind":"group"},
        {"id":"group:a*b","name":"通配","kind":"group"}
    ]);
    let listed = parse_group_list("qq", &qq, 50).unwrap();
    assert_eq!(
        listed,
        vec![
            ListedGroup {
                conversation_id: "u_abc".into(),
                name: "课程群".into()
            },
            ListedGroup {
                conversation_id: "200".into(),
                name: "数字群".into()
            },
        ]
    );
    assert!(parse_group_list(
        "qq",
        &json!([{"id":"group:1","name":"甲","kind":"group"}]),
        1
    )
    .is_err());
    let wechat = json!({"groups":[
        {"username":"a@chatroom","display":"课程群","summary":"secret"},
        {"username":"wxid_a","display":"私聊","summary":"secret"},
        {"username":"b@chatroom","display":" 另一个 "}
    ], "total": 3});
    let rooms = parse_group_list("wechat", &wechat, 50).unwrap();
    assert_eq!(rooms[0].conversation_id, "a@chatroom");
    assert_eq!(rooms[0].name, "课程群");
    assert_eq!(rooms[1].name, "另一个");
    assert!(!rooms
        .iter()
        .any(|group| group.name.contains("secret") || group.conversation_id == "wxid_a"));
    assert!(parse_group_list(
        "wechat",
        &json!({"groups":[{"username":"a@chatroom","display":"甲"}],"total":2}),
        50
    )
    .is_err());
    let account = ChatAccount {
        provider: "wechat".into(),
        account: "wxid_fixture".into(),
        executable: "wx-new.exe".into(),
        profile: "profile".into(),
        sha256: "abc".into(),
        attachment_roots: vec!["roots".into()],
    };
    let mut groups = vec![wechat_group("a@chatroom"), qq_group("9")];
    groups[0].enabled = true;
    groups[0].name = "旧名".into();
    merge_listed_groups(
        &mut groups,
        &account,
        &[
            ListedGroup {
                conversation_id: "a@chatroom".into(),
                name: "新名".into(),
            },
            ListedGroup {
                conversation_id: "b@chatroom".into(),
                name: "新群".into(),
            },
        ],
    );
    assert!(groups[0].enabled);
    assert_eq!(groups[0].name, "新名");
    assert_eq!(groups[0].executable, account.executable);
    assert_eq!(groups[1].provider, "qq");
    assert_eq!(groups[1].conversation_id, "9");
    assert_eq!(groups[1].executable, std::path::Path::new("qq.exe"));
    assert!(!groups[2].enabled);
    assert_eq!(groups[2].conversation_id, "b@chatroom");
    merge_listed_groups(&mut groups, &account, &[]);
    assert_eq!(groups.len(), 3);
    let mut named = vec![wechat_group("课程群")];
    named[0].enabled = true;
    merge_listed_groups(
        &mut named,
        &account,
        &[ListedGroup {
            conversation_id: "a@chatroom".into(),
            name: "课程群".into(),
        }],
    );
    assert_eq!(named.len(), 1);
    assert!(named[0].enabled);
    assert_eq!(named[0].conversation_id, "a@chatroom");
    let mut ambiguous = vec![wechat_group("课程群"), wechat_group("课程群")];
    merge_listed_groups(
        &mut ambiguous,
        &account,
        &[ListedGroup {
            conversation_id: "a@chatroom".into(),
            name: "课程群".into(),
        }],
    );
    assert_eq!(ambiguous[0].conversation_id, "课程群");
    assert_eq!(ambiguous[1].conversation_id, "课程群");
    assert_eq!(ambiguous.len(), 3);
    assert!(!ambiguous[2].enabled);
    let qq_account = ChatAccount {
        provider: "qq".into(),
        account: "12345".into(),
        executable: "qq.exe".into(),
        profile: "profile".into(),
        sha256: "abc".into(),
        attachment_roots: vec![],
    };
    let mut stale = vec![qq_group("u_old"), qq_group("10001")];
    stale[0].enabled = false;
    stale[1].enabled = true;
    stale[1].name = "旧数字群".into();
    merge_listed_groups(&mut stale, &qq_account, &[]);
    assert_eq!(stale.len(), 2);
    merge_listed_groups(
        &mut stale,
        &qq_account,
        &[ListedGroup {
            conversation_id: "10001".into(),
            name: "课程群".into(),
        }],
    );
    assert_eq!(stale.len(), 1);
    assert!(stale[0].enabled);
    assert_eq!(stale[0].conversation_id, "10001");
    assert_eq!(stale[0].name, "课程群");
}
#[test]
fn qq_group_ids_accept_connector_tokens_and_reject_wildcards() {
    assert!(valid_qq_group("u_abc"));
    assert!(valid_qq_group("6789"));
    assert!(valid_qq_group("课程 群"));
    assert!(valid_qq_group(&"a".repeat(120)));
    for invalid in [
        "",
        " a",
        "a ",
        "a*b",
        "a/b",
        "a\\b",
        "a\nb",
        &"a".repeat(121),
    ] {
        assert!(!valid_qq_group(invalid), "{invalid}");
    }
    let mut settings = Settings::defaults();
    settings.groups.push(qq_group("u_abc"));
    assert!(settings.validate().is_ok());
    settings.groups[0].conversation_id = "a*b".into();
    assert!(settings.validate().is_err());
    settings.groups[0].conversation_id = "u_abc".into();
    settings.groups[0].account = "not-digits".into();
    assert!(settings.validate().is_err());
}
#[test]
fn saved_groups_become_accounts_without_resetting_the_database() {
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("chat-account-fixture");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let paths = Paths { root: root.clone() };
    let mut settings = Settings::defaults();
    settings.groups.push(qq_group("u_group"));
    settings.chat_accounts.clear();
    settings.save(&paths).unwrap();
    let loaded = Settings::load(&paths).unwrap();
    assert_eq!(loaded.chat_accounts.len(), 1);
    assert_eq!(loaded.chat_accounts[0].account, "12345");
    assert_eq!(loaded.chat_accounts[0].provider, "qq");
    assert_eq!(loaded.groups[0].conversation_id, "u_group");
    assert!(loaded.groups[0].enabled);
    let again = Settings::load(&paths).unwrap();
    assert_eq!(again.chat_accounts.len(), 1);
    let db_path = root.join("events.sqlite");
    let db = Store::open(&db_path).unwrap();
    let version: i32 = db
        .db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 2);
    db.set_chat_cursor(
        "qq:12345:u_group",
        &crate::store::ChatCursor {
            covered_through: 10,
            pending_before: Some(4),
            held_through: Some(9),
        },
    )
    .unwrap();
    db.set_chat_cursor(
        "qq:12345:u_group",
        &crate::store::ChatCursor {
            covered_through: 3,
            pending_before: None,
            held_through: None,
        },
    )
    .unwrap();
    let mut saved = event("2026-11-01", "2026-11-02");
    saved.manually_edited = true;
    db.save_event(&saved).unwrap();
    drop(db);
    let db = Store::open(&db_path).unwrap();
    let cursor = db.chat_cursor("qq:12345:u_group").unwrap().unwrap();
    assert_eq!(cursor.covered_through, 3);
    assert!(cursor.pending_before.is_none());
    assert!(db.events().unwrap()[0].manually_edited);
    drop(db);
    std::fs::remove_dir_all(&root).unwrap();
}
#[test]
fn verified_account_keeps_the_connector_hash_with_its_groups() {
    use crate::chat_setup::retain_verified_connectors_with;
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("retain-account-fixture");
    let _ = std::fs::remove_dir_all(&root);
    let install = root.join("install");
    let bundled = install.join("connectors").join("wx.exe");
    std::fs::create_dir_all(bundled.parent().unwrap()).unwrap();
    std::fs::write(&bundled, b"connector-v2").unwrap();
    let profile = root.join("data").join("profiles").join("wechat-account");
    std::fs::create_dir_all(&profile).unwrap();
    let keys = profile.join("all_keys.json");
    std::fs::write(&keys, b"login-secret").unwrap();
    let mut settings = Settings::defaults();
    settings.groups.push(Group {
        provider: "wechat".into(),
        account: "account".into(),
        conversation_id: "课程群".into(),
        name: "课程群".into(),
        executable: bundled.clone(),
        profile: profile.clone(),
        sha256: hash(b"connector-v1"),
        attachment_roots: vec![],
        enabled: true,
    });
    settings.chat_accounts.push(ChatAccount {
        provider: "wechat".into(),
        account: "account".into(),
        executable: bundled.clone(),
        profile: profile.clone(),
        sha256: hash(b"connector-v1"),
        attachment_roots: vec![],
    });
    let mut calls = 0;
    assert!(retain_verified_connectors_with(
        &mut settings,
        &install,
        |path, provider| {
            calls += 1;
            assert_eq!(provider, "wechat");
            assert_eq!(path, bundled);
            Ok(hash(b"connector-v2"))
        }
    ));
    assert_eq!(calls, 1);
    assert_eq!(settings.chat_accounts[0].sha256, hash(b"connector-v2"));
    assert_eq!(settings.groups[0].sha256, hash(b"connector-v2"));
    assert_eq!(settings.groups[0].profile, profile);
    assert_eq!(settings.groups[0].conversation_id, "课程群");
    assert!(settings.groups[0].enabled);
    assert_eq!(std::fs::read(&keys).unwrap(), b"login-secret");
    std::fs::remove_dir_all(&root).unwrap();
}
fn capture_qq_wrapper(script: &std::path::Path, cwd: &std::path::Path) -> crate::process::Captured {
    let wrapper = crate::chat_setup::qq_key_wrapper(script.to_str().unwrap());
    assert!(
        !wrapper.contains('{') && !wrapper.contains('}'),
        "stdin wrapper contains a scriptblock"
    );
    crate::process::capture(
        std::path::Path::new("powershell.exe"),
        &[
            "-NoProfile".into(),
            "-ExecutionPolicy".into(),
            "Bypass".into(),
            "-Command".into(),
            "-".into(),
        ],
        cwd,
        &[],
        Some(wrapper),
        std::time::Duration::from_secs(30),
        1024 * 1024,
    )
    .expect("capture failed")
}
#[test]
fn qq_key_stdin_wrapper_keeps_the_marker_without_braces() {
    use crate::chat_setup::qq_key_from_script;
    let root = std::env::temp_dir().join(format!("calendar-qq-wrap-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let script = root.join("fake.ps1");
    std::fs::write(
        &script,
        "Write-Host 'progress'\n[PSCustomObject]@{ Key = 'abcdefghijklmnop' }\n",
    )
    .unwrap();
    let found = capture_qq_wrapper(&script, &root);
    let stdout = String::from_utf8_lossy(&found.stdout);
    assert!(found.success, "found exit {}", found.code);
    let key = qq_key_from_script(found.code, &stdout, "").expect("marker");
    assert_eq!(key, "abcdefghijklmnop");
    std::fs::write(
        &script,
        "Write-Host 'progress'\n[PSCustomObject]@{ Key = $null }\n",
    )
    .unwrap();
    let missing = capture_qq_wrapper(&script, &root);
    assert_eq!(missing.code, 3, "missing exit {}", missing.code);
    let stdout = String::from_utf8_lossy(&missing.stdout);
    let err = qq_key_from_script(missing.code, &stdout, "")
        .unwrap_err()
        .to_string();
    assert!(err.contains("不要另外打开"), "{err}");
    assert!(!err.contains("abcdefghijklmnop"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn syxt_login_script_retries_until_the_session_can_read() {
    let script = include_str!("../assets/syxt_todos.js");
    assert!(script.contains("job.done && job.login"));
    assert!(script.contains("job.started = false"));
    assert!(script.contains("input[type=password]"));
    assert!(script.contains("job.seen"));
    assert!(!script.contains("/webvpn/i"));
    assert!(syxt::login_script().contains("/api/todos?no-intercept=true"));
    assert!(script.contains("challenge"));
    assert!(script.contains("__sifmoFilled"));
    assert!(browser::vpn_ticket_delete_keys("webvpn.xjtu.edu.cn", "/")
        .contains(&("webvpn.xjtu.edu.cn".into(), "/".into())));
    assert!(browser::vpn_ticket_delete_keys(".webvpn.xjtu.edu.cn", "")
        .contains(&(".webvpn.xjtu.edu.cn".into(), "/".into())));
    assert!(browser::vpn_ticket_delete_keys("webvpn.xjtu.edu.cn.evil.com", "/").is_empty());
    assert!(browser::vpn_ticket_delete_keys("notxjtu.edu.cn", "/").is_empty());
    assert!(browser::vpn_ticket_delete_keys("", "/").is_empty());
    let header = syxt::cookie_header(&[
        ("wengine_vpn_ticket".into(), "abc".into()),
        ("bad name".into(), "no".into()),
        ("show_vpn".into(), "1".into()),
    ])
    .unwrap();
    assert_eq!(header, "wengine_vpn_ticket=abc; show_vpn=1");
    assert!(syxt::cookie_header(&[("a".into(), "x\ny".into())]).is_none());
}

#[test]
fn syxt_saved_login_is_sealed_only_for_the_school_form() {
    let password = "correct-horse";
    let too_long = "p".repeat(129);
    assert!(syxt::encode_saved_login("20240001", password).is_some());
    assert!(syxt::encode_saved_login("user@stu.xjtu.edu.cn", password).is_some());
    assert!(syxt::encode_saved_login("20240001", &"p".repeat(128)).is_some());
    assert!(syxt::encode_saved_login("", password).is_none());
    assert!(syxt::encode_saved_login("has space", password).is_none());
    assert!(syxt::encode_saved_login("20240001", "").is_none());
    assert!(syxt::encode_saved_login("20240001", "line\nbreak").is_none());
    assert!(syxt::encode_saved_login("20240001", &too_long).is_none());
    let text = syxt::encode_saved_login("20240001", password).unwrap();
    let (username, mut opened) = syxt::decode_saved_login(&text).unwrap();
    assert_eq!(username, "20240001");
    assert_eq!(opened, password);
    syxt::wipe_secret(&mut opened);
    assert!(syxt::decode_saved_login(r#"{"username":"20240001"}"#).is_none());
    let root = std::env::temp_dir().join(format!("sifmo-syxt-login-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("credentials.protected");
    crate::platform::seal(&file, &text, "Sifmo Syxt Login").unwrap();
    let raw = std::fs::read(&file).unwrap();
    assert!(!raw
        .windows(password.len())
        .any(|chunk| chunk == password.as_bytes()));
    let mut sealed = crate::platform::unseal(&file).unwrap();
    let (username, mut opened) = syxt::decode_saved_login(&sealed).unwrap();
    assert_eq!(username, "20240001");
    assert_eq!(opened, password);
    syxt::wipe_secret(&mut sealed);
    syxt::wipe_secret(&mut opened);
    std::fs::remove_dir_all(&root).unwrap();
    let cas = "https://org.xjtu.edu.cn/cas/login?service=https%3A%2F%2Fwebvpn.xjtu.edu.cn%2F";
    let portal = "https://webvpn.xjtu.edu.cn/login?cas_login=true";
    let app = "https://webvpn.xjtu.edu.cn/https/cipher/user/index";
    let message = r#"{"sifmo":"syxt-login","username":"20240001","password":"correct-horse"}"#;
    let (username, mut opened) = syxt::saved_login_from_page(cas, message).unwrap();
    assert_eq!(username, "20240001");
    assert_eq!(opened, password);
    syxt::wipe_secret(&mut opened);
    assert!(syxt::saved_login_from_page(portal, message).is_some());
    let quoted = serde_json::to_string(message).unwrap();
    assert!(syxt::saved_login_from_page("https://org.xjtu.edu.cn/cas/login", &quoted).is_some());
    assert!(syxt::saved_login_from_page("http://org.xjtu.edu.cn/cas/login", message).is_none());
    assert!(
        syxt::saved_login_from_page("https://org.xjtu.edu.cn.evil.com/cas/login", message)
            .is_none()
    );
    assert!(syxt::saved_login_from_page("https://notxjtu.edu.cn/login", message).is_none());
    assert!(syxt::saved_login_from_page(app, message).is_none());
    assert!(syxt::saved_login_from_page(
        cas,
        r#"{"sifmo":"syxt-fill","username":"20240001","password":"correct-horse"}"#
    )
    .is_none());
    assert!(syxt::saved_login_from_page(
        cas,
        r#"{"sifmo":"syxt-login","username":"bad name","password":"correct-horse"}"#
    )
    .is_none());
    let wait = crate::config::SYXT_LOGIN_SUBMIT_WAIT_MS;
    let attempts = crate::config::SYXT_LOGIN_FILL_ATTEMPTS;
    assert_eq!(
        syxt::login_fill(true, false, "", 0, 0),
        syxt::LoginFill::Submit
    );
    assert_eq!(
        syxt::login_fill(true, true, "", 0, 0),
        syxt::LoginFill::FillOnly
    );
    assert_eq!(
        syxt::login_fill(true, true, "", 1, 0),
        syxt::LoginFill::Reveal
    );
    assert_eq!(
        syxt::login_fill(true, false, "submit", 1, wait - 1),
        syxt::LoginFill::None
    );
    assert_eq!(
        syxt::login_fill(true, false, "submit", 1, wait),
        syxt::LoginFill::Reveal
    );
    assert_eq!(
        syxt::login_fill(true, false, "fields", 1, 0),
        syxt::LoginFill::Reveal
    );
    assert_eq!(
        syxt::login_fill(true, false, "", attempts - 1, wait),
        syxt::LoginFill::Submit
    );
    assert_eq!(
        syxt::login_fill(true, false, "", attempts, wait - 1),
        syxt::LoginFill::Submit
    );
    assert_eq!(
        syxt::login_fill(true, false, "", attempts, wait),
        syxt::LoginFill::Reveal
    );
    assert_eq!(
        syxt::login_fill(false, true, "", attempts, wait),
        syxt::LoginFill::None
    );
    assert_eq!(
        syxt::login_fill(false, false, "", 0, 0),
        syxt::LoginFill::None
    );
    let portal_login = "https://webvpn.xjtu.edu.cn/login";
    let proxied_cas = "https://webvpn.xjtu.edu.cn/https/abc/cas/login?service=lms";
    let direct_cas = "https://login.xjtu.edu.cn/cas/login";
    assert!(!syxt::cas_credential_page(portal_login));
    assert!(!syxt::cas_credential_page(portal));
    assert!(!syxt::cas_credential_page(app));
    assert!(!syxt::cas_credential_page(
        "https://webvpn.xjtu.edu.cn/https/abc/openplatform/oauth/authorize"
    ));
    assert!(syxt::cas_credential_page(proxied_cas));
    assert!(syxt::cas_credential_page(direct_cas));
    assert!(!syxt::cas_credential_page(
        "http://login.xjtu.edu.cn/cas/login"
    ));
    assert!(!syxt::cas_credential_page(
        "https://login.xjtu.edu.cn.evil.com/cas/login"
    ));
    let capture = include_str!("../assets/syxt_login_capture.js");
    let fill = include_str!("../assets/syxt_login_fill.js");
    assert!(capture.contains("syxt-login"));
    assert!(capture.contains("postMessage"));
    assert!(fill.contains("syxt-fill"));
    assert!(fill.contains("requestSubmit"));
    assert!(fill.contains("__sifmoFilled"));
    assert!(fill.contains(r"\/cas\/login"));
    assert!(!capture.contains("credentials.protected"));
    assert!(!fill.contains("credentials.protected"));
    assert!(!capture.contains(password));
    assert!(!fill.contains(password));
    let closed = json!({"login_window_closed": true});
    assert!(syxt::events_from_browser(&closed)
        .unwrap_err()
        .to_string()
        .contains("NeedsLogin"));
}

#[test]
fn syxt_login_purges_only_the_webvpn_ticket_row() {
    let root = std::env::temp_dir().join(format!("sifmo-syxt-ticket-{}", std::process::id()));
    let db = root
        .join("EBWebView")
        .join("Default")
        .join("Network")
        .join("Cookies");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE cookies (host_key TEXT NOT NULL, name TEXT NOT NULL, value TEXT);
         INSERT INTO cookies VALUES
           ('webvpn.xjtu.edu.cn', 'wengine_vpn_ticketwebvpn_xjtu_edu_cn', 'stale'),
           ('.webvpn.xjtu.edu.cn', 'wengine_vpn_ticketwebvpn_xjtu_edu_cn', 'stale-dot'),
           ('webvpn.xjtu.edu.cn', 'show_vpn', '1'),
           ('notxjtu.edu.cn', 'wengine_vpn_ticketwebvpn_xjtu_edu_cn', 'keep'),
           ('webvpn.xjtu.edu.cn.evil.com', 'wengine_vpn_ticket', 'keep');",
    )
    .unwrap();
    drop(conn);
    assert_eq!(browser::purge_stale_vpn_tickets(&root).unwrap(), 2);
    let names = {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let mut rows = conn
            .prepare("SELECT host_key, name FROM cookies ORDER BY host_key, name")
            .unwrap();
        let found = rows
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap();
        found.map(|row| row.unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(
        names,
        vec![
            (
                "notxjtu.edu.cn".to_string(),
                "wengine_vpn_ticketwebvpn_xjtu_edu_cn".to_string()
            ),
            ("webvpn.xjtu.edu.cn".to_string(), "show_vpn".to_string()),
            (
                "webvpn.xjtu.edu.cn.evil.com".to_string(),
                "wengine_vpn_ticket".to_string()
            ),
        ]
    );
    assert_eq!(
        browser::purge_stale_vpn_tickets(&root.join("missing")).unwrap(),
        0
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn syxt_saved_login_is_replayed_without_a_new_login_window() {
    let legacy = "show_vpn=1; wengine_vpn_ticketwebvpn_xjtu_edu_cn=abc";
    let cookies = syxt::decode_saved_cookies(legacy, syxt::COOKIE_HOST);
    let header = syxt::cookies_for_url(&cookies, &syxt::todos_url()).unwrap();
    assert_eq!(
        header,
        "wengine_vpn_ticketwebvpn_xjtu_edu_cn=abc; show_vpn=1"
    );
    let cipher = "77726476706e69737468656265737421fcfa52d23f3a7c45300d8db9d6562d";
    let path = format!("/https/{cipher}");
    let scoped = syxt::SavedCookie::try_new(
        "lms".into(),
        "v".into(),
        "webvpn.xjtu.edu.cn".into(),
        path.clone(),
        true,
        true,
        0.0,
        1,
    )
    .unwrap();
    assert_eq!(
        syxt::cookies_for_url(std::slice::from_ref(&scoped), &syxt::todos_url()).unwrap(),
        "lms=v"
    );
    assert!(syxt::cookies_for_url(
        std::slice::from_ref(&scoped),
        "https://webvpn.xjtu.edu.cn/other"
    )
    .is_none());
    let sibling = syxt::SavedCookie::try_new(
        "lms".into(),
        "v".into(),
        "webvpn.xjtu.edu.cn".into(),
        format!("{path}X"),
        true,
        true,
        0.0,
        1,
    )
    .unwrap();
    assert!(syxt::cookies_for_url(std::slice::from_ref(&sibling), &syxt::todos_url()).is_none());
    let cas = syxt::SavedCookie::try_new(
        "CASTGC".into(),
        "t".into(),
        "org.xjtu.edu.cn".into(),
        "/".into(),
        true,
        true,
        0.0,
        1,
    )
    .unwrap();
    assert!(syxt::cookies_for_url(std::slice::from_ref(&cas), &syxt::todos_url()).is_none());
    assert!(syxt::SavedCookie::try_new(
        "a".into(),
        "b".into(),
        "xjtu.edu.cn.evil.com".into(),
        "/".into(),
        true,
        true,
        0.0,
        1,
    )
    .is_none());
    assert!(syxt::SavedCookie::try_new(
        "a".into(),
        "b".into(),
        "notxjtu.edu.cn".into(),
        "/".into(),
        true,
        true,
        0.0,
        1,
    )
    .is_none());
    assert!(syxt::SavedCookie::try_new(
        "n".into(),
        "a".repeat(2048),
        "webvpn.xjtu.edu.cn".into(),
        "/".into(),
        true,
        true,
        0.0,
        1,
    )
    .is_some());
    assert!(syxt::SavedCookie::try_new(
        "n".into(),
        "a".repeat(2049),
        "webvpn.xjtu.edu.cn".into(),
        "/".into(),
        true,
        true,
        0.0,
        1,
    )
    .is_none());
    let text = syxt::encode_saved_cookies(&[scoped.clone(), cas.clone()]).unwrap();
    let restored = syxt::decode_saved_cookies(&text, "ignored.example");
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].domain, "org.xjtu.edu.cn");
    assert_eq!(restored[1].path, path);
    assert!(syxt::decode_saved_cookies("{not-json", syxt::COOKIE_HOST).is_empty());
    assert_eq!(syxt::classify_replay(200, ""), syxt::ReplayHop::ReadBody);
    assert_eq!(
        syxt::classify_replay(401, ""),
        syxt::ReplayHop::AuthRejected
    );
    assert_eq!(
        syxt::classify_replay(403, ""),
        syxt::ReplayHop::AuthRejected
    );
    assert_eq!(syxt::classify_replay(500, ""), syxt::ReplayHop::Unavailable);
    assert_eq!(
        syxt::classify_replay(302, "https://org.xjtu.edu.cn/cas"),
        syxt::ReplayHop::AuthRejected
    );
    assert_eq!(
        syxt::classify_replay(302, "https://webvpn.xjtu.edu.cn.evil.com/"),
        syxt::ReplayHop::AuthRejected
    );
    assert_eq!(
        syxt::classify_replay(302, "http://webvpn.xjtu.edu.cn/"),
        syxt::ReplayHop::AuthRejected
    );
    assert_eq!(
        syxt::classify_replay(302, "https://user:pass@webvpn.xjtu.edu.cn/"),
        syxt::ReplayHop::AuthRejected
    );
    assert_eq!(
        syxt::classify_replay(302, "https://webvpn.xjtu.edu.cn/a b"),
        syxt::ReplayHop::AuthRejected
    );
    assert_eq!(
        syxt::classify_replay(302, ""),
        syxt::ReplayHop::AuthRejected
    );
    assert_eq!(
        syxt::classify_replay(302, "/https/ticket"),
        syxt::ReplayHop::Follow("https://webvpn.xjtu.edu.cn/https/ticket".into())
    );
    assert_eq!(
        syxt::classify_replay(303, "//webvpn.xjtu.edu.cn/api"),
        syxt::ReplayHop::Follow("https://webvpn.xjtu.edu.cn/api".into())
    );
    let mut kept = syxt::decode_saved_cookies("wengine_vpn_ticket=good", syxt::COOKIE_HOST);
    syxt::absorb_set_cookies(&mut kept, &["wengine_vpn_ticket=a\nb; Path=/".into()]);
    assert_eq!(kept[0].value, "good");
    syxt::absorb_set_cookies(
        &mut kept,
        &["show_vpn=1; Path=/; Domain=webvpn.xjtu.edu.cn".into()],
    );
    assert!(kept
        .iter()
        .any(|cookie| cookie.name == "show_vpn" && cookie.value == "1"));
    let mut wide = Vec::new();
    for index in 0..4 {
        wide.push(
            syxt::SavedCookie::try_new(
                format!("c{index}"),
                "x".repeat(2000),
                "webvpn.xjtu.edu.cn".into(),
                "/".into(),
                true,
                true,
                0.0,
                1,
            )
            .unwrap(),
        );
    }
    wide.push(
        syxt::SavedCookie::try_new(
            "wengine_vpn_ticket".into(),
            "y".repeat(2000),
            "webvpn.xjtu.edu.cn".into(),
            "/".into(),
            true,
            true,
            0.0,
            1,
        )
        .unwrap(),
    );
    let packed = syxt::cookies_for_url(&wide, &syxt::todos_url()).unwrap();
    assert!(packed.starts_with("wengine_vpn_ticket="));
    assert!(packed.contains("c2="));
    assert!(!packed.contains("c3="));
    assert!(packed.len() <= 8192);
    assert!(!syxt::session_rejected("页面无法加载"));
    assert!(syxt::session_rejected("NeedsLogin: 请在设置中连接思源学堂"));
    let root = std::env::temp_dir().join(format!("sifmo-syxt-session-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = crate::config::Paths { root: root.clone() };
    std::fs::create_dir_all(paths.profile("syxt")).unwrap();
    let file = syxt::session_file(&paths);
    std::fs::write(&file, b"not-a-seal").unwrap();
    assert!(syxt::events_from_saved_session(&paths).unwrap().is_none());
    assert!(file.is_file());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn syxt_blank_script_error_still_reads_todos() {
    let value = json!({
        "ready": true,
        "login": false,
        "status": 200,
        "truncated": false,
        "body": r#"{"todo_list":[]}"#,
        "error": ""
    });
    assert_eq!(
        browser::snapshot_poll_limit(true, "mooc", "https://www.icourse163.org/learn/X"),
        std::time::Duration::from_secs(600)
    );
    assert_eq!(
        browser::snapshot_poll_limit(
            false,
            "mooc",
            "https://www.icourse163.org/learn/XJTU-46018?tid=1"
        ),
        std::time::Duration::from_secs(45)
    );
    assert_eq!(
        browser::snapshot_poll_limit(
            false,
            "mooc",
            "https://www.icourse163.org/spoc/learn/XJTU-1"
        ),
        std::time::Duration::from_secs(45)
    );
    assert_eq!(
        browser::snapshot_poll_limit(
            false,
            "mooc",
            "https://www.icourse163.org/home.htm#/home/course"
        ),
        std::time::Duration::from_secs(20)
    );
    assert_eq!(
        browser::snapshot_poll_limit(false, "grok", "https://www.icourse163.org/learn/X"),
        std::time::Duration::from_secs(20)
    );
    assert!(browser::snapshot_failure(&value).is_none());
    assert!(syxt::events_from_snapshot(&value).unwrap().is_empty());
    assert_eq!(
        browser::snapshot_failure(&json!({"error": "页面无法加载，请检查网络"})),
        Some("页面无法加载，请检查网络")
    );
    let now = 1_700_000_000_i64;
    let floor = now as f64 + f64::from(SYXT_SESSION_COOKIE_SECONDS);
    assert_eq!(syxt::persisted_cookie_expiry(now, true, 0.0), Some(floor));
    assert!(syxt::persisted_cookie_expiry(now, false, floor + 10.0).is_none());
    assert!(syxt::persisted_cookie_expiry(now, true, floor + 10.0).is_none());
    let pairs =
        syxt::cookie_pairs("wengine_vpn_ticketwebvpn_xjtu_edu_cn=abc; show_vpn=1; bad name=no");
    assert_eq!(
        pairs,
        vec![
            ("wengine_vpn_ticketwebvpn_xjtu_edu_cn".into(), "abc".into()),
            ("show_vpn".into(), "1".into())
        ]
    );
    let root = std::env::temp_dir().join(format!("calendar-syxt-missing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = crate::config::Paths { root: root.clone() };
    std::fs::create_dir_all(paths.profile("syxt")).unwrap();
    assert!(syxt::events_from_saved_session(&paths).unwrap().is_none());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn syxt_snapshot_rejects_a_login_page() {
    let error = syxt::events_from_snapshot(&serde_json::json!({
        "ready": true,
        "login": true,
        "status": 200,
        "body": "<html>统一身份认证 登录</html>",
        "truncated": false
    }))
    .unwrap_err()
    .to_string();
    assert!(error.contains("NeedsLogin"));
    let portal = syxt::events_from_todo_body(200, "<html>webvpn 退出登录</html>", false)
        .unwrap_err()
        .to_string();
    assert!(!portal.contains("NeedsLogin"), "{portal}");
    let form = syxt::events_from_todo_body(200, "<html><input type=\"password\"></html>", false)
        .unwrap_err()
        .to_string();
    assert!(form.contains("NeedsLogin"), "{form}");
}

#[test]
fn settings_pages_refresh_one_section_at_a_time() {
    let refresh = ui::section_commands(2)[0].0;
    assert!(ui::section_commands(0)
        .iter()
        .all(|(id, label)| *id != refresh && !label.contains("刷新")));
    assert_eq!(ui::section_commands(1)[0], (refresh, "刷新微信"));
    assert_eq!(ui::section_commands(2)[0], (refresh, "刷新 QQ"));
    assert_eq!(ui::section_commands(3)[0], (refresh, "刷新课程"));
    assert!(ui::section_commands(4).contains(&(refresh, "刷新全部")));
    assert_eq!(ui::section_commands(5)[0], (refresh, "刷新公开活动"));
    let accounts: Vec<_> = ui::section_commands(4)
        .iter()
        .map(|(_, label)| *label)
        .collect();
    assert!(accounts.contains(&"添加订阅"));
    assert!(accounts.contains(&"读取所选"));
    assert!(!accounts.iter().any(|s| s.contains("手动日期")));
    assert_eq!(
        ui::section_commands(6)
            .iter()
            .map(|(_, label)| *label)
            .collect::<Vec<_>>(),
        ["刷新待办", "连接思源学堂", "启用 / 停用"]
    );
    assert_eq!(
        ui::section_commands(7)
            .iter()
            .map(|(_, label)| *label)
            .collect::<Vec<_>>(),
        ["读取本学期课表"]
    );
    assert_ne!(ui::section_commands(7)[0].0, refresh);
}

#[test]
fn syxt_todos_keep_returned_deadlines_and_submission_state() {
    assert_eq!(
        syxt::todos_url(),
        "https://webvpn.xjtu.edu.cn/https/77726476706e69737468656265737421fcfa52d23f3a7c45300d8db9d6562d/api/todos?no-intercept=true"
    );
    assert!(syxt::login_url().ends_with("/user/index"));
    let script =
        include_str!("../assets/syxt_todos.js").replace("__SYXT_TODO_URL__", &syxt::todos_url());
    assert!(!script.contains("__SYXT_TODO_URL__"));
    let body = r#"{
        "todo_list": [
            {"id": 7, "title": "请提交报告", "course_name": " 高数 ", "type": "homework", "course_id": 15, "end_time": "2026-11-20T23:30:00+08:00", "start_time": "2026-11-01T08:00:00+08:00", "is_closed": true, "user_submit_count": 0},
            {"id": "8", "title": "只有日期", "type": "exam", "end_time": "2026-11-21"},
            {"id": 9, "title": "没有截止", "course_name": "英语", "type": "forum"},
            {"id": 7, "title": "已交的另一类", "type": "exam", "user_submit_count": 1, "end_time": "2026-11-20T16:00:00Z"},
            {"id": 10, "title": "已交作业", "type": "homework", "submitted": false, "submission_status": "已提交", "end_time": "2026-11-20T16:00:00"}
        ]
    }"#;
    let events = syxt::events_from_todo_body(200, body, false).unwrap();
    assert_eq!(events.len(), 5);
    assert_eq!(events[0].title, "高数 · 请提交报告");
    assert_eq!(events[0].status, "active");
    assert!(events[0].end.is_none());
    assert!(events[0].start.is_some());
    assert_eq!(events[0].notes, "作业");
    assert_eq!(events[0].id, "syxt:homework:7");
    assert!(events[0]
        .source_url
        .contains("/course/15/learning-activity#/7"));
    let zone = chrono_tz::Asia::Shanghai;
    let day = date("2026-11-20");
    assert!(events[0].overlaps(day, day + Duration::days(1), zone));
    assert!(!events[0].overlaps(day + Duration::days(1), day + Duration::days(2), zone));
    assert!(events[1].deadline.as_ref().unwrap().date_only);
    assert!(events[1].overlaps(date("2026-11-21"), date("2026-11-22"), zone));
    assert!(!events[1].overlaps(day, day + Duration::days(1), zone));
    assert!(events[2].deadline.is_none());
    assert!(events[2].end.is_none());
    assert!(!events[2].overlaps(day, day + Duration::days(1), zone));
    assert_eq!(events[2].title, "英语 · 没有截止");
    assert_eq!(events[3].id, "syxt:exam:7");
    assert_eq!(events[3].status, "completed");
    assert_eq!(events[4].status, "completed");
    let zulu = events[3]
        .deadline
        .as_ref()
        .unwrap()
        .timestamp(zone)
        .unwrap();
    let local = events[4]
        .deadline
        .as_ref()
        .unwrap()
        .timestamp(zone)
        .unwrap();
    assert_eq!(zulu - local, 8 * 60 * 60);
    assert!(
        syxt::events_from_todo_body(200, r#"{"todo_list":[]}"#, false)
            .unwrap()
            .is_empty()
    );
    assert!(
        syxt::events_from_todo_body(200, r#"{"todo_list":null}"#, false)
            .unwrap_err()
            .to_string()
            .contains("缺失")
    );
    assert!(
        syxt::events_from_todo_body(200, r#"{"todo_list":[]}"#, true)
            .unwrap_err()
            .to_string()
            .contains("不完整")
    );
    assert!(syxt::events_from_todo_body(401, "no", false)
        .unwrap_err()
        .to_string()
        .contains("NeedsLogin"));
    assert!(
        syxt::events_from_todo_body(200, "<html>统一身份认证 登录</html>", false)
            .unwrap_err()
            .to_string()
            .contains("NeedsLogin")
    );
    assert!(syxt::events_from_todo_body(200, r#"{"todo_list":[{"id":1,"title":"a","type":"homework"},{"id":1,"title":"b","type":"homework"}]}"#, false).unwrap_err().to_string().contains("重复"));
    assert!(syxt::events_from_todo_body(
        200,
        r#"{"todo_list":[{"id":1,"type":"homework"}]}"#,
        false
    )
    .unwrap_err()
    .to_string()
    .contains("缺少标题"));
    let mut rows = Vec::new();
    for id in 0..=500 {
        rows.push(json!({"id": id, "title": "t", "type": "homework"}));
    }
    let overflow = json!({"todo_list": rows}).to_string();
    assert!(syxt::events_from_todo_body(200, &overflow, false)
        .unwrap_err()
        .to_string()
        .contains("上限"));
    let mut settings = Settings::defaults();
    let sample = events[0].clone();
    assert!(settings.event_visible(&sample));
    settings.syxt = false;
    assert!(!settings.event_visible(&sample));
    assert!(settings.event_visible(&event("", "2026-12-31")));
    assert!(!deepseek::exposed_to_model(&sample));
    assert!(deepseek::exposed_to_model(&event("", "2026-12-31")));
}

#[test]
fn syxt_commit_completes_rows_that_left_and_keeps_manual_ones() {
    let mut db = store();
    let open = syxt_saved("1", "active");
    let mut edited = open.clone();
    edited.manually_edited = true;
    assert!(db.commit_syxt(std::slice::from_ref(&edited)).is_err());
    assert!(db.events().unwrap().is_empty());
    let stay = syxt_saved("2", "active");
    let manual = syxt_saved("3", "active");
    let dismissed = syxt_saved("4", "dismissed");
    db.commit_syxt(&[open.clone(), stay.clone(), manual.clone()])
        .unwrap();
    let mut kept = db
        .events()
        .unwrap()
        .into_iter()
        .find(|event| event.id.ends_with(":3"))
        .unwrap();
    kept.manually_edited = true;
    db.save_event(&kept).unwrap();
    db.save_event(&dismissed).unwrap();
    db.commit_syxt(std::slice::from_ref(&stay)).unwrap();
    let status = |db: &Store, suffix: &str| {
        db.events()
            .unwrap()
            .into_iter()
            .find(|event| event.id.ends_with(suffix))
            .unwrap()
            .status
    };
    assert_eq!(status(&db, ":1"), "completed");
    assert_eq!(status(&db, ":2"), "active");
    assert_eq!(status(&db, ":3"), "active");
    assert_eq!(status(&db, ":4"), "dismissed");
    db.commit_syxt(&[open, stay]).unwrap();
    assert_eq!(status(&db, ":1"), "active");
    db.commit_syxt(&[]).unwrap();
    assert_eq!(status(&db, ":1"), "completed");
    assert_eq!(status(&db, ":2"), "completed");
    assert_eq!(status(&db, ":3"), "active");
    assert_eq!(status(&db, ":4"), "dismissed");
}

fn syxt_saved(id: &str, status: &str) -> Event {
    let body = format!(
        r#"{{"todo_list":[{{"id":"{id}","title":"作业","course_name":"高数","type":"homework","end_time":"2026-11-20T16:00:00+08:00"}}]}}"#
    );
    let mut event = syxt::events_from_todo_body(200, &body, false)
        .unwrap()
        .pop()
        .unwrap();
    event.status = status.into();
    event
}

fn box_word(text: &str, cx: i32, cy: i32) -> jwxt::Word {
    jwxt::Word {
        text: text.into(),
        x: cx - 20,
        y: cy - 8,
        w: 40,
        h: 16,
    }
}

fn calendar_words(second_gap: bool) -> Vec<jwxt::Word> {
    let mut words = vec![
        box_word("2026-2027", 200, 10),
        box_word("9月", 220, 40),
        box_word("10月", 300, 40),
        box_word("2月", 520, 40),
        box_word("3月", 640, 40),
        box_word("周次", 30, 400),
        box_word("放假", 200, 160),
    ];
    for (index, label) in [
        "星期一",
        "星期二",
        "星期三",
        "星期四",
        "星期五",
        "星期六",
        "星期日",
    ]
    .iter()
    .enumerate()
    {
        words.push(box_word(label, 30, 100 + 40 * index as i32));
    }
    let mut fill = |monday: NaiveDate, columns: &[i32], shift: bool| {
        for (week, x) in columns.iter().enumerate() {
            let mut start = monday + Duration::days(7 * week as i64);
            if shift && week > 0 {
                start += Duration::days(7);
            }
            for day in 0..7 {
                let date = start + Duration::days(day);
                words.push(box_word(&date.day().to_string(), *x, 100 + 40 * day as i32));
            }
            words.push(box_word(&(week as u8 + 1).to_string(), *x, 400));
        }
    };
    fill(date("2026-09-14"), &[200, 240, 280, 320], second_gap);
    fill(date("2027-02-22"), &[520, 600, 640, 680], false);
    words
}

fn four_weeks(monday: &str) -> jwxt::Semester {
    let monday = date(monday);
    jwxt::Semester {
        weeks: (0..4)
            .map(|week| {
                let start = monday + Duration::days(7 * week);
                let mut days = [start; 7];
                for (offset, day) in days.iter_mut().enumerate() {
                    *day = start + Duration::days(offset as i64);
                }
                jwxt::TeachingWeek { days }
            })
            .collect(),
    }
}

fn class_row(name: &str, weeks: &str, day: u8, start: u8, end: u8) -> serde_json::Value {
    json!({
        "KCM": name,
        "SKZC": weeks,
        "SKXQ": day,
        "KSJC": start,
        "JSJC": end,
        "JASMC": "主楼A",
        "SKJS": "张老师"
    })
}

fn class_events(rows: &[serde_json::Value], now: &str) -> Vec<Event> {
    jwxt::meetings_to_events(
        rows,
        &four_weeks("2026-09-14"),
        "2026-2027-1",
        date(now).and_hms_opt(8, 0, 0).unwrap(),
    )
    .unwrap()
}

#[test]
fn jwxt_saved_session_parses_the_timetable_without_opening_a_browser() {
    let term = r#"{"datas":{"dqxnxq":{"rows":[{"DM":"2026-2027-1"}]}}}"#;
    let schedule = r#"{"datas":{"xskcb":{"rows":[
        {"KCM":"登录设计","SKZC":"11","SKXQ":1,"KSJC":1,"JSJC":2,"JASMC":"主楼","SKJS":"张"},
        {"KCM":"实验","SKZC":[0,1],"SKXQ":"3","KSJC":"5","JSJC":"6","JASMC":"","SKJS":""}
    ]}}}"#;
    let start = r#"{"datas":{"cxjcs":{"rows":[{"XQKSRQ":"2026-09-14 00:00:00"}]}}}"#;
    let value = jwxt::timetable_from_bodies(200, term, 200, schedule, Some(start)).unwrap();
    assert_eq!(value["ready"], true);
    assert_eq!(value["login"], false);
    assert_eq!(value["term"], "2026-2027-1");
    assert_eq!(value["termStart"], "2026-09-14 00:00:00");
    assert_eq!(value["rows"][0]["KCM"], "登录设计");
    assert_eq!(value["rows"][0]["SKZC"], "11");
    assert_eq!(value["rows"][1]["SKZC"][1], 1);
    assert!(
        jwxt::timetable_from_bodies(200, term, 200, schedule, None).unwrap()["termStart"]
            .as_str()
            .unwrap()
            .is_empty()
    );
    let login =
        jwxt::timetable_from_bodies(200, "<html>统一身份认证 登录</html>", 200, schedule, None)
            .unwrap_err()
            .to_string();
    assert!(login.contains("NeedsLogin"));
    let redirected = jwxt::timetable_from_bodies(302, "", 200, schedule, None)
        .unwrap_err()
        .to_string();
    assert!(redirected.contains("NeedsLogin"));
    let odd = jwxt::timetable_from_bodies(400, "not-json", 200, schedule, None)
        .unwrap_err()
        .to_string();
    assert!(!odd.contains("NeedsLogin"));
    let mut many = Vec::new();
    for _ in 0..301 {
        many.push(json!({"KCM":"课","SKZC":"1","SKXQ":1,"KSJC":1,"JSJC":1}));
    }
    let crowded = json!({"datas":{"xskcb":{"rows":many}}}).to_string();
    assert_eq!(
        jwxt::timetable_from_bodies(200, term, 200, &crowded, None).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        300
    );
    assert_eq!(
        jwxt::merge_set_cookies(
            "JSESSIONID=old; route=1",
            &[
                "JSESSIONID=new; Path=/; HttpOnly".into(),
                "bad name=no".into(),
                "MOD_AUTH_CAS=abc".into()
            ]
        )
        .unwrap(),
        "JSESSIONID=new; route=1; MOD_AUTH_CAS=abc"
    );
    assert_eq!(
        jwxt::merge_set_cookies("route=1", &["JSESSIONID=a\nb; Path=/".into()]).unwrap(),
        "route=1"
    );
    assert!(jwxt::merge_set_cookies("", &["JSESSIONID=a\nb".into()]).is_none());
    let root = std::env::temp_dir().join(format!("calendar-jwxt-session-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = crate::config::Paths { root: root.clone() };
    std::fs::create_dir_all(paths.profile("jwxt")).unwrap();
    assert!(jwxt::timetable_from_saved_session(&paths).is_none());
    assert_eq!(
        jwxt::session_file(&paths),
        paths.profile("jwxt").join("session.protected")
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn school_channels_use_webvpn() {
    let todos = syxt::todos_url();
    assert_eq!(
        syxt::webvpn_url("https://lms.xjtu.edu.cn/api/todos?no-intercept=true").unwrap(),
        todos
    );
    assert_eq!(
        syxt::webvpn_url("https://LMS.XJTU.EDU.CN/api/todos?no-intercept=true").unwrap(),
        todos
    );
    assert_eq!(todos.matches("77726476706e69737468656265737421").count(), 1);
    assert!(todos.contains("fcfa52d23f3a7c45300d8db9d6562d"));
    assert_eq!(syxt::webvpn_url(&todos).unwrap(), todos);
    assert_eq!(
        syxt::webvpn_url("https://webvpn.xjtu.edu.cn/https/not-a-cipher/user/index").unwrap(),
        "https://webvpn.xjtu.edu.cn/https/not-a-cipher/user/index"
    );

    let jwxt_page = syxt::webvpn_url(jwxt::TIMETABLE_URL).unwrap();
    let dean_page = syxt::webvpn_url(jwxt::CALENDAR_PAGE).unwrap();
    assert!(jwxt_page.starts_with("https://webvpn.xjtu.edu.cn/https/"));
    assert!(dean_page.starts_with("https://webvpn.xjtu.edu.cn/https/"));
    assert!(jwxt_page.contains("/jwapp/sys/wdkb/*default/index.do"));
    assert!(dean_page.ends_with("/xxfw/xl.htm"));
    assert!(!jwxt_page.contains("jwxt.xjtu.edu.cn"));
    assert!(!dean_page.contains("dean.xjtu.edu.cn"));
    assert!(!jwxt_page.contains("https-443"));
    assert_ne!(jwxt_page, dean_page);
    let jwxt_cipher = jwxt_page
        .trim_start_matches("https://webvpn.xjtu.edu.cn/https/")
        .split('/')
        .next()
        .unwrap();
    let dean_cipher = dean_page
        .trim_start_matches("https://webvpn.xjtu.edu.cn/https/")
        .split('/')
        .next()
        .unwrap();
    assert_eq!(jwxt_cipher.len(), 64);
    assert_eq!(dean_cipher.len(), 64);
    assert!(jwxt_cipher.starts_with("77726476706e69737468656265737421"));
    assert_ne!(jwxt_cipher, dean_cipher);

    let explicit = syxt::webvpn_url("https://dean.xjtu.edu.cn:443/xxfw/xl.htm").unwrap();
    assert_eq!(explicit, dean_page);
    let custom = syxt::webvpn_url("https://jwxt.xjtu.edu.cn:8443/jwapp/a").unwrap();
    assert!(custom.starts_with("https://webvpn.xjtu.edu.cn/https-8443/"));
    assert!(custom.ends_with("/jwapp/a"));
    assert!(!custom.contains("jwxt.xjtu.edu.cn"));
    let http_image = syxt::webvpn_url("http://dean.xjtu.edu.cn/old.jpg").unwrap();
    assert!(http_image.starts_with("https://webvpn.xjtu.edu.cn/http/"));
    assert!(http_image.ends_with("/old.jpg"));
    assert_ne!(
        http_image,
        syxt::webvpn_url("https://dean.xjtu.edu.cn/old.jpg").unwrap()
    );
    let fragment = syxt::webvpn_url("https://dean.xjtu.edu.cn/xxfw/xl.htm#top").unwrap();
    assert!(!fragment.contains('#'));
    assert!(fragment.ends_with("/xxfw/xl.htm"));
    let apex = syxt::webvpn_url("https://xjtu.edu.cn/").unwrap();
    assert!(apex.starts_with("https://webvpn.xjtu.edu.cn/https/"));
    assert!(!apex.contains("://xjtu.edu.cn"));

    assert!(syxt::webvpn_url("https://example.com/").is_err());
    assert!(syxt::webvpn_url("ftp://jwxt.xjtu.edu.cn/a").is_err());
    assert!(syxt::webvpn_url("https://user:pass@jwxt.xjtu.edu.cn/").is_err());
    assert!(syxt::webvpn_url("http://webvpn.xjtu.edu.cn/").is_err());
    assert!(syxt::webvpn_url("https://webvpn.xjtu.edu.cn.evil.com/").is_err());
    assert!(syxt::webvpn_url("https://notxjtu.edu.cn/").is_err());
    assert!(syxt::webvpn_url("https://xjtu.edu.cn.evil.com/").is_err());

    let script = jwxt::timetable_script();
    let origin = syxt::webvpn_url("https://jwxt.xjtu.edu.cn/")
        .unwrap()
        .trim_end_matches('/')
        .to_string();
    assert!(script.contains(&origin));
    assert!(script.contains("location.hostname !== \"webvpn.xjtu.edu.cn\""));
    assert!(!script.contains("jwxt.xjtu.edu.cn"));
    assert!(!script.contains("https://jwxt.xjtu.edu.cn"));
    assert_eq!(jwxt::COOKIE_HOST, syxt::COOKIE_HOST);
    let portal = "https://webvpn.xjtu.edu.cn/login?cas_login=true";
    let portal_slash = "https://webvpn.xjtu.edu.cn/login/";
    let cas = "https://webvpn.xjtu.edu.cn/https/abc/cas/login?service=jwxt";
    let app = "https://webvpn.xjtu.edu.cn/https/abc/jwapp/sys/wdkb/*default/index.do";
    assert_eq!(
        browser::jwxt_ticket_on_login("jwxt", portal, true, false),
        browser::JwxtTicket::ClearOnce
    );
    assert_eq!(
        browser::jwxt_ticket_on_login("jwxt", portal_slash, true, false),
        browser::JwxtTicket::ClearOnce
    );
    assert_eq!(
        browser::jwxt_ticket_on_login("jwxt", cas, true, false),
        browser::JwxtTicket::Keep
    );
    assert_eq!(
        browser::jwxt_ticket_on_login("jwxt", app, true, false),
        browser::JwxtTicket::Keep
    );
    assert_eq!(
        browser::jwxt_ticket_on_login("jwxt", "https://webvpn.xjtu.edu.cn/loginfoo", true, false),
        browser::JwxtTicket::Keep
    );
    assert_eq!(
        browser::jwxt_ticket_on_login("jwxt", "http://webvpn.xjtu.edu.cn/login", true, false),
        browser::JwxtTicket::Keep
    );
    assert_eq!(
        browser::jwxt_ticket_on_login("jwxt", "https://login.xjtu.edu.cn/cas/login", true, false),
        browser::JwxtTicket::Keep
    );
    assert_eq!(
        browser::jwxt_ticket_on_login("jwxt", portal, true, true),
        browser::JwxtTicket::Keep
    );
    assert_eq!(
        browser::jwxt_ticket_on_login("jwxt", portal, false, false),
        browser::JwxtTicket::Keep
    );
    assert_eq!(
        browser::jwxt_ticket_on_login("syxt", portal, true, false),
        browser::JwxtTicket::Keep
    );
}

#[test]
fn timetable_uses_the_calendar_week_and_the_bell_schedule() {
    let script = jwxt::timetable_script();
    assert!(script.contains("/jwapp/sys/wdkb/modules/jshkcb/dqxnxq.do"));
    assert!(script.contains("/jwapp/sys/wdkb/modules/xskcb/xskcb.do"));
    assert!(script.contains("/jwapp/sys/wdkb/modules/jshkcb/cxjcs.do"));
    assert!(script.contains("job.started = false"));
    assert!(script.contains("JSON.parse"));
    assert!(script.contains("AbortController"));
    assert!(script.contains("window.__sifmoFilled"));
    assert!(script.contains("/jwapp/"));
    let login_gate = script.find("/login").expect("login gate");
    let fetch_start = script.find("job.started = true").expect("fetch");
    assert!(login_gate < fetch_start);
    assert!(!script.contains("loginFailed"));
    assert!(!script.contains("jwxt.xjtu.edu.cn"));
    assert!(script.contains("webvpn.xjtu.edu.cn"));
    assert!(!script.to_ascii_lowercase().contains("password"));
    assert_eq!(
        jwxt::parse_term("2026-2027-1").unwrap(),
        ("2026-2027".into(), 0)
    );
    assert_eq!(jwxt::parse_term("2026-2027-3").unwrap().1, 2);
    assert!(jwxt::parse_term("2026-2028-1").is_err());
    assert!(jwxt::parse_term("2026-2027-4").is_err());
    assert!(jwxt::parse_term("2026-2027-1%").is_err());
    let monday = date("2026-09-14");
    assert!(jwxt::term_start_agrees(monday, date("2026-09-12")));
    assert!(jwxt::term_start_agrees(monday, date("2026-09-14")));
    assert!(jwxt::term_start_agrees(monday, date("2026-09-20")));
    assert!(!jwxt::term_start_agrees(monday, date("2026-09-11")));
    assert!(!jwxt::term_start_agrees(monday, date("2026-09-21")));
    let mismatch = jwxt::reject_term_start(monday, date("2026-09-07"))
        .unwrap_err()
        .to_string();
    assert!(mismatch.contains("2026-09-14"));
    assert!(mismatch.contains("2026-09-07"));
    assert!(!jwxt::summer_timetable(date("2026-04-30")));
    assert!(jwxt::summer_timetable(date("2026-05-01")));
    assert!(jwxt::summer_timetable(date("2026-09-30")));
    assert!(!jwxt::summer_timetable(date("2026-10-01")));
    assert_eq!(jwxt::period_bounds(5, false).unwrap(), (14, 0, 14, 50));
    assert_eq!(jwxt::period_bounds(5, true).unwrap(), (14, 30, 15, 20));
    assert_eq!(jwxt::period_bounds(11, false).unwrap(), (21, 10, 22, 0));
    assert_eq!(jwxt::period_bounds(11, true).unwrap(), (21, 40, 22, 30));
    assert!(jwxt::period_bounds(0, false).is_err());
    assert!(jwxt::period_bounds(12, true).is_err());

    let semesters = jwxt::teaching_semesters(&calendar_words(false), "2026-2027").unwrap();
    assert_eq!(semesters.len(), 2);
    assert_eq!(semesters[0].weeks[0].days[0], date("2026-09-14"));
    assert_eq!(semesters[0].weeks[1].days[0], date("2026-09-21"));
    assert_eq!(semesters[1].weeks[0].days[0], date("2027-02-22"));
    assert!(jwxt::semester_at(&semesters, 2)
        .unwrap_err()
        .to_string()
        .contains("小学期"));
    assert!(jwxt::teaching_semesters(&calendar_words(true), "2026-2027")
        .unwrap_err()
        .to_string()
        .contains("相差 7 天"));
    let mut wrong_day = calendar_words(false);
    let monday_cell = wrong_day
        .iter_mut()
        .find(|word| word.text == "14" && word.x == 180)
        .unwrap();
    monday_cell.text = "2".into();
    let repaired = jwxt::teaching_semesters(&wrong_day, "2026-2027").unwrap();
    assert_eq!(repaired[0].weeks[0].days[0], date("2026-09-14"));
    assert_eq!(repaired[0].weeks[0].days[6], date("2026-09-20"));
    let mut broken = calendar_words(false);
    for word in &mut broken {
        if word.x == 180 && matches!(word.text.as_str(), "14" | "15" | "16") {
            word.text = "x".into();
        }
    }
    assert!(jwxt::teaching_semesters(&broken, "2026-2027")
        .unwrap_err()
        .to_string()
        .contains("没有读出日期"));
    let mut wrong_year = calendar_words(false);
    wrong_year[0].text = "2025-2026".into();
    assert!(jwxt::teaching_semesters(&wrong_year, "2026-2027")
        .unwrap_err()
        .to_string()
        .contains("2025-2026"));
    let mut skipped = calendar_words(false);
    let fourth = skipped
        .iter_mut()
        .find(|word| word.text == "4" && word.y == 392 && word.x == 300)
        .unwrap();
    fourth.text = "5".into();
    assert!(jwxt::teaching_semesters(&skipped, "2026-2027")
        .unwrap_err()
        .to_string()
        .contains("不是从第 1 周连续"));
    let mut short = calendar_words(false);
    short.retain(|word| !(word.y == 392 && word.x >= 260));
    assert!(jwxt::teaching_semesters(&short, "2026-2027").is_err());

    let images = jwxt::parse_calendar_images(
        r#"<a href="../2026-2027.jpg" title="2026-2027学年校历"><img src="a"></a>
           <a href="../2025-2026-new.png"><img></a>
           <a href="http://dean.xjtu.edu.cn/old.jpg"><img alt="校历"></a>
           <a href="notes.htm">文字</a>"#,
        jwxt::CALENDAR_PAGE,
    );
    assert_eq!(images[0].year.as_deref(), Some("2026-2027"));
    assert_eq!(images[1].year.as_deref(), Some("2025-2026"));
    assert_eq!(images[2].year.as_deref(), Some("2024-2025"));
    assert!(images[2].url.starts_with("https://"));
    let picked = jwxt::calendar_image(&images, "2026-2027").unwrap();
    assert!(picked.url.ends_with("2026-2027.jpg"));
    assert!(jwxt::calendar_image(&images, "2030-2031").is_err());

    let rows = [
        class_row("高等数学", "1100", 1, 1, 2),
        class_row("高等数学", "1100", 1, 1, 2),
        class_row("大学物理", "0010", 3, 5, 6),
    ];
    let events = class_events(&rows, "2026-09-01");
    assert_eq!(events.len(), 3);
    let math = events
        .iter()
        .find(|event| event.title == "高等数学" && event.notes.contains("第1周"))
        .unwrap();
    assert_eq!(math.category, Category::Course);
    assert!(math.on_calendar());
    assert!(math.tracks_completion());
    assert!(!math.is_hotspot());
    assert!(math.deadline.is_none());
    assert!(!math.start.as_ref().unwrap().date_only);
    assert!(math
        .start
        .as_ref()
        .unwrap()
        .value
        .contains("T08:00:00+08:00"));
    assert!(math.end.as_ref().unwrap().value.contains("T09:50:00+08:00"));
    assert!(math.notes.contains("2026-2027学年第一学期"));
    assert!(math.notes.contains("主楼A"));
    assert!(math.notes.contains("张老师"));
    assert!(math.id.starts_with("jwxt:2026-2027-1:"));
    assert_eq!(math.source_ids, vec!["jwxt:2026-2027-1".to_string()]);
    let zone = chrono_tz::Asia::Shanghai;
    assert_eq!(
        math.marks_on(date("2026-09-14"), zone).span_label(),
        Some("开始-结束")
    );
    assert!(!math.marks_on(date("2026-09-15"), zone).visible());
    assert_eq!(
        events
            .iter()
            .filter(|event| event.title == "高等数学")
            .count(),
        2
    );
    let physics = events
        .iter()
        .find(|event| event.title == "大学物理")
        .unwrap();
    assert!(physics
        .start
        .as_ref()
        .unwrap()
        .value
        .contains("T14:30:00+08:00"));
    assert!(physics
        .end
        .as_ref()
        .unwrap()
        .value
        .contains("T16:20:00+08:00"));
    assert!(physics.notes.contains("第3周"));
    let ended = class_events(&rows, "2026-10-01");
    assert!(ended.iter().all(|event| event.status == "completed"));
    let boundary = jwxt::meetings_to_events(
        &[class_row("高等数学", "1000", 1, 1, 1)],
        &four_weeks("2026-09-14"),
        "2026-2027-1",
        date("2026-09-14").and_hms_opt(8, 50, 0).unwrap(),
    )
    .unwrap();
    assert_eq!(boundary[0].status, "active");
    let winter = jwxt::meetings_to_events(
        &[class_row("线代", "0001", 1, 5, 5)],
        &four_weeks("2026-09-14"),
        "2026-2027-1",
        date("2026-09-01").and_hms_opt(8, 0, 0).unwrap(),
    )
    .unwrap();
    assert!(winter[0]
        .start
        .as_ref()
        .unwrap()
        .value
        .contains("T14:00:00+08:00"));
    assert!(jwxt::meetings_to_events(
        &[class_row("高等数学", "0000", 1, 1, 2)],
        &four_weeks("2026-09-14"),
        "2026-2027-1",
        date("2026-09-01").and_hms_opt(8, 0, 0).unwrap(),
    )
    .unwrap_err()
    .to_string()
    .contains("没有标出上课周"));
    assert!(jwxt::meetings_to_events(
        &[class_row("高等数学", "00001", 1, 1, 2)],
        &four_weeks("2026-09-14"),
        "2026-2027-1",
        date("2026-09-01").and_hms_opt(8, 0, 0).unwrap(),
    )
    .unwrap_err()
    .to_string()
    .contains("不在校历"));
    assert!(jwxt::meetings_to_events(
        &[class_row("高等数学", "1000", 1, 3, 2)],
        &four_weeks("2026-09-14"),
        "2026-2027-1",
        date("2026-09-01").and_hms_opt(8, 0, 0).unwrap(),
    )
    .unwrap_err()
    .to_string()
    .contains("结束节次早于开始节次"));
    let masked = jwxt::meetings_to_events(
        &[json!({"KCM":"英语","SKZC":[0,1],"SKXQ":"2","KSJC":"11","JSJC":"11","JASMC":"","SKJS":""})],
        &four_weeks("2026-09-14"),
        "2026-2027-1",
        date("2026-09-01").and_hms_opt(8, 0, 0).unwrap(),
    )
    .unwrap();
    assert_eq!(masked.len(), 1);
    assert!(masked[0]
        .start
        .as_ref()
        .unwrap()
        .value
        .contains("2026-09-22T21:40:00+08:00"));
    assert!(!deepseek::exposed_to_model(&masked[0]));
}

#[test]
fn timetable_import_replaces_one_term_and_keeps_manual_edits() {
    let mut db = store();
    let first = class_events(
        &[
            class_row("高等数学", "1000", 1, 1, 2),
            class_row("大学物理", "0100", 3, 5, 6),
        ],
        "2026-09-01",
    );
    db.commit_jwxt("2026-2027-1", &first).unwrap();
    db.commit_jwxt("2026-2027-1", &first).unwrap();
    assert_eq!(db.events().unwrap().len(), 2);
    let mut edited = db
        .events()
        .unwrap()
        .into_iter()
        .find(|event| event.title == "高等数学")
        .unwrap();
    edited.notes = "改过地点".into();
    edited.manually_edited = true;
    db.save_event(&edited).unwrap();
    let again = class_events(&[class_row("高等数学", "1000", 1, 1, 2)], "2026-09-01");
    db.commit_jwxt("2026-2027-1", &again).unwrap();
    let saved = db.events().unwrap();
    let math = saved
        .iter()
        .find(|event| event.title == "高等数学")
        .unwrap();
    assert_eq!(math.notes, "改过地点");
    assert_eq!(math.status, "active");
    let physics = saved
        .iter()
        .find(|event| event.title == "大学物理")
        .unwrap();
    assert_eq!(physics.status, "completed");
    let other = class_events(&[class_row("线代", "1000", 2, 1, 1)], "2026-09-01");
    let mut other = other;
    for event in &mut other {
        event.id = event.id.replacen("2026-2027-1", "2026-2027-2", 2);
        event.source_ids = vec!["jwxt:2026-2027-2".into()];
    }
    db.commit_jwxt("2026-2027-2", &other).unwrap();
    db.commit_jwxt("2026-2027-1", &again).unwrap();
    assert_eq!(
        db.events()
            .unwrap()
            .iter()
            .filter(|event| event.title == "线代" && event.status == "active")
            .count(),
        1
    );
    assert!(db.commit_jwxt("2026-2027-1", &[]).is_err());
    assert_eq!(db.events().unwrap().len(), 3);
    let mut duplicate = again.clone();
    duplicate.push(again[0].clone());
    assert!(db.commit_jwxt("2026-2027-1", &duplicate).is_err());
    assert!(db.commit_jwxt("2026-2027-9", &again).is_err());
}

#[test]
fn exam_schedule_keeps_returned_time_and_place() {
    let now = date("2026-12-08").and_hms_opt(8, 0, 0).unwrap();
    let body = json!({
        "datas": {"wdksap": {"rows": [
            {"KCM":"高等数学","KSSJMS":"2026-12-20 14:00-16:00","JASMC":"主楼A-201","ZWH":"16"},
            {"KCM":"大学物理","KSSJMS":"2026-12-20 14：00—16：00(第5-8节)","JASMC":"中二-101"},
            {"KCM":"线代","KSSJMS":"2026-12-21 9: 00-11: 00","JASMC":"主楼B"},
            {"KCM":"电路","KSSJMS":"２０２６-１２-２０　０８：００－１０：００","JASMC":"西一-201"},
            {"KCM":"补考","KSSJMS":"2026-12-01 08:00-10:00","JASMC":"主楼G"},
            {"KCM":"边界","KSSJMS":"2026-12-08 07:00-08:00","JASMC":"主楼H"},
            {"KCM":"英语","KSSJMS":"待定","JASMC":"主楼C"},
            {"KCM":"化学","KSSJMS":"2026-12-22 08:00-10:00","JASMC":"待定"},
            {"KCM":"生物","KSSJMS":"2026-12-22","JASMC":"主楼D"},
            {"KCM":"体育","KSSJMS":"2026-12-22 08:00-08:00","JASMC":"主楼E"},
            {"KCM":"政治","KSSJMS":"2026-12-22 23:00-24:00","JASMC":"主楼F"},
            {"KCM":"空地点","KSSJMS":"2026-12-22 08:00-10:00","JASMC":""},
            {"KCM":"其他学期","KSSJMS":"2026-12-20 14:00-16:00","JASMC":"主楼I","XNXQDM":"2025-2026-1"},
            class_row("普通上课", "1000", 1, 1, 2),
            {"KCM":"成绩行","CJ":"90","XF":"4","JASMC":"主楼J"}
        ]}}
    })
    .to_string();
    let exams = jwxt::exams_from_body(200, &body, "2026-2027-1", now).unwrap();
    let mut titles: Vec<_> = exams.iter().map(|event| event.title.clone()).collect();
    let mut expected = vec![
        "高等数学考试 · 主楼A-201".to_string(),
        "大学物理考试 · 中二-101".to_string(),
        "线代考试 · 主楼B".to_string(),
        "电路考试 · 西一-201".to_string(),
        "补考考试 · 主楼G".to_string(),
        "边界考试 · 主楼H".to_string(),
    ];
    titles.sort();
    expected.sort();
    assert_eq!(titles, expected);
    let math = exams
        .iter()
        .find(|event| event.title.starts_with("高等数学"))
        .unwrap();
    assert_eq!(math.category, Category::Exam);
    assert_eq!(math.notes, "主楼A-201");
    assert!(!math.notes.contains("16"));
    assert!(!math.title.contains("16"));
    assert!(math.deadline.is_none());
    assert!(!math.has_deadline());
    assert!(math
        .start
        .as_ref()
        .unwrap()
        .value
        .contains("2026-12-20T14:00:00+08:00"));
    assert!(math
        .end
        .as_ref()
        .unwrap()
        .value
        .contains("2026-12-20T16:00:00+08:00"));
    assert_eq!(math.status, "active");
    assert!(math.overlaps(
        date("2026-12-20"),
        date("2026-12-21"),
        chrono_tz::Asia::Shanghai
    ));
    assert!(!math.overlaps(
        date("2026-12-19"),
        date("2026-12-20"),
        chrono_tz::Asia::Shanghai
    ));
    assert!(!deepseek::exposed_to_model(math));
    assert!(math.id.starts_with("jwxt-exam:2026-2027-1:"));
    let physics = exams
        .iter()
        .find(|event| event.title.starts_with("大学物理"))
        .unwrap();
    assert!(physics
        .start
        .as_ref()
        .unwrap()
        .value
        .contains("2026-12-20T14:00:00+08:00"));
    assert_eq!(physics.notes, "中二-101");
    let algebra = exams
        .iter()
        .find(|event| event.title.starts_with("线代"))
        .unwrap();
    assert!(algebra
        .start
        .as_ref()
        .unwrap()
        .value
        .contains("2026-12-21T09:00:00+08:00"));
    assert!(algebra
        .end
        .as_ref()
        .unwrap()
        .value
        .contains("2026-12-21T11:00:00+08:00"));
    let circuit = exams
        .iter()
        .find(|event| event.title.starts_with("电路"))
        .unwrap();
    assert!(circuit
        .start
        .as_ref()
        .unwrap()
        .value
        .contains("2026-12-20T08:00:00+08:00"));
    let makeup = exams
        .iter()
        .find(|event| event.title.starts_with("补考"))
        .unwrap();
    assert_eq!(makeup.status, "completed");
    let edge = exams
        .iter()
        .find(|event| event.title.starts_with("边界"))
        .unwrap();
    assert_eq!(edge.status, "active");
    assert!(titles.iter().all(|title| {
        !title.contains("英语")
            && !title.contains("化学")
            && !title.contains("生物")
            && !title.contains("体育")
            && !title.contains("政治")
            && !title.contains("空地点")
            && !title.contains("其他学期")
            && !title.contains("普通上课")
            && !title.contains("成绩行")
            && !title.contains("张老师")
    }));
    let again = jwxt::exams_from_body(200, &body, "2026-2027-1", now).unwrap();
    assert_eq!(again[0].id, exams[0].id);
    assert!(
        jwxt::exams_from_body(200, "<html>统一身份认证 登录</html>", "2026-2027-1", now)
            .unwrap_err()
            .to_string()
            .contains("NeedsLogin")
    );
    assert!(jwxt::exams_from_body(302, "", "2026-2027-1", now).is_err());
    assert!(jwxt::exams_from_body(200, r#"{"datas":{}}"#, "2026-2027-1", now).is_err());
    assert!(jwxt::exams_from_body(
        200,
        r#"{"datas":{"wdksap":{"rows":null}}}"#,
        "2026-2027-1",
        now
    )
    .is_err());
    assert!(jwxt::exams_from_body(
        200,
        r#"{"datas":{"wdksap":{"rows":[]}}}"#,
        "2026-2027-1",
        now
    )
    .unwrap()
    .is_empty());
    let crowded = json!({"datas":{"wdksap":{"rows": vec![
        json!({"KCM":"高等数学","KSSJMS":"2026-12-20 14:00-16:00","JASMC":"主楼A-201"});
        201
    ]}}})
    .to_string();
    assert!(jwxt::exams_from_body(200, &crowded, "2026-2027-1", now)
        .unwrap_err()
        .to_string()
        .contains("行数异常"));

    let mut db = store();
    db.commit_jwxt_exams("2026-2027-1", &exams).unwrap();
    let course = class_events(&[class_row("普通上课", "1000", 1, 1, 2)], "2026-09-01");
    db.commit_jwxt("2026-2027-1", &course).unwrap();
    assert!(db
        .events()
        .unwrap()
        .iter()
        .any(|event| event.id == math.id && event.status == "active"));
    let mut edited = db
        .events()
        .unwrap()
        .into_iter()
        .find(|event| event.id == math.id)
        .unwrap();
    edited.notes = "改过地点".into();
    edited.manually_edited = true;
    db.save_event(&edited).unwrap();
    let kept: Vec<_> = exams
        .iter()
        .filter(|event| event.id != math.id && event.id != physics.id)
        .cloned()
        .collect();
    db.commit_jwxt_exams("2026-2027-1", &kept).unwrap();
    let saved = db.events().unwrap();
    let edited = saved.iter().find(|event| event.id == math.id).unwrap();
    assert_eq!(edited.notes, "改过地点");
    assert_eq!(edited.status, "active");
    let dropped = saved.iter().find(|event| event.id == physics.id).unwrap();
    assert_eq!(dropped.status, "completed");
    assert!(saved
        .iter()
        .any(|event| event.title == "普通上课" && event.status == "active"));
    db.commit_jwxt_exams("2026-2027-1", &[]).unwrap();
    let saved = db.events().unwrap();
    assert_eq!(
        saved
            .iter()
            .find(|event| event.id == math.id)
            .unwrap()
            .status,
        "active"
    );
    assert!(saved
        .iter()
        .filter(|event| event.id.starts_with("jwxt-exam:") && event.id != math.id)
        .all(|event| event.status == "completed"));
    assert!(saved
        .iter()
        .any(|event| event.title == "普通上课" && event.status == "active"));
    let mut duplicate = kept.clone();
    if let Some(first) = kept.first() {
        duplicate.push(first.clone());
        assert!(db.commit_jwxt_exams("2026-2027-1", &duplicate).is_err());
    }
    assert!(db.commit_jwxt_exams("2026-2027-9", &kept).is_err());
}
