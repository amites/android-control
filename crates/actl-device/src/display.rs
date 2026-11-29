//! The screen: size, density and rotation (`wm`, `dumpsys`), screenshots (`screencap`), the window hierarchy
//! (`uiautomator dump`), whether the screen is on and locked (`dumpsys power` / `dumpsys window policy`), and the
//! device's basic facts (`getprop`).
//!
//! Every query is one shell round trip: several commands joined with a separator line, split here. The `dumpsys`
//! formats differ between Android versions, so each value is looked for in every format known to carry it; the
//! parsers are plain functions tested on sample output.

use std::collections::HashMap;
use std::time::Duration;

use actl_ui::{Rotation, ScreenSize};

use crate::{Device, DeviceError, DeviceInfo, LABEL, LockState, QUERY, Result, limit};

/// Line printed between the outputs of the commands of one round trip
pub(crate) const SEP: &str = "__actl_sep__";
/// `uiautomator dump` waits for the screen to go idle; on a busy screen it gives up after about 10 s by itself
const UI_DUMP: Duration = Duration::from_secs(12);
/// What `uiautomator dump` prints after the XML (sic: "hierchary")
const DUMPED_TO: &str = "UI hierchary dumped to";
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
/// The density Android calls 1x (mdpi): dp = px * 160 / dpi
const BASE_DENSITY: f64 = 160.0;

/// The default display in its current orientation
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Display {
    /// Pixels, current orientation
    pub width: u32,
    pub height: u32,
    /// dpi: the override (`wm density <n>`) if one is set
    pub density: u32,
    pub rotation: Rotation,
}

impl Display {
    /// Pixels per dp
    pub fn scale(&self) -> f64 {
        if self.density == 0 { 1.0 } else { f64::from(self.density) / BASE_DENSITY }
    }

    /// The size in dp (what the element tree and taps use), rounded to whole dp
    pub fn points(&self) -> ScreenSize {
        let s = self.scale();
        ScreenSize { width: (f64::from(self.width) / s).round(), height: (f64::from(self.height) / s).round() }
    }
}

/// The outputs between [`SEP`] lines, always `n` of them (missing ones empty)
pub(crate) fn sections(text: &str, n: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    for line in text.lines() {
        if line.trim() == SEP {
            out.push(String::new());
        } else {
            let cur = out.last_mut().expect("never empty");
            cur.push_str(line);
            cur.push('\n');
        }
    }
    out.resize(n, String::new());
    out
}

fn echo_sep() -> String {
    format!("echo {SEP}")
}

// ---- size, density, rotation ----

/// `wm size`: `Physical size: 1080x2400`, plus `Override size: 720x1600` after `wm size 720x1600`. This is the
/// natural orientation (portrait for phones, landscape for most tablets)
pub(crate) fn parse_wm_size(text: &str) -> Option<(u32, u32)> {
    let find = |key: &str| {
        text.lines().find_map(|l| {
            let v = l.trim().strip_prefix(key)?.trim();
            let (w, h) = v.split_once('x')?;
            Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
        })
    };
    find("Override size:").or_else(|| find("Physical size:"))
}

/// `wm density`: `Physical density: 420`, plus `Override density: 360`
pub(crate) fn parse_wm_density(text: &str) -> Option<u32> {
    let find = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(key)?.trim().parse().ok());
    find("Override density:").or_else(|| find("Physical density:"))
}

/// A rotation as dumpsys prints it: `ROTATION_90`, `Rotation90`, an index `1`, or degrees `90`. Index 0..3
fn rotation_index(v: &str) -> Option<u8> {
    let v = v.trim().trim_end_matches([',', '}', ']', ';']);
    let digits = v.strip_prefix("ROTATION_").or_else(|| v.strip_prefix("Rotation")).unwrap_or(v);
    let n: u32 = digits.parse().ok()?;
    match n {
        0..=3 if digits.len() == 1 => Some(n as u8),
        90 => Some(1),
        180 => Some(2),
        270 => Some(3),
        _ => None,
    }
}

/// The value of `key` (`mCurrentRotation=`) in the first line that has it, as a rotation index
fn find_rotation(text: &str, key: &str) -> Option<u8> {
    text.lines().find_map(|l| {
        let at = l.find(key)?;
        rotation_index(l[at + key.len()..].split_whitespace().next()?)
    })
}

