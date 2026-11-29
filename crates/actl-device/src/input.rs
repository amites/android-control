//! Input through the `input` shell command: taps, swipes, key events, ASCII text. Each call starts a JVM on the phone
//! (0.3–1 s), but needs nothing installed; [`crate::ScrcpySession`] is the fast path.

use crate::adb::quote;
use crate::{Device, DeviceError, Result};

// Android `KeyEvent.KEYCODE_*` numbers used here and by callers
pub const KEYCODE_HOME: u32 = 3;
pub const KEYCODE_BACK: u32 = 4;
pub const KEYCODE_VOLUME_UP: u32 = 24;
pub const KEYCODE_VOLUME_DOWN: u32 = 25;
pub const KEYCODE_POWER: u32 = 26;
pub const KEYCODE_TAB: u32 = 61;
pub const KEYCODE_ENTER: u32 = 66;
pub const KEYCODE_DEL: u32 = 67;
pub const KEYCODE_MENU: u32 = 82;
pub const KEYCODE_ESCAPE: u32 = 111;
pub const KEYCODE_FORWARD_DEL: u32 = 112;
pub const KEYCODE_CTRL_LEFT: u32 = 113;
pub const KEYCODE_MOVE_HOME: u32 = 122;
pub const KEYCODE_MOVE_END: u32 = 123;
pub const KEYCODE_APP_SWITCH: u32 = 187;
pub const KEYCODE_WAKEUP: u32 = 224;
pub const KEYCODE_SLEEP: u32 = 223;
pub const KEYCODE_COPY: u32 = 278;
pub const KEYCODE_PASTE: u32 = 279;
pub const KEYCODE_CUT: u32 = 277;
/// `KEYCODE_A`: with [`META_CTRL_ON`] selects all in a text field
pub const KEYCODE_A: u32 = 29;

// `KeyEvent.META_*` for key events with modifiers (scrcpy's INJECT_KEYCODE carries them)
pub const META_SHIFT_ON: u32 = 0x1;
pub const META_ALT_ON: u32 = 0x2;
pub const META_CTRL_ON: u32 = 0x1000;
pub const META_CTRL_LEFT_ON: u32 = 0x2000;

/// A hardware or navigation button
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    Home,
    Back,
    /// The recent apps list (`KEYCODE_APP_SWITCH`)
    Recents,
    /// The power button (`KEYCODE_POWER`): toggles the screen
    Lock,
    VolumeUp,
    VolumeDown,
    Enter,
}

impl Button {
    pub const ALL: [Button; 7] = [
        Button::Home,
        Button::Back,
        Button::Recents,
        Button::Lock,
        Button::VolumeUp,
        Button::VolumeDown,
        Button::Enter,
    ];

    /// A button by name, as tools and the CLI spell it (case-insensitive)
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "home" => Self::Home,
            "back" => Self::Back,
            "recents" | "app_switch" => Self::Recents,
            "lock" | "power" => Self::Lock,
            "volume_up" | "volume-up" => Self::VolumeUp,
            "volume_down" | "volume-down" => Self::VolumeDown,
            "enter" => Self::Enter,
            _ => return None,
        })
    }

    pub fn keycode(self) -> u32 {
        match self {
            Self::Home => KEYCODE_HOME,
            Self::Back => KEYCODE_BACK,
            Self::Recents => KEYCODE_APP_SWITCH,
            Self::Lock => KEYCODE_POWER,
            Self::VolumeUp => KEYCODE_VOLUME_UP,
            Self::VolumeDown => KEYCODE_VOLUME_DOWN,
            Self::Enter => KEYCODE_ENTER,
        }
    }

    /// The canonical name ([`Self::parse`] reads it back)
    pub fn name(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Back => "back",
            Self::Recents => "recents",
            Self::Lock => "lock",
            Self::VolumeUp => "volume_up",
            Self::VolumeDown => "volume_down",
            Self::Enter => "enter",
        }
    }
}

/// A coordinate for `input`: whole pixels (it takes floats, but sub-pixel precision means nothing to a finger)
fn px(v: f64) -> i64 {
    if v.is_finite() { v.round().max(0.0) as i64 } else { 0 }
}

pub(crate) fn tap_command(x: f64, y: f64) -> String {
    format!("input tap {} {}", px(x), px(y))
}

pub(crate) fn swipe_command(from: (f64, f64), to: (f64, f64), ms: u64) -> String {
    format!("input swipe {} {} {} {} {ms}", px(from.0), px(from.1), px(to.0), px(to.1))
}

/// `input draganddrop` (Android 7+): pressed for the system's long-press time at `from`, then moved to `to` over `ms`
pub(crate) fn drag_and_drop_command(from: (f64, f64), to: (f64, f64), ms: u64) -> String {
    format!("input draganddrop {} {} {} {} {}", px(from.0), px(from.1), px(to.0), px(to.1), ms.max(1))
}

