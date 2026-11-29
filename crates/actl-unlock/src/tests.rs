use std::time::{Duration, Instant};

use super::fake::{FakePhone, Faults};
use super::*;

const PIN: &str = "123456";
const DEVICE: &str = "TEST-DEVICE";

/// A configuration in a directory of its own, with `passcode` in the passcode file (none: no file)
struct Setup {
    cfg: UnlockConfig,
    dir: PathBuf,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn setup(passcode: Option<&str>) -> Setup {
    let dir = std::env::temp_dir().join(format!("actl-unlock-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    if let Some(p) = passcode {
        std::fs::write(dir.join("passcode"), p).unwrap();
    }
    let timing = Timing {
        wake_settle: Duration::ZERO,
        dismiss_settle: Duration::ZERO,
        unlock_confirm: Duration::from_millis(30),
        poll: Duration::from_millis(1),
    };
    // the daemon's layout: the records and the shadow in different directories. Side by side they would be one
    // name on a case-insensitive file system (macOS)
    let store = DisableStore::new(dir.join("secrets/unlock-disabled"), dir.join("logs/UNLOCK-DISABLED"));
    Setup { cfg: UnlockConfig { passcode_file: dir.join("passcode"), disabled: store.device(DEVICE), timing }, dir }
}

fn phone(s: &Setup) -> FakePhone {
    FakePhone::new(PIN, s.cfg.disabled.clone())
}

#[tokio::test]
async fn the_right_pin_unlocks_with_one_submit_and_leaves_auto_unlock_on() {
    let s = setup(Some("123456\n"));
    let mut p = phone(&s);
    assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::Unlocked);
    assert!(!p.locked);
    assert_eq!((p.submits, p.failed_attempts, p.dismissals), (1, 0, 1));
    assert!(!s.cfg.disabled_by_failure(), "the record written for the attempt is gone");
}

/// The record is on disk before the secret goes in: a crash during the submit leaves auto-unlock disabled
#[tokio::test]
async fn the_disabled_record_is_written_before_the_submit() {
    let s = setup(Some(PIN));
    let mut p = phone(&s);
    ensure_unlocked(&mut p, &s.cfg).await.unwrap();
    assert_eq!(p.marker_at_submit, [true]);
}

#[tokio::test]
async fn a_phone_that_isnt_locked_is_left_alone() {
    let s = setup(Some(PIN));
    let mut p = phone(&s);
    p.locked = false;
    assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::NotLocked);
    assert_eq!((p.dismissals, p.submits, p.wakes), (0, 0, 0));
    // a dark screen without a keyguard is only woken
    p.awake = false;
    assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::NotLocked);
    assert_eq!((p.wakes, p.dismissals, p.submits), (1, 0, 0));
}

#[tokio::test]
async fn an_unreachable_phone_is_taken_for_not_locked() {
    let s = setup(Some(PIN));
    let mut p = phone(&s);
    p.faults = Faults { unavailable: true, ..Faults::default() };
    assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::NotLocked);
    assert_eq!(p.submits, 0);
}

#[tokio::test]
async fn a_dark_locked_screen_is_woken_before_the_keyguard_is_dismissed() {
    let s = setup(Some(PIN));
    let mut p = phone(&s);
    p.awake = false;
    assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::Unlocked);
    assert_eq!((p.wakes, p.submits), (1, 1));
}

#[tokio::test]
async fn a_keyguard_that_isnt_secure_needs_no_passcode() {
    let s = setup(None);
    let mut p = phone(&s);
    p.secure = false;
    assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::Unlocked);
    assert_eq!((p.submits, p.dismissals), (0, 1));
    assert!(!s.cfg.disabled_by_failure());
}

#[tokio::test]
async fn a_keyguard_that_isnt_secure_and_stays_is_stuck_not_wrong() {
    let s = setup(Some(PIN));
    let mut p = phone(&s);
    p.secure = false;
    p.faults.dismiss_ignored = true;
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::KeyguardStuck)));
    assert_eq!(p.submits, 0, "no passcode for a keyguard that doesn't ask for one");
    assert!(!s.cfg.disabled_by_failure());
}