/// The rotation of the default display, from whichever dump has it:
/// - `dumpsys window displays`: `mCurrentRotation=ROTATION_90` (Android 10+) or `mRotation=1` (older)
/// - `dumpsys input`: `SurfaceOrientation: 1` (touch mapper, up to Android 12), or the viewport line
///   `Viewport INTERNAL: displayId=0, … orientation=1, …` (Android 13+; `Viewport: displayId=0, orientation=1` on 8–9)
/// - `dumpsys display`: `mCurrentOrientation=1`
pub(crate) fn parse_rotation(window: &str, input: &str, display: &str) -> Option<u8> {
    find_rotation(window, "mCurrentRotation=")
        .or_else(|| find_rotation(window, "mRotation="))
        .or_else(|| input.lines().find_map(|l| rotation_index(l.trim().strip_prefix("SurfaceOrientation:")?.trim())))
        .or_else(|| {
            input
                .lines()
                .filter(|l| l.contains("Viewport") && (l.contains("displayId=0,") || l.contains("displayId=0 ")))
                .find_map(|l| find_rotation(l, "orientation="))
        })
        .or_else(|| find_rotation(display, "mCurrentOrientation="))
}

/// Android's `ROTATION_*` as the UI's rotation. ROTATION_90 turns the content counter-clockwise: the device was
/// turned so that its top edge is on the left
pub(crate) fn rotation_of(index: u8) -> Rotation {
    match index {
        1 => Rotation::TopToLeft,
        2 => Rotation::UpsideDown,
        3 => Rotation::TopToRight,
        _ => Rotation::Portrait,
    }
}

/// The display from the outputs of `wm size`+`wm density` and the rotation dumps. `wm size` is the natural
/// orientation, so a quarter turn swaps width and height
pub(crate) fn parse_display(wm: &str, window: &str, input: &str, display: &str) -> Option<Display> {
    let (w, h) = parse_wm_size(wm)?;
    let density = parse_wm_density(wm).unwrap_or(BASE_DENSITY as u32);
    let index = parse_rotation(window, input, display).unwrap_or(0);
    let (width, height) = if index % 2 == 1 { (h, w) } else { (w, h) };
    Some(Display { width, height, density, rotation: rotation_of(index) })
}

pub(crate) async fn read(dev: &Device) -> Result<Display> {
    // the input and display dumps are slower and only asked when the window dump lacks the rotation
    let cmd = format!(
        "wm size; wm density; {sep}; r=$(dumpsys window displays | grep -E 'mCurrentRotation=|mRotation='); \
         echo \"$r\"; {sep}; if [ -z \"$r\" ]; then dumpsys input | grep -E 'SurfaceOrientation|Viewport'; {sep}; \
         dumpsys display | grep -E 'mCurrentOrientation='; fi; true",
        sep = echo_sep()
    );
    let (_, out) = dev.shell_status(&cmd, QUERY).await?;
    let s = sections(&out, 4);
    parse_display(&s[0], &s[1], &s[2], &s[3]).ok_or_else(|| {
        DeviceError::Refused(actl_l10n::trf!("读不出屏幕尺寸：{}", "Can't read the screen size: {}", s[0].trim()))
    })
}

// ---- screenshot ----

pub(crate) async fn screenshot_png(dev: &Device) -> Result<Vec<u8>> {
    let png = dev.exec_out("screencap -p", QUERY).await?;
    if png.starts_with(PNG_MAGIC) {
        Ok(png)
    } else {
        // screencap prints its errors (secure window on some ROMs, no display) where the picture would be
        let text = String::from_utf8_lossy(&png[..png.len().min(500)]).trim().to_owned();
        Err(DeviceError::Refused(actl_l10n::trf!("截图失败：{}", "Screenshot failed: {}", text)))
    }
}

// ---- window hierarchy ----

/// The XML in `uiautomator dump`'s output, without the "dumped to" line before or after it
pub(crate) fn extract_hierarchy(out: &str) -> Option<&str> {
    let start = out.find("<?xml").or_else(|| out.find("<hierarchy"))?;
    const END: &str = "</hierarchy>";
    let end = out.rfind(END)? + END.len();
    (end > start).then(|| &out[start..end])
}

