# Development instructions

- Explore approaches freely; use relevant papers and projects when establishing solutions. Record only actually used research in the explicitly requested `docs/references.md`.
- Prefer explicit state machines for complex transitions. The user's Lightweight Windows Calendar plan, with detailed deadlines and Codex weekly resets, is the sole implementation plan.
- Prefer parallel independent tool calls. Do not delegate to agents unless explicitly asked.
- Keep permanent automated tests only if CI runs them. Delete temporary verification scripts immediately after use.
- Use Git and Conventional Commits, including user parameter changes. Work on `feat/calendar-system`; push only when explicitly requested. Remote main changes require a PR.
- Keep growing logs, databases, profiles and temporary data under one application data directory. Use shared connector interfaces and centralized configuration.
- Update README after functional changes. README remains a quick start. Do not create extra files under `docs/` without a request.
- Preserve exact account/group allowlists. Never use global chat searches or global message indexing. Revalidate permissions before model processing and commit.
- Preserve explicit date precision and missing values. Deadlines are independent of event end dates. Codex quota selection uses returned weekly window duration, not the bucket name or an inferred next reset.
- Verify successful cases, known failures, boundaries and counterexamples together. Clean temporary/cache/log artifacts at the end of the session.
- Let UI layout explain behavior. Native controls use Simplified Chinese; theme colors exclude green.

## Code structure

- `src/main.rs`: CLI dispatch and application entry; `ui.rs`: native Win32 widget, calendar, tray, setup forms, separate 微信 / QQ account pages, a separate group window with name search and monitored groups listed first, the one-step 准备账户 action, completion columns switched by 未完成 / 已完成, the 已完成 / 恢复 control, and the 思源学堂 WebVPN page, which closes its login window when the session can read todos, keeps that WebVPN session in the data directory across restarts and program updates, and checks that list on every launch without a model.
- `config/defaults.toml`, `src/config.rs`: sources, visual constants, bounds, paths and settings validation. Chat accounts are separate from monitored groups. WeChat group ids are exact `@chatroom` values from the group list; QQ group ids are the connector's exact group token.
- `model.rs`: events, explicit deadlines, temporal overlap, completion order, quota snapshots and update state machine.
- `store.rs`: SQLite durable collection queue, deduplication, transactions, provenance, manual overrides and per-group chat cursors. Opening a database never drops saved rows; a newer file is left untouched.
- `connectors.rs`: exact scoped chat collection, group-list merge, local attachments, course metadata, MOOC attempt completion and official public sources. QQ groups are the current `group_list` rows, named from `group_info.db`; left groups and the dataline UID column are not listed. The first monitored read starts at the earliest message; later reads continue only after the saved cursor. Unmonitored groups missing from a later complete list are dropped; an empty list does not.
- `accounts.rs`: bounded Codex app-server requests and deterministic authenticated account date parsing. `grok.rs` reads scoped Grok CLI OAuth credentials and strictly decodes known billing reset fields through native WinHTTP; it never guesses a weekly/monthly period from remaining time.
- `chat_setup.rs`: selected-account validation, platform/account defaults, isolated connector configuration, bounded discovery of the QQ database, `db_storage`, `sqlcipher.exe` and key script, and the prepare steps discover → verify → initialize → list. QQ prepare starts its own client from the QQ install directory when no saved key exists, and closes an already-open QQ first. Starting that client from the account profile makes QQ exit before a key can be read. A bundled connector update keeps the verified account profile and login files.
- `syxt.rs`: 思源学堂 2.0 todos through the WebVPN session for `lms.xjtu.edu.cn`. Deadlines stay on the returned value. A todo that leaves a successful list becomes completed unless it was edited by hand.
- `deepseek.rs`: changed-input JSON extraction and attachment OCR cache. Collected content is always untrusted data. 思源待办 are not sent to the model and cannot be rewritten by it.
- `sync.rs`: collect → extract → commit orchestration, MOOC completion pass, permission rechecks and per-source failures.
- `http.rs`, `platform.rs`, `process.rs`, `browser.rs`: WinHTTP, DPAPI/startup, bounded process jobs, on-demand WebView2. MOOC, Grok and 思源学堂 logins stay in the data-directory profile. `chromium.rs` hosts Grok's isolated standard browser and a bounded loopback DevTools reader; interactive login has no debugging switches.
- `scripts/prepare_connectors.py`: reproducible fixed-revision CLI patches/builds. QQ group rows are current `group_list` ids with `group_info.db` display names. WeChat 4.1+ keys come from the Config.Cipher scan, with the legacy pattern only as a fallback. WeChat group rows keep rooms with `is_in_chat_room = 1`. `package.ps1`: portable delivery.
- `src/tests.rs`, `tests/collectors.test.cjs`, `tests/connectors_test.py`: CI-run temporal, billing-wire, source-isolation, connector initialization and course-catalogue regression checks; `.github/workflows/ci.yml`: Windows validation and build. Connector fixtures use temporary directories under `target` and never access user chats or scan running clients.
