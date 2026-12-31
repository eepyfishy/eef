//! Notifications on this PC (docs/NOTIFICATIONS.md). eefn keeps the notices
//! meant for this PC's screen and hands them to a renderer, by default the eef
//! tray's overlay, which asks for them over the local API. Nothing here draws,
//! plays a sound or looks at the screen. Notices and settings stay in two files
//! beside the eef node's config; every change goes through `execute`.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const SCHEMA: u32 = 1;
const MAX_KEPT: usize = 200;
const MAX_TITLE: usize = 200;
const MAX_BODY: usize = 4000;
const MAX_REPLY: usize = 2000;
/// A notice handed to a renderer that never said it was shown is offered
/// again after this long (the renderer stopped or was replaced).
const SHOWING_LEASE_MS: u64 = 10 * 60 * 1000;
/// At most this many notices go to a renderer at once.
const MAX_DELIVERED: usize = 10;
/// After a notice of a module, its next ones wait this long and come as one.
const GROUP_MS: u64 = 20_000;

/// One process changes the files at a time; another process (the command
/// line while eefn is stopped) holds the eef node's instance lock instead.
static LOCK: Mutex<()> = Mutex::new(());

/// The built-in renderer: the overlay the eef tray draws.
pub const BUILT_IN_RENDERER: &str = "eef.tray-overlay";
/// A chosen renderer module that has not asked for this long is taken to be
/// gone, and the built-in overlay shows notices until it is back.
const RENDERER_GONE_MS: u64 = 30_000;
/// When each renderer last asked for notices (in memory: a restart starts
/// with the built-in overlay covering until the chosen one asks).
static LAST_ASKED: Mutex<Option<std::collections::BTreeMap<String, u64>>> = Mutex::new(None);

fn built_in_renderer() -> String {
    BUILT_IN_RENDERER.into()
}

fn full_volume() -> u32 {
    100
}