/// The error in an output without XML: uiautomator's own message ("could not get idle state", "null root node")
fn dump_error(out: &str) -> DeviceError {
    let msg = out.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with(DUMPED_TO)).collect::<Vec<_>>();
    let msg = if msg.is_empty() { "uiautomator dump: no output".to_owned() } else { msg.join(" ") };
    DeviceError::Refused(msg)
}

fn is_final_error(out: &str) -> bool {
    out.contains("could not get idle state") || out.contains("null root node")
}

pub(crate) async fn ui_dump(dev: &Device) -> Result<String> {
    limit(actl_l10n::text!("读取界面元素树", "dump the window hierarchy"), UI_DUMP, async {
        // straight to stdout: no file to write and read back
        let out = dev.exec_out("uiautomator dump /dev/tty", UI_DUMP).await?;
        let out = String::from_utf8_lossy(&out);
        if let Some(xml) = extract_hierarchy(&out) {
            return Ok(xml.to_owned());
        }
        if is_final_error(&out) {
            return Err(dump_error(&out));
        }
        // some builds can't write to /dev/tty without a terminal: through a file instead
        let file = format!("/data/local/tmp/{LABEL}-ui.xml");
        let cmd = format!("uiautomator dump {file} 2>&1 && cat {file}; rm -f {file}");
        let out = dev.exec_out(&cmd, UI_DUMP).await?;
        let out = String::from_utf8_lossy(&out);
        extract_hierarchy(&out).map(str::to_owned).ok_or_else(|| dump_error(&out))
    })
    .await
}

// ---- lock state ----

/// Every `key=value` word in `text`, the first value for each key (dumpsys puts several on one line on old Android:
/// `mShowingLockscreen=true mShowingDream=false mDreamingLockscreen=true`)
fn key_values(text: &str) -> HashMap<&str, &str> {
    let mut out = HashMap::new();
    for (k, v) in key_values_in(text) {
        out.entry(k).or_insert(v);
    }
    out
}

/// Every `key=value` word in `text`, in order
fn key_values_in(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.split_whitespace().filter_map(|word| {
        let (k, v) = word.split_once('=')?;
        (!k.is_empty()).then(|| (k, v.trim_end_matches([',', '}'])))
    })
}

/// Keys of `dumpsys window policy` that say outright whether the keyguard is showing, in the order they are trusted:
/// `KeyguardServiceDelegate` / `showing=` (Android 6+), `KeyguardStateMonitor` / `mIsShowing=`, then the older names
/// (`mShowingLockscreen=` on Android 5, `isKeyguardShowing` / `mKeyguardShowing` on some vendor builds). Only these
/// can prove "unlocked"
const SHOWING_KEYS: [&str; 5] =
    ["showing", "mIsShowing", "mShowingLockscreen", "isKeyguardShowing", "mKeyguardShowing"];
/// Keys that only hint at the keyguard (`mDreamingLockscreen=`: the lock screen under a screensaver, Android 5). With
/// no [`SHOWING_KEYS`] answer, `true` confirms locked; `false` proves nothing (it is false on a plain lock screen too)
const WEAK_SHOWING_KEYS: [&str; 1] = ["mDreamingLockscreen"];
/// `mWakefulness=` values: the screen on, and the states with it off (or showing a screensaver / always-on display)
const WAKEFUL_AWAKE: &str = "Awake";
const WAKEFUL_NOT_AWAKE: [&str; 3] = ["Asleep", "Dozing", "Dreaming"];
/// Keys that say whether the keyguard needs a credential
const SECURE_KEYS: [&str; 2] = ["secure", "mIsSecure"];
/// `KeyguardStateMonitor`'s "a SIM card asks for its PIN or PUK" (the keyguard then shows the SIM's entry first)
const SIM_SECURE_KEY: &str = "mSimSecure";
/// What `dumpsys power` prints for the screen on older versions (before `mWakefulness=`)
const DISPLAY_POWER: &str = "Display Power: state=";