/// `input keyevent` with several codes in one go (pressed one after another)
/// At most this many key codes go in one `input keyevent`: a long field cleared one DEL per character would
/// otherwise make a command longer than adb accepts in one request (4 KiB on older adbd), and one `input` process
/// sends them all before it can be stopped
pub(crate) const KEYEVENT_BATCH: usize = 100;

/// The `input keyevent` commands for `codes`, in order, [`KEYEVENT_BATCH`] codes each at most
pub(crate) fn keyevents_commands(codes: &[u32]) -> Vec<String> {
    codes.chunks(KEYEVENT_BATCH).map(keyevents_command).collect()
}

pub(crate) fn keyevents_command(codes: &[u32]) -> String {
    let codes: Vec<String> = codes.iter().map(u32::to_string).collect();
    format!("input keyevent {}", codes.join(" "))
}

/// `input keycombination` (Android 12+): the codes held together
pub(crate) fn keycombination_command(codes: &[u32]) -> String {
    let codes: Vec<String> = codes.iter().map(u32::to_string).collect();
    format!("input keycombination {}", codes.join(" "))
}

pub(crate) async fn drag_and_drop(dev: &Device, from: (f64, f64), to: (f64, f64), ms: u64) -> Result<()> {
    // like `input swipe`, it blocks for its duration (and the long press before it)
    let limit = crate::QUERY + std::time::Duration::from_millis(ms);
    let (code, out) = dev.shell_status(&drag_and_drop_command(from, to, ms), limit).await?;
    if code == 0 { Ok(()) } else { Err(DeviceError::Shell { code, output: out.trim().to_owned() }) }
}

pub(crate) async fn keyevents(dev: &Device, codes: &[u32]) -> Result<()> {
    if codes.is_empty() {
        return Ok(());
    }
    for cmd in keyevents_commands(codes) {
        dev.shell(&cmd).await?;
    }
    Ok(())
}

pub(crate) async fn keycombination(dev: &Device, codes: &[u32]) -> Result<()> {
    if codes.is_empty() {
        return Ok(());
    }
    dev.shell(&keycombination_command(codes)).await.map(drop)
}

pub(crate) async fn tap(dev: &Device, x: f64, y: f64) -> Result<()> {
    dev.shell(&tap_command(x, y)).await.map(drop)
}

pub(crate) async fn swipe(dev: &Device, from: (f64, f64), to: (f64, f64), ms: u64) -> Result<()> {
    // `input swipe` blocks for its duration: the time limit has to cover it
    let limit = crate::QUERY + std::time::Duration::from_millis(ms);
    let (code, out) = dev.shell_status(&swipe_command(from, to, ms), limit).await?;
    if code == 0 { Ok(()) } else { Err(DeviceError::Shell { code, output: out.trim().to_owned() }) }
}

pub(crate) async fn keyevent(dev: &Device, keycode: u32) -> Result<()> {
    dev.shell(&format!("input keyevent {keycode}")).await.map(drop)
}

/// The `input text` commands that type `text`. `input text` turns `%s` into a space and the shell would interpret
/// the rest, so: spaces become `%s`, each argument is single-quoted, and a literal `%s` is split across two commands
/// (`%` ends one, `s` starts the next) so it never reaches `input` as a pair. Only printable ASCII: `input text` maps
/// characters to key presses of a US keyboard, anything else is dropped or garbled by it
pub(crate) fn text_commands(text: &str) -> Result<Vec<String>> {
    if let Some(c) = text.chars().find(|c| !(c.is_ascii_graphic() || *c == ' ')) {
        return Err(DeviceError::InvalidInput(actl_l10n::textf!(
            "`input text` 只能输入可打印的 ASCII 字符，不能输入 {:?}（Unicode 文本用粘贴）",
            "`input text` types printable ASCII only, not {:?} (paste Unicode text instead)",
            c
        )));
    }
    let mut pieces = vec![String::new()];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let cur = pieces.last_mut().expect("never empty");
        match c {
            ' ' => cur.push_str("%s"),
            '%' if chars.peek() == Some(&'s') => {
                cur.push('%');
                pieces.push(String::new());
            }
            c => cur.push(c),
        }
    }
    Ok(pieces.into_iter().filter(|p| !p.is_empty()).map(|p| format!("input text {}", quote(&p))).collect())
}

/// What typing text stands for in errors: the text itself is never in them (it may be a password an agent types)
const TYPING: actl_l10n::Text =
    actl_l10n::text!("在手机上输入文字（内容不显示）", "typing text on the phone (text not shown)");
