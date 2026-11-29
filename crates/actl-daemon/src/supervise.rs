//! The supervision round: every [`crate::core::TICK`] (and at once when adb reports a change) it lists the devices,
//! decides which one this instance controls, and moves that device's state on: authorised, display readable,
//! scrcpy-server at hand. It also closes an idle scrcpy session.

use std::sync::Arc;
use std::time::{Duration, Instant};

use actl_device::{ConnState, Device, UsbDevice};

use crate::claim::Round;
use crate::core::{Daemon, Inner, JarWait};
use crate::machine::DeviceState;
use crate::notify::Event;

/// A jar not allowed to be downloaded is looked for in the shared cache this often (another instance may fetch it)
const JAR_RECHECK: Duration = Duration::from_secs(60);

/// A scrcpy session nobody used or watched for this long is closed: it keeps a process running on the phone and,
/// with video, the encoder busy. Opening it again takes about half a second
pub(crate) const SESSION_IDLE: Duration = Duration::from_secs(60);
/// After this many rounds in a row without a device list, the device counts as offline
const LIST_ERRORS_OFFLINE: u32 = 3;
/// How long after an action the display isn't read again in the background: someone tapping or swiping may well go
/// on, and the read would be in front of their next gesture
const ACTION_QUIET: Duration = Duration::from_secs(3);
/// After this many failed background reads of a ready device's display in a row, it is prepared again
const ALIVE_MISSES: u32 = 2;
/// The key of the "accept the USB debugging prompt" notification ([`crate::notify::Dedup`])
const TRUST_KEY: &str = "trust";
/// The key of the "device offline" notification
const OFFLINE_KEY: &str = "offline";

/// `work`, then a supervision round right away ([`Daemon::wake`])
async fn then_wake<T>(wake: Arc<tokio::sync::Notify>, work: impl std::future::Future<Output = T>) -> T {
    let r = work.await;
    wake.notify_one();
    r
}

impl Daemon {
    /// One round. Skipped while a request uses the device (a round doesn't queue; the next one comes). Returns
    /// whether it ran (it didn't when the device lock was taken: a round that was woken then comes again, see the
    /// main loop in `lib.rs`)
    pub async fn tick(self: Arc<Self>) -> bool {
        let Ok(_lease) = crate::maintenance::shared() else {
            self.heartbeat.beat();
            return true;
        };
        let Ok(mut g) = self.inner.try_lock() else { return false };
        let g = &mut *g;

        self.close_idle_session(g).await;
        self.take_prepared(g).await;

        let devices = match actl_device::list_devices().await {
            Ok(d) => {
                g.list_errors = 0;
                d
            }
            Err(e) => {
                // one hiccup of the adb server would tear the whole session down: only several rounds in a row count
                g.list_errors += 1;
                tracing::debug!(
                    "{}",
                    actl_l10n::log_trf!(
                        "列设备失败（第 {} 次）：{e}",
                        "Listing devices failed (attempt {}): {e}",
                        g.list_errors
                    )
                );
                if g.list_errors < LIST_ERRORS_OFFLINE {
                    self.publish(g);
                    return true;
                }
                Vec::new()
            }
        };
        self.note_connected(g, devices).await;
        // a device is switched to by `select` alone ([`Daemon::switch_to`]): not while it is under way
        if self.gate.check_open().is_ok() {
            match self.round_target(g).await {
                Round::Offline => {
                    self.offline(g).await;
                    self.offline_lease(g);
                }
                Round::Held => {}
                Round::Device(d) => {
                    self.online(g, &d).await;
                    self.describe_lease(g);
                }
            }
        }
        Self::log_housekeeping(g);
        self.publish(g);
        true
    }

    /// Closes the scrcpy session when it died, or when nobody used or watched it for [`SESSION_IDLE`]
    async fn close_idle_session(&self, g: &mut Inner) {
        let Some(s) = g.session.as_ref() else { return };
        let dead = !s.alive();
        let idle = g.screen_viewers == 0 && g.session_used.is_none_or(|t| t.elapsed() >= SESSION_IDLE);
        if !dead && !idle {
            return;
        }
        crate::tools::close_session(g).await;
        if dead {
            tracing::info!(
                "{}",
                actl_l10n::log_tr!("scrcpy 会话已断开，已清理", "The scrcpy session ended; cleaned up")
            );
        } else {
            tracing::info!("{}", actl_l10n::log_tr!("scrcpy 会话空闲，已关闭", "scrcpy session idle, closed it"));
        }
    }

