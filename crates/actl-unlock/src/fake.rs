//! A fake Android phone for the unlock tests: a keyguard that is secure or not, a screen that may be dark, a PIN
//! entry that comes up when the keyguard is dismissed, and SystemUI's message line read from a uiautomator dump.
//!
//! - dismissing on a dark screen does nothing; a keyguard that isn't secure goes away, a secure one shows the entry
//!   (or goes away when a trust agent keeps the phone unlocked)
//! - a secret typed while the entry isn't up goes nowhere; the right one unlocks (after `slow_polls` more reads), a
//!   wrong one counts as a failed attempt and the message line says "Wrong PIN"
//! - every submit records whether this device's disabled record was on disk at that moment

use crate::{DeviceFlag, LockState, Screen, ScreenError, ScreenResult};

const PROMPT: &str = "Enter PIN";
const WRONG: &str = "Wrong PIN";
/// The scale the bouncer dump is read at
const SCALE: f64 = 3.0;
const SCREEN: actl_ui::ScreenSize = actl_ui::ScreenSize { width: 360.0, height: 780.0 };

/// What can go wrong, set by a test
#[derive(Debug, Default, Clone, Copy)]
pub struct Faults {
    /// The device can't be reached at all
    pub unavailable: bool,
    /// Dismissing a keyguard that isn't secure leaves it there
    pub dismiss_ignored: bool,
    /// A trust agent: dismissing a secure keyguard unlocks it
    pub trusted: bool,
    /// Typing fails (after the secret may have gone in: it is still taken)
    pub enter_fails: bool,
    /// Every lock state read after the submit fails
    pub unreadable_after_submit: bool,
    /// The screen can't be read
    pub elements_fail: bool,
    /// The lock state doesn't say whether the keyguard is secure
    pub secure_unknown: bool,
    /// The phone answers, but its lock state can't be read (every read)
    pub unreadable: bool,
    /// A SIM card asks for its PIN
    pub sim_locked: bool,
    /// The right secret unlocks only after this many more reads
    pub slow_polls: u32,
}

#[derive(Debug)]
pub struct FakePhone {
    pub pin: String,
    pub secure: bool,
    pub awake: bool,
    pub locked: bool,
    /// The PIN entry is up
    pub entry: bool,
    pub faults: Faults,
    pub submits: u32,
    pub failed_attempts: u32,
    pub dismissals: u32,
    pub wakes: u32,
    /// Whether the disabled record was on disk at each submit
    pub marker_at_submit: Vec<bool>,
    flag: DeviceFlag,
    message: &'static str,
    pending: Option<u32>,
}

impl FakePhone {
    /// A locked phone with the screen on and a PIN keyguard
    pub fn new(pin: &str, flag: DeviceFlag) -> Self {
        Self {
            pin: pin.to_owned(),
            secure: true,
            awake: true,
            locked: true,
            entry: false,
            faults: Faults::default(),
            submits: 0,
            failed_attempts: 0,
            dismissals: 0,
            wakes: 0,
            marker_at_submit: Vec::new(),
            flag,
            message: PROMPT,
            pending: None,
        }
    }

    fn unavailable(&self) -> ScreenResult<()> {
        if self.faults.unavailable { Err(ScreenError::Unavailable("adb: device offline".into())) } else { Ok(()) }
    }

    /// SystemUI's bouncer as `uiautomator dump` shows it, with the current message
    fn bouncer_dump(&self) -> String {
        format!(
            r#"<hierarchy rotation="0"><node class="android.widget.FrameLayout" package="com.android.systemui" bounds="[0,0][1080,2340]">
  <node class="android.widget.TextView" resource-id="com.android.systemui:id/bouncer_message_area" text="{}" package="com.android.systemui" bounds="[100,500][980,600]"/>
  <node class="android.widget.EditText" resource-id="com.android.systemui:id/pinEntry" password="true" package="com.android.systemui" bounds="[100,800][980,900]"/>
</node></hierarchy>"#,
            self.message
        )
    }
}

impl Screen for FakePhone {
    async fn lock_state(&mut self) -> ScreenResult<LockState> {
        self.unavailable()?;
        if self.faults.unreadable_after_submit && self.submits > 0 {
            return Err(ScreenError::Unreadable("dumpsys window: no keyguard state in the answer".into()));
        }
        if self.faults.unreadable {
            return Err(ScreenError::Unreadable("dumpsys: no keyguard state in the answer".into()));
        }
        if let Some(n) = self.pending {
            if n == 0 {
                self.pending = None;
                self.locked = false;
            } else {
                self.pending = Some(n - 1);
            }
        }
        let secure = (!self.faults.secure_unknown).then_some(self.secure);
        Ok(LockState { awake: self.awake, locked: self.locked, secure, sim: self.faults.sim_locked })
    }

    async fn wake(&mut self) -> ScreenResult<()> {
        self.unavailable()?;
        self.wakes += 1;
        self.awake = true;
        Ok(())
    }

    async fn dismiss_keyguard(&mut self) -> ScreenResult<()> {
        self.unavailable()?;
        self.dismissals += 1;
        if !self.awake || !self.locked {
            return Ok(());
        }
        match (self.secure, self.faults.trusted) {
            (false, _) if !self.faults.dismiss_ignored => self.locked = false,
            (false, _) => {}
            (true, true) => self.locked = false,
            (true, false) => self.entry = true,
        }
        Ok(())
    }

    async fn enter_secret(&mut self, secret: &str) -> ScreenResult<()> {
        self.unavailable()?;
        self.submits += 1;
        self.marker_at_submit.push(self.flag.is_disabled());
        if self.entry {
            if secret == self.pin {
                match self.faults.slow_polls {
                    0 => self.locked = false,
                    n => self.pending = Some(n),
                }
                self.entry = false;
            } else {
                self.failed_attempts += 1;
                self.message = WRONG;
            }
        }
        if self.faults.enter_fails {
            // the worst a layer below could do: the command, secret and all, in the error's text
            return Err(ScreenError::Step(format!("Timed out: run on the phone: input text {secret}").into()));
        }
        Ok(())
    }

    async fn elements(&mut self) -> ScreenResult<Vec<actl_ui::Element>> {
        self.unavailable()?;
        if self.faults.elements_fail {
            return Err(ScreenError::Step("uiautomator: could not get idle state".into()));
        }
        if !(self.locked && self.entry) {
            return Ok(Vec::new());
        }
        let (src, _) = actl_ui::Source::from_uiautomator(&self.bouncer_dump(), SCALE);
        Ok(actl_ui::Tree::of(&src, SCREEN).elements)
    }
}
