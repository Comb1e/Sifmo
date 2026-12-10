use crate::{
    config::*,
    model::*,
    platform::{self, wide},
    store::Store,
};
use anyhow::{bail, Context, Result};
use chrono::{Datelike, Duration, NaiveDate, Utc};
use std::{collections::HashMap, path::PathBuf};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{
            LibraryLoader::*,
            RemoteDesktop::{
                WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
                NOTIFY_FOR_THIS_SESSION,
            },
            Threading::*,
        },
        UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};

const FINISHED: u32 = WM_APP + 1;
const TRAY: u32 = WM_APP + 2;
const SHOW: u32 = 101;
const MONTH: u32 = 102;
const REFRESH: u32 = 103;
const WIDGET_REFRESH: u32 = 106;
const SETTINGS: u32 = 104;
const QUIT: u32 = 105;
const GENERAL: u32 = 201;
const ADD_GROUP: u32 = 202;
const ADD_COURSE: u32 = 203;
const EDIT_SOURCE: u32 = 204;
const TOGGLE_SOURCE: u32 = 205;
const LOGIN_MOOC: u32 = 206;
const LOGIN_GROK: u32 = 207;
const PREPARE_ACCOUNT: u32 = 211;
const DATA_DIR: u32 = 212;
const BILLING: u32 = 213;
const COURSE_PICKER: u32 = 214;
const DISCOVER_COURSES: u32 = 215;
const SAVE_COURSES: u32 = 216;
const REFRESH_CODEX: u32 = 217;
const VERIFY_API: u32 = 218;
const REFRESH_GROK: u32 = 219;
const CHAT_SETUP: u32 = 220;
const LIST_GROUPS: u32 = 222;
const OPEN_GROUPS: u32 = 223;
const GROUP_SEARCH: u32 = 224;
const GROUP_LIST: u32 = 225;
const LOGIN_SYXT: u32 = 226;
const REFRESH_SECTION: u32 = 227;
const IMPORT_TIMETABLE: u32 = 228;
const SOURCE_SECTION: u32 = 230;
const ADD_SUB: u32 = 240;
const SUB_CONNECT: u32 = 241;
const SUB_REFRESH: u32 = 242;
const SUB_BILLING: u32 = 243;
const SUB_DETAILS: u32 = 244;
const SUB_VISIBLE: u32 = 245;
const SUB_UP: u32 = 246;
const SUB_DOWN: u32 = 247;
const SUB_REMOVE: u32 = 248;
const SOURCE_DONE: u32 = WM_APP + 3;
const SYXT_DONE: u32 = WM_APP + 4;
const SOURCE_STATUS: u32 = WM_APP + 5;
const SAVE: u32 = 301;
const CANCEL: u32 = 302;
const NEW_EVENT: u32 = 401;
const REVIEW: u32 = 402;
const BACK: u32 = 501;
const NEXT: u32 = 502;
const TODAY: u32 = 503;
const SHOW_OPEN: u32 = 504;
const SHOW_DONE: u32 = 505;
const SHOW_HOT: u32 = 506;
const SHOW_AGENDA: u32 = 507;
const SHOW_STATUS: u32 = 107;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatusView {
    All,
    Wechat,
    Qq,
    Mooc,
    Accounts,
    Public,
}
pub(crate) fn status_view(message: &str) -> Option<StatusView> {
    Some(match message {
        "更新未完成" | "读取未完成" => StatusView::All,
        "微信未完成" => StatusView::Wechat,
        "QQ 未完成" => StatusView::Qq,
        "课程未完成" => StatusView::Mooc,
        "账户日期未完成" => StatusView::Accounts,
        "公开活动未完成" => StatusView::Public,
        _ => return None,
    })
}
pub(crate) fn failure_rows(
    settings: &Settings,
    statuses: &[(String, String, String)],
    view: StatusView,
) -> Vec<String> {
    statuses
        .iter()
        .filter(|(scope, state, _)| {
            state != "Ok" && state != "Running" && scope_in_status(settings, scope, view)
        })
        .map(|(scope, state, message)| {
            format!(
                "{}  [{}]  {message}",
                source_status_name(settings, scope),
                source_state_label(state).unwrap_or(state)
            )
        })
        .collect()
}
fn scope_in_status(settings: &Settings, scope: &str, view: StatusView) -> bool {
    match view {
        StatusView::All => !matches!(scope, "ChatInit" | "ChatList" | "DeepSeek"),
        StatusView::Wechat => scope.starts_with("wechat:") || scope.starts_with("account:wechat:"),
        StatusView::Qq => scope.starts_with("qq:") || scope.starts_with("account:qq:"),
        StatusView::Mooc => scope.starts_with("mooc:") || scope == "MOOC",
        StatusView::Accounts => {
            scope.starts_with("subscription:") || scope == "Codex" || scope == "Grok"
        }
        StatusView::Public => settings
            .public_sources
            .iter()
            .any(|source| source.id == scope),
    }
}
fn source_status_name(settings: &Settings, scope: &str) -> String {
    if let Some(entry) = settings.subscriptions.iter().find(|e| e.scope() == scope) {
        return entry.name();
    }
    if let Some(group) = settings.groups.iter().find(|group| group.scope() == scope) {
        let provider = if group.provider == "qq" {
            "QQ"
        } else {
            "微信"
        };
        return format!("{provider} · {}", group.name);
    }
    if let Some(course) = settings
        .courses
        .iter()
        .find(|course| format!("mooc:{}:{}", course.id, course.term_id) == scope)
    {
        return format!("MOOC · {}", course.name);
    }
    if let Some(source) = settings
        .public_sources
        .iter()
        .find(|source| source.id == scope)
    {
        return source.name.clone();
    }
    match scope {
        "Codex" => "Codex".into(),
        "Grok" => "Grok".into(),
        "syxt" => "思源学堂".into(),
        "jwxt" => "本研课表".into(),
        "MOOC" => "MOOC".into(),
        _ if scope.starts_with("wechat:") => "微信".into(),
        _ if scope.starts_with("qq:") => "QQ".into(),
        _ if scope.starts_with("mooc:") => "MOOC".into(),
        _ => scope.to_string(),
    }
}
pub(crate) fn source_state_label(state: &str) -> Option<&'static str> {
    Some(match state {
        "NeedsLogin" => "请登录",
        "NeedsSetup" => "待配置",
        "Failed" => "失败",
        "Ok" => "已同步",
        "Incomplete" => "未完成",
        "Running" => "正在分析",
        _ => return None,
    })
}
fn post_source_status(hwnd: isize) {
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut _)),
            SOURCE_STATUS,
            WPARAM(0),
            LPARAM(0),
        );
    }
}
fn source_work_scope(kind: u32) -> &'static str {
    match kind {
        DISCOVER_COURSES | LOGIN_MOOC => "MOOC",
        LOGIN_GROK | REFRESH_GROK => "Grok",
        LOGIN_SYXT => "syxt",
        IMPORT_TIMETABLE => "jwxt",
        VERIFY_API => "DeepSeek",
        PREPARE_ACCOUNT => "ChatInit",
        LIST_GROUPS => "ChatList",
        _ => "Codex",
    }
}

