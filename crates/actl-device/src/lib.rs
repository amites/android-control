//! Android device access through the adb server (127.0.0.1:5037, the adb wire protocol spoken directly; the `adb`
//! binary is only spawned to start the server) and, for live video, low-latency touch, Unicode text and app labels,
//! through scrcpy-server (pushed to `/data/local/tmp` and run with `app_process`; nothing is installed on the phone).
//!
//! Everything here is in **physical pixels of the current orientation** (what `screencap`, `input` and
//! `uiautomator` use). The daemon converts to and from points (dp, [`Display::points`]).
//!
//! THE PUBLIC API IN THIS FILE IS A CONTRACT with `actl-daemon`: bodies may change, signatures may only be added to.

pub mod adb;
pub mod apps;
pub mod display;
pub mod input;
pub mod logcat;
pub mod record;
pub mod scrcpy;
pub mod watch;
pub mod webview;

use std::path::{Path, PathBuf};
use std::time::Duration;

pub use actl_ui::{Rotation, ScreenSize};
pub use apps::AppInfo;
pub use display::Display;
pub use input::Button;
pub use logcat::{LogEntry, LogLevel, LogStream};
pub use scrcpy::{
    FULL_BITRATE, JarFile, LOW_BANDWIDTH_BITRATE, SCRCPY_VERSION, SERVER_AUTO, SERVER_OFF, ScrcpyOptions,
    ScrcpySession, ScreenFeed, ScreenFrame, ServerJar, ServerSource, TouchAction, cached_scrcpy_server,
    ensure_scrcpy_server, h264_codec, is_server_off,
};
pub use watch::watch_devices;
pub use webview::WebTarget;

/// Label this program gives itself on the phone (scrcpy socket name suffix, temp files under `/data/local/tmp`)
pub const LABEL: &str = "android-control";

#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    #[error("{}", actl_l10n::tr!("设备未连接", "Device not connected"))]
    NotConnected,
    /// `adb devices` says `unauthorized`: the "Allow USB debugging?" prompt has not been accepted
    #[error("{}", actl_l10n::tr!("设备未授权:在手机上的「允许 USB 调试吗?」弹窗里点「允许」", "Device not authorized: tap “Allow” on the phone's “Allow USB debugging?” prompt"))]
    Unauthorized,
    #[error("{}", actl_l10n::tr!("设备离线(adb 报 offline):重新插拔数据线", "Device offline (adb says offline): replug the cable"))]
    Offline,
    /// The adb server can't be reached and couldn't be started (no `adb` binary, port taken…)
    #[error("{}", actl_l10n::trf!("连不上 adb 服务:{0}", "Can't reach the adb server: {0}", .0))]
    AdbUnavailable(String),
    /// The adb server answered `FAIL`
    #[error("adb: {0}")]
    Adb(String),
    /// A shell command ended with a non-zero exit code
    #[error("{}", actl_l10n::trf!("手机上的命令失败(退出码 {code}):{output}", "Command on the phone failed (exit code {code}): {output}"))]
    Shell { code: i32, output: String },
    #[error("{}", actl_l10n::trf!("下载失败:{0}", "Download failed: {0}", .0))]
    Download(String),
    #[error("scrcpy-server: {0}")]
    Scrcpy(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// The phone didn't answer in time. The caller should drop its sessions and open them again
    #[error("{}", actl_l10n::trf!("超时:{0}", "Timed out: {0}", .0))]
    Timeout(actl_l10n::Text),
    /// A bad argument from the caller (e.g. a character `input text` can't type). The connection is fine
    #[error("{0}")]
    InvalidInput(actl_l10n::Text),
    /// The phone refused (no launcher activity, package not installed, install rejected…)
    #[error("{0}")]
    Refused(String),
}

pub type Result<T> = std::result::Result<T, DeviceError>;

/// Time limit for one question-and-answer with the adb server or a short shell command
pub const QUERY: Duration = Duration::from_secs(15);

/// What `adb devices` says about a device
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnState {
    /// Usable (`device`)
    Device,
    Unauthorized,
    Offline,
    /// `authorizing`, `no permissions`, `recovery`, `sideload`, `bootloader`…: as adb printed it
    Other(String),
}

