//! What each tool request does on the phone. One route: adb shell (`input`, `screencap`, `uiautomator`, `am`), with
//! the scrcpy session standing in for `input` while it is open (no process start per action) and for what `input`
//! can't do (a live finger, Unicode text). The caller holds the device lock.
//!
//! Everything a tool takes or reports is in points (dp); [`actl_device`] works in pixels, so every call down goes
//! through [`Px`].

mod input;
mod keys;
mod launch;
mod observe;
mod scroll;
mod unlock;

pub(crate) use input::{Stroke, TapTarget};

use std::time::{Duration, Instant};

use actl_device::{AppInfo, Button, Device, DeviceError, Display, ScrcpyOptions, ScrcpySession, ScreenSize, apps};
use actl_ui::{self as elements, TapPoint, Tree};
use actl_unlock::UnlockError;
use base64::Engine;

use crate::core::{Daemon, DisplayGeometry, Inner, not_ready};
use crate::error::Error;
use crate::imaging::{self, fmt_g};
use crate::machine::DeviceState;
use crate::notify::Event;
use crate::protocol::{Delivery, FailureStage};
use crate::protocol::{ElementData, FieldTarget, Outcome, StatusData};
use crate::protocol::{Response, TouchPhase};
use observe::*;
pub(crate) use observe::{Repeats, Seen};

/// After the screen was turned off through this daemon, auto-unlock waits this long: a wake-up in the middle of the
/// screen-off transition is swallowed by some phones
pub(crate) const LOCK_SETTLE: Duration = Duration::from_secs(2);
/// With fewer elements than this the picture decides whether the screen is still (a game draws its own UI and has a
/// handful of system elements; an ordinary app screen has dozens)
const VISUAL_SETTLE_BELOW: usize = 12;
/// Two thumbnails whose mean per-pixel difference is below this count as still (0–255)
const VISUAL_STILL: f64 = 3.0;
/// On a picture that is still as a whole, a tile differing by more than this is "a small area still moving" (a
/// spinner). Only reported when most of the picture is blank ([`imaging::mostly_blank`])
const LOCAL_MOTION: f64 = 4.0;
/// Elements that moved no more than this many points between two reads count as not having moved
const STILL_TOLERANCE: i64 = 3;
/// A tree read as a swipe ended can serve as the settled screen for this long
const SWIPED_TREE_FRESH: Duration = Duration::from_secs(2);
/// After pressing the power key, how long to wait for the screen to report off
const LOCK_WAIT: Duration = Duration::from_secs(3);
/// The display's size, density and rotation are asked for again after this long ([`Daemon::metrics`])
const METRICS_FRESH: Duration = Duration::from_secs(1);
/// After the scrcpy session failed to open, it isn't tried again for this long (actions go through adb shell)
pub(crate) const SESSION_RETRY: Duration = Duration::from_secs(60);
/// A session that ends by itself sooner than this after opening counts as failing to open ([`close_session`]): a
/// server that sends a frame and dies would otherwise be started again and again
pub(crate) const SESSION_DIED_YOUNG: Duration = Duration::from_secs(10);
/// Between the taps of a multi-tap: short enough to count as a double tap, long enough to be two touches
const MULTI_TAP_GAP: Duration = Duration::from_millis(80);
/// Between the taps of a sequence (a PIN pad, a pattern of buttons): each has to register on its own
const SEQUENCE_GAP: Duration = Duration::from_millis(150);
/// How the tools name the way a screenshot was taken ([`imaging::answer`])
const VIA_ADB: &str = "adb";

/// Android key codes the tools send themselves ([`Button`] has the hardware buttons)
pub(super) mod key {
    pub const A: u32 = 29;
    pub const ENTER: u32 = 66;
    pub const DEL: u32 = 67;
    pub const CTRL_LEFT: u32 = 113;
    pub const MOVE_END: u32 = 123;
    /// `META_CTRL_ON | META_CTRL_LEFT_ON`
    pub const META_CTRL: u32 = 0x1000 | 0x2000;
}

/// Converts a protocol [`crate::protocol::ElementSelector`] + `text` into an [`elements::Selector`]
pub(super) fn ui_selector<'a>(text: &'a str, sel: &'a crate::protocol::ElementSelector) -> elements::Selector<'a> {
    let mode = match sel.mode {
        crate::protocol::MatchMode::Auto => elements::MatchMode::Auto,
        crate::protocol::MatchMode::Exact => elements::MatchMode::Exact,
        crate::protocol::MatchMode::Contains => elements::MatchMode::Contains,
    };
    elements::Selector { text, kind: sel.kind.as_deref(), id: sel.id.as_deref(), mode }
}

/// Human-readable description of a selector target; matches plain `text` verbatim when no extra filters are set
pub(super) fn describe_selector(text: &str, sel: &crate::protocol::ElementSelector) -> String {
    if sel.is_empty() {
        return text.to_owned();
    }
    let mut parts = Vec::new();
    if !text.is_empty() {
        parts.push(format!("\"{text}\""));
    }
    if let Some(kind) = sel.kind.as_deref().filter(|s| !s.is_empty()) {
        parts.push(format!("kind={kind}"));
    }
    if let Some(id) = sel.id.as_deref().filter(|s| !s.is_empty()) {
        parts.push(format!("id=\"{id}\""));
    }
    match sel.mode {
        crate::protocol::MatchMode::Auto => {}
        crate::protocol::MatchMode::Exact => parts.push("match=exact".to_owned()),
        crate::protocol::MatchMode::Contains => parts.push("match=contains".to_owned()),
    }
    parts.join(", ")
}

/// Points to the pixels [`actl_device`] takes, for one display measurement
#[derive(Debug, Clone, Copy)]
pub(super) struct Px {
    scale: f64,
    /// The display in pixels, as it is turned now: what scrcpy positions refer to
    pub screen: (u32, u32),
}

impl Px {
    pub(super) fn of(d: &Display) -> Self {
        Self { scale: d.scale(), screen: (d.width, d.height) }
    }

    pub(super) fn point(self, (x, y): (f64, f64)) -> (f64, f64) {
        ((x * self.scale).round(), (y * self.scale).round())
    }
}

/// Something done to the screen, in points ([`Daemon::act`])
#[derive(Debug, Clone)]
pub(super) enum Gesture {
    /// `count` taps at one point
    Tap {
        at: (f64, f64),
        count: u32,
    },
    /// One tap at each point in turn
    Taps(Vec<(f64, f64)>),
    Drag {
        from: (f64, f64),
        to: (f64, f64),
        seconds: f64,
    },
    /// Pressed for `hold` seconds at `from` before moving (drag and drop, rearranging)
    HeldDrag {
        from: (f64, f64),
        to: (f64, f64),
        hold: f64,
        seconds: f64,
    },
    LongPress {
        at: (f64, f64),
        seconds: f64,
    },
    /// An Android key code, pressed and released
    Key(u32),
}

/// How a [`Gesture`] reached the phone
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Via {
    /// The scrcpy session's control socket
    Live,
    /// `input` through adb shell
    Shell,
}

/// An adb failure as an action's error: whether the command can have reached the phone decides what the caller may
/// retry
pub(super) fn shell_error(e: DeviceError) -> Error {
    let (delivery, stage) = match &e {
        DeviceError::InvalidInput(_) => (Delivery::NotSent, FailureStage::Preflight),
        DeviceError::NotConnected
        | DeviceError::Unauthorized
        | DeviceError::Offline
        | DeviceError::AdbUnavailable(_) => (Delivery::NotSent, FailureStage::Connect),
        // the command was given to the phone; whether `input` acted before it failed or timed out isn't known
        _ => (Delivery::Unknown, FailureStage::Reply),
    };
    Error::action(delivery, stage, e)
}

impl Daemon {
    /// The device to act on, once it is ready ([`not_ready`] says what it waits for otherwise)
    pub(super) fn ready_device(&self, g: &Inner) -> crate::error::Result<Device> {
        if g.state != DeviceState::Ready {
            return Err(not_ready(g));
        }
        g.device.clone().ok_or_else(|| Error::from(actl_l10n::tr!("手机未连接", "Phone not connected")))
    }

    /// The display's size in pixels, density and rotation, asked at most once in [`METRICS_FRESH`]. A changed size or
    /// rotation gives the display a new id ([`DisplayGeometry`]), which lifts the page's finger and drops what was
    /// read of the old screen
    pub(crate) async fn metrics(&self, g: &mut Inner) -> crate::error::Result<Display> {
        if let Some((at, d)) = &g.dev.metrics
            && at.elapsed() <= METRICS_FRESH
        {
            return Ok(*d);
        }
        let device = g.device.clone().ok_or(actl_l10n::tr!("手机未连接", "Phone not connected"))?;
        let d = device.display().await?;
        if DisplayGeometry::update(&mut g.dev.display, Some((d.points(), d.rotation))) {
            g.dev.touch_down = false;
            g.elements_cache = None;
            g.swiped_tree = None;
        }
        let now = Instant::now();
        g.dev.display_verified_at = Some(now);
        g.dev.metrics = Some((now, d));
        Ok(d)
    }

    /// The screen in points, as it is turned now
    pub(crate) async fn screen(&self, g: &mut Inner) -> crate::error::Result<ScreenSize> {
        Ok(self.metrics(g).await?.points())
    }

