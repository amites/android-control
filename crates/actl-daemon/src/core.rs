//! 守护进程核心：唯一持有设备的进程。共享状态、请求分发、快照。
//!
//! 并发模型（全部跑在主循环的 LocalSet 里，单线程协作）：
//! - Everything about the device is in `Inner`, behind one lock: the scrcpy session has a single owner, and a long
//!   request can't be mistaken for a dead device by the supervisor
//! - One task per control request, run once it holds the lock; a supervision round (`crate::supervise`) that can't
//!   get the lock skips that round
//! - Slow work doesn't hold the lock: fetching scrcpy-server runs in the background and writes its result under it
//! - `status` 读发布出来的快照（watch 通道），不碰锁
//! - 改变手机状态的请求排队超过 [`STALE`] 就放弃，免得点击落到已经变了的屏幕上
//!
//! Split over a few files: state and the basic session operations here, `persist` for what is kept in `state.json`,
//! `dispatch` for how a request is routed, admitted and run

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use actl_device::{AppInfo, Device, DeviceError, DeviceInfo, Rotation, ScrcpySession, ScreenSize, UsbDevice};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use crate::config::Config;
use crate::eventlog::EventLog;
use crate::machine::{Backoff, DeviceState};
use crate::notify::{self, Dedup, Event};
use crate::protocol::{Delivery, FailureStage, Request, Response};
use crate::watchdog::Heartbeat;

pub const TICK: Duration = Duration::from_secs(10);
/// 改变手机状态的请求排队超过这么久就放弃
pub const STALE: Duration = Duration::from_secs(30);
/// Longest long-press or swipe (seconds): one request must not hold the device for long
pub const MAX_GESTURE_SECONDS: f64 = 10.0;
/// 等界面稳定、等元素出现的上限（毫秒）：持着设备锁等，不能太久
pub const MAX_WAIT_MS: u64 = 30_000;
/// Longest a JavaScript evaluation in a page may take (`WebEval`)
pub const MAX_WEB_EVAL_MS: u64 = 60_000;

mod dispatch;
mod persist;
#[cfg(test)]
pub(crate) mod tests;
mod unlock;
mod wait;

pub use persist::Persisted;

/// 一次请求的附带条件（来自请求里的 [`actl_protocol::CANCEL_ON_CLOSE`]、[`actl_protocol::EXPECT_SERIAL`]）
#[derive(Default)]
pub struct CallCtx {
    /// 调用方断开时收到信号。还在排队等设备锁的请求就不执行了；
    /// one already running is finished as usual
    pub gone: Option<tokio::sync::oneshot::Receiver<()>>,
    /// 正在控制的不是这台就不执行
    pub expect_serial: Option<String>,
    /// Identity of the measured display used for this coordinate.
    pub expect_view: Option<String>,
    /// The token of the task this request belongs to ([`actl_protocol::TASK`])
    pub task: Option<String>,
    /// The task's step it belongs to ([`actl_protocol::TASK_STEP`])
    pub task_step: Option<u64>,
    /// The process that sent it (the socket's peer), when the system says
    pub peer: Option<u32>,
    /// A poll that gives way to actions ([`actl_protocol::BACKGROUND`])
    pub background: bool,
    /// A screen stream for a page in low-bandwidth mode ([`actl_protocol::LOW_BANDWIDTH`])
    pub low_bandwidth: bool,
    /// Someone watches the screen ([`actl_protocol::WATCHED`])
    pub watched: bool,
}

/// Logical points measured on this connection. A different id invalidates queued coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayGeometry {
    pub id: String,
    pub width: f64,
    pub height: f64,
    pub rotation: u16,
}

impl DisplayGeometry {
    pub(crate) fn update(current: &mut Option<Self>, measurement: Option<(ScreenSize, Rotation)>) -> bool {
        let Some((size, rotation)) = measurement else { return current.take().is_some() };
        let width = size.width;
        let height = size.height;
        let rotation = rotation.degrees();
        if current.as_ref().is_some_and(|v| (v.width, v.height, v.rotation) == (width, height, rotation)) {
            return false;
        }
        *current = Some(Self { id: uuid::Uuid::new_v4().to_string(), width, height, rotation });
        true
    }
}

