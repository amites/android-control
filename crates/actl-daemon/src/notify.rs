//! Notifications through Bark and Telegram. One event is sent once until cleared ([`Dedup`]), and recovery is
//! announced once.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::config::NotifyConfig;

/// [`Event::NeedsTrust`]'s dedup key: cleared once the phone is authorized
pub const TRUST_KEY: &str = "trust";
/// What a device is called when nothing better is known
const ANDROID: &str = "Android";
/// Bark's notification group
const BARK_GROUP: &str = "android-control";

/// Why the previous daemon exited abnormally before this one started
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RestartReason {
    /// The watchdog found no heartbeat progress for `silent_secs` and exited so the service manager restarts it
    Watchdog { silent_secs: u64 },
    /// The previous daemon disappeared without a clean shutdown (crash, OOM, SIGKILL, power loss)
    Unexpected,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Event {
    /// The phone shows "Allow USB debugging?" for this computer (adb lists it as `unauthorized`)
    NeedsTrust,
    UnlockDisabled,
    DeviceOffline {
        minutes: u64,
    },
    DeviceOnline {
        minutes: u64,
    },
    /// The previous daemon exited abnormally or was restarted by the watchdog: the new one notices and says so (with
    /// a persistent cooldown against storms)
    DaemonRestarted {
        reason: RestartReason,
        /// Abnormal restarts in the last hour, this one included
        recent: u32,
        /// Abnormal restarts merged during the cooldown since the previous notification
        suppressed: u32,
    },
}

/// Which device a notification is about: its name for the title
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    /// The kind of device, for the texts: always `Android`
    pub kind: &'static str,
}

impl Target {
    /// The device as the daemon knows it (its name, else manufacturer and model, else its Android version); without
    /// its details, the device in general
    pub fn of(info: Option<&actl_device::DeviceInfo>) -> Self {
        let Some(i) = info else {
            return Self { name: actl_l10n::tr!("设备", "Device").into(), kind: ANDROID };
        };
        let model = format!("{} {}", i.manufacturer.trim(), i.product_type.trim()).trim().to_owned();
        let name = if !i.name.trim().is_empty() {
            i.name.trim().to_owned()
        } else if !model.is_empty() {
            model
        } else if !i.product_version.trim().is_empty() {
            format!("{ANDROID} {}", i.product_version.trim())
        } else {
            ANDROID.into()
        };
        Self { name, kind: ANDROID }
    }

    /// For `notify-test`
    pub fn sample() -> Self {
        Self { name: "Pixel".into(), kind: ANDROID }
    }
}

