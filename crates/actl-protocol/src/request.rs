//! Control protocol request types, bounds, and classification helpers.

use serde::{Deserialize, Serialize};

#[cfg(doc)]
use crate::{
    Response, SCREEN_KEYFRAME, ScreenMsg, TASK, TASK_STEP, TaskEvent, TaskInfo, open_mjpeg_stream, open_screen_stream,
    open_task,
};

/// Scroll while searching when [`Request::TapElement`] finds nothing on screen: `down` looks at the content below
/// (the finger moves up), otherwise above; at most `max` swipes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrollSearch {
    pub down: bool,
    pub max: u32,
}

/// A device step of `setup` the instance holding the device does for it ([`Request::SetupStep`])
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupStepKind {
    /// Whether this computer is authorized for USB debugging: answers `authorized`, or `pending` while the phone
    /// shows its "Allow USB debugging?" prompt
    Authorize,
}

/// How `text` is matched in [`ElementSelector`]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    /// Exact label/name first, falling back to case-insensitive substring match (default)
    #[default]
    Auto,
    /// Exact label or name match only
    Exact,
    /// Case-insensitive substring match in label, name, or value
    Contains,
}

impl MatchMode {
    pub fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

/// Optional structural and matching constraints for [`Request::TapElement`], [`Request::WaitFor`], and
/// [`Request::WaitForDisappearance`]. Omitted from JSON when empty so older daemons accept plain requests unchanged
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementSelector {
    /// Element type (e.g. `Button`, `TextField`, `Switch`, `CheckBox`), case-insensitive
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Resource id, exact match: the full `package:id/name` or the short `name`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// How `text` is matched (`auto`, `exact`, or `contains`)
    #[serde(default, skip_serializing_if = "MatchMode::is_auto")]
    pub mode: MatchMode,
}

impl ElementSelector {
    pub fn is_empty(&self) -> bool {
        self.kind.is_none() && self.id.is_none() && self.mode.is_auto()
    }

    pub fn has_structure(&self) -> bool {
        self.kind.as_deref().is_some_and(|s| !s.is_empty()) || self.id.as_deref().is_some_and(|s| !s.is_empty())
    }
}

/// Upper bound of [`ScrollSearch::max`]: a slow swipe plus waiting for the list to stop takes about 2.5 s, so 15
/// swipes take a little over half a minute
pub const MAX_SEARCH_SCROLLS: u32 = 15;
pub const MAX_SCROLL_ROWS: usize = 150;

/// Bounds and matching rules for a standalone list scan. Unknown fields are ignored, as in every other request: keys
/// that apply to all requests (`lang`, `watched`, `cancel_on_close`…) sit beside these, and one a newer client adds
/// would otherwise make an older daemon refuse this request alone
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScrollCollect {
    pub down: bool,
    pub max_scrolls: u32,
    pub filter: String,
    pub until: String,
    pub limit: usize,
    /// Where to swipe across, in points from the left; the middle of the screen if not given. A split screen or a
    /// two-pane layout scrolls the pane swiped in: a side pane needs an x inside it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// Most taps [`Request::Tap`] makes in one go
pub const MAX_TAP_COUNT: u32 = 10;
/// The fewest characters a typing `field` may have: a shorter one would name almost any field
pub const MIN_FIELD_LEN: usize = 3;

fn one() -> u32 {
    1
}

fn is_one(n: &u32) -> bool {
    *n == 1
}
/// Most points one [`Request::TapSequence`] gesture taps (as many as `android_batch` has steps)
pub const MAX_SEQUENCE_POINTS: usize = 20;

/// [`Request::WaitForDevice`]: default, shortest and longest wait (seconds)
pub const WAIT_DEVICE_DEFAULT_SECS: u64 = 60;
pub const WAIT_DEVICE_MIN_SECS: u64 = 1;
pub const WAIT_DEVICE_MAX_SECS: u64 = 600;
/// [`Request::RecordStart`]: the longest a recording may run: default, shortest and longest (seconds)
pub const RECORD_DEFAULT_SECONDS: u32 = 180;
pub const RECORD_MIN_SECONDS: u32 = 5;
pub const RECORD_MAX_SECONDS: u32 = 1800;
/// [`Request::RecordStart`]: video bit rate in megabits per second: default, lowest and highest
pub const RECORD_DEFAULT_MBPS: u32 = 8;
pub const RECORD_MIN_MBPS: u32 = 1;
pub const RECORD_MAX_MBPS: u32 = 20;
/// The shortest and longest side of a recording's `size` (pixels)
pub const RECORD_MIN_SIDE: u32 = 16;
pub const RECORD_MAX_SIDE: u32 = 8192;
/// What a bare permission name (no dot) is expanded with ([`normalize_permission`])
pub const PERMISSION_PREFIX: &str = "android.permission.";
/// The longest permission name taken
pub const PERMISSION_MAX_LEN: usize = 200;

fn default_wait_device_ms() -> u64 {
    WAIT_DEVICE_DEFAULT_SECS * 1000
}

fn default_record_seconds() -> u32 {
    RECORD_DEFAULT_SECONDS
}

fn default_record_mbps() -> u32 {
    RECORD_DEFAULT_MBPS
}

/// Whether [`Request::SetPermission`] grants or revokes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionState {
    Grant,
    Revoke,
}

impl PermissionState {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "grant" => Some(Self::Grant),
            "revoke" => Some(Self::Revoke),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grant => "grant",
            Self::Revoke => "revoke",
        }
    }
}