    /// The scrcpy session, opened if there is a server jar and opening didn't just fail ([`SESSION_RETRY`]). `None`:
    /// actions go through adb shell
    pub(crate) async fn session<'a>(&self, g: &'a mut Inner) -> Option<&'a mut ScrcpySession> {
        if g.session.as_ref().is_some_and(|s| !s.alive()) {
            close_session(g).await;
        }
        if g.session.is_none() {
            if g.jar.is_none() || g.session_failed.is_some_and(|t| t.elapsed() < SESSION_RETRY) {
                return None;
            }
            let video = g.screen_viewers > 0;
            // boxed: opening pushes the jar and connects two sockets, a large future every action would carry
            if Box::pin(self.open_session(g, video)).await.is_err() {
                return None;
            }
        }
        g.session_used = Some(Instant::now());
        g.session.as_mut()
    }

    /// Closes the session there is and opens one with or without video (the control page asks for video when it
    /// starts watching). A failure is logged and remembered ([`Inner::session_failed`])
    pub(crate) async fn open_session(&self, g: &mut Inner, video: bool) -> crate::error::Result<()> {
        let rate = video_bitrate(g);
        let r = self.open_session_at(g, video, rate).await;
        if r.is_err() {
            g.session_failed = Some(Instant::now());
        }
        r
    }

    /// [`Self::open_session`] at the bitrate cap `bit_rate`, logging a failure without remembering it: the caller
    /// decides whether it counts ([`crate::screen`] falls back to the settings that worked first)
    pub(crate) async fn open_session_at(&self, g: &mut Inner, video: bool, bit_rate: u32) -> crate::error::Result<()> {
        close_session(g).await;
        let device = g.device.clone().ok_or(actl_l10n::tr!("手机未连接", "Phone not connected"))?;
        let jar = g.jar.clone().ok_or(actl_l10n::tr!(
            "没有 scrcpy-server(运行 android-control doctor 看原因)",
            "No scrcpy-server (run android-control doctor to see why)"
        ))?;
        let opts = ScrcpyOptions { video, bit_rate, ..Default::default() };
        match device.scrcpy(&jar, opts).await {
            Ok(s) => {
                let now = Instant::now();
                g.session = Some(s);
                g.session_failed = None;
                g.session_opened = Some(now);
                g.session_used = Some(now);
                Ok(())
            }
            Err(e) => {
                self.log.log(&actl_l10n::log_trf!(
                    "scrcpy 会话打不开,操作改走 adb shell:{e}",
                    "The scrcpy session couldn't be opened, actions go through adb shell: {e}"
                ));
                Err(e.into())
            }
        }
    }

    /// The session failed in the middle of something: closed, and not opened again for a while
    async fn session_broke(&self, g: &mut Inner, e: &DeviceError) {
        self.log
            .log(&actl_l10n::log_trf!("scrcpy 会话出错,已关闭:{e}", "The scrcpy session failed and was closed: {e}"));
        close_session(g).await;
        g.session_failed = Some(Instant::now());
    }

    /// Does `gesture` on the phone: through the scrcpy session when there is one, otherwise with `input`.
    ///
    /// A session that fails while sending is closed and the action is NOT repeated through adb shell: part of it may
    /// have reached the phone (a finger down without its up, one tap of two), and doing it again could act twice. A
    /// session that can't be opened never sent anything, so adb shell takes over at once
    pub(super) async fn act(&self, g: &mut Inner, gesture: Gesture) -> crate::error::Result<Via> {
        let device = self.ready_device(g).map_err(Error::preflight)?;
        let px =
            Px::of(&self.metrics(g).await.map_err(|e| Error::action(Delivery::NotSent, FailureStage::Connect, e))?);
        let live = match self.session(g).await {
            Some(s) => Some(send_live(s, &gesture, px).await),
            None => None,
        };
        match live {
            Some(Ok(())) => return Ok(Via::Live),
            Some(Err(e @ DeviceError::InvalidInput(_))) => return Err(Error::preflight(e)),
            Some(Err(e)) => {
                self.session_broke(g, &e).await;
                return Err(Error::action(
                    Delivery::Unknown,
                    FailureStage::Send,
                    actl_l10n::trf!(
                        "scrcpy 会话中断,不知道操作发出去没有,先截图看看:{e}",
                        "The scrcpy session broke, the action may or may not have reached the phone; take a screenshot first: {e}"
                    ),
                ));
            }
            None => {}
        }
        send_shell(&device, g.info.as_ref().map_or(0, |i| i.sdk), &gesture, px).await.map_err(shell_error)?;
        Ok(Via::Shell)
    }

    /// A tap at a point (in points)
    pub(super) async fn tap_at(&self, g: &mut Inner, x: f64, y: f64) -> crate::error::Result<()> {
        Box::pin(self.act(g, Gesture::Tap { at: (x, y), count: 1 })).await.map(|_| ())
    }

    /// A full-resolution screenshot as PNG, for comparing pictures
    pub(super) async fn raw_png(&self, g: &mut Inner) -> crate::error::Result<Vec<u8>> {
        let device = self.ready_device(g)?;
        Ok(device.screenshot_png().await?)
    }

    /// The package of the app in front; empty when the phone doesn't say
    pub(crate) async fn foreground(&self, g: &mut Inner) -> crate::error::Result<String> {
        let device = self.ready_device(g)?;
        Ok(device.foreground().await?.package)
    }

    /// Unlocks the phone first when it is locked and auto-unlock is set up; a locked phone without it is an error
    /// (nothing can be done on the lock screen). Not ready: left to the action, which says why. For an action that
    /// enters nothing a keyguard could take ([`Feeds::Nothing`]); the others use [`Self::ensure_unlocked_for`]
    pub(crate) async fn ensure_unlocked(&self, g: &mut Inner) -> crate::error::Result<()> {
        self.ensure_unlocked_for(g, Feeds::Nothing).await
    }

    /// [`Self::ensure_unlocked`] before an action that `feeds` a keyguard what it would take as entry: on a phone whose
    /// lock state can't be read, [`unknown_lock_policy`] decides whether it may go ahead
    pub(crate) async fn ensure_unlocked_for(&self, g: &mut Inner, feeds: Feeds) -> crate::error::Result<()> {
        let Ok(device) = self.ready_device(g) else { return Ok(()) };
        let cfg = self.unlock_cfg(Some(device.serial.as_str()));
        let t0 = Instant::now();
        if let Some(left) = g.dev.last_lock.and_then(|t| LOCK_SETTLE.checked_sub(t.elapsed())) {
            tokio::time::sleep(left).await;
        }
        let scale = g.dev.metrics.as_ref().map(|(_, d)| (d.scale(), d.points()));
        let mut screen = unlock::AdbScreen { device, view: scale };
        // boxed: the unlock flow's future is large and nearly every tool starts with it
        match Box::pin(actl_unlock::ensure_unlocked(&mut screen, &cfg)).await {
            Ok(actl_unlock::Outcome::Unlocked) => {
                let took = t0.elapsed();
                // the answer says so (`dispatch`), and the event log: the action took seconds longer than usual
                g.dev.unlocked = Some(took);
                g.dev.metrics = None;
                g.elements_cache = None;
                self.log.log(&actl_l10n::log_trf!(
                    "已自动解锁(用时 {:.1} 秒)",
                    "Unlocked automatically ({:.1} s)",
                    took.as_secs_f64()
                ));
                tokio::time::sleep(unlock::UNLOCK_SETTLE).await;
                Ok(())
            }
            Ok(actl_unlock::Outcome::NotLocked) => Ok(()),
            // nothing was touched and nothing typed. Whether the action may go ahead depends on what it would feed a
            // keyguard that may be up
            Ok(actl_unlock::Outcome::StateUnknown) => {
                self.note_lock_unreadable(g);
                if feeds == Feeds::Nothing {
                    return Ok(());
                }
                let signal = self.keyguard_signal(g, feeds == Feeds::Text).await;
                tracing::debug!(?feeds, ?signal, "lock state unreadable before acting");
                unknown_lock_policy(feeds, signal).map_err(Error::from)
            }
            Err(e @ (UnlockError::WrongPasscode | UnlockError::Uncertain(_))) => {
                self.notify(g, Event::UnlockDisabled);
                Err(actl_l10n::trf!("{e},已推送通知", "{e}, notification sent").into())
            }
            Err(e) => Err(e.into()),
        }
    }

    /// The controlled phone's lock state can't be read: said once per connection in the event log (auto-unlock won't
    /// run on it), not once per action
    pub(crate) fn note_lock_unreadable(&self, g: &mut Inner) {
        if std::mem::replace(&mut g.dev.lock_unreadable_noted, true) {
            return;
        }
        let who = g.info.as_ref().map(crate::core::device_label).unwrap_or_default();
        self.log.log(&actl_l10n::log_trf!(
            "读不出 {who} 的锁屏状态(这台手机的 dumpsys 格式不认识):不会自动解锁;锁着时请手动解锁,输入文字和回车只在屏幕明确显示前台 App 时才会执行,读得到界面却看不出是前台 App 时点按也会被拒绝",
            "The lock state of {who} can't be read (this phone's dumpsys format isn't recognised): auto-unlock won't run on it; unlock it by hand when locked, and typing and Enter run only when the screen positively shows the app in front, taps are refused when a readable screen doesn't"
        ));
    }

    /// A cheap second opinion on whether the lock screen is up, for when `dumpsys` can't say: the element tree when it
    /// can be read, judged against the package in front ([`elements::keyguard_look`]; `typing`: text or Enter would be
    /// sent, which also needs the focused field to be that app's). No tree at all: the app in front (SystemUI in front:
    /// likely the lock screen; anything else proves nothing, [`KeyguardSignal::from_foreground`])
    pub(super) async fn keyguard_signal(&self, g: &mut Inner, typing: bool) -> KeyguardSignal {
        // asked before the tree: the window of that package must then be in the read for it to count
        let foreground = self.foreground(g).await.unwrap_or_default();
        match Box::pin(self.read_screen(g)).await {
            Ok(read) if !read.src.roots.is_empty() => {
                return KeyguardSignal::from_look(elements::keyguard_look(&read.src, &foreground, typing));
            }
            Ok(_) => tracing::debug!("an empty tree to tell the lock screen by"),
            Err(e) => tracing::debug!("no tree to tell the lock screen by: {e}"),
        }
        let Ok(device) = self.ready_device(g) else { return KeyguardSignal::NoTree };
        match device.foreground().await {
            Ok(f) => KeyguardSignal::from_foreground(&f.package),
            Err(_) => KeyguardSignal::NoTree,
        }
    }

    /// When several devices are connected, or the selected one isn't: which one is controlled and how to switch. Empty
    /// with a single device
    pub(crate) fn devices_line(&self, g: &Inner) -> Option<String> {
        let pinned = self.pinned(g);
        let current = g.device.as_ref().map(|d| d.serial.as_str());
        // one select refuses (another instance has it, or it is registered to one) is said so, as `devices` does
        let infos: Vec<_> =
            self.connected_infos(g).into_iter().filter(|i| Some(i.serial.as_str()) != current).collect();
        let sw = self.switchable(current, infos.iter().map(|i| i.serial.as_str()));
        let free = sw.free(current, infos.iter().map(|i| i.serial.as_str()));
        let others: Vec<String> = infos
            .iter()
            .map(|i| match sw.elsewhere.get(&i.serial) {
                Some(e) => actl_l10n::trf!("{}({})", "{} ({})", crate::core::device_label(i), e.describe()),
                None => crate::core::device_label(i),
            })
            .collect();
        let how = match (&self.cfg.instance, &self.cfg.serial) {
            // a named instance's device is its registration's: it doesn't switch
            (Some(n), _) => actl_l10n::trf!(
                "(实例 {n} 只控制登记给它的这台)",
                " (the instance {n} controls only the device registered for it)"
            ),
            (None, Some(_)) => actl_l10n::tr!(
                "(ANDROID_SERIAL 固定了设备,要换先改 ~/.config/android-control/env)",
                " (ANDROID_SERIAL pins the device; change ~/.config/android-control/env to switch)"
            )
            .into(),
            // every other device another instance's (or registered to one): nothing to switch to
            (None, None) if !free => String::new(),
            (None, None) => actl_l10n::tr!(
                ";用 android-control select 或 android_select_device 工具切换",
                "; switch with android-control select or the android_select_device tool"
            )
            .into(),
        };
        match (current, &pinned) {
            (None, Some(p)) => Some(actl_l10n::trf!(
                "设备: 选定的 {p} 没连接{}{how}",
                "Device: the selected {p} is not connected{}{how}",
                if others.is_empty() {
                    String::new()
                } else {
                    actl_l10n::trf!(",接着的有 {}", ", connected are {}", others.join(actl_l10n::tr!("、", ", ")))
                }
            )),
            (Some(_), _) if !others.is_empty() => {
                let me = g.info.as_ref().map(crate::core::device_label).unwrap_or_default();
                let mode = if pinned.is_some() {
                    actl_l10n::tr!("选定", "selected")
                } else if sw.no_auto {
                    // beside named instances: kept, but not selected (nothing replaces it if it goes)
                    actl_l10n::tr!("没选定", "not selected")
                } else {
                    actl_l10n::tr!("自动选", "automatic")
                };
                Some(actl_l10n::trf!(
                    "设备: 正在控制 {me}({mode});另外接着 {}{how}",
                    "Device: controlling {me} ({mode}); also connected {}{how}",
                    others.join(actl_l10n::tr!("、", ", "))
                ))
            }
            _ => None,
        }
    }

    /// The status for people and agents, and the same as data for programs (the control page)
    pub(crate) async fn status(&self, g: &mut Inner) -> (String, StatusData) {
        let mut daemon_line = actl_l10n::trf!("守护进程: {}", "Daemon: {}", g.state.describe());
        if let Some(l) = self.devices_line(g) {
            daemon_line = format!("{l}\n{daemon_line}");
        }
        // "a jar is at hand" (or a session open): the page and the guide read it so. The text below tells apart a
        // session that is open from one that can be opened
        let open = g.session.as_ref().is_some_and(|s| s.alive());
        let live_input = open || (g.jar.is_some() && !g.session_failed.is_some_and(|t| t.elapsed() < SESSION_RETRY));
        let jar_wait = g.jar_wait.clone();
        let Ok(device) = self.ready_device(g) else {
            return (daemon_line, StatusData { live_input, ..Default::default() });
        };
        let unlock = self.unlock_cfg(Some(device.serial.as_str()));
        let r: crate::error::Result<(String, StatusData)> = async {
            // a lock state this phone's dumpsys doesn't give in a known way degrades the lock line alone: the phone is
            // still ready, and the rest is reported
            let (locked, awake) = match device.lock_state().await {
                Ok(l) => (Some(l.locked), Some(l.awake)),
                Err(e) if lock_unreadable(&e) => {
                    self.note_lock_unreadable(g);
                    (None, device.screen_awake().await.ok().flatten())
                }
                Err(e) => return Err(e.into()),
            };
            let app = device.foreground().await?.package;
            let s = self.screen(g).await?;
            let mut lock_line = match locked {
                Some(l) => lock_text(l, &unlock),
                None => lock_unknown_text().to_owned(),
            };
            // a dark screen with no keyguard yet (it locks a few seconds after turning off) still needs waking
            if awake == Some(false) {
                lock_line += actl_l10n::tr!(";屏幕已熄灭", "; the screen is off");
            }
            let input = if open {
                actl_l10n::tr!("scrcpy(会话已打开)", "scrcpy (session open)")
            } else if live_input {
                actl_l10n::tr!("scrcpy 可用(下次操作时打开会话)", "scrcpy available (a session opens with the next action)")
            } else if g.jar.is_some() {
                actl_l10n::tr!(
                    "adb shell(scrcpy 会话刚才打不开,过一会儿再试;android-control doctor 看原因)",
                    "adb shell (the scrcpy session couldn't be opened just now and is tried again later; see android-control doctor)"
                )
            } else if jar_wait == crate::core::JarWait::NotAllowed {
                actl_l10n::tr!(
                    "adb shell(没有 scrcpy-server,还没允许下载:不能输入中文等非 ASCII 文字,控制页没有实时画面;运行 android-control setup --reconfigure 或设 ACTL_SCRCPY_SERVER=auto)",
                    "adb shell (no scrcpy-server, and downloading it isn't allowed yet: no non-ASCII typing, no live video on the control page; run android-control setup --reconfigure or set ACTL_SCRCPY_SERVER=auto)"
                )
            } else {
                actl_l10n::tr!(
                    "adb shell(没有 scrcpy-server:不能输入中文等非 ASCII 文字,控制页没有实时画面)",
                    "adb shell (no scrcpy-server: no non-ASCII typing, no live video on the control page)"
                )
            };
            let text = actl_l10n::trf!(
                "就绪: True\n锁屏: {lock_line}\n前台 App: {app}\n屏幕: {}x{} 点\n输入方式: {input}",
                "Ready: True\nLocked: {lock_line}\nForeground app: {app}\nScreen: {}x{} points\nInput: {input}",
                fmt_g(s.width),
                fmt_g(s.height)
            );
            let data = StatusData {
                ready: true,
                locked,
                possibly_locked: false,
                foreground: Some(app).filter(|a| !a.is_empty()),
                width: Some(s.width),
                height: Some(s.height),
                live_input,
            };
            Ok((text, data))
        }
        .await;
        match r {
            Ok((t, data)) => (format!("{t}\n{daemon_line}"), data),
            Err(e) => (format!("{e}\n{daemon_line}"), StatusData { live_input, ..Default::default() }),
        }
    }

    pub(crate) async fn screenshot(
        &self,
        g: &mut Inner,
        region: Option<(f64, f64, f64, f64)>,
    ) -> crate::error::Result<Response> {
        self.ensure_unlocked(g).await?;
        let fetched = Instant::now();
        let png = self.raw_png(g).await?;
        let mut screen = self.screen(g).await?;
        // the picture is the screen as it is turned now: measured before a rotation, the size is asked again
        if let Some((w, h)) = imaging::png_size(&png)
            && w != h
            && (w > h) != (screen.width > screen.height)
        {
            g.dev.metrics = None;
            screen = self.screen(g).await?;
        }
        // decoding, scaling and JPEG encoding are CPU work (1080×2400): on a blocking thread, with this request's
        // language for the caption
        let lang = actl_l10n::lang();
        let (png_len, processed) = (png.len(), Instant::now());
        let fetch_ms = processed.duration_since(fetched).as_millis();
        let (jpeg, caption, geometry, thumb) = tokio::task::spawn_blocking(move || {
            actl_l10n::with_lang(lang, || imaging::answer(&png, screen, region, VIA_ADB))
        })
        .await
        .map_err(|e| actl_l10n::trf!("图像处理任务异常:{e}", "Image processing task failed: {e}"))??;
        tracing::debug!(
            "screenshot: {png_len} bytes of PNG in {fetch_ms} ms, processed in {} ms",
            processed.elapsed().as_millis()
        );
        // a zoomed region records the whole screen too: the next action is compared with the whole picture
        g.dev.seen.saw_thumb(thumb);
        Ok(Response::Image {
            jpeg_base64: base64::engine::general_purpose::STANDARD.encode(jpeg),
            caption,
            geometry: Some(geometry),
        })
    }
}