    /// Takes the result of fetching scrcpy-server in the background, once it is there
    async fn take_prepared(&self, g: &mut Inner) {
        if !g.preparing.as_ref().is_some_and(|h| h.is_finished()) {
            return;
        }
        let Some(h) = g.preparing.take() else { return };
        match h.await {
            Ok(Ok(actl_device::ServerJar::Ready(jar))) => {
                self.log.log(&actl_l10n::log_trf!(
                    "scrcpy-server 已就绪：{}",
                    "scrcpy-server is ready: {}",
                    jar.path().display()
                ));
                g.jar = Some(jar);
                g.jar_wait = JarWait::Pending;
                g.session_failed = None;
            }
            Ok(Ok(actl_device::ServerJar::Off)) => self.jar_withheld(g, JarWait::Off),
            // looked for again now and then, quietly: another instance may fetch it into the shared directory. Its
            // own timer, not the back-off of failures (which also paces reading the display)
            Ok(Ok(actl_device::ServerJar::NotAllowed)) => {
                self.jar_withheld(g, JarWait::NotAllowed);
                g.jar_checked = Some(Instant::now());
            }
            Ok(Err(e)) => {
                // the device works without it (docs/dev/android-port.md): said once per failure, tried again with
                // the usual back-off
                self.log.log(&actl_l10n::log_trf!(
                    "拿不到 scrcpy-server（实时画面、实时触摸、非 ASCII 输入、App 名称暂不可用），稍后重试：{e}",
                    "Couldn't get scrcpy-server (live video, the live finger, non-ASCII typing and app names are unavailable for now), retrying later: {e}"
                ));
                g.jar_wait = JarWait::Failed(actl_l10n::in_own_lang(|| e.to_string()));
                g.backoff.failed(Instant::now());
            }
            Err(e) => tracing::warn!("preparing scrcpy-server ended abnormally: {e}"),
        }
    }

    /// scrcpy-server isn't to be had by choice (declined, or downloading not allowed): said once in the event log,
    /// not again while it stays so
    fn jar_withheld(&self, g: &mut Inner, why: JarWait) {
        if g.jar_wait == why {
            return;
        }
        let line = match why {
            JarWait::Off => actl_l10n::log_tr!(
                "scrcpy-server 已关闭（ACTL_SCRCPY_SERVER=off）：实时画面、中文等非 ASCII 输入和 App 名称不可用；要用就运行 android-control setup --reconfigure",
                "scrcpy-server is turned off (ACTL_SCRCPY_SERVER=off): live video, non-ASCII typing and app names are unavailable; to use it, run android-control setup --reconfigure"
            ),
            _ => actl_l10n::log_tr!(
                "实时画面、中文等非 ASCII 输入和 App 名称需要 scrcpy-server，还没允许下载：运行 android-control setup --reconfigure，或设 ACTL_SCRCPY_SERVER=auto",
                "Live video, non-ASCII typing and app names need scrcpy-server, which isn't allowed to be downloaded yet: run android-control setup --reconfigure, or set ACTL_SCRCPY_SERVER=auto"
            ),
        };
        self.log.log(line);
        g.jar_wait = why;
    }

    /// Gets scrcpy-server in the background, as `ACTL_SCRCPY_SERVER` allows ([`actl_device::ServerSource`]: a
    /// download only with `auto`), unless it is at hand, being fetched, declined, or failed a moment ago
    fn prepare_later(&self, g: &mut Inner) {
        if g.jar.is_some() || g.preparing.is_some() || !g.backoff.ready(Instant::now()) {
            return;
        }
        if g.jar_wait == JarWait::NotAllowed && g.jar_checked.is_some_and(|t| t.elapsed() < JAR_RECHECK) {
            return;
        }
        let source =
            actl_device::ServerSource::parse(crate::protocol::env::get(crate::protocol::env::SCRCPY_SERVER).as_deref());
        if source == actl_device::ServerSource::Off {
            return self.jar_withheld(g, JarWait::Off);
        }
        let dir = self.cfg.scrcpy_dir();
        let wake = self.wake.clone();
        g.preparing = Some(tokio::task::spawn_local(then_wake(wake, async move {
            actl_device::ensure_scrcpy_server(&dir, &source).await
        })));
    }

    async fn offline(&self, g: &mut Inner) {
        let now = Instant::now();
        if g.device.take().is_some() {
            self.log.log(actl_l10n::log_tr!("手机离线", "Phone offline"));
            g.offline_target = Some(actl_l10n::in_own_lang(|| crate::notify::Target::of(g.info.as_ref())));
            // its name, model and version: kept, the status and hints would speak of it as still being controlled
            g.info = None;
            self.forget_device(g).await;
            g.offline_since = Some(now);
        }
        self.set_state(g, DeviceState::Absent);
        let since = *g.offline_since.get_or_insert(now);
        let alert = self.cfg.offline_alert;
        if !alert.is_zero() && now.duration_since(since) >= alert {
            self.notify(g, Event::DeviceOffline { minutes: alert.as_secs() / 60 });
        }
    }

