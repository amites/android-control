//! The pure part of the state machine: device states, the retry back-off, which device to control. Unit-tested,
//! touches no device.

use std::time::{Duration, Instant};

/// Device states (docs/dev/android-port.md)
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DeviceState {
    /// adb lists no (matching) device
    Absent,
    /// adb says `unauthorized`: the "Allow USB debugging?" prompt on the phone hasn't been accepted
    NeedsTrust,
    /// adb says `offline` (or another state that isn't usable, given as adb printed it)
    Offline {
        adb: String,
    },
    /// Reading the display and fetching scrcpy-server, or that failed and is being retried
    Preparing {
        last_error: Option<String>,
    },
    Ready,
    /// Another instance holds this device's lease (docs/dev/multi-instance.md 4.1): nothing is done with it,
    /// tried again every round
    ClaimedElsewhere {
        by: String,
    },
    /// The default instance with named instances registered controls only the device it was given: none is
    NeedsSelection,
}

impl DeviceState {
    pub fn describe(&self) -> String {
        match self {
            Self::Absent => actl_l10n::tr!("手机未连接(用数据线连接,并在开发者选项里打开 USB 调试)", "Phone not connected (connect it with a data cable and turn on USB debugging in Developer options)").into(),
            Self::NeedsTrust => actl_l10n::tr!("未授权:在手机上的「允许 USB 调试吗?」弹窗里点「允许」(勾选「一律允许」)", "Not authorized: tap “Allow” on the phone's “Allow USB debugging?” prompt (tick “Always allow from this computer”)").into(),
            Self::Offline { adb } => actl_l10n::trf!("adb 报告设备状态为 {adb},暂时不能用:重新插拔数据线,或运行 android-control doctor", "adb reports the device as {adb}, so it can't be used for now: replug the cable, or run android-control doctor"),
            Self::Preparing { last_error: None } => actl_l10n::tr!("正在准备手机(读取屏幕信息、准备 scrcpy-server)", "Preparing the phone (reading the display, getting scrcpy-server ready)").into(),
            Self::Preparing { last_error: Some(e) } => actl_l10n::trf!("准备手机失败,稍后重试:{e}", "Preparing the phone failed, retrying later: {e}"),
            Self::Ready => actl_l10n::tr!("就绪", "Ready").into(),
            Self::ClaimedElsewhere { by } => actl_l10n::trf!("这台设备由实例 {by} 控制：本实例不碰它，它放开后自动接手", "This device is controlled by the instance {by}: this instance leaves it alone and takes over once it is let go"),
            Self::NeedsSelection => actl_l10n::tr!("有命名实例时默认实例只控制选定的那台，还没选：用 android-control select <serial> 选一台（别的实例的设备除外）", "With named instances the default instance only controls the device selected for it, and none is: choose one with android-control select <serial> (not another instance's)").into(),
        }
    }
}

/// Back-off after a failed preparation: from 15 s doubling up to 300 s; reset when the phone reconnects
#[derive(Debug, Clone)]
pub struct Backoff {
    next_at: Option<Instant>,
    delay: Duration,
}

pub const BACKOFF_START: Duration = Duration::from_secs(15);
pub const BACKOFF_MAX: Duration = Duration::from_secs(300);
impl Default for Backoff {
    fn default() -> Self {
        Self { next_at: None, delay: BACKOFF_START }
    }
}

impl Backoff {
    pub fn ready(&self, now: Instant) -> bool {
        self.next_at.is_none_or(|t| now >= t)
    }

    pub fn failed(&mut self, now: Instant) {
        self.next_at = Some(now + self.delay);
        self.delay = (self.delay * 2).min(BACKOFF_MAX);
    }

    /// Waiting for the user to do something on the phone: a fixed interval, no doubling
    pub fn retry_after(&mut self, now: Instant, d: Duration) {
        self.next_at = Some(now + d);
        self.delay = BACKOFF_START;
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    #[cfg(test)]
    pub fn current_delay(&self) -> Duration {
        self.delay
    }
}

/// 接着几台设备时控制哪一台，返回在 `serials` 里的下标：
/// - 选定了（`ANDROID_SERIAL` 或运行中选的）：只认那一台，没接就是没有（不换成别的，免得操作、自动解锁落到另一台上）
/// - none pinned: the one being controlled stays while it is connected, whatever order adb lists them in; otherwise the first
pub fn pick_device(serials: &[&str], pinned: Option<&str>, current: Option<&str>) -> Option<usize> {
    let pos = |u: &str| serials.iter().position(|d| d.eq_ignore_ascii_case(u));
    match pinned {
        Some(p) => pos(p),
        None => current.and_then(pos).or(if serials.is_empty() { None } else { Some(0) }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_to_cap_and_resets() {
        let t = Instant::now();
        let mut b = Backoff::default();
        assert!(b.ready(t));
        let delays: Vec<_> = (0..5)
            .map(|_| {
                b.failed(t);
                b.next_at.unwrap() - t
            })
            .collect();
        assert_eq!(delays.iter().map(|d| d.as_secs()).collect::<Vec<_>>(), [15, 30, 60, 120, 240]);
        assert!(!b.ready(t + Duration::from_secs(10)));
        b.reset();
        assert!(b.ready(t));
    }

    #[test]
    fn a_fixed_retry_does_not_back_off() {
        let t = Instant::now();
        let mut b = Backoff::default();
        let every = Duration::from_secs(20);
        for _ in 0..3 {
            b.retry_after(t, every);
            assert!(!b.ready(t + every - Duration::from_secs(1)));
            assert!(b.ready(t + every));
        }
        assert_eq!(b.current_delay(), BACKOFF_START);
    }

    #[test]
    fn device_pick_is_pinned_or_sticky() {
        let (a, b) = ("00008130-AAAA", "00008020-BBBB");
        // 没选定：第一台；正在控制 B 时列表顺序变了也还是 B
        assert_eq!(pick_device(&[a, b], None, None), Some(0));
        assert_eq!(pick_device(&[a, b], None, Some(b)), Some(1));
        // 正在控制的拔了：换成还在的
        assert_eq!(pick_device(&[a], None, Some(b)), Some(0));
        // 选定了 B：只认 B（大小写不敏感），B 没接就没有，不换成 A
        assert_eq!(pick_device(&[a, b], Some("00008020-bbbb"), Some(a)), Some(1));
        assert_eq!(pick_device(&[a], Some(b), Some(a)), None);
        assert_eq!(pick_device(&[], None, None), None);
    }

    #[test]
    fn state_serializes_with_tag() {
        let s = serde_json::to_string(&DeviceState::Preparing { last_error: None }).unwrap();
        assert_eq!(s, r#"{"state":"preparing","last_error":null}"#);
    }
}