/// Stops the scrcpy session (its server process on the phone ends with it). The page's finger goes with it. A session
/// that ended by itself within [`SESSION_DIED_YOUNG`] of opening counts as one that failed to open
/// ([`Inner::session_failed`]): nothing opens it again for [`SESSION_RETRY`]
pub(crate) async fn close_session(g: &mut Inner) {
    g.dev.touch_down = false;
    let opened = g.session_opened.take();
    if let Some(s) = g.session.take() {
        if died_young(s.alive(), opened, Instant::now()) {
            tracing::info!(
                "{}",
                actl_l10n::log_tr!(
                    "scrcpy 会话刚打开就断了：过一会儿再试",
                    "The scrcpy session ended right after it opened: tried again later"
                )
            );
            g.session_failed = Some(Instant::now());
        }
        // boxed: the future holds the whole session
        Box::pin(s.close()).await;
    }
}

/// Whether a session closed now ended by itself soon after it opened
pub(crate) fn died_young(alive: bool, opened: Option<Instant>, now: Instant) -> bool {
    !alive && opened.is_some_and(|t| now.saturating_duration_since(t) < SESSION_DIED_YOUNG)
}

/// `gesture` through the scrcpy session's control socket
async fn send_live(s: &mut ScrcpySession, gesture: &Gesture, px: Px) -> actl_device::Result<()> {
    let screen = px.screen;
    match gesture {
        Gesture::Tap { at, count } => {
            let (x, y) = px.point(*at);
            for i in 0..*count {
                if i > 0 {
                    tokio::time::sleep(MULTI_TAP_GAP).await;
                }
                s.tap(x, y, screen).await?;
            }
            Ok(())
        }
        Gesture::Taps(points) => {
            for (i, p) in points.iter().enumerate() {
                if i > 0 {
                    tokio::time::sleep(SEQUENCE_GAP).await;
                }
                let (x, y) = px.point(*p);
                s.tap(x, y, screen).await?;
            }
            Ok(())
        }
        Gesture::Drag { from, to, seconds } => s.drag(px.point(*from), px.point(*to), *seconds, screen).await,
        Gesture::HeldDrag { from, to, hold, seconds } => {
            s.held_drag(px.point(*from), px.point(*to), *hold, *seconds, screen).await
        }
        Gesture::LongPress { at, seconds } => {
            let (x, y) = px.point(*at);
            s.long_press(x, y, *seconds, screen).await
        }
        Gesture::Key(code) => s.keycode(*code, 0).await,
    }
}