/// 快照：`android-control status` 显示
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    /// Older daemons do not report process identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maintenance: Option<bool>,
    pub state: DeviceState,
    pub device: Option<DeviceInfo>,
    /// USB 上接着的全部设备（读不到名字的只有 serial）
    #[serde(default)]
    pub devices: Vec<DeviceInfo>,
    #[serde(default)]
    pub display: Option<DisplayGeometry>,
    /// 选定的设备：`ANDROID_SERIAL` 或运行中选的；None 是自动选
    #[serde(default)]
    pub pinned: Option<String>,
    #[serde(default)]
    pub pinned_by_env: bool,
    pub persisted: Persisted,
    /// A scrcpy-server jar is at hand for this device: live video, the live finger, Unicode text and app labels work
    #[serde(default)]
    pub live_input: bool,
    pub auto_unlock: bool,
    pub unlock_disabled: bool,
    pub notify_configured: bool,
    pub log_tail: Vec<String>,
    /// Which instance answers ([`InstanceIdentity`]); older daemons don't say
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<InstanceIdentity>,
    /// Tasks being opened now, from before the update intent is looked at until they are listed: an update waits
    /// for none (docs/dev/multi-instance.md 5.3)
    #[serde(default)]
    pub task_opening: usize,
    /// The other connected devices this instance can't switch to, by serial, read when the
    /// snapshot is asked for; older daemons don't say
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub elsewhere: std::collections::BTreeMap<String, Elsewhere>,
    /// `select auto` is refused: the default instance beside named ones (or a registry that can't be read). Older
    /// daemons don't say
    #[serde(default)]
    pub no_auto: bool,
    /// `select` refuses every device: the default instance can't read the instance registry. Older daemons don't say
    #[serde(default)]
    pub no_switch: bool,
}

/// Why this instance can't switch to a device: who has it (what `select` refuses, read when asked)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Elsewhere {
    /// Another instance controls it now (its lease)
    Controlled(String),
    /// Registered to (or being added as) a named instance that doesn't control it now (its service stopped or not
    /// up yet): the default instance can't take it all the same
    Registered(String),
}

impl Elsewhere {
    /// For a device line, without brackets
    pub fn describe(&self) -> String {
        match self {
            Self::Controlled(n) => actl_l10n::trf!("由实例 {n} 控制", "controlled by the instance {n}"),
            Self::Registered(n) => actl_l10n::trf!("登记给了实例 {n}", "registered to the instance {n}"),
        }
    }
}

/// Which daemon this is (docs/dev/multi-instance.md 3.2, 4.4): reported by the daemon itself, so a command never
/// infers it from what it would work out on its own
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceIdentity {
    /// `default` or the instance's name
    pub name: String,
    /// [`crate::instance::DEFAULT_ID`] or the id `instance add` gave it
    pub id: String,
    pub data_dir: std::path::PathBuf,
    /// The data root every instance shares
    pub root: std::path::PathBuf,
    /// The instance registry it reads (`instance add` refuses one that isn't the registry it writes)
    #[serde(default)]
    pub registry: std::path::PathBuf,
    pub socket: std::path::PathBuf,
    /// New at every start: a token made with an earlier start's generation is never taken
    pub boot_id: String,
    /// Moves on with every selection written
    pub selection_generation: u64,
}