#[derive(Clone, Debug, PartialEq, Eq, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Show a notice on this PC's screen.
    Send {
        #[arg(long)]
        title: String,
        /// Longer text, shown in pages like subtitles. `@file` reads a UTF-8 file.
        #[arg(long)]
        body: Option<String>,
        /// Keep reminding until the owner responds (`eefn notify respond`).
        #[arg(long)]
        needs_response: bool,
        /// Seconds between reminders, 180 to 300 (default from the settings).
        #[arg(long)]
        remind_every: Option<u64>,
        /// Reminders before the notice expires, 0 to 10 (default from the settings).
        #[arg(long)]
        max_reminders: Option<u32>,
        /// `default` plays this PC's sound setting, `none` plays nothing.
        #[arg(long, value_enum)]
        sound: Option<Sound>,
        /// An image or animated GIF on this PC, shown above the title. Used in
        /// place, never copied; only the owner on this PC can attach one.
        #[arg(long)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        media: Option<PathBuf>,
    },
    /// List the notices kept on this PC, newest first.
    List {},
    /// Show one notice.
    Show { id: String },
    /// Answer or acknowledge a notice; stops its reminders.
    Respond {
        id: String,
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        choice: Option<String>,
    },
    /// Show or change how notices are shown on this PC.
    Settings {
        #[command(subcommand)]
        command: SettingsAction,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SettingsAction {
    Show {},
    Set {
        /// Turn notices off (kept and listed, never shown) or back on.
        #[arg(long)]
        enabled: Option<bool>,
        #[arg(long, value_enum)]
        anchor: Option<Anchor>,
        /// Opacity of the box behind the text, 0 to 1.
        #[arg(long)]
        box_opacity: Option<String>,
        /// Reading speed for paging long text, 100 to 600 words a minute.
        #[arg(long)]
        hold_wpm: Option<u32>,
        /// Widest text, 20 to 90 percent of the screen width.
        #[arg(long)]
        max_width_percent: Option<u32>,
        /// A .wav file on this PC, played in place (never copied or changed).
        #[arg(long)]
        sound: Option<PathBuf>,
        /// Play no sound.
        #[arg(long)]
        #[serde(default)]
        no_sound: bool,
        /// Play the built-in sound again (clears --sound and --no-sound).
        #[arg(long)]
        #[serde(default)]
        default_sound: bool,
        /// Sound volume, 0 to 200 percent of the sound file (100 plays it as is).
        #[arg(long)]
        #[serde(default)]
        sound_volume: Option<u32>,
        /// A quiet-hours window such as "mon-fri 23:00-07:30"; repeat for more.
        /// Replaces the windows saved before.
        #[arg(long)]
        #[serde(default)]
        quiet: Vec<String>,
        /// Remove all quiet hours.
        #[arg(long)]
        #[serde(default)]
        no_quiet: bool,
        #[arg(long)]
        remind_every: Option<u64>,
        #[arg(long)]
        max_reminders: Option<u32>,
        /// The renderer that shows notices: `eef.tray-overlay` (built in) or
        /// an installed, enabled ui.notifications module.
        #[arg(long)]
        #[serde(default)]
        renderer: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Sound {
    #[default]
    Default,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Anchor {
    #[default]
    BottomCentre,
    Centre,
    TopCentre,
    /// Where the screen is emptiest, near the bottom when that is clear too.
    FreeSpace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waiting for a renderer.
    Queued,
    /// Handed to a renderer.
    Showing,
    /// Shown; nothing more to do.
    Shown,
    /// Shown, needs a response; a reminder follows.
    Waiting,
    Answered,
    /// No response after every reminder.
    Expired,
}

/// An answer to a notice the coordinator sent, travelling back to it
/// (`notices.answer`); kept in the coordinator's event log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub notice_id: String,
    pub title: String,
    pub reply: Reply,
}

impl Answer {
    pub fn validate(&self) -> Result<()> {
        if self.notice_id.is_empty()
            || self.notice_id.len() > 64
            || self.title.chars().count() > MAX_TITLE
            || self
                .reply
                .text
                .as_ref()
                .is_some_and(|t| t.chars().count() > MAX_REPLY)
            || self
                .reply
                .choice
                .as_ref()
                .is_some_and(|c| c.chars().count() > MAX_TITLE)
        {
            bail!("invalid notice answer")
        }
        Ok(())
    }

    /// The answer to send back, if this report answered a coordinator's notice.
    pub fn from_report(report: &serde_json::Value) -> Option<Self> {
        let notice: Notice = serde_json::from_value(report.get("notice")?.clone()).ok()?;
        (notice.sender == "coordinator").then_some(())?;
        let answer = Self {
            notice_id: notice.id,
            title: notice.title,
            reply: notice.reply?,
        };
        answer.validate().ok()?;
        Some(answer)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    pub at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notice {
    pub id: String,
    pub created_ms: u64,
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// Who sent it, set by eef from the caller, never from the request.
    pub sender: String,
    pub needs_response: bool,
    pub remind_every_s: u64,
    pub max_reminders: u32,
    pub sound: Sound,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<PathBuf>,
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_ms: Option<u64>,
    #[serde(default)]
    pub reminders_sent: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_reminder_ms: Option<u64>,
    /// Held because quiet hours were on when it was due.
    #[serde(default)]
    pub held: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<Reply>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    schema_version: u32,
    notices: Vec<Notice>,
}

/// A quiet-hours window on some weekdays, local time. An end before the start
/// runs past midnight into the next day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quiet {
    /// 0 = Monday ... 6 = Sunday.
    pub days: Vec<u8>,
    pub start: String,
    pub end: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub schema_version: u32,
    pub enabled: bool,
    pub anchor: Anchor,
    pub box_opacity: f64,
    pub hold_wpm: u32,
    pub max_width_percent: u32,
    pub sound_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_path: Option<PathBuf>,
    /// 0 to 200 percent of the sound file; 100 (the default) plays it as is.
    #[serde(default = "full_volume")]
    pub sound_volume_percent: u32,
    /// Off by default: eef sets no quiet hours on the owner's behalf.
    #[serde(default)]
    pub quiet_hours: Vec<Quiet>,
    pub remind_every_s: u64,
    pub max_reminders: u32,
    #[serde(default = "built_in_renderer")]
    pub renderer: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA,
            enabled: true,
            anchor: Anchor::BottomCentre,
            box_opacity: 0.28,
            hold_wpm: 250,
            max_width_percent: 45,
            sound_enabled: true,
            sound_path: None,
            sound_volume_percent: full_volume(),
            quiet_hours: vec![],
            remind_every_s: 240,
            max_reminders: 3,
            renderer: built_in_renderer(),
        }
    }
}

impl Settings {
    fn validate(&self) -> Result<()> {
        if self.schema_version != SCHEMA {
            bail!("notification settings version is not supported")
        }
        if !(0.0..=1.0).contains(&self.box_opacity) {
            bail!("box_opacity must be between 0 and 1")
        }
        if !(100..=600).contains(&self.hold_wpm) {
            bail!("hold_wpm must be between 100 and 600")
        }
        if !(20..=90).contains(&self.max_width_percent) {
            bail!("max_width_percent must be between 20 and 90")
        }
        if self.sound_volume_percent > 200 {
            bail!("sound volume must be between 0 and 200 percent")
        }
        check_reminders(self.remind_every_s, self.max_reminders)?;
        if self.quiet_hours.len() > 14 {
            bail!("at most 14 quiet-hours windows")
        }
        for window in &self.quiet_hours {
            if window.days.is_empty() || window.days.iter().any(|day| *day > 6) {
                bail!("quiet hours need weekdays 0 (Monday) to 6 (Sunday)")
            }
            if minutes(&window.start).is_none() || minutes(&window.end).is_none() {
                bail!("quiet hours are written HH:MM")
            }
        }
        Ok(())
    }

    /// Whether quiet hours are on at this local weekday (0 = Monday) and minute.
    pub fn quiet_at(&self, weekday: u8, minute: u32) -> bool {
        self.quiet_hours.iter().any(|window| {
            let (Some(start), Some(end)) = (minutes(&window.start), minutes(&window.end)) else {
                return false;
            };
            let on = |day: u8| window.days.contains(&day);
            if start <= end {
                on(weekday) && (start..end).contains(&minute)
            } else {
                (on(weekday) && minute >= start) || (on((weekday + 6) % 7) && minute < end)
            }
        })
    }
}

fn check_reminders(every: u64, count: u32) -> Result<()> {
    if !(180..=300).contains(&every) {
        bail!("reminders are 180 to 300 seconds apart")
    }
    if count > 10 {
        bail!("at most 10 reminders")
    }
    Ok(())
}

/// A notice sent from another PC: the `notify.show` parameters. It cannot
/// name a file or a sender.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteNotice {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default)]
    pub needs_response: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind_every_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_reminders: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<Sound>,
}
impl RemoteNotice {
    pub fn action(self) -> Action {
        Action::Send {
            title: self.title,
            body: self.body,
            needs_response: self.needs_response,
            remind_every: self.remind_every_s,
            max_reminders: self.max_reminders,
            sound: self.sound,
            media: None,
        }
    }
}

const MAX_MEDIA_BYTES: u64 = 32 * 1024 * 1024;

/// An image or video file on this PC the renderer can draw: PNG, JPEG, GIF
/// or BMP, or an MP4, M4V, MOV, WMV or AVI video (shown muted, up to 15 s).
fn media_file(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "mp4" | "m4v" | "mov" | "wmv" | "avi"
    ) {
        bail!("media must be a PNG, JPEG, GIF or BMP image or an MP4, M4V, MOV, WMV or AVI video")
    }
    let metadata = std::fs::metadata(&path)
        .with_context(|| format!("{} is not a file on this PC", path.display()))?;
    if !metadata.is_file() || metadata.len() > MAX_MEDIA_BYTES {
        bail!("media must be a file of at most 32 MiB")
    }
    Ok(path)
}