#[derive(Clone)]
enum Action {
    Command(u32),
    Day(NaiveDate),
    Edit(String),
    Open(String),
    Complete(String),
    Subscription(String),
}
#[derive(Clone)]
struct Hit {
    rect: RECT,
    action: Action,
}
#[derive(Clone)]
enum FormAction {
    General,
    PickSubscription,
    Subscription(Option<usize>, String),
    ChatAccount(Option<usize>, String),
    ChatSetup(usize),
    Course(Option<usize>),
    Event(Option<String>),
}
struct Field {
    label: String,
    value: String,
    secret: bool,
    multi: bool,
    choices: Vec<(String, String)>,
}
impl Field {
    fn new(label: &str, value: impl ToString) -> Self {
        Self {
            label: label.into(),
            value: value.to_string(),
            secret: false,
            multi: false,
            choices: vec![],
        }
    }
    fn choice(label: &str, value: impl ToString, options: &[(&str, &str)]) -> Self {
        let mut f = Self::new(label, value);
        f.choices = options
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        f
    }
}
struct Form {
    action: FormAction,
    controls: Vec<HWND>,
    choices: Vec<Vec<(String, String)>>,
}
struct App {
    paths: Paths,
    settings: Settings,
    db: Store,
    widget: HWND,
    hotkey_window: HWND,
    calendar: HWND,
    settings_window: HWND,
    form_window: HWND,
    form: Option<Form>,
    events: Vec<Event>,
    subscriptions: Vec<crate::subscriptions::Snapshot>,
    first_subscription: usize,
    subscription_area: RECT,
    hits: HashMap<isize, Vec<Hit>>,
    selected: NaiveDate,
    month: NaiveDate,
    scroll: i32,
    agenda_scroll: i32,
    widget_column: ScheduleColumn,
    calendar_column: ScheduleColumn,
    clock_minute: i64,
    review: bool,
    busy: bool,
    refresh_pending: bool,
    message: String,
    failure_filter: Option<StatusView>,
    instance: HINSTANCE,
    source_list: HWND,
    source_keys: Vec<(String, usize)>,
    control_fonts: HashMap<u32, HFONT>,
    settings_section: usize,
    settings_buttons: Vec<(u32, HWND)>,
    course_window: HWND,
    course_list: HWND,
    course_rows: Vec<usize>,
    group_window: HWND,
    group_list: HWND,
    group_search: HWND,
    group_caption: HWND,
    group_account: Option<(String, String)>,
    group_rows: Vec<usize>,
}
static mut APP: *mut App = std::ptr::null_mut();
static mut TASKBAR_CREATED: u32 = 0;
/// A window counts as visible only when its rectangle meets the work area.
/// Touching an edge is still off-screen: the next hotkey brings it back.
pub(crate) fn work_area_contains_window(window: RECT, work: RECT) -> bool {
    window.left < work.right
        && window.right > work.left
        && window.top < work.bottom
        && window.bottom > work.top
}
pub(crate) fn widget_restore_origin(work: RECT) -> (i32, i32) {
    (work.left.saturating_add(12), work.top.saturating_add(12))
}
/// Sleep and lid-close drop a `RegisterHotKey` binding. Lock and suspend do not.
pub(crate) fn hotkey_binding_expired(power_event: u32) -> bool {
    matches!(power_event, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND)
}
pub(crate) fn session_needs_hotkey(session_event: u32) -> bool {
    session_event == WTS_SESSION_UNLOCK
}
fn color(hex: &str) -> COLORREF {
    let rgb = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0);
    COLORREF(((rgb & 255) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 255))
}
unsafe fn dpi(hwnd: HWND) -> f32 {
    GetDpiForWindow(hwnd).max(96) as f32 / 96.0
}
fn rect(x: i32, y: i32, w: i32, h: i32, s: f32) -> RECT {
    RECT {
        left: (x as f32 * s) as i32,
        top: (y as f32 * s) as i32,
        right: ((x + w) as f32 * s) as i32,
        bottom: ((y + h) as f32 * s) as i32,
    }
}
unsafe fn fill(dc: HDC, r: RECT, c: COLORREF) {
    let b = CreateSolidBrush(c);
    FillRect(dc, &r, b);
    let _ = DeleteObject(b.into());
}
unsafe fn rounded(dc: HDC, r: RECT, c: COLORREF, s: f32) {
    let b = CreateSolidBrush(c);
    let old = SelectObject(dc, b.into());
    let pen = SelectObject(dc, GetStockObject(NULL_PEN));
    let _ = RoundRect(
        dc,
        r.left,
        r.top,
        r.right,
        r.bottom,
        (14.0 * s) as i32,
        (14.0 * s) as i32,
    );
    SelectObject(dc, old);
    SelectObject(dc, pen);
    let _ = DeleteObject(b.into());
}
unsafe fn text(dc: HDC, s: &str, r: RECT, size: i32, c: COLORREF, bold: bool, scale: f32) {
    draw_text(
        dc,
        s,
        r,
        size,
        c,
        bold,
        scale,
        DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}
unsafe fn draw_text(
    dc: HDC,
    s: &str,
    r: RECT,
    size: i32,
    c: COLORREF,
    bold: bool,
    scale: f32,
    flags: DRAW_TEXT_FORMAT,
) -> i32 {
    let font = CreateFontW(
        -(size as f32 * scale) as i32,
        0,
        0,
        0,
        app().settings.theme.text_weight(bold),
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        DEFAULT_PITCH.0 as u32 | FF_ROMAN.0 as u32,
        PCWSTR(wide(&app().settings.theme.font_family).as_ptr()),
    );
    let old = SelectObject(dc, font.into());
    let _ = SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, c);
    let mut r = r;
    let mut chars = s.encode_utf16().collect::<Vec<_>>();
    if flags.contains(DT_RIGHT | DT_SINGLELINE) {
        let mut measured = RECT::default();
        DrawTextW(
            dc,
            &mut chars,
            &mut measured,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        r.left = r.left.max(r.right - measured.right);
    }
    DrawTextW(dc, &mut chars, &mut r, flags);
    SelectObject(dc, old);
    let _ = DeleteObject(font.into());
    r.left
}
unsafe fn underline(dc: HDC, s: &str, r: RECT, size: i32, c: COLORREF, scale: f32) -> i32 {
    let font = CreateFontW(
        -(size as f32 * scale) as i32,
        0,
        0,
        0,
        app().settings.theme.text_weight(false),
        0,
        1,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        DEFAULT_PITCH.0 as u32 | FF_ROMAN.0 as u32,
        PCWSTR(wide(&app().settings.theme.font_family).as_ptr()),
    );
    let old = SelectObject(dc, font.into());
    let _ = SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, c);
    let chars = s.encode_utf16().collect::<Vec<_>>();
    let mut extent = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, &chars, &mut extent);
    let mut draw = r;
    let mut owned = chars;
    let _ = DrawTextW(
        dc,
        &mut owned,
        &mut draw,
        DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    SelectObject(dc, old);
    let _ = DeleteObject(font.into());
    extent.cx
}
unsafe fn button(
    dc: HDC,
    label: &str,
    r: RECT,
    action: Action,
    hits: &mut Vec<Hit>,
    s: f32,
    theme: &Theme,
) {
    rounded(dc, r, color("#EEF3FF"), s);
    text(
        dc,
        label,
        RECT {
            left: r.left + (10.0 * s) as i32,
            top: r.top + (7.0 * s) as i32,
            ..r
        },
        12,
        color(&theme.blue),
        true,
        s,
    );
    hits.push(Hit { rect: r, action });
}
unsafe fn switch_button(
    dc: HDC,
    label: &str,
    r: RECT,
    action: Action,
    hits: &mut Vec<Hit>,
    s: f32,
    theme: &Theme,
    selected: bool,
) {
    rounded(
        dc,
        r,
        color(if selected { &theme.blue } else { "#EEF3FF" }),
        s,
    );
    text(
        dc,
        label,
        RECT {
            left: r.left + (6.0 * s) as i32,
            top: r.top + (7.0 * s) as i32,
            ..r
        },
        12,
        color(if selected { "#FFFFFF" } else { &theme.blue }),
        true,
        s,
    );
    hits.push(Hit { rect: r, action });
}
unsafe fn schedule_switches(
    dc: HDC,
    origin_x: i32,
    y: i32,
    width: i32,
    column: ScheduleColumn,
    counts: ScheduleCounts,
    hits: &mut Vec<Hit>,
    s: f32,
    theme: &Theme,
) {
    let specs = [
        (
            format!("未完成 {}", counts.open),
            SHOW_OPEN,
            column == ScheduleColumn::Open,
        ),
        (
            format!("日程 {}", counts.agenda),
            SHOW_AGENDA,
            column == ScheduleColumn::Agenda,
        ),
        (
            format!("已完成 {}", counts.done),
            SHOW_DONE,
            column == ScheduleColumn::Done,
        ),
        (
            format!("热点信息 {}", counts.hot),
            SHOW_HOT,
            column == ScheduleColumn::Hot,
        ),
    ];
    let gap = 6;
    let count = specs.len() as i32;
    let each = (width - gap * (count - 1)) / count;
    for (index, (label, command, selected)) in specs.into_iter().enumerate() {
        let x = origin_x + index as i32 * (each + gap);
        let button_width = if index as i32 + 1 == count {
            width - index as i32 * (each + gap)
        } else {
            each
        };
        switch_button(
            dc,
            &label,
            rect(x, y, button_width, 32, s),
            Action::Command(command),
            hits,
            s,
            theme,
            selected,
        );
    }
}
fn card_heading(event: &Event) -> String {
    if !event.tracks_completion() {
        return match event.status.as_str() {
            "cancelled" => format!("{}  ·  已取消", event.category.label()),
            "review" => format!("{}  ·  待确认", event.category.label()),
            _ => event.category.label().into(),
        };
    }
    format!(
        "{}  ·  {}",
        event.category.label(),
        match event.status.as_str() {
            "completed" => "已完成",
            "cancelled" => "已取消",
            "review" => "待确认",
            _ => "进行中",
        }
    )
}
fn column_empty(column: ScheduleColumn, widget: bool) -> &'static str {
    match (widget, column) {
        (true, ScheduleColumn::Done) => "这四天暂无已完成",
        (true, ScheduleColumn::Hot) => "这四天暂无热点信息",
        (true, ScheduleColumn::Open) => "这四天暂无未完成",
        (true, ScheduleColumn::Agenda) => "这四天暂无日程",
        (false, ScheduleColumn::Done) => "暂无已完成",
        (false, ScheduleColumn::Hot) => "暂无热点信息",
        (false, ScheduleColumn::Open) => "暂无未完成",
        (false, ScheduleColumn::Agenda) => "暂无日程",
    }
}
struct ScheduleCounts {
    open: usize,
    agenda: usize,
    done: usize,
    hot: usize,
}
fn schedule_counts(events: &[Event]) -> ScheduleCounts {
    let mut counts = ScheduleCounts {
        open: 0,
        agenda: 0,
        done: 0,
        hot: 0,
    };
    for event in events {
        if event.is_hotspot() {
            counts.hot += 1;
        } else if event.tracks_completion() && event.status == "completed" {
            counts.done += 1;
        } else if event.tracks_completion() && event.has_deadline() {
            counts.open += 1;
        } else if event.tracks_completion() {
            counts.agenda += 1;
        }
    }
    counts
}
unsafe fn chip(dc: HDC, label: &str, r: RECT, s: f32, theme: &Theme) {
    let brush = CreateSolidBrush(color("#EEF3FE"));
    let pen = CreatePen(PS_SOLID, (s.max(1.0)) as i32, color(&theme.blue));
    let old_brush = SelectObject(dc, brush.into());
    let old_pen = SelectObject(dc, pen.into());
    let _ = RoundRect(
        dc,
        r.left,
        r.top,
        r.right,
        r.bottom,
        (10.0 * s) as i32,
        (10.0 * s) as i32,
    );
    SelectObject(dc, old_brush);
    SelectObject(dc, old_pen);
    let _ = DeleteObject(brush.into());
    let _ = DeleteObject(pen.into());
    text(
        dc,
        label,
        RECT {
            left: r.left + (8.0 * s) as i32,
            top: r.top + (5.0 * s) as i32,
            ..r
        },
        11,
        color(&theme.blue),
        true,
        s,
    );
}
unsafe fn deadline_bar(dc: HDC, event: &Event, role: Option<&str>, r: RECT, s: f32, theme: &Theme) {
    let known = event.has_deadline();
    rounded(dc, r, color(if known { "#FBF4EA" } else { "#F3F5F8" }), s);
    text(
        dc,
        &event.time_bar_label(role, chrono_tz::Asia::Shanghai),
        RECT {
            left: r.left + (14.0 * s) as i32,
            top: r.top + (8.0 * s) as i32,
            right: r.right - (8.0 * s) as i32,
            bottom: r.bottom,
        },
        if known { 15 } else { 12 },
        color(if known { &theme.amber } else { &theme.muted }),
        true,
        s,
    );
}
fn visible_hit(r: RECT, top: i32, bottom: i32) -> Option<RECT> {
    if r.bottom <= top || r.top >= bottom {
        None
    } else {
        Some(RECT {
            top: r.top.max(top),
            bottom: r.bottom.min(bottom),
            ..r
        })
    }
}
unsafe fn app() -> &'static mut App {
    &mut *APP
}
#[allow(non_snake_case)]
unsafe fn SendMessageW(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    windows::Win32::UI::WindowsAndMessaging::SendMessageW(hwnd, msg, Some(w), Some(l))
}
unsafe fn invalidate(hwnd: HWND) {
    if !hwnd.0.is_null() {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}
unsafe fn notify(hwnd: HWND, msg: &str) {
    let _ = MessageBoxW(
        Some(hwnd),
        PCWSTR(wide(msg).as_ptr()),
        w!("Sifmo"),
        MB_OK | MB_ICONINFORMATION,
    );
}

pub fn run(paths: Paths, settings: Settings) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // Keep the old lock namespace to prevent an older Calendar executable
        // from running against the same database during the rename.
        let mutex_name = wide(&format!(
            "Local\\LightCalendar-{}",
            &hash(paths.root.to_string_lossy().as_bytes())[..16]
        ));
        let mutex = CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr()))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let widget_class = wide(WIDGET_CLASS);
            if let Ok(hwnd) = FindWindowW(PCWSTR(widget_class.as_ptr()), None)
                .or_else(|_| FindWindowW(w!("LightCalendarWidget"), None))
            {
                let _ = PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(SHOW as usize), LPARAM(0));
            }
            let _ = CloseHandle(mutex);
            return Ok(());
        }
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        SetCurrentProcessExplicitAppUserModelID(w!("Sifmo.Desktop"))?;
        let large_icon = platform::app_icon(instance, false)?;
        let small_icon = platform::app_icon(instance, true)?;
        let db = Store::open(&paths.db())?;
        crate::sync::settle_stored_mooc(&db)?;
        let events = db.events()?;
        let subscriptions = db.subscriptions()?;
        let state = Box::new(App {
            paths,
            settings,
            db,
            widget: HWND::default(),
            hotkey_window: HWND::default(),
            calendar: HWND::default(),
            settings_window: HWND::default(),
            form_window: HWND::default(),
            form: None,
            events,
            subscriptions,
            first_subscription: 0,
            subscription_area: RECT::default(),
            hits: HashMap::new(),
            selected: today(),
            month: today().with_day(1).unwrap(),
            scroll: 0,
            agenda_scroll: 0,
            widget_column: ScheduleColumn::Open,
            calendar_column: ScheduleColumn::Open,
            clock_minute: 0,
            review: false,
            busy: false,
            refresh_pending: false,
            message: "尚未更新".into(),
            failure_filter: None,
            instance,
            source_list: HWND::default(),
            source_keys: vec![],
            control_fonts: HashMap::new(),
            settings_section: 0,
            settings_buttons: vec![],
            course_window: HWND::default(),
            course_list: HWND::default(),
            course_rows: vec![],
            group_window: HWND::default(),
            group_list: HWND::default(),
            group_search: HWND::default(),
            group_caption: HWND::default(),
            group_account: None,
            group_rows: vec![],
        });
        APP = Box::into_raw(state);
        for class in [
            WIDGET_CLASS,
            MONTH_CLASS,
            SETTINGS_CLASS,
            FORM_CLASS,
            COURSES_CLASS,
            GROUPS_CLASS,
        ] {
            let class_name = wide(class);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hIcon: large_icon,
                hIconSm: small_icon,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err(windows::core::Error::from_thread().into());
            }
        }
        let a = app();
        let mut work = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
        let scale = GetDpiForSystem() as f32 / 96.0;
        let demo = std::env::args().any(|a| a == "--demo");
        a.widget = create_window(
            WIDGET_CLASS,
            APP_NAME,
            WS_POPUP | WS_BORDER,
            WINDOW_EX_STYLE(
                (if demo {
                    WS_EX_APPWINDOW
                } else {
                    WS_EX_TOOLWINDOW
                })
                .0 | WS_EX_TOPMOST.0,
            ),
            work.left + 12,
            work.top + 12,
            (a.settings.widget_width as f32 * scale) as i32,
            ((a.settings.widget_height as f32 * scale) as i32).min(work.bottom - work.top - 24),
            None,
        )?;
        let corner = 2i32;
        let _ = DwmSetWindowAttribute(
            a.widget,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            4,
        );
        a.hotkey_window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(wide(WIDGET_CLASS).as_ptr()),
            PCWSTR(wide("SifmoHotkey").as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )?;
        // The binding lives on a message-only window. Hiding the widget no longer
        // drops it, and a later resume can register the same id again.
        if !rebind_hotkey() {
            a.message = "快捷键已被占用，请在设置中修改".into();
        }
        restore_tray(a.widget);
        TASKBAR_CREATED = RegisterWindowMessageW(w!("TaskbarCreated"));
        let _ = WTSRegisterSessionNotification(a.widget, NOTIFY_FOR_THIS_SESSION);
        let _ = ShowWindow(a.widget, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            a.widget,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        schedule_timer(a.widget);
        if demo {
            show_calendar()?;
        } else if !a.settings.configured {
            show_settings()?;
            show_general()?;
        } else {
            platform::startup(a.settings.startup)?;
            let boot = platform::boot_identity();
            let refresh_boot = a.db.claim_boot(&boot)?;
            if a.settings.syxt || refresh_boot {
                start_session(refresh_boot);
            }
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if !app().form_window.0.is_null() && IsDialogMessageW(app().form_window, &msg).as_bool()
            {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let a = Box::from_raw(APP);
        APP = std::ptr::null_mut();
        let _ = UnregisterHotKey(Some(a.hotkey_window), 1);
        let _ = WTSUnRegisterSessionNotification(a.widget);
        let _ = Shell_NotifyIconW(NIM_DELETE, &tray_data(a.widget, small_icon));
        let _ = DestroyWindow(a.hotkey_window);
        let _ = a.paths.clean_tmp();
        for font in a.control_fonts.values() {
            let _ = DeleteObject((*font).into());
        }
        let _ = CloseHandle(mutex);
        Ok(())
    }
}
unsafe fn schedule_timer(hwnd: HWND) {
    SetTimer(Some(hwnd), 1, 1000, None);
}
unsafe fn create_window(
    class: &str,
    title: &str,
    style: WINDOW_STYLE,
    ex: WINDOW_EX_STYLE,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    parent: Option<HWND>,
) -> Result<HWND> {
    let hwnd = CreateWindowExW(
        ex,
        PCWSTR(wide(class).as_ptr()),
        PCWSTR(wide(title).as_ptr()),
        style,
        x,
        y,
        w,
        h,
        parent,
        None,
        Some(app().instance),
        None,
    )?;
    let caption = color("#FFFFFF");
    let foreground = color("#263247");
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_CAPTION_COLOR,
        &caption as *const _ as *const _,
        4,
    );
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_TEXT_COLOR,
        &foreground as *const _ as *const _,
        4,
    );
    Ok(hwnd)
}
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if APP.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DRAWITEM => {
            let item = &*(l.0 as *const DRAWITEMSTRUCT);
            if item.CtlType == ODT_BUTTON {
                draw_control_button(item);
                LRESULT(1)
            } else {
                DefWindowProcW(hwnd, msg, w, l)
            }
        }
        WM_SETCURSOR => {
            let mut point = POINT::default();
            if GetCursorPos(&mut point).is_ok() && ScreenToClient(hwnd, &mut point).as_bool() {
                let over = app().hits.get(&(hwnd.0 as isize)).is_some_and(|hits| {
                    hits.iter().any(|hit| {
                        matches!(hit.action, Action::Command(SHOW_STATUS))
                            && point.x >= hit.rect.left
                            && point.x < hit.rect.right
                            && point.y >= hit.rect.top
                            && point.y < hit.rect.bottom
                    })
                });
                if over {
                    if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(Some(cursor));
                    }
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_LBUTTONUP => {
            let x = l.0 as u16 as i16 as i32;
            let y = (l.0 >> 16) as u16 as i16 as i32;
            let action = app()
                .hits
                .get(&(hwnd.0 as isize))
                .and_then(|hits| {
                    hits.iter().rev().find(|h| {
                        x >= h.rect.left && x < h.rect.right && y >= h.rect.top && y < h.rect.bottom
                    })
                })
                .map(|h| h.action.clone());
            if let Some(action) = action {
                let result = match action {
                    Action::Command(id) => command(hwnd, id),
                    Action::Day(date) => {
                        app().selected = date;
                        app().agenda_scroll = 0;
                        invalidate(hwnd);
                        Ok(())
                    }
                    Action::Edit(id) => show_event(Some(id)),
                    Action::Open(id) => open_source_page(&id),
                    Action::Complete(id) => mark_completed(&id),
                    Action::Subscription(id) => subscription_details(&id),
                };
                if let Err(e) = result {
                    notify(hwnd, &e.to_string());
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = (w.0 >> 16) as u16 as i16 as i32;
            let a = app();
            if hwnd == a.widget {
                let mut point = POINT {
                    x: l.0 as u16 as i16 as i32,
                    y: (l.0 >> 16) as u16 as i16 as i32,
                };
                let _ = ScreenToClient(hwnd, &mut point);
                let r = a.subscription_area;
                if point.x >= r.left && point.x < r.right && point.y >= r.top && point.y < r.bottom
                {
                    let steps = if delta.abs() < 120 {
                        delta.signum()
                    } else {
                        delta / 120
                    };
                    a.first_subscription =
                        a.first_subscription.saturating_add_signed(-steps as isize);
                } else {
                    a.scroll = (a.scroll - delta / 4).max(0);
                }
            } else if hwnd == a.calendar {
                a.agenda_scroll = (a.agenda_scroll - delta / 4).max(0);
            }
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (w.0 & 0xffff) as u32;
            if id == GROUP_SEARCH && (w.0 >> 16) as u32 == EN_CHANGE {
                refresh_group_list();
                return LRESULT(0);
            }
            if id == 700 && (w.0 >> 16) as u32 == LBN_DBLCLK {
                let _ = edit_selected_source();
            } else if let Err(e) = command(hwnd, id) {
                notify(hwnd, &e.to_string());
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            toggle();
            LRESULT(0)
        }
        WM_POWERBROADCAST if hwnd == app().widget => {
            if hotkey_binding_expired(w.0 as u32) {
                let _ = rebind_hotkey();
                if IsWindowVisible(hwnd).as_bool() {
                    move_onto_work_area(hwnd);
                }
            }
            LRESULT(1)
        }
        WM_WTSSESSION_CHANGE if hwnd == app().widget => {
            if session_needs_hotkey(w.0 as u32) {
                let _ = rebind_hotkey();
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE if hwnd == app().widget => {
            if IsWindowVisible(hwnd).as_bool() {
                move_onto_work_area(hwnd);
            }
            LRESULT(0)
        }
        msg if msg != 0 && msg == TASKBAR_CREATED && hwnd == app().widget => {
            restore_tray(hwnd);
            let _ = rebind_hotkey();
            LRESULT(0)
        }
        WM_TIMER => {
            if hwnd == app().widget {
                let minute = Utc::now().timestamp().div_euclid(60);
                if minute != app().clock_minute {
                    app().clock_minute = minute;
                    if IsWindowVisible(hwnd).as_bool() {
                        invalidate(hwnd);
                    }
                    if IsWindowVisible(app().calendar).as_bool() {
                        invalidate(app().calendar);
                    }
                } else if IsWindowVisible(hwnd).as_bool() {
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    let s = dpi(hwnd);
                    let clock = rect(22, 14, (client.right as f32 / s) as i32 - 214, 34, s);
                    let _ = InvalidateRect(Some(hwnd), Some(&clock), false);
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let r = *(l.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_SIZE => {
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        SOURCE_DONE => {
            app().busy = false;
            if !app().course_list.0.is_null() {
                let _ = EnableWindow(app().course_list, true);
            }
            if l.0 as u32 == IMPORT_TIMETABLE {
                if let Ok(db) = Store::open(&app().paths.db()) {
                    app().db = db;
                }
            }
            if let Ok(settings) = Settings::load(&app().paths) {
                app().settings = settings;
            }
            app().subscriptions = app().db.subscriptions().unwrap_or_default();
            if let Ok(events) = app().db.events() {
                app().events = events;
            }
            app().message = if l.0 as u32 == IMPORT_TIMETABLE {
                app()
                    .db
                    .statuses()
                    .ok()
                    .and_then(|rows| {
                        rows.into_iter()
                            .find(|(scope, _, _)| scope == "jwxt")
                            .map(|(_, _, message)| message)
                    })
                    .unwrap_or_else(|| {
                        if w.0 == 0 {
                            "课表已写入".into()
                        } else {
                            "课表未读取".into()
                        }
                    })
            } else if w.0 == 0 {
                "已更新".into()
            } else {
                "读取未完成".into()
            };
            refresh_source_list();
            refresh_course_list();
            refresh_group_list();
            if w.0 != 0 && l.0 as u32 == SUB_REFRESH {
                let statuses = app().db.statuses().unwrap_or_default();
                let rows = failure_rows(&app().settings, &statuses, StatusView::Accounts);
                if !rows.is_empty() {
                    notify(app().settings_window, &rows.join("\n\n"));
                }
            }
            if w.0 != 0 || l.0 as u32 == PREPARE_ACCOUNT || l.0 as u32 == LIST_GROUPS {
                let scope = source_work_scope(l.0 as u32);
                if let Ok(statuses) = app().db.statuses() {
                    if let Some((_, _, message)) = statuses.iter().find(|(s, _, _)| s == scope) {
                        notify(app().settings_window, message);
                    }
                }
            }
            invalidate(app().settings_window);
            invalidate(app().widget);
            invalidate(app().calendar);
            if app().refresh_pending {
                app().refresh_pending = false;
                start_work(WorkAfterSyxt::All, false);
            }
            LRESULT(0)
        }
        SYXT_DONE => {
            if let Ok(db) = Store::open(&app().paths.db()) {
                app().events = db.events().unwrap_or_default();
                app().db = db;
            }
            let need_login = w.0 == 2;
            match SyxtFollow::from_lparam(l.0) {
                SyxtFollow::ContinueAll => {
                    // The worker keeps the remaining full refresh.
                }
                SyxtFollow::ContinueAccounts => {
                    app().message = "正在读取账户日期…".into();
                }
                SyxtFollow::ResumeAfterLogin => {
                    app().busy = false;
                    app().refresh_pending = true;
                    if !crate::syxt::credentials_ready(&app().paths) {
                        login("syxt", &crate::syxt::login_url());
                    }
                }
                SyxtFollow::Stop => {
                    app().busy = false;
                    if need_login {
                        // The refresh already submitted the sealed account once.
                        // Another window restarts that attempt and clears the ticket.
                        if !crate::syxt::credentials_ready(&app().paths) {
                            login("syxt", &crate::syxt::login_url());
                        }
                    } else {
                        app().message = if w.0 == 0 {
                            "思源待办已更新".into()
                        } else {
                            "思源待办未读取".into()
                        };
                    }
                }
            }
            refresh_source_list();
            invalidate(app().settings_window);
            invalidate(app().widget);
            invalidate(app().calendar);
            LRESULT(0)
        }
        FINISHED => {
            let a = app();
            a.busy = false;
            if let Ok(db) = Store::open(&a.paths.db()) {
                a.events = db.events().unwrap_or_default();
                a.subscriptions = db.subscriptions().unwrap_or_default();
                a.db = db;
            }
            a.message = finish_message(w.0 != 0, l.0).into();
            invalidate(a.widget);
            invalidate(a.calendar);
            refresh_source_list();
            LRESULT(0)
        }
        SOURCE_STATUS => {
            let a = app();
            if let Ok(db) = Store::open(&a.paths.db()) {
                if let Ok(events) = db.events() {
                    a.events = events;
                    a.subscriptions = db.subscriptions().unwrap_or_default();
                }
                a.db = db;
            }
            refresh_source_list();
            invalidate(a.settings_window);
            invalidate(a.widget);
            invalidate(a.calendar);
            LRESULT(0)
        }
        TRAY => {
            if l.0 as u32 == WM_LBUTTONDBLCLK {
                let _ = show_calendar();
            } else if l.0 as u32 == WM_RBUTTONUP {
                if let Ok(menu) = CreatePopupMenu() {
                    for (id, label) in [
                        (SHOW, "显示 / 隐藏"),
                        (MONTH, "打开月历"),
                        (REFRESH, "立即刷新"),
                        (SETTINGS, "设置与来源"),
                        (QUIT, "退出"),
                    ] {
                        let _ =
                            AppendMenuW(menu, MF_STRING, id as usize, PCWSTR(wide(label).as_ptr()));
                    }
                    let mut p = POINT::default();
                    let _ = GetCursorPos(&mut p);
                    let _ = SetForegroundWindow(hwnd);
                    let _ = TrackPopupMenu(menu, TPM_LEFTALIGN, p.x, p.y, None, hwnd, None);
                    let _ = DestroyMenu(menu);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if hwnd == app().form_window {
                app().form_window = HWND::default();
                app().form = None;
                let _ = DestroyWindow(hwnd);
            } else {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if hwnd == app().widget {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_NOTIFY => {
            let header = &*(l.0 as *const NMHDR);
            if header.hwndFrom == app().group_list && header.code == NM_DBLCLK {
                let view = &*(l.0 as *const NMLISTVIEW);
                if view.iItem >= 0 {
                    if let Err(error) = toggle_selected_group() {
                        notify(hwnd, &error.to_string());
                    }
                }
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, w, l)
            }
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let dc = HDC(w.0 as *mut _);
            SetTextColor(dc, color("#263247"));
            SetBkColor(dc, color("#FFFFFF"));
            LRESULT(GetStockObject(WHITE_BRUSH).0 as isize)
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
unsafe fn toggle() {
    let hwnd = app().widget;
    if widget_is_present(hwnd) {
        let _ = ShowWindow(hwnd, SW_HIDE);
    } else {
        reveal_widget();
    }
}
unsafe fn widget_is_present(hwnd: HWND) -> bool {
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return false;
    }
    let mut window = RECT::default();
    let Some(work) = monitor_work_area(hwnd) else {
        return false;
    };
    GetWindowRect(hwnd, &mut window).is_ok() && work_area_contains_window(window, work)
}
unsafe fn monitor_work_area(hwnd: HWND) -> Option<RECT> {
    let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
    if monitor.is_invalid() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(monitor, std::ptr::addr_of_mut!(info)).as_bool() {
        return None;
    }
    Some(info.rcWork)
}
unsafe fn reveal_widget() {
    let hwnd = app().widget;
    move_onto_work_area(hwnd);
    // SW_SHOWNOACTIVATE leaves a tool window under whichever topmost window
    // appeared while this one was hidden, and there is no taskbar button.
    let _ = SetWindowPos(
        hwnd,
        Some(HWND_TOPMOST),
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
    );
    let _ = ShowWindow(hwnd, SW_RESTORE);
    if !SetForegroundWindow(hwnd).as_bool() {
        let foreground = GetForegroundWindow();
        let fore = GetWindowThreadProcessId(foreground, None);
        let current = GetCurrentThreadId();
        if fore != 0 && fore != current && AttachThreadInput(fore, current, true).as_bool() {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(fore, current, false);
        }
    }
    invalidate(hwnd);
}
unsafe fn move_onto_work_area(hwnd: HWND) {
    let mut window = RECT::default();
    if GetWindowRect(hwnd, &mut window).is_ok()
        && monitor_work_area(hwnd).is_some_and(|work| work_area_contains_window(window, work))
    {
        return;
    }
    let mut cursor = POINT::default();
    if GetCursorPos(&mut cursor).is_err() {
        return;
    }
    let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(monitor, std::ptr::addr_of_mut!(info)).as_bool() {
        return;
    }
    let (x, y) = widget_restore_origin(info.rcWork);
    let _ = SetWindowPos(
        hwnd,
        None,
        x,
        y,
        0,
        0,
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
}
unsafe fn rebind_hotkey() -> bool {
    let hwnd = app().hotkey_window;
    let Ok((modifiers, key)) = platform::parse_hotkey(&app().settings.hotkey) else {
        return false;
    };
    let _ = UnregisterHotKey(Some(hwnd), 1);
    let registered = RegisterHotKey(Some(hwnd), 1, modifiers, key).is_ok();
    if !registered {
        platform::log(&app().paths, "快捷键重新登记失败");
    }
    registered
}
unsafe fn tray_data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: TRAY,
        hIcon: icon,
        ..Default::default()
    };
    let tip = wide("Sifmo · 双击打开月历");
    data.szTip[..tip.len()].copy_from_slice(&tip);
    data
}
unsafe fn restore_tray(hwnd: HWND) {
    let Ok(icon) = platform::app_icon(app().instance, true) else {
        return;
    };
    let data = tray_data(hwnd, icon);
    if !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }
}
unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let buffer = CreateCompatibleDC(Some(dc));
    let bitmap = CreateCompatibleBitmap(dc, client.right.max(1), client.bottom.max(1));
    let old = SelectObject(buffer, bitmap.into());
    let s = dpi(hwnd);
    fill(buffer, client, color(&app().settings.theme.background));
    let mut hits = Vec::new();
    let clock_only = hwnd == app().widget
        && ps.rcPaint.top >= (14.0 * s) as i32
        && ps.rcPaint.bottom <= (48.0 * s) as i32;
    if clock_only {
        let width = (client.right as f32 / s) as i32;
        text(
            buffer,
            &beijing_clock(Utc::now().with_timezone(&chrono_tz::Asia::Shanghai)),
            rect(22, 14, width - 214, 34, s),
            22,
            color(&app().settings.theme.text),
            true,
            s,
        );
    } else if hwnd == app().widget {
        paint_widget(buffer, client, s, &mut hits);
    } else if hwnd == app().calendar {
        paint_calendar(buffer, client, s, &mut hits);
    } else if hwnd == app().settings_window {
        paint_settings(buffer, client, s, &mut hits);
    }
    if !clock_only {
        app().hits.insert(hwnd.0 as isize, hits);
    }
    let _ = BitBlt(
        dc,
        0,
        0,
        client.right,
        client.bottom,
        Some(buffer),
        0,
        0,
        SRCCOPY,
    );
    SelectObject(buffer, old);
    let _ = DeleteObject(bitmap.into());
    let _ = DeleteDC(buffer);
    let _ = EndPaint(hwnd, &ps);
}
unsafe fn paint_widget(dc: HDC, client: RECT, s: f32, hits: &mut Vec<Hit>) {
    let a = app();
    let t = a.settings.theme.clone();
    let width = (client.right as f32 / s) as i32;
    let now = Utc::now().with_timezone(&chrono_tz::Asia::Shanghai);
    text(
        dc,
        &beijing_clock(now),
        rect(22, 14, width - 214, 34, s),
        22,
        color(&t.text),
        true,
        s,
    );
    button(
        dc,
        "月历",
        rect(width - 184, 23, 48, 31, s),
        Action::Command(MONTH),
        hits,
        s,
        &t,
    );
    button(
        dc,
        if a.busy { "更新中" } else { "刷新" },
        rect(width - 130, 23, 54, 31, s),
        Action::Command(WIDGET_REFRESH),
        hits,
        s,
        &t,
    );
    button(
        dc,
        "设置",
        rect(width - 70, 23, 48, 31, s),
        Action::Command(SETTINGS),
        hits,
        s,
        &t,
    );
    text(
        dc,
        &beijing_date_label(now),
        rect(23, 48, width - 44, 22, s),
        11,
        color(&t.muted),
        false,
        s,
    );
    let mut y = 78;
    y = paint_subscriptions(dc, width, y, s, hits, &t);
    y += 14;
    let (from, until) = widget_dates();
    text(
        dc,
        &format!(
            "今天起四天  {} — {}",
            from.format("%m.%d"),
            (until - Duration::days(1)).format("%m.%d")
        ),
        rect(23, y, width - 46, 28, s),
        14,
        color(&t.text),
        true,
        s,
    );
    y += 38;
    let upcoming: Vec<Event> = a
        .events
        .iter()
        .filter(|e| {
            a.settings.event_visible(e)
                && e.on_calendar()
                && matches!(e.status.as_str(), "active" | "completed")
                && e.overlaps(from, until, chrono_tz::Asia::Shanghai)
                && !matches!(e.category, Category::QuotaReset | Category::Membership)
        })
        .cloned()
        .collect();
    let counts = schedule_counts(&upcoming);
    schedule_switches(dc, 16, y, width - 32, a.widget_column, counts, hits, s, &t);
    y += 44;
    let shown = schedule_view(&upcoming, a.widget_column);
    let area_top = y;
    let footer = (client.bottom as f32 / s) as i32 - 43;
    let _ = IntersectClipRect(
        dc,
        0,
        (area_top as f32 * s) as i32,
        client.right,
        (footer as f32 * s) as i32,
    );
    let content_height = shown.len() as i32 * 152;
    a.scroll = a.scroll.min((content_height - (footer - area_top)).max(0));
    y -= a.scroll;
    if upcoming.is_empty() {
        rounded(dc, rect(16, y, width - 32, 115, s), color(&t.card), s);
        text(
            dc,
            "这四天暂无事件",
            rect(30, y + 22, width - 60, 28, s),
            16,
            color(&t.text),
            true,
            s,
        );
        text(
            dc,
            "打开月历查看其他日期",
            rect(30, y + 57, width - 60, 26, s),
            12,
            color(&t.muted),
            false,
            s,
        );
    } else if shown.is_empty() {
        rounded(dc, rect(16, y, width - 32, 72, s), color(&t.card), s);
        text(
            dc,
            column_empty(a.widget_column, true),
            rect(30, y + 22, width - 60, 28, s),
            16,
            color(&t.text),
            true,
            s,
        );
    }
    let view_top = (area_top as f32 * s) as i32;
    let view_bottom = (footer as f32 * s) as i32;
    for event in &shown {
        rounded(dc, rect(16, y, width - 32, 140, s), color(&t.card), s);
        let actionable = event.tracks_completion();
        let chip_rect = rect(width - 104, y + 14, 76, 28, s);
        if actionable {
            chip(
                dc,
                if event.status == "completed" {
                    "恢复"
                } else {
                    "已完成"
                },
                chip_rect,
                s,
                &t,
            );
        }
        text(
            dc,
            &event.title,
            rect(29, y + 10, width - if actionable { 150 } else { 58 }, 38, s),
            14,
            color(&t.text),
            true,
            s,
        );
        deadline_bar(dc, event, None, rect(28, y + 52, width - 56, 36, s), s, &t);
        if event.has_deadline() {
            if let Some(note) = event.placement_note(None, chrono_tz::Asia::Shanghai) {
                text(
                    dc,
                    &note,
                    rect(29, y + 94, width - 58, 34, s),
                    11,
                    color(&t.muted),
                    false,
                    s,
                );
            }
        }
        let r = rect(16, y, width - 32, 140, s);
        if let Some(hit) = visible_hit(r, view_top, view_bottom) {
            hits.push(Hit {
                rect: hit,
                action: card_action(event),
            });
        }
        if actionable {
            if let Some(hit) = visible_hit(chip_rect, view_top, view_bottom) {
                hits.push(Hit {
                    rect: hit,
                    action: Action::Complete(event.id.clone()),
                });
            }
        }
        y += 152;
    }
    SelectClipRgn(dc, None);
    fill(dc, rect(0, footer, width, 43, s), color(&t.background));
    let message = a.message.clone();
    let hotkey = a.settings.hotkey.clone();
    if status_view(&message).is_some() {
        let line = rect(23, footer + 13, width - 46, 23, s);
        let px = underline(dc, &message, line, 10, color(&t.blue), s);
        let logical = ((px as f32 / s) as i32).clamp(1, width - 46);
        hits.push(Hit {
            rect: rect(23, footer + 13, logical, 23, s),
            action: Action::Command(SHOW_STATUS),
        });
        text(
            dc,
            &format!("  ·  {hotkey}"),
            rect(23 + logical, footer + 13, width - 46 - logical, 23, s),
            10,
            color(&t.muted),
            false,
            s,
        );
    } else {
        text(
            dc,
            &format!("{message}  ·  {hotkey}"),
            rect(23, footer + 13, width - 46, 23, s),
            10,
            color(&t.muted),
            false,
            s,
        );
    }
}
unsafe fn paint_subscriptions(
    dc: HDC,
    width: i32,
    top: i32,
    s: f32,
    hits: &mut Vec<Hit>,
    theme: &Theme,
) -> i32 {
    let entries: Vec<_> = app()
        .settings
        .subscriptions
        .iter()
        .filter(|e| e.enabled && e.visible && !e.archived)
        .cloned()
        .collect();
    let registry = crate::subscriptions::registry();
    if entries.is_empty() {
        let height = theme.buttons.height;
        let area = rect(16, top, width - 32, height, s);
        app().first_subscription = 0;
        app().subscription_area = area;
        button(
            dc,
            "添加订阅 / 余额",
            area,
            Action::Command(ADD_SUB),
            hits,
            s,
            theme,
        );
        return top + height;
    }
    let count = entries.len().min(registry.visible_cards);
    let max_offset = entries.len() - count;
    let first = app().first_subscription.min(max_offset);
    app().first_subscription = first;
    let now = Utc::now().timestamp();
    let mut y = top;
    for (i, entry) in entries[first..first + count].iter().enumerate() {
        if i != 0 {
            y += registry.card_gap;
        }
        let snapshot = app()
            .subscriptions
            .iter()
            .find(|a| a.entry_id == entry.id)
            .cloned()
            .unwrap_or_else(|| crate::subscriptions::Snapshot {
                state: "NeedsSetup".into(),
                ..Default::default()
            });
        let r = rect(16, y, width - 32, registry.card_height, s);
        rounded(dc, r, color(&theme.card), s);
        let flags = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX;
        let metadata_left = draw_text(
            dc,
            &snapshot.card_summary(entry, now),
            rect(83, y, (width - 108).max(0), registry.card_height, s),
            11,
            color(&theme.blue),
            false,
            s,
            flags | DT_RIGHT,
        );
        let mut name = rect(27, y, width - 52, registry.card_height, s);
        name.right = metadata_left - (8.0 * s) as i32;
        draw_text(
            dc,
            &entry.name(),
            name,
            14,
            color(&theme.text),
            true,
            s,
            flags | DT_LEFT,
        );
        hits.push(Hit {
            rect: r,
            action: Action::Subscription(entry.id.clone()),
        });
        y += registry.card_height;
    }
    app().subscription_area = rect(16, top, width - 32, y - top, s);
    if max_offset > 0 {
        let track = y - top - 10;
        let thumb = (track * count as i32 / entries.len() as i32).max(12);
        let thumb_top = top + 5 + (track - thumb) * first as i32 / max_offset as i32;
        rounded(
            dc,
            rect(width - 21, thumb_top, 3, thumb, s),
            color(&theme.lavender),
            s,
        );
    }
    y
}

unsafe fn pick_subscription() -> Result<()> {
    let mut field = Field::new("供应商", "codex");
    field.choices = crate::subscriptions::registry()
        .providers
        .iter()
        .map(|p| (p.id.clone(), p.name.clone()))
        .collect();
    show_form(
        "Sifmo · 添加订阅",
        FormAction::PickSubscription,
        vec![field],
    )
}
fn subscription_field_keys(provider: &str) -> Vec<&'static str> {
    let mut keys = vec!["alias"];
    match provider {
        "codex" | "grok" | "claude" | "gemini" | "agy" => {
            keys.push("auth_file");
            if matches!(provider, "codex" | "agy") {
                keys.push("executable");
            }
            keys.push("identity");
        }
        "copilot" => {}
        _ => {
            keys.extend(["key", "base_url"]);
            if provider == "volcengine" {
                keys.push("secret");
            }
            if provider == "zhipu_team" {
                keys.extend(["organization", "project"]);
            }
        }
    }
    keys
}
unsafe fn show_subscription(index: Option<usize>, provider: Option<String>) -> Result<()> {
    let entry = index
        .and_then(|i| app().settings.subscriptions.get(i).cloned())
        .unwrap_or_else(|| crate::subscriptions::Entry {
            provider: provider.unwrap_or_else(|| "codex".into()),
            ..Default::default()
        });
    let mut fields = Vec::new();
    for key in subscription_field_keys(&entry.provider) {
        let (label, value) = match key {
            "alias" => ("账户备注", entry.alias.clone()),
            "auth_file" => (
                if entry.provider == "agy" {
                    "该账户的独立 CLI 主目录"
                } else {
                    "CLI 凭据文件（首个账户留空使用当前账户；其他账户指定独立文件）"
                },
                entry.auth_file.to_string_lossy().into_owned(),
            ),
            "executable" => (
                "CLI 程序路径",
                entry.executable.to_string_lossy().into_owned(),
            ),
            "identity" => (
                "预期账户标识（可留空；首次成功读取后绑定）",
                entry.identity.clone(),
            ),
            "key" => (
                if entry.provider == "volcengine" {
                    "AccessKey ID（留空保留已保存的凭据）"
                } else if entry.provider == "zenmux" {
                    "Management Key（留空保留）"
                } else {
                    "API Key（留空保留已保存的凭据）"
                },
                String::new(),
            ),
            "secret" => ("Secret AccessKey（留空保留）", String::new()),
            "base_url" => (
                "供应商接口地址（可选择该供应商的国内 / 国际地址）",
                if entry.base_url.is_empty() {
                    crate::subscriptions::provider(&entry.provider)?
                        .base
                        .clone()
                } else {
                    entry.base_url.clone()
                },
            ),
            "organization" => ("组织 ID", entry.organization.clone()),
            "project" => ("项目 ID", entry.project.clone()),
            _ => continue,
        };
        let mut field = Field::new(label, value);
        field.secret = matches!(key, "key" | "secret");
        fields.push(field);
    }
    show_form(
        &format!(
            "Sifmo · {}",
            crate::subscriptions::provider(&entry.provider)?.name
        ),
        FormAction::Subscription(index, entry.provider),
        fields,
    )
}
unsafe fn save_subscription(index: Option<usize>, provider: &str, values: &[String]) -> Result<()> {
    if app().busy {
        bail!("更新中，请完成后修改连接");
    }
    let mut entry = index
        .and_then(|i| app().settings.subscriptions.get(i).cloned())
        .unwrap_or_else(|| crate::subscriptions::Entry {
            id: format!(
                "s-{}",
                &hash(format!(
                    "{}:{}",
                    Utc::now().timestamp_nanos_opt().unwrap_or_default(),
                    app().settings.subscriptions.len()
                ))[..20]
            ),
            provider: provider.into(),
            ..Default::default()
        });
    let old = entry.clone();
    let mut credentials = crate::subscriptions::secret(&entry, &app().paths)
        .unwrap_or_else(|_| serde_json::json!({}));
    let mut secrets_changed = false;
    for (key, value) in subscription_field_keys(provider).into_iter().zip(values) {
        match key {
            "alias" => entry.alias = value.clone(),
            "auth_file" => entry.auth_file = PathBuf::from(value),
            "executable" => entry.executable = PathBuf::from(value),
            "identity" => entry.identity = value.clone(),
            "base_url" => entry.base_url = value.trim_end_matches('/').into(),
            "organization" => entry.organization = value.clone(),
            "project" => entry.project = value.clone(),
            "key" | "secret" => {
                if !value.is_empty() {
                    credentials[key] = value.clone().into();
                    secrets_changed = true;
                }
            }
            _ => {}
        }
    }
    entry.validate()?;
    let connection_changed = secrets_changed
        || entry.auth_file != old.auth_file
        || entry.executable != old.executable
        || entry.base_url != old.base_url
        || entry.organization != old.organization
        || entry.project != old.project
        || entry.identity != old.identity;
    if connection_changed {
        entry.revision += 1;
    }
    if secrets_changed {
        platform::seal(
            entry.secret_path(&app().paths),
            &serde_json::to_string(&credentials)?,
            "Sifmo subscription",
        )?;
    }
    let mut settings = app().settings.clone();
    if let Some(i) = index {
        settings.subscriptions[i] = entry.clone();
    } else {
        settings.subscriptions.push(entry.clone());
    }
    settings.subscriptions_migrated = true;
    settings.save(&app().paths)?;
    app().settings = settings;
    if connection_changed {
        app().subscriptions.retain(|s| s.entry_id != entry.id);
        app().db.reset_subscription(&entry.id)?;
    }
    Ok(())
}
unsafe fn selected_subscription() -> Result<usize> {
    let (kind, i) = selection().context("请先选择订阅")?;
    if kind != "subscription" {
        bail!("请先选择订阅");
    }
    Ok(i)
}
unsafe fn subscription_details(id: &str) -> Result<()> {
    let entry = app()
        .settings
        .subscriptions
        .iter()
        .find(|e| e.id == id)
        .context("订阅已移除")?
        .clone();
    let snapshot = app()
        .subscriptions
        .iter()
        .find(|s| s.entry_id == id)
        .cloned()
        .unwrap_or_default();
    notify(
        app().widget,
        &crate::subscriptions::details(&entry, &snapshot),
    );
    Ok(())
}
unsafe fn subscription_command(command: u32) -> Result<()> {
    let index = selected_subscription()?;
    let entry = app().settings.subscriptions[index].clone();
    if command == SUB_DETAILS {
        return subscription_details(&entry.id);
    }
    if app().busy {
        bail!("正在更新，请稍候");
    }
    if matches!(command, SUB_REFRESH | SUB_BILLING | SUB_CONNECT) {
        if command == SUB_CONNECT && entry.provider != "copilot" {
            if matches!(
                entry.provider.as_str(),
                "codex" | "grok" | "claude" | "gemini" | "agy"
            ) {
                notify(app().settings_window,"先在该账户的官方 CLI 完成登录，再通过「编辑连接」指定该账户的凭据文件。账单页面单独连接；只会读取所选账户。");
            } else {
                show_subscription(Some(index), None)?;
            }
            return Ok(());
        }
        let paths = app().paths.clone();
        let hwnd = app().widget.0 as isize;
        app().busy = true;
        std::thread::spawn(move || {
            let result = (|| -> Result<()> {
                let _lock = crate::process::UpdateLock::acquire(&paths.root)?;
                if command == SUB_BILLING {
                    let provider = crate::subscriptions::provider(&entry.provider)?;
                    if provider.billing.is_empty() {
                        bail!("该供应商未提供已验证的会员账单采集方式");
                    }
                    crate::chromium::snapshot_named(
                        &paths,
                        &entry.profile(),
                        &provider.billing,
                        "({ready:false})",
                        true,
                    )?;
                } else if command == SUB_CONNECT {
                    crate::subscriptions::connect_copilot(&entry, &paths)?;
                }
                crate::subscriptions::refresh_one(&entry, &paths)
            })();
            if let Err(e) = &result {
                if let Ok(db) = Store::open(&paths.db()) {
                    let state = if e.to_string().contains("NeedsLogin") {
                        "NeedsLogin"
                    } else if e.to_string().contains("NeedsSetup") {
                        "NeedsSetup"
                    } else {
                        "Failed"
                    };
                    let _ = db.fail_subscription(&entry, state, &e.to_string());
                }
            }
            let _ = PostMessageW(
                Some(HWND(hwnd as *mut _)),
                SOURCE_DONE,
                WPARAM(usize::from(result.is_err())),
                LPARAM(SUB_REFRESH as isize),
            );
        });
    } else {
        let mut settings = app().settings.clone();
        match command {
            SUB_VISIBLE => settings.subscriptions[index].visible = !entry.visible,
            SUB_REMOVE => {
                settings.subscriptions[index].archived = true;
                settings.subscriptions[index].enabled = false;
                settings.subscriptions[index].revision += 1;
            }
            SUB_UP => {
                if let Some(other) = (0..index)
                    .rev()
                    .find(|i| !settings.subscriptions[*i].archived)
                {
                    settings.subscriptions.swap(index, other);
                }
            }
            SUB_DOWN => {
                if let Some(other) = (index + 1..settings.subscriptions.len())
                    .find(|i| !settings.subscriptions[*i].archived)
                {
                    settings.subscriptions.swap(index, other);
                }
            }
            _ => {}
        }
        settings.save(&app().paths)?;
        app().settings = settings;
        refresh_source_list();
        if let Some(index) = app()
            .settings
            .subscriptions
            .iter()
            .position(|e| e.id == entry.id && !e.archived)
        {
            if let Some(row) = app()
                .source_keys
                .iter()
                .position(|(kind, i)| kind == "subscription" && *i == index)
            {
                SendMessageW(app().source_list, LB_SETCURSEL, WPARAM(row), LPARAM(0));
            }
        }
        invalidate(app().widget);
        invalidate(app().calendar);
    }
    Ok(())
}
unsafe fn paint_calendar(dc: HDC, client: RECT, s: f32, hits: &mut Vec<Hit>) {
    let a = app();
    let t = a.settings.theme.clone();
    let width = (client.right as f32 / s) as i32;
    let height = (client.bottom as f32 / s) as i32;
    text(
        dc,
        &a.month.format("%Y 年 %m 月").to_string(),
        rect(26, 22, 310, 42, s),
        27,
        color(&t.text),
        true,
        s,
    );
    button(
        dc,
        "‹",
        rect(342, 25, 36, 32, s),
        Action::Command(BACK),
        hits,
        s,
        &t,
    );
    button(
        dc,
        "›",
        rect(385, 25, 36, 32, s),
        Action::Command(NEXT),
        hits,
        s,
        &t,
    );
    button(
        dc,
        "今天",
        rect(435, 25, 54, 32, s),
        Action::Command(TODAY),
        hits,
        s,
        &t,
    );
    button(
        dc,
        "添加事件",
        rect(width - 237, 25, 83, 32, s),
        Action::Command(NEW_EVENT),
        hits,
        s,
        &t,
    );
    button(
        dc,
        "待确认",
        rect(width - 146, 25, 70, 32, s),
        Action::Command(REVIEW),
        hits,
        s,
        &t,
    );
    let grid_width = (width * 55 / 100).max(490);
    let cell = (grid_width - 48) / 7;
    let cell_h = ((height - 136) / 6).max(67);
    for (i, day) in ["一", "二", "三", "四", "五", "六", "日"]
        .iter()
        .enumerate()
    {
        text(
            dc,
            day,
            rect(31 + i as i32 * cell, 83, cell, 24, s),
            12,
            color(&t.muted),
            true,
            s,
        );
    }
    let first = a.month - Duration::days(a.month.weekday().num_days_from_monday() as i64);
    for i in 0..42 {
        let day = first + Duration::days(i);
        let x = 24 + (i % 7) as i32 * cell;
        let y = 115 + (i / 7) as i32 * cell_h;
        let r = rect(x, y, cell - 5, cell_h - 5, s);
        rounded(
            dc,
            r,
            color(if day == a.selected {
                "#E8EEFC"
            } else {
                "#FFFFFF"
            }),
            s,
        );
        text(
            dc,
            &day.day().to_string(),
            rect(x + 10, y + 9, cell - 18, 28, s),
            16,
            color(if day.month() != a.month.month() {
                &t.muted
            } else {
                &t.text
            }),
            day == today(),
            s,
        );
        let count = a
            .events
            .iter()
            .filter(|event| {
                a.settings.event_visible(event)
                    && event.on_calendar()
                    && event.status != "dismissed"
                    && event.status != "cancelled"
                    && event.overlaps(day, day + Duration::days(1), chrono_tz::Asia::Shanghai)
            })
            .count();
        if count > 0 {
            text(
                dc,
                &format!("{count} 项"),
                rect(x + 10, y + 39, cell - 18, 22, s),
                10,
                color(&t.blue),
                false,
                s,
            );
        }
        hits.push(Hit {
            rect: r,
            action: Action::Day(day),
        });
    }
    let x = grid_width + 15;
    let w = width - x - 24;
    text(
        dc,
        &if a.review {
            "待确认与未注明日期".into()
        } else {
            a.selected.format("%m 月 %d 日 · 日程").to_string()
        },
        rect(x, 84, w, 35, s),
        20,
        color(&t.text),
        true,
        s,
    );
    let relevant: Vec<Event> = a
        .events
        .iter()
        .filter(|e| {
            a.settings.event_visible(e)
                && e.on_calendar()
                && e.status != "dismissed"
                && if a.review {
                    e.status == "review"
                        || (e.start.is_none() && e.end.is_none() && e.deadline.is_none())
                } else {
                    e.overlaps(
                        a.selected,
                        a.selected + Duration::days(1),
                        chrono_tz::Asia::Shanghai,
                    )
                }
        })
        .cloned()
        .collect();
    let counts = schedule_counts(&relevant);
    schedule_switches(dc, x, 124, w, a.calendar_column, counts, hits, s, &t);
    let shown = schedule_view(&relevant, a.calendar_column);
    let _ = IntersectClipRect(
        dc,
        (x as f32 * s) as i32,
        (166.0 * s) as i32,
        client.right,
        client.bottom,
    );
    a.agenda_scroll = a
        .agenda_scroll
        .min((shown.len() as i32 * 176 - (height - 180)).max(0));
    let mut y = 172 - a.agenda_scroll;
    if relevant.is_empty() {
        text(
            dc,
            "暂无事件",
            rect(x + 12, y + 25, w - 24, 40, s),
            15,
            color(&t.muted),
            false,
            s,
        );
    } else if shown.is_empty() {
        text(
            dc,
            column_empty(a.calendar_column, false),
            rect(x + 12, y + 25, w - 24, 40, s),
            15,
            color(&t.muted),
            false,
            s,
        );
    }
    let view_top = (166.0 * s) as i32;
    for event in shown {
        let mark = if a.review {
            CalendarMark::default()
        } else {
            event.marks_on(a.selected, chrono_tz::Asia::Shanghai)
        };
        let r = rect(x, y, w, 164, s);
        rounded(dc, r, color(&t.card), s);
        let toggleable = event.tracks_completion()
            && matches!(event.status.as_str(), "active" | "review" | "completed");
        let chip_rect = rect(x + w - 90, y + 12, 76, 28, s);
        if toggleable {
            chip(
                dc,
                if event.status == "completed" {
                    "恢复"
                } else {
                    "已完成"
                },
                chip_rect,
                s,
                &t,
            );
        }
        text(
            dc,
            &card_heading(&event),
            rect(x + 14, y + 14, w - if toggleable { 110 } else { 28 }, 22, s),
            10,
            color(&t.lavender),
            true,
            s,
        );
        text(
            dc,
            &event.title,
            rect(x + 14, y + 37, w - 28, 40, s),
            15,
            color(&t.text),
            true,
            s,
        );
        let role = if a.review { None } else { mark.span_label() };
        deadline_bar(dc, &event, role, rect(x + 12, y + 78, w - 24, 40, s), s, &t);
        let note = if event.has_deadline() {
            event.placement_note(role, chrono_tz::Asia::Shanghai)
        } else {
            None
        };
        if let Some(note) = note {
            let marked = !a.review && mark.span_label().is_some();
            text(
                dc,
                &note,
                rect(x + 14, y + 124, w - 28, 32, s),
                12,
                color(if marked { &t.amber } else { &t.muted }),
                marked,
                s,
            );
        }
        if let Some(hit) = visible_hit(r, view_top, client.bottom) {
            hits.push(Hit {
                rect: hit,
                action: card_action(&event),
            });
        }
        if toggleable {
            if let Some(hit) = visible_hit(chip_rect, view_top, client.bottom) {
                hits.push(Hit {
                    rect: hit,
                    action: Action::Complete(event.id),
                });
            }
        }
        y += 176;
    }
    SelectClipRgn(dc, None);
}
fn section_scope(section: usize) -> Option<crate::sync::RefreshScope> {
    match section {
        1 => Some(crate::sync::RefreshScope::Wechat),
        2 => Some(crate::sync::RefreshScope::Qq),
        3 => Some(crate::sync::RefreshScope::Mooc),
        4 => Some(crate::sync::RefreshScope::Accounts),
        5 => Some(crate::sync::RefreshScope::Public),
        6 => Some(crate::sync::RefreshScope::Syxt),
        _ => None,
    }
}
fn finish_message(failed: bool, tag: isize) -> &'static str {
    match (failed, tag) {
        (false, 1) => "微信已更新",
        (false, 2) => "QQ 已更新",
        (false, 3) => "课程已更新",
        (false, 4) => "账户日期已更新",
        (false, 5) => "公开活动已更新",
        (false, _) => "已更新",
        (true, 1) => "微信未完成",
        (true, 2) => "QQ 未完成",
        (true, 3) => "课程未完成",
        (true, 4) => "账户日期未完成",
        (true, 5) => "公开活动未完成",
        (true, _) => "更新未完成",
    }
}
fn idle_message(scope: crate::sync::RefreshScope) -> &'static str {
    match scope {
        crate::sync::RefreshScope::Wechat => "没有正在监视的微信群",
        crate::sync::RefreshScope::Qq => "没有正在监视的 QQ 群",
        crate::sync::RefreshScope::Mooc => "没有正在提醒的课程",
        crate::sync::RefreshScope::Accounts => "账户自动读取已停用",
        crate::sync::RefreshScope::Public => "没有已启用的公开来源",
        crate::sync::RefreshScope::Syxt => "思源学堂已停用",
        _ => "没有可刷新的内容",
    }
}
fn working_message(scope: crate::sync::RefreshScope) -> &'static str {
    match scope {
        crate::sync::RefreshScope::Wechat => "正在读取微信…",
        crate::sync::RefreshScope::Qq => "正在读取 QQ…",
        crate::sync::RefreshScope::Mooc => "正在读取课程…",
        crate::sync::RefreshScope::Accounts => "正在读取账户日期…",
        crate::sync::RefreshScope::Public => "正在读取公开活动…",
        _ => "正在收集更新…",
    }
}
fn scope_tag(scope: crate::sync::RefreshScope) -> isize {
    match scope {
        crate::sync::RefreshScope::Wechat => 1,
        crate::sync::RefreshScope::Qq => 2,
        crate::sync::RefreshScope::Mooc => 3,
        crate::sync::RefreshScope::Accounts => 4,
        crate::sync::RefreshScope::Public => 5,
        _ => 0,
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WorkAfterSyxt {
    None,
    Accounts,
    All,
}
/// What happens after 思源采集 returns. A sealed account was already submitted
/// inside that attempt, so the rest of this refresh still runs. Without a seal,
/// a full refresh waits for the login window and then resumes without 思源.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SyxtFollow {
    Stop,
    ContinueAll,
    ResumeAfterLogin,
    ContinueAccounts,
}
impl SyxtFollow {
    fn lparam(self) -> isize {
        match self {
            Self::Stop => 0,
            Self::ContinueAll => 1,
            Self::ResumeAfterLogin => 2,
            Self::ContinueAccounts => 3,
        }
    }
    fn from_lparam(value: isize) -> Self {
        match value {
            1 => Self::ContinueAll,
            2 => Self::ResumeAfterLogin,
            3 => Self::ContinueAccounts,
            _ => Self::Stop,
        }
    }
    fn continues(self) -> bool {
        matches!(self, Self::ContinueAll | Self::ContinueAccounts)
    }
}
pub(crate) fn syxt_follow(after: WorkAfterSyxt, code: usize, sealed: bool) -> SyxtFollow {
    match (after, code == 2, sealed) {
        (WorkAfterSyxt::None, _, _) => SyxtFollow::Stop,
        (WorkAfterSyxt::Accounts, true, false) => SyxtFollow::Stop,
        (WorkAfterSyxt::All, true, false) => SyxtFollow::ResumeAfterLogin,
        (WorkAfterSyxt::All, _, _) => SyxtFollow::ContinueAll,
        (WorkAfterSyxt::Accounts, _, _) => SyxtFollow::ContinueAccounts,
    }
}
unsafe fn start_refresh() {
    start_work(WorkAfterSyxt::All, true);
}
unsafe fn start_widget_refresh() {
    if app().busy {
        return;
    }
    let scopes = crate::sync::widget_refresh_scopes(&app().settings);
    if scopes.is_empty() {
        app().message = "没有可刷新的内容".into();
        invalidate(app().settings_window);
        invalidate(app().widget);
        return;
    }
    let accounts = scopes.contains(&crate::sync::RefreshScope::Accounts);
    let syxt = scopes.contains(&crate::sync::RefreshScope::Syxt);
    start_work(
        if accounts {
            WorkAfterSyxt::Accounts
        } else {
            WorkAfterSyxt::None
        },
        syxt,
    );
}
unsafe fn start_section_refresh() {
    if app().busy {
        notify(app().settings_window, "请先完成当前连接或读取");
        return;
    }
    heal_codex_executable();
    let a = app();
    let Some(scope) = section_scope(a.settings_section) else {
        return;
    };
    if !crate::sync::refresh_targets(&a.settings, scope) {
        a.message = idle_message(scope).into();
        invalidate(a.settings_window);
        invalidate(a.widget);
        return;
    }
    if scope == crate::sync::RefreshScope::Syxt {
        start_work(WorkAfterSyxt::None, true);
        return;
    }
    a.busy = true;
    a.message = working_message(scope).into();
    invalidate(a.widget);
    invalidate(a.settings_window);
    let paths = a.paths.clone();
    let settings = a.settings.clone();
    let hwnd = a.widget.0 as isize;
    let tag = scope_tag(scope);
    std::thread::spawn(move || {
        let result = crate::sync::refresh_reporting(&paths, &settings, scope, &mut || {
            post_source_status(hwnd);
        });
        if result.is_err() {
            platform::log(&paths, "refresh aborted; cached data retained");
        }
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd as *mut _)),
                FINISHED,
                WPARAM(usize::from(
                    result.as_ref().is_err()
                        || result.is_ok_and(|report| !report.failures.is_empty()),
                )),
                LPARAM(tag),
            );
        }
    });
}
unsafe fn start_session(refresh_boot: bool) {
    start_work(
        if refresh_boot {
            WorkAfterSyxt::All
        } else {
            WorkAfterSyxt::None
        },
        app().settings.syxt,
    );
}
unsafe fn start_work(after: WorkAfterSyxt, include_syxt: bool) {
    heal_codex_executable();
    let a = app();
    if a.busy || (after == WorkAfterSyxt::None && !include_syxt) {
        return;
    }
    a.busy = true;
    a.message = match after {
        WorkAfterSyxt::All => "正在收集更新…".into(),
        WorkAfterSyxt::Accounts if !(include_syxt && a.settings.syxt) => "正在读取账户日期…".into(),
        _ => "正在读取思源待办…".into(),
    };
    invalidate(a.widget);
    invalidate(a.settings_window);
    let paths = a.paths.clone();
    let mut settings = a.settings.clone();
    let hwnd = a.widget.0 as isize;
    std::thread::spawn(move || {
        let mut syxt_incomplete = false;
        if include_syxt && settings.syxt {
            let code = match (|| -> Result<()> {
                let _lock = crate::process::UpdateLock::acquire(&paths.root)?;
                crate::syxt::commit(&paths)?;
                Ok(())
            })() {
                Ok(()) => 0,
                Err(error) => {
                    let message = error.to_string();
                    let code = usize::from(message.contains("NeedsLogin"));
                    let code = if code == 1 { 2 } else { 1 };
                    if let Ok(db) = Store::open(&paths.db()) {
                        let _ = db.status(
                            "syxt",
                            if code == 2 { "NeedsLogin" } else { "Failed" },
                            &message,
                        );
                    }
                    code
                }
            };
            syxt_incomplete = code != 0;
            let follow = syxt_follow(after, code, crate::syxt::credentials_ready(&paths));
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd as *mut _)),
                    SYXT_DONE,
                    WPARAM(code),
                    LPARAM(follow.lparam()),
                );
            }
            if !follow.continues() {
                return;
            }
            settings.syxt = false;
        } else if !include_syxt {
            settings.syxt = false;
        }
        let scope = match after {
            WorkAfterSyxt::None => return,
            WorkAfterSyxt::Accounts => crate::sync::RefreshScope::Accounts,
            WorkAfterSyxt::All => crate::sync::RefreshScope::All,
        };
        let tag = isize::from(after == WorkAfterSyxt::Accounts && !include_syxt) * 4;
        let result = crate::sync::refresh_reporting(&paths, &settings, scope, &mut || {
            post_source_status(hwnd);
        });
        if result.is_err() {
            platform::log(&paths, "refresh aborted; cached data retained");
        }
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd as *mut _)),
                FINISHED,
                WPARAM(usize::from(
                    syxt_incomplete
                        || result.as_ref().is_err()
                        || result.is_ok_and(|r| !r.failures.is_empty()),
                )),
                LPARAM(tag),
            );
        }
    });
}
unsafe fn show_calendar() -> Result<()> {
    let a = app();
    if a.calendar.0.is_null() {
        a.calendar = create_window(
            MONTH_CLASS,
            "Sifmo · 月历与事件",
            WS_OVERLAPPEDWINDOW,
            WINDOW_EX_STYLE::default(),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1120,
            820,
            None,
        )?;
    }
    let _ = ShowWindow(a.calendar, SW_SHOW);
    let _ = SetForegroundWindow(a.calendar);
    invalidate(a.calendar);
    Ok(())
}
unsafe fn control(
    parent: HWND,
    class: &str,
    label: &str,
    id: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    style: WINDOW_STYLE,
) -> Result<HWND> {
    let s = dpi(parent);
    let h = if class == "BUTTON" {
        h.max(app().settings.theme.buttons.height)
    } else {
        h
    };
    let r = rect(x, y, w, h, s);
    let is_button = class == "BUTTON";
    let style = if is_button {
        WINDOW_STYLE((style.0 & !0xf) | BS_OWNERDRAW as u32)
    } else {
        style
    };
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE::default(),
        PCWSTR(wide(class).as_ptr()),
        PCWSTR(wide(label).as_ptr()),
        WS_CHILD | WS_VISIBLE | style,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        Some(parent),
        Some(HMENU(id as *mut _)),
        Some(app().instance),
        None,
    )?;
    let key = (s * 96.0) as u32;
    let font_family = app().settings.theme.font_family.clone();
    let font_weight = app().settings.theme.text_weight(false);
    let font = *app().control_fonts.entry(key).or_insert_with(|| {
        CreateFontW(
            -(13.0 * s) as i32,
            0,
            0,
            0,
            font_weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH.0 as u32 | FF_ROMAN.0 as u32,
            PCWSTR(wide(&font_family).as_ptr()),
        )
    });
    SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    if is_button {
        SetWindowSubclass(hwnd, Some(control_button_proc), 1, 0).ok()?;
    }
    Ok(hwnd)
}
unsafe extern "system" fn control_button_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let mut tracking = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                ..Default::default()
            };
            let _ = TrackMouseEvent(&mut tracking);
            invalidate(hwnd);
        }
        WM_MOUSELEAVE | WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE => invalidate(hwnd),
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(hwnd, Some(control_button_proc), id);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, w, l)
}
unsafe fn draw_control_button(item: &DRAWITEMSTRUCT) {
    let theme = app().settings.theme.clone();
    let s = dpi(item.hwndItem);
    let disabled = item.itemState.0 & ODS_DISABLED.0 != 0;
    let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
    let focus = item.itemState.0 & ODS_FOCUS.0 != 0;
    let primary = matches!(
        item.CtlID,
        SAVE | SAVE_COURSES
            | DISCOVER_COURSES
            | GENERAL
            | ADD_GROUP
            | COURSE_PICKER
            | REFRESH_CODEX
    );
    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    let _ = ScreenToClient(item.hwndItem, &mut cursor);
    let hover = cursor.x >= 0
        && cursor.y >= 0
        && cursor.x < item.rcItem.right
        && cursor.y < item.rcItem.bottom;
    fill(item.hDC, item.rcItem, color(&theme.background));
    let background = if disabled {
        &theme.border
    } else if primary {
        if pressed {
            &theme.buttons.primary_pressed
        } else if hover {
            &theme.buttons.primary_hover
        } else {
            &theme.blue
        }
    } else if pressed {
        &theme.buttons.pressed
    } else if hover {
        &theme.buttons.hover
    } else {
        &theme.card
    };
    let border = if focus {
        &theme.blue
    } else if primary {
        background
    } else {
        &theme.border
    };
    let brush = CreateSolidBrush(color(background));
    let pen = CreatePen(
        PS_SOLID,
        (if focus { 2.0 } else { 1.0 } * s).round().max(1.0) as i32,
        color(border),
    );
    let old_brush = SelectObject(item.hDC, brush.into());
    let old_pen = SelectObject(item.hDC, pen.into());
    let radius = (theme.buttons.radius as f32 * 2.0 * s) as i32;
    let r = item.rcItem;
    let _ = RoundRect(
        item.hDC,
        r.left + 1,
        r.top + 1,
        r.right - 1,
        r.bottom - 1,
        radius,
        radius,
    );
    SelectObject(item.hDC, old_pen);
    SelectObject(item.hDC, old_brush);
    let _ = DeleteObject(pen.into());
    let _ = DeleteObject(brush.into());
    let mut label = vec![0u16; GetWindowTextLengthW(item.hwndItem).max(0) as usize + 1];
    let count = GetWindowTextW(item.hwndItem, &mut label);
    let font = SendMessageW(item.hwndItem, WM_GETFONT, WPARAM(0), LPARAM(0));
    let old_font = SelectObject(item.hDC, HGDIOBJ(font.0 as *mut _));
    SetBkMode(item.hDC, TRANSPARENT);
    SetTextColor(
        item.hDC,
        color(if disabled {
            &theme.muted
        } else if primary {
            &theme.card
        } else {
            &theme.text
        }),
    );
    let mut label_rect = r;
    label_rect.left += (12.0 * s) as i32;
    label_rect.right -= (12.0 * s) as i32;
    let _ = DrawTextW(
        item.hDC,
        &mut label[..count as usize],
        &mut label_rect,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    SelectObject(item.hDC, old_font);
}
const SECTIONS: [&str; 8] = [
    "常规与 API",
    "微信",
    "QQ",
    "MOOC 课程",
    "订阅与余额",
    "公开活动",
    "思源学堂",
    "本研课表",
];
pub(crate) fn section_commands(section: usize) -> &'static [(u32, &'static str)] {
    match section {
        0 => &[
            (GENERAL, "编辑 API 与快捷键"),
            (VERIFY_API, "验证 API"),
            (DATA_DIR, "打开数据目录"),
        ],
        1 => &[
            (REFRESH_SECTION, "刷新微信"),
            (ADD_GROUP, "添加账户"),
            (EDIT_SOURCE, "编辑账户"),
            (PREPARE_ACCOUNT, "准备账户"),
            (CHAT_SETUP, "连接器配置"),
            (OPEN_GROUPS, "群聊"),
        ],
        2 => &[
            (REFRESH_SECTION, "刷新 QQ"),
            (ADD_GROUP, "添加账户"),
            (EDIT_SOURCE, "编辑账户"),
            (PREPARE_ACCOUNT, "准备账户"),
            (CHAT_SETUP, "连接器配置"),
            (OPEN_GROUPS, "群聊"),
        ],
        3 => &[
            (REFRESH_SECTION, "刷新课程"),
            (COURSE_PICKER, "选择提醒课程"),
            (LOGIN_MOOC, "连接 MOOC"),
            (ADD_COURSE, "添加课程链接"),
            (EDIT_SOURCE, "编辑课程"),
            (TOGGLE_SOURCE, "提醒 / 静音"),
        ],
        4 => &[
            (ADD_SUB, "添加订阅"),
            (EDIT_SOURCE, "编辑连接"),
            (SUB_REFRESH, "读取所选"),
            (REFRESH_SECTION, "刷新全部"),
            (SUB_CONNECT, "连接账户"),
            (SUB_BILLING, "连接账单"),
            (SUB_DETAILS, "查看详情"),
            (TOGGLE_SOURCE, "启用 / 停用"),
            (SUB_VISIBLE, "显示 / 隐藏卡片"),
            (SUB_UP, "上移"),
            (SUB_DOWN, "下移"),
            (SUB_REMOVE, "移除订阅"),
        ],
        5 => &[
            (REFRESH_SECTION, "刷新公开活动"),
            (TOGGLE_SOURCE, "启用 / 停用来源"),
            (DATA_DIR, "编辑来源配置"),
        ],
        6 => &[
            (REFRESH_SECTION, "刷新待办"),
            (LOGIN_SYXT, "连接思源学堂"),
            (TOGGLE_SOURCE, "启用 / 停用"),
        ],
        _ => &[(IMPORT_TIMETABLE, "读取本学期课表")],
    }
}
unsafe fn paint_settings(dc: HDC, _client: RECT, s: f32, hits: &mut Vec<Hit>) {
    let a = app();
    let t = a.settings.theme.clone();
    rounded(dc, rect(14, 20, 178, 630, s), color(&t.card), s);
    text(
        dc,
        "设置",
        rect(32, 35, 140, 45, s),
        26,
        color(&t.text),
        true,
        s,
    );
    for (i, label) in SECTIONS.iter().enumerate() {
        let r = rect(25, 100 + i as i32 * 57, 155, 42, s);
        if i == a.settings_section {
            rounded(dc, r, color("#EEF3FF"), s);
        }
        text(
            dc,
            label,
            rect(39, 110 + i as i32 * 57, 134, 27, s),
            14,
            color(if i == a.settings_section {
                &t.blue
            } else {
                &t.muted
            }),
            i == a.settings_section,
            s,
        );
        hits.push(Hit {
            rect: r,
            action: Action::Command(SOURCE_SECTION + i as u32),
        });
    }
    text(
        dc,
        if a.failure_filter.is_some() {
            "来源状态"
        } else {
            SECTIONS[a.settings_section]
        },
        rect(220, 30, 690, 40, s),
        25,
        color(&t.text),
        true,
        s,
    );
    if a.settings_section == 0 && a.failure_filter.is_none() {
        rounded(dc, rect(220, 190, 705, 330, s), color(&t.card), s);
        let details = format!(
            "DeepSeek\n{}  ·  {}\n\n显示 / 隐藏\n{}\n\n启动与数据\n{}\n北京时间 · 数据保存在本机",
            a.settings.deepseek.model,
            a.settings.deepseek.base_url,
            a.settings.hotkey,
            if a.settings.startup {
                "随登录启动"
            } else {
                "手动启动"
            }
        );
        text(
            dc,
            &details,
            rect(242, 211, 658, 292, s),
            15,
            color(&t.text),
            false,
            s,
        );
    }
    let note = match a.settings_section {
        0 => "API Key 由 Windows 保护。更换快捷键后立即生效。",
        1 => "账户在这一页。群聊在单独的窗口里按名称查找，只列出仍在的群。",
        2 => "账户在这一页。群聊在单独的窗口里按名称查找。已退出的群不列出。",
        3 => "仅勾选的课程学期会采集和显示提醒；静音后已有事件也会隐藏。",
        4 => "会员日期自动获取。Codex 仅显示每周额度。未提供的日期保持空缺。",
        5 => "优先读取官方来源。来源异常时保留已保存的事件。",
        6 => "登录成功后窗口自动关闭，并读取待办。之后每次打开程序都会读取。从列表消失的待办记为已完成。",
        _ => "读取本学期课表和已排考试。沿用 WebVPN，教务认证自动提交。再按会更新；改过的课和考试保留。",
    };
    text(
        dc,
        note,
        rect(222, 574, 700, 57, s),
        12,
        color(&t.muted),
        false,
        s,
    );
    let message = if a.busy {
        "正在读取，请稍候…".to_string()
    } else {
        a.message.clone()
    };
    if !a.busy && status_view(&message).is_some() {
        let line = rect(222, 637, 700, 30, s);
        let px = underline(dc, &message, line, 11, color(&t.blue), s);
        let logical = ((px as f32 / s) as i32).clamp(1, 700);
        hits.push(Hit {
            rect: rect(222, 637, logical, 30, s),
            action: Action::Command(SHOW_STATUS),
        });
    } else {
        text(
            dc,
            &message,
            rect(222, 637, 700, 30, s),
            11,
            color(&t.blue),
            false,
            s,
        );
    }
}
unsafe fn show_failure_status() -> Result<()> {
    let view = status_view(&app().message).unwrap_or(StatusView::All);
    show_settings()?;
    app().failure_filter = Some(view);
    let _ = ShowWindow(app().source_list, SW_SHOW);
    let rows = section_commands(app().settings_section).len().div_ceil(3) as i32;
    let top = 88 + rows * 48 + 18;
    let height = (556 - top).max(160);
    let r = rect(220, top, 705, height, dpi(app().settings_window));
    let _ = SetWindowPos(
        app().source_list,
        None,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    refresh_source_list();
    invalidate(app().settings_window);
    let _ = SetForegroundWindow(app().settings_window);
    Ok(())
}
unsafe fn heal_codex_executable() {
    let a = app();
    let resolved = crate::accounts::usable_codex_executable(&a.settings.accounts.codex_executable);
    if resolved != a.settings.accounts.codex_executable {
        a.settings.accounts.codex_executable = resolved;
        let _ = a.settings.save(&a.paths);
    }
}
unsafe fn show_settings() -> Result<()> {
    if app().settings_window.0.is_null() {
        let h = create_window(
            SETTINGS_CLASS,
            "Sifmo · 设置与来源",
            WS_OVERLAPPEDWINDOW,
            WINDOW_EX_STYLE::default(),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            980,
            900,
            None,
        )?;
        app().settings_window = h;
        app().source_list = control(
            h,
            "LISTBOX",
            "",
            700,
            220,
            190,
            705,
            366,
            WS_BORDER | WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE(LBS_NOTIFY as u32),
        )?;
    }
    set_settings_section(app().settings_section)?;
    let _ = ShowWindow(app().settings_window, SW_SHOW);
    let _ = SetForegroundWindow(app().settings_window);
    Ok(())
}
unsafe fn set_settings_section(section: usize) -> Result<()> {
    app().failure_filter = None;
    app().settings_section = section.min(SECTIONS.len() - 1);
    let old = std::mem::take(&mut app().settings_buttons);
    for (_, h) in old {
        let _ = DestroyWindow(h);
    }
    for (i, (id, label)) in section_commands(app().settings_section).iter().enumerate() {
        let h = control(
            app().settings_window,
            "BUTTON",
            label,
            *id,
            220 + (i % 3) as i32 * 240,
            88 + (i / 3) as i32 * 48,
            225,
            app().settings.theme.buttons.height,
            WS_TABSTOP,
        )?;
        app().settings_buttons.push((*id, h));
    }
    let _ = ShowWindow(
        app().source_list,
        if app().settings_section == 0 {
            SW_HIDE
        } else {
            SW_SHOW
        },
    );
    let rows = section_commands(app().settings_section).len().div_ceil(3) as i32;
    let top = 88 + rows * 48 + 18;
    let r = rect(220, top, 705, 556 - top, dpi(app().settings_window));
    let _ = SetWindowPos(
        app().source_list,
        None,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    refresh_source_list();
    invalidate(app().settings_window);
    Ok(())
}
unsafe fn show_course_picker() -> Result<()> {
    if app().course_window.0.is_null() {
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        })
        .ok()?;
        let h = create_window(
            COURSES_CLASS,
            "Sifmo · 选择 MOOC 提醒课程",
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            WS_EX_DLGMODALFRAME,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            840,
            630,
            Some(app().settings_window),
        )?;
        app().course_window = h;
        control(
            h,
            "STATIC",
            "勾选需要提醒的课程学期",
            0,
            24,
            20,
            760,
            30,
            WINDOW_STYLE::default(),
        )?;
        control(
            h,
            "STATIC",
            "新发现的课程默认不勾选。未选课程不会采集，已保存的提醒也会隐藏。",
            0,
            24,
            56,
            760,
            28,
            WINDOW_STYLE::default(),
        )?;
        control(
            h,
            "BUTTON",
            "登录 MOOC",
            LOGIN_MOOC,
            24,
            96,
            150,
            32,
            WS_TABSTOP,
        )?;
        control(
            h,
            "BUTTON",
            "读取我的课程列表",
            DISCOVER_COURSES,
            188,
            96,
            220,
            32,
            WS_TABSTOP,
        )?;
        control(
            h,
            "BUTTON",
            "添加课程链接",
            ADD_COURSE,
            422,
            96,
            170,
            32,
            WS_TABSTOP,
        )?;
        let list = control(
            h,
            "SysListView32",
            "",
            702,
            24,
            148,
            775,
            350,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(LVS_REPORT),
        )?;
        app().course_list = list;
        SendMessageW(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            WPARAM(0),
            LPARAM((LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize),
        );
        for (i, (label, width)) in [("课程", 505), ("教学学期", 235)].into_iter().enumerate()
        {
            let mut value = wide(label);
            let column = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_WIDTH,
                cx: (width as f32 * dpi(h)) as i32,
                pszText: windows::core::PWSTR(value.as_mut_ptr()),
                ..Default::default()
            };
            SendMessageW(
                list,
                LVM_INSERTCOLUMNW,
                WPARAM(i),
                LPARAM(&column as *const _ as isize),
            );
        }
        control(
            h,
            "BUTTON",
            "保存选择",
            SAVE_COURSES,
            626,
            522,
            170,
            35,
            WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
        )?;
    }
    refresh_course_list();
    let _ = ShowWindow(app().course_window, SW_SHOW);
    let _ = SetForegroundWindow(app().course_window);
    Ok(())
}
unsafe fn refresh_course_list() {
    let h = app().course_list;
    if h.0.is_null() {
        return;
    }
    SendMessageW(h, LVM_DELETEALLITEMS, WPARAM(0), LPARAM(0));
    app().course_rows.clear();
    let courses = app().settings.courses.clone();
    for (i, c) in courses.iter().enumerate() {
        let mut name = wide(&c.name);
        let item = LVITEMW {
            mask: LVIF_TEXT,
            iItem: i as i32,
            pszText: windows::core::PWSTR(name.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            h,
            LVM_INSERTITEMW,
            WPARAM(0),
            LPARAM(&item as *const _ as isize),
        );
        let mut term = wide(&c.term_id);
        let sub = LVITEMW {
            iSubItem: 1,
            pszText: windows::core::PWSTR(term.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            h,
            LVM_SETITEMTEXTW,
            WPARAM(i),
            LPARAM(&sub as *const _ as isize),
        );
        let state = LVITEMW {
            stateMask: LVIS_STATEIMAGEMASK,
            state: LIST_VIEW_ITEM_STATE_FLAGS((if c.enabled { 2 } else { 1 }) << 12),
            ..Default::default()
        };
        SendMessageW(
            h,
            LVM_SETITEMSTATE,
            WPARAM(i),
            LPARAM(&state as *const _ as isize),
        );
        app().course_rows.push(i);
    }
}
unsafe fn read_course_selection() -> Settings {
    let mut settings = app().settings.clone();
    for (row, index) in app().course_rows.iter().enumerate() {
        let state = SendMessageW(
            app().course_list,
            LVM_GETITEMSTATE,
            WPARAM(row),
            LPARAM(LVIS_STATEIMAGEMASK.0 as isize),
        )
        .0 as u32;
        settings.courses[*index].enabled = (state >> 12) == 2;
    }
    settings
}
unsafe fn save_course_selection() -> Result<()> {
    let settings = read_course_selection();
    settings.save(&app().paths)?;
    app().settings = settings;
    app().message = "课程选择已保存".into();
    let _ = ShowWindow(app().course_window, SW_HIDE);
    refresh_source_list();
    invalidate(app().widget);
    invalidate(app().calendar);
    invalidate(app().settings_window);
    Ok(())
}
unsafe fn start_source_work(kind: u32) {
    if app().busy {
        return;
    }
    if kind == DISCOVER_COURSES && !app().course_list.0.is_null() {
        let settings = read_course_selection();
        if let Err(error) = settings.save(&app().paths) {
            notify(app().course_window, &error.to_string());
            return;
        }
        app().settings = settings;
    }
    app().busy = true;
    if kind == DISCOVER_COURSES {
        let _ = EnableWindow(app().course_list, false);
    }
    let paths = app().paths.clone();
    let hwnd = app().widget.0 as isize;
    std::thread::spawn(move || {
        let scope = source_work_scope(kind);
        let result = (|| -> Result<()> {
            let _lock = crate::process::UpdateLock::acquire(&paths.root)?;
            let mut settings = Settings::load(&paths)?;
            match kind {
                DISCOVER_COURSES => {
                    let courses = crate::connectors::discover_courses(&paths)?;
                    settings = Settings::load(&paths)?;
                    settings.merge_discovered_courses(courses);
                    settings.save(&paths)?;
                }
                VERIFY_API => crate::deepseek::check_key(&settings, &platform::unprotect(&paths)?)?,
                REFRESH_GROK => {
                    let account = crate::accounts::grok(&paths)?;
                    Store::open(&paths.db())?.account(&account)?;
                    settings = Settings::load(&paths)?;
                    settings.accounts.grok = true;
                    settings.save(&paths)?;
                }
                _ => {
                    if !settings.accounts.codex_executable.is_file() {
                        settings.accounts.codex_executable =
                            crate::accounts::default_codex_executable();
                    }
                    let executable = settings.accounts.codex_executable.clone();
                    let account = crate::accounts::codex(&settings, &paths)?;
                    Store::open(&paths.db())?.account(&account)?;
                    settings = Settings::load(&paths)?;
                    settings.accounts.codex_executable = executable;
                    settings.accounts.codex = true;
                    settings.save(&paths)?;
                }
            }
            Store::open(&paths.db())?.status(scope, "Ok", "已完成读取")?;
            Ok(())
        })();
        if let Err(e) = &result {
            if let Ok(db) = Store::open(&paths.db()) {
                let _ = db.status(
                    scope,
                    if e.to_string().contains("NeedsLogin") {
                        "NeedsLogin"
                    } else {
                        "Failed"
                    },
                    &e.to_string(),
                );
            }
        }
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut _)),
            SOURCE_DONE,
            WPARAM(usize::from(result.is_err())),
            LPARAM(kind as isize),
        );
    });
    invalidate(app().settings_window);
}
unsafe fn refresh_source_list() {
    let a = app();
    if a.source_list.0.is_null() {
        return;
    }
    let selected = SendMessageW(a.source_list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    SendMessageW(a.source_list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
    a.source_keys.clear();
    if let Some(view) = a.failure_filter {
        let statuses = a.db.statuses().unwrap_or_default();
        let mut rows = failure_rows(&a.settings, &statuses, view);
        if rows.is_empty() {
            rows.push("没有未完成的来源".into());
        }
        for row in rows {
            let value = wide(&row);
            SendMessageW(
                a.source_list,
                LB_ADDSTRING,
                WPARAM(0),
                LPARAM(value.as_ptr() as isize),
            );
            a.source_keys.push(("status".into(), 0));
        }
        SendMessageW(
            a.source_list,
            LB_SETCURSEL,
            WPARAM(selected.max(0) as usize),
            LPARAM(0),
        );
        return;
    }
    let statuses = a.db.statuses().unwrap_or_default();
    let accounts = a.settings.chat_accounts.clone();
    let mut entries: Vec<(String, usize, String, String)> = Vec::new();
    if a.settings_section == 1 || a.settings_section == 2 {
        let provider = if a.settings_section == 1 {
            "wechat"
        } else {
            "qq"
        };
        for (i, account) in accounts.iter().enumerate() {
            if account.provider != provider {
                continue;
            }
            entries.push((
                "account".into(),
                i,
                format!(
                    "{} · {}",
                    account.account,
                    if account.sha256.is_empty() {
                        "未验证"
                    } else {
                        "已验证"
                    }
                ),
                account.scope(),
            ));
        }
    }
    for (i, c) in a.settings.courses.iter().enumerate() {
        entries.push((
            "course".into(),
            i,
            format!(
                "{} · MOOC · {}",
                if c.enabled { "已启用" } else { "停用" },
                c.name
            ),
            format!("mooc:{}:{}", c.id, c.term_id),
        ));
    }
    for (i, p) in a.settings.public_sources.iter().enumerate() {
        entries.push((
            "public".into(),
            i,
            format!("{} · {}", if p.enabled { "已启用" } else { "停用" }, p.name),
            p.id.clone(),
        ));
    }
    entries.push((
        "syxt".into(),
        0,
        format!(
            "思源学堂 · {}",
            if a.settings.syxt {
                "已启用"
            } else {
                "停用"
            }
        ),
        "syxt".into(),
    ));
    entries.push(("jwxt".into(), 0, "本学期课表".into(), "jwxt".into()));
    for (i, entry) in a
        .settings
        .subscriptions
        .iter()
        .enumerate()
        .filter(|(_, e)| !e.archived)
    {
        entries.push((
            "subscription".into(),
            i,
            format!(
                "{} · {} · {}",
                entry.name(),
                if entry.enabled { "启用" } else { "停用" },
                if entry.visible {
                    "卡片显示"
                } else {
                    "卡片隐藏"
                }
            ),
            entry.scope(),
        ));
    }
    for (kind, index, label, scope) in entries {
        let section = match kind.as_str() {
            "account" | "group" => a.settings_section,
            "course" => 3,
            "Codex" | "Grok" | "subscription" => 4,
            "syxt" => 6,
            "jwxt" => 7,
            _ => 5,
        };
        if section != a.settings_section {
            continue;
        }
        let status = statuses
            .iter()
            .find(|(s, _, _)| s == &scope)
            .map(|(_, state, message)| {
                format!(
                    "  [{}] {message}",
                    source_state_label(state).unwrap_or(state)
                )
            })
            .unwrap_or_default();
        let value = wide(&format!("{label}{status}"));
        SendMessageW(
            a.source_list,
            LB_ADDSTRING,
            WPARAM(0),
            LPARAM(value.as_ptr() as isize),
        );
        a.source_keys.push((kind, index));
    }
    SendMessageW(
        a.source_list,
        LB_SETCURSEL,
        WPARAM(selected.max(0) as usize),
        LPARAM(0),
    );
}
unsafe fn selection() -> Option<(String, usize)> {
    let a = app();
    let i = SendMessageW(a.source_list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    if i < 0 {
        None
    } else {
        a.source_keys.get(i as usize).cloned()
    }
}
unsafe fn command(hwnd: HWND, id: u32) -> Result<()> {
    match id {
        id if (SOURCE_SECTION..SOURCE_SECTION + SECTIONS.len() as u32).contains(&id) => {
            set_settings_section((id - SOURCE_SECTION) as usize)?
        }
        ADD_SUB => pick_subscription()?,
        SUB_CONNECT | SUB_BILLING | SUB_REFRESH | SUB_DETAILS | SUB_VISIBLE | SUB_UP | SUB_DOWN
        | SUB_REMOVE => subscription_command(id)?,
        COURSE_PICKER => show_course_picker()?,
        SAVE_COURSES => save_course_selection()?,
        DISCOVER_COURSES | REFRESH_CODEX | VERIFY_API | REFRESH_GROK => start_source_work(id),
        SHOW => reveal_widget(),
        MONTH => show_calendar()?,
        REFRESH => start_refresh(),
        WIDGET_REFRESH => start_widget_refresh(),
        REFRESH_SECTION => start_section_refresh(),
        SETTINGS => show_settings()?,
        SHOW_STATUS => show_failure_status()?,
        QUIT => {
            if app().busy {
                notify(hwnd, "更新仍在进行，完成后可退出。");
            } else {
                let _ = DestroyWindow(app().widget);
            }
        }
        GENERAL => show_general()?,
        ADD_GROUP => show_chat_account(None)?,
        OPEN_GROUPS => show_group_window()?,
        LIST_GROUPS => list_selected_groups(hwnd)?,
        ADD_COURSE => show_course(None)?,
        EDIT_SOURCE => edit_selected_source()?,
        TOGGLE_SOURCE => {
            if app().settings_section == 4 && app().busy {
                bail!("正在更新，请稍候");
            }
            if hwnd == app().group_window {
                toggle_selected_group()?;
                return Ok(());
            }
            if let Some((kind, i)) = selection() {
                let a = app();
                match kind.as_str() {
                    "account" => {
                        notify(hwnd, "请点选要监视的群");
                        return Ok(());
                    }
                    "group" => a.settings.groups[i].enabled = !a.settings.groups[i].enabled,
                    "course" => a.settings.courses[i].enabled = !a.settings.courses[i].enabled,
                    "public" => {
                        a.settings.public_sources[i].enabled = !a.settings.public_sources[i].enabled
                    }
                    "Codex" => a.settings.accounts.codex = !a.settings.accounts.codex,
                    "Grok" => a.settings.accounts.grok = !a.settings.accounts.grok,
                    "subscription" => {
                        a.settings.subscriptions[i].enabled = !a.settings.subscriptions[i].enabled;
                        a.settings.subscriptions[i].revision += 1;
                    }
                    "syxt" => a.settings.syxt = !a.settings.syxt,
                    _ => {}
                }
                a.settings.save(&a.paths)?;
                refresh_source_list();
                invalidate(a.widget);
                invalidate(a.calendar);
            }
        }
        LOGIN_MOOC => login("mooc", "https://www.icourse163.org/"),
        LOGIN_SYXT => login("syxt", &crate::syxt::login_url()),
        IMPORT_TIMETABLE => import_timetable(),
        LOGIN_GROK => login("grok", "https://grok.com/"),
        BILLING => login(
            "codex-billing",
            "https://chatgpt.com/#settings/Subscription",
        ),
        CHAT_SETUP => {
            let selection = selection();
            let account = crate::chat_setup::selected_account(
                selection.as_ref().map(|(k, i)| (k.as_str(), *i)),
                &app().settings.chat_accounts,
            )?
            .clone();
            let index = selection.unwrap().1;
            let install = std::env::current_exe()?;
            let hints = crate::chat_setup::machine_hints(
                install.parent().unwrap_or(std::path::Path::new(".")),
                app().settings.tool_search_depth,
                app().settings.tool_search_dirs,
            );
            let report = crate::chat_setup::fill_missing_setup(&account.to_group(), &hints)?;
            let summary = report.summary();
            let setup = crate::chat_setup::load(&account.to_group())?;
            let mut fields = vec![Field::new(
                if account.provider == "qq" {
                    "账户 nt_msg.db 完整路径（空白自动查找）"
                } else {
                    "账户 db_storage 完整路径（空白自动查找）"
                },
                setup.database,
            )];
            if account.provider == "qq" {
                fields.push(Field::new(
                    "sqlcipher.exe 完整路径（空白自动查找）",
                    setup.sqlcipher,
                ));
                fields.push(Field::new(
                    "windows_ntqq_get_key.ps1 完整路径（空白自动查找）",
                    setup.key_script,
                ));
            }
            if !summary.is_empty() {
                notify(hwnd, &summary);
            }
            show_form("Sifmo · 连接器配置", FormAction::ChatSetup(index), fields)?;
        }
        PREPARE_ACCOUNT => prepare_selected()?,
        DATA_DIR => {
            shell_open(&app().paths.root.to_string_lossy());
        }
        SAVE => save_form()?,
        CANCEL => {
            if !app().form_window.0.is_null() {
                let h = app().form_window;
                app().form_window = HWND::default();
                app().form = None;
                let _ = DestroyWindow(h);
            }
        }
        NEW_EVENT => show_event(None)?,
        REVIEW => {
            app().review = !app().review;
            app().agenda_scroll = 0;
            invalidate(app().calendar);
        }
        SHOW_OPEN | SHOW_AGENDA | SHOW_DONE | SHOW_HOT => {
            let column = match id {
                SHOW_AGENDA => ScheduleColumn::Agenda,
                SHOW_DONE => ScheduleColumn::Done,
                SHOW_HOT => ScheduleColumn::Hot,
                _ => ScheduleColumn::Open,
            };
            let a = app();
            if hwnd == a.calendar {
                a.calendar_column = column;
                a.agenda_scroll = 0;
                invalidate(a.calendar);
            } else if hwnd == a.widget {
                a.widget_column = column;
                a.scroll = 0;
                invalidate(a.widget);
            }
        }
        BACK | NEXT => {
            let a = app();
            a.month = if id == NEXT {
                (a.month + Duration::days(32)).with_day(1).unwrap()
            } else {
                (a.month - Duration::days(1)).with_day(1).unwrap()
            };
            invalidate(a.calendar);
        }
        TODAY => {
            let a = app();
            a.selected = today();
            a.month = today().with_day(1).unwrap();
            a.review = false;
            invalidate(a.calendar);
        }
        _ => {}
    }
    Ok(())
}
unsafe fn shell_open(url: &str) {
    let _ = ShellExecuteW(
        None,
        w!("open"),
        PCWSTR(wide(url).as_ptr()),
        None,
        None,
        SW_SHOWNORMAL,
    );
}
unsafe fn import_timetable() {
    if app().busy {
        notify(app().settings_window, "请先完成当前连接或读取");
        return;
    }
    app().busy = true;
    app().message = "正在读取本研课表…".into();
    invalidate(app().settings_window);
    invalidate(app().widget);
    let paths = app().paths.clone();
    let hwnd = app().widget.0 as isize;
    std::thread::spawn(move || {
        let result = crate::jwxt::import(&paths);
        if let Err(error) = &result {
            if let Ok(db) = Store::open(&paths.db()) {
                let message = error.to_string();
                let _ = db.status(
                    "jwxt",
                    if message.contains("NeedsLogin") {
                        "NeedsLogin"
                    } else {
                        "Failed"
                    },
                    &message,
                );
            }
        }
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut _)),
            SOURCE_DONE,
            WPARAM(usize::from(result.is_err())),
            LPARAM(IMPORT_TIMETABLE as isize),
        );
    });
}
unsafe fn login(profile: &str, url: &str) {
    if app().busy {
        notify(app().settings_window, "请先完成当前连接或读取");
        return;
    }
    app().busy = true;
    let profile = profile.to_string();
    let url = url.to_string();
    let paths = app().paths.clone();
    let hwnd = app().widget.0 as isize;
    std::thread::spawn(move || {
        let kind = if profile == "mooc" {
            LOGIN_MOOC
        } else if profile == "grok" {
            LOGIN_GROK
        } else if profile == "syxt" {
            LOGIN_SYXT
        } else {
            BILLING
        };
        let scope = source_work_scope(kind);
        let mut reading = false;
        let script = if profile == "syxt" {
            Some(crate::syxt::login_script())
        } else {
            None
        };
        let result = (|| -> Result<()> {
            if profile == "syxt" {
                reading = true;
                match crate::syxt::events_from_saved_session(&paths) {
                    Ok(Some(events)) => {
                        let _lock = crate::process::UpdateLock::acquire(&paths.root)?;
                        crate::syxt::store(&paths, &events)?;
                        return Ok(());
                    }
                    Ok(None) => {}
                    Err(error) if crate::syxt::session_rejected(&error.to_string()) => {}
                    Err(error) => return Err(error),
                }
            }
            let mut launch = vec!["--login".into(), profile.clone(), url];
            if profile == "syxt" && crate::syxt::credentials_ready(&paths) {
                launch.push("autofill".into());
            }
            let bytes = crate::process::bounded(
                &std::env::current_exe()?,
                &launch,
                &paths.root,
                &[],
                script,
                std::time::Duration::from_secs(660),
                if profile == "syxt" {
                    8 * 1024 * 1024
                } else {
                    65536
                },
            )?;
            let value: serde_json::Value = serde_json::from_slice(&bytes)?;
            if let Some(error) = crate::browser::snapshot_failure(&value) {
                bail!("{error}");
            }
            if profile == "syxt" {
                reading = true;
                if value["ready"] != true || value["login"] == true {
                    bail!("NeedsLogin: 请在设置中连接思源学堂");
                }
                let _lock = crate::process::UpdateLock::acquire(&paths.root)?;
                let events = crate::syxt::events_from_snapshot(&value)?;
                crate::syxt::store(&paths, &events)?;
            } else {
                Store::open(&paths.db())?.status(
                    scope,
                    "NeedsSetup",
                    "连接窗口已关闭；请读取课程列表或账户日期验证登录",
                )?;
            }
            Ok(())
        })();
        if let Err(error) = &result {
            if let Ok(db) = Store::open(&paths.db()) {
                let message = if reading {
                    error.to_string()
                } else {
                    format!("登录未完成：{error}")
                };
                let _ = db.status(
                    scope,
                    if message.contains("NeedsLogin") {
                        "NeedsLogin"
                    } else {
                        "Failed"
                    },
                    &message,
                );
            }
        }
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut _)),
            SOURCE_DONE,
            WPARAM(usize::from(result.is_err())),
            LPARAM(kind as isize),
        );
    });
    invalidate(app().settings_window);
}
unsafe fn edit_selected_source() -> Result<()> {
    if let Some((kind, i)) = selection() {
        match kind.as_str() {
            "account" => show_chat_account(Some(i))?,
            "group" => notify(
                app().settings_window,
                "群来自列表。点选后用「监视 / 取消」。",
            ),
            "course" => show_course(Some(i))?,
            "subscription" => show_subscription(Some(i), None)?,
            "public" => notify(
                app().settings_window,
                "可在 settings.toml 修改公开来源；启用 / 停用可直接在此操作。",
            ),
            "syxt" => notify(
                app().settings_window,
                "点「连接思源学堂」。登录成功后窗口会自己关闭，并封存这次登录。",
            ),
            "jwxt" => notify(app().settings_window, "点「读取本学期课表」。"),
            _ => {}
        }
    }
    Ok(())
}
unsafe fn show_form(title: &str, action: FormAction, fields: Vec<Field>) -> Result<()> {
    let a = app();
    if !a.form_window.0.is_null() {
        let _ = SetForegroundWindow(a.form_window);
        return Ok(());
    }
    let rows = fields
        .iter()
        .map(|f| if f.multi { 94 } else { 62 })
        .sum::<i32>();
    let h = create_window(
        FORM_CLASS,
        title,
        WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
        WS_EX_DLGMODALFRAME,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        760,
        rows + 135,
        Some(a.settings_window),
    )?;
    a.form_window = h;
    let mut y = 18;
    let mut controls = Vec::new();
    for (i, f) in fields.iter().enumerate() {
        control(
            h,
            "STATIC",
            &f.label,
            0,
            23,
            y,
            690,
            21,
            WINDOW_STYLE::default(),
        )?;
        y += 24;
        let style = WS_BORDER
            | WS_TABSTOP
            | WINDOW_STYLE(ES_AUTOHSCROLL as u32)
            | if f.secret {
                WINDOW_STYLE(ES_PASSWORD as u32)
            } else {
                WINDOW_STYLE::default()
            }
            | if f.multi {
                WS_VSCROLL | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL) as u32)
            } else {
                WINDOW_STYLE::default()
            };
        let input = control(
            h,
            if f.choices.is_empty() {
                "EDIT"
            } else {
                "COMBOBOX"
            },
            &f.value,
            1000 + i as u32,
            23,
            y,
            690,
            if !f.choices.is_empty() {
                260
            } else if f.multi {
                62
            } else {
                27
            },
            if f.choices.is_empty() {
                style
            } else {
                WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32)
            },
        )?;
        if f.choices.is_empty() {
            SendMessageW(input, EM_SETLIMITTEXT, WPARAM(100000), LPARAM(0));
        } else {
            let mut selected = 0;
            for (n, (key, label)) in f.choices.iter().enumerate() {
                SendMessageW(
                    input,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide(label).as_ptr() as isize),
                );
                if key == &f.value {
                    selected = n;
                }
            }
            SendMessageW(input, CB_SETCURSEL, WPARAM(selected), LPARAM(0));
        }
        controls.push(input);
        y += if f.multi { 70 } else { 38 };
    }
    control(
        h,
        "BUTTON",
        "保存",
        SAVE,
        490,
        y + 5,
        105,
        33,
        WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
    )?;
    control(h, "BUTTON", "取消", CANCEL, 607, y + 5, 105, 33, WS_TABSTOP)?;
    a.form = Some(Form {
        action,
        controls,
        choices: fields.into_iter().map(|f| f.choices).collect(),
    });
    let _ = ShowWindow(h, SW_SHOW);
    let _ = SetForegroundWindow(h);
    if let Some(first) = a.form.as_ref().and_then(|f| f.controls.first()) {
        let _ = SetFocus(Some(*first));
    }
    Ok(())
}
unsafe fn show_general() -> Result<()> {
    let a = app();
    let s = &a.settings;
    let mut key = Field::new("DeepSeek API Key（留空保留已保存的 Key）", "");
    key.secret = true;
    show_form(
        "Sifmo · 常规设置",
        FormAction::General,
        vec![
            key,
            Field::new("API 地址", &s.deepseek.base_url),
            Field::new("模型", &s.deepseek.model),
            Field::new("显示 / 隐藏快捷键", &s.hotkey),
            Field::choice(
                "随 Windows 登录启动",
                if s.startup { "true" } else { "false" },
                &[("true", "开启"), ("false", "关闭")],
            ),
        ],
    )
}
unsafe fn show_chat_account(index: Option<usize>) -> Result<()> {
    let a = app();
    let provider = if let Some(i) = index {
        a.settings.chat_accounts[i].provider.clone()
    } else if a.settings_section == 2 {
        "qq".into()
    } else {
        "wechat".into()
    };
    let account = index.map(|i| a.settings.chat_accounts[i].clone());
    show_form(
        if provider == "qq" {
            "Sifmo · QQ 账户"
        } else {
            "Sifmo · 微信账户"
        },
        FormAction::ChatAccount(index, provider.clone()),
        vec![
            Field::new(
                if provider == "qq" {
                    "QQ 号（纯数字）"
                } else {
                    "微信账户目录名（xwechat_files 下的完整名称）"
                },
                account
                    .as_ref()
                    .map(|account| account.account.clone())
                    .unwrap_or_default(),
            ),
            Field::new(
                "连接器可执行文件（空白按平台选择）",
                account
                    .as_ref()
                    .map(|account| account.executable.display().to_string())
                    .unwrap_or_default(),
            ),
            Field::new(
                "独立连接器配置目录（空白按账户创建）",
                account
                    .as_ref()
                    .map(|account| account.profile.display().to_string())
                    .unwrap_or_default(),
            ),
            Field::new(
                "允许读取附件的目录（多个目录用 | 分隔）",
                account
                    .as_ref()
                    .map(|account| {
                        account
                            .attachment_roots
                            .iter()
                            .map(|path| path.display().to_string())
                            .collect::<Vec<_>>()
                            .join("|")
                    })
                    .unwrap_or_default(),
            ),
        ],
    )
}
unsafe fn show_course(index: Option<usize>) -> Result<()> {
    let course = index.map(|i| app().settings.courses[i].clone());
    show_form(
        "Sifmo · 课程提醒",
        FormAction::Course(index),
        vec![
            Field::new(
                "课程名称",
                course.as_ref().map(|c| c.name.as_str()).unwrap_or(""),
            ),
            Field::new(
                "课程学习页链接（粘贴包含 tid= 的完整网址）",
                course.as_ref().map(|c| c.url.as_str()).unwrap_or(""),
            ),
            Field::new(
                "教学学期（链接已有 tid 时可留空）",
                course.as_ref().map(|c| c.term_id.as_str()).unwrap_or(""),
            ),
            Field::choice(
                "此课程提醒",
                if course.as_ref().is_none_or(|c| c.enabled) {
                    "true"
                } else {
                    "false"
                },
                &[("true", "开启"), ("false", "静音")],
            ),
        ],
    )
}

