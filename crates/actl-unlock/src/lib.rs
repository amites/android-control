//! Auto-unlock of an Android lock screen with a stored PIN or password (off by default: it needs a passcode file).
//!
//! The rules:
//! 1. Ask the device for the lock state (the device layer reads `dumpsys`). Not reachable, or not locked: nothing
//!    to do. A dark screen is woken first either way, so what follows sees the screen. A state the device answered
//!    but that can't be read ([`ScreenError::Unreadable`]: no positive evidence of the keyguard showing or not) is
//!    [`Outcome::StateUnknown`]: nothing is touched and no passcode is typed, whether one is configured or not; the
//!    action that follows runs on whatever is on the screen (on a lock screen it fails, and says so).
//! 2. A SIM card asking for its PIN shows its own entry first: nothing is typed there ([`UnlockError::SimLocked`]).
//! 3. A keyguard that is not secure (swipe only) is dismissed; no passcode is needed for it.
//! 4. A secure keyguard needs the passcode. Before anything is touched it must be usable: configured, a PIN or
//!    password (4 or more printable ASCII characters; pattern locks can't be typed), and auto-unlock not disabled by
//!    an earlier failure. Dismissing it brings up the PIN / password entry (or unlocks it outright when a trust agent
//!    keeps the phone unlocked).
//! 5. The passcode is submitted **once**. Before that, this device's durable "disabled" record is written (on disk,
//!    `disable.rs`): it is removed only when the phone is confirmed unlocked. A wrong passcode, an error while
//!    entering it, an unreadable result, a crash or a power cut all leave auto-unlock disabled until someone runs
//!    `unlock-reset`, so a wrong passcode is never entered a second time and failed attempts can't pile up towards a
//!    lockout or a wipe.
//! 6. The result is polled for [`Timing::unlock_confirm`]. A keyguard message that changed after the submit ("Wrong
//!    PIN", "Try again in 30 seconds") ends the wait early; a phone still locked when the time is up counts as a wrong
//!    passcode too. Only a read that positively says "not locked" counts as unlocked: an unreadable state is no
//!    answer, and with no answer at all the attempt is uncertain (the record stays).
//!
//! The passcode never appears in an error, a log line or the disabled record: what failed while it was being typed is
//! described by a fixed text and the [`ScreenErrorKind`] alone, never by the error's own text (which the layer below
//! may have built from the command that typed it).
//!
//! The first unlock after a reboot works the same way (Android asks for the PIN, not biometrics), as long as the
//! device layer can reach the phone.

use std::path::PathBuf;
use std::time::Duration;

use actl_ui as elements;

mod disable;
pub mod durable;

pub use disable::{DeviceFlag, DisableStore, Migration, Reset};

/// Why a step on the screen didn't happen. Each holds the error as it came (adb's, the daemon's), shown as it is,
/// except for an error of [`Screen::enter_secret`]: only its [`ScreenErrorKind`] is ever shown
#[derive(Debug, thiserror::Error)]
pub enum ScreenError {
    /// The phone can't be reached to look (adb gone, device offline): unlocking takes it for not locked and leaves
    /// the error to the next call
    #[error(transparent)]
    Unavailable(Box<dyn std::error::Error + Send + Sync>),
    /// The phone answered, but its lock state can't be told from the answer (no positive evidence either way)
    #[error(transparent)]
    Unreadable(Box<dyn std::error::Error + Send + Sync>),
    /// A step failed (a key event, a read)
    #[error(transparent)]
    Step(Box<dyn std::error::Error + Send + Sync>),
    /// Anything else: unlocking stops with it
    #[error(transparent)]
    Other(Box<dyn std::error::Error + Send + Sync>),
}

pub type ScreenResult<T> = std::result::Result<T, ScreenError>;

/// What kind of [`ScreenError`] it was, without its text: what may be said of an error raised while the passcode was
/// being typed
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenErrorKind {
    Unavailable,
    Unreadable,
    Step,
    Other,
}

impl ScreenError {
    pub fn kind(&self) -> ScreenErrorKind {
        match self {
            Self::Unavailable(_) => ScreenErrorKind::Unavailable,
            Self::Unreadable(_) => ScreenErrorKind::Unreadable,
            Self::Step(_) => ScreenErrorKind::Step,
            Self::Other(_) => ScreenErrorKind::Other,
        }
    }
}

impl std::fmt::Display for ScreenErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => actl_l10n::tr!("连不上手机", "the phone couldn't be reached"),
            Self::Unreadable => actl_l10n::tr!("读不懂手机的回答", "the phone's answer couldn't be read"),
            Self::Step => actl_l10n::tr!("手机上的一步失败或超时", "a step on the phone failed or timed out"),
            Self::Other => actl_l10n::tr!("意外的错误", "an unexpected error"),
        })
    }
}