#[tokio::test]
async fn a_trust_agent_unlocks_on_dismiss_without_the_passcode() {
    let s = setup(Some(PIN));
    let mut p = phone(&s);
    p.faults.trusted = true;
    assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::Unlocked);
    assert_eq!(p.submits, 0);
    assert!(!s.cfg.disabled_by_failure());
}

#[tokio::test]
async fn a_wrong_pin_is_entered_once_then_auto_unlock_is_disabled() {
    let s = setup(Some("654321"));
    let mut p = phone(&s);
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::WrongPasscode)));
    assert_eq!((p.submits, p.failed_attempts), (1, 1));
    assert!(s.cfg.disabled_by_failure());
    // never again until unlock-reset: not even the keyguard is touched
    let dismissals = p.dismissals;
    for _ in 0..3 {
        assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::Disabled)));
    }
    assert_eq!((p.submits, p.failed_attempts, p.dismissals), (1, 1, dismissals));
    // unlock-reset re-enables it
    let store = DisableStore::new(s.dir.join("secrets/unlock-disabled"), s.dir.join("logs/UNLOCK-DISABLED"));
    assert_eq!(store.reset(DEVICE).unwrap(), Reset::Cleared);
    assert!(!s.cfg.disabled_by_failure());
}

/// The keyguard's "Wrong PIN" ends the wait: no need to sit out the whole confirmation time
#[tokio::test]
async fn the_keyguards_answer_ends_the_wait_early() {
    let mut s = setup(Some("654321"));
    s.cfg.timing.unlock_confirm = Duration::from_secs(10);
    let mut p = phone(&s);
    let started = Instant::now();
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::WrongPasscode)));
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[tokio::test]
async fn a_slow_unlock_within_the_time_is_unlocked() {
    let mut s = setup(Some(PIN));
    s.cfg.timing.unlock_confirm = Duration::from_secs(5);
    let mut p = phone(&s);
    p.faults.slow_polls = 5;
    assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::Unlocked);
    assert_eq!(p.submits, 1);
    assert!(!s.cfg.disabled_by_failure());
}

/// Still locked when the time is up, though the keyguard said nothing: counted as wrong, never submitted again
#[tokio::test]
async fn still_locked_after_the_time_is_wrong_and_disabled() {
    let s = setup(Some(PIN));
    let mut p = phone(&s);
    p.faults.slow_polls = 100_000;
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::WrongPasscode)));
    assert_eq!(p.submits, 1);
    assert!(s.cfg.disabled_by_failure());
}

#[tokio::test]
async fn a_screen_that_cant_be_read_doesnt_hide_a_wrong_pin() {
    let s = setup(Some("654321"));
    let mut p = phone(&s);
    p.faults.elements_fail = true;
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::WrongPasscode)));
    assert_eq!(p.submits, 1);
    assert!(s.cfg.disabled_by_failure());
}

#[tokio::test]
async fn an_unreadable_result_is_uncertain_and_stays_disabled() {
    let s = setup(Some(PIN));
    let mut p = phone(&s);
    p.faults.unreadable_after_submit = true;
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::Uncertain(_))));
    assert!(s.cfg.disabled_by_failure(), "the phone may well be unlocked, but that can't be told");
    assert_eq!(p.submits, 1);
}

#[tokio::test]
async fn an_error_while_typing_is_uncertain_and_stays_disabled() {
    let s = setup(Some("654321"));
    let mut p = phone(&s);
    p.faults.enter_fails = true;
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::Uncertain(_))));
    assert!(s.cfg.disabled_by_failure());
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::Disabled)));
    assert_eq!(p.submits, 1);
}