    pub(crate) async fn online(&self, g: &mut Inner, seen: &UsbDevice) {
        g.info = g.infos.get(&seen.serial).and_then(|entry| entry.value.clone());
        // adb addresses a device by its serial, so a replug needs no new handle; whatever was open on the old
        // connection (the scrcpy session, the log stream) notices by itself
        if !g.device.as_ref().is_some_and(|d| d.serial == seen.serial) {
            if let Some(old) = g.device.take() {
                self.log.log(&actl_l10n::log_trf!(
                    "改为控制 {}（原来是 {}）",
                    "Now controlling {} (was {})",
                    seen.serial,
                    old.serial
                ));
            }
            self.forget_device(g).await;
            let model = g
                .info
                .as_ref()
                .map(|i| format!(" {} Android {}", i.product_type, i.product_version))
                .unwrap_or_default();
            self.log.log(&actl_l10n::log_trf!("手机在线{model}", "Phone online{model}"));
            g.device = Some(Device::from_usb(seen));
            g.backoff.reset();
            if let Some(since) = g.offline_since.take()
                && g.dedup.was_sent(OFFLINE_KEY)
            {
                g.dedup.clear(OFFLINE_KEY);
                self.notify(g, Event::DeviceOnline { minutes: since.elapsed().as_secs() / 60 });
            }
        }

        match &seen.state {
            ConnState::Device => {}
            ConnState::Unauthorized => {
                self.drop_session(g).await;
                self.set_state(g, DeviceState::NeedsTrust);
                return self.notify(g, Event::NeedsTrust);
            }
            other => {
                self.drop_session(g).await;
                let adb = match other {
                    ConnState::Offline => "offline".to_owned(),
                    ConnState::Other(s) => s.clone(),
                    ConnState::Device | ConnState::Unauthorized => unreachable!("matched above"),
                };
                return self.set_state(g, DeviceState::Offline { adb });
            }
        }
        g.dedup.clear(TRUST_KEY);
        if g.info.as_ref().is_none_or(|i| i.product_version.is_empty()) {
            self.read_leased(g, seen).await;
            g.info = g.infos.get(&seen.serial).and_then(|entry| entry.value.clone());
        }
        // live video, the live finger and Unicode text need scrcpy-server; everything else doesn't wait for it
        self.prepare_later(g);

        if g.state == DeviceState::Ready {
            return self.check_alive(g).await;
        }
        if !g.backoff.ready(Instant::now()) && matches!(g.state, DeviceState::Preparing { last_error: Some(_) }) {
            return;
        }
        match self.metrics(g).await {
            Ok(display) => {
                let natural = display.points().portrait();
                if g.persisted.record_screen(&seen.serial, natural) {
                    g.persisted.save(&self.cfg.state_file());
                }
                g.dev.alive_misses = 0;
                g.dev.alive_checked = Some(Instant::now());
                self.set_state(g, DeviceState::Ready);
            }
            Err(e) => {
                g.backoff.failed(Instant::now());
                self.set_state(g, DeviceState::Preparing { last_error: Some(e.to_string()) });
            }
        }
    }

    /// A ready device: its display is read again while nobody acts, which keeps the published geometry (rotation,
    /// size) current for the control page and notices a device that stopped answering
    async fn check_alive(&self, g: &mut Inner) {
        if self.acting_now(ACTION_QUIET) {
            return;
        }
        g.dev.metrics = None;
        match self.metrics(g).await {
            Ok(_) => {
                g.dev.alive_misses = 0;
                g.dev.alive_checked = Some(Instant::now());
            }
            Err(e) => {
                g.dev.alive_misses += 1;
                tracing::debug!("reading the display of a ready device failed ({}): {e}", g.dev.alive_misses);
                if g.dev.alive_misses >= ALIVE_MISSES {
                    self.drop_session(g).await;
                    self.set_state(g, DeviceState::Preparing { last_error: Some(e.to_string()) });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device adb lists as unauthorised is not prepared, and says what to do on the phone
    #[tokio::test]
    async fn an_unauthorised_device_waits_for_the_prompt() {
        let (d, dir) = crate::core::tests::test_daemon("needs-trust");
        let local = tokio::task::LocalSet::new();
        local
            .run_until(async {
                let mut g = d.inner.lock().await;
                let seen = UsbDevice {
                    serial: "R58M123ABC".into(),
                    state: ConnState::Unauthorized,
                    transport_id: 1,
                    model: String::new(),
                    usb: true,
                };
                d.online(&mut g, &seen).await;
                assert_eq!(g.state, DeviceState::NeedsTrust);
                assert!(g.preparing.is_none(), "nothing is fetched for a device that can't be used yet");
                let offline = UsbDevice { state: ConnState::Offline, ..seen };
                d.online(&mut g, &offline).await;
                assert_eq!(g.state, DeviceState::Offline { adb: "offline".into() });
            })
            .await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// scrcpy-server withheld by choice is said once in the event log, not at every round; a new reason is said again
    #[tokio::test]
    async fn a_withheld_jar_is_said_once() {
        let (d, dir) = crate::core::tests::test_daemon("jar-withheld");
        std::fs::create_dir_all(d.cfg.logs()).unwrap();
        let mut g = d.inner.lock().await;
        for _ in 0..3 {
            d.jar_withheld(&mut g, JarWait::NotAllowed);
        }
        d.jar_withheld(&mut g, JarWait::Off);
        let log = std::fs::read_to_string(d.cfg.logs().join("daemon.log")).unwrap();
        assert_eq!(log.matches("ACTL_SCRCPY_SERVER=auto").count(), 1, "{log}");
        assert_eq!(log.matches("ACTL_SCRCPY_SERVER=off").count(), 1, "{log}");
        assert_eq!(g.jar_wait, JarWait::Off);
        drop(g);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