/// When an attempt became uncertain, and what kind of error made it so (never the error's text)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uncertainty {
    /// Typing the passcode or pressing Enter failed: whether it was submitted isn't known
    Entering(ScreenErrorKind),
    /// After the submit, not one read of the lock state gave an answer
    Confirming(ScreenErrorKind),
}

impl std::fmt::Display for Uncertainty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Entering(k) => write!(
                f,
                "{}",
                actl_l10n::trf!(
                    "输入密码时出错：{k}，不知道是否已提交",
                    "error while typing it: {k}; it may or may not have been submitted"
                )
            ),
            Self::Confirming(k) => write!(
                f,
                "{}",
                actl_l10n::trf!("输入后读不到锁屏状态：{k}", "the lock state couldn't be read after it: {k}")
            ),
        }
    }
}
/// What the device says about its screen and keyguard
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockState {
    /// The screen is on
    pub awake: bool,
    /// The keyguard is showing
    pub locked: bool,
    /// The keyguard needs a credential (PIN, password, pattern); None when the device doesn't say
    pub secure: Option<bool>,
    /// A SIM card asks for its PIN or PUK: its entry comes first, and the phone's passcode must not be typed there
    pub sim: bool,
}

/// What unlocking needs of the phone. The daemon implements it over adb; each implementation says what its errors
/// are ([`ScreenError`])
#[allow(async_fn_in_trait)]
pub trait Screen {
    async fn lock_state(&mut self) -> ScreenResult<LockState>;
    /// Turns the screen on (`KEYCODE_WAKEUP`)
    async fn wake(&mut self) -> ScreenResult<()>;
    /// Swipe up / `wm dismiss-keyguard`: dismisses a keyguard that isn't secure, brings up the PIN or password entry
    /// on one that is
    async fn dismiss_keyguard(&mut self) -> ScreenResult<()>;
    /// Types the secret into the focused keyguard field (digits or an ASCII password) and confirms it with Enter.
    /// Called at most once per [`ensure_unlocked`]. Its error should not carry the secret (the daemon's says what
    /// failed only); [`ensure_unlocked`] shows its kind alone regardless
    async fn enter_secret(&mut self, secret: &str) -> ScreenResult<()>;
    /// The elements on the screen, for the keyguard's message ([`actl_ui::keyguard_message`]): it tells a rejected
    /// passcode from a slow unlock. Empty when the screen can't be read
    async fn elements(&mut self) -> ScreenResult<Vec<elements::Element>>;
}

#[derive(Debug, thiserror::Error)]
pub enum UnlockError {
    #[error("{}", actl_l10n::tr!("手机已锁屏，且没有配置锁屏密码，需要人工解锁", "The phone is locked and no passcode is configured; unlock it by hand"))]
    NoPasscode,
    #[error("{}", actl_l10n::tr!("自动解锁只支持至少 4 位、由可打印 ASCII 字符组成的 PIN 或密码；图案锁无法自动输入", "Auto-unlock only supports a PIN or password of at least 4 printable ASCII characters; a pattern lock can't be entered automatically"))]
    UnsupportedSecret,
    #[error("{}", actl_l10n::tr!("手机已锁屏；自动解锁之前失败过已停用，请人工解锁、核对密码后运行 android-control unlock-reset", "The phone is locked; auto-unlock was disabled after an earlier failure. Unlock it by hand, check the passcode, then run android-control unlock-reset"))]
    Disabled,
    /// A keyguard without a passcode that didn't go away: nothing was entered
    #[error("{}", actl_l10n::tr!("锁屏界面关不掉（没有输入密码），需要人工解锁", "The lock screen didn't go away when dismissed (no passcode was entered); unlock it by hand"))]
    KeyguardStuck,
    /// Still locked after the one submit: the disabled record stays
    #[error("{}", actl_l10n::tr!("输入密码后手机仍锁着，自动解锁已停用（防止输错次数累计）；请核对密码、人工解锁后运行 android-control unlock-reset", "The phone is still locked after entering the passcode; auto-unlock is now disabled (so wrong attempts don't pile up). Check the passcode, unlock by hand, then run android-control unlock-reset"))]
    WrongPasscode,
    /// An error while or after submitting: whether it was taken can't be told, so the disabled record stays
    #[error("{}", actl_l10n::trf!("输入密码途中出错（{0}），无法确认结果，自动解锁已停用（防止输错次数累计）；请人工解锁、核对密码后运行 android-control unlock-reset", "Error while entering the passcode ({0}); the result can't be confirmed, so auto-unlock is now disabled (so wrong attempts don't pile up). Unlock it by hand, check the passcode, then run android-control unlock-reset", .0))]
    Uncertain(Uncertainty),
    /// The keyguard asks for a SIM card's PIN or PUK: nothing was typed (the phone's passcode would count as a wrong
    /// SIM PIN there)
    #[error("{}", actl_l10n::tr!("手机在要 SIM 卡的 PIN（或 PUK），没有输入锁屏密码；请人工解锁 SIM 卡", "The phone asks for the SIM card's PIN (or PUK), so the passcode wasn't typed; unlock the SIM by hand"))]
    SimLocked,
    #[error(transparent)]
    Screen(#[from] ScreenError),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, UnlockError>;

/// How long each step waits. The defaults suit real phones; tests set them near zero
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// After waking the screen, before reading the state again
    pub wake_settle: Duration,
    /// After dismissing the keyguard: its animation, and the PIN entry coming up
    pub dismiss_settle: Duration,
    /// How long a submitted passcode may take to unlock
    pub unlock_confirm: Duration,
    /// Between reads while waiting for the result
    pub poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            wake_settle: Duration::from_millis(500),
            dismiss_settle: Duration::from_millis(1000),
            unlock_confirm: Duration::from_secs(5),
            poll: Duration::from_millis(300),
        }
    }
}