/// What is known about the device being controlled. Replaced as a whole when that device goes away or changes
/// ([`Daemon::forget_device`]), so a new field can't be left holding the previous device's value
#[derive(Default)]
pub(crate) struct PerDevice {
    pub display: Option<DisplayGeometry>,
    /// Last complete measurement; passive partial samples never extend this window.
    pub display_verified_at: Option<Instant>,
    /// The display in pixels, as last read, and when ([`Daemon::metrics`] reads it again after a second or an action)
    pub metrics: Option<(Instant, actl_device::Display)>,
    /// After `Ready`: when the device was last checked to still answer, and how many checks in a row failed
    pub alive_checked: Option<Instant>,
    pub alive_misses: u32,
    /// 最近一次经本进程锁屏的时间（自动解锁要等锁屏过渡走完，见 [`crate::tools::LOCK_SETTLE`]）
    pub last_lock: Option<Instant>,
    /// The web viewer's finger is down (`Request::Touch`): moves and the lift go to the same scrcpy session
    pub touch_down: bool,
    pub apps: HashMap<bool, Vec<AppInfo>>,
    /// Log capture for `AppLogs` (developer tools), started by the first request
    pub log_capture: Option<crate::devtools::Capture>,
    /// 上一个操作做完以后读过的界面（元素树、截图的指纹）
    pub seen: crate::tools::Seen,
    /// 最近一个操作开始前的界面：操作做完、界面稳定时和它比，告诉调用方界面变没变（`Daemon::settle`）。
    /// 按名字点击会在点之前读树，用那棵树
    pub before_action: Option<crate::tools::Seen>,
    /// 最近一个操作原样是什么（请求的 JSON），和它连续几次做完界面都没变：同一个操作原样重做、界面还是不变，
    /// 结果里说是第几次了（[`crate::tools::Repeats`]）
    pub repeats: crate::tools::Repeats,
    /// When the latest action started
    pub acted_at: Option<Instant>,
    /// How long the request being handled spent unlocking the phone first ([`Daemon::ensure_unlocked`]); taken by
    /// [`Daemon::dispatch`], which says so in the answer
    pub unlocked: Option<Duration>,
    /// This connection's phone was found with a lock state that can't be read (its `dumpsys` format isn't
    /// recognised), and the event log said so: once per connection, not per action ([`Daemon::note_lock_unreadable`])
    pub lock_unreadable_noted: bool,
}

/// What preparing a device in the background gives: the scrcpy-server jar, or why there is none (the device is usable
/// without it, see docs/dev/android-port.md)
pub(crate) type Prepared = std::result::Result<actl_device::ServerJar, DeviceError>;

/// Why there is no scrcpy-server jar ([`Inner::jar`] is `None`), for `doctor` and to say so once in the event log
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum JarWait {
    /// Not looked for yet, or being fetched
    #[default]
    Pending,
    /// `ACTL_SCRCPY_SERVER=off`
    Off,
    /// No jar fetched before, and downloading wasn't allowed (`ACTL_SCRCPY_SERVER` unset)
    NotAllowed,
    /// Allowed, but getting it failed: the error
    Failed(String),
}

/// A read taken as a swiped list stopped ([`Inner::swiped_tree`])
pub(crate) struct Swiped<T> {
    pub at: Instant,
    pub read: T,
    /// Two reads in a row agreed the list stood still. A screen with few elements isn't waited for: its single read
    /// only serves as a starting point for waiting, not as the screen now
    pub still: bool,
}

impl<T> Swiped<T> {
    pub fn now(read: T, still: bool) -> Self {
        Self { at: Instant::now(), read, still }
    }
}

