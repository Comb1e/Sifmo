use super::*;

#[test]
fn registry_is_complete_and_unique() {
    let r = registry();
    assert_eq!(r.providers.len(), 20);
    assert_eq!(
        r.reference_revision,
        "d243d970af87e13a243b005d6af73d0375050486"
    );
    let ids: std::collections::HashSet<_> = r.providers.iter().map(|p| &p.id).collect();
    assert_eq!(ids.len(), 20);
    assert_eq!(r.card_height, 34);
}
#[test]
fn grok_expiry_is_not_a_reset_or_renewal() {
    let m=readers::grok_membership(&json!({"subscriptions":[{"status":"SUBSCRIPTION_STATUS_ACTIVE","billingPeriodEnd":"2030-12-01T00:00:00Z","cancelAtPeriodEnd":true}]})).unwrap();
    assert!(m.expires_at.is_some());
    assert!(m.renews_at.is_none());
    assert!(readers::grok_membership(&json!({"subscriptions":[{"status":"SUBSCRIPTION_STATUS_ACTIVE","billingPeriodEnd":"2030-12-01T00:00:00Z","cancelAtPeriodEnd":false,"stripe":{"cancelAtPeriodEnd":true}}]})).is_err());
}

#[test]
fn built_in_collectors_use_real_response_shapes_and_keep_unknown_resets() {
    let date = "2030-12-01T00:00:00Z";
    let cases = [
        (
            "deepseek",
            json!({"balance_infos":[{"currency":"CNY","total_balance":"0"}]}),
            Some(0.0),
        ),
        ("stepfun", json!({"balance":"19.50"}), Some(19.5)),
        (
            "siliconflow",
            json!({"data":{"totalBalance":"7.2"}}),
            Some(7.2),
        ),
        (
            "openrouter",
            json!({"data":{"total_credits":10,"total_usage":12}}),
            Some(-2.0),
        ),
        ("novita", json!({"availableBalance":12345}), Some(1.2345)),
        (
            "zhipu_balance",
            json!({"success":true,"data":{"availableBalance":2,"balance":5}}),
            Some(2.0),
        ),
        (
            "claude",
            json!({"five_hour":{"utilization":12.0,"resets_at":date},"seven_day":{"utilization":18.0,"resets_at":null}}),
            None,
        ),
        (
            "gemini",
            json!({"buckets":[{"modelId":"gemini-pro","remainingFraction":0.7,"resetTime":date}]}),
            None,
        ),
        (
            "agy",
            json!({"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"id":"gemini-weekly","remaining_fraction":0.5,"reset_time":date}]}]}}}),
            None,
        ),
        (
            "copilot",
            json!({"copilot_plan":"individual","quota_reset_date":"2030-12-01","quota_snapshots":{"premium_interactions":{"entitlement":300,"remaining":200}}}),
            Some(200.0),
        ),
        (
            "kimi",
            json!({"usage":{"limit":100,"remaining":90,"resetTime":date},"limits":[{"detail":{"limit":10,"remaining":5}}]}),
            None,
        ),
        (
            "zhipu",
            json!({"success":true,"data":{"limits":[{"type":"TOKENS_LIMIT","unit":6,"number":7,"percentage":20,"nextResetTime":1922313600000i64}]}}),
            None,
        ),
        (
            "zhipu_team",
            json!({"success":true,"data":{"limits":[{"type":"TOKENS_LIMIT","unit":3,"percentage":20}]}}),
            None,
        ),
        (
            "minimax",
            json!({"base_resp":{"status_code":0},"model_remains":[{"model_name":"video","current_interval_remaining_percent":99},{"model_name":"general","current_interval_remaining_percent":20,"current_weekly_status":2,"current_weekly_remaining_percent":0,"end_time":1922313600000i64}]}),
            None,
        ),
        (
            "zenmux",
            json!({"success":true,"data":{"quota_5_hour":{"usage_percentage":0.25,"resets_at":date},"plan":{"tier":"Max"}}}),
            None,
        ),
        (
            "opencode_go",
            json!({"usage":{"rolling":{"percent":20,"resetsAt":date},"weekly":{"percent":0}}}),
            None,
        ),
        (
            "ollama_cloud",
            json!({"included":{"balance_usd":18,"allowance_usd":20,"period":{"until":date}}}),
            Some(18.0),
        ),
        (
            "volcengine",
            json!({"Result":{"AFPFiveHour":{"Quota":100,"Used":10,"ResetTime":1922313600}}}),
            None,
        ),
    ];
    for (kind, body, remaining) in cases {
        let s = readers::parse(kind, &body).unwrap_or_else(|e| panic!("{kind}: {e}"));
        assert!(!s.metrics.is_empty(), "{kind}");
        assert_eq!(s.metrics[0].remaining, remaining, "{kind}");
        assert!(
            s.membership.expires_at.is_none(),
            "quota periods must never become expiry: {kind}"
        );
        assert!(
            readers::parse(kind, &json!({})).is_err(),
            "empty response must not become zero: {kind}"
        );
    }
    let cmd=readers::command_code_parse(&json!({"credits":{"monthlyCredits":8,"purchasedCredits":3,"freeCredits":1},"windowLimits":{"limited":true,"weekly":{"used":20,"cap":100,"resetAt":date}}}),&json!({"totalCost":5})).unwrap();
    assert_eq!(cmd.metrics[0].remaining, Some(12.0)); // These are already the remaining credits.
    assert!(readers::command_code_parse(&json!({}), &json!({"totalCost":0})).is_err());
    let codex=crate::accounts::parse_codex_limits(&json!({"rateLimits":{"primary":{"windowDurationMins":300,"resetsAt":1922313600},"secondary":{"windowDurationMins":10080,"resetsAt":1922313600}}}),"fixture",100).unwrap();
    assert_eq!(from_legacy(&codex).metrics.len(), 1);
    assert_eq!(from_legacy(&codex).metrics[0].window_minutes, Some(10080));
    let mut legacy = codex.clone();
    legacy.resets.push(Quota {
        id: "old-five-hour".into(),
        label: "旧数据".into(),
        resets_at: 1922313600,
        window_minutes: Some(300),
        used_percent: Some(10.0),
    });
    assert_eq!(from_legacy(&legacy).metrics.len(), 1);
}

#[test]
fn membership_states_dates_and_account_selection_are_not_guessed() {
    let mut v = json!({"accounts":{"selected":{"account":{"account_id":"selected"},"entitlement":{"has_active_subscription":true,"is_delinquent":false,"cancels_at":null,"renews_at":"2030-12-01T00:00:00Z","expires_at":"2030-12-01T06:00:00Z"},"last_active_subscription":{"will_renew":true}}}});
    let m = readers::codex_membership(&v, "selected").unwrap();
    assert!(m.renews_at.is_some());
    assert!(m.expires_at.is_none());
    assert!(readers::codex_membership(&v, "default").is_err());
    v["accounts"]["selected"]["account"]["account_id"] = "another".into();
    assert!(readers::codex_membership(&v, "selected").is_err());
    v["accounts"]["selected"]["account"]["account_id"] = "selected".into();
    for renewal in [Value::Null, json!(false), json!("true"), json!(1)] {
        v["accounts"]["selected"]["last_active_subscription"]["will_renew"] = renewal;
        assert!(readers::codex_membership(&v, "selected").is_err());
    }
    let item = json!({"status":"SUBSCRIPTION_STATUS_ACTIVE","billingPeriodEnd":"2030-12-01T00:00:00Z","cancelAtPeriodEnd":false});
    let m = readers::grok_membership(&json!({"subscriptions":[item.clone()]})).unwrap();
    assert!(m.renews_at.is_some());
    assert!(m.expires_at.is_none());
    assert!(readers::grok_membership(&json!({"subscriptions":[item.clone(),item]})).is_err());
    assert!(
        readers::grok_membership(&json!({"subscriptions":[]}))
            .unwrap()
            .verified
    );
    assert!(readers::grok_membership(&json!({"subscriptions":[{"status":"SUBSCRIPTION_STATUS_ACTIVE","billingPeriodEnd":"2030-12-01T00:00:00Z"}]})).is_err());
    let date =
        readers::web_membership(&json!({"ready":true,"expires_at":"2030-12-01","renews_at":null}))
            .unwrap();
    assert!(date.expires_at.unwrap().date_only);
    assert!(readers::web_membership(&json!({"ready":true})).is_err());
    assert!(
        readers::web_membership(&json!({"ready":true,"expires_at":null,"renews_at":null}))
            .unwrap()
            .verified
    );
}

fn db() -> Store {
    Store::open(std::path::Path::new(":memory:")).unwrap()
}
fn entry(id: &str) -> Entry {
    Entry {
        id: id.into(),
        provider: "grok".into(),
        ..Default::default()
    }
}
fn snapshot(id: &str, identity: &str) -> Snapshot {
    Snapshot {
        entry_id: id.into(),
        identity: identity.into(),
        fetched_at: 100,
        metrics: vec![Metric {
            id: "weekly".into(),
            resets_at: Some(1922313600),
            used_percent: Some(25.0),
            ..Default::default()
        }],
        membership: Membership {
            expires_at: Some(Moment::instant(1924992000)),
            verified: true,
            observed_at: 90,
            source: "fixture".into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn accounts_are_isolated_and_partial_failure_retains_verified_dates() {
    let db = db();
    let one = entry("one");
    let two = entry("two");
    db.commit_subscription(&one, &snapshot("one", "alice"))
        .unwrap();
    db.commit_subscription(&two, &snapshot("two", "bob"))
        .unwrap();
    assert_eq!(db.subscriptions().unwrap().len(), 2);
    assert_eq!(db.events().unwrap().len(), 4);
    db.commit_subscription(&one, &snapshot("one", "alice"))
        .unwrap();
    assert_eq!(db.events().unwrap().len(), 4);
    let mut usage = snapshot("one", "alice");
    usage.membership = Membership {
        unavailable: "timeout".into(),
        ..Default::default()
    };
    usage.fetched_at = 200;
    db.commit_subscription(&one, &usage).unwrap();
    let saved = db
        .subscriptions()
        .unwrap()
        .into_iter()
        .find(|s| s.entry_id == "one")
        .unwrap();
    assert_eq!(saved.membership.observed_at, 90);
    assert!(saved.membership.expires_at.is_some());
    assert_eq!(saved.fetched_at, 200);
    db.fail_subscription(&one, "NeedsLogin", "expired").unwrap();
    assert!(db.subscriptions().unwrap()[0].stale);
    assert!(db
        .commit_subscription(&one, &snapshot("one", "bob"))
        .is_err());
    let mut empty = snapshot("one", "alice");
    empty.membership = Membership {
        verified: true,
        observed_at: 300,
        ..Default::default()
    };
    db.commit_subscription(&one, &empty).unwrap();
    assert!(db.subscriptions().unwrap()[0]
        .membership
        .expires_at
        .is_none());
    assert_eq!(
        db.events()
            .unwrap()
            .iter()
            .filter(|e| e.status == "active" && e.category == Category::Membership)
            .count(),
        1
    );
}

#[test]
fn reset_precision_visibility_and_elapsed_labels_survive_boundaries() {
    let s=readers::parse("copilot",&json!({"quota_reset_date":"2030-12-01","quota_snapshots":{"premium":{"entitlement":300,"remaining":0}}})).unwrap();
    assert!(s.metrics[0].reset_date.as_ref().unwrap().date_only);
    assert!(s.metrics[0].resets_at.is_none());
    let e = entry("fixture");
    let events = s.events(&e);
    assert!(events[0].deadline.as_ref().unwrap().date_only);
    let mut settings = Settings::defaults();
    settings.subscriptions.push(e);
    assert!(settings.event_visible(&events[0]));
    settings.subscriptions[0].visible = false;
    assert!(settings.event_visible(&events[0]));
    settings.subscriptions[0].enabled = false;
    assert!(!settings.event_visible(&events[0]));
    let mut old = snapshot("fixture", "a");
    old.metrics[0].resets_at = Some(100);
    assert!(old.reset_line(101).unwrap().contains("已过"));
    assert_eq!(old.metrics[0].resets_at, Some(100));
    let unlimited = readers::parse(
        "copilot",
        &json!({"quota_snapshots":{"chat":{"unlimited":true}}}),
    )
    .unwrap();
    assert_eq!(unlimited.summary(101), "不限量");
    assert_eq!(
        timestamp(&json!(1922313600000i64)),
        timestamp(&json!(1922313600))
    );
    assert!(timestamp(&json!("2030-12-01 00:00")).is_none());
}

#[test]
fn migration_retries_without_losing_legacy_dates_or_user_events() {
    let db = db();
    let e = entry("legacy-grok");
    let a = AccountSnapshot {
        provider: "Grok".into(),
        account: "alice".into(),
        resets: vec![Quota {
            id: "credits".into(),
            label: "额度".into(),
            resets_at: 1922313600,
            window_minutes: None,
            used_percent: Some(10.0),
        }],
        membership_date: Some(Moment::instant(1924992000)),
        membership_kind: "expiry".into(),
        ..Default::default()
    };
    db.account(&a).unwrap();
    let mut s = from_legacy(&a);
    s.entry_id = e.id.clone();
    assert!(!s.membership.verified);
    db.migrate_subscription(&e, &s).unwrap();
    let count = db.events().unwrap().len();
    db.migrate_subscription(&e, &s).unwrap();
    assert_eq!(db.events().unwrap().len(), count);
    assert_eq!(
        db.accounts().unwrap()[0]
            .membership_date
            .as_ref()
            .unwrap()
            .value,
        a.membership_date.unwrap().value
    );
    assert_eq!(
        db.events()
            .unwrap()
            .iter()
            .filter(|e| e.status == "active")
            .count(),
        1
    );
    assert_eq!(db.subscriptions().unwrap()[0].membership.expires_at, None);
    db.reset_subscription(&e.id).unwrap();
    assert!(db.subscriptions().unwrap().is_empty());
    let archived: String = db
        .db
        .query_row(
            "SELECT value FROM meta WHERE key='archived-subscription:legacy-grok'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(archived.contains("alice"));
}

#[test]
fn signing_matches_independent_python_hmac_control() {
    let now = DateTime::parse_from_rfc3339("2024-06-21T06:30:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let (authorization, date, sha) = readers::volc_signature(
        "AKLTtest",
        "secretkey",
        "cn-beijing",
        "Action=GetAFPUsage&Region=cn-beijing&Version=2024-01-01",
        now,
    );
    assert_eq!(date, "20240621T063000Z");
    assert_eq!(
        sha,
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert!(authorization
        .ends_with("Signature=2f47d2ac02366c4e72d0f6836bcc4abbb43c79889f887efab928733564979ce8"));
}

#[test]
fn invalid_billing_event_rolls_back_the_whole_snapshot() {
    let db = db();
    let entry = entry("rollback");
    let original = snapshot(&entry.id, "alice");
    db.commit_subscription(&entry, &original).unwrap();
    let before = db.events().unwrap().len();
    let mut invalid = original.clone();
    invalid.fetched_at += 1;
    invalid.membership.expires_at = Some(Moment {
        value: "not-a-date".into(),
        date_only: false,
    });
    assert!(db.commit_subscription(&entry, &invalid).is_err());
    assert_eq!(
        db.subscriptions().unwrap()[0].fetched_at,
        original.fetched_at
    );
    assert_eq!(db.events().unwrap().len(), before);
}

#[test]
fn same_email_does_not_allow_another_codex_workspace_to_replace_dates() {
    let db = db();
    let mut entry = entry("codex-team");
    entry.provider = "codex".into();
    let mut original = snapshot(&entry.id, "same@example.test");
    original.account_id = "workspace-one".into();
    db.commit_subscription(&entry, &original).unwrap();
    let mut other = original.clone();
    other.account_id = "workspace-two".into();
    assert!(db.commit_subscription(&entry, &other).is_err());
    assert_eq!(db.subscriptions().unwrap()[0].account_id, "workspace-one");
    db.reset_subscription(&entry.id).unwrap();
    entry.revision += 1;
    other.revision = entry.revision;
    db.commit_subscription(&entry, &other).unwrap();
    assert_eq!(db.subscriptions().unwrap()[0].account_id, "workspace-two");
}

#[test]
fn placeholder_resets_and_real_billing_periods_stay_distinct() {
    let s = readers::parse(
        "opencode_go",
        &json!({"usage":{"weekly":{"percent":0,"resetsAt":"2030-12-01T00:00:00Z"}}}),
    )
    .unwrap();
    assert!(s.metrics[0].resets_at.is_none());
    let s = readers::parse("ollama_cloud",&json!({"included":{"balance_usd":18,"allowance_usd":20,"period":{"until":"2030-12-01T00:00:00Z"}}})).unwrap();
    assert_eq!(s.metrics[0].used_percent, Some(10.0));
    assert!(s.metrics[0].resets_at.is_some());
    assert!(s.membership.expires_at.is_none());
}

#[test]
fn weekly_cards_show_whole_hours_and_keep_elapsed_resets() {
    let mut s = snapshot("weekly", "alice");
    let at = s.metrics[0].resets_at.unwrap();
    s.metrics[0].window_minutes = Some(CODEX_WEEKLY_WINDOW_MINUTES);
    for (now, label) in [
        (at - 36 * 3600 - 1, "周重置还剩 36 h"),
        (at - 3600, "周重置还剩 1 h"),
        (at - 3599, "周重置还剩 <1 h"),
        (at, "周重置已过"),
        (at + 1, "周重置已过"),
    ] {
        assert_eq!(s.reset_line(now).as_deref(), Some(label));
    }
    s.metrics[0].window_minutes = Some(300);
    assert_eq!(s.reset_line(at - 3599).as_deref(), Some("重置 12/01 08:00"));
    s.metrics[0].window_minutes = None;
    assert_eq!(s.reset_line(at - 3599).as_deref(), Some("周重置还剩 <1 h"));
    s.metrics[0].resets_at = None;
    s.metrics[0].reset_date = Some(Moment {
        value: "2030-12-01".into(),
        date_only: true,
    });
    assert_eq!(s.reset_line(at - 3599).as_deref(), Some("周重置 12/01"));
}

#[test]
fn renewal_uses_the_beijing_calendar_day_and_expiry_keeps_its_time() {
    let mut s = snapshot("renewal", "alice");
    let renews_at = Moment {
        value: "2030-11-30T16:09:44Z".into(),
        date_only: false,
    };
    s.membership.renews_at = Some(renews_at.clone());
    s.membership.expires_at = None;
    assert_eq!(s.membership_line().as_deref(), Some("续费 12/01"));
    assert!(details(&entry("renewal"), &s).contains("自动续费：12/01\n"));
    assert_eq!(s.membership.renews_at, Some(renews_at.clone()));
    s.membership.expires_at = Some(renews_at);
    s.membership.unavailable = "timeout".into();
    assert_eq!(
        s.membership_line().as_deref(),
        Some("到期 12/01 00:09 缓存")
    );
    assert!(details(&entry("renewal"), &s).contains("访问到期：2030-12-01 00:09:44\n"));
}

#[test]
fn pure_balance_cards_and_details_omit_billing_fields() {
    let mut entry = entry("cash");
    entry.provider = "deepseek".into();
    assert!(entry.balance_only(&Snapshot::default()));
    let s = readers::parse(
        "deepseek",
        &json!({"balance_infos":[{"currency":"CNY","total_balance":"0"}]}),
    )
    .unwrap();
    assert!(entry.balance_only(&s));
    assert_eq!(s.card_summary(&entry, 100), "余 0.00 CNY");
    let body = details(&entry, &s);
    assert!(body.contains("余额：0.00 CNY"));
    for label in ["重置", "访问到期", "自动续费", "会员"] {
        assert!(!body.contains(label), "{body}");
    }

    entry.provider = "zhipu".into();
    assert!(entry.balance_only(&s));
    let mut plan = s;
    plan.metrics[0].resets_at = Some(1922313600);
    assert!(!entry.balance_only(&plan));
    plan.metrics[0].resets_at = None;
    plan.membership.renews_at = Some(Moment::instant(1922313600));
    assert!(!entry.balance_only(&plan));
}

#[test]
fn card_metadata_fits_on_one_line_at_four_dpi_scales() {
    use windows::{
        core::PCWSTR,
        Win32::{Foundation::SIZE, Graphics::Gdi::*},
    };
    let family = crate::platform::wide("Noto Serif SC");
    unsafe {
        let dc = CreateCompatibleDC(None);
        assert!(!dc.0.is_null());
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            let font = CreateFontW(
                -(11.0 * scale) as i32,
                0,
                0,
                0,
                700,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH.0 as u32 | FF_ROMAN.0 as u32,
                PCWSTR(family.as_ptr()),
            );
            let old = SelectObject(dc, font.into());
            for text in [
                "余 100% · 周重置还剩 168 h · 续费 12/31 缓存",
                "余 100% · 重置 12/31 23:59 · 到期 01/01 00:09 缓存",
                "余 123.45 CNY 缓存",
            ] {
                let mut extent = SIZE::default();
                GetTextExtentPoint32W(dc, &text.encode_utf16().collect::<Vec<_>>(), &mut extent)
                    .unwrap();
                let max_width = (Settings::defaults().widget_width - 108) as f32 * scale;
                assert!(
                    extent.cx <= max_width as i32,
                    "{scale}: {text} ({} > {max_width})",
                    extent.cx
                );
                assert!(
                    extent.cy <= (19.0 * scale) as i32,
                    "{scale}: line height {}",
                    extent.cy
                );
            }
            SelectObject(dc, old);
            DeleteObject(font.into()).unwrap();
        }
        DeleteDC(dc).unwrap();
    }
}