/// `input draganddrop` exists from Android 7 (API 24)
const DRAGANDDROP_SDK: u32 = 24;

/// `gesture` with `input` through adb shell. `sdk`: the phone's API level, 0 when unknown
async fn send_shell(device: &Device, sdk: u32, gesture: &Gesture, px: Px) -> actl_device::Result<()> {
    let ms = |seconds: f64| (seconds * 1000.0).round().max(1.0) as u64;
    match gesture {
        Gesture::Tap { at, count } => {
            let (x, y) = px.point(*at);
            // each `input` starts a process on the phone (0.3–1 s), so a multi-tap this way is slower than a double
            // tap needs; the scrcpy session does it properly
            for _ in 0..*count {
                device.tap(x, y).await?;
            }
            Ok(())
        }
        Gesture::Taps(points) => {
            for p in points {
                let (x, y) = px.point(*p);
                device.tap(x, y).await?;
            }
            Ok(())
        }
        Gesture::Drag { from, to, seconds } => device.swipe(px.point(*from), px.point(*to), ms(*seconds)).await,
        Gesture::HeldDrag { from, to, seconds, .. } => {
            if sdk != 0 && sdk < DRAGANDDROP_SDK {
                return Err(DeviceError::InvalidInput(actl_l10n::text!(
                    "先按住再拖动要 scrcpy 会话(这台手机的 input 没有 draganddrop);运行 android-control doctor 看 scrcpy-server 为什么不可用",
                    "Holding before dragging needs the scrcpy session (this phone's input has no draganddrop); run android-control doctor to see why scrcpy-server is unavailable"
                )));
            }
            // the system's own long-press time is held at the start; `hold` can't be chosen this way
            device.drag_and_drop(px.point(*from), px.point(*to), ms(*seconds)).await
        }
        Gesture::LongPress { at, seconds } => {
            let (x, y) = px.point(*at);
            device.long_press(x, y, ms(*seconds)).await
        }
        Gesture::Key(code) => device.keyevent(*code).await,
    }
}

/// Judging whether the picture moved needs a thumbnail. Decoding is CPU work: on a blocking thread
async fn thumbnail(png: Vec<u8>) -> crate::error::Result<Vec<u8>> {
    // the blocking thread has no request language: taken along (a decoding error goes back to the caller)
    let lang = actl_l10n::lang();
    tokio::task::spawn_blocking(move || actl_l10n::with_lang(lang, || imaging::thumbnail(&png)))
        .await
        .map_err(|e| actl_l10n::trf!("图像处理任务异常:{e}", "Image processing task failed: {e}"))?
        .map_err(Into::into)
}

/// A failed [`Device::lock_state`] that means "the phone answered, but its lock state can't be told from it" (a
/// `dumpsys` format this doesn't know), not "the phone can't be reached"
pub(crate) fn lock_unreadable(e: &DeviceError) -> bool {
    matches!(e, DeviceError::Refused(_))
}

/// The status's lock line when the lock state can't be read
pub(super) fn lock_unknown_text() -> &'static str {
    actl_l10n::tr!(
        "锁屏状态未知(这台手机的 dumpsys 格式不认识);不会自动解锁,锁着时请手动解锁",
        "lock state unknown (this phone's dumpsys format isn't recognised); auto-unlock won't run, unlock by hand when locked"
    )
}

/// What an action could enter on a keyguard that is up, for [`unknown_lock_policy`]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Feeds {
    /// Text, or Enter (`type_text`, `replace_text`, `press_button enter`): on a PIN or password entry these are an
    /// attempt
    Text,
    /// Taps and swipes: on a PIN pad a tap is a digit, on a pattern a swipe is an attempt
    Touch,
    /// Nothing a keyguard takes as entry: screenshots, reads, launching, Home / Back / Recents, the control page's
    /// finger (a person who sees the screen)
    Nothing,
}

/// What a cheap look at the screen says about the lock screen ([`Daemon::keyguard_signal`])
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyguardSignal {
    /// The lock screen looks up
    Likely,
    /// The screen positively shows the foreground app (and, for text, its focused field) is what the action reaches
    Unlikely,
    /// A tree was read but doesn't show either (mixed, cut short, a field of another package, an unknown keyguard)
    Unknown,
    /// No tree could be read at all (a game, a video: nothing to judge), and the app in front isn't SystemUI
    NoTree,
}

impl KeyguardSignal {
    fn from_look(look: elements::KeyguardLook) -> Self {
        match look {
            elements::KeyguardLook::Likely => Self::Likely,
            elements::KeyguardLook::App => Self::Unlikely,
            elements::KeyguardLook::Unclear => Self::Unknown,
        }
    }

    /// From the package in front, when the tree can't be read: SystemUI or a package named like a lock screen
    /// (the same check the tree's look uses, [`elements::system_ui_package`]) is taken for the lock screen. An app proves nothing: under the lock screen the activity and window dumps may still name
    /// the app beneath it (`mFocusedApp`), so it is no answer either way
    fn from_foreground(package: &str) -> Self {
        if elements::system_ui_package(package) { Self::Likely } else { Self::NoTree }
    }
}

/// Whether an action that `feeds` a keyguard may run on a phone whose lock state can't be read (auto-unlock has
/// nothing to go by there, so it doesn't run), given what a cheap look at the screen says (`signal`). Only runs on
/// such a phone (`Outcome::StateUnknown`); a readable lock state never comes here.
///
/// Why: a keyguard that is up takes what is sent to it as an unlock attempt. Text and Enter typed into a PIN or
/// password entry are wrong attempts, and enough of them lock the phone out for a while or, with "erase after failed
/// attempts" set, wipe it; a tap sequence on a PIN pad or a swipe over a pattern is the same. So it fails closed:
///
/// | signal | text / Enter | taps / swipes | the rest |
/// |---|---|---|---|
/// | `Likely` (keyguard id, or system UI only) | refused | refused | allowed |
/// | `Unlikely` (positively the foreground app; for text its focused field) | allowed | allowed | allowed |
/// | `Unknown` (a tree that shows neither) | refused | refused | allowed |
/// | `NoTree` (nothing could be read) | refused | allowed | allowed |
///
/// Taps go ahead without a tree so the games and videos that have none stay usable; a tree that can be read but
/// doesn't positively show an app could be a vendor keyguard, so it refuses them too. The rest (screenshots, reads,
/// launching, the system buttons, the control page's finger) can't enter a credential. The refusal says what can't be
/// read and that unlocking by hand gets past it
pub(crate) fn unknown_lock_policy(feeds: Feeds, signal: KeyguardSignal) -> Result<(), String> {
    use KeyguardSignal::*;
    match (feeds, signal) {
        (Feeds::Nothing, _) | (_, Unlikely) | (Feeds::Touch, NoTree) => Ok(()),
        (Feeds::Text, Unknown | NoTree) => Err(actl_l10n::tr!(
            "读不出这台手机的锁屏状态(它的 dumpsys 格式不认识),也看不出屏幕上是不是锁屏,所以没有输入文字、也没有按回车:锁屏的 PIN 输入框会把它当成一次输错,输错多了手机会被锁住。请手动解锁手机,截图确认前台是要输入的 App、点一下输入框,再试一次",
            "This phone's lock state can't be read (its dumpsys format isn't recognised) and the screen doesn't show whether the lock screen is up, so no text was typed and Enter wasn't pressed: a lock screen's PIN entry would count it as a wrong attempt, and enough of them lock the phone out. Unlock the phone by hand, check with a screenshot that the app to type into is in front, tap its field, then try again"
        )
        .to_owned()),
        (Feeds::Text, Likely) => Err(actl_l10n::tr!(
            "读不出这台手机的锁屏状态(它的 dumpsys 格式不认识),而屏幕看起来是锁屏,所以没有输入文字、也没有按回车:输进 PIN 输入框会算一次输错,输错多了手机会被锁住。这台手机不会自动解锁,请手动解锁后再试",
            "This phone's lock state can't be read (its dumpsys format isn't recognised) and the screen looks like the lock screen, so no text was typed and Enter wasn't pressed: typed into the PIN entry it would count as a wrong attempt, and enough of them lock the phone out. Auto-unlock can't run on this phone; unlock it by hand, then try again"
        )
        .to_owned()),
        (Feeds::Touch, Unknown) => Err(actl_l10n::tr!(
            "读不出这台手机的锁屏状态(它的 dumpsys 格式不认识),屏幕上也看不出前台是一个 App(可能是厂商的锁屏),所以没有点也没有滑:在 PIN 键盘上点一下就是一位数字,输错多了手机会被锁住。请手动解锁手机,截图确认前台是要操作的 App,再试一次",
            "This phone's lock state can't be read (its dumpsys format isn't recognised) and the screen doesn't show that an app is in front (it may be a vendor's lock screen), so nothing was tapped or swiped: on a PIN pad a tap is a digit, and enough wrong attempts lock the phone out. Unlock the phone by hand, check with a screenshot that the app is in front, then try again"
        )
        .to_owned()),
        (Feeds::Touch, Likely) => Err(actl_l10n::tr!(
            "读不出这台手机的锁屏状态(它的 dumpsys 格式不认识),而屏幕看起来是锁屏,所以没有点也没有滑:在 PIN 键盘上点一下就是一位数字,输错多了手机会被锁住。这台手机不会自动解锁,请手动解锁后再试",
            "This phone's lock state can't be read (its dumpsys format isn't recognised) and the screen looks like the lock screen, so nothing was tapped or swiped: on a PIN pad a tap is a digit, and enough wrong attempts lock the phone out. Auto-unlock can't run on this phone; unlock it by hand, then try again"
        )
        .to_owned()),
    }
}