/// The full name of a permission: a name with a dot is taken as is, a bare one (`POST_NOTIFICATIONS`) gets
/// [`PERMISSION_PREFIX`]. Only letters, digits, `_` and `.` are accepted (`^[A-Za-z0-9_.]+$`), so the name is safe in
/// a shell command line
pub fn normalize_permission(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    let plain = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.');
    if !plain || name.len() > PERMISSION_MAX_LEN || name.starts_with('.') || name.ends_with('.') || name.contains("..")
    {
        return Err(actl_l10n::tr!(
            "permission 只能是权限名(字母、数字、下划线和点),例如 android.permission.POST_NOTIFICATIONS 或 POST_NOTIFICATIONS",
            "permission must be a permission name (letters, digits, underscores and dots), such as android.permission.POST_NOTIFICATIONS or POST_NOTIFICATIONS"
        )
        .into());
    }
    Ok(if name.contains('.') { name.to_owned() } else { format!("{PERMISSION_PREFIX}{name}") })
}

/// A recording size `WIDTHxHEIGHT` in pixels (`1080x1920`): two numbers of [`RECORD_MIN_SIDE`] to
/// [`RECORD_MAX_SIDE`] joined by a lowercase or uppercase x. Returns the sides
pub fn parse_record_size(raw: &str) -> Result<(u32, u32), String> {
    let bad = || {
        actl_l10n::trf!(
            "size 要写成 宽x高(像素),例如 1080x1920,每边 {RECORD_MIN_SIDE} 到 {RECORD_MAX_SIDE}",
            "size must be WIDTHxHEIGHT in pixels, such as 1080x1920, each side {RECORD_MIN_SIDE} to {RECORD_MAX_SIDE}"
        )
    };
    let (w, h) = raw.trim().split_once(['x', 'X']).ok_or_else(bad)?;
    let side = |t: &str| {
        let digits = !t.is_empty() && t.len() <= 5 && t.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| t.parse::<u32>().ok()).flatten().filter(|n| (RECORD_MIN_SIDE..=RECORD_MAX_SIDE).contains(n))
    };
    match (side(w), side(h)) {
        (Some(w), Some(h)) => Ok((w, h)),
        _ => Err(bad()),
    }
}

