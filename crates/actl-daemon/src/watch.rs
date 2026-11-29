//! Wakes the daemon's supervision loop as soon as the adb server reports a device change.
//!
//! Runs alongside the 10-second `tick` interval in [`crate::serve`]: every list the adb server's
//! `host:track-devices-l` stream sends (a device plugged in, unplugged, authorized, gone offline…) calls
//! `wake.notify_one()`, so hot-plug discovery drops from up to 10 s to milliseconds. When the adb server isn't
//! running or the stream drops, this task reconnects with exponential back-off and logs at `debug` level, while the
//! periodic `tick` remains the fallback.

use std::sync::Arc;
use std::time::{Duration, Instant};

use actl_device::UsbDevice;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// Initial reconnect delay when the device stream fails or drops.
const BACKOFF_MIN: Duration = Duration::from_secs(1);
/// Maximum reconnect delay.
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// Minimum time a stream must stay up before a disconnect resets back-off to [`BACKOFF_MIN`].
///
/// Resetting on any received change would defeat back-off if the adb server is crash-looping, because the stream
/// sends the current device list right after it connects.
const STABLE_AFTER: Duration = Duration::from_secs(10);

/// Reconnect timing for the device watcher.
#[derive(Debug, Clone, Copy)]
struct Policy {
    min_backoff: Duration,
    max_backoff: Duration,
    stable_after: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self { min_backoff: BACKOFF_MIN, max_backoff: BACKOFF_MAX, stable_after: STABLE_AFTER }
    }
}

/// Where the device changes come from.
enum Target {
    /// The adb server ([`actl_device::watch_devices`])
    System,
    /// A scripted stream of changes, so the wake/back-off/abort logic is tested without a server
    #[cfg(test)]
    Fake(fake::Server),
}

/// Exponential reconnect back-off for the device stream.
#[derive(Debug, Clone, Copy)]
struct Backoff {
    current: Duration,
    min: Duration,
    max: Duration,
    stable_after: Duration,
}

impl Backoff {
    fn new(min: Duration, max: Duration, stable_after: Duration) -> Self {
        Self { current: min, min, max, stable_after }
    }

    /// Returns the delay to sleep before the next attempt and advances the back-off state.
    /// A stream that stayed connected for at least `stable_after` resets the delay to `min`.
    fn next_delay(&mut self, connected_for: Option<Duration>) -> Duration {
        if connected_for.is_some_and(|d| d >= self.stable_after) {
            self.current = self.min;
        }
        let delay = self.current;
        self.current = self.current.saturating_mul(2).min(self.max);
        delay
    }
}

/// Spawns the background device watcher that notifies `wake` on every device change.
///
/// The caller should `abort()` and `await` the returned [`JoinHandle`] during daemon shutdown so the stream to the
/// adb server closes immediately.
pub(crate) fn spawn(wake: Arc<Notify>) -> JoinHandle<()> {
    spawn_with(wake, Target::System, Policy::default())
}

fn spawn_with(wake: Arc<Notify>, target: Target, policy: Policy) -> JoinHandle<()> {
    tokio::spawn(run(wake, target, policy))
}

/// One device in a log line: `serial (state)`
fn brief(d: &UsbDevice) -> String {
    let state = match &d.state {
        actl_device::ConnState::Device => "device",
        actl_device::ConnState::Unauthorized => "unauthorized",
        actl_device::ConnState::Offline => "offline",
        actl_device::ConnState::Other(s) => s.as_str(),
    };
    format!("{} ({state})", d.serial)
}

async fn run(wake: Arc<Notify>, target: Target, policy: Policy) {
    let mut backoff = Backoff::new(policy.min_backoff, policy.max_backoff, policy.stable_after);
    let mut logged_once = false;
    loop {
        let mut connected_at: Option<Instant> = None;
        let on_connected = || {
            connected_at = Some(Instant::now());
            if !logged_once {
                logged_once = true;
                tracing::info!(
                    "{}",
                    actl_l10n::log_tr!("已订阅 adb 设备变化", "Subscribed to the adb server's device changes")
                );
            } else {
                tracing::debug!(
                    "{}",
                    actl_l10n::log_tr!("已重新连上 adb 设备变化", "Reconnected to the adb server's device changes")
                );
            }
        };
        let on_change = |devices: Vec<UsbDevice>| {
            let listed = devices.iter().map(brief).collect::<Vec<_>>().join(", ");
            tracing::debug!("{}", actl_l10n::log_trf!("adb 设备变化:[{listed}]", "adb device change: [{listed}]"));
            wake.notify_one();
        };
        let res = match &target {
            Target::System => actl_device::watch_devices(on_connected, on_change).await,
            #[cfg(test)]
            Target::Fake(server) => server.watch(on_connected, on_change).await,
        };
        let connected_for = connected_at.map(|t| t.elapsed());
        let delay = backoff.next_delay(connected_for);
        match res {
            Ok(()) => tracing::debug!(
                "{}",
                actl_l10n::log_trf!(
                    "adb 设备变化流已关闭,{} 秒后重连",
                    "The adb device stream closed, reconnecting in {} s",
                    delay.as_secs()
                )
            ),
            Err(e) => tracing::debug!(
                "{}",
                actl_l10n::log_trf!(
                    "adb 设备变化流断开({e}),{} 秒后重连",
                    "The adb device stream failed ({e}), reconnecting in {} s",
                    delay.as_secs()
                )
            ),
        }
        tokio::time::sleep(delay).await;
    }
}