pub(crate) struct Inner {
    pub persisted: Persisted,
    pub dev: PerDevice,
    pub state: DeviceState,
    pub device: Option<Device>,
    pub info: Option<DeviceInfo>,
    /// 最近一轮巡检时 USB 上接着的全部设备
    pub connected: Vec<UsbDevice>,
    /// The lease of the device this instance controls or is to control (docs/dev/multi-instance.md 4.1)
    pub lease: Option<crate::lease::Lease>,
    /// 每次 USB 接入的设备信息；字段不齐时限制重试频率
    pub infos: HashMap<String, crate::devices::CachedInfo>,
    /// The scrcpy session (video and control sockets), opened when first needed ([`Daemon::session`])
    pub session: Option<ScrcpySession>,
    /// When the session was last used; idle longer than [`crate::supervise::SESSION_IDLE`] with no page watching, it
    /// is closed (it keeps a process running on the phone)
    pub session_used: Option<Instant>,
    /// When opening a session last failed, or an opened one died young ([`crate::tools::close_session`]): not tried
    /// again for a while
    pub session_failed: Option<Instant>,
    /// When the session there is was opened
    pub session_opened: Option<Instant>,
    /// The scrcpy-server jar for this machine, once fetched ([`Prepared`]); `None`: not yet, or it can't be had
    /// ([`Self::jar_wait`] says why)
    pub jar: Option<actl_device::JarFile>,
    pub jar_wait: JarWait,
    /// When the cache was last looked in for a jar not allowed to be downloaded ([`JarWait::NotAllowed`])
    pub jar_checked: Option<Instant>,
    pub backoff: Backoff,
    /// How many times in a row the adb server couldn't list devices (one hiccup isn't "offline")
    pub list_errors: u32,
    pub offline_since: Option<Instant>,
    /// The device that went offline, for the notification once it has been gone long enough (its details are gone)
    pub offline_target: Option<crate::notify::Target>,
    /// Fetching scrcpy-server in the background; the supervisor takes the result
    pub preparing: Option<JoinHandle<Prepared>>,
    /// Control pages watching the screen media stream (`screen.rs`): while there are any, the scrcpy session (which
    /// owns the stream) stays open however long it is idle
    pub screen_viewers: usize,
    /// Of those, the pages in low-bandwidth mode ([`actl_protocol::LOW_BANDWIDTH`]): while there are any, the
    /// session's video is capped at [`actl_device::LOW_BANDWIDTH_BITRATE`]
    pub low_bandwidth_viewers: usize,
    /// 最近一次读到的元素树。只在调用方允许（max_age_ms）时复用；改变界面的操作做完就清掉
    pub elements_cache: Option<(Instant, actl_ui::Tree)>,
    /// 滑动等列表停下时最后读到的树（[`crate::tools`] 的 `settle` 拿来当比较的起点）
    pub swiped_tree: Option<Swiped<actl_ui::Tree>>,
    pub dedup: Dedup,
}

pub struct Daemon {
    pub cfg: Config,
    pub log: EventLog,
    pub(crate) inner: Mutex<Inner>,
    snap: watch::Sender<Snapshot>,
    /// Serialises the developer tools' page requests (DevTools protocol), apart from `inner` so a slow page doesn't
    /// hold up taps and screenshots; see [`crate::web`]
    pub(crate) web: Mutex<crate::web::WebConn>,
    pub(crate) heartbeat: crate::watchdog::Heartbeat,
    /// AI tasks: who may act on the phone while one runs (see [`crate::tasks`])
    pub(crate) tasks: crate::tasks::Tasks,
    /// A supervision round is due now, not at the next [`TICK`]: a device came or went, or preparing finished
    pub(crate) wake: Arc<tokio::sync::Notify>,
    /// Actions waiting for the device lock: a background check doesn't start while there are any
    /// ([`actl_protocol::BACKGROUND`])
    waiting: std::sync::atomic::AtomicUsize,
    /// An action started waiting: a background check that runs gives the phone up
    give_way: tokio::sync::Notify,
    /// When the last action was done: background checks wait for a quiet moment (`dispatch::quiet_before`)
    last_action: std::sync::Mutex<Option<Instant>>,
    /// Details of devices other than the controlled one, read in the background (a query can take up to 15 s,
    /// which the device lock shouldn't wait for); taken into [`Inner::infos`] at the next round
    pub(crate) probed: crate::devices::Probed,
    /// New at every start ([`InstanceIdentity::boot_id`])
    pub(crate) boot_id: String,
    /// One screen recording start or stop at a time ([`crate::record`])
    pub(crate) record_lock: tokio::sync::Mutex<()>,
    /// Work on the device without the device lock, and switching devices ([`crate::admission`])
    pub(crate) gate: Arc<crate::admission::Gate>,
    /// Held while the selected device changes, and while a task is opened (docs/dev/multi-instance.md 4.1):
    /// taken before the device lock, never after
    pub(crate) select_latch: tokio::sync::Mutex<()>,
    /// A lease taken in the background after a probe let go of it, for the next round ([`crate::lease`])
    pub(crate) claimed: std::sync::Mutex<Option<crate::lease::Lease>>,
    /// The device that background claim is for; another chosen meanwhile cancels it (what it gets is let go of)
    pub(crate) claim_for: std::sync::Mutex<Option<String>>,
    /// That background claim is under way
    pub(crate) claiming: std::sync::atomic::AtomicBool,
    /// At most this many other devices' details are read at once
    pub(crate) probes: Arc<tokio::sync::Semaphore>,
    /// Tasks being opened now ([`Snapshot::task_opening`])
    pub(crate) task_opening: std::sync::atomic::AtomicUsize,
    /// Counts the selections written since the start ([`InstanceIdentity::selection_generation`])
    pub(crate) selection_generation: std::sync::atomic::AtomicU64,
}