/// Android's shortest PIN or password
const MIN_SECRET_LEN: usize = 4;

/// No `Debug`: nothing here is secret (the passcode stays in its file until it is typed), but a derive would invite
/// adding what is
pub struct UnlockConfig {
    /// The PIN or password, alone in the file (a trailing newline is ignored)
    pub passcode_file: PathBuf,
    /// This device's record of auto-unlock disabled after a failure
    pub disabled: DeviceFlag,
    pub timing: Timing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Wasn't locked, or the phone can't be reached (left to the next call)
    NotLocked,
    Unlocked,
    /// The phone answered but its lock state couldn't be read: nothing was touched, no passcode typed (see the
    /// crate's rule 1)
    StateUnknown,
}

impl UnlockConfig {
    pub fn enabled(&self) -> bool {
        self.passcode_file.is_file()
    }

    pub fn disabled_by_failure(&self) -> bool {
        self.disabled.is_disabled()
    }
}

/// Unlocks the phone if it is locked (see the crate's rules)
pub async fn ensure_unlocked<D: Screen>(d: &mut D, cfg: &UnlockConfig) -> Result<Outcome> {
    let t = &cfg.timing;
    let mut st = match first_read(d.lock_state().await)? {
        Ok(s) => s,
        Err(outcome) => return Ok(outcome),
    };
    if !st.awake {
        d.wake().await?;
        tokio::time::sleep(t.wake_settle).await;
        match first_read(d.lock_state().await)? {
            Ok(s) => st = s,
            Err(outcome) => return Ok(outcome),
        }
    }
    if !st.locked {
        return Ok(Outcome::NotLocked);
    }
    if st.sim {
        return Err(UnlockError::SimLocked);
    }
    // a keyguard that may be secure isn't touched on a device disabled by an earlier failure
    if st.secure != Some(false) && cfg.disabled_by_failure() {
        return Err(UnlockError::Disabled);
    }
    // a secure keyguard: whether the passcode can be used is known before anything is touched
    let mut secret = if st.secure == Some(true) { Some(secret(cfg)?) } else { None };
    d.dismiss_keyguard().await?;
    tokio::time::sleep(t.dismiss_settle).await;
    let st = d.lock_state().await?;
    if !st.locked {
        return Ok(Outcome::Unlocked);
    }
    if st.sim {
        return Err(UnlockError::SimLocked);
    }
    if st.secure == Some(false) {
        return Err(UnlockError::KeyguardStuck);
    }
    let secret = match secret.take() {
        Some(s) => s,
        None => self::secret(cfg)?,
    };
    // what the keyguard says before the submit: a different message after it is the answer
    let before = d.elements().await.ok().and_then(|els| elements::keyguard_message(&els));
    // written before the submit and removed only once unlocked: a crash, an error or a wrong passcode from here on
    // leaves auto-unlock disabled, never retried. Claimed atomically: of two attempts on one device at once, only one
    // gets here
    let claimed = cfg.disabled.claim(actl_l10n::tr!(
        "正在输入密码，未确认结果（若长期存在：上次输入中途出错或进程退出）",
        "entering the passcode, result not confirmed (if this persists: the last attempt failed midway or the process exited)"
    ))?;
    if !claimed {
        return Err(UnlockError::Disabled);
    }
    let entered = d.enter_secret(secret.as_str()).await;
    drop(secret);
    if let Err(e) = entered {
        // the error's own text may quote what was typed: only its kind is kept, here and everywhere after
        let u = Uncertainty::Entering(e.kind());
        drop(e);
        let why = u.to_string();
        let _ = cfg.disabled.disable(&why);
        return Err(UnlockError::Uncertain(u));
    }
    match confirm(d, t, before).await {
        Verdict::Unlocked => {
            if let Err(e) = cfg.disabled.clear() {
                tracing::warn!(
                    "{}",
                    actl_l10n::log_trf!(
                        "撤掉停用记录时出错，没有确认落盘（这台可能已恢复，也可能仍停用，下次启动会核对）：{e}",
                        "Removing the disabled record failed before it was confirmed on disk (this device may be enabled or still disabled; checked again at the next start): {e}"
                    )
                );
            }
            Ok(Outcome::Unlocked)
        }
        Verdict::Rejected(message) => {
            let why = match &message {
                Some(m) => actl_l10n::trf!(
                    "输入密码后仍锁着，锁屏提示：{m}",
                    "still locked after entering the passcode, the lock screen says: {m}"
                ),
                None => actl_l10n::tr!("输入密码后仍锁着", "still locked after entering the passcode").to_owned(),
            };
            tracing::warn!("{}", actl_l10n::log_trf!("自动解锁失败：{why}", "Auto-unlock failed: {why}"));
            let _ = cfg.disabled.disable(&why);
            Err(UnlockError::WrongPasscode)
        }
        Verdict::Unreadable(kind) => {
            let u = Uncertainty::Confirming(kind);
            let why = u.to_string();
            let _ = cfg.disabled.disable(&why);
            Err(UnlockError::Uncertain(u))
        }
    }
}

