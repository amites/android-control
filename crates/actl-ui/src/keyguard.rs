//! What the lock screen says. Whether the phone is locked comes from the device layer (`dumpsys`), not from the tree;
//! the tree tells an unlock attempt the keyguard's message line: "Enter PIN" before, "Wrong PIN" or "Try again in 30
//! seconds" after a rejected one. The wording follows the system language, so callers compare messages rather than
//! read them. On a phone whose `dumpsys` can't be read, the tree is also the cheap second opinion on whether the lock
//! screen is up ([`keyguard_look`])

use super::kind::*;
use super::uiautomator::SYSTEM_UI;
use super::*;

/// Short resource ids of SystemUI's keyguard / bouncer message line, across Android versions and vendors
const MESSAGE_IDS: [&str; 5] = [
    "keyguard_message_area",
    "bouncer_message_area",
    "bouncer_primary_message_area",
    "bouncer_secondary_message_area",
    "keyguard_message_area_container",
];

/// Short resource ids of SystemUI's lock screen and bouncer beyond the message lines (AOSP and the common vendors);
/// besides these, any SystemUI id starting with [`KEYGUARD_PREFIXES`] counts
const KEYGUARD_IDS: [&str; 6] =
    ["pinEntry", "passwordEntry", "lockPatternView", "lock_icon", "lock_icon_view", "pin_pad"];
/// SystemUI id prefixes that only the lock screen and its bouncer use (`keyguard_pin_view`, `bouncer_root`…)
const KEYGUARD_PREFIXES: [&str; 2] = ["keyguard_", "bouncer_"];

/// Packages the lock screen is drawn by: SystemUI, and the separate keyguard package of Android 4.4-era builds.
/// Besides these, a package with a name part in [`KEYGUARD_NAME_PARTS`] is taken for one ([`system_ui_package`])
const KEYGUARD_PACKAGES: [&str; 2] = [SYSTEM_UI, "com.android.keyguard"];
/// Name parts that mark a vendor's system UI or lock screen package (`com.oem.systemui`, `com.vendor.lockscreen`)
const KEYGUARD_NAME_PARTS: [&str; 3] = ["systemui", "keyguard", "lockscreen"];

/// SystemUI id prefixes of the status bar and the navigation bar (`status_bar_container`, `navigation_bar_frame`):
/// what SystemUI shows over every app
const SYSTEM_UI_BAR_PREFIXES: [&str; 2] = ["status_bar", "navigation_bar"];

/// Whether a SystemUI node with this full resource id belongs to the lock screen or its bouncer
fn keyguard_id(id: &str) -> bool {
    let id = short_id(id);
    MESSAGE_IDS.contains(&id) || KEYGUARD_IDS.contains(&id) || KEYGUARD_PREFIXES.iter().any(|p| id.starts_with(p))
}

/// A package that draws system UI or a lock screen: SystemUI, the old keyguard package, or a vendor's whose name says
/// so. Unknown vendor packages are not caught here; [`keyguard_look`] doesn't need them to be, since it only lets text
/// through for the foreground app's own focused field
///
/// Compared without regard to case: Android package names are case-sensitive, but a name that differs from a lock
/// screen's only by case is no reason to take a screen for an app's (this check only ever refuses more)
pub fn system_ui_package(package: &str) -> bool {
    let package = package.to_ascii_lowercase();
    KEYGUARD_PACKAGES.contains(&package.as_str())
        || package.split('.').any(|part| KEYGUARD_NAME_PARTS.iter().any(|k| part.contains(k)))
}

/// A system UI node that is the status bar or the navigation bar (their contents come under it)
fn system_bar(n: &Node) -> bool {
    n.kind == STATUS_BAR || SYSTEM_UI_BAR_PREFIXES.iter().any(|p| short_id(&n.id).starts_with(p))
}