fn minutes(text: &str) -> Option<u32> {
    let (hours, mins) = text.split_once(':')?;
    let (hours, mins) = (hours.parse::<u32>().ok()?, mins.parse::<u32>().ok()?);
    (hours < 24 && mins < 60 && text.len() == 5).then_some(hours * 60 + mins)
}

/// "mon-fri 23:00-07:30", "sat,sun 01:00-10:00" or "wed 12:00-13:00".
pub fn parse_quiet(text: &str) -> Result<Quiet> {
    const NAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let day = |name: &str| {
        NAMES
            .iter()
            .position(|known| known.eq_ignore_ascii_case(name.trim()))
            .map(|index| index as u8)
    };
    let (days, times) = text
        .trim()
        .split_once(' ')
        .context("write quiet hours like \"mon-fri 23:00-07:30\"")?;
    let mut list = vec![];
    for part in days.split(',') {
        match part.split_once('-') {
            Some((from, to)) => {
                let (from, to) = (day(from), day(to));
                let (Some(from), Some(to)) = (from, to) else {
                    bail!("unknown weekday in {part}")
                };
                let mut current = from;
                loop {
                    list.push(current);
                    if current == to {
                        break;
                    }
                    current = (current + 1) % 7;
                }
            }
            None => list.push(day(part).with_context(|| format!("unknown weekday {part}"))?),
        }
    }
    let (start, end) = times
        .trim()
        .split_once('-')
        .context("quiet hours need a start and an end")?;
    list.sort_unstable();
    list.dedup();
    let window = Quiet {
        days: list,
        start: start.trim().into(),
        end: end.trim().into(),
    };
    if minutes(&window.start).is_none() || minutes(&window.end).is_none() {
        bail!("quiet hours are written HH:MM")
    }
    Ok(window)
}

/// Today's date on this PC, `2026-12-31`.
pub fn local_date() -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: SYSTEMTIME is plain data that GetLocalTime fills in.
        let mut time: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut time) };
        format!("{:04}-{:02}-{:02}", time.wYear, time.wMonth, time.wDay)
    }
    #[cfg(not(windows))]
    {
        // Without a local-time source here, other systems use UTC.
        let now = time::OffsetDateTime::now_utc();
        format!(
            "{:04}-{:02}-{:02}",
            now.year(),
            u8::from(now.month()),
            now.day()
        )
    }
}

/// Local weekday (0 = Monday) and minute of the day on this PC.
pub fn local_now() -> (u8, u32) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: SYSTEMTIME is plain data that GetLocalTime fills in.
        let mut time: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut time) };
        (
            ((time.wDayOfWeek + 6) % 7) as u8,
            u32::from(time.wHour) * 60 + u32::from(time.wMinute),
        )
    }
    #[cfg(not(windows))]
    {
        // Without a local-time source here, other systems use UTC.
        let now = time::OffsetDateTime::now_utc();
        (
            now.weekday().number_days_from_monday(),
            u32::from(now.hour()) * 60 + u32::from(now.minute()),
        )
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

fn store_path(config: &Path) -> PathBuf {
    config.with_file_name("notifications.json")
}
fn settings_path(config: &Path) -> PathBuf {
    config.with_file_name("notification-settings.json")
}

fn load_store(config: &Path) -> Result<Store> {
    let bytes = match std::fs::read(store_path(config)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Store {
                schema_version: SCHEMA,
                notices: vec![],
            });
        }
        Err(error) => return Err(error).context("notices could not be read"),
    };
    let store: Store =
        serde_json::from_slice(&bytes).context("notices are not in a known shape")?;
    if store.schema_version != SCHEMA {
        bail!("notices were saved by a newer eef node; kept unchanged")
    }
    Ok(store)
}

fn save_store(config: &Path, store: &mut Store) -> Result<()> {
    // Keep the newest; drop the oldest finished notices first.
    while store.notices.len() > MAX_KEPT {
        let finished = store
            .notices
            .iter()
            .position(|n| matches!(n.state, State::Shown | State::Answered | State::Expired));
        store.notices.remove(finished.unwrap_or(0));
    }
    crate::setup::write_json(&store_path(config), &serde_json::to_value(&*store)?)
}

pub fn load_settings(config: &Path) -> Result<Settings> {
    match std::fs::read(settings_path(config)) {
        Ok(bytes) => {
            let settings: Settings = serde_json::from_slice(&bytes)
                .context("notification settings are not in a known shape")?;
            settings.validate()?;
            Ok(settings)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(error).context("notification settings could not be read"),
    }
}

/// Notices of modules come together; those of people, chat and eef do not.
fn groups(notice: &Notice) -> bool {
    notice.sender.contains('.') && !notice.needs_response && notice.media.is_none()
}

/// Several notices of one module as one: how many, then what they say.
fn together(notices: &[Notice]) -> Notice {
    let last = notices.last().expect("at least one notice");
    if notices.len() == 1 {
        return last.clone();
    }
    let name = last.sender.rsplit('.').next().unwrap_or(&last.sender);
    let mut body = String::new();
    for notice in notices {
        for part in [&notice.title, &notice.body] {
            let part = part.trim();
            if part.is_empty() || body.chars().count() + part.chars().count() > MAX_BODY {
                continue;
            }
            if !body.is_empty() {
                body.push(' ');
            }
            body.push_str(part);
            if !part.ends_with(['.', '!', '?']) {
                body.push('.');
            }
        }
    }
    Notice {
        title: format!("{} things from {name}", notices.len()),
        body,
        ..last.clone()
    }
}

fn report(kind: &str, changed: bool, extra: serde_json::Value) -> serde_json::Value {
    let mut value =
        serde_json::json!({"schema_version":1,"report_type":kind,"success":true,"applied":changed});
    if let (Some(target), serde_json::Value::Object(extra)) = (value.as_object_mut(), extra) {
        target.extend(extra);
    }
    value
}

fn text(value: &str, limit: usize, what: &str) -> Result<String> {
    let value = value.trim();
    if value.chars().count() > limit {
        bail!("{what} is longer than {limit} characters")
    }
    if value
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        bail!("{what} holds control characters")
    }
    Ok(value.to_owned())
}