/// The same for a secret: the lock screen PIN or password
const TYPING_SECRET: actl_l10n::Text =
    actl_l10n::text!("在手机上输入锁屏密码（内容不显示）", "typing the passcode on the phone (not shown)");

/// Types `text` with `input text`. Errors say what failed, never the text ([`crate::adb::shell_redacted`]); a
/// character `input text` can't type is named (the caller chose it and needs to know which)
pub(crate) async fn type_ascii(dev: &Device, text: &str) -> Result<()> {
    for cmd in text_commands(text)? {
        run_typing(dev, &cmd, &TYPING).await?;
    }
    Ok(())
}

/// [`type_ascii`] for a secret: not even a character of it is in an error, and the commands are wiped once sent
pub(crate) async fn type_secret(dev: &Device, secret: &str) -> Result<()> {
    let cmds = text_commands(secret).map_err(|_| {
        DeviceError::InvalidInput(actl_l10n::text!(
            "这个密码含有 `input text` 输不了的字符（只能输入可打印的 ASCII）",
            "This passcode has characters `input text` can't type (printable ASCII only)"
        ))
    })?;
    let mut result = Ok(());
    for cmd in cmds {
        if result.is_ok() {
            result = run_typing(dev, &cmd, &TYPING_SECRET).await;
        }
        crate::adb::wipe(cmd);
    }
    result
}

async fn run_typing(dev: &Device, cmd: &str, what: &actl_l10n::Text) -> Result<()> {
    match crate::adb::shell_redacted(&dev.serial, cmd, crate::QUERY, what).await? {
        0 => Ok(()),
        code => Err(DeviceError::Shell { code, output: what.to_string() }),
    }
}