#[tokio::test]
async fn a_device_disabled_earlier_is_not_attempted() {
    let s = setup(Some(PIN));
    s.cfg.disabled.disable("still locked after entering the passcode").unwrap();
    let mut p = phone(&s);
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::Disabled)));
    assert_eq!((p.dismissals, p.submits), (0, 0));
    assert!(p.locked);
}

#[tokio::test]
async fn a_secure_keyguard_without_a_passcode_is_left_alone() {
    let s = setup(None);
    let mut p = phone(&s);
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::NoPasscode)));
    assert_eq!((p.dismissals, p.submits), (0, 0));
    assert!(!s.cfg.disabled_by_failure());
}

/// Whether the keyguard is secure isn't known: dismissing it shows, and still locked it needs the passcode
#[tokio::test]
async fn an_unknown_keyguard_is_dismissed_first() {
    let s = setup(None);
    let mut p = phone(&s);
    p.faults.secure_unknown = true;
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::NoPasscode)));
    assert_eq!((p.dismissals, p.submits), (1, 0));
    // with a passcode it is unlocked
    let s = setup(Some(PIN));
    let mut p = phone(&s);
    p.faults.secure_unknown = true;
    assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::Unlocked);
    // and one that wasn't secure needs nothing
    let s = setup(None);
    let mut p = phone(&s);
    p.secure = false;
    p.faults.secure_unknown = true;
    assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::Unlocked);
}

#[tokio::test]
async fn only_a_pin_or_password_that_can_be_typed_is_used() {
    for bad in ["123", "", "\n", "↑→↓←", "pässword", "12\t34", "1234\nmore"] {
        let s = setup(Some(bad));
        let mut p = phone(&s);
        let r = ensure_unlocked(&mut p, &s.cfg).await;
        assert!(matches!(r, Err(UnlockError::UnsupportedSecret | UnlockError::NoPasscode)), "{bad:?}: {r:?}");
        assert_eq!((p.dismissals, p.submits), (0, 0), "{bad:?}");
        assert!(!s.cfg.disabled_by_failure());
    }
    // a password with spaces and symbols is typed as it is, the file's line break isn't
    let s = setup(Some("open sesame #1\r\n"));
    let mut p = FakePhone::new("open sesame #1", s.cfg.disabled.clone());
    assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::Unlocked);
}

#[test]
fn errors_say_what_to_do_in_both_languages() {
    for e in [UnlockError::WrongPasscode, UnlockError::Disabled] {
        let en = actl_l10n::with_lang(actl_l10n::Lang::En, || e.to_string());
        let zh = actl_l10n::with_lang(actl_l10n::Lang::Zh, || e.to_string());
        assert!(en.contains("unlock-reset") && zh.contains("unlock-reset"), "{en} / {zh}");
    }
    let pattern = actl_l10n::with_lang(actl_l10n::Lang::En, || UnlockError::UnsupportedSecret.to_string());
    assert!(pattern.contains("pattern"), "{pattern}");
}

#[test]
fn default_timing_waits_for_a_real_phone() {
    let t = Timing::default();
    assert!(t.unlock_confirm >= Duration::from_secs(3) && t.poll < t.unlock_confirm);
}

/// Two attempts on one device at once (two requests racing): only one of them may submit
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_attempts_on_one_device_submit_once() {
    let s = setup(Some("654321"));
    let (mut a, mut b) = (phone(&s), phone(&s));
    let (ra, rb) = tokio::join!(ensure_unlocked(&mut a, &s.cfg), ensure_unlocked(&mut b, &s.cfg));
    assert_eq!(a.submits + b.submits, 1, "{ra:?} / {rb:?}");
    assert!([&ra, &rb].iter().any(|r| matches!(r, Err(UnlockError::Disabled))), "{ra:?} / {rb:?}");
    assert!(s.cfg.disabled_by_failure());
}