/// A node a person could read or press: text, an id, or any interaction. A bare layout is only what it holds
fn meaningful(n: &Node) -> bool {
    let s = &n.state;
    !n.label.is_empty()
        || !n.name.is_empty()
        || !n.value.is_empty()
        || !n.id.is_empty()
        || s.clickable
        || s.long_clickable
        || s.focused
        || s.password
        || editable(n)
}

fn editable(n: &Node) -> bool {
    matches!(n.kind.as_str(), TEXT_FIELD | SECURE_TEXT_FIELD | SEARCH_FIELD)
}

/// What a read of the screen says about the lock screen, for when `dumpsys` can't say ([`keyguard_look`])
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyguardLook {
    /// The lock screen looks up: a keyguard or bouncer id, or system UI beyond the bars with no app window at all
    Likely,
    /// Positive evidence that the foreground app is what the action reaches
    App,
    /// Neither: a mixed screen, a read cut short, no foreground app, a field of another package…
    Unclear,
}

/// Whether the lock screen looks up in a read of the screen. Fails closed: only positive evidence gives
/// [`KeyguardLook::App`], and only when all of these hold:
/// - the read is complete;
/// - a window of `foreground` (the package the phone says is in front; empty: none) is in it, and `foreground` is no
///   system UI, keyguard or input method package;
/// - no system UI or keyguard package node is in it besides the status bar, the navigation bar (and what they hold)
///   and bare layouts; the input method doesn't count;
/// - every focused input field outside the input method is `foreground`'s (another package's could be a vendor's
///   PIN entry), and with `typing` (text or Enter would be sent) there is one, so the text can only reach the app.
///
/// [`KeyguardLook::Likely`]: a keyguard or bouncer id of a system UI package, or system UI beyond the bars with no
/// window of another package. Everything else is [`KeyguardLook::Unclear`]
pub fn keyguard_look(src: &Source, foreground: &str, typing: bool) -> KeyguardLook {
    // (node, in a bar, in the input method)
    let mut stack: Vec<(&Node, bool, bool)> = src.roots.iter().rev().map(|r| (r, false, false)).collect();
    let (mut system_content, mut other_window, mut foreground_window) = (false, false, false);
    let (mut focused_here, mut focused_elsewhere) = (false, false);
    for r in &src.roots {
        let p = r.package.as_str();
        let other = !p.is_empty() && !system_ui_package(p) && !super::uiautomator::is_ime(p) && r.kind != KEYBOARD;
        other_window |= other;
        foreground_window |= other && !foreground.is_empty() && p == foreground;
    }
    while let Some((n, bar, ime)) = stack.pop() {
        let ime = ime || n.kind == KEYBOARD || super::uiautomator::is_ime(&n.package);
        let system = system_ui_package(&n.package);
        let bar = bar || (system && system_bar(n));
        if system && keyguard_id(&n.id) {
            return KeyguardLook::Likely;
        }
        system_content |= system && !bar && !ime && meaningful(n);
        if editable(n) && n.state.focused && !ime {
            if !foreground.is_empty() && n.package == foreground {
                focused_here = true;
            } else {
                focused_elsewhere = true;
            }
        }
        stack.extend(n.children.iter().rev().map(|c| (c, bar, ime)));
    }
    if system_content && !other_window {
        return KeyguardLook::Likely;
    }
    let app =
        !src.incomplete && foreground_window && !system_content && !focused_elsewhere && (!typing || focused_here);
    if app { KeyguardLook::App } else { KeyguardLook::Unclear }
}

/// The keyguard's message lines joined (`"Wrong PIN · Try again"`), or None when none with text is on the screen
pub fn keyguard_message(elements: &[Element]) -> Option<String> {
    let lines: Vec<&str> = elements
        .iter()
        .filter(|e| e.package == SYSTEM_UI && MESSAGE_IDS.contains(&short_id(&e.id)))
        .map(|e| e.label.as_str())
        .filter(|l| !l.is_empty())
        .collect();
    (!lines.is_empty()).then(|| lines.join(" · "))
}