/// One device the adb server knows (`host:devices-l`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbDevice {
    pub serial: String,
    pub state: ConnState,
    /// adb's `transport_id`: changes on every reconnect
    pub transport_id: u64,
    /// `model:` from the long listing (empty while unauthorized)
    pub model: String,
    /// Connected by cable (`usb:` present), not over TCP/IP or an emulator
    pub usb: bool,
}

/// Basic facts about a device (`getprop`)
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct DeviceInfo {
    pub serial: String,
    /// What people call it: `settings get global device_name`, else manufacturer + model
    pub name: String,
    /// `ro.product.model`, e.g. `Pixel 8`
    pub product_type: String,
    /// Android release, `ro.build.version.release`, e.g. `15`
    pub product_version: String,
    /// `ro.product.manufacturer`
    #[serde(default)]
    pub manufacturer: String,
    /// API level, `ro.build.version.sdk`; 0 when unknown
    #[serde(default)]
    pub sdk: u32,
}

impl DeviceInfo {
    /// Android major version, 0 when it can't be read
    pub fn major_version(&self) -> u32 {
        self.product_version.split('.').next().and_then(|s| s.parse().ok()).unwrap_or(0)
    }
}

/// Whether the screen is on and whether the keyguard (lock screen) is showing
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LockState {
    /// The display is on (`mWakefulness=Awake`)
    pub awake: bool,
    /// The keyguard is showing: the phone is locked, or shows a swipe-only lock screen
    pub locked: bool,
    /// The keyguard needs a PIN/pattern/password (`None`: couldn't tell)
    pub secure: Option<bool>,
    /// A SIM card asks for its PIN or PUK (`mSimSecure=true`): the keyguard shows the SIM's entry before the phone's
    pub sim: bool,
}

/// The app in front
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Foreground {
    pub package: String,
    /// Fully qualified activity class, empty when unknown
    pub activity: String,
}

/// Every device the adb server lists, cable or not. Starts the adb server if it isn't running
pub async fn list_devices() -> Result<Vec<UsbDevice>> {
    adb::devices().await
}

/// The `adb` binary used to start the server: `ACTL_ADB`, else `adb` on `PATH`, else the usual SDK locations
pub fn adb_binary() -> Option<PathBuf> {
    adb::binary()
}

/// Whether the host sees any USB device that looks like an Android phone (adb interface or a known vendor), without
/// asking adb: tells "cable or USB debugging" from "adb is broken" in `doctor`. `None`: can't tell on this system
pub async fn host_android_usb_present() -> Option<bool> {
    watch::host_android_usb_present().await
}

/// A handle to one device by serial. Cheap to clone; every call opens its own stream to the adb server
#[derive(Debug, Clone)]
pub struct Device {
    pub serial: String,
}

impl Device {
    /// The device with this serial (case-insensitive), or the only connected one
    pub async fn find(serial: Option<&str>) -> Result<Self> {
        let devices = list_devices().await?;
        let d = match serial {
            Some(s) => devices.into_iter().find(|d| d.serial.eq_ignore_ascii_case(s)),
            None => devices.into_iter().next(),
        };
        d.map(|d| Self::from_usb(&d)).ok_or(DeviceError::NotConnected)
    }

    pub fn from_usb(dev: &UsbDevice) -> Self {
        Self { serial: dev.serial.clone() }
    }

    /// What adb says about this device now (`NotConnected` when it isn't listed)
    pub async fn state(&self) -> Result<ConnState> {
        let devices = list_devices().await?;
        devices.into_iter().find(|d| d.serial == self.serial).map(|d| d.state).ok_or(DeviceError::NotConnected)
    }

    pub async fn info(&self) -> Result<DeviceInfo> {
        display::info(self).await
    }

    /// Runs `cmd` with `sh -c` on the phone (shell protocol v2) and returns its stdout (stderr appended on failure).
    /// A non-zero exit code is [`DeviceError::Shell`]. Limited to [`QUERY`]
    pub async fn shell(&self, cmd: &str) -> Result<String> {
        let (code, out) = self.shell_status(cmd, QUERY).await?;
        if code == 0 { Ok(out) } else { Err(DeviceError::Shell { code, output: out.trim().to_owned() }) }
    }

    /// [`Self::shell`] with the exit code instead of an error, and its own time limit
    pub async fn shell_status(&self, cmd: &str, limit: Duration) -> Result<(i32, String)> {
        adb::shell(&self.serial, cmd, limit).await
    }

