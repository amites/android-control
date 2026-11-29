//! Auto-unlock as the daemon keeps it: each device's passcode and its record of being disabled after a failure
//! (`actl_unlock::DisableStore`), and `unlock-reset`

use super::*;
use actl_unlock::UnlockConfig;

/// Stands for the serial while no device is controlled: it has no passcode
pub(super) const NO_DEVICE: &str = "_none";

/// At start-up, before any device is unlocked: brings a change a crash cut short into line with the per-device
/// records ([`actl_unlock::DisableStore::migrate`])
pub(super) fn migrate_unlock_disabled(cfg: &Config, log: &EventLog) {
    match cfg.unlock_disabled().migrate() {
        Ok(actl_unlock::Migration::None) => {}
        Ok(actl_unlock::Migration::Legacy) => log.log(actl_l10n::log_tr!(
            "旧版本停用了自动解锁（不知道是哪台设备），现在每台设备都停用，用 unlock-reset 逐台恢复",
            "An older version disabled auto-unlock without saying for which device: it is now disabled for every device; re-enable each with unlock-reset"
        )),
        Ok(actl_unlock::Migration::Orphan(serial)) => log.log(&actl_l10n::log_trf!(
            "上次改停用标记时中断了，保守起见 {} 的自动解锁保持停用",
            "Changing the disabled record was cut short last time: auto-unlock stays disabled for {} to be safe",
            serial.as_deref().unwrap_or(actl_l10n::tr!("所有设备", "every device"))
        )),
        Ok(actl_unlock::Migration::Shadow) => {
            tracing::info!("auto-unlock disabled records had no shadow flag; written again")
        }
        // nothing is trusted until it works: every device counts as disabled (`DisableStore::settled`), no record is
        // changed, and the next change (or start) tries again
        Err(e) => log.log(&actl_l10n::log_trf!(
            "整理自动解锁停用记录失败，所有设备暂时停用自动解锁（修好后重启守护进程或运行 unlock-reset）：{e}",
            "Tidying the auto-unlock disabled records failed, so auto-unlock is off for every device for now (restart the daemon or run unlock-reset once fixed): {e}"
        )),
    }
}

impl Daemon {
    /// Auto-unlock's configuration with the device `serial`'s own passcode. With no device the passcode file doesn't
    /// exist (auto-unlock unavailable)
    pub(crate) fn unlock_cfg(&self, serial: Option<&str>) -> UnlockConfig {
        let serial = serial.unwrap_or(NO_DEVICE);
        UnlockConfig {
            passcode_file: self.cfg.passcode_file_for(serial),
            disabled: self.cfg.unlock_disabled().device(serial),
            timing: Default::default(),
        }
    }

    /// `unlock-reset`: re-enables auto-unlock for `serial`, or for the device being controlled. Runs under the device
    /// lock, so this daemon isn't entering a passcode meanwhile; only that device's record goes
    /// `unlock-reset` as a request: a path of its own, not the device lane's. Not queued behind what holds the device,
    /// which may be entering a passcode (a reset waiting for it would clear the record a wrong entry just wrote), and
    /// nothing of the device lane is done on the way (no session restarted, no cache cleared): it only changes files
    /// `expect`: the caller's [`crate::core::CallCtx::expect_serial`], checked against the device actually re-enabled
    /// (this path skips the device lane, where it is checked otherwise)
    pub(super) fn unlock_reset_now(&self, req: &Request, expect: Option<&str>) -> Response {
        let serial = match req {
            Request::UnlockResetDevice { serial } => serial.as_deref(),
            _ => None,
        };
        let Ok(g) = self.inner.try_lock() else {
            return Response::error(actl_l10n::tr!(
                "守护进程正在操作这台设备（可能正在输入锁屏密码），没有恢复自动解锁；稍后再运行 unlock-reset",
                "The daemon is busy with the device (it may be entering the passcode), so auto-unlock wasn't re-enabled; run unlock-reset again in a moment"
            ))
            .with_failure(Delivery::NotSent, FailureStage::Preflight);
        };
        match self.unlock_reset(&g, serial, expect) {
            Ok(text) => Response::text_with(text, crate::protocol::Outcome::default()),
            Err(e) => Response::error(e.to_string()),
        }
    }