/// `true` / `false` as dumpsys prints them; anything else is no answer
fn boolean(v: &str) -> Option<bool> {
    match v {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Whether the screen is on, from `dumpsys power` alone: `mWakefulness=` (one of the known values), else the
/// `Display Power: state=` line. `None` when neither says so in a way this knows
pub(crate) fn parse_awake(power: &str) -> Option<bool> {
    let p = key_values(power);
    match p.get("mWakefulness") {
        Some(&w) if w == WAKEFUL_AWAKE => Some(true),
        Some(&w) if WAKEFUL_NOT_AWAKE.contains(&w) => Some(false),
        // a value this doesn't know (a vendor's own state): not guessed as asleep or awake
        Some(w) if !w.is_empty() => None,
        _ => {
            let state = power.lines().find_map(|l| l.trim().strip_prefix(DISPLAY_POWER))?;
            match state.split_whitespace().next()? {
                "ON" => Some(true),
                "OFF" | "DOZE" | "DOZE_SUSPEND" | "ON_SUSPEND" => Some(false),
                _ => None,
            }
        }
    }
}

/// The `dumpsys power` lines [`parse_awake`] reads
fn power_command() -> String {
    format!("dumpsys power | grep -E 'mWakefulness=|{DISPLAY_POWER}'")
}

pub(crate) async fn screen_awake(dev: &Device) -> Result<Option<bool>> {
    let (_, out) = dev.shell_status(&format!("{}; true", power_command()), QUERY).await?;
    Ok(parse_awake(&out))
}

/// From `dumpsys power` (`mWakefulness=Awake|Asleep|Dozing|Dreaming`, else `Display Power: state=ON|OFF`) and
/// `dumpsys window policy` ([`SHOWING_KEYS`], [`SECURE_KEYS`], [`SIM_SECURE_KEY`]).
///
/// `None` unless both are positively known: a wakefulness (one of the known values) or display power line, AND a
/// keyguard key with a value of `true` or `false` ("unlocked" only from a [`SHOWING_KEYS`] key; a
/// [`WEAK_SHOWING_KEYS`] key can only confirm locked). An empty, cut-short or unfamiliar output never reads as
/// "unlocked": auto-unlock would take that as its passcode having worked (and forget it was disabled), and a locked
/// phone would be acted on as if it weren't
pub(crate) fn parse_lock_state(power: &str, policy: &str) -> Option<LockState> {
    let awake = parse_awake(power)?;
    let k = keyguard_values(policy);
    // every boolean the keys say, in the order the keys are trusted
    let all = |keys: &[&str]| -> Vec<bool> {
        keys.iter().flat_map(|key| k.iter().filter(move |(k, _)| k == key).filter_map(|(_, v)| boolean(v))).collect()
    };
    // one answer, or none when they disagree (a dump this doesn't understand)
    let agreed = |keys: &[&str]| -> Option<Option<bool>> {
        let v = all(keys);
        match v.first() {
            Some(&first) if v.iter().any(|&b| b != first) => None,
            first => Some(first.copied()),
        }
    };
    let locked = match agreed(&SHOWING_KEYS)? {
        Some(l) => l,
        None if all(&WEAK_SHOWING_KEYS).first() == Some(&true) => true,
        None => return None,
    };
    // disagreeing: not known whether a credential is needed
    let secure = agreed(&SECURE_KEYS).flatten();
    let sim = all(&[SIM_SECURE_KEY]).first().copied().unwrap_or(false);
    Some(LockState { awake, locked, secure, sim })
}

/// Keys too generic to trust anywhere in `dumpsys window policy` (another component may print a `showing=` of its
/// own): taken only in the keyguard's context ([`keyguard_values`])
const KEYGUARD_CONTEXT_KEYS: [&str; 2] = ["showing", "secure"];
/// The block of `dumpsys window policy` that holds the generic keys (Android 6+)
const KEYGUARD_DELEGATE: &str = "KeyguardServiceDelegate";

/// Every `key=value` word of `dumpsys window policy`, in order, keeping [`KEYGUARD_CONTEXT_KEYS`] only from the
/// keyguard's context: the `KeyguardServiceDelegate` block (its header line and the lines indented below it), or a
/// line naming the keyguard (`KeyguardServiceDelegate: showing=true`). The other keys are keyguard-specific names
fn keyguard_values(text: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    // the indentation of the delegate block's header while inside it
    let mut block: Option<usize> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let indent = line.len() - trimmed.len();
        if block.is_some_and(|b| indent <= b) {
            block = None;
        }
        if trimmed.starts_with(KEYGUARD_DELEGATE) {
            block = Some(indent);
        }
        let context = block.is_some() || line.to_ascii_lowercase().contains("keyguard");
        for (k, v) in key_values_in(line) {
            if context || !KEYGUARD_CONTEXT_KEYS.contains(&k) {
                out.push((k, v));
            }
        }
    }
    out
}

pub(crate) async fn lock_state(dev: &Device) -> Result<LockState> {
    let cmd = format!("{}; {}; dumpsys window policy; true", power_command(), echo_sep());
    let (_, out) = dev.shell_status(&cmd, QUERY).await?;
    let s = sections(&out, 2);
    parse_lock_state(&s[0], &s[1]).ok_or_else(|| {
        DeviceError::Refused(
            actl_l10n::tr!(
                "读不出锁屏状态（dumpsys 的输出里没有屏幕和锁屏的状态）",
                "Can't read the lock state (dumpsys didn't say whether the screen is on and the keyguard showing)"
            )
            .to_owned(),
        )
    })
}

// ---- device info ----

/// `getprop`'s `[key]: [value]` lines
pub(crate) fn parse_getprop(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let (k, v) = l.trim().split_once("]: [")?;
            Some((k.strip_prefix('[')?.to_owned(), v.strip_suffix(']')?.to_owned()))
        })
        .collect()
}