/// `wm dismiss-keyguard` (Android 8+): dismisses a swipe lock screen, or brings up the PIN/pattern entry. Older
/// systems answer with usage text or an unknown-command error: MENU does the same there
pub(crate) async fn dismiss_keyguard(dev: &Device) -> Result<()> {
    let (code, out) = dev.shell_status("wm dismiss-keyguard", crate::QUERY).await?;
    let lower = out.to_ascii_lowercase();
    if code == 0 && !lower.contains("unknown") && !lower.contains("usage") && !lower.contains("error") {
        return Ok(());
    }
    keyevent(dev, KEYCODE_MENU).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_round_trip_by_name() {
        for b in Button::ALL {
            assert_eq!(Button::parse(b.name()), Some(b));
        }
        assert_eq!(Button::parse("POWER"), Some(Button::Lock));
        assert_eq!(Button::parse("app_switch"), Some(Button::Recents));
        assert_eq!(Button::parse("volume-down"), Some(Button::VolumeDown));
        assert_eq!(Button::parse("siri"), None);
        assert_eq!(Button::Lock.keycode(), 26);
        assert_eq!(Button::Recents.keycode(), 187);
        assert_eq!(Button::Home.keycode(), 3);
    }

    #[test]
    fn input_commands_use_whole_pixels() {
        assert_eq!(tap_command(540.4, 1200.6), "input tap 540 1201");
        assert_eq!(tap_command(-3.0, f64::NAN), "input tap 0 0");
        assert_eq!(swipe_command((100.0, 2000.0), (100.0, 400.0), 300), "input swipe 100 2000 100 400 300");
        assert_eq!(drag_and_drop_command((263.4, 525.5), (-1.0, f64::INFINITY), 0), "input draganddrop 263 526 0 0 1");
        assert_eq!(keyevents_command(&[123, 67, 67]), "input keyevent 123 67 67");
        assert_eq!(keycombination_command(&[113, 29]), "input keycombination 113 29");
    }

    /// Many key codes (a long field deleted one character at a time) go in several bounded commands, in order
    #[test]
    fn many_key_codes_are_sent_in_bounded_batches() {
        assert!(keyevents_commands(&[]).is_empty());
        assert_eq!(keyevents_commands(&[123, 67]), ["input keyevent 123 67"]);
        let codes: Vec<u32> = std::iter::once(123).chain(std::iter::repeat_n(67, 5000)).collect();
        let cmds = keyevents_commands(&codes);
        assert_eq!(cmds.len(), codes.len().div_ceil(KEYEVENT_BATCH));
        assert!(cmds.iter().all(|c| c.len() < 1024), "each well under adb's request limit");
        let sent: Vec<u32> = cmds
            .iter()
            .flat_map(|c| c.strip_prefix("input keyevent ").unwrap().split(' ').map(|n| n.parse::<u32>().unwrap()))
            .collect();
        assert_eq!(sent, codes, "every code once, in order");
    }

    /// Through adb: one request per batch, and a batch that fails stops the rest
    #[tokio::test]
    async fn key_batches_go_one_request_each_and_stop_at_a_failure() {
        use crate::adb::fake::{self, Reply};
        let f = fake::start(|req| match req {
            q if q.ends_with(":features") => Reply::Message("shell_v2".into()),
            _ => fake::shell("", 0),
        })
        .await;
        let dev = Device { serial: "S".into() };
        let codes = vec![67u32; KEYEVENT_BATCH * 2 + 1];
        crate::adb::with_server(f.addr, dev.keyevents(&codes)).await.unwrap();
        let sent = f.requests().iter().filter(|r| r.contains("input keyevent")).count();
        assert_eq!(sent, 3);
        let failing = fake::start(|req| match req {
            q if q.ends_with(":features") => Reply::Message("shell_v2".into()),
            _ => Reply::Fail("closed".into()),
        })
        .await;
        assert!(crate::adb::with_server(failing.addr, dev.keyevents(&codes)).await.is_err());
        assert_eq!(failing.requests().iter().filter(|r| r.contains("input keyevent")).count(), 1);
    }

    #[test]
    fn text_is_escaped_for_input_and_the_shell() {
        assert_eq!(text_commands("hello").unwrap(), vec!["input text hello"]);
        assert_eq!(text_commands("a b").unwrap(), vec!["input text a%sb"]);
        assert_eq!(text_commands("it's $HOME; ls").unwrap(), vec!["input text 'it'\\''s%s$HOME;%sls'"]);
        assert_eq!(text_commands("100%sure").unwrap(), vec!["input text 100%", "input text sure"]);
        assert_eq!(text_commands("50% off").unwrap(), vec!["input text 50%%soff"]);
        assert_eq!(text_commands("x&y|z").unwrap(), vec!["input text 'x&y|z'"]);
        assert!(text_commands("").unwrap().is_empty());
    }

    /// A failing `input text` (its usage error echoing the arguments, or the adb server quoting the request) and a
    /// stuck one: no error of `type_secret` or `type_ascii` carries any of the text, in either language
    #[tokio::test]
    async fn typing_errors_never_carry_the_text() {
        use crate::adb::fake::{self, Reply};
        use std::time::Duration;
        const SECRET: &str = "4829 13qz";
        let needles = [SECRET, "4829", "13qz", "%s"];
        let check = |e: &DeviceError| {
            for lang in [actl_l10n::Lang::En, actl_l10n::Lang::Zh] {
                let shown = actl_l10n::with_lang(lang, || format!("{e} / {e:?}"));
                for n in needles {
                    assert!(!shown.contains(n), "{n:?} in {shown}");
                }
            }
        };
        for mode in ["exit", "fail"] {
            let f = fake::start(move |req| match req {
                r if r.ends_with(":features") => Reply::Message("shell_v2".into()),
                r if mode == "fail" => Reply::Fail(format!("closed: {r}")),
                r => Reply::Shell { out: format!("usage: {r}"), err: format!("bad: {r}"), code: 1 },
            })
            .await;
            let dev = Device { serial: format!("TYPE-{mode}") };
            let e = crate::adb::with_server(f.addr, dev.type_secret(SECRET)).await.unwrap_err();
            check(&e);
            let e = crate::adb::with_server(f.addr, dev.type_ascii(SECRET)).await.unwrap_err();
            check(&e);
        }
        // stuck: the time limit names the step only
        let f = fake::start(|req| match req {
            r if r.ends_with(":features") => Reply::Message("shell_v2".into()),
            _ => Reply::Custom(std::sync::Arc::new(|s| {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    drop(s);
                })
            })),
        })
        .await;
        let cmd = &text_commands(SECRET).unwrap()[0];
        let e = crate::adb::with_server(
            f.addr,
            crate::adb::shell_redacted("TYPE-stuck", cmd, Duration::from_millis(100), &TYPING_SECRET),
        )
        .await
        .unwrap_err();
        assert!(matches!(e, DeviceError::Timeout(_)), "{e:?}");
        check(&e);
        // a passcode `input text` can't type: not even the character is named
        let e = Device { serial: "x".into() }.type_secret("pässwörd").await.unwrap_err();
        assert!(matches!(e, DeviceError::InvalidInput(_)));
        assert!(!e.to_string().contains('ä'), "{e}");
    }

    #[test]
    fn text_outside_printable_ascii_is_refused() {
        assert!(matches!(text_commands("你好"), Err(DeviceError::InvalidInput(_))));
        assert!(matches!(text_commands("line\nbreak"), Err(DeviceError::InvalidInput(_))));
        assert!(matches!(text_commands("tab\t"), Err(DeviceError::InvalidInput(_))));
        assert!(matches!(text_commands("café"), Err(DeviceError::InvalidInput(_))));
    }
}