/// The status's lock line
pub(super) fn lock_text(locked: bool, unlock: &actl_unlock::UnlockConfig) -> String {
    let mut lock = if !locked {
        actl_l10n::tr!("未锁屏", "unlocked").to_owned()
    } else if unlock.disabled_by_failure() {
        actl_l10n::tr!("已锁屏(自动解锁之前失败过已停用,需要人工解锁,核对密码后运行 android-control unlock-reset)", "locked (auto-unlock was disabled after an earlier failure; unlock by hand, check the PIN, then run android-control unlock-reset)").to_owned()
    } else if unlock.enabled() {
        actl_l10n::tr!("已锁屏(操作时会自动解锁)", "locked (actions unlock automatically)").to_owned()
    } else {
        actl_l10n::tr!("已锁屏(未配置自动解锁,需要人工解锁)", "locked (no auto-unlock configured; unlock by hand)")
            .to_owned()
    };
    if !locked && unlock.disabled_by_failure() {
        lock += actl_l10n::tr!(";自动解锁已停用", "; auto-unlock disabled");
    }
    lock
}

/// The screen video's bitrate cap for a session opened now: low while a page in low-bandwidth mode watches
/// (`crate::screen` opens the session again when that changes)
pub(crate) fn video_bitrate(g: &Inner) -> u32 {
    if g.low_bandwidth_viewers > 0 { actl_device::LOW_BANDWIDTH_BITRATE } else { actl_device::FULL_BITRATE }
}

/// uiautomator dumps for tests, read the way the daemon reads a phone's ([`elements::Source::from_uiautomator`], then
/// [`Tree::of`]): at scale 1, so pixels are points
#[cfg(test)]
pub(crate) mod uia {
    use super::*;

    /// One `<node>`: its class (`Button` is `android.widget.Button`; a dotted name is used as it is), text, frame
    /// `(x, y, width, height)`, extra attributes (`clickable="true"`, `hint="…"`) and children
    pub(crate) fn node(
        class: &str,
        text: &str,
        (x, y, w, h): (i64, i64, i64, i64),
        attrs: &str,
        inner: &str,
    ) -> String {
        let class = if class.contains('.') { class.to_owned() } else { format!("android.widget.{class}") };
        let (right, bottom) = (x + w, y + h);
        format!(r#"<node class="{class}" text="{text}" bounds="[{x},{y}][{right},{bottom}]" {attrs}>{inner}</node>"#)
    }

    /// A window of `size` (an app's, `com.example`) holding `body`
    pub(crate) fn tree(size: (f64, f64), body: &str) -> Tree {
        let xml = format!(
            r#"<hierarchy rotation="0"><node class="android.widget.FrameLayout" package="com.example" text="" bounds="[0,0][{},{}]">{body}</node></hierarchy>"#,
            size.0, size.1
        );
        let (src, _) = elements::Source::from_uiautomator(&xml, 1.0);
        Tree::of(&src, elements::View { screen: ScreenSize { width: size.0, height: size.1 }, rotation: None })
    }
}

#[cfg(test)]
mod tests {
    /// With no tree to read, a foreground package named like a lock screen counts as one whatever its vendor or
    /// case: taps are refused there, as they are when the tree shows a keyguard
    #[test]
    fn a_lock_screen_named_package_in_front_refuses_taps_without_a_tree() {
        for package in [
            "com.android.systemui",
            "com.android.keyguard",
            "com.oem.systemui",
            "com.vendor.lockscreen",
            "com.android.SystemUI",
        ] {
            let signal = KeyguardSignal::from_foreground(package);
            assert!(matches!(signal, KeyguardSignal::Likely), "{package}");
            assert!(unknown_lock_policy(Feeds::Touch, signal).is_err(), "{package}");
        }
        let app = KeyguardSignal::from_foreground("com.example.game");
        assert!(matches!(app, KeyguardSignal::NoTree));
        assert!(unknown_lock_policy(Feeds::Touch, app).is_ok());
    }

    use super::input::*;
    use super::*;

    /// The screen before and after an action: tree against tree, without a tree picture against picture, with
    /// nothing to compare nothing is said
    #[test]
    fn screen_change_is_judged_by_tree_then_picture() {
        use super::observe::{Change, Seen, compare};
        let tree = |label: &str, y: i64| {
            uia::tree((430.0, 932.0), &uia::node("Button", label, (20, y, 100, 44), r#"clickable="true""#, ""))
        };
        let mut before = Seen::default();
        before.saw_tree(&tree("OK", 100));
        assert_eq!(compare(&before, Some(&tree("OK", 102)), None), Change::Same, "moved within the tolerance");
        assert_eq!(compare(&before, Some(&tree("OK", 300)), None), Change::Changed);
        assert_eq!(compare(&before, Some(&tree("Cancel", 100)), None), Change::Changed);
        // no tree after (a game, a map): the picture, if one was taken before
        assert_eq!(compare(&before, None, Some(&[0u8; 10])), Change::Unknown);
        let n = (imaging::THUMB_W * imaging::THUMB_H) as usize;
        let mut pic = Seen::default();
        pic.saw_thumb(vec![200; n]);
        assert_eq!(compare(&pic, None, Some(&vec![200; n])), Change::Same);
        // one small area changed (a switch flipped): the mean hardly moves, the tile does
        let mut flipped = vec![200u8; n];
        for y in 0..8 {
            for x in 0..8 {
                flipped[y * imaging::THUMB_W as usize + x] = 40;
            }
        }
        assert_eq!(compare(&pic, None, Some(&flipped)), Change::Changed);
        assert_eq!(compare(&Seen::default(), Some(&tree("OK", 100)), None), Change::Unknown);
        assert!(super::observe::change_text(Change::Unknown).is_empty());
    }

    /// A scroll search stops only on text that is exactly the same: looking for "App" with only "Apps & notifications"
    /// on screen goes on swiping
    #[test]
    fn a_scroll_search_stops_only_on_an_exact_match() {
        // a Settings list: rows of TextViews in a scrolling RecyclerView
        let row = |label: &str, y: i64| {
            uia::node(
                "LinearLayout",
                "",
                (20, y, 390, 52),
                r#"clickable="true""#,
                &uia::node("TextView", label, (40, y + 10, 300, 32), "", ""),
            )
        };
        let list = |rows: &str| {
            uia::tree(
                (430.0, 932.0),
                &uia::node(
                    "androidx.recyclerview.widget.RecyclerView",
                    "",
                    (0, 0, 430, 932),
                    r#"scrollable="true""#,
                    rows,
                ),
            )
        };
        let top = list(&row("Apps and notifications", 200));
        assert!(input::reachable(&top, "App", 0), "a row that contains it");
        assert!(!input::reachable_exact(&top, "App", 0), "but not the one asked for");
        let bottom = list(&(row("Battery", 300) + &row("App", 600)));
        assert!(input::reachable_exact(&bottom, "App", 0));
    }

    /// One swipe of a scroll search is vertical in the middle of the screen, the finger going up to look further
    /// down, over less than half the screen so two viewports overlap
    #[test]
    fn a_search_scroll_is_a_short_vertical_stroke_in_the_middle() {
        let (from, to) = input::search_stroke(375.0, 812.0, true);
        assert_eq!(from, (188.0, 552.0));
        assert_eq!(to, (188.0, 268.0));
        assert!(from.1 - to.1 < 812.0 / 2.0);
        assert_eq!(input::search_stroke(375.0, 812.0, false), (to, from));
    }

    /// The same action done again as it was, the screen still unchanged, is counted from the second time; another
    /// action, other arguments or a changed screen start again, and a time that can't be compared neither counts
    /// nor resets
    #[test]
    fn the_same_action_leaving_the_screen_unchanged_is_counted() {
        use super::observe::{Change, Repeats, repeat_text};
        use crate::protocol::Request;
        let tap = |x| Request::Tap { x, y: 640.0, count: 1 };
        let mut r = Repeats::default();
        let mut run = |req: &Request, c| {
            r.start(req);
            r.settled(c)
        };
        assert_eq!(run(&tap(232.0), Change::Same), 1);
        assert_eq!(run(&tap(232.0), Change::Same), 2);
        assert_eq!(run(&tap(232.0), Change::Unknown), 0);
        assert_eq!(run(&tap(232.0), Change::Same), 3);
        // another point is another action
        assert_eq!(run(&tap(100.0), Change::Same), 1);
        assert_eq!(run(&tap(100.0), Change::Changed), 0);
        assert_eq!(run(&tap(100.0), Change::Same), 1);
        // something else in between starts the count again
        assert_eq!(run(&Request::PressButton { button: "home".into() }, Change::Unknown), 0);
        assert_eq!(run(&tap(100.0), Change::Same), 1);
        // a settle without an action counts nothing
        assert_eq!(r.settled(Change::Same), 0);
        assert!(repeat_text(0).is_empty() && repeat_text(1).is_empty());
        assert!(repeat_text(3).contains('3'));
    }

    /// A screen seen too long ago isn't compared with; once taken it is gone
    #[test]
    fn seen_screens_are_taken_once() {
        use super::observe::Seen;
        let mut s = Seen::default();
        assert!(s.take_fresh().is_none());
        s.saw_thumb(vec![1]);
        assert!(s.take_fresh().is_some());
        assert!(s.take_fresh().is_none());
    }

    #[test]
    fn no_match_with_filter_names_the_filter() {
        actl_l10n::with_lang(actl_l10n::Lang::En, || {
            assert_eq!(no_elements_text("", 0), "No elements with text found");
            assert_eq!(no_elements_text("General", 0), "No elements with text found");
            let t = no_elements_text("General", 12);
            assert!(t.contains("\"General\"") && t.contains("12 other"), "{t}");
        });
    }

    #[test]
    fn input_readback_requires_new_evidence_in_the_same_field() {
        assert!(newly_typed("", "130 1234 5678", "13012345678"));
        assert!(!newly_typed("", "helloworld", "hello world"));
        assert!(!newly_typed("", "hello", "hello "));
        assert!(newly_typed("", "hello world", "hello world"));
        assert!(!newly_typed("1", "11", "11"));
        assert!(newly_typed("ab", "a测b", "测"));
        assert!(newly_typed("abc", "abcabc", "abc"));
        assert!(!newly_typed("abc", "abc", "abc"));
        assert!(!newly_typed("", "故宫博", "故宫博物院"));
    }

    #[test]
    fn input_repair_requires_a_stable_new_prefix() {
        assert_eq!(missing_suffix("abc", "abc故宫", "abc故宫", "故宫博物院"), Some("博物院"));
        assert_eq!(missing_suffix("abc故宫", "abc故宫", "abc故宫", "故宫博物院"), None);
        assert_eq!(missing_suffix("", "故", "故宫", "故宫博物院"), None);
        assert_eq!(missing_suffix("abc", "def故宫", "def故宫", "故宫博物院"), None);
        for text in ["hi\n", "hi\t", "hi ", "hi\nmore"] {
            assert_eq!(missing_suffix("", "hi", "hi", text), None);
        }
        assert_eq!(missing_suffix("", "138 0013 8", "13800138", "13800138000"), Some("000"));
        assert_eq!(missing_suffix("138 00", "138 0013 8", "13800138", "138000"), Some("000"));
        assert_eq!(missing_suffix("", "138 00", "138001", "13800138"), None);
    }

    /// Points become whole pixels by the display's density, and scrcpy is told the pixel size they refer to
    #[test]
    fn points_are_scaled_to_pixels() {
        let px = Px { scale: 2.625, screen: (1080, 2400) };
        assert_eq!(px.point((100.0, 200.0)), (263.0, 525.0));
        assert_eq!(px.point((0.0, 0.0)), (0.0, 0.0));
    }

    /// A command that can't have left this machine is safe to retry; one given to the phone isn't known to be
    #[test]
    fn an_adb_failure_says_whether_the_action_can_have_arrived() {
        let tap = crate::protocol::Request::Tap { x: 0., y: 0., count: 1 };
        for (e, delivery) in [
            (DeviceError::NotConnected, Delivery::NotSent),
            (DeviceError::Unauthorized, Delivery::NotSent),
            (DeviceError::AdbUnavailable("x".into()), Delivery::NotSent),
            (DeviceError::Shell { code: 1, output: "x".into() }, Delivery::Unknown),
            (DeviceError::Adb("closed".into()), Delivery::Unknown),
        ] {
            assert_eq!(shell_error(e).response().delivery(&tap), delivery);
        }
    }

    /// Every file under `dir` (names and contents), for looking for a secret in
    fn everything_under(dir: &std::path::Path) -> String {
        let mut out = String::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                out.push_str(&p.to_string_lossy());
                out.push('\n');
                if p.is_dir() {
                    stack.push(p);
                } else if let Ok(bytes) = std::fs::read(&p) {
                    out.push_str(&String::from_utf8_lossy(&bytes));
                    out.push('\n');
                }
            }
        }
        out
    }

