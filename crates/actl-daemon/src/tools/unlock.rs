//! The phone as [`actl_unlock`] sees it: lock state from `dumpsys`, wake and dismiss through adb, the secret typed
//! with `input text` ([`Device::type_secret`]: no error or log line carries it). Always through adb shell, never the
//! scrcpy session: unlocking has to work before a session can be opened, a PIN shouldn't travel a path that may be
//! closed halfway, and the session's server output is never part of what unlocking reports.

use actl_device::{Button, Device};
use actl_ui::{Source, Tree, View};
use actl_unlock::{Screen, ScreenError, ScreenResult};

use super::*;

/// After unlocking, the keyguard slides away for about half a second: a tap during it is lost
pub(super) const UNLOCK_SETTLE: Duration = Duration::from_millis(700);

pub(super) struct AdbScreen {
    pub device: Device,
    /// The display's scale and size in points when last measured, for reading the keyguard's elements; without it
    /// they aren't read (the unlock flow then goes by the lock state alone)
    pub view: Option<(f64, ScreenSize)>,
}

/// A step that failed: unlocking tries again or stops, by its own rules
fn step(e: impl std::error::Error + Send + Sync + 'static) -> ScreenError {
    ScreenError::Step(Box::new(e))
}

/// The phone can't be looked at: unlocking takes it for not locked, the action that follows says why
fn unavailable(e: impl std::error::Error + Send + Sync + 'static) -> ScreenError {
    ScreenError::Unavailable(Box::new(e))
}

impl Screen for AdbScreen {
    async fn lock_state(&mut self) -> ScreenResult<actl_unlock::LockState> {
        let s = self.device.lock_state().await.map_err(|e| match e {
            // the phone answered, but not so the state can be told: never "not locked"
            e @ actl_device::DeviceError::Refused(_) => ScreenError::Unreadable(Box::new(e)),
            e => unavailable(e),
        })?;
        Ok(actl_unlock::LockState { awake: s.awake, locked: s.locked, secure: s.secure, sim: s.sim })
    }

    async fn wake(&mut self) -> ScreenResult<()> {
        self.device.wake().await.map_err(step)
    }

    async fn dismiss_keyguard(&mut self) -> ScreenResult<()> {
        self.device.dismiss_keyguard().await.map_err(step)
    }

    async fn enter_secret(&mut self, secret: &str) -> ScreenResult<()> {
        // a secret `input text` can't type is refused before anything is sent (`InvalidInput`). Every error of
        // `type_secret` names the step only, never the secret
        self.device.type_secret(secret).await.map_err(|e| match e {
            e @ actl_device::DeviceError::InvalidInput(_) => ScreenError::Other(Box::new(e)),
            e => step(e),
        })?;
        self.device.press(Button::Enter).await.map_err(step)
    }

    async fn elements(&mut self) -> ScreenResult<Vec<elements::Element>> {
        let Some((scale, screen)) = self.view else { return Ok(Vec::new()) };
        // a keyguard that never goes idle (a clock with seconds, a video wallpaper) has no tree: nothing to go by
        let Ok(xml) = self.device.ui_dump().await else { return Ok(Vec::new()) };
        let (src, _) = Source::from_uiautomator(&xml, scale);
        Ok(Tree::of(&src, View { screen, rotation: None }).elements)
    }
}