impl Event {
    /// The dedup key: one kind of event is sent once until its recovery event clears it or its cooldown passes
    fn key(&self) -> &'static str {
        match self {
            Self::NeedsTrust => TRUST_KEY,
            Self::UnlockDisabled => "unlock",
            Self::DeviceOffline { .. } => "offline",
            Self::DeviceOnline { .. } => "online",
            Self::DaemonRestarted { .. } => "daemon",
        }
    }

    /// One sample of each kind (for `android-control notify-test`), in the enum's order
    pub fn samples() -> Vec<Event> {
        vec![
            Self::NeedsTrust,
            Self::UnlockDisabled,
            Self::DeviceOffline { minutes: 10 },
            Self::DeviceOnline { minutes: 12 },
            Self::DaemonRestarted { reason: RestartReason::Watchdog { silent_secs: 600 }, recent: 1, suppressed: 0 },
        ]
    }

    /// A sample's short name: `notify-test <name>` sends only that kind
    pub fn sample_name(&self) -> &'static str {
        self.key()
    }

    /// `t`: the device it is about (titles name it)
    pub fn title_body(&self, t: &Target) -> (String, String) {
        let name = &t.name;
        match self {
            Self::NeedsTrust => (
                actl_l10n::trf!("{name} 需要允许 USB 调试", "{name} needs USB debugging allowed"),
                actl_l10n::tr!("手机上弹出了「允许 USB 调试吗?」:解锁手机,勾选「一律允许这台计算机」,点「允许」。没看到弹窗的话,重新插拔数据线。", "The phone shows “Allow USB debugging?”: unlock it, tick “Always allow from this computer” and tap “Allow”. If there is no prompt, replug the cable.").into(),
            ),
            Self::UnlockDisabled => (
                actl_l10n::trf!("{name} 自动解锁失败,已停用", "{name}: auto-unlock failed and was disabled"),
                actl_l10n::tr!("输入锁屏密码后手机仍锁着(可能密码配置不对),或输入途中出错、无法确认密码是否已提交。为免累计输错,自动解锁已停用。\n请人工解锁手机、核对密码(android-control passcode set),再运行 android-control unlock-reset。", "The phone stayed locked after entering the passcode (the configured passcode may be wrong), or an error happened while entering it so it's unclear whether it was submitted. Auto-unlock is now disabled so wrong attempts don't pile up.\nUnlock the phone by hand, check the passcode (android-control passcode set), then run android-control unlock-reset.").into(),
            ),
            Self::DeviceOffline { minutes } => (
                actl_l10n::trf!("{name} 已离线 {minutes} 分钟", "{name} offline for {minutes} minutes"),
                actl_l10n::tr!("连不上手机:检查 USB 线、USB 调试是否还开着、手机是否没电关机。重新连上后会自动恢复。", "Can't reach the phone: check the USB cable, that USB debugging is still on, and whether the phone ran out of battery. It recovers automatically once reconnected.").into(),
            ),
            Self::DeviceOnline { minutes } => (actl_l10n::trf!("{name} 已重新连上", "{name} reconnected"), actl_l10n::trf!("离线约 {minutes} 分钟,正在自动恢复。", "Offline for about {minutes} minutes, recovering automatically.")),
            Self::DaemonRestarted { reason, recent, suppressed } => {
                let extra = if *suppressed > 0 && *recent > *suppressed {
                    actl_l10n::trf!(
                        "\n冷却期内已合并 {suppressed} 次异常重启（近 1 小时共 {recent} 次）；如持续发生请排查循环崩溃。",
                        "\n{suppressed} earlier abnormal restart(s) were suppressed during cooldown ({recent} in the last hour); check for a crash loop if this keeps happening."
                    )
                } else if *suppressed > 0 {
                    actl_l10n::trf!(
                        "\n自上次通知起冷却期内已合并 {suppressed} 次异常重启；如持续发生请排查循环崩溃。",
                        "\n{suppressed} earlier abnormal restart(s) were suppressed since the previous alert; check for a crash loop if this keeps happening."
                    )
                } else if *recent > 1 {
                    actl_l10n::trf!(
                        "\n近 1 小时内已异常重启 {recent} 次。",
                        "\n{recent} abnormal restarts in the last hour."
                    )
                } else {
                    String::new()
                };
                match reason {
                    RestartReason::Watchdog { silent_secs } => (
                        actl_l10n::tr!("守护进程卡死，已由看门狗重启", "Daemon stuck, restarted by watchdog").into(),
                        actl_l10n::trf!(
                            "上一个守护进程已 {silent_secs} 秒没有进展，看门狗退出后已由后台服务重新拉起。{extra}\n排查：android-control status（或查看 logs/daemon.log）",
                            "The previous daemon made no progress for {silent_secs} s; the watchdog exited and the service restarted it.{extra}\nCheck: android-control status (or logs/daemon.log)"
                        ),
                    ),
                    RestartReason::Unexpected => (
                        actl_l10n::tr!("守护进程异常退出后已重启", "Daemon restarted after unexpected exit").into(),
                        actl_l10n::trf!(
                            "上一个守护进程未正常关闭就退出了（可能是崩溃、被系统终止或主机断电），现已重新启动。{extra}\n排查：android-control status（或查看 logs/daemon.log）",
                            "The previous daemon exited without shutting down cleanly (crash, killed by the OS, or power loss) and has been restarted.{extra}\nCheck: android-control status (or logs/daemon.log)"
                        ),
                    ),
                }
            }
        }
    }
}

