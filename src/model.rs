use anyhow::{bail, Context, Result};
use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub fn hash(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes.as_ref()))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    LabReport,
    Exam,
    ClassChange,
    MoocQuiz,
    MoocAssignment,
    PeerReview,
    ModelRelease,
    TokenGiveaway,
    Internship,
    QuotaReset,
    Membership,
    SyxtTodo,
    Course,
    Other,
}
impl Category {
    pub fn label(&self) -> &'static str {
        match self {
            Self::LabReport => "实验报告",
            Self::Exam => "考试",
            Self::ClassChange => "课程变动",
            Self::MoocQuiz => "MOOC 测验",
            Self::MoocAssignment => "MOOC 作业",
            Self::PeerReview => "MOOC 互评",
            Self::ModelRelease => "模型发布",
            Self::TokenGiveaway => "Token 活动",
            Self::Internship => "实习活动",
            Self::QuotaReset => "额度重置",
            Self::Membership => "会员日期",
            Self::SyxtTodo => "思源待办",
            Self::Course => "课程",
            Self::Other => "其他",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Moment {
    pub value: String,
    #[serde(default)]
    pub date_only: bool,
}
impl Moment {
    pub fn timestamp(&self, zone: Tz) -> Result<i64> {
        if self.date_only {
            let date = NaiveDate::parse_from_str(&self.value, "%Y-%m-%d")?;
            Ok(zone
                .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
                .single()
                .context("日期所在时区存在歧义")?
                .timestamp())
        } else {
            Ok(DateTime::parse_from_rfc3339(&self.value)?.timestamp())
        }
    }
    pub fn label(&self, zone: Tz) -> String {
        if self.date_only {
            return self.value.clone();
        }
        self.timestamp(zone)
            .ok()
            .and_then(|t| DateTime::from_timestamp(t, 0))
            .map(|d| {
                d.with_timezone(&zone)
                    .format(if d.timestamp() % 60 == 0 {
                        "%Y-%m-%d %H:%M"
                    } else {
                        "%Y-%m-%d %H:%M:%S"
                    })
                    .to_string()
            })
            .unwrap_or_else(|| self.value.clone())
    }
    pub fn instant(timestamp: i64) -> Self {
        Self {
            value: DateTime::from_timestamp(timestamp, 0).unwrap().to_rfc3339(),
            date_only: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    #[serde(default)]
    pub id: String,
    pub title: String,
    pub category: Category,
    #[serde(default)]
    pub start: Option<Moment>,
    #[serde(default)]
    pub end: Option<Moment>,
    /// Explicit submission/application cutoff; independent of an event's end.
    #[serde(default)]
    pub deadline: Option<Moment>,
    #[serde(default)]
    pub quota_window_minutes: Option<i64>,
    #[serde(default = "default_zone")]
    pub timezone: String,
    #[serde(default = "active")]
    pub status: String,
    #[serde(default)]
    pub uncertain: bool,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub source_ids: Vec<String>,
    #[serde(default)]
    pub source_url: String,
    #[serde(default)]
    pub manually_edited: bool,
}
pub fn default_zone() -> String {
    "Asia/Shanghai".into()
}
fn active() -> String {
    "active".into()
}
impl Event {
    pub fn validate(&self) -> Result<()> {
        if self.title.trim().is_empty() || self.title.len() > 1000 {
            bail!("事件标题为空或过长");
        }
        if !["active", "completed", "dismissed", "cancelled", "review"]
            .contains(&self.status.as_str())
        {
            bail!("未知事件状态");
        }
        let zone: Tz = self
            .timezone
            .parse()
            .map_err(|_| anyhow::anyhow!("未知时区"))?;
        let a = self.start.as_ref().map(|m| m.timestamp(zone)).transpose()?;
        let b = self.end.as_ref().map(|m| m.timestamp(zone)).transpose()?;
        self.deadline
            .as_ref()
            .map(|m| m.timestamp(zone))
            .transpose()?;
        if matches!((a,b),(Some(a),Some(b)) if a>b) {
            bail!("开始日期晚于结束日期");
        }
        Ok(())
    }
    /// MOOC peer review is kept in the store and is not drawn on any date.
    pub fn on_calendar(&self) -> bool {
        self.category != Category::PeerReview
    }
    /// Calendar placement for one local date. A start and an end together occupy
    /// those two dates only. A deadline occupies its own date and does not fill the span.
    /// A peer-review window occupies no date.
    pub fn marks_on(&self, day: NaiveDate, zone: Tz) -> CalendarMark {
        if !self.on_calendar() {
            return CalendarMark::default();
        }
        let source_zone = self.timezone.parse().unwrap_or(zone);
        let reset = self.category == Category::QuotaReset;
        let start = if reset {
            None
        } else {
            self.start
                .as_ref()
                .and_then(|moment| calendar_day(moment, source_zone, zone))
        };
        let end = if reset {
            None
        } else {
            self.end
                .as_ref()
                .and_then(|moment| calendar_day(moment, source_zone, zone))
        };
        let deadline = self
            .shown_deadline()
            .and_then(|moment| calendar_day(moment, source_zone, zone));
        CalendarMark {
            start: start == Some(day),
            end: end == Some(day),
            deadline: deadline == Some(day),
        }
    }
    /// One annotation for the card. `role` is the day's 开始 / 结束 mark.
    /// Without a role, a real span still reads 开始-结束 and a lone start reads 开始.
    /// A quota reset is only a deadline, including rows saved earlier as a same-instant span.
    pub fn placement_note(&self, role: Option<&str>, zone: Tz) -> Option<String> {
        if self.category == Category::QuotaReset {
            return None;
        }
        let role = match role {
            Some(role) => role,
            None if self.start.is_some() && self.end.is_some() => "开始-结束",
            None if self.start.is_some() => "开始",
            None if self.end.is_some() && self.deadline.is_none() => "结束",
            None => return None,
        };
        let start = self.start.as_ref().map(|moment| moment.label(zone));
        let end = self.end.as_ref().map(|moment| moment.label(zone));
        match (start, end) {
            (Some(start), Some(end)) if start == end => Some(format!("{role}  {start}")),
            (Some(start), Some(end)) => Some(format!("{role}  {start} — {end}")),
            (Some(start), None) | (None, Some(start)) => Some(format!("{role}  {start}")),
            (None, None) => None,
        }
    }
    /// True when `[from, until)` contains a start date, an end date, or a deadline date.
    pub fn overlaps(&self, from: NaiveDate, until: NaiveDate, zone: Tz) -> bool {
        let mut day = from;
        while day < until {
            if self.marks_on(day, zone).visible() {
                return true;
            }
            day += Duration::days(1);
        }
        false
    }
    pub fn sort_time(&self) -> i64 {
        let tz = self.timezone.parse().unwrap_or(chrono_tz::Asia::Shanghai);
        self.deadline
            .as_ref()
            .or(self.end.as_ref())
            .or(self.start.as_ref())
            .and_then(|m| m.timestamp(tz).ok())
            .unwrap_or(i64::MAX)
    }
    /// Model releases are announcements. They stay out of the completion columns.
    pub fn is_hotspot(&self) -> bool {
        self.category == Category::ModelRelease
    }
    /// Pending and done columns, plus the complete control. A MOOC peer-review
    /// window is omitted from those columns and from the calendar.
    pub fn tracks_completion(&self) -> bool {
        !self.is_hotspot() && self.category != Category::PeerReview
    }
    /// HTTPS announcement page opened by the installed Chrome. Other events stay editable.
    pub fn page_url(&self) -> Option<&str> {
        if !self.is_hotspot() {
            return None;
        }
        let url = self.source_url.trim();
        let parsed = url::Url::parse(url).ok()?;
        if parsed.scheme() == "https"
            && parsed.host_str().is_some()
            && parsed.username().is_empty()
            && parsed.password().is_none()
        {
            Some(url)
        } else {
            None
        }
    }
    /// Incomplete items precede completed ones. Each group orders by deadline, earliest first.
    pub fn completion_rank(&self) -> (u8, i64, String) {
        let tz = self.timezone.parse().unwrap_or(chrono_tz::Asia::Shanghai);
        let deadline = self
            .shown_deadline()
            .and_then(|m| m.timestamp(tz).ok())
            .unwrap_or(i64::MAX);
        (
            u8::from(self.status == "completed"),
            deadline,
            self.title.clone(),
        )
    }
    pub fn deadline_label(&self, zone: Tz) -> String {
        self.shown_deadline()
            .map(|m| {
                if m.date_only {
                    format!("{} · 时间未注明", m.label(zone))
                } else {
                    m.label(zone)
                }
            })
            .unwrap_or_else(|| "未注明".into())
    }
    /// A stored cutoff. Quota resets count when the reset instant is stored as a span.
    pub fn has_deadline(&self) -> bool {
        self.shown_deadline().is_some()
    }
    /// The card's time line. A deadline reads 截止. Otherwise the start and end.
    pub fn time_bar_label(&self, role: Option<&str>, zone: Tz) -> String {
        if self.has_deadline() {
            format!("截止  {}", self.deadline_label(zone))
        } else {
            self.placement_note(role, zone)
                .unwrap_or_else(|| "时间未注明".into())
        }
    }
    /// Deadline drawn on the card. Quota resets keep the cutoff even when an older
    /// snapshot stored that instant as both the start and the end.
    fn shown_deadline(&self) -> Option<&Moment> {
        if self.category == Category::QuotaReset {
            self.deadline
                .as_ref()
                .or(self.end.as_ref())
                .or(self.start.as_ref())
        } else {
            self.deadline.as_ref()
        }
    }
}

fn calendar_day(moment: &Moment, source_zone: Tz, display: Tz) -> Option<NaiveDate> {
    display
        .timestamp_opt(moment.timestamp(source_zone).ok()?, 0)
        .single()
        .map(|when| when.date_naive())
}

/// Why an event is drawn on one calendar day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CalendarMark {
    pub start: bool,
    pub end: bool,
    pub deadline: bool,
}
impl CalendarMark {
    pub fn visible(self) -> bool {
        self.start || self.end || self.deadline
    }
    pub fn span_label(self) -> Option<&'static str> {
        match (self.start, self.end) {
            (true, true) => Some("开始-结束"),
            (true, false) => Some("开始"),
            (false, true) => Some("结束"),
            (false, false) => None,
        }
    }
}

/// Which schedule list is on screen. The two windows remember this independently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleColumn {
    Open,
    Agenda,
    Done,
    Hot,
}

/// Deadline when one is stored. Otherwise the start, then the end.
/// A time that cannot be read is skipped. No usable time stays last.
fn open_sort_key(event: &Event) -> (u8, i64, String) {
    let tz = event.timezone.parse().unwrap_or(chrono_tz::Asia::Shanghai);
    match event
        .shown_deadline()
        .into_iter()
        .chain(event.start.as_ref())
        .chain(event.end.as_ref())
        .find_map(|moment| moment.timestamp(tz).ok())
    {
        Some(time) => (0, time, event.title.clone()),
        None => (1, 0, event.title.clone()),
    }
}

/// One schedule column. Model releases always use [`ScheduleColumn::Hot`].
/// MOOC peer review is omitted from every column.
/// Open is unfinished items that have a deadline, earliest deadline first.
/// Agenda is unfinished items without a deadline, by start, then end.
/// Done orders by deadline only. A missing time stays last.
/// Hotspot rows order by time, newest first, and leave a missing time last.
pub fn schedule_column(events: &[Event], column: ScheduleColumn) -> Vec<Event> {
    let mut rows: Vec<Event> = events
        .iter()
        .filter(|event| match column {
            ScheduleColumn::Hot => event.is_hotspot(),
            ScheduleColumn::Done => event.tracks_completion() && event.status == "completed",
            ScheduleColumn::Open => {
                event.tracks_completion() && event.status != "completed" && event.has_deadline()
            }
            ScheduleColumn::Agenda => {
                event.tracks_completion() && event.status != "completed" && !event.has_deadline()
            }
        })
        .cloned()
        .collect();
    match column {
        ScheduleColumn::Hot => rows.sort_by_key(|event| {
            let time = event.sort_time();
            (
                u8::from(time == i64::MAX),
                std::cmp::Reverse(if time == i64::MAX { 0 } else { time }),
                event.title.clone(),
            )
        }),
        ScheduleColumn::Open | ScheduleColumn::Done => rows.sort_by_key(Event::completion_rank),
        ScheduleColumn::Agenda => rows.sort_by_key(open_sort_key),
    }
    rows
}

/// Rows drawn for one column. MOOC peer review is left out of the list.
pub fn schedule_view(events: &[Event], column: ScheduleColumn) -> Vec<Event> {
    schedule_column(events, column)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceItem {
    pub id: String,
    pub scope: String,
    pub title: String,
    pub text: String,
    pub timestamp: i64,
    pub timezone: String,
    pub url: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}
impl SourceItem {
    pub fn fingerprint(&self) -> String {
        hash(serde_json::to_vec(self).unwrap_or_default())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AccountSnapshot {
    pub provider: String,
    pub account: String,
    pub fetched_at: i64,
    pub resets: Vec<Quota>,
    pub membership_date: Option<Moment>,
    #[serde(default)]
    pub membership_kind: String,
    pub period_start: Option<Moment>,
    #[serde(default)]
    pub stale: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Quota {
    pub id: String,
    pub label: String,
    pub resets_at: i64,
    pub window_minutes: Option<i64>,
    pub used_percent: Option<f64>,
}
impl AccountSnapshot {
    pub fn apply_reset_preference(&mut self) {
        if self.provider == "Codex" {
            self.resets
                .retain(|q| q.window_minutes == Some(crate::config::CODEX_WEEKLY_WINDOW_MINUTES));
        }
    }
    pub fn events(&self) -> Vec<Event> {
        let mut out = Vec::new();
        for q in &self.resets {
            if self.provider == "Codex"
                && q.window_minutes != Some(crate::config::CODEX_WEEKLY_WINDOW_MINUTES)
            {
                continue;
            }
            out.push(Event {
                id: format!(
                    "account:{}:{}:{}:{}",
                    self.provider, self.account, q.id, q.resets_at
                ),
                title: format!("{} · {} 重置", self.provider, q.label),
                category: Category::QuotaReset,
                start: None,
                end: None,
                deadline: Some(Moment::instant(q.resets_at)),
                quota_window_minutes: q.window_minutes,
                timezone: default_zone(),
                status: active(),
                uncertain: false,
                notes: "账户快照记录的重置时间".into(),
                source_ids: vec![],
                source_url: String::new(),
                manually_edited: false,
            });
        }
        if let Some(m) = &self.membership_date {
            out.push(Event {
                id: format!(
                    "membership:{}:{}:{}:{}",
                    self.provider, self.account, self.membership_kind, m.value
                ),
                title: format!(
                    "{} 会员{}",
                    self.provider,
                    if self.membership_kind == "renewal" {
                        "续费"
                    } else {
                        "到期"
                    }
                ),
                category: Category::Membership,
                start: self.period_start.clone(),
                end: Some(m.clone()),
                deadline: None,
                quota_window_minutes: None,
                timezone: default_zone(),
                status: active(),
                uncertain: false,
                notes: "会员日期与额度重置分别记录".into(),
                source_ids: vec![],
                source_url: String::new(),
                manually_edited: false,
            });
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Collecting,
    Extracting,
    Committing,
}
impl Phase {
    pub fn transition(&mut self, next: Self) -> Result<()> {
        if !matches!(
            (&self, &next),
            (Self::Idle, Self::Collecting)
                | (Self::Collecting, Self::Extracting)
                | (Self::Collecting, Self::Committing)
                | (Self::Extracting, Self::Committing)
                | (Self::Committing, Self::Idle)
        ) {
            bail!("非法更新状态转换");
        }
        *self = next;
        Ok(())
    }
}
pub fn today() -> NaiveDate {
    Utc::now()
        .with_timezone(&chrono_tz::Asia::Shanghai)
        .date_naive()
}
/// Beijing clock. Seconds stay visible on an exact minute.
pub fn beijing_clock(now: DateTime<Tz>) -> String {
    now.format("%H:%M:%S").to_string()
}
pub fn beijing_date_label(now: DateTime<Tz>) -> String {
    format!("北京时间  ·  {}", now.format("%m月%d日"))
}
/// Half-open Beijing window `[today, today + 4)`. The widget shows today and the next three days.
pub fn widget_dates() -> (NaiveDate, NaiveDate) {
    let start = today();
    (start, start + Duration::days(4))
}
