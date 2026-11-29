//! `setup`'s device step, done by the instance holding the device (docs/dev/multi-instance.md 4.5): this
//! computer authorized for USB debugging ([`crate::protocol::Request::SetupStep`]).
//!
//! The checks and the step are made with the selection latch held, so no task is opened and no switch made between
//! them: the device must be the one this instance holds the lease of, and no task may be active. The device lock is
//! not held while waiting for the phone's prompt to be accepted: the supervisor and other requests go on meanwhile.

use std::time::{Duration, Instant};

use actl_device::{ConnState, Device, DeviceError};

use crate::core::Daemon;
use crate::machine::DeviceState;
use crate::protocol::SetupStepKind;

/// How long `Authorize` waits for the "Allow USB debugging?" prompt to be accepted
const AUTHORIZE_WAIT: Duration = Duration::from_secs(60);
/// How often adb is asked meanwhile
const AUTHORIZE_POLL: Duration = Duration::from_secs(1);

/// The answer once the device is authorized (the protocol's `authorized`)
pub(crate) const AUTHORIZED: &str = "authorized";

/// What the user is to do on the phone
fn accept_prompt() -> &'static str {
    actl_l10n::tr!(
        "在手机上的「允许 USB 调试吗?」弹窗里勾选「一律允许使用这台计算机进行调试」,再点「允许」",
        "On the phone's “Allow USB debugging?” prompt, tick “Always allow from this computer”, then tap “Allow”"
    )
}

/// What one look at adb's state means for the wait
#[derive(Debug, PartialEq, Eq)]
enum Look {
    Authorized,
    /// The prompt hasn't been accepted yet (`unauthorized`, or `authorizing` for a moment)
    Waiting,
    /// No use waiting: why
    Fail(String),
}

fn look(state: actl_device::Result<ConnState>) -> actl_device::Result<Look> {
    Ok(match state {
        Ok(ConnState::Device) => Look::Authorized,
        Ok(ConnState::Unauthorized) => Look::Waiting,
        Ok(ConnState::Other(s)) if s == "authorizing" => Look::Waiting,
        Ok(ConnState::Offline) => Look::Fail(DeviceState::Offline { adb: "offline".into() }.describe()),
        Ok(ConnState::Other(s)) => Look::Fail(DeviceState::Offline { adb: s }.describe()),
        Err(DeviceError::NotConnected) => Look::Fail(DeviceState::Absent.describe()),
        Err(e) => return Err(e),
    })
}

impl Daemon {
    pub(crate) async fn setup_step(&self, serial: &str, step: SetupStepKind) -> crate::error::Result<String> {
        let _latch = self.select_latch.lock().await;
        if let Some(t) = self.tasks.active() {
            drop(t);
            return Err(actl_l10n::tr!(
                "有任务进行中，不做设置步骤；先停止任务",
                "A task is active, so the setup step wasn't done; stop the task first"
            )
            .into());
        }
        self.gate.check_open()?;
        let device = {
            let g = self.inner.lock().await;
            if !g.lease.as_ref().is_some_and(|l| l.is_for(serial)) {
                return Err(actl_l10n::trf!(
                    "这个实例没有在控制 {serial}，不能替它做设置",
                    "This instance doesn't control {serial}, so it can't do its setup"
                )
                .into());
            }
            g.device
                .clone()
                .filter(|d| d.serial.eq_ignore_ascii_case(serial))
                .ok_or(actl_l10n::tr!("手机未连接", "Phone not connected"))?
        };
        match step {
            SetupStepKind::Authorize => self.authorize(&device).await,
        }
    }

    /// Authorized: [`AUTHORIZED`]. Unauthorized: waits up to [`AUTHORIZE_WAIT`] for the prompt on the phone to be
    /// accepted. Offline or another state: why it can't be used
    async fn authorize(&self, device: &Device) -> crate::error::Result<String> {
        let deadline = Instant::now() + AUTHORIZE_WAIT;
        let mut asked = false;
        loop {
            match look(device.state().await)? {
                Look::Authorized => {
                    if asked {
                        self.log.log(&actl_l10n::log_trf!(
                            "{} 已允许 USB 调试",
                            "{} allowed USB debugging",
                            device.serial
                        ));
                        // the next round prepares it at once rather than at the next tick
                        self.wake.notify_one();
                    }
                    return Ok(AUTHORIZED.into());
                }
                Look::Fail(why) => return Err(why.into()),
                Look::Waiting if !asked => {
                    asked = true;
                    self.log.log(&actl_l10n::log_trf!(
                        "等待 {} 允许 USB 调试:{}",
                        "Waiting for {} to allow USB debugging: {}",
                        device.serial,
                        accept_prompt()
                    ));
                }
                Look::Waiting => {}
            }
            if Instant::now() >= deadline {
                return Err(actl_l10n::trf!(
                    "{} 秒内手机没有允许 USB 调试。{};没看到弹窗就重新插拔数据线,或在开发者选项里「撤消 USB 调试授权」后再试",
                    "The phone didn't allow USB debugging within {} s. {}; if no prompt shows, replug the cable, or use “Revoke USB debugging authorizations” in Developer options and try again",
                    AUTHORIZE_WAIT.as_secs(),
                    accept_prompt()
                )
                .into());
            }
            tokio::time::sleep(AUTHORIZE_POLL).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adb_states_map_to_waiting_or_why_not() {
        assert_eq!(look(Ok(ConnState::Device)).unwrap(), Look::Authorized);
        assert_eq!(look(Ok(ConnState::Unauthorized)).unwrap(), Look::Waiting);
        assert_eq!(look(Ok(ConnState::Other("authorizing".into()))).unwrap(), Look::Waiting);
        actl_l10n::with_lang(actl_l10n::Lang::En, || {
            let Look::Fail(why) = look(Ok(ConnState::Offline)).unwrap() else { panic!() };
            assert!(why.contains("offline"), "{why}");
            let Look::Fail(why) = look(Ok(ConnState::Other("recovery".into()))).unwrap() else { panic!() };
            assert!(why.contains("recovery"), "{why}");
            let Look::Fail(why) = look(Err(DeviceError::NotConnected)).unwrap() else { panic!() };
            assert!(why.contains("not connected"), "{why}");
        });
        assert!(look(Err(DeviceError::AdbUnavailable("x".into()))).is_err());
    }

    /// Only for the device this instance holds: without its lease nothing is asked of adb
    #[tokio::test]
    async fn only_the_device_held_is_set_up() {
        let (d, dir) = crate::core::tests::test_daemon("setup-not-held");
        let e = actl_l10n::scope(actl_l10n::Lang::En, d.setup_step("R5CT1234567", SetupStepKind::Authorize))
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("doesn't control R5CT1234567"), "{e}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