/// Carry out one action. `sender` names the caller (`local` for this PC);
/// settings changes from another PC follow its remote-settings mode.
pub fn execute(
    config: &Path,
    action: &Action,
    sender: &str,
    origin: crate::modules::Origin,
) -> Result<serde_json::Value> {
    let _guard = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let now = now_ms();
    match action {
        Action::Send {
            title,
            body,
            needs_response,
            remind_every,
            max_reminders,
            sound,
            media,
        } => {
            let settings = load_settings(config)?;
            let media = match media {
                None => None,
                Some(_) if sender != "local" => {
                    bail!("only the owner on this PC can attach media")
                }
                Some(path) => Some(media_file(path)?),
            };
            let title = text(title, MAX_TITLE, "the title")?;
            if title.is_empty() {
                bail!("a notice needs a title")
            }
            let body = text(body.as_deref().unwrap_or_default(), MAX_BODY, "the body")?;
            let remind_every_s = remind_every.unwrap_or(settings.remind_every_s);
            let max_reminders = max_reminders.unwrap_or(settings.max_reminders);
            check_reminders(remind_every_s, max_reminders)?;
            let mut store = load_store(config)?;
            let notice = Notice {
                id: uuid::Uuid::new_v4().to_string(),
                created_ms: now,
                title,
                body,
                sender: sender.into(),
                needs_response: *needs_response,
                remind_every_s,
                max_reminders,
                sound: sound.unwrap_or_default(),
                media,
                state: State::Queued,
                shown_ms: None,
                reminders_sent: 0,
                next_reminder_ms: None,
                held: false,
                reply: None,
            };
            store.notices.push(notice.clone());
            save_store(config, &mut store)?;
            Ok(report(
                "notification",
                true,
                serde_json::json!({"notice":notice,
                "shown_when":if settings.enabled {"a renderer on this PC asks for it"} else {"notices are turned off on this PC"}}),
            ))
        }
        Action::List {} => {
            let store = load_store(config)?;
            let notices = store.notices.iter().rev().collect::<Vec<_>>();
            Ok(report(
                "notifications",
                false,
                serde_json::json!({ "notices": notices }),
            ))
        }
        Action::Show { id } => {
            let store = load_store(config)?;
            let notice = store
                .notices
                .iter()
                .find(|n| &n.id == id)
                .with_context(|| format!("no notice {id}"))?;
            Ok(report(
                "notification",
                false,
                serde_json::json!({ "notice": notice }),
            ))
        }
        Action::Respond {
            id,
            text: reply,
            choice,
        } => {
            let mut store = load_store(config)?;
            let notice = store
                .notices
                .iter_mut()
                .find(|n| &n.id == id)
                .with_context(|| format!("no notice {id}"))?;
            if matches!(notice.state, State::Answered | State::Expired) {
                bail!("notice {id} is already closed")
            }
            notice.reply = Some(Reply {
                text: reply
                    .as_deref()
                    .map(|value| text(value, MAX_REPLY, "the reply"))
                    .transpose()?,
                choice: choice
                    .as_deref()
                    .map(|value| text(value, MAX_TITLE, "the choice"))
                    .transpose()?,
                at_ms: now,
            });
            notice.state = State::Answered;
            notice.next_reminder_ms = None;
            let notice = notice.clone();
            save_store(config, &mut store)?;
            Ok(report(
                "notification",
                true,
                serde_json::json!({ "notice": notice }),
            ))
        }
        Action::Settings { command } => settings(config, command, origin),
    }
}