    pub(crate) fn unlock_reset(
        &self,
        g: &Inner,
        serial: Option<&str>,
        expect: Option<&str>,
    ) -> crate::error::Result<String> {
        let named = match serial {
            // a serial of a device connected now; not a name (a name no longer the one in the daemon's list would pick
            // another device), and not a device that isn't there (its serial mistyped, or the wrong one)
            Some(q) => match g.connected.iter().find(|d| d.serial.eq_ignore_ascii_case(q.trim())) {
                Some(d) => Some(d.serial.clone()),
                None => {
                    return Err(actl_l10n::trf!(
                        "没有接着 serial 是 {q} 的设备（--device 只收 serial，用 android-control devices 查看）",
                        "No device with the serial {q} is connected (--device takes a serial only; see android-control devices)"
                    )
                    .into());
                }
            },
            None => None,
        };
        let target = named.or_else(|| g.device.as_ref().map(|d| d.serial.clone()));
        if let (Some(want), Some(t)) = (expect, target.as_deref())
            && !want.eq_ignore_ascii_case(t)
        {
            return Err(actl_l10n::trf!(
                "要恢复的是 {t}，和请求要求的设备 {want} 不一致，没有恢复",
                "The device to re-enable is {t}, not {want} as the request expected; nothing was re-enabled"
            )
            .into());
        }
        let serial = match target {
            Some(u) => u,
            None => {
                return Err(actl_l10n::tr!(
                    "没在控制哪台设备，不知道要恢复哪台的自动解锁：用 --device 指定",
                    "No device is being controlled, so it isn't clear which one to re-enable auto-unlock for: pass --device"
                )
                .into());
            }
        };
        let label = self
            .connected_infos(g)
            .iter()
            .find(|i| i.serial.eq_ignore_ascii_case(&serial))
            .map(device_label)
            .unwrap_or_else(|| serial.clone());
        // a device this instance doesn't control: only while no other instance does (that one knows whether it is
        // entering the passcode now, this one can't), under a short lease of its own meanwhile
        let _probe = if g.lease.as_ref().is_some_and(|l| l.is_for(&serial)) {
            None
        } else {
            use crate::lease::{Claim, Holder};
            match crate::lease::try_claim(&self.cfg.devices_dir(), &serial, Holder::probe(self.cfg.instance_name())) {
                Ok(Claim::Got(l)) => Some(l),
                Ok(Claim::Held(h)) => {
                    return Err(match h.as_ref().and_then(|h| h.instance_name()) {
                        Some(n) => actl_l10n::trf!(
                            "{label} 由实例 {n} 控制：在那个实例上恢复（android-control --instance {n} unlock-reset --device {serial}）",
                            "{label} is controlled by the instance {n}: re-enable it there (android-control --instance {n} unlock-reset --device {serial})"
                        ),
                        None => actl_l10n::trf!("{label} 正被另一个进程使用，稍后再试", "{label} is in use by another process; try again shortly"),
                    }
                    .into());
                }
                Err(e) => {
                    return Err(actl_l10n::trf!("拿不到 {label} 的租约：{e}", "Can't take {label}'s lease: {e}").into());
                }
            }
        };
        let store = self.cfg.unlock_disabled();
        let r = store
            .reset(&serial)
            .map_err(|e| actl_l10n::trf!("恢复自动解锁失败：{e}", "Re-enabling auto-unlock failed: {e}"))?;
        let mut text = match r {
            actl_unlock::Reset::Cleared => {
                self.log.log(&actl_l10n::log_trf!("已恢复 {serial} 的自动解锁", "Auto-unlock re-enabled for {serial}"));
                actl_l10n::trf!("已恢复 {label} 的自动解锁", "Auto-unlock re-enabled for {label}")
            }
            actl_unlock::Reset::WasEnabled => {
                actl_l10n::trf!("{label} 的自动解锁没有停用", "Auto-unlock wasn't disabled for {label}")
            }
        };
        let retired = self.cfg.retire_legacy_unlock_disabled().unwrap_or_else(|e| {
            tracing::warn!(
                "{}",
                actl_l10n::log_trf!(
                    "撤掉旧版本的停用标记时出错（可能没撤掉，也可能撤了一部分；没撤掉的照旧生效）：{e}",
                    "Removing the older version's flag failed (it may not be removed, or only in part; what is left still applies): {e}"
                )
            );
            false
        });
        if retired {
            self.log.log(actl_l10n::log_tr!(
                "存了锁屏密码的设备都已解除旧版本的停用，撤掉了旧版本留下的全局停用标记；各设备自己的停用记录仍保留",
                "Every device with a saved passcode is released from the older version's flag, so that global flag is removed; each device's own disabled record stays"
            ));
            text += actl_l10n::tr!(
                "；已撤掉旧版本留下的全局停用标记（各设备自己的停用记录仍保留）",
                "; the global flag an older version left is removed (each device's own disabled record stays)"
            );
        } else if store.legacy() {
            text += actl_l10n::tr!(
                "；旧版本留下的停用标记还在，其他设备在各自运行 unlock-reset 之前仍是停用的",
                "; the flag an older version left is still there: other devices stay disabled until unlock-reset is run for each"
            );
        }
        Ok(text)
    }
}