    /// Raw stdout of `cmd` (`exec:`), for binary output such as `screencap -p`
    pub async fn exec_out(&self, cmd: &str, limit: Duration) -> Result<Vec<u8>> {
        adb::exec(&self.serial, cmd, limit).await
    }

    /// Writes `data` to `remote` on the phone (`sync:` SEND) with file mode `mode`
    pub async fn push(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
        adb::push(&self.serial, data, remote, mode).await
    }

    /// Copies `remote` from the phone into `out` (`sync:` RECV), streamed; returns the bytes copied. `size_hint` is
    /// the file's size when known (it sets the time limit)
    pub async fn pull<W: tokio::io::AsyncWrite + Unpin>(
        &self,
        remote: &str,
        out: &mut W,
        size_hint: u64,
    ) -> Result<u64> {
        adb::pull(&self.serial, remote, out, size_hint).await
    }

    /// A full-resolution PNG of the screen in its current orientation (`screencap -p`)
    pub async fn screenshot_png(&self) -> Result<Vec<u8>> {
        display::screenshot_png(self).await
    }

    /// Size in pixels (current orientation), density and rotation of the default display
    pub async fn display(&self) -> Result<Display> {
        display::read(self).await
    }

    /// The window hierarchy as uiautomator's XML (`uiautomator dump`). Up to a few seconds; fails with
    /// [`DeviceError::Refused`] when the screen never goes idle (video, animation) — callers fall back to pictures
    pub async fn ui_dump(&self) -> Result<String> {
        display::ui_dump(self).await
    }

    /// Whether the screen is on and the keyguard showing. [`DeviceError::Refused`] when `dumpsys` doesn't positively
    /// say both: an unreadable state is never taken for unlocked
    /// Whether the screen is on, from `dumpsys power` alone (`None`: it doesn't say in a known way). For when
    /// [`Self::lock_state`] can't be read: whether the power key would turn the screen off or on
    pub async fn screen_awake(&self) -> Result<Option<bool>> {
        display::screen_awake(self).await
    }

    pub async fn lock_state(&self) -> Result<LockState> {
        display::lock_state(self).await
    }

    pub async fn foreground(&self) -> Result<Foreground> {
        apps::foreground(self).await
    }

    // ---- input through `input` (slow to start, ~0.3–1 s each, but needs nothing on the phone) ----

    pub async fn tap(&self, x: f64, y: f64) -> Result<()> {
        input::tap(self, x, y).await
    }

    /// A straight drag taking `ms` milliseconds
    pub async fn swipe(&self, from: (f64, f64), to: (f64, f64), ms: u64) -> Result<()> {
        input::swipe(self, from, to, ms).await
    }

    pub async fn long_press(&self, x: f64, y: f64, ms: u64) -> Result<()> {
        input::swipe(self, (x, y), (x, y), ms).await
    }

    /// `input draganddrop` (Android 7+): held for the system's long-press time at `from`, then dragged to `to` over
    /// `ms` milliseconds. Coordinates are whole pixels, clamped like [`Self::tap`]'s
    pub async fn drag_and_drop(&self, from: (f64, f64), to: (f64, f64), ms: u64) -> Result<()> {
        input::drag_and_drop(self, from, to, ms).await
    }

    /// Several key codes pressed one after another in one `input keyevent`
    pub async fn keyevents(&self, keycodes: &[u32]) -> Result<()> {
        input::keyevents(self, keycodes).await
    }

    /// Key codes held together (`input keycombination`, Android 12+)
    pub async fn keycombination(&self, keycodes: &[u32]) -> Result<()> {
        input::keycombination(self, keycodes).await
    }

    pub async fn press(&self, button: Button) -> Result<()> {
        input::keyevent(self, button.keycode()).await
    }

    /// `input keyevent <code>` (Android `KEYCODE_*` numbers)
    pub async fn keyevent(&self, keycode: u32) -> Result<()> {
        input::keyevent(self, keycode).await
    }

    /// Types printable ASCII with `input text`; anything else is [`DeviceError::InvalidInput`] (use
    /// [`ScrcpySession::paste`] for Unicode)
    pub async fn type_ascii(&self, text: &str) -> Result<()> {
        input::type_ascii(self, text).await
    }

    /// [`Self::type_ascii`] for a secret (the lock screen PIN or password): no error, log line or `Debug` output
    /// carries any of it, not even a character `input text` can't type
    pub async fn type_secret(&self, secret: &str) -> Result<()> {
        input::type_secret(self, secret).await
    }

