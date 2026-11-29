//! The buttons: Home, Back, Recents, Enter, volume, and turning the screen off

use super::*;

/// What `button` may be, for the refusal of anything else
const BUTTONS: &str = "home / back / recents / enter / volume_up / volume_down / lock";
/// Between two looks at whether the screen went off
const LOCK_POLL: Duration = Duration::from_millis(200);

impl Daemon {
    /// `watched` is taken for the request's sake ([`actl_protocol::WATCHED`]); Android's buttons work over dialogs,
    /// so nothing is looked for before pressing. The flag in the answer (a dialog was reported) is always false
    pub(crate) async fn press_button(
        &self,
        g: &mut Inner,
        button: &str,
        _watched: bool,
    ) -> crate::error::Result<(String, bool)> {
        let b = Button::parse(button).ok_or_else(|| {
            Error::preflight(actl_l10n::trf!("button 只能是 {BUTTONS}", "button must be one of {BUTTONS}"))
        })?;
        let device = self.ready_device(g).map_err(Error::preflight)?;
        if matches!(b, Button::Lock) {
            return self.lock_screen(g, &device).await.map(|t| (t, false));
        }
        // the volume keys work on a locked phone and shouldn't type a PIN for it. Enter submits what a keyguard's
        // entry holds: on a phone whose lock state can't be read it is held to the text rules
        let feeds = if b == Button::Enter { Feeds::Text } else { Feeds::Nothing };
        if !matches!(b, Button::VolumeUp | Button::VolumeDown) {
            self.ensure_unlocked_for(g, feeds).await.map_err(Error::preflight)?;
        }
        let via = Box::pin(self.act(g, Gesture::Key(b.keycode()))).await?;
        // Home, Back and Recents can leave an app that was turned: the display is measured again
        g.dev.metrics = None;
        let name = b.name();
        Ok((
            match via {
                Via::Live => actl_l10n::trf!("已按 {name}", "Pressed {name}"),
                Via::Shell => actl_l10n::trf!("已按 {name}(经 adb shell)", "Pressed {name} (via adb shell)"),
            },
            false,
        ))
    }

    /// Turns the screen off with the power key. A screen that is already off is left alone: the key would turn it on.
    /// Whether the keyguard comes at once or a few seconds later is the phone's setting ("Lock after screen timeout").
    ///
    /// Only whether the screen is on matters here, so it is read from `dumpsys power` alone
    /// ([`Device::screen_awake`]): this works on a phone whose keyguard state can't be read. When even that doesn't
    /// say, nothing is pressed (the key would turn a dark screen on) and the answer says the state is unknown
    pub(super) async fn lock_screen(&self, g: &mut Inner, device: &Device) -> crate::error::Result<String> {
        match device.screen_awake().await {
            Ok(Some(false)) => return self.locked_now(g, false),
            Ok(Some(true)) => {}
            // can't tell whether it is on: pressing could just as well turn it on
            Ok(None) => {
                return Err(Error::preflight(actl_l10n::tr!(
                    "这台手机的 dumpsys 没说屏幕是亮是灭(格式不认识),没有按电源键(熄屏时按会点亮);截图看看,亮着的话手动按电源键",
                    "This phone's dumpsys doesn't say whether the screen is on (its format isn't recognised), so the power key wasn't pressed (it would turn a dark screen on); take a screenshot, and if the screen is on press the power key by hand"
                )));
            }
            Err(e) => {
                return Err(Error::preflight(actl_l10n::trf!(
                    "查不到屏幕是亮是灭,没有按电源键(熄屏时按会点亮):{e}",
                    "Couldn't find out whether the screen is on, so the power key wasn't pressed (it would turn a dark screen on): {e}"
                )));
            }
        }
        Box::pin(self.act(g, Gesture::Key(Button::Lock.keycode()))).await?;
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            if matches!(device.screen_awake().await, Ok(Some(false))) {
                return self.locked_now(g, true);
            }
            if Instant::now() >= deadline {
                // sent, and the phone didn't go dark: said as it is, the caller can look
                g.dev.last_lock = Some(Instant::now());
                return Ok(actl_l10n::trf!(
                    "已按电源键,但 {} 秒后屏幕还亮着,先截图看看",
                    "Pressed the power key, but the screen is still on after {} s; take a screenshot",
                    LOCK_WAIT.as_secs()
                ));
            }
            tokio::time::sleep(LOCK_POLL).await;
        }
    }

    /// The screen is off. `pressed`: by the key just now (auto-unlock then waits out the transition, [`LOCK_SETTLE`])
    pub(super) fn locked_now(&self, g: &mut Inner, pressed: bool) -> crate::error::Result<String> {
        if pressed {
            g.dev.last_lock = Some(Instant::now());
        }
        g.elements_cache = None;
        Ok(if pressed {
            actl_l10n::tr!("已熄屏锁定", "Screen off (locked)").into()
        } else {
            actl_l10n::tr!(
                "屏幕本来就是熄灭的,没有按电源键",
                "The screen was already off; the power key wasn't pressed"
            )
            .into()
        })
    }
}