/// A state read before anything is touched: the phone out of reach is [`Outcome::NotLocked`] (the next call reports
/// it), a state that can't be read [`Outcome::StateUnknown`]; either way unlocking ends there
fn first_read(r: ScreenResult<LockState>) -> Result<std::result::Result<LockState, Outcome>> {
    match r {
        Ok(s) => Ok(Ok(s)),
        Err(ScreenError::Unavailable(_)) => Ok(Err(Outcome::NotLocked)),
        Err(ScreenError::Unreadable(_)) => Ok(Err(Outcome::StateUnknown)),
        Err(e) => Err(e.into()),
    }
}

/// The passcode while it is held: wiped when dropped, and no `Debug` or `Display`
struct Secret(String);

impl Secret {
    fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.iter_mut().for_each(|b| *b = 0);
        std::hint::black_box(&bytes);
    }
}

/// The passcode, or why it can't be used (disabled, not configured, not something that can be typed)
fn secret(cfg: &UnlockConfig) -> Result<Secret> {
    if cfg.disabled_by_failure() {
        return Err(UnlockError::Disabled);
    }
    let raw = Secret(std::fs::read_to_string(&cfg.passcode_file).map_err(|_| UnlockError::NoPasscode)?);
    // only the line break an editor adds: spaces may be part of a password
    let s = raw.as_str().trim_end_matches(['\n', '\r']);
    if s.is_empty() {
        return Err(UnlockError::NoPasscode);
    }
    // `input text` types printable ASCII; anything else (a pattern written as arrows, accented letters, a second
    // line) can't be entered as it is meant
    if s.len() < MIN_SECRET_LEN || !s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return Err(UnlockError::UnsupportedSecret);
    }
    Ok(Secret(s.to_owned()))
}

/// The result of the one submit
enum Verdict {
    Unlocked,
    /// Still locked: with the keyguard's new message when it showed one
    Rejected(Option<String>),
    /// Not a single read of the lock state succeeded after the submit: what kind of error the last one was
    Unreadable(ScreenErrorKind),
}

/// Polls for the result. Only a read that says "not locked" counts as unlocked (the device layer gives one only on
/// positive evidence); a read that fails, unreadable included, is no answer
async fn confirm<D: Screen>(d: &mut D, t: &Timing, before: Option<String>) -> Verdict {
    let deadline = tokio::time::Instant::now() + t.unlock_confirm;
    let mut read = false;
    let mut last_err = None;
    loop {
        tokio::time::sleep(t.poll).await;
        match d.lock_state().await {
            Ok(s) if !s.locked => return Verdict::Unlocked,
            Ok(_) => {
                read = true;
                // the keyguard answered ("Wrong PIN", a lockout countdown): no slow unlock to wait for
                let now = d.elements().await.ok().and_then(|els| elements::keyguard_message(&els));
                if now.is_some() && now != before {
                    return Verdict::Rejected(now);
                }
            }
            Err(e) => last_err = Some(e.kind()),
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
    }
    match (read, last_err) {
        (false, Some(e)) => Verdict::Unreadable(e),
        _ => Verdict::Rejected(None),
    }
}

#[cfg(test)]
mod fake;

#[cfg(test)]
mod tests;