/// Dedup: a key passes once per cooldown; after `clear` it passes again
#[derive(Debug, Default)]
pub struct Dedup {
    sent: HashMap<&'static str, Instant>,
}

/// Cooldowns: an abnormal restart 30 minutes (persisted against storms); recovery always passes; the rest waits for
/// its recovery event to clear it
fn cooldown(e: &Event) -> Option<Duration> {
    match e {
        Event::DaemonRestarted { .. } => Some(crate::watchdog::ALERT_COOLDOWN),
        Event::DeviceOnline { .. } => Some(Duration::ZERO),
        // each device is disabled once (it isn't unlocked again until unlock-reset), and another device failing later
        // must be told too
        Event::UnlockDisabled => Some(Duration::ZERO),
        _ => None,
    }
}

impl Dedup {
    pub fn should_send(&mut self, e: &Event, now: Instant) -> bool {
        let key = e.key();
        let ok = match (self.sent.get(key), cooldown(e)) {
            (None, _) => true,
            (Some(_), Some(cd)) if cd.is_zero() => true,
            (Some(t), Some(cd)) => now.duration_since(*t) >= cd,
            (Some(_), None) => false,
        };
        if ok {
            self.sent.insert(key, now);
        }
        ok
    }

    pub fn clear(&mut self, key: &'static str) {
        self.sent.remove(key);
    }

    /// Whether it was sent (to decide whether recovery is announced)
    pub fn was_sent(&self, key: &'static str) -> bool {
        self.sent.contains_key(key)
    }
}