/// Facts from `getprop` and `settings get global device_name` (`null` when unset)
pub(crate) fn parse_info(serial: &str, props: &str, device_name: &str) -> DeviceInfo {
    let p = parse_getprop(props);
    let get = |k: &str| p.get(k).cloned().unwrap_or_default();
    let (manufacturer, model) = (get("ro.product.manufacturer"), get("ro.product.model"));
    let given = device_name.trim();
    let name = if !given.is_empty() && given != "null" {
        given.to_owned()
    } else if manufacturer.is_empty() || model.to_lowercase().starts_with(&manufacturer.to_lowercase()) {
        // "Google Pixel 8", but not "samsung samsung SM-…"
        model.clone()
    } else {
        format!("{manufacturer} {model}")
    };
    DeviceInfo {
        serial: serial.to_owned(),
        name,
        product_type: model,
        product_version: get("ro.build.version.release"),
        manufacturer,
        sdk: get("ro.build.version.sdk").parse().unwrap_or(0),
    }
}

pub(crate) async fn info(dev: &Device) -> Result<DeviceInfo> {
    let cmd = format!("getprop; {}; settings get global device_name; true", echo_sep());
    let (_, out) = dev.shell_status(&cmd, QUERY).await?;
    let s = sections(&out, 2);
    Ok(parse_info(&dev.serial, &s[0], &s[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wm_size_and_density_prefer_the_override() {
        assert_eq!(parse_wm_size("Physical size: 1080x2400\n"), Some((1080, 2400)));
        assert_eq!(parse_wm_size("Physical size: 1440x3120\nOverride size: 1080x2340\n"), Some((1080, 2340)));
        assert_eq!(parse_wm_size("garbage"), None);
        assert_eq!(parse_wm_density("Physical density: 420\n"), Some(420));
        assert_eq!(parse_wm_density("Physical density: 560\nOverride density: 480\n"), Some(480));
    }

    #[test]
    fn rotation_from_the_window_dump_of_several_versions() {
        // Android 13/14 DisplayContent
        let a14 = "  mCurrentRotation=ROTATION_90 mOrientation=SCREEN_ORIENTATION_UNSPECIFIED\n";
        assert_eq!(parse_rotation(a14, "", ""), Some(1));
        // Android 9/10 DisplayRotation
        let a10 = "    mRotation=3 mDeferredRotationPauseCount=0\n";
        assert_eq!(parse_rotation(a10, "", ""), Some(3));
        assert_eq!(parse_rotation("  mCurrentRotation=2\n", "", ""), Some(2));
    }

    #[test]
    fn rotation_from_the_input_dump_and_display_dump() {
        let a11 = "    Touch Input Mapper (mode - DIRECT):\n      SurfaceWidth: 2400px\n      SurfaceOrientation: 1\n";
        assert_eq!(parse_rotation("", a11, ""), Some(1));
        let a14 = "  Viewport INTERNAL: displayId=0, uniqueId=local:4619827259835644672, port=Optional(0), \
                   orientation=ROTATION_270, logicalFrame=[0, 0, 2400, 1080], physicalFrame=[0, 0, 2400, 1080]\n";
        assert_eq!(parse_rotation("", a14, ""), Some(3));
        let a9 = "    Viewport: displayId=0, orientation=2, logicalFrame=[0, 0, 1080, 1920]\n";
        assert_eq!(parse_rotation("", a9, ""), Some(2));
        // another display's viewport doesn't count
        let other = "  Viewport VIRTUAL: displayId=7, orientation=1, logicalFrame=[0, 0, 10, 10]\n";
        assert_eq!(parse_rotation("", other, ""), None);
        assert_eq!(parse_rotation("", "", "  mCurrentOrientation=1\n"), Some(1));
        assert_eq!(parse_rotation("nothing", "here", ""), None);
    }

    #[test]
    fn landscape_swaps_the_natural_size() {
        let wm = "Physical size: 1080x2400\nPhysical density: 420\n";
        let d = parse_display(wm, "mCurrentRotation=ROTATION_90", "", "").unwrap();
        assert_eq!((d.width, d.height, d.density, d.rotation), (2400, 1080, 420, Rotation::TopToLeft));
        let d = parse_display(wm, "mRotation=3", "", "").unwrap();
        assert_eq!((d.width, d.height, d.rotation), (2400, 1080, Rotation::TopToRight));
        let d = parse_display(wm, "mRotation=2", "", "").unwrap();
        assert_eq!((d.width, d.height, d.rotation), (1080, 2400, Rotation::UpsideDown));
        // a tablet's natural orientation is landscape: ROTATION_0 is landscape, a quarter turn portrait
        let tab = "Physical size: 2560x1600\nPhysical density: 320\n";
        let d = parse_display(tab, "mCurrentRotation=ROTATION_0", "", "").unwrap();
        assert_eq!((d.width, d.height), (2560, 1600));
        let d = parse_display(tab, "mCurrentRotation=ROTATION_270", "", "").unwrap();
        assert_eq!((d.width, d.height), (1600, 2560));
    }

    #[test]
    fn points_are_pixels_over_the_density_scale() {
        let d = Display { width: 1080, height: 2400, density: 420, rotation: Rotation::Portrait };
        assert!((d.scale() - 2.625).abs() < 1e-9);
        assert_eq!(d.points(), ScreenSize { width: 411.0, height: 914.0 });
        let d = Display { width: 1440, height: 3120, density: 560, rotation: Rotation::Portrait };
        assert_eq!(d.points(), ScreenSize { width: 411.0, height: 891.0 });
    }

    #[test]
    fn sections_split_on_the_separator() {
        let s = sections(&format!("a\nb\n{SEP}\nc\n"), 3);
        assert_eq!(s, vec!["a\nb\n".to_owned(), "c\n".to_owned(), String::new()]);
    }

    #[test]
    fn hierarchy_is_cut_out_of_uiautomators_chatter() {
        let out = "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation=\"0\"><node index=\"0\" \
                   text=\"\" /></hierarchy>UI hierchary dumped to: /dev/tty\n";
        let xml = extract_hierarchy(out).unwrap();
        assert!(xml.starts_with("<?xml") && xml.ends_with("</hierarchy>"));
        let file = "UI hierchary dumped to: /data/local/tmp/android-control-ui.xml\n<?xml version='1.0' ?>\
                    <hierarchy rotation=\"1\"></hierarchy>";
        assert!(extract_hierarchy(file).unwrap().contains("rotation=\"1\""));
        assert_eq!(extract_hierarchy("ERROR: could not get idle state.\n"), None);
        assert!(is_final_error("ERROR: could not get idle state.\n"));
        assert!(is_final_error("null root node returned by UiTestAutomationBridge.\n"));
        let e = dump_error("ERROR: could not get idle state.\n");
        assert!(matches!(e, DeviceError::Refused(m) if m == "ERROR: could not get idle state."));
    }

    const POWER_AWAKE: &str = "  mWakefulness=Awake\n  mWakefulnessChanging=false\nDisplay Power: state=ON\n";
    const POWER_ASLEEP: &str = "  mWakefulness=Asleep\nDisplay Power: state=OFF\n";

    fn state(awake: bool, locked: bool, secure: Option<bool>) -> Option<LockState> {
        Some(LockState { awake, locked, secure, sim: false })
    }

    #[test]
    fn lock_state_on_android_10_and_later() {
        let locked = "WINDOW MANAGER POLICY STATE (dumpsys window policy)\n    KeyguardServiceDelegate\n      \
                      showing=true\n      showingAndNotOccluded=true\n      inputRestricted=true\n      \
                      occluded=false\n      secure=true\n      dreaming=false\n      KeyguardStateMonitor\n        \
                      mIsShowing=true\n        mSimSecure=false\n        mInputRestricted=true\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, locked), state(true, true, Some(true)));
        let open = "    KeyguardServiceDelegate\n      showing=false\n      secure=false\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, open), state(true, false, Some(false)));
        assert_eq!(parse_lock_state(POWER_ASLEEP, locked), state(false, true, Some(true)));
        let dozing = "  mWakefulness=Dozing\n";
        assert!(!parse_lock_state(dozing, locked).unwrap().awake);
    }

    #[test]
    fn lock_state_on_android_5_and_older_power_dumps() {
        let old = "    mShowingLockscreen=true mShowingDream=false mDreamingLockscreen=true\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, old), state(true, true, None));
        let monitor = "      KeyguardStateMonitor\n        mIsShowing=false\n        mIsSecure=true\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, monitor), state(true, false, Some(true)));
        // no mWakefulness: the display power line
        assert_eq!(parse_lock_state("Display Power: state=ON\n", monitor), state(true, false, Some(true)));
        assert_eq!(parse_lock_state("Display Power: state=OFF\n", monitor), state(false, false, Some(true)));
    }

    /// Nothing positively known is never "unlocked": an empty answer, half of one, or one in an unknown format
    #[test]
    fn a_lock_state_without_evidence_is_unreadable() {
        let policy = "    KeyguardServiceDelegate\n      showing=false\n      secure=true\n";
        assert_eq!(parse_lock_state("", ""), None, "empty");
        assert_eq!(parse_lock_state(POWER_AWAKE, ""), None, "only the power section");
        assert_eq!(parse_lock_state("", policy), None, "only the window section");
        assert_eq!(parse_lock_state("Display Power: state=ON\n", ""), None);
        assert_eq!(parse_lock_state("garbage\n\x00\u{fffd}", "Can't find service: window\n"), None, "garbage");
        assert_eq!(parse_lock_state(POWER_AWAKE, "showing=maybe secure=true\n"), None, "a value that isn't a bool");
        assert_eq!(parse_lock_state("mWakefulness=\n", policy), None, "an empty wakefulness");
        assert_eq!(parse_lock_state("Display Power: state=WEIRD\n", policy), None);
        assert_eq!(parse_lock_state("  mWakefulness=Hibernating\n", policy), None, "an unknown wakefulness");
        // a vendor value isn't read as asleep, even with a display power line beside it
        assert_eq!(parse_lock_state("  mWakefulness=Napping\nDisplay Power: state=ON\n", policy), None);
        // the separator printed, both commands failed
        assert_eq!(
            parse_lock_state("/system/bin/sh: dumpsys: not found\n", "/system/bin/sh: dumpsys: not found\n"),
            None
        );
    }

    /// The screen's state from `dumpsys power` alone, for when the keyguard part can't be read
    #[test]
    fn whether_the_screen_is_on_from_the_power_dump_alone() {
        assert_eq!(parse_awake(POWER_AWAKE), Some(true));
        assert_eq!(parse_awake(POWER_ASLEEP), Some(false));
        assert_eq!(parse_awake("  mWakefulness=Dozing\n"), Some(false));
        assert_eq!(parse_awake("Display Power: state=ON\n"), Some(true));
        assert_eq!(parse_awake("Display Power: state=DOZE_SUSPEND\n"), Some(false));
        assert_eq!(parse_awake("  mWakefulness=Napping\nDisplay Power: state=ON\n"), None);
        assert_eq!(parse_awake(""), None);
        assert_eq!(parse_awake("/system/bin/sh: dumpsys: not found\n"), None);
    }

    /// `mDreamingLockscreen` alone may confirm a lock screen, never prove there is none: it is false on a plain lock
    /// screen too
    #[test]
    fn a_weak_keyguard_key_only_confirms_locked() {
        assert_eq!(parse_lock_state(POWER_AWAKE, "    mDreamingLockscreen=false\n"), None, "no proof of unlocked");
        assert_eq!(parse_lock_state(POWER_AWAKE, "    mShowingDream=false mDreamingLockscreen=false\n"), None);
        assert_eq!(parse_lock_state(POWER_AWAKE, "    mDreamingLockscreen=true\n"), state(true, true, None));
        // a strong key decides, whatever the weak one says
        let open = "    mShowingLockscreen=false mShowingDream=false mDreamingLockscreen=true\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, open), state(true, false, None));
        let shut = "    mShowingLockscreen=true mDreamingLockscreen=false\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, shut), state(true, true, None));
        for asleep in ["Asleep", "Dozing", "Dreaming"] {
            let power = format!("  mWakefulness={asleep}\n");
            assert_eq!(parse_lock_state(&power, shut), state(false, true, None), "{asleep}");
        }
    }

    /// `showing=` and `secure=` are generic names: only the keyguard's own count. Strong keys that disagree are a
    /// dump this doesn't understand
    #[test]
    fn generic_keyguard_keys_count_only_in_the_keyguards_context() {
        // the reviewer's case: another component's `showing=false` printed first
        let foreign = "  mFoo showing=false\n KeyguardServiceDelegate: showing=true\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, foreign), state(true, true, None));
        // only a foreign one: no answer
        assert_eq!(parse_lock_state(POWER_AWAKE, "  mFoo showing=false secure=false\n"), None);
        // a block after the delegate's is out of its context
        let after = "    KeyguardServiceDelegate\n      showing=true\n      secure=true\n    SomethingElse\n      showing=false\n      secure=false\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, after), state(true, true, Some(true)));
        let before = "    SomethingElse\n      showing=false\n      secure=false\n    KeyguardServiceDelegate\n      showing=true\n      secure=true\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, before), state(true, true, Some(true)));
        // strong keys that disagree
        let split =
            "    KeyguardServiceDelegate\n      showing=false\n      KeyguardStateMonitor\n        mIsShowing=true\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, split), None);
        assert_eq!(parse_lock_state(POWER_AWAKE, "    mShowingLockscreen=false mKeyguardShowing=true\n"), None);
        let twice = "    KeyguardServiceDelegate\n      showing=false\n    KeyguardServiceDelegate: showing=true\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, twice), None);
        // disagreeing secure keys: not known
        let secure = "    KeyguardServiceDelegate\n      showing=true\n      secure=true\n      KeyguardStateMonitor\n        mIsSecure=false\n";
        assert_eq!(parse_lock_state(POWER_AWAKE, secure), state(true, true, None));
    }

    /// A SIM asking for its PIN shows its own entry first: typing the device's PIN there would use up SIM attempts
    #[test]
    fn a_sim_asking_for_its_pin_is_reported() {
        let sim = "    KeyguardServiceDelegate\n      showing=true\n      secure=true\n      KeyguardStateMonitor\n        \
                   mIsShowing=true\n        mSimSecure=true\n";
        assert_eq!(
            parse_lock_state(POWER_AWAKE, sim),
            Some(LockState { awake: true, locked: true, secure: Some(true), sim: true })
        );
    }

    #[test]
    fn info_from_getprop_and_the_device_name() {
        let props = "[ro.build.version.release]: [15]\n[ro.build.version.sdk]: [35]\n\
                     [ro.product.manufacturer]: [Google]\n[ro.product.model]: [Pixel 8]\n[persist.sys.x]: []\n";
        let i = parse_info("S1", props, "null\n");
        assert_eq!(
            (i.name.as_str(), i.product_type.as_str(), i.product_version.as_str(), i.sdk),
            ("Google Pixel 8", "Pixel 8", "15", 35)
        );
        assert_eq!(i.major_version(), 15);
        assert_eq!(parse_info("S1", props, "Alvin's Pixel\n").name, "Alvin's Pixel");
        let samsung = "[ro.product.manufacturer]: [samsung]\n[ro.product.model]: [SM-S921B]\n\
                       [ro.build.version.release]: [14]\n";
        assert_eq!(parse_info("S2", samsung, "").name, "samsung SM-S921B");
        let dup = "[ro.product.manufacturer]: [OnePlus]\n[ro.product.model]: [OnePlus 9]\n";
        assert_eq!(parse_info("S3", dup, "").name, "OnePlus 9");
        assert_eq!(parse_info("S4", "", "").sdk, 0);
    }
}