#[cfg(test)]
mod fake {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use actl_device::{DeviceError, UsbDevice};
    use tokio::sync::mpsc::UnboundedReceiver;

    /// What the next connection attempt gets
    pub(super) enum Session {
        /// Connects, then passes on every list sent; ends (`Ok`) when the sender is dropped
        Stream(UnboundedReceiver<Vec<UsbDevice>>),
    }

    /// A stand-in for the adb server: attempts with no session queued fail as if no server were running
    #[derive(Clone, Default)]
    pub(super) struct Server {
        queue: Arc<Mutex<VecDeque<Session>>>,
        pub attempts: Arc<AtomicUsize>,
    }

    impl Server {
        pub fn push(&self, s: Session) {
            self.queue.lock().unwrap().push_back(s);
        }

        pub fn attempts(&self) -> usize {
            self.attempts.load(Ordering::SeqCst)
        }

        /// The same shape as [`actl_device::watch_devices`]
        pub async fn watch(
            &self,
            on_connected: impl FnOnce(),
            mut on_change: impl FnMut(Vec<UsbDevice>),
        ) -> actl_device::Result<()> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            let next = self.queue.lock().unwrap().pop_front();
            match next {
                None => Err(DeviceError::AdbUnavailable("fake: no adb server".into())),
                Some(Session::Stream(mut rx)) => {
                    on_connected();
                    while let Some(list) = rx.recv().await {
                        on_change(list);
                    }
                    Ok(())
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use actl_device::ConnState;

    use super::fake::{Server, Session};
    use super::*;

    #[test]
    fn watch_backoff_doubles_caps_and_resets_after_stable_session() {
        let mut b = Backoff::new(Duration::from_secs(1), Duration::from_secs(30), Duration::from_secs(10));
        assert_eq!(b.next_delay(None), Duration::from_secs(1));
        assert_eq!(b.next_delay(None), Duration::from_secs(2));
        assert_eq!(b.next_delay(None), Duration::from_secs(4));
        assert_eq!(b.next_delay(None), Duration::from_secs(8));
        // A short-lived connection (< stable_after) does NOT reset back-off.
        assert_eq!(b.next_delay(Some(Duration::from_secs(9))), Duration::from_secs(16));
        assert_eq!(b.next_delay(None), Duration::from_secs(30));
        assert_eq!(b.next_delay(None), Duration::from_secs(30));
        // A stable session (>= stable_after) resets back-off to min.
        assert_eq!(b.next_delay(Some(Duration::from_secs(10))), Duration::from_secs(1));
        assert_eq!(b.next_delay(None), Duration::from_secs(2));
    }

    fn usb(serial: &str, state: ConnState) -> UsbDevice {
        UsbDevice { serial: serial.into(), state, transport_id: 1, model: String::new(), usb: true }
    }

    /// Against a scripted stream of changes:
    /// 1. starts with no adb server and keeps retrying;
    /// 2. wakes on every change once connected (the first list included);
    /// 3. reconnects after the stream ends and wakes again (an unplug: an empty list);
    /// 4. aborts promptly, dropping the stream.
    #[tokio::test]
    async fn device_watcher_wakes_on_changes_reconnects_and_aborts() {
        let wake = Arc::new(Notify::new());
        let server = Server::default();
        let policy = Policy {
            min_backoff: Duration::from_millis(20),
            max_backoff: Duration::from_millis(80),
            stable_after: Duration::from_millis(40),
        };
        let watcher = spawn_with(wake.clone(), Target::Fake(server.clone()), policy);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!watcher.is_finished(), "the watcher must keep retrying while there is no adb server");
        assert!(server.attempts() >= 2, "retried: {}", server.attempts());

        // The server is up: the first list wakes
        let (tx1, rx1) = tokio::sync::mpsc::unbounded_channel();
        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        server.push(Session::Stream(rx1));
        tx1.send(vec![usb("R5CT1234567", ConnState::Unauthorized)]).unwrap();
        tokio::time::timeout(Duration::from_secs(1), &mut notified).await.expect("a change must wake at once");

        // An authorization is a change too
        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        tx1.send(vec![usb("R5CT1234567", ConnState::Device)]).unwrap();
        tokio::time::timeout(Duration::from_secs(1), &mut notified).await.expect("each change wakes");

        // The stream ends (adb server restarted): reconnected, and changes wake again
        let (tx2, rx2) = tokio::sync::mpsc::unbounded_channel();
        server.push(Session::Stream(rx2));
        let before = server.attempts();
        drop(tx1);
        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        tx2.send(Vec::new()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), &mut notified).await.expect("an unplug after reconnecting wakes");
        assert!(server.attempts() > before, "reconnected");

        // Shutdown: aborting ends the watcher at once and drops the stream
        watcher.abort();
        let join = tokio::time::timeout(Duration::from_secs(1), watcher).await.expect("the watcher ends on abort");
        assert!(join.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(1), tx2.closed()).await.expect("the stream is dropped on abort");
    }
}