/// Where a recording is copied to: an absolute path (no control characters)
pub fn check_record_path(path: &str) -> Result<(), String> {
    if path.trim().is_empty()
        || path.chars().any(char::is_control)
        || !std::path::Path::new(path).is_absolute()
        || std::path::Path::new(path).components().any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(actl_l10n::tr!(
            "path 要是这台机器上的绝对路径(目录),不含 ..",
            "path must be an absolute directory path on this machine, without .."
        )
        .into());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchPhase {
    Prepare,
    Down,
    Move,
    Up,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// MCP's `android_status`
    Status,
    /// The phone's own screen video (H.264 from scrcpy-server) for the control page.
    /// Streaming: the daemon answers one line ([`Response::Text`] when it streams, [`Response::Error`] when it
    /// can't), then sends [`ScreenMsg`] messages on the same connection until either side closes it. The client may
    /// write [`SCREEN_KEYFRAME`] to ask for a keyframe. Use [`open_screen_stream`]
    ScreenStream,
    /// The fallback for the control page when there is no scrcpy session: JPEG frames the daemon makes from
    /// screenshots. Streaming: the daemon answers one line ([`Response::Text`] when it streams, [`Response::Error`]
    /// when it can't), then sends an HTTP answer with headers and `multipart/x-mixed-replace` JPEG frames, until either
    /// side closes. Use [`open_mjpeg_stream`]
    MjpegStream,
    /// Region in points; `None` is the whole screen
    Screenshot {
        region: Option<(f64, f64, f64, f64)>,
    },
    ListElements {
        filter: String,
        limit: usize,
        /// Use the daemon's cached element tree if it is at most this old (0 = always read again). For listing
        /// elements right after waiting for the screen to settle: Settle has just read it
        #[serde(default)]
        max_age_ms: u64,
        /// Fail instead of auto-unlocking a locked phone (the control page's read-only token may look, but must not
        /// make the daemon enter the lock screen PIN)
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        keep_locked: bool,
        /// Return labels whole (up to a few thousand characters) instead of cut short
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        full_text: bool,
    },
    /// Inspect successive visible viewports, leaving a matching element on screen.
    ScrollCollect(ScrollCollect),
    Tap {
        x: f64,
        y: f64,
        /// How many taps at this point (one gesture), 1 = a plain tap; left out of the request when 1
        #[serde(default = "one", skip_serializing_if = "is_one")]
        count: u32,
    },
    /// Taps several points in turn as one gesture (`android_batch`'s `one_gesture`): keys on the same keyboard
    TapSequence {
        points: Vec<(f64, f64)>,
    },
    TapElement {
        text: String,
        index: usize,
        /// As in ListElements. Only given when the caller says these taps don't change the layout (keys on the
        /// same keyboard)
        #[serde(default)]
        max_age_ms: u64,
        /// Scroll while searching when it isn't on screen
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scroll: Option<ScrollSearch>,
        /// Optional type/id/match constraints; omitted when empty
        #[serde(default, skip_serializing_if = "ElementSelector::is_empty")]
        selector: ElementSelector,
    },
    LongPress {
        x: f64,
        y: f64,
        seconds: f64,
    },
    /// `hold`: seconds to hold at the start before moving (dragging an icon, reordering a list), 0 is a plain swipe
    Swipe {
        from: (f64, f64),
        to: (f64, f64),
        seconds: f64,
        #[serde(default, skip_serializing_if = "is_zero")]
        hold: f64,
    },
    TypeText {
        text: String,
        submit: bool,
    },
    /// Replaces the focused field's text (a separate operation from [`Request::TypeText`], which inserts)
    ReplaceText {
        text: String,
        submit: bool,
    },
    /// [`Request::TypeText`] that is only carried out when the focused field is the one `field` names. A separate
    /// operation, so a daemon older than this check refuses it as unknown instead of typing without the check
    TypeTextInto {
        text: String,
        submit: bool,
        field: String,
    },
    /// [`Request::ReplaceText`] guarded by `field`, as [`Request::TypeTextInto`] guards typing
    ReplaceTextIn {
        text: String,
        submit: bool,
        field: String,
    },
    /// `home`, `back`, `recents`, `lock`, `volume_up`, `volume_down` or `enter`
    PressButton {
        button: String,
    },
    /// A finger that follows the pointer in the web viewer: `down` touches at the point, `move` drags it there, `up`
    /// lifts it there; `prepare` only opens the scrcpy session, so the first touch doesn't wait for it. One scrcpy
    /// touch event each, so the screen moves while the pointer does
    Touch {
        phase: TouchPhase,
        #[serde(default)]
        x: f64,
        #[serde(default)]
        y: f64,
    },
    ListApps {
        include_system: bool,
    },
    LaunchApp {
        app: String,
    },
    TerminateApp {
        app: String,
    },
    OpenUrl {
        url: String,
    },
    /// Waits for the screen to settle (two reads of the element tree in a row are the same), at most `max_ms`
    Settle {
        max_ms: u64,
    },
    /// Whether a system dialog blocks the screen: its text, or empty text when there is none
    AlertCheck,
    /// Waits up to `timeout_ms` for an element containing `text` (or matching `selector`) to appear
    WaitFor {
        text: String,
        timeout_ms: u64,
        #[serde(default, skip_serializing_if = "ElementSelector::is_empty")]
        selector: ElementSelector,
    },
    WaitForDisappearance {
        text: String,
        timeout_ms: u64,
        #[serde(default, skip_serializing_if = "ElementSelector::is_empty")]
        selector: ElementSelector,
    },
    /// Waits up to `timeout_ms` for the phone to be connected and ready. Reads the daemon's own state: no input, no
    /// unlock, and the device lock is not held while it waits
    WaitForDevice {
        #[serde(default = "default_wait_device_ms")]
        timeout_ms: u64,
    },
    /// Operations: a snapshot of the daemon's and the device's state (JSON text)
    Daemon,
    /// Operations: layer-by-layer diagnosis, as lines of text
    Doctor,
    /// Answered as [`Request::UnlockResetDevice`] for the device being controlled: auto-unlock is disabled per
    /// device, and this re-enables that one only
    UnlockReset,
    /// Re-enables auto-unlock for `serial` (a device connected now), or for the device being controlled when it isn't
    /// given; the other devices stay disabled. A serial only, never a name: names change while devices stay connected,
    /// and the daemon's list of them isn't read again once complete, so a name could pick the wrong device
    UnlockResetDevice {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        serial: Option<String>,
    },
    /// `setup`'s device steps (USB debugging authorization), done by the instance that holds `serial`: refused
    /// unless it holds that device and no task is active or being opened
    SetupStep {
        serial: String,
        step: SetupStepKind,
    },
    /// `instance add`, to the default instance: select `serial` for good,
    /// only if it is the device controlled or selected now and `expect_token` (the boot id and selection generation
    /// `Request::Daemon` reported, `<boot id>:<generation>`) is still current. Answers the new token. Refused while a
    /// switch is under way
    PinCurrent {
        /// Not `expect_serial`: that name every request may carry is taken off before the request is read
        serial: String,
        expect_token: String,
    },
    /// Lists every device adb sees, marking the one being controlled
    ListDevices,
    /// Controls another device: `device` is a serial, a device name, or `auto` (drop the selection, pick
    /// automatically again)
    SelectDevice {
        device: String,
    },
    /// Developer tools: the phone's logcat. `process` is an app (name or package name) or a log tag, empty for all;
    /// `grep` matches message or tag; only lines from the last `since_secs` seconds
    AppLogs {
        #[serde(default)]
        process: String,
        #[serde(default)]
        grep: String,
        since_secs: u64,
        limit: usize,
        #[serde(default)]
        errors_only: bool,
    },
    /// Developer tools: list crash reports (crashes, ANRs, tombstones the system kept, filtered by `filter`), or
    /// return the one called `name`
    CrashReports {
        #[serde(default)]
        filter: String,
        #[serde(default)]
        name: String,
    },
    /// Developer tools: install an `.apk` from a path on the daemon's machine
    InstallApp {
        path: String,
    },
    /// Developer tools: remove an app (a system app only when addressed by its exact package name)
    UninstallApp {
        app: String,
    },
    /// Developer tools: grant or revoke a runtime permission of an app (`pm grant` / `pm revoke`). `permission` is a
    /// full name or a bare one ([`normalize_permission`])
    SetPermission {
        app: String,
        permission: String,
        state: PermissionState,
    },
    /// Developer tools: starts recording the screen on the phone itself, in segments of at most 3 minutes, until
    /// `max_seconds` or [`Request::RecordStop`]. The recorder keeps running when the cable is unplugged
    RecordStart {
        #[serde(default = "default_record_seconds")]
        max_seconds: u32,
        #[serde(default = "default_record_mbps")]
        bit_rate_mbps: u32,
        /// `WIDTHxHEIGHT`; the phone's own size when not given
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<String>,
    },
    /// Developer tools: ends the recording and copies its segments to a directory on the daemon's machine (`path`, or
    /// the data directory's `recordings/<time>/`)
    RecordStop {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Developer tools: debuggable pages (Chrome tabs and WebViews, Chrome DevTools protocol)
    WebTargets,
    /// Developer tools: evaluate JavaScript in a page. `target` is an id from `WebTargets`, or text in its URL or title
    WebEval {
        #[serde(default)]
        target: String,
        expression: String,
        timeout_ms: u64,
    },
    /// Tasks: opens a task bound to the controlled device. Streaming: the daemon answers one
    /// line ([`Response::Text`] whose text is `{"id","token"}`, or [`Response::Error`]), then sends the task's
    /// events (one JSON [`TaskEvent`] per line) until it ends. The connection is the task's lease: when it closes
    /// before the task ended, the task is abandoned. Use [`open_task`]
    TaskOpen {
        title: String,
        /// Who runs it, shown on the control page (`claude`, `codex`, the name of an external platform…)
        #[serde(default)]
        owner: String,
        /// Apps (names or package names) the task may act in; outside them each action waits for the user. Empty: no
        /// limit
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        apps: Vec<String>,
    },
    /// Streaming like [`Request::TaskOpen`]: the task's events so far, then new ones, until it ends
    TaskEvents {
        id: String,
    },
    /// Recent tasks, newest last, as a JSON array of [`TaskInfo`]
    TaskList,
    /// `pause` / `resume` / `takeover` / `handback` / `stop` / `confirm` (with `approve` and the waiting `step`).
    /// The user's: refused with a task's token, or from the task's agent ([`Request::TaskAgent`]), for everything but
    /// `stop`
    TaskControl {
        id: String,
        action: String,
        #[serde(default)]
        step: Option<u64>,
        #[serde(default)]
        approve: bool,
        /// Who asks, for the task's log: `viewer`, `cli`, `owner`…
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        /// The process the request comes from when it is passed on (the page's API: the local client that called
        /// it); checked like the connection's own process
        #[serde(default, skip_serializing_if = "Option::is_none")]
        for_pid: Option<u32>,
    },
    /// From the process that opened the task, with its token, before it starts the agent: every process it starts
    /// from now on (and the ones those start) is the task's agent, whose control requests are refused
    /// ([`Request::TaskControl`])
    TaskAgent,
    /// With a task's token: the task's id while it is active, an error once it ended or for a token nobody knows.
    /// The viewer lets an agent on another machine use `/mcp` by its task's token alone
    TaskCheck,
    /// With the task's token ([`TASK`]): a tool call starts. Waits while the task isn't running, then records the
    /// step; the text is the step number. The calls the tool makes carry it ([`TASK_STEP`])
    TaskStep {
        tool: String,
        #[serde(default)]
        args: serde_json::Value,
    },
    /// With the task's token: the tool call's result, shown on the page
    TaskStepDone {
        step: u64,
        ok: bool,
        #[serde(default)]
        ms: u64,
        #[serde(default)]
        text: String,
    },
    /// With the task's token: waits until the user approves (text) or rejects (error) a sensitive action
    TaskConfirm {
        action: String,
        #[serde(default)]
        detail: String,
    },
    /// With the task's token: what the agent says it is doing, shown with the next step
    TaskNote {
        text: String,
    },
    /// With the task's token: the task ended on its own
    TaskFinish {
        ok: bool,
        #[serde(default)]
        summary: String,
    },
}

impl Request {
    /// Inputs whose normal reply acknowledges sending the requested gesture or text.
    pub fn reports_delivery(&self) -> bool {
        matches!(
            self,
            Self::Tap { .. }
                | Self::TapElement { .. }
                | Self::TypeText { .. }
                | Self::ReplaceText { .. }
                | Self::TypeTextInto { .. }
                | Self::ReplaceTextIn { .. }
                | Self::Swipe { .. }
                | Self::LongPress { .. }
        )
    }

    /// Shared by the daemon and the MCP batch preflight, before any earlier steps run.
    pub fn check_required_text(&self) -> Result<(), String> {
        match self {
            // an empty ReplaceText empties the field
            Self::WaitFor { text, selector, .. } | Self::WaitForDisappearance { text, selector, .. }
                if text.is_empty() && !selector.has_structure() =>
            {
                Err(actl_l10n::tr!("text 不能为空", "text can't be empty").into())
            }
            Self::TapElement { text, selector, .. } if text.is_empty() && !selector.has_structure() => Err(
                actl_l10n::tr!("text 不能为空(或指定 kind / id)", "text can't be empty (unless kind or id is given)")
                    .into(),
            ),
            _ => Ok(()),
        }
    }

    /// Bounds and patterns of the developer tools' and the wait's arguments, checked before anything is sent to the
    /// phone. Shared by the daemon and the MCP server (and so by the batch preflight)
    pub fn check_values(&self) -> Result<(), String> {
        match self {
            Self::WaitForDevice { timeout_ms }
                if !(WAIT_DEVICE_MIN_SECS * 1000..=WAIT_DEVICE_MAX_SECS * 1000).contains(timeout_ms) =>
            {
                Err(actl_l10n::trf!(
                    "timeout 要在 {WAIT_DEVICE_MIN_SECS} 到 {WAIT_DEVICE_MAX_SECS} 秒之间",
                    "timeout must be between {WAIT_DEVICE_MIN_SECS} and {WAIT_DEVICE_MAX_SECS} seconds"
                ))
            }
            Self::RecordStart { max_seconds, bit_rate_mbps, size } => {
                if !(RECORD_MIN_SECONDS..=RECORD_MAX_SECONDS).contains(max_seconds) {
                    return Err(actl_l10n::trf!(
                        "max_seconds 要在 {RECORD_MIN_SECONDS} 到 {RECORD_MAX_SECONDS} 之间",
                        "max_seconds must be between {RECORD_MIN_SECONDS} and {RECORD_MAX_SECONDS}"
                    ));
                }
                if !(RECORD_MIN_MBPS..=RECORD_MAX_MBPS).contains(bit_rate_mbps) {
                    return Err(actl_l10n::trf!(
                        "bit_rate_mbps 要在 {RECORD_MIN_MBPS} 到 {RECORD_MAX_MBPS} 之间",
                        "bit_rate_mbps must be between {RECORD_MIN_MBPS} and {RECORD_MAX_MBPS}"
                    ));
                }
                size.as_deref().map(parse_record_size).transpose().map(drop)
            }
            Self::RecordStop { path: Some(path) } => check_record_path(path),
            Self::SetPermission { permission, .. } => normalize_permission(permission).map(drop),
            _ => Ok(()),
        }
    }

    /// Operations that change the phone's state. The daemon gives them up when they waited too long, so a tap
    /// doesn't land on a screen that has changed meanwhile
    /// Every variant is listed (no `_`), so a new request type has to be classified here
    pub fn is_device_action(&self) -> bool {
        match self {
            // only opens the scrcpy session ahead of the finger: nothing on the screen changes
            Self::Touch { phase: TouchPhase::Prepare, .. } => false,
            Self::Tap { .. }
            | Self::ScrollCollect(_)
            | Self::TapElement { .. }
            | Self::TapSequence { .. }
            | Self::LongPress { .. }
            | Self::Swipe { .. }
            | Self::TypeText { .. }
            | Self::ReplaceText { .. }
            | Self::TypeTextInto { .. }
            | Self::ReplaceTextIn { .. }
            | Self::PressButton { .. }
            | Self::Touch { .. }
            | Self::LaunchApp { .. }
            | Self::TerminateApp { .. }
            | Self::OpenUrl { .. }
            | Self::SelectDevice { .. }
            | Self::InstallApp { .. }
            | Self::UninstallApp { .. }
            | Self::SetPermission { .. }
            | Self::RecordStart { .. }
            | Self::RecordStop { .. }
            | Self::WebEval { .. } => true,
            Self::Status
            | Self::ScreenStream
            | Self::MjpegStream
            | Self::Screenshot { .. }
            | Self::ListElements { .. }
            | Self::ListApps { .. }
            | Self::Settle { .. }
            | Self::AlertCheck
            | Self::WaitFor { .. }
            | Self::WaitForDisappearance { .. }
            | Self::WaitForDevice { .. }
            | Self::Daemon
            | Self::Doctor
            | Self::UnlockReset
            | Self::UnlockResetDevice { .. }
            | Self::SetupStep { .. }
            | Self::PinCurrent { .. }
            | Self::ListDevices
            | Self::AppLogs { .. }
            | Self::CrashReports { .. }
            | Self::WebTargets
            | Self::TaskOpen { .. }
            | Self::TaskEvents { .. }
            | Self::TaskList
            | Self::TaskControl { .. }
            | Self::TaskAgent
            | Self::TaskCheck
            | Self::TaskStep { .. }
            | Self::TaskStepDone { .. }
            | Self::TaskConfirm { .. }
            | Self::TaskNote { .. }
            | Self::TaskFinish { .. } => false,
        }
    }
}