/// Sends it, returning how many channels took it. Failures are only logged
pub async fn send(cfg: &NotifyConfig, title: &str, body: &str) -> usize {
    let client = match reqwest::Client::builder().timeout(Duration::from_secs(20)).build() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(
                "{}",
                actl_l10n::log_trf!("通知客户端创建失败：{e}", "Creating the notification client failed: {e}")
            );
            return 0;
        }
    };
    let mut ok = 0;
    if let (Some(token), Some(chat)) = (&cfg.tg_bot_token, &cfg.tg_chat_id) {
        let r = client
            .post(format!("https://api.telegram.org/bot{token}/sendMessage"))
            .form(&[("chat_id", chat.as_str()), ("text", &format!("{title}\n{body}"))])
            .send()
            .await
            .and_then(|r| r.error_for_status());
        match r {
            Ok(_) => ok += 1,
            Err(e) => tracing::warn!(
                "{}",
                actl_l10n::log_trf!("Telegram 发送失败：{}", "Sending via Telegram failed: {}", e.without_url())
            ),
        }
    }
    if let Some(key) = &cfg.bark_key {
        let r = client
            .post(format!("{}/{key}", cfg.bark_server.trim_end_matches('/')))
            .form(&[("title", title), ("body", body), ("group", BARK_GROUP)])
            .send()
            .await
            .and_then(|r| r.error_for_status());
        match r {
            Ok(_) => ok += 1,
            Err(e) => tracing::warn!(
                "{}",
                actl_l10n::log_trf!("Bark 发送失败：{}", "Sending via Bark failed: {}", e.without_url())
            ),
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_cover_every_event_kind_once() {
        let names: Vec<&str> = Event::samples().iter().map(|e| e.sample_name()).collect();
        let mut uniq = names.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), names.len());
        // change this number when adding an event, as a reminder to add its sample
        assert_eq!(names.len(), 5);
    }

    #[test]
    fn same_event_is_sent_once_until_cleared() {
        let mut d = Dedup::default();
        let t = Instant::now();
        assert!(d.should_send(&Event::NeedsTrust, t));
        assert!(!d.should_send(&Event::NeedsTrust, t + Duration::from_secs(3600)));
        assert!(d.was_sent(TRUST_KEY));
        d.clear(TRUST_KEY);
        assert!(d.should_send(&Event::NeedsTrust, t));
    }

    #[test]
    fn offline_waits_for_its_recovery() {
        let mut d = Dedup::default();
        let t = Instant::now();
        assert!(d.should_send(&Event::DeviceOffline { minutes: 10 }, t));
        assert!(!d.should_send(&Event::DeviceOffline { minutes: 20 }, t + Duration::from_secs(24 * 3600)));
    }

    #[test]
    fn recovery_events_always_pass() {
        let mut d = Dedup::default();
        let t = Instant::now();
        assert!(d.should_send(&Event::DeviceOnline { minutes: 1 }, t));
        assert!(d.should_send(&Event::DeviceOnline { minutes: 2 }, t));
        assert!(d.should_send(&Event::UnlockDisabled, t));
        assert!(d.should_send(&Event::UnlockDisabled, t));
    }

    #[test]
    fn texts_in_both_languages() {
        let t = Target::sample();
        let zh = actl_l10n::with_lang(actl_l10n::Lang::Zh, || Event::DeviceOffline { minutes: 10 }.title_body(&t).0);
        assert_eq!(zh, "Pixel 已离线 10 分钟");
        let (title, body) = actl_l10n::with_lang(actl_l10n::Lang::En, || Event::NeedsTrust.title_body(&t));
        assert_eq!(title, "Pixel needs USB debugging allowed");
        assert!(body.contains("Allow USB debugging?"), "{body}");
    }

    /// The device by its name, else its make and model, else its Android version
    #[test]
    fn a_notification_names_its_device() {
        let info = |name: &str, manufacturer: &str, model: &str, version: &str| actl_device::DeviceInfo {
            name: name.into(),
            manufacturer: manufacturer.into(),
            product_type: model.into(),
            product_version: version.into(),
            ..Default::default()
        };
        let named = Target::of(Some(&info("客厅的平板", "samsung", "SM-X200", "14")));
        assert_eq!(named.name, "客厅的平板");
        assert_eq!(Target::of(Some(&info("", "Google", "Pixel 8", "15"))).name, "Google Pixel 8");
        assert_eq!(Target::of(Some(&info("", "", "", "15"))).name, "Android 15");
        assert_eq!(Target::of(Some(&info("", "", "", ""))).name, "Android");
        let unknown = actl_l10n::with_lang(actl_l10n::Lang::En, || Target::of(None));
        assert_eq!(unknown.name, "Device");
        let (title, _) =
            actl_l10n::with_lang(actl_l10n::Lang::En, || Event::DeviceOffline { minutes: 3 }.title_body(&named));
        assert_eq!(title, "客厅的平板 offline for 3 minutes");
    }
    #[test]
    fn daemon_restarted_messages_render_both_reasons_and_storm_counts() {
        let t = Target::sample();
        let (title, body) = actl_l10n::with_lang(actl_l10n::Lang::Zh, || {
            Event::DaemonRestarted { reason: RestartReason::Watchdog { silent_secs: 615 }, recent: 1, suppressed: 0 }
                .title_body(&t)
        });
        assert!(title.contains("看门狗"), "{title}");
        assert!(body.contains("615") && !body.contains("合并") && !body.contains("近 1 小时"), "{body}");

        let (title, body) = actl_l10n::with_lang(actl_l10n::Lang::En, || {
            Event::DaemonRestarted { reason: RestartReason::Unexpected, recent: 11, suppressed: 9 }.title_body(&t)
        });
        assert!(title.contains("unexpected exit"), "{title}");
        assert!(body.contains("9 earlier abnormal restart") && body.contains("11 in the last hour"), "{body}");

        let (_, body) = actl_l10n::with_lang(actl_l10n::Lang::Zh, || {
            Event::DaemonRestarted { reason: RestartReason::Unexpected, recent: 3, suppressed: 0 }.title_body(&t)
        });
        assert!(body.contains("近 1 小时内已异常重启 3 次"), "{body}");

        // Memory Dedup uses the same 30-minute cooldown as persistent throttling.
        let mut d = Dedup::default();
        let now = Instant::now();
        let ev = Event::DaemonRestarted { reason: RestartReason::Unexpected, recent: 1, suppressed: 0 };
        assert!(d.should_send(&ev, now));
        assert!(!d.should_send(&ev, now + Duration::from_secs(10 * 60)));
        assert!(d.should_send(&ev, now + crate::watchdog::ALERT_COOLDOWN));
    }
}