fn card_action(event: &Event) -> Action {
    if event.page_url().is_some() {
        Action::Open(event.id.clone())
    } else {
        Action::Edit(event.id.clone())
    }
}
unsafe fn open_source_page(id: &str) -> Result<()> {
    let url = app()
        .events
        .iter()
        .find(|event| event.id == id)
        .context("事件已变更，请刷新")?
        .page_url()
        .context("这条热点没有可打开的原网页")?
        .to_string();
    crate::chromium::open_in_chrome(&url)
}
unsafe fn mark_completed(id: &str) -> Result<()> {
    let a = app();
    let mut event = a
        .events
        .iter()
        .find(|event| event.id == id)
        .context("事件已变更，请刷新")?
        .clone();
    if !event.tracks_completion() {
        return Ok(());
    }
    if event.status == "completed" {
        event.status = "active".into();
    } else {
        event.status = "completed".into();
        event.uncertain = false;
    }
    event.manually_edited = true;
    a.db.save_event(&event)?;
    a.events = a.db.events()?;
    invalidate(a.widget);
    invalidate(a.calendar);
    Ok(())
}
unsafe fn show_event(id: Option<String>) -> Result<()> {
    if let Some(key) = id
        .as_ref()
        .and_then(|id| id.strip_prefix("subscription:"))
        .and_then(|id| id.split(':').next())
    {
        return subscription_details(key);
    }

    let a = app();
    let event = id
        .as_ref()
        .and_then(|id| a.events.iter().find(|e| &e.id == id))
        .cloned();
    let get = |f: fn(&Event) -> String| event.as_ref().map(f).unwrap_or_default();
    let mut notes = Field::new(
        "备注与来源",
        get(|e| {
            format!(
                "{}{}{}",
                e.notes,
                if e.source_url.is_empty() { "" } else { "\r\n" },
                e.source_url
            )
        }),
    );
    notes.multi = true;
    let category = get(|e| {
        serde_json::to_value(&e.category)
            .unwrap()
            .as_str()
            .unwrap()
            .into()
    });
    show_form(
        "Sifmo · 事件详情 / 编辑",
        FormAction::Event(id),
        vec![
            Field::new("标题", get(|e| e.title.clone())),
            Field::choice(
                "类型",
                if category.is_empty() {
                    "other"
                } else {
                    &category
                },
                &[
                    ("lab_report", "实验报告"),
                    ("exam", "考试"),
                    ("class_change", "课程变动"),
                    ("mooc_quiz", "MOOC 测验"),
                    ("mooc_assignment", "MOOC 作业"),
                    ("peer_review", "MOOC 互评"),
                    ("model_release", "模型发布"),
                    ("token_giveaway", "Token 活动"),
                    ("internship", "实习活动"),
                    ("quota_reset", "额度重置"),
                    ("membership", "会员日期"),
                    ("syxt_todo", "思源待办"),
                    ("course", "课程"),
                    ("other", "其他"),
                ],
            ),
            Field::new(
                "开始（YYYY-MM-DD 或 YYYY-MM-DD HH:MM；可留空）",
                event
                    .as_ref()
                    .and_then(|e| e.start.as_ref())
                    .map(|m| m.label(chrono_tz::Asia::Shanghai))
                    .unwrap_or_default(),
            ),
            Field::new(
                "结束（YYYY-MM-DD 或 YYYY-MM-DD HH:MM；可留空）",
                event
                    .as_ref()
                    .and_then(|e| e.end.as_ref())
                    .map(|m| m.label(chrono_tz::Asia::Shanghai))
                    .unwrap_or_default(),
            ),
            Field::new(
                "截止时间（YYYY-MM-DD 或 YYYY-MM-DD HH:MM；可留空）",
                event
                    .as_ref()
                    .and_then(|e| e.deadline.as_ref())
                    .map(|m| m.label(chrono_tz::Asia::Shanghai))
                    .unwrap_or_default(),
            ),
            Field::choice(
                "状态",
                event
                    .as_ref()
                    .map(|e| e.status.as_str())
                    .unwrap_or("active"),
                &[
                    ("active", "进行中"),
                    ("completed", "已完成"),
                    ("dismissed", "不再显示"),
                    ("cancelled", "已取消"),
                    ("review", "待确认"),
                ],
            ),
            notes,
        ],
    )
}
pub fn input_moment(value: &str) -> Result<Option<Moment>> {
    use chrono::TimeZone;
    if value.trim().is_empty() {
        return Ok(None);
    }
    if let Ok(d) = NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d") {
        return Ok(Some(Moment {
            value: d.to_string(),
            date_only: true,
        }));
    }
    if let Some(d) = ["%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S"]
        .iter()
        .find_map(|fmt| chrono::NaiveDateTime::parse_from_str(value.trim(), fmt).ok())
    {
        return Ok(Some(Moment::instant(
            chrono_tz::Asia::Shanghai
                .from_local_datetime(&d)
                .single()
                .context("时间无效")?
                .timestamp(),
        )));
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(value.trim()) {
        return Ok(Some(Moment::instant(d.timestamp())));
    }
    bail!("日期格式应为 YYYY-MM-DD 或 YYYY-MM-DD HH:MM")
}
unsafe fn get_text(hwnd: HWND) -> String {
    let n = GetWindowTextLengthW(hwnd);
    let mut buf = vec![0u16; n as usize + 1];
    let len = GetWindowTextW(hwnd, &mut buf);
    String::from_utf16_lossy(&buf[..len as usize])
}
fn yes(s: &str) -> bool {
    ["是", "true", "yes", "1"].contains(&s.trim())
}
unsafe fn save_form() -> Result<()> {
    let a = app();
    let form = a.form.as_ref().context("没有待保存的表单")?;
    let values: Vec<String> = form
        .controls
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let label = get_text(*h).trim().to_string();
            form.choices[i]
                .iter()
                .find(|(_, text)| text == &label)
                .map(|(key, _)| key.clone())
                .unwrap_or(label)
        })
        .collect();
    let action = form.action.clone();
    match action {
        FormAction::PickSubscription => {
            let provider = values[0].clone();
            let h = a.form_window;
            a.form_window = HWND::default();
            a.form = None;
            let _ = DestroyWindow(h);
            return show_subscription(None, Some(provider));
        }
        FormAction::Subscription(index, provider) => {
            save_subscription(index, &provider, &values)?;
        }
        FormAction::General => {
            let mut s = a.settings.clone();
            s.deepseek.base_url = values[1].clone();
            s.deepseek.model = values[2].clone();
            s.hotkey = values[3].clone();
            s.startup = yes(&values[4]);
            s.configured = true;
            s.validate()?;
            let (mods, key) = platform::parse_hotkey(&s.hotkey)?;
            if s.hotkey != a.settings.hotkey {
                let hotkey = a.hotkey_window;
                RegisterHotKey(Some(hotkey), 2, mods, key).context("快捷键已被其他应用占用")?;
                let _ = UnregisterHotKey(Some(hotkey), 1);
                let _ = UnregisterHotKey(Some(hotkey), 2);
                RegisterHotKey(Some(hotkey), 1, mods, key)?;
            }
            if !values[0].is_empty() {
                platform::protect(&a.paths, &values[0])?;
            }
            platform::startup(s.startup)?;
            s.save(&a.paths)?;
            a.settings = s;
            a.message = "设置已保存 · 可立即刷新".into();
        }
        FormAction::ChatAccount(index, provider) => {
            let old = index.map(|i| a.settings.chat_accounts[i].clone());
            let mut account = ChatAccount {
                provider: old
                    .as_ref()
                    .map(|account| account.provider.clone())
                    .unwrap_or(provider),
                account: values[0].trim().to_string(),
                executable: PathBuf::from(values[1].trim()),
                profile: PathBuf::from(values[2].trim()),
                sha256: old
                    .as_ref()
                    .filter(|account| account.executable == std::path::Path::new(values[1].trim()))
                    .map(|account| account.sha256.clone())
                    .unwrap_or_default(),
                attachment_roots: values[3]
                    .split('|')
                    .filter(|x| !x.trim().is_empty())
                    .map(|x| PathBuf::from(x.trim()))
                    .collect(),
            };
            account.apply_defaults(&a.paths, &std::env::current_exe()?);
            std::fs::create_dir_all(&account.profile)?;
            let mut s = a.settings.clone();
            if let Some(i) = index {
                let previous = s.chat_accounts[i].clone();
                for group in &mut s.groups {
                    if group.provider == previous.provider && group.account == previous.account {
                        group.account = account.account.clone();
                        group.provider = account.provider.clone();
                    }
                }
                s.chat_accounts[i] = account;
            } else {
                s.chat_accounts.push(account);
            }
            s.sync_accounts_to_groups();
            s.save(&a.paths)?;
            a.settings = s;
        }
        FormAction::ChatSetup(index) => {
            if a.busy {
                bail!("请先等待当前读取完成再修改连接器配置");
            }
            let account = a.settings.chat_accounts.get(index).context("账户已变更")?;
            crate::chat_setup::save(
                &account.to_group(),
                &crate::chat_setup::Setup {
                    database: values[0].clone(),
                    sqlcipher: values.get(1).cloned().unwrap_or_default(),
                    key_script: values.get(2).cloned().unwrap_or_default(),
                },
            )?;
            a.message = "连接器配置已保存".into();
        }

        FormAction::Course(index) => {
            let url = url::Url::parse(&values[1])?;
            let id = regex::Regex::new(r"/(?:mooc/|spoc/)?learn/([^/]+)")
                .unwrap()
                .captures(url.path())
                .map(|c| c[1].to_string())
                .context("请使用课程的学习页链接")?;
            let term_id = if values[2].is_empty() {
                url.query_pairs()
                    .find(|(k, _)| k == "tid")
                    .map(|(_, v)| v.into_owned())
                    .context("课程链接缺少教学学期 tid")?
            } else {
                values[2].clone()
            };
            let course = Course {
                id,
                term_id,
                name: values[0].clone(),
                url: values[1].clone(),
                enabled: yes(&values[3]),
            };
            let mut settings = a.settings.clone();
            if let Some(i) = index {
                settings.courses[i] = course;
            } else if let Some(existing) = settings
                .courses
                .iter_mut()
                .find(|c| c.id == course.id && c.term_id == course.term_id)
            {
                *existing = course;
            } else {
                settings.courses.push(course);
            }
            settings.save(&a.paths)?;
            a.settings = settings;
            refresh_course_list();
        }

        FormAction::Event(id) => {
            let mut event = id
                .as_ref()
                .and_then(|id| a.events.iter().find(|e| &e.id == id))
                .cloned()
                .unwrap_or_else(|| Event {
                    id: format!(
                        "manual:{}",
                        hash(format!(
                            "{}:{}",
                            Utc::now().timestamp_nanos_opt().unwrap_or_default(),
                            values[0]
                        ))
                    ),
                    title: String::new(),
                    category: Category::Other,
                    start: None,
                    end: None,
                    deadline: None,
                    quota_window_minutes: None,
                    timezone: default_zone(),
                    status: "active".into(),
                    uncertain: false,
                    notes: String::new(),
                    source_ids: vec![],
                    source_url: String::new(),
                    manually_edited: true,
                });
            event.title = values[0].clone();
            event.category = serde_json::from_value(serde_json::Value::String(values[1].clone()))
                .context("未知事件类型")?;
            event.start = input_moment(&values[2])?;
            event.end = input_moment(&values[3])?;
            event.deadline = input_moment(&values[4])?;
            event.status = values[5].clone();
            event.notes = values[6].clone();
            event.manually_edited = true;
            event.uncertain = event.status == "review";
            event.validate()?;
            a.db.save_event(&event)?;
            a.events = a.db.events()?;
        }
    }
    let h = a.form_window;
    a.form_window = HWND::default();
    a.form = None;
    let _ = DestroyWindow(h);
    refresh_source_list();
    invalidate(a.widget);
    invalidate(a.calendar);
    Ok(())
}
unsafe fn prepare_selected() -> Result<()> {
    if app().busy {
        bail!("正在读取或初始化，请等待当前任务完成");
    }
    let selection = selection();
    let account = crate::chat_setup::selected_account(
        selection.as_ref().map(|(k, i)| (k.as_str(), *i)),
        &app().settings.chat_accounts,
    )?
    .clone();
    let title = "准备账户会查找连接器配置、验证 CLI，并在需要时自行启动 QQ 读取密钥和解密数据库，然后获取群列表。不必事先打开 QQ。如果 QQ 已经打开，程序会先关闭它再启动。若出现登录窗口，在该窗口登录即可。只在此处同意后执行，之后只读取你监视的群。继续？";
    if MessageBoxW(
        Some(app().settings_window),
        PCWSTR(wide(title).as_ptr()),
        w!("准备账户"),
        MB_YESNO | MB_ICONQUESTION,
    ) != IDYES
    {
        return Ok(());
    }
    app().busy = true;
    app().message = format!("正在准备 {} 账户…", account.account);
    let paths = app().paths.clone();
    let depth = app().settings.tool_search_depth;
    let max_dirs = app().settings.tool_search_dirs;
    let limit = app().settings.max_chat_groups;
    let qq_prepare_seconds = app().settings.qq_prepare_seconds;
    let max_bytes = app().settings.max_response_bytes;
    let hwnd = app().widget.0 as isize;
    let install = std::env::current_exe()?;
    let install_dir = install
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf();
    let provider = account.provider.clone();
    let account_id = account.account.clone();
    let scope = account.scope();
    std::thread::spawn(move || {
        let result = (|| -> Result<String> {
            let _lock = crate::process::UpdateLock::acquire(&paths.root)?;
            let mut phase = crate::chat_setup::PreparePhase::Discover;
            let mut notes = String::new();
            let mut init_message = String::new();
            let mut listed = 0usize;
            loop {
                match phase {
                    crate::chat_setup::PreparePhase::Done => break,
                    crate::chat_setup::PreparePhase::Discover => {
                        let mut settings = Settings::load(&paths)?;
                        let index = chat_account_index(&settings, &provider, &account_id)?;
                        let executable = std::env::current_exe()?;
                        settings.chat_accounts[index].apply_defaults(&paths, &executable);
                        settings.sync_accounts_to_groups();
                        settings.save(&paths)?;
                        let group = settings.chat_accounts[index].to_group();
                        let hints = crate::chat_setup::machine_hints(&install_dir, depth, max_dirs);
                        let report = crate::chat_setup::fill_missing_setup(&group, &hints)?;
                        notes = report.notes.join("、");
                        phase = match crate::chat_setup::advance_prepare(
                            phase,
                            crate::chat_setup::PrepareEvent::Discovered {
                                blocked: report.blocked(),
                            },
                        )? {
                            crate::chat_setup::PrepareStep::Halt => bail!("{}", report.summary()),
                            crate::chat_setup::PrepareStep::Run(next) => next,
                        };
                    }
                    crate::chat_setup::PreparePhase::Verify => {
                        let mut settings = Settings::load(&paths)?;
                        let index = chat_account_index(&settings, &provider, &account_id)?;
                        let digest =
                            crate::chat_setup::verify(&settings.chat_accounts[index].to_group())
                                .map_err(|error| prepared_error(&notes, error))?;
                        settings.chat_accounts[index].sha256 = digest;
                        settings.sync_accounts_to_groups();
                        settings.save(&paths)?;
                        phase = next_prepare(phase, crate::chat_setup::PrepareEvent::Verified)?;
                    }
                    crate::chat_setup::PreparePhase::Initialize => {
                        let settings = Settings::load(&paths)?;
                        let index = chat_account_index(&settings, &provider, &account_id)?;
                        init_message = crate::chat_setup::initialize(
                            &settings.chat_accounts[index].to_group(),
                            qq_prepare_seconds,
                        )
                        .map_err(|error| prepared_error(&notes, error))?;
                        phase = next_prepare(phase, crate::chat_setup::PrepareEvent::Initialized)?;
                    }
                    crate::chat_setup::PreparePhase::ListGroups => {
                        let mut settings = Settings::load(&paths)?;
                        let index = chat_account_index(&settings, &provider, &account_id)?;
                        let current = settings.chat_accounts[index].clone();
                        let groups = crate::connectors::list_groups(&current, limit, max_bytes)
                            .map_err(|error| {
                                anyhow::anyhow!("{init_message}；获取群列表失败：{error}")
                            })?;
                        listed = groups.len();
                        crate::connectors::merge_listed_groups(
                            &mut settings.groups,
                            &current,
                            &groups,
                        );
                        settings.save(&paths)?;
                        phase = next_prepare(phase, crate::chat_setup::PrepareEvent::Listed)?;
                    }
                }
            }
            let found = if notes.is_empty() {
                String::new()
            } else {
                format!("{notes}。")
            };
            Ok(format!(
                "{found}{init_message} 已获取 {listed} 个群，默认不监视"
            ))
        })();
        let (state, message) = match &result {
            Ok(message) => ("Ok", message.clone()),
            Err(error) => ("NeedsSetup", error.to_string()),
        };
        if let Ok(db) = Store::open(&paths.db()) {
            let _ = db.status(&scope, state, &message);
            let _ = db.status("ChatInit", state, &message);
        }
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut _)),
            SOURCE_DONE,
            WPARAM(usize::from(result.is_err())),
            LPARAM(PREPARE_ACCOUNT as isize),
        );
    });
    invalidate(app().settings_window);
    Ok(())
}
fn chat_account_index(settings: &Settings, provider: &str, account: &str) -> Result<usize> {
    settings
        .chat_accounts
        .iter()
        .position(|item| item.provider == provider && item.account == account)
        .context("账户已变更")
}
fn next_prepare(
    phase: crate::chat_setup::PreparePhase,
    event: crate::chat_setup::PrepareEvent,
) -> Result<crate::chat_setup::PreparePhase> {
    match crate::chat_setup::advance_prepare(phase, event)? {
        crate::chat_setup::PrepareStep::Run(next) => Ok(next),
        crate::chat_setup::PrepareStep::Halt => bail!("准备步骤不匹配"),
    }
}
fn prepared_error(notes: &str, error: anyhow::Error) -> anyhow::Error {
    if notes.is_empty() {
        error
    } else {
        anyhow::anyhow!("{notes}。{error}")
    }
}
pub(crate) fn group_row_title(name: &str, conversation_id: &str, shared_name: bool) -> String {
    let trimmed = name.trim();
    let label = if trimmed.is_empty() {
        conversation_id
    } else {
        trimmed
    };
    if shared_name && label != conversation_id {
        format!("{label} · {conversation_id}")
    } else {
        label.to_string()
    }
}
pub(crate) fn group_name_matches(name: &str, query: &str) -> bool {
    let query = query.trim();
    query.is_empty() || name.to_lowercase().contains(&query.to_lowercase())
}
pub(crate) fn group_list_order(left: &Group, right: &Group) -> std::cmp::Ordering {
    right
        .enabled
        .cmp(&left.enabled)
        .then_with(|| left.name.trim().cmp(right.name.trim()))
        .then_with(|| left.conversation_id.cmp(&right.conversation_id))
}
fn shared_group_name(groups: &[Group], group: &Group) -> bool {
    let name = group.name.trim();
    !name.is_empty()
        && groups.iter().any(|other| {
            other.provider == group.provider
                && other.account == group.account
                && other.conversation_id != group.conversation_id
                && other.name.trim() == name
        })
}
unsafe fn window_text(hwnd: HWND) -> String {
    let mut buffer = vec![0u16; GetWindowTextLengthW(hwnd).max(0) as usize + 1];
    let count = GetWindowTextW(hwnd, &mut buffer);
    String::from_utf16_lossy(&buffer[..count.max(0) as usize])
}
unsafe fn show_group_window() -> Result<()> {
    let selection = selection();
    let account = crate::chat_setup::selected_account(
        selection
            .as_ref()
            .map(|(kind, index)| (kind.as_str(), *index)),
        &app().settings.chat_accounts,
    )?
    .clone();
    if app().group_window.0.is_null() {
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        })
        .ok()?;
        let h = create_window(
            GROUPS_CLASS,
            "Sifmo · 群聊",
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            WS_EX_DLGMODALFRAME,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            920,
            700,
            Some(app().settings_window),
        )?;
        app().group_window = h;
        app().group_caption =
            control(h, "STATIC", "", 0, 24, 18, 860, 28, WINDOW_STYLE::default())?;
        app().group_search = control(
            h,
            "EDIT",
            "",
            GROUP_SEARCH,
            24,
            54,
            420,
            34,
            WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        )?;
        let cue = wide("查找群聊名称");
        SendMessageW(
            app().group_search,
            EM_SETCUEBANNER,
            WPARAM(0),
            LPARAM(cue.as_ptr() as isize),
        );
        control(
            h,
            "BUTTON",
            "监视 / 取消",
            TOGGLE_SOURCE,
            460,
            54,
            160,
            34,
            WS_TABSTOP,
        )?;
        control(
            h,
            "BUTTON",
            "刷新群列表",
            LIST_GROUPS,
            636,
            54,
            180,
            34,
            WS_TABSTOP,
        )?;
        let list = control(
            h,
            "SysListView32",
            "",
            GROUP_LIST,
            24,
            104,
            860,
            520,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS),
        )?;
        app().group_list = list;
        SendMessageW(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            WPARAM(0),
            LPARAM((LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize),
        );
        for (i, (label, width)) in [("群聊", 460), ("监视", 120), ("已读", 250)]
            .into_iter()
            .enumerate()
        {
            let mut value = wide(label);
            let column = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_WIDTH,
                cx: (width as f32 * dpi(h)) as i32,
                pszText: windows::core::PWSTR(value.as_mut_ptr()),
                ..Default::default()
            };
            SendMessageW(
                list,
                LVM_INSERTCOLUMNW,
                WPARAM(i),
                LPARAM(&column as *const _ as isize),
            );
        }
    }
    let title = if account.provider == "qq" {
        "Sifmo · QQ 群聊"
    } else {
        "Sifmo · 微信群聊"
    };
    let switched =
        app().group_account.as_ref() != Some(&(account.provider.clone(), account.account.clone()));
    app().group_account = Some((account.provider.clone(), account.account.clone()));
    let _ = SetWindowTextW(app().group_window, PCWSTR(wide(title).as_ptr()));
    let _ = SetWindowTextW(app().group_caption, PCWSTR(wide(&account.account).as_ptr()));
    if switched {
        let _ = SetWindowTextW(app().group_search, w!(""));
    }
    refresh_group_list();
    let _ = ShowWindow(app().group_window, SW_SHOW);
    let _ = SetForegroundWindow(app().group_window);
    Ok(())
}
unsafe fn refresh_group_list() {
    let list = app().group_list;
    if list.0.is_null() {
        return;
    }
    let Some((provider, account)) = app().group_account.clone() else {
        return;
    };
    let query = window_text(app().group_search);
    let selected = selected_group_index();
    SendMessageW(list, LVM_DELETEALLITEMS, WPARAM(0), LPARAM(0));
    app().group_rows.clear();
    let groups = app().settings.groups.clone();
    let zone = chrono_tz::Asia::Shanghai;
    let mut indexes: Vec<usize> = groups
        .iter()
        .enumerate()
        .filter(|(_, group)| {
            group.provider == provider
                && group.account == account
                && group_name_matches(&group.name, &query)
        })
        .map(|(index, _)| index)
        .collect();
    indexes.sort_by(|left, right| group_list_order(&groups[*left], &groups[*right]));
    let mut restore = -1i32;
    for (row, index) in indexes.into_iter().enumerate() {
        let group = &groups[index];
        if selected == Some(index) {
            restore = row as i32;
        }
        let mut title = wide(&group_row_title(
            &group.name,
            &group.conversation_id,
            shared_group_name(&groups, group),
        ));
        let item = LVITEMW {
            mask: LVIF_TEXT,
            iItem: row as i32,
            pszText: windows::core::PWSTR(title.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            list,
            LVM_INSERTITEMW,
            WPARAM(0),
            LPARAM(&item as *const _ as isize),
        );
        let mut watch = wide(if group.enabled { "监视" } else { "未监视" });
        let watch_item = LVITEMW {
            iSubItem: 1,
            pszText: windows::core::PWSTR(watch.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            list,
            LVM_SETITEMTEXTW,
            WPARAM(row),
            LPARAM(&watch_item as *const _ as isize),
        );
        let read = app().db.chat_cursor(&group.scope()).ok().flatten();
        let mut read_label = wide(&crate::connectors::format_chat_read(read.as_ref(), zone));
        let read_item = LVITEMW {
            iSubItem: 2,
            pszText: windows::core::PWSTR(read_label.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            list,
            LVM_SETITEMTEXTW,
            WPARAM(row),
            LPARAM(&read_item as *const _ as isize),
        );
        app().group_rows.push(index);
    }
    if restore >= 0 {
        let state = LVITEMW {
            stateMask: LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
            state: LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
            ..Default::default()
        };
        SendMessageW(
            list,
            LVM_SETITEMSTATE,
            WPARAM(restore as usize),
            LPARAM(&state as *const _ as isize),
        );
    }
}
unsafe fn selected_group_index() -> Option<usize> {
    let list = app().group_list;
    if list.0.is_null() {
        return None;
    }
    let row = SendMessageW(
        list,
        LVM_GETNEXTITEM,
        WPARAM(usize::MAX),
        LPARAM(LVNI_SELECTED as isize),
    )
    .0;
    if row < 0 {
        None
    } else {
        app().group_rows.get(row as usize).copied()
    }
}
unsafe fn toggle_selected_group() -> Result<()> {
    let Some(index) = selected_group_index() else {
        bail!("请点选要监视的群");
    };
    let enabled = !app().settings.groups[index].enabled;
    app().settings.groups[index].enabled = enabled;
    app().settings.save(&app().paths)?;
    refresh_group_list();
    invalidate(app().widget);
    invalidate(app().calendar);
    Ok(())
}
unsafe fn list_selected_groups(hwnd: HWND) -> Result<()> {
    if app().busy {
        bail!("正在读取或初始化，请等待当前任务完成");
    }
    let account = if hwnd == app().group_window {
        let (provider, id) = app().group_account.clone().context("请先打开群聊")?;
        app()
            .settings
            .chat_accounts
            .iter()
            .find(|item| item.provider == provider && item.account == id)
            .cloned()
            .context("账户已变更")?
    } else {
        let selection = selection();
        crate::chat_setup::selected_account(
            selection.as_ref().map(|(k, i)| (k.as_str(), *i)),
            &app().settings.chat_accounts,
        )?
        .clone()
    };
    if account.sha256.is_empty() {
        bail!("请先点「准备账户」");
    }
    app().busy = true;
    app().message = format!("正在获取 {} 的群列表…", account.account);
    let paths = app().paths.clone();
    let limit = app().settings.max_chat_groups;
    let max_bytes = app().settings.max_response_bytes;
    let hwnd = app().widget.0 as isize;
    std::thread::spawn(move || {
        let result = (|| -> Result<usize> {
            let _lock = crate::process::UpdateLock::acquire(&paths.root)?;
            let listed = crate::connectors::list_groups(&account, limit, max_bytes)?;
            let mut settings = Settings::load(&paths)?;
            let Some(current) = settings
                .chat_accounts
                .iter()
                .find(|item| item.provider == account.provider && item.account == account.account)
                .cloned()
            else {
                bail!("账户已变更");
            };
            let count = listed.len();
            crate::connectors::merge_listed_groups(&mut settings.groups, &current, &listed);
            settings.save(&paths)?;
            if let Ok(db) = Store::open(&paths.db()) {
                let message = format!("已获取 {count} 个群，默认不监视");
                let _ = db.status(&current.scope(), "Ok", &message);
                let _ = db.status("ChatList", "Ok", &message);
            }
            Ok(count)
        })();
        if let Err(error) = &result {
            if let Ok(db) = Store::open(&paths.db()) {
                let _ = db.status(&account.scope(), "NeedsSetup", &error.to_string());
                let _ = db.status("ChatList", "NeedsSetup", &error.to_string());
            }
        }
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut _)),
            SOURCE_DONE,
            WPARAM(usize::from(result.is_err())),
            LPARAM(LIST_GROUPS as isize),
        );
    });
    invalidate(app().settings_window);
    Ok(())
}