impl Daemon {
    /// Whether an action was done in the last `within`, or one waits for the device lock: slow background
    /// requests wait for a quiet moment ([`actl_protocol::BACKGROUND`])
    pub(crate) fn acting_now(&self, within: Duration) -> bool {
        self.waiting.load(std::sync::atomic::Ordering::SeqCst) > 0
            || self.last_action.lock().unwrap_or_else(|p| p.into_inner()).is_some_and(|t| t.elapsed() < within)
    }
}

/// A device in a few words: `name (model, Android version, serial)`; only the serial when nothing else is known
pub fn device_label(i: &DeviceInfo) -> String {
    if i.name.is_empty() && i.product_type.is_empty() {
        i.serial.clone()
    } else {
        let (name, model, version, serial) = (&i.name, &i.product_type, &i.product_version, &i.serial);
        actl_l10n::trf!("{name}({model} Android {version},{serial})", "{name} ({model}, Android {version}, {serial})")
    }
}

/// Why nothing can be done on the device now: not connected, not authorised, still being prepared
pub(crate) fn not_ready(g: &Inner) -> crate::error::Error {
    crate::error::Error::preflight(g.state.describe())
}

impl Daemon {
    pub fn new(cfg: Config) -> Arc<Self> {
        let log = EventLog::new(&cfg.logs());
        unlock::migrate_unlock_disabled(&cfg, &log);
        let persisted = Persisted::load(&cfg.state_file());
        let now = Instant::now();
        let inner = Inner {
            persisted,
            dev: PerDevice::default(),
            state: DeviceState::Absent,
            device: None,
            info: None,
            connected: Vec::new(),
            lease: None,
            infos: HashMap::new(),
            session: None,
            session_used: None,
            session_failed: None,
            session_opened: None,
            jar: None,
            jar_wait: JarWait::Pending,
            jar_checked: None,
            backoff: Backoff::default(),
            list_errors: 0,
            offline_since: Some(now),
            offline_target: None,
            preparing: None,
            screen_viewers: 0,
            low_bandwidth_viewers: 0,
            elements_cache: None,
            swiped_tree: None,
            dedup: Dedup::default(),
        };
        let first = Snapshot {
            version: Some(env!("CARGO_PKG_VERSION").into()),
            pid: Some(std::process::id()),
            maintenance: None,
            state: DeviceState::Absent,
            device: None,
            devices: Vec::new(),
            display: None,
            pinned: cfg.serial.clone().or_else(|| inner.persisted.selected_serial.clone()),
            pinned_by_env: cfg.serial.is_some(),
            persisted: inner.persisted.clone(),
            live_input: false,
            auto_unlock: false,
            unlock_disabled: cfg
                .unlock_disabled()
                .device(
                    cfg.serial.as_deref().or(inner.persisted.selected_serial.as_deref()).unwrap_or(unlock::NO_DEVICE),
                )
                .is_disabled(),
            notify_configured: cfg.notify.any(),
            log_tail: Vec::new(),
            instance: None,
            task_opening: 0,
            elsewhere: Default::default(),
            no_auto: false,
            no_switch: false,
        };
        let (snap, _) = watch::channel(first);
        let tasks = crate::tasks::Tasks::load(Some(cfg.data_dir.join("tasks")));
        Arc::new(Self {
            cfg,
            log,
            inner: Mutex::new(inner),
            snap,
            web: Mutex::new(crate::web::WebConn),
            heartbeat: Heartbeat::new(),
            tasks,
            wake: Arc::default(),
            waiting: std::sync::atomic::AtomicUsize::new(0),
            give_way: tokio::sync::Notify::new(),
            last_action: std::sync::Mutex::new(None),
            probed: Default::default(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            record_lock: tokio::sync::Mutex::new(()),
            gate: Arc::default(),
            select_latch: tokio::sync::Mutex::new(()),
            claimed: std::sync::Mutex::new(None),
            claim_for: std::sync::Mutex::new(None),
            claiming: std::sync::atomic::AtomicBool::new(false),
            probes: Arc::new(tokio::sync::Semaphore::new(crate::devices::PROBES_AT_ONCE)),
            task_opening: std::sync::atomic::AtomicUsize::new(0),
            selection_generation: std::sync::atomic::AtomicU64::new(0),
        })
    }

    /// Which daemon this is, as `Request::Daemon` reports it
    pub fn identity(&self) -> InstanceIdentity {
        InstanceIdentity {
            name: self.cfg.instance_name().to_owned(),
            id: self.cfg.instance_id.clone(),
            data_dir: self.cfg.data_dir.clone(),
            root: self.cfg.root.clone(),
            registry: self.cfg.registry_dir(),
            socket: self.cfg.socket.clone(),
            boot_id: self.boot_id.clone(),
            selection_generation: self.selection_generation.load(std::sync::atomic::Ordering::SeqCst),
        }
    }

    /// 选定的设备：`ANDROID_SERIAL` 优先，其次是运行中选的
    pub(crate) fn pinned(&self, g: &Inner) -> Option<String> {
        self.cfg.serial.clone().or_else(|| g.persisted.selected_serial.clone())
    }

    /// 接着的全部设备，读不到名字的只有 serial
    pub(crate) fn connected_infos(&self, g: &Inner) -> Vec<DeviceInfo> {
        g.connected
            .iter()
            .map(|d| {
                g.infos
                    .get(&d.serial)
                    .and_then(|entry| entry.value.clone())
                    .unwrap_or_else(|| DeviceInfo { serial: d.serial.clone(), ..Default::default() })
            })
            .collect()
    }

    pub(crate) fn notify(&self, g: &mut Inner, e: Event) {
        if !g.dedup.should_send(&e, Instant::now()) {
            return;
        }
        // 通知和事件日志按守护进程自己的语言：触发它的可能是另一种语言的请求（例如自动解锁失败）
        // the device it is about; one that went offline has lost its details, so the one kept then
        let target = match (&e, &g.offline_target) {
            (Event::DeviceOffline { .. }, Some(t)) => t.clone(),
            _ => actl_l10n::in_own_lang(|| notify::Target::of(g.info.as_ref())),
        };
        let (title, body) = actl_l10n::in_own_lang(|| e.title_body(&target));
        self.log.log(&actl_l10n::log_trf!("通知：{title}", "Notification: {title}"));
        let cfg = self.cfg.notify.clone();
        if cfg.any() {
            tokio::spawn(async move {
                notify::send(&cfg, &title, &body).await;
            });
        }
    }

    pub(crate) fn set_state(&self, g: &mut Inner, s: DeviceState) {
        if g.state != s {
            self.log.log(&actl_l10n::log_trf!("状态：{}", "State: {}", actl_l10n::in_own_lang(|| s.describe())));
            g.state = s;
        }
    }

    /// Drops everything held for the device: the background preparation and the scrcpy session
    pub(crate) async fn drop_session(&self, g: &mut Inner) {
        if let Some(h) = g.preparing.take() {
            h.abort();
        }
        g.dev.display = None;
        g.dev.display_verified_at = None;
        g.dev.metrics = None;
        g.elements_cache = None;
        g.swiped_tree = None;
        crate::tools::close_session(g).await;
    }

    /// The device is no longer the controlled one (unplugged, replugged, another selected): its session ends and
    /// everything known about it goes
    pub(crate) async fn forget_device(&self, g: &mut Inner) {
        self.drop_session(g).await;
        g.dev = PerDevice::default();
        g.session_failed = None;
    }

    /// The device being controlled, from the last published snapshot (no lock)
    pub(crate) fn controlled_serial(&self) -> Option<String> {
        self.snap.borrow().device.as_ref().map(|d| d.serial.clone()).filter(|u| !u.is_empty())
    }

    /// Returns once the daemon no longer controls `serial` (another device was selected, or this one went away)
    pub(crate) async fn controlled_changes_from(&self, serial: &str) {
        let mut snap = self.snap.subscribe();
        loop {
            let now = snap.borrow_and_update().device.as_ref().map(|d| d.serial.clone()).filter(|u| !u.is_empty());
            if !now.is_some_and(|u| u.eq_ignore_ascii_case(serial)) || snap.changed().await.is_err() {
                return;
            }
        }
    }

    /// Tests: pretend the daemon controls `serial`
    #[cfg(test)]
    pub(crate) fn fake_controlled(&self, serial: &str) {
        self.snap.send_modify(|s| s.device = Some(DeviceInfo { serial: serial.into(), ..Default::default() }));
    }

    /// 发布快照给不拿锁的读者（`status`）。日志尾巴在读的时候再取
    pub(crate) fn publish(&self, g: &Inner) {
        self.heartbeat.beat();
        self.tasks.device_is(g.device.as_ref().map(|d| d.serial.as_str()));
        let unlock = self.unlock_cfg(g.device.as_ref().map(|d| d.serial.as_str()));
        let pinned = self.pinned(g);
        let devices = self.connected_infos(g);
        // the serial is known even when the device's details can't be read
        let device = g.device.as_ref().map(|selected| {
            g.info
                .as_ref()
                .or_else(|| devices.iter().find(|info| info.serial == selected.serial))
                .cloned()
                .unwrap_or_else(|| DeviceInfo { serial: selected.serial.clone(), ..Default::default() })
        });
        self.snap.send_replace(Snapshot {
            version: Some(env!("CARGO_PKG_VERSION").into()),
            pid: Some(std::process::id()),
            maintenance: None,
            state: g.state.clone(),
            device,
            devices,
            display: g.dev.display.clone(),
            pinned,
            pinned_by_env: self.cfg.serial.is_some(),
            persisted: g.persisted.clone(),
            live_input: g.jar.is_some(),
            auto_unlock: unlock.enabled(),
            unlock_disabled: unlock.disabled_by_failure(),
            notify_configured: self.cfg.notify.any(),
            log_tail: Vec::new(),
            instance: None,
            task_opening: 0,
            elsewhere: Default::default(),
            no_auto: false,
            no_switch: false,
        });
    }

    pub async fn shutdown(&self) {
        // what was let in on the device ends first, within the exit's budget (systemd allows 30 s): new work is
        // refused, the streams end, the rest is waited for. Long work (an install) isn't: the process ends, and the
        // kernel lets go of the lease with it
        self.gate.close();
        self.gate.revoke_streams();
        if let Err(left) = self.gate.drain(crate::switch::EXIT_DRAIN).await {
            tracing::warn!("exiting with {left} operations on the device still under way");
        }
        let mut g = self.inner.lock().await;
        self.log.log(actl_l10n::log_tr!("收到停止信号,退出", "Received stop signal, exiting"));
        // ends scrcpy-server on the phone
        self.drop_session(&mut g).await;
        // the lease stays held until the process ends, and the kernel lets go of it: an install may still be running
        // on the device after this returns
        if let Some(l) = g.lease.take() {
            std::mem::forget(l);
        }
    }
}