    /// Turns the screen on if it is off (`KEYCODE_WAKEUP`)
    pub async fn wake(&self) -> Result<()> {
        input::keyevent(self, input::KEYCODE_WAKEUP).await
    }

    /// Asks the system to dismiss a non-secure keyguard, or to show the PIN/pattern entry of a secure one
    /// (`wm dismiss-keyguard`, falling back to `KEYCODE_MENU`)
    pub async fn dismiss_keyguard(&self) -> Result<()> {
        input::dismiss_keyguard(self).await
    }

    // ---- apps ----

    /// Launchable apps (those with a launcher activity), by name. `include_system` adds system apps without the
    /// user-installed flag. Labels come from scrcpy-server when `jar` is given, otherwise `name` is the package
    pub async fn list_apps(&self, include_system: bool, jar: Option<&JarFile>) -> Result<Vec<AppInfo>> {
        apps::list(self, include_system, jar).await
    }

    /// Brings the app's launcher activity to the front
    pub async fn launch(&self, package: &str) -> Result<()> {
        apps::launch(self, package).await
    }

    /// `am force-stop`
    pub async fn terminate(&self, package: &str) -> Result<()> {
        apps::terminate(self, package).await
    }

    /// Whether the package has a running process (`pidof`)
    pub async fn running(&self, package: &str) -> Result<bool> {
        apps::running(self, package).await
    }

    /// The pids the package runs as now (`pidof`); none when it isn't running. A name that isn't a package name is
    /// [`DeviceError::InvalidInput`]
    pub async fn pids(&self, package: &str) -> Result<Vec<u32>> {
        apps::pids(self, package).await
    }

    /// Opens a URL or deep link with `android.intent.action.VIEW`
    pub async fn open_url(&self, url: &str) -> Result<()> {
        apps::open_url(self, url).await
    }

    /// Installs an APK from this machine (streamed, `cmd package install -S`). One at a time per process
    pub async fn install(&self, apk: &Path) -> Result<()> {
        apps::install(self, apk).await
    }

    pub async fn uninstall(&self, package: &str) -> Result<()> {
        apps::uninstall(self, package).await
    }

    /// `pm grant` or `pm revoke` of a runtime permission (a full name such as `android.permission.CAMERA`). The
    /// phone's refusal comes back as [`DeviceError::Refused`] with a clear message and its own text
    pub async fn set_permission(&self, package: &str, permission: &str, grant: bool) -> Result<()> {
        apps::set_permission(self, package, permission, grant).await
    }

    // ---- developer tools ----

    /// `logcat` from now on, parsed line by line
    pub async fn log_stream(&self) -> Result<LogStream> {
        logcat::stream(self).await
    }

    /// Names of the crash and ANR reports the system kept (dropbox), newest first
    pub async fn crash_reports(&self) -> Result<Vec<String>> {
        logcat::crash_reports(self).await
    }

    /// One report from [`Self::crash_reports`]
    pub async fn crash_report(&self, name: &str) -> Result<Vec<u8>> {
        logcat::crash_report(self, name).await
    }

    /// Debuggable pages: Chrome's tabs and WebViews of apps that enabled debugging (`*_devtools_remote` sockets)
    pub async fn web_targets(&self) -> Result<Vec<WebTarget>> {
        webview::targets(self).await
    }

    /// Runs JavaScript in a page from [`Self::web_targets`] (Chrome DevTools `Runtime.evaluate`, promises awaited)
    /// and returns the result as text (JSON for objects)
    pub async fn web_eval(&self, target: &WebTarget, js: &str, limit: Duration) -> Result<String> {
        webview::eval(self, target, js, limit).await
    }

    // ---- scrcpy ----

    /// Starts scrcpy-server from `jar` (see [`ensure_scrcpy_server`]) and connects its video and control sockets
    pub async fn scrcpy(&self, jar: &JarFile, opts: ScrcpyOptions) -> Result<ScrcpySession> {
        scrcpy::open(self, jar, opts).await
    }
}

/// Gives a call to the phone a time limit, so a stuck service can't hold the caller (and the daemon's device lock)
pub(crate) async fn limit<T>(
    what: impl Into<actl_l10n::Text>,
    d: Duration,
    f: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    match tokio::time::timeout(d, f).await {
        Ok(r) => r,
        Err(_) => Err(DeviceError::Timeout(what.into())),
    }
}