fn settings(
    config: &Path,
    command: &SettingsAction,
    origin: crate::modules::Origin,
) -> Result<serde_json::Value> {
    use crate::modules::{Origin, RemoteMode};
    let mut settings = load_settings(config)?;
    let SettingsAction::Set {
        enabled,
        anchor,
        box_opacity,
        hold_wpm,
        max_width_percent,
        sound,
        no_sound,
        default_sound,
        sound_volume,
        quiet,
        no_quiet,
        remind_every,
        max_reminders,
        renderer,
    } = command
    else {
        return Ok(report(
            "notification_settings",
            false,
            serde_json::json!({ "settings": settings }),
        ));
    };
    match origin {
        Origin::Local | Origin::Remote(RemoteMode::Always) => {}
        Origin::Remote(RemoteMode::Prompt) => {
            return Ok(
                serde_json::json!({"schema_version":1,"report_type":"notification_settings",
                "success":false,"applied":false,"prompt_required":true,
                "note":"The person at this PC must accept this change on its screen."}),
            );
        }
        Origin::Remote(RemoteMode::Disabled) => bail!(
            "remote settings changes are disabled on this eef node; the owner can allow them locally"
        ),
    }
    let before = settings.clone();
    if let Some(value) = enabled {
        settings.enabled = *value;
    }
    if let Some(value) = anchor {
        settings.anchor = *value;
    }
    if let Some(value) = box_opacity {
        settings.box_opacity = value
            .parse()
            .context("box_opacity must be a number between 0 and 1")?;
    }
    if let Some(value) = hold_wpm {
        settings.hold_wpm = *value;
    }
    if let Some(value) = max_width_percent {
        settings.max_width_percent = *value;
    }
    if [sound.is_some(), *no_sound, *default_sound]
        .iter()
        .filter(|set| **set)
        .count()
        > 1
    {
        bail!("choose one of --sound, --no-sound and --default-sound")
    }
    if let Some(path) = sound {
        let path = std::path::absolute(path)?;
        if !path.is_file() {
            bail!("{} is not a file on this PC", path.display())
        }
        settings.sound_enabled = true;
        settings.sound_path = Some(path);
    }
    if *no_sound {
        settings.sound_enabled = false;
    }
    if *default_sound {
        settings.sound_enabled = true;
        settings.sound_path = None;
    }
    if let Some(value) = sound_volume {
        settings.sound_volume_percent = *value;
    }
    if *no_quiet && !quiet.is_empty() {
        bail!("choose --quiet or --no-quiet")
    }
    if *no_quiet {
        settings.quiet_hours.clear();
    }
    if !quiet.is_empty() {
        settings.quiet_hours = quiet
            .iter()
            .map(|window| parse_quiet(window))
            .collect::<Result<_>>()?;
    }
    if let Some(value) = remind_every {
        settings.remind_every_s = *value;
    }
    if let Some(value) = max_reminders {
        settings.max_reminders = *value;
    }
    if let Some(value) = renderer {
        if value != BUILT_IN_RENDERER {
            let state = crate::modules::State::load(&crate::modules::State::path_for(config))?;
            let module = state
                .modules
                .get(value.as_str())
                .with_context(|| format!("module {value} is not installed on this PC"))?;
            if module.kind != crate::modules::Kind::NotificationRenderer || !module.enabled {
                bail!("{value} is not an enabled ui.notifications module")
            }
        }
        settings.renderer = value.clone();
    }
    settings.validate()?;
    let changed = settings != before;
    if changed {
        crate::setup::write_json(&settings_path(config), &serde_json::to_value(&settings)?)?;
    }
    Ok(report(
        "notification_settings",
        changed,
        serde_json::json!({ "settings": settings }),
    ))
}

/// For the renderer on this PC: the notices to show now, marked as showing,
/// with the settings to show them by. Quiet hours hold them (and reminders)
/// until they end; turned-off notices are kept and never handed out.
pub fn deliver(config: &Path, now: u64, local: (u8, u32)) -> Result<serde_json::Value> {
    deliver_to(config, now, local, BUILT_IN_RENDERER)
}

/// `deliver` for one renderer. Only the active renderer gets notices; the
/// built-in overlay covers for a chosen module that stopped asking.
pub fn deliver_to(
    config: &Path,
    now: u64,
    local: (u8, u32),
    renderer: &str,
) -> Result<serde_json::Value> {
    deliver_while(config, now, local, renderer, false)
}

/// `deliver_to`, knowing whether the person at this PC is busy now: then
/// notices that need no answer wait; ones asking for an answer still show.
pub fn deliver_while(
    config: &Path,
    now: u64,
    local: (u8, u32),
    renderer: &str,
    busy: bool,
) -> Result<serde_json::Value> {
    let _guard = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut settings = load_settings(config)?;
    crate::network_sound::apply_default(config, &mut settings);
    let serves = {
        let mut asked = LAST_ASKED
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let asked = asked.get_or_insert_with(Default::default);
        if asked.len() < 32 || asked.contains_key(renderer) {
            asked.insert(renderer.to_owned(), now);
        }
        renderer == settings.renderer
            || (renderer == BUILT_IN_RENDERER
                && asked
                    .get(&settings.renderer)
                    .is_none_or(|last| now.saturating_sub(*last) > RENDERER_GONE_MS))
    };
    if !serves {
        return Ok(report(
            "notification_delivery",
            false,
            serde_json::json!({"notices":[],"settings":settings,"active_renderer":settings.renderer}),
        ));
    }
    let mut store = load_store(config)?;
    let mut changed = false;
    // Reminders run out into expiry whatever the settings say.
    for notice in &mut store.notices {
        if notice.state == State::Waiting
            && notice.next_reminder_ms.is_some_and(|due| due <= now)
            && notice.reminders_sent >= notice.max_reminders
        {
            notice.state = State::Expired;
            notice.next_reminder_ms = None;
            changed = true;
        }
    }
    let quiet = settings.quiet_at(local.0, local.1);
    let mut delivered: Vec<Notice> = vec![];
    if settings.enabled {
        // Modules that showed something just now.
        let recent: std::collections::BTreeSet<String> = store
            .notices
            .iter()
            .filter(|n| groups(n))
            .filter(|n| {
                n.shown_ms
                    .is_some_and(|at| now.saturating_sub(at) < GROUP_MS)
            })
            .map(|n| n.sender.clone())
            .collect();
        for notice in &mut store.notices {
            if notice.state == State::Queued && groups(notice) && recent.contains(&notice.sender) {
                continue;
            }
            let due = match notice.state {
                State::Queued => true,
                State::Waiting => notice.next_reminder_ms.is_some_and(|due| due <= now),
                State::Showing => notice
                    .shown_ms
                    .is_some_and(|shown| now.saturating_sub(shown) >= SHOWING_LEASE_MS),
                _ => false,
            };
            if !due || delivered.len() >= MAX_DELIVERED {
                continue;
            }
            if quiet || (busy && !notice.needs_response) {
                if !notice.held {
                    notice.held = true;
                    changed = true;
                }
                continue;
            }
            if notice.state == State::Waiting {
                notice.reminders_sent += 1;
            }
            notice.state = State::Showing;
            notice.shown_ms = Some(now);
            notice.next_reminder_ms = None;
            notice.held = false;
            changed = true;
            delivered.push(notice.clone());
        }
        // The last one stands for its group; the renderer reports that one.
        let mut batches: Vec<Vec<Notice>> = vec![];
        for notice in delivered.drain(..) {
            match batches
                .iter_mut()
                .find(|g| groups(&notice) && groups(&g[0]) && g[0].sender == notice.sender)
            {
                Some(group) => group.push(notice),
                None => batches.push(vec![notice]),
            }
        }
        for group in &batches {
            for earlier in &group[..group.len() - 1] {
                if let Some(kept) = store.notices.iter_mut().find(|n| n.id == earlier.id) {
                    kept.state = State::Shown;
                }
            }
            delivered.push(together(group));
        }
    }
    if changed {
        save_store(config, &mut store)?;
    }
    Ok(report(
        "notification_delivery",
        changed,
        serde_json::json!({"notices":delivered,"settings":settings,"quiet_hours_now":quiet}),
    ))
}