    /// `dumpsys` of a phone that is awake and locked with a PIN
    const LOCKED_DUMP: &str = "  mWakefulness=Awake\n__actl_sep__\n    KeyguardServiceDelegate\n      showing=true\n      \
                               secure=true\n      KeyguardStateMonitor\n        mIsShowing=true\n        mSimSecure=false\n";

    /// The lock screen passcode typed through a phone whose `input text` fails, the command echoed in its output and
    /// in the adb server's refusal: the passcode is in neither the answer, nor the disabled record, nor the event log,
    /// nor any other file the daemon wrote
    #[tokio::test]
    async fn the_passcode_never_leaves_a_failed_unlock() {
        use actl_device::adb::fake::{self, Reply};
        // a space too: `input text` gets it as `%s`
        const SECRET: &str = "4829 13qz";
        const TYPED: &str = "4829%s13qz";
        for refuse in [false, true] {
            let (d, dir) =
                crate::core::tests::test_daemon(if refuse { "unlock-leak-fail" } else { "unlock-leak-exit" });
            const SERIAL: &str = "LEAKTEST01";
            d.cfg.write_passcode(SERIAL, SECRET).unwrap();
            let f = fake::start(move |req| match req {
                r if r.ends_with(":features") => Reply::Message("shell_v2,cmd".into()),
                r if r.contains("dumpsys power") => fake::shell(LOCKED_DUMP, 0),
                r if r.contains("input text") && refuse => Reply::Fail(format!("closed: {r}")),
                r if r.contains("input text") => Reply::Shell {
                    out: format!("Error: Unknown command: {r}\nusage: input text <string> {TYPED}\n"),
                    err: format!("java.lang.IllegalArgumentException: {TYPED}\n"),
                    code: 255,
                },
                _ => fake::shell("", 0),
            })
            .await;
            let mut g = d.inner.lock().await;
            g.state = DeviceState::Ready;
            g.device = Some(Device { serial: SERIAL.into() });
            let r = actl_device::adb::with_server(f.addr, d.ensure_unlocked(&mut g)).await;
            let e = r.unwrap_err();
            let typed = f.requests().iter().filter(|q| q.contains("input text")).count();
            assert_eq!(typed, 1, "typed once: {:?}", f.requests());
            let response = format!("{:?}", e.response());
            let record = std::fs::read_to_string(d.cfg.unlock_disabled().dir().join(SERIAL)).unwrap();
            let log = std::fs::read_to_string(d.cfg.logs().join("daemon.log")).unwrap_or_default();
            assert!(log.contains("unlock") || log.contains("解锁") || log.contains("Notification"), "{log}");
            std::fs::remove_file(d.cfg.passcode_file_for(SERIAL)).unwrap();
            let files = everything_under(&dir);
            for needle in [SECRET, TYPED, "4829", "13qz"] {
                assert!(!response.contains(needle), "{needle:?} in the response: {response}");
                assert!(!record.contains(needle), "{needle:?} in the record: {record}");
                assert!(!log.contains(needle), "{needle:?} in the event log: {log}");
                assert!(!files.contains(needle), "{needle:?} written: {files}");
            }
            assert!(d.unlock_cfg(Some(SERIAL)).disabled_by_failure(), "never typed a second time");
            drop(g);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The policy on a phone whose lock state can't be read, every case: text and Enter only once the screen shows an
    /// app, taps and swipes unless it looks like the lock screen, the rest always
    #[test]
    fn the_unknown_lock_policy_guards_what_could_feed_a_keyguard() {
        use KeyguardSignal::*;
        for signal in [Likely, Unlikely, Unknown] {
            assert!(unknown_lock_policy(Feeds::Nothing, signal).is_ok(), "{signal:?}");
        }
        assert!(unknown_lock_policy(Feeds::Text, Unlikely).is_ok());
        assert!(unknown_lock_policy(Feeds::Text, Unknown).is_err(), "a tree that shows no app: no text");
        assert!(unknown_lock_policy(Feeds::Text, NoTree).is_err(), "no tree: no text");
        assert!(unknown_lock_policy(Feeds::Text, Likely).is_err());
        assert!(unknown_lock_policy(Feeds::Touch, Unlikely).is_ok());
        assert!(unknown_lock_policy(Feeds::Touch, Unknown).is_err(), "a readable tree that shows no app: no taps");
        assert!(unknown_lock_policy(Feeds::Touch, NoTree).is_ok(), "nothing to judge (games, video): taps go ahead");
        assert!(unknown_lock_policy(Feeds::Touch, Likely).is_err());
        for lang in [actl_l10n::Lang::Zh, actl_l10n::Lang::En] {
            actl_l10n::with_lang(lang, || {
                for (feeds, signal) in [
                    (Feeds::Text, Unknown),
                    (Feeds::Text, NoTree),
                    (Feeds::Text, Likely),
                    (Feeds::Touch, Unknown),
                    (Feeds::Touch, Likely),
                ] {
                    let m = unknown_lock_policy(feeds, signal).unwrap_err();
                    assert!(m.contains("dumpsys"), "names the limitation: {m}");
                    assert!(
                        m.contains("unlock it by hand")
                            || m.contains("Unlock the phone by hand")
                            || m.contains("手动解锁"),
                        "{m}"
                    );
                }
            });
        }
        // the app in front proves nothing without a tree; SystemUI in front is the lock screen's
        assert_eq!(KeyguardSignal::from_foreground("com.example"), NoTree);
        assert_eq!(KeyguardSignal::from_foreground(""), NoTree);
        assert_eq!(KeyguardSignal::from_foreground("com.android.systemui"), Likely);
    }

    /// The reviewer's mixed tree through the pure functions: a SystemUI keypad key with an unknown id next to the
    /// launcher is no app, so neither text, Enter nor a tap may go
    #[test]
    fn a_mixed_tree_with_a_system_ui_keypad_refuses_text_and_taps() {
        let (src, _) = elements::Source::from_uiautomator(ODD_MIXED_XML, 2.625);
        for (typing, feeds) in [(true, Feeds::Text), (false, Feeds::Touch)] {
            for fg in ["com.miui.home", ""] {
                let signal = KeyguardSignal::from_look(elements::keyguard_look(&src, fg, typing));
                assert_ne!(signal, KeyguardSignal::Unlikely, "{fg}");
                assert!(unknown_lock_policy(feeds, signal).is_err(), "{feeds:?} {fg}");
            }
        }
    }

    /// What the odd phone's screen holds ([`odd_phone`])
    #[derive(Clone, Copy, Debug)]
    enum OddScreen {
        /// SystemUI's PIN bouncer
        Keyguard,
        /// An app with a focused text field
        App,
        /// The same app with the status bar, the navigation bar and the keyboard up
        AppWithBars,
        /// A screen that never goes idle: no tree
        NoTree,
        /// The reviewer's case: a SystemUI keypad key with an unknown id next to the launcher (in front)
        Mixed,
        /// An OEM keyguard in SystemUI whose ids aren't known, nothing else
        OemKeyguard,
        /// A keyguard of a vendor package no list knows, focused PIN field, over the app named in front
        VendorKeyguard,
        /// The app in front, but the focused field is another package's
        OtherField,
        /// The app's dump with a node left open: a read cut short
        Incomplete,
    }

    /// The app's field, unfocused
    fn odd_app_unfocused() -> String {
        ODD_APP_XML.replace(r#"focusable="true" focused="true""#, r#"focusable="true" focused="false""#)
    }

    impl OddScreen {
        fn xml(self) -> String {
            let over = |base: &str, top: &str| base.replace("</hierarchy>", &format!("{top}</hierarchy>"));
            match self {
                Self::Keyguard => ODD_KEYGUARD_XML.into(),
                Self::App => ODD_APP_XML.into(),
                Self::AppWithBars => over(ODD_APP_XML, ODD_BARS_XML),
                Self::NoTree => "ERROR: could not get idle state.\n".into(),
                Self::Mixed => ODD_MIXED_XML.into(),
                Self::OemKeyguard => ODD_OEM_KEYGUARD_XML.into(),
                Self::VendorKeyguard => over(&odd_app_unfocused(), ODD_VENDOR_XML),
                Self::OtherField => {
                    over(&odd_app_unfocused(), &ODD_VENDOR_XML.replace("com.vendor.guard", "com.other.overlay"))
                }
                // whole as a dump, but the window's node is never closed
                Self::Incomplete => ODD_APP_XML.replace("</node></hierarchy>", "</hierarchy>"),
            }
        }

        /// What `dumpsys activity` says is resumed
        fn resumed(self) -> &'static str {
            match self {
                Self::Keyguard | Self::OemKeyguard => "__actl_sep__\n  mCurrentFocus=Window{1 u0 NotificationShade}\n",
                Self::Mixed => "  ResumedActivity: ActivityRecord{1 u0 com.miui.home/.Launcher t1}\n__actl_sep__\n",
                _ => "  ResumedActivity: ActivityRecord{1 u0 com.example/.Main t9}\n__actl_sep__\n",
            }
        }
    }

    const ODD_KEYGUARD_XML: &str = r#"<hierarchy rotation="0"><node class="android.widget.FrameLayout" package="com.android.systemui" text="" bounds="[0,0][1080,2400]"><node class="android.widget.FrameLayout" resource-id="com.android.systemui:id/keyguard_pin_view" package="com.android.systemui" text="" bounds="[0,1200][1080,2400]"><node class="android.widget.Button" resource-id="com.android.systemui:id/key1" package="com.android.systemui" text="1" clickable="true" bounds="[100,1300][300,1500]"/></node></node></hierarchy>"#;
    const ODD_APP_XML: &str = r#"<hierarchy rotation="0"><node class="android.widget.FrameLayout" package="com.example" text="" bounds="[0,0][1080,2400]"><node class="android.widget.EditText" resource-id="com.example:id/q" package="com.example" text="" focusable="true" focused="true" clickable="true" bounds="[40,200][1040,320]"/><node class="android.widget.Button" package="com.example" text="Go" clickable="true" bounds="[40,400][400,520]"/></node></hierarchy>"#;
    /// The status bar, the navigation bar and the keyboard, as they sit over an app
    const ODD_BARS_XML: &str = r#"<node class="android.widget.FrameLayout" package="com.android.systemui" bounds="[0,0][1080,96]"><node class="android.widget.FrameLayout" resource-id="com.android.systemui:id/status_bar_container" package="com.android.systemui" bounds="[0,0][1080,96]"><node class="android.widget.TextView" text="12:30" resource-id="com.android.systemui:id/clock" package="com.android.systemui" bounds="[40,10][200,86]"/></node></node><node class="android.widget.FrameLayout" resource-id="com.android.systemui:id/navigation_bar_frame" package="com.android.systemui" bounds="[0,2280][1080,2400]"><node class="android.widget.ImageView" content-desc="Back" clickable="true" package="com.android.systemui" bounds="[100,2280][300,2400]"/></node><node class="android.widget.FrameLayout" package="com.google.android.inputmethod.latin" bounds="[0,1500][1080,2280]"><node class="android.view.View" content-desc="q" package="com.google.android.inputmethod.latin" bounds="[0,1600][108,1750]"/></node>"#;
    /// The reviewer's case: a SystemUI keypad key with an id no list knows, next to the launcher
    const ODD_MIXED_XML: &str = r#"<hierarchy rotation="0"><node class="android.widget.FrameLayout" package="com.miui.home" text="" bounds="[0,0][1080,2400]"><node class="android.widget.TextView" text="Clock" package="com.miui.home" clickable="true" bounds="[0,100][300,300]"/></node><node class="android.widget.FrameLayout" package="com.android.systemui" text="" bounds="[0,0][1080,2400]"><node class="android.widget.Button" resource-id="com.android.systemui:id/oem_pad_1" package="com.android.systemui" text="1" clickable="true" bounds="[100,1300][300,1500]"/></node></hierarchy>"#;
    const ODD_OEM_KEYGUARD_XML: &str = r#"<hierarchy rotation="0"><node class="android.widget.FrameLayout" package="com.android.systemui" text="" bounds="[0,0][1080,2400]"><node class="android.widget.Button" resource-id="com.android.systemui:id/oem_pad_1" package="com.android.systemui" text="1" clickable="true" bounds="[100,1300][300,1500]"/><node class="android.widget.Button" resource-id="com.android.systemui:id/oem_pad_2" package="com.android.systemui" text="2" clickable="true" bounds="[400,1300][600,1500]"/></node></hierarchy>"#;
    /// A vendor keyguard window with its focused PIN field
    const ODD_VENDOR_XML: &str = r#"<node class="android.widget.FrameLayout" package="com.vendor.guard" text="" bounds="[0,0][1080,2400]"><node class="android.widget.EditText" resource-id="com.vendor.guard:id/code" package="com.vendor.guard" text="" password="true" focusable="true" focused="true" bounds="[40,800][1040,900]"/></node>"#;

    /// A phone whose `dumpsys window policy` is in a format the lock reader doesn't know (`dumpsys power` is fine),
    /// showing `screen`. `asleep`: `dumpsys power` says the screen is off; set by the power key when `power_turns_off`
    fn odd_phone(
        screen: OddScreen,
        wakefulness: &'static str,
        asleep: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> impl Fn(&str) -> actl_device::adb::fake::Reply + Send + Sync + 'static {
        use actl_device::adb::fake::{self, Reply};
        use std::sync::atomic::Ordering;
        move |req| match req {
            r if r.ends_with(":features") => Reply::Message("shell_v2,cmd".into()),
            r if r.contains("wm size") => fake::shell(
                "Physical size: 1080x2400\nPhysical density: 420\n__actl_sep__\nmCurrentRotation=ROTATION_0\n__actl_sep__\n",
                0,
            ),
            r if r.contains("dumpsys power") => {
                let w = if asleep.load(Ordering::SeqCst) { "Asleep" } else { wakefulness };
                let policy = if r.contains("dumpsys window policy") {
                    "__actl_sep__\nWINDOW MANAGER POLICY STATE\n    mVendorKeyguardState=BOUNCER\n"
                } else {
                    ""
                };
                fake::shell(&format!("  mWakefulness={w}\n{policy}"), 0)
            }
            r if r.contains("ResumedActivity") => fake::shell(screen.resumed(), 0),
            r if r.contains("uiautomator dump") => Reply::Raw(screen.xml().into()),
            r if r.contains("input keyevent 26") => {
                asleep.store(true, Ordering::SeqCst);
                fake::shell("", 0)
            }
            _ => fake::shell("", 0),
        }
    }

    /// What the fake phone was sent that acts on it: `input …` and key events
    fn inputs(f: &actl_device::adb::fake::Fake) -> Vec<String> {
        f.requests().into_iter().filter(|r| r.contains(":input ")).collect()
    }

    /// A ready daemon on the odd phone; the event log's lines about the unreadable lock state
    async fn odd_daemon(tag: &str) -> (std::sync::Arc<Daemon>, std::path::PathBuf) {
        let (d, dir) = crate::core::tests::test_daemon(tag);
        std::fs::create_dir_all(d.cfg.logs()).unwrap();
        {
            let mut g = d.inner.lock().await;
            g.state = DeviceState::Ready;
            g.device = Some(Device { serial: "ODD0001".into() });
        }
        (d, dir)
    }

    fn unreadable_lines(d: &Daemon) -> usize {
        let log = std::fs::read_to_string(d.cfg.logs().join("daemon.log")).unwrap_or_default();
        log.lines()
            .filter(|l| l.contains("dumpsys format isn't recognised") || l.contains("dumpsys 格式不认识"))
            .count()
    }

    /// A phone whose lock format isn't known is still Ready in status: foreground and screen size are reported, the
    /// lock is unknown (in both languages) and the event log says so once per connection, not per call
    #[tokio::test]
    async fn status_on_a_phone_with_an_unreadable_lock_state_reports_everything_else() {
        use actl_device::adb::fake;
        let (d, dir) = odd_daemon("odd-status").await;
        let f = fake::start(odd_phone(OddScreen::App, "Awake", Default::default())).await;
        let mut g = d.inner.lock().await;
        for (lang, want) in [
            (actl_l10n::Lang::En, "lock state unknown (this phone's dumpsys format isn't recognised)"),
            (actl_l10n::Lang::Zh, "锁屏状态未知(这台手机的 dumpsys 格式不认识)"),
        ] {
            let (text, data) = actl_device::adb::with_server(f.addr, actl_l10n::scope(lang, d.status(&mut g))).await;
            assert!(data.ready, "{text}");
            assert_eq!(data.locked, None);
            assert_eq!(data.foreground.as_deref(), Some("com.example"));
            assert!(data.width.is_some() && data.height.is_some(), "{text}");
            assert!(text.contains(want), "{text}");
        }
        assert_eq!(unreadable_lines(&d), 1, "one line for the connection");
        // a new connection says it again
        d.forget_device(&mut g).await;
        g.state = DeviceState::Ready;
        g.device = Some(Device { serial: "ODD0001".into() });
        actl_device::adb::with_server(f.addr, d.status(&mut g)).await;
        assert_eq!(unreadable_lines(&d), 2);
        drop(g);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Text and Enter are refused on the lock screen and when nothing tells; taps only on the lock screen; nothing is
    /// sent when refused, and an app's screen lets everything through
    #[tokio::test]
    async fn an_unknown_lock_state_refuses_what_could_feed_a_keyguard() {
        use OddScreen::*;
        use actl_device::adb::fake;
        for (screen, text_ok, tap_ok) in [
            (Keyguard, false, false),
            (NoTree, false, true),
            (App, true, true),
            (AppWithBars, true, true),
            (Mixed, false, false),
            (OemKeyguard, false, false),
            (VendorKeyguard, false, false),
            (OtherField, false, false),
            (Incomplete, false, false),
        ] {
            let (d, dir) = odd_daemon("odd-policy").await;
            let f = fake::start(odd_phone(screen, "Awake", Default::default())).await;
            let mut g = d.inner.lock().await;
            actl_device::adb::with_server(f.addr, async {
                let text = d.ensure_unlocked_for(&mut g, Feeds::Text).await;
                assert_eq!(text.is_ok(), text_ok, "text on {screen:?}: {:?}", text.err().map(|e| e.to_string()));
                let tap = d.ensure_unlocked_for(&mut g, Feeds::Touch).await;
                assert_eq!(tap.is_ok(), tap_ok, "tap on {screen:?}: {:?}", tap.err().map(|e| e.to_string()));
                assert!(d.ensure_unlocked(&mut g).await.is_ok(), "looking is never refused");
                // the tools themselves: refused before anything reaches the phone
                if !text_ok {
                    let mut outcome = Default::default();
                    let e = d.type_text(&mut g, "1234", true, None, &mut outcome).await.unwrap_err();
                    let r = e.response();
                    let tap = crate::protocol::Request::TypeText { text: "1234".into(), submit: true };
                    assert_eq!(r.delivery(&tap), Delivery::NotSent, "{r:?}");
                    assert!(d.replace_text(&mut g, "1234", true, None, &mut outcome).await.is_err());
                    assert!(d.press_button(&mut g, "enter", false).await.is_err());
                }
                if !tap_ok {
                    assert!(d.tap(&mut g, 100., 300., 1, None).await.is_err());
                    let stroke = Stroke { from: (100., 300.), to: (300., 300.), seconds: 0.3, hold: 0. };
                    assert!(d.swipe(&mut g, stroke, None, false).await.is_err());
                    assert!(d.tap_sequence(&mut g, &[(100., 300.), (200., 300.)]).await.is_err());
                }
                if !text_ok || !tap_ok {
                    assert!(inputs(&f).is_empty(), "nothing sent: {:?}", inputs(&f));
                }
                if tap_ok {
                    d.tap(&mut g, 100., 300., 1, None).await.unwrap();
                    assert!(inputs(&f).iter().any(|r| r.contains("input tap")), "{:?}", inputs(&f));
                }
                // Home and Back stay usable to get away from whatever is up
                d.press_button(&mut g, "home", false).await.unwrap();
            })
            .await;
            assert_eq!(unreadable_lines(&d), 1);
            drop(g);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The power button on a phone whose keyguard state can't be read: pressed when `dumpsys power` says the screen
    /// is on (and confirmed off), left alone when it is off, and not pressed at all when that can't be told either
    #[tokio::test]
    async fn the_lock_button_goes_by_the_screen_alone() {
        use actl_device::adb::fake;
        let (d, dir) = odd_daemon("odd-lock").await;
        let asleep = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let f = fake::start(odd_phone(OddScreen::App, "Awake", asleep.clone())).await;
        let mut g = d.inner.lock().await;
        actl_l10n::scope(
            actl_l10n::Lang::En,
            actl_device::adb::with_server(f.addr, async {
                let (t, _) = d.press_button(&mut g, "lock", false).await.unwrap();
                assert_eq!(t, "Screen off (locked)");
                assert_eq!(inputs(&f).iter().filter(|r| r.contains("keyevent 26")).count(), 1);
                // off now: not pressed again (it would turn the screen on)
                let (t, _) = d.press_button(&mut g, "lock", false).await.unwrap();
                assert!(t.contains("already off"), "{t}");
                assert_eq!(inputs(&f).iter().filter(|r| r.contains("keyevent 26")).count(), 1);
            }),
        )
        .await;
        // a wakefulness this doesn't know: nothing pressed, and said why
        let g2 = fake::start(odd_phone(OddScreen::App, "Napping", Default::default())).await;
        let e = actl_l10n::scope(
            actl_l10n::Lang::En,
            actl_device::adb::with_server(g2.addr, d.press_button(&mut g, "lock", false)),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(e.contains("power key wasn't pressed") && e.contains("dumpsys"), "{e}");
        assert!(inputs(&g2).is_empty(), "{:?}", inputs(&g2));
        drop(g);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A read-only viewer's element read (`keep_locked`) goes ahead when the lock state can't be read; on a readable
    /// locked phone it is refused as before
    #[tokio::test]
    async fn a_read_only_look_works_without_a_readable_lock_state() {
        use actl_device::adb::fake;
        let (d, dir) = odd_daemon("odd-look").await;
        let f = fake::start(odd_phone(OddScreen::App, "Awake", Default::default())).await;
        let mut g = d.inner.lock().await;
        let (text, _) =
            actl_device::adb::with_server(f.addr, d.list_elements(&mut g, "", 50, Duration::ZERO, true, false))
                .await
                .unwrap();
        assert!(text.contains("Go"), "{text}");
        assert!(inputs(&f).is_empty());
        let locked = fake::start(|req| match req {
            r if r.ends_with(":features") => fake::Reply::Message("shell_v2,cmd".into()),
            r if r.contains("dumpsys power") => fake::shell(LOCKED_DUMP, 0),
            _ => fake::shell("", 0),
        })
        .await;
        let r =
            actl_device::adb::with_server(locked.addr, d.list_elements(&mut g, "", 50, Duration::ZERO, true, false))
                .await;
        assert!(r.is_err());
        drop(g);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Waiting for a text to disappear on a phone whose lock state can't be read: an app's screen without it is the
    /// text gone; the lock screen is reported as locked, not as the text having gone
    #[tokio::test]
    async fn a_disappearance_is_confirmed_by_the_tree_without_a_lock_state() {
        use actl_device::adb::fake;
        let sel = crate::protocol::ElementSelector::default();
        for (screen, gone) in [(OddScreen::App, true), (OddScreen::Keyguard, false)] {
            let (d, dir) = odd_daemon("odd-wait").await;
            let f = fake::start(odd_phone(screen, "Awake", Default::default())).await;
            let mut g = d.inner.lock().await;
            let mut go_on = || true;
            let r = actl_l10n::scope(
                actl_l10n::Lang::En,
                actl_device::adb::with_server(
                    f.addr,
                    d.wait_for(&mut g, "Loading", &sel, Duration::from_secs(2), true, &mut go_on),
                ),
            )
            .await;
            match (gone, r) {
                (true, Ok(_)) => {}
                (false, Err(e)) => assert!(e.to_string().contains("locked while waiting"), "{e}"),
                (_, other) => panic!("{other:?}"),
            }
            drop(g);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Before the device is ready an action says what it waits for and sends nothing
    #[tokio::test]
    async fn nothing_is_sent_before_the_device_is_ready() {
        let (d, dir) = crate::core::tests::test_daemon("tools-not-ready");
        let mut g = d.inner.lock().await;
        let tap = crate::protocol::Request::Tap { x: 20., y: 50., count: 1 };
        let r = d.tap(&mut g, 20., 50., 1, None).await.unwrap_err().response();
        assert_eq!(r.delivery(&tap), Delivery::NotSent);
        // the page's finger: the whole gesture may be sent once the device is back
        match d.touch(&mut g, TouchPhase::Down, 20., 50., None).await {
            Err(Response::Error { retry_as_gesture: true, .. }) => {}
            other => panic!("{other:?}"),
        }
        assert!(!g.dev.touch_down);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