#[tokio::test]
async fn a_disabled_device_is_not_touched_when_the_keyguard_may_be_secure() {
    let s = setup(Some(PIN));
    s.cfg.disabled.disable("still locked after entering the passcode").unwrap();
    let mut p = phone(&s);
    p.faults.secure_unknown = true;
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::Disabled)));
    assert_eq!((p.dismissals, p.submits), (0, 0));
}

/// Every file under `dir`, read whole (names included), for looking for a secret in
fn everything_under(dir: &std::path::Path) -> String {
    let mut out = String::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            out.push_str(&p.to_string_lossy());
            out.push('\n');
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(bytes) = std::fs::read(&p) {
                out.push_str(&String::from_utf8_lossy(&bytes));
                out.push('\n');
            }
        }
    }
    out
}

/// An error while typing whose own text quotes the secret (as a timeout of `input text 4829…` did): the secret is in
/// neither the error returned nor any file written, in either language, and the passcode file aside
#[tokio::test]
async fn an_error_quoting_the_secret_never_carries_it_further() {
    const SECRET: &str = "4829 13zq";
    let s = setup(Some(SECRET));
    let mut p = FakePhone::new(SECRET, s.cfg.disabled.clone());
    p.faults.enter_fails = true;
    let e = ensure_unlocked(&mut p, &s.cfg).await.unwrap_err();
    assert!(matches!(e, UnlockError::Uncertain(Uncertainty::Entering(ScreenErrorKind::Step))), "{e:?}");
    assert!(s.cfg.disabled_by_failure());
    let needles = [SECRET, "4829", "13zq", "4829%s13zq"];
    for lang in [actl_l10n::Lang::En, actl_l10n::Lang::Zh] {
        let shown = actl_l10n::with_lang(lang, || format!("{e} / {e:?}"));
        for n in needles {
            assert!(!shown.contains(n), "{n:?} in {shown}");
        }
    }
    std::fs::remove_file(&s.cfg.passcode_file).unwrap();
    let files = everything_under(&s.dir);
    assert!(files.contains("unlock-disabled"), "the record is there: {files}");
    for n in needles {
        assert!(!files.contains(n), "{n:?} written: {files}");
    }
}

/// The state can't be read before anything is done: nothing is touched, with a passcode or without
#[tokio::test]
async fn an_unreadable_state_before_acting_types_nothing() {
    for passcode in [Some(PIN), None] {
        let s = setup(passcode);
        let mut p = phone(&s);
        p.faults.unreadable = true;
        assert_eq!(ensure_unlocked(&mut p, &s.cfg).await.unwrap(), Outcome::StateUnknown);
        assert_eq!((p.wakes, p.dismissals, p.submits), (0, 0, 0));
        assert!(!s.cfg.disabled_by_failure());
    }
}

/// Unreadable after the submit is no answer: the attempt is uncertain and stays disabled, never taken for unlocked
#[tokio::test]
async fn an_unreadable_state_after_the_submit_is_not_unlocked() {
    let s = setup(Some(PIN));
    let mut p = phone(&s);
    p.faults.unreadable_after_submit = true;
    let e = ensure_unlocked(&mut p, &s.cfg).await.unwrap_err();
    assert!(matches!(e, UnlockError::Uncertain(Uncertainty::Confirming(ScreenErrorKind::Unreadable))), "{e:?}");
    assert!(s.cfg.disabled_by_failure());
    // readable again and locked once more: the record decides, nothing is typed
    (p.faults.unreadable_after_submit, p.locked) = (false, true);
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::Disabled)));
    assert_eq!(p.submits, 1);
}

/// A SIM asking for its PIN: the phone's passcode is never typed into the SIM's entry
#[tokio::test]
async fn a_sim_pin_screen_gets_no_passcode() {
    let s = setup(Some(PIN));
    let mut p = phone(&s);
    p.faults.sim_locked = true;
    assert!(matches!(ensure_unlocked(&mut p, &s.cfg).await, Err(UnlockError::SimLocked)));
    assert_eq!((p.dismissals, p.submits), (0, 0));
    assert!(!s.cfg.disabled_by_failure());
}