/// The renderer finished showing a notice (or the owner dismissed it).
pub fn shown(config: &Path, id: &str, now: u64) -> Result<serde_json::Value> {
    let _guard = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut store = load_store(config)?;
    let notice = store
        .notices
        .iter_mut()
        .find(|n| n.id == id)
        .with_context(|| format!("no notice {id}"))?;
    let changed = notice.state == State::Showing;
    if changed {
        if notice.needs_response {
            notice.state = State::Waiting;
            notice.next_reminder_ms = Some(now + notice.remind_every_s * 1000);
        } else {
            notice.state = State::Shown;
        }
    }
    let notice = notice.clone();
    if changed {
        save_store(config, &mut store)?;
    }
    Ok(report(
        "notification",
        changed,
        serde_json::json!({ "notice": notice }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::{Origin, RemoteMode};

    fn send(config: &Path, title: &str, needs_response: bool) -> String {
        let value = execute(
            config,
            &Action::Send {
                title: title.into(),
                body: Some("A longer body.".into()),
                needs_response,
                remind_every: None,
                max_reminders: Some(1),
                sound: None,
                media: None,
            },
            "local",
            Origin::Local,
        )
        .unwrap();
        value["notice"]["id"].as_str().unwrap().to_owned()
    }

    #[test]
    fn a_busy_pc_holds_notices_that_need_no_answer() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let info = send(&config, "Backup finished", false);
        let question = send(&config, "Restart tonight?", true);
        let busy = deliver_while(&config, 1_000, (0, 600), BUILT_IN_RENDERER, true).unwrap();
        assert_eq!(ids(&busy), vec![question]);
        let held = execute(
            &config,
            &Action::Show { id: info.clone() },
            "local",
            Origin::Local,
        )
        .unwrap();
        assert_eq!(held["notice"]["held"], true);
        let free = deliver_while(&config, 2_000, (0, 600), BUILT_IN_RENDERER, false).unwrap();
        assert_eq!(ids(&free), vec![info]);
    }

    #[test]
    fn notices_of_a_module_come_together() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let say = |sender: &str, title: &str, needs_response: bool| {
            let action = Action::Send {
                title: title.into(),
                body: None,
                needs_response,
                remind_every: None,
                max_reminders: None,
                sound: None,
                media: None,
            };
            let made = execute(&config, &action, sender, Origin::Local).unwrap();
            made["notice"]["id"].as_str().unwrap().to_owned()
        };
        let at = |now: u64| deliver(&config, now, (0, 600)).unwrap()["notices"].clone();
        say("someone.eve", "Read a file", false);
        let first = at(1_000_000);
        assert_eq!(first[0]["title"], "Read a file", "the first comes at once");
        say("someone.eve", "Listed a folder", false);
        say("someone.eve", "Read another file.", false);
        assert_eq!(at(1_005_000), serde_json::json!([]), "the next ones wait");
        // What others say, and what needs an answer, does not.
        say("coordinator", "Hello", false);
        say("someone.other", "Done", false);
        say("someone.eve", "May I?", true);
        let titles = |shown: serde_json::Value| -> Vec<String> {
            let shown = shown.as_array().unwrap().clone();
            let title = |n: &serde_json::Value| n["title"].as_str().unwrap().to_owned();
            shown.iter().map(title).collect()
        };
        assert_eq!(titles(at(1_006_000)), ["Hello", "Done", "May I?"]);
        let last = say("someone.eve", "Disk nearly full", false);
        let one = at(1_020_000);
        assert_eq!(titles(one.clone()), ["3 things from eve"]);
        assert_eq!(one[0]["id"], last);
        assert_eq!(
            one[0]["body"],
            "Listed a folder. Read another file. Disk nearly full."
        );
        shown(&config, &last, 1_025_000).unwrap();
        assert_eq!(at(3_000_000)[0]["title"], "Read a file", "never reported");
        let left = load_store(&config).unwrap().notices;
        let eve = left
            .iter()
            .filter(|n| groups(n) && n.sender == "someone.eve");
        assert_eq!(eve.filter(|n| n.state == State::Shown).count(), 3);
    }

    #[test]
    fn answers_to_the_coordinators_notices_go_back_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let from_coordinator = execute(
            &config,
            &Action::Send {
                title: "Restart tonight?".into(),
                body: None,
                needs_response: true,
                remind_every: None,
                max_reminders: Some(1),
                sound: None,
                media: None,
            },
            "coordinator",
            Origin::Local,
        )
        .unwrap()["notice"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let answered = execute(
            &config,
            &Action::Respond {
                id: from_coordinator.clone(),
                text: Some("after 23:00".into()),
                choice: Some("yes".into()),
            },
            "local",
            Origin::Local,
        )
        .unwrap();
        let answer = Answer::from_report(&answered).unwrap();
        assert_eq!(answer.notice_id, from_coordinator);
        assert_eq!(answer.title, "Restart tonight?");
        assert_eq!(answer.reply.choice.as_deref(), Some("yes"));
        assert_eq!(answer.reply.text.as_deref(), Some("after 23:00"));
        // A notice from this PC itself stays here.
        let local = send(&config, "Local", true);
        let answered = execute(
            &config,
            &Action::Respond {
                id: local,
                text: None,
                choice: None,
            },
            "local",
            Origin::Local,
        )
        .unwrap();
        assert!(Answer::from_report(&answered).is_none());
    }

    fn ids(value: &serde_json::Value) -> Vec<String> {
        value["notices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn notices_are_delivered_once_and_reminded_until_answered_or_expired() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let plain = send(&config, "Job finished", false);
        let ask = send(&config, "Can I restart the IdeaPad?", true);
        let first = deliver(&config, 1_000, (0, 600)).unwrap();
        assert_eq!(ids(&first), [plain.clone(), ask.clone()]);
        assert!(ids(&deliver(&config, 2_000, (0, 600)).unwrap()).is_empty());
        shown(&config, &plain, 3_000).unwrap();
        shown(&config, &ask, 3_000).unwrap();
        // The question comes back after remind_every (240 s by default).
        assert!(ids(&deliver(&config, 200_000, (0, 600)).unwrap()).is_empty());
        assert_eq!(
            ids(&deliver(&config, 243_000, (0, 600)).unwrap()),
            [ask.clone()]
        );
        shown(&config, &ask, 244_000).unwrap();
        // max_reminders is 1: the next due time expires it.
        assert!(ids(&deliver(&config, 500_000, (0, 600)).unwrap()).is_empty());
        let show = |id: &str| {
            execute(
                &config,
                &Action::Show { id: id.into() },
                "local",
                Origin::Local,
            )
            .unwrap()
        };
        assert_eq!(show(&ask)["notice"]["state"], "expired");
        assert_eq!(show(&plain)["notice"]["state"], "shown");
        assert_eq!(show(&ask)["notice"]["reminders_sent"], 1);

        // A response stops the reminders.
        let other = send(&config, "Another question", true);
        deliver(&config, 600_000, (0, 600)).unwrap();
        shown(&config, &other, 601_000).unwrap();
        let answered = execute(
            &config,
            &Action::Respond {
                id: other.clone(),
                text: Some("yes".into()),
                choice: None,
            },
            "local",
            Origin::Local,
        )
        .unwrap();
        assert_eq!(answered["notice"]["state"], "answered");
        assert_eq!(answered["notice"]["reply"]["text"], "yes");
        assert!(ids(&deliver(&config, 2_000_000, (0, 600)).unwrap()).is_empty());
    }

    #[test]
    fn quiet_hours_hold_notices_until_they_end_and_are_off_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert!(load_settings(&config).unwrap().quiet_hours.is_empty());
        let set = |quiet: Vec<String>| {
            execute(
                &config,
                &Action::Settings {
                    command: SettingsAction::Set {
                        enabled: None,
                        anchor: None,
                        box_opacity: None,
                        hold_wpm: None,
                        max_width_percent: None,
                        sound: None,
                        no_sound: false,
                        default_sound: false,
                        sound_volume: None,
                        quiet,
                        no_quiet: false,
                        remind_every: None,
                        max_reminders: None,
                        renderer: None,
                    },
                },
                "local",
                Origin::Local,
            )
        };
        set(vec!["mon-fri 23:00-07:30".into()]).unwrap();
        let id = send(&config, "Late notice", false);
        // Tuesday 23:30 and Wednesday 07:00 are quiet; Wednesday 07:30 is not.
        assert!(ids(&deliver(&config, 1_000, (1, 23 * 60 + 30)).unwrap()).is_empty());
        assert!(ids(&deliver(&config, 2_000, (2, 7 * 60)).unwrap()).is_empty());
        let held = execute(
            &config,
            &Action::Show { id: id.clone() },
            "local",
            Origin::Local,
        )
        .unwrap();
        assert_eq!(held["notice"]["held"], true);
        assert_eq!(
            ids(&deliver(&config, 3_000, (2, 7 * 60 + 30)).unwrap()),
            [id]
        );
        // Saturday 23:30 is outside a Monday-to-Friday window, and so is
        // Saturday 01:00 (the Friday night window ends at 07:30 Saturday).
        let settings = load_settings(&config).unwrap();
        assert!(!settings.quiet_at(5, 23 * 60 + 30));
        assert!(settings.quiet_at(5, 60));
        assert!(
            !settings.quiet_at(0, 60),
            "Sunday night is not in the window"
        );
        assert!(set(vec!["someday 23:00-07:30".into()]).is_err());
    }

    #[test]
    fn the_sound_volume_defaults_to_the_file_as_is_and_stays_in_range() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert_eq!(load_settings(&config).unwrap().sound_volume_percent, 100);
        let volume = |percent| Action::Settings {
            command: SettingsAction::Set {
                enabled: None,
                anchor: None,
                box_opacity: None,
                hold_wpm: None,
                max_width_percent: None,
                sound: None,
                no_sound: false,
                default_sound: false,
                sound_volume: Some(percent),
                quiet: vec![],
                no_quiet: false,
                remind_every: None,
                max_reminders: None,
                renderer: None,
            },
        };
        execute(&config, &volume(150), "local", Origin::Local).unwrap();
        assert_eq!(load_settings(&config).unwrap().sound_volume_percent, 150);
        assert!(execute(&config, &volume(201), "local", Origin::Local).is_err());
        assert_eq!(load_settings(&config).unwrap().sound_volume_percent, 150);
        // Settings saved before the field existed read as 100.
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        old.as_object_mut().unwrap().remove("sound_volume_percent");
        let old: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(old.sound_volume_percent, 100);
    }

    #[test]
    fn settings_from_another_pc_follow_its_remote_settings_mode() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let off = Action::Settings {
            command: SettingsAction::Set {
                enabled: Some(false),
                anchor: None,
                box_opacity: None,
                hold_wpm: None,
                max_width_percent: None,
                sound: None,
                no_sound: false,
                default_sound: false,
                sound_volume: None,
                quiet: vec![],
                no_quiet: false,
                remind_every: None,
                max_reminders: None,
                renderer: None,
            },
        };
        assert!(execute(&config, &off, "peer", Origin::Remote(RemoteMode::Disabled)).is_err());
        let prompt = execute(&config, &off, "peer", Origin::Remote(RemoteMode::Prompt)).unwrap();
        assert_eq!(prompt["prompt_required"], true);
        assert!(load_settings(&config).unwrap().enabled);
        execute(&config, &off, "local", Origin::Local).unwrap();
        assert!(!load_settings(&config).unwrap().enabled);
        // Turned off: kept and listed, never handed to a renderer.
        let id = send(&config, "Kept", false);
        assert!(ids(&deliver(&config, 1_000, (0, 0)).unwrap()).is_empty());
        let listed = execute(&config, &Action::List {}, "local", Origin::Local).unwrap();
        assert_eq!(ids(&listed), [id]);
    }

    #[test]
    fn only_the_owner_here_attaches_media_and_only_images_or_videos() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let image = dir.path().join("photo.png");
        std::fs::write(&image, b"png bytes").unwrap();
        let with = |media: &Path| Action::Send {
            title: "Photo".into(),
            body: None,
            needs_response: false,
            remind_every: None,
            max_reminders: None,
            sound: None,
            media: Some(media.to_path_buf()),
        };
        let sent = execute(&config, &with(&image), "local", Origin::Local).unwrap();
        assert_eq!(sent["notice"]["media"], image.to_str().unwrap());
        assert!(execute(&config, &with(&image), "coordinator", Origin::Local).is_err());
        let video = dir.path().join("clip.mp4");
        std::fs::write(&video, b"mp4").unwrap();
        assert!(execute(&config, &with(&video), "local", Origin::Local).is_ok());
        let other = dir.path().join("clip.webm");
        std::fs::write(&other, b"webm").unwrap();
        assert!(execute(&config, &with(&other), "local", Origin::Local).is_err());
        assert!(
            execute(
                &config,
                &with(&dir.path().join("missing.png")),
                "local",
                Origin::Local
            )
            .is_err()
        );
    }

    #[test]
    fn only_the_active_renderer_gets_notices_and_the_overlay_covers() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let settings = Settings {
            renderer: "someone.big-banner".into(),
            ..Settings::default()
        };
        crate::setup::write_json(
            &settings_path(&config),
            &serde_json::to_value(&settings).unwrap(),
        )
        .unwrap();
        // The chosen module never asked: the built-in overlay covers.
        send(&config, "one", false);
        assert_eq!(ids(&deliver(&config, 1_000, (0, 600)).unwrap()).len(), 1);
        // Once it asks, it gets them and the overlay gets none.
        send(&config, "two", false);
        let module = deliver_to(&config, 2_000, (0, 600), "someone.big-banner").unwrap();
        assert_eq!(ids(&module).len(), 1);
        send(&config, "three", false);
        assert!(ids(&deliver(&config, 3_000, (0, 600)).unwrap()).is_empty());
        assert!(ids(&deliver_to(&config, 3_000, (0, 600), "someone.other").unwrap()).is_empty());
        // It went quiet for over 30 s: the overlay shows them again.
        assert_eq!(ids(&deliver(&config, 40_000, (0, 600)).unwrap()).len(), 1);
        // Choosing a module that is not installed is refused.
        let choose = Action::Settings {
            command: SettingsAction::Set {
                enabled: None,
                anchor: None,
                box_opacity: None,
                hold_wpm: None,
                max_width_percent: None,
                sound: None,
                no_sound: false,
                default_sound: false,
                sound_volume: None,
                quiet: vec![],
                no_quiet: false,
                remind_every: None,
                max_reminders: None,
                renderer: Some("someone.missing".into()),
            },
        };
        assert!(execute(&config, &choose, "local", Origin::Local).is_err());
    }

    #[test]
    fn senders_cannot_be_set_and_sizes_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let id = send(&config, "From here", false);
        let shown = execute(&config, &Action::Show { id }, "local", Origin::Local).unwrap();
        assert_eq!(shown["notice"]["sender"], "local");
        let long = Action::Send {
            title: "x".repeat(MAX_TITLE + 1),
            body: None,
            needs_response: false,
            remind_every: None,
            max_reminders: None,
            sound: None,
            media: None,
        };
        assert!(execute(&config, &long, "local", Origin::Local).is_err());
        let early = Action::Send {
            title: "Too soon".into(),
            body: None,
            needs_response: true,
            remind_every: Some(30),
            max_reminders: None,
            sound: None,
            media: None,
        };
        assert!(execute(&config, &early, "local", Origin::Local).is_err());
        for _ in 0..MAX_KEPT + 5 {
            send(&config, "many", false);
        }
        let listed = execute(&config, &Action::List {}, "local", Origin::Local).unwrap();
        assert_eq!(listed["notices"].as_array().unwrap().len(), MAX_KEPT);
    }
}
