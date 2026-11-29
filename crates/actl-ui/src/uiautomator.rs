//! Android's `uiautomator dump`: `<hierarchy rotation="N"><node index text resource-id class package content-desc
//! checkable checked clickable enabled focusable focused scrollable long-clickable password selected
//! bounds="[x1,y1][x2,y2]">…</node></hierarchy>`, one top-level `node` per window.
//!
//! Android classes are mapped onto the kind vocabulary [`Tree::of`] and the queries know (`Button`, `StaticText`,
//! `Cell`, `TextField`, `NavigationBar`, `Keyboard`, `Alert`…), so its heuristics (what is a container, a bar, a
//! modal layer, a scroll area) apply unchanged. Android has no semantic bar classes, so bars, the status bar,
//! dialogs and the keyboard are told by conventional resource ids and packages.
//!
//! Texts: `label` is the text, else the content description; `name` is the content description when both exist
//! and differ (so both can be searched); `value` is an input field's text, or `1` / `0` for a checkable control (as
//! XCUITest reports switches). A password field's value is whatever the dump shows (dots), never more.
//!
//! A clickable container without text of its own (the usual list row: a clickable layout around a title and a
//! summary) becomes a `Cell` labelled with its first text, so it is found and tapped by that text with the row's
//! bounds. A row whose only checkable descendant isn't clickable by itself (a settings row with a switch the row
//! toggles) takes that control's kind and state, and the control is left without text so it isn't listed twice.

use quick_xml::{XmlVersion, events::Event};

use super::kind::*;
use super::node::{MAX_DEPTH, warn_parse_error};
use super::*;

const NODE_TAG: &str = "node";
const HIERARCHY_TAG: &str = "hierarchy";
const ID_MARK: &str = "id/";

/// The package of Android's system UI: the status bar, the notification shade, the lock screen
pub const SYSTEM_UI: &str = "com.android.systemui";
const PERMISSION_CONTROLLER: &str = "com.android.permissioncontroller";
/// Input methods known by package; others are recognised by `inputmethod` / `keyboard` in theirs
const IME_PACKAGES: [&str; 3] =
    ["com.google.android.inputmethod.latin", "com.samsung.android.honeyboard", "com.touchtype.swiftkey"];
/// Resource ids of the window decor's bar backgrounds
const SYSTEM_BAR_IDS: [&str; 2] = ["android:id/statusBarBackground", "android:id/navigationBarBackground"];
/// Short resource ids of a dialog's panel (`AlertDialog`, the runtime permission prompt)
const DIALOG_IDS: [&str; 2] = ["parentPanel", "grant_dialog"];
/// Short resource id of an `AlertDialog`'s title
const ALERT_TITLE_ID: &str = "alertTitle";

/// The part of a resource id after `id/`: `com.android.settings:id/title` → `title`. Ids without it are returned
/// whole
pub fn short_id(id: &str) -> &str {
    id.rfind(ID_MARK).map_or(id, |i| &id[i + ID_MARK.len()..])
}

/// The node as the dump has it, before it is mapped
#[derive(Default)]
struct Raw {
    text: String,
    desc: String,
    hint: String,
    id: String,
    class: String,
    package: String,
    checkable: bool,
    state: State,
    frame: Rect,
    children: Vec<Raw>,
}

impl Source {
    /// Reads a `uiautomator dump`. `scale` is the density scale (dpi / 160): bounds are physical pixels and are
    /// divided by it, so frames are in dp, the points everything else uses. Returns the display rotation the dump
    /// states (its `rotation` attribute), which needs no conversion of the frames: Android reports them in the current
    /// orientation already. Roots are put in drawing order (see `window_rank`). Cut off or broken XML keeps what
    /// was read and is marked incomplete
    pub fn from_uiautomator(xml: &str, scale: f64) -> (Source, Option<Rotation>) {
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let mut reader = quick_xml::Reader::from_str(xml);
        let mut incomplete = false;
        let mut rotation = None;
        // a dump is whole only between an opening and a closing `<hierarchy>`: an error text from uiautomator
        // ("ERROR: null root node returned by UiTestAutomationBridge."), nothing at all, or output cut off between
        // two windows is not a screen without elements
        let (mut opened, mut closed) = (false, false);
        let mut roots: Vec<Raw> = Vec::new();
        let mut open: Vec<Raw> = Vec::new();
        // levels skipped (too deep, or not a node) and not closed yet
        let mut skipped = 0usize;
        let attach = |roots: &mut Vec<Raw>, open: &mut Vec<Raw>, n: Raw| match open.last_mut() {
            Some(p) => p.children.push(n),
            None => roots.push(n),
        };
        loop {
            let (e, empty) = match reader.read_event() {
                Ok(Event::Start(e)) => (e, false),
                Ok(Event::Empty(e)) => (e, true),
                Ok(Event::End(e)) => {
                    if e.name().as_ref() == HIERARCHY_TAG {
                        closed = true;
                    } else if skipped > 0 {
                        skipped -= 1;
                    } else if e.name().as_ref() == NODE_TAG
                        && let Some(n) = open.pop()
                    {
                        attach(&mut roots, &mut open, n);
                    }
                    continue;
                }
                Ok(Event::Eof) => {
                    incomplete |= !open.is_empty() || !opened || !closed;
                    break;
                }
                Err(e) => {
                    warn_parse_error(reader.buffer_position(), &e);
                    incomplete = true;
                    break;
                }
                Ok(_) => continue,
            };
            let attrs: std::collections::HashMap<String, String> = e
                .attributes()
                .flatten()
                .map(|a| {
                    let v = a.normalized_value(XmlVersion::Implicit1_0).map(|c| c.into_owned()).unwrap_or_default();
                    (a.key.as_ref().to_owned(), v)
                })
                .collect();
            let attr = |k: &str| attrs.get(k).map(|v| v.trim().to_owned()).unwrap_or_default();
            if e.name().as_ref() == HIERARCHY_TAG {
                opened = true;
                closed |= empty;
                rotation = attr("rotation").parse().ok().and_then(Rotation::from_android);
                continue;
            }
            if skipped > 0 || e.name().as_ref() != NODE_TAG || open.len() >= MAX_DEPTH {
                incomplete |= skipped > 0 || open.len() >= MAX_DEPTH;
                skipped += usize::from(!empty);
                continue;
            }
            let flag = |k: &str| attr(k) == "true";
            let n = Raw {
                text: attr("text"),
                desc: attr("content-desc"),
                hint: attr("hint"),
                id: attr("resource-id"),
                class: attr("class"),
                package: attr("package"),
                checkable: flag("checkable"),
                state: State {
                    clickable: flag("clickable"),
                    long_clickable: flag("long-clickable"),
                    // a dump without the attribute (never seen) is taken as enabled
                    enabled: attr("enabled") != "false",
                    checked: None,
                    selected: flag("selected"),
                    focused: flag("focused"),
                    scrollable: flag("scrollable"),
                    password: flag("password"),
                },
                frame: bounds(&attr("bounds"), scale),
                children: Vec::new(),
            };
            let n = Raw { state: State { checked: n.checkable.then(|| flag("checked")), ..n.state }, ..n };
            if empty {
                attach(&mut roots, &mut open, n);
            } else {
                open.push(n);
            }
        }
        while let Some(n) = open.pop() {
            attach(&mut roots, &mut open, n);
        }
        let mut roots: Vec<Node> = roots.into_iter().map(|r| convert(r, &Context::default())).collect();
        for r in &mut roots {
            mark_dialog_window(r);
        }
        // stable: windows of one rank keep the dump's order
        roots.sort_by(|a, b| {
            window_rank(a)
                .cmp(&window_rank(b))
                .then_with(|| (b.frame.w * b.frame.h).total_cmp(&(a.frame.w * a.frame.h)))
        });
        // there is always a window: none means the read failed
        let incomplete = incomplete || roots.is_empty();
        (Source { roots, incomplete }, rotation)
    }
}

/// `[x1,y1][x2,y2]` in pixels → a rectangle in points; anything else is an empty rectangle (not on the screen)
fn bounds(s: &str, scale: f64) -> Rect {
    let nums: Vec<f64> =
        s.split(['[', ']', ',']).filter(|p| !p.trim().is_empty()).filter_map(|p| p.trim().parse().ok()).collect();
    match nums[..] {
        [x1, y1, x2, y2] if x2 >= x1 && y2 >= y1 => {
            Rect { x: x1 / scale, y: y1 / scale, w: (x2 - x1) / scale, h: (y2 - y1) / scale }
        }
        _ => Rect::default(),
    }
}

/// The drawing order of the windows, bottom first. Newer dumps list several windows, but which way round isn't
/// documented and may differ between versions, so their order is worked out from what they are: apps, then the
/// dialogs, then the system UI (status and navigation bars, notification shade: above an app's dialogs), then the
/// keyboard; within one rank larger windows go
/// below smaller ones (a popup over its activity)
fn window_rank(root: &Node) -> u8 {
    if root.nodes().any(|n| n.kind == KEYBOARD) {
        3
    } else if root.package == SYSTEM_UI && !root.nodes().any(|n| n.kind == ALERT) {
        2
    } else if root.nodes().any(|n| n.kind == ALERT) {
        1
    } else {
        0
    }
}

/// What a node's mapping needs to know of its ancestors
#[derive(Default, Clone)]
struct Context {
    package: String,
    in_web: bool,
    in_ime: bool,
}

/// An input method's package: a known one, or one with a name part saying so (`….inputmethod.…`, `….keyboard`,
/// `…honeyboard`). Only whole name parts: `com.example.keyboardshop` is an app
pub(crate) fn is_ime(package: &str) -> bool {
    IME_PACKAGES.contains(&package)
        || package.split('.').any(|part| part.contains("inputmethod") || part.ends_with("keyboard"))
}

/// The class name without its package and outer class: `android.widget.SearchView$SearchAutoComplete` →
/// `SearchAutoComplete`. An anonymous class (`Foo$1`) keeps its outer name
fn short_class(class: &str) -> &str {
    let tail = class.rsplit('.').next().unwrap_or(class);
    match tail.rsplit_once('$') {
        Some((outer, inner)) if inner.chars().all(|c| c.is_ascii_digit()) => outer,
        Some((_, inner)) => inner,
        None => tail,
    }
}

/// The kind for a class, before ids, packages and states refine it; plain containers are `Other`. `None`: a class
/// this doesn't know (it keeps its short name)
fn class_kind(short: &str, text: &str, password: bool) -> Option<&'static str> {
    let ends = |s: &str| short.ends_with(s);
    let has = |s: &str| short.contains(s);
    let editable = has("EditText") || ends("AutoCompleteTextView");
    Some(match () {
        _ if short == "SearchAutoComplete" => SEARCH_FIELD,
        _ if editable && password => SECURE_TEXT_FIELD,
        _ if editable => TEXT_FIELD,
        // not `ViewSwitcher` / `TextSwitcher`, containers that only swap their children
        _ if ends("Switch") || ends("SwitchCompat") || ends("SwitchMaterial") || ends("ToggleButton") => SWITCH,
        _ if has("CheckBox") || ends("CheckedTextView") => CHECK_BOX,
        _ if has("RadioButton") => RADIO_BUTTON,
        _ if ends("Button") || short == "Chip" || ends("Spinner") || ends("MenuItemView") => BUTTON,
        _ if ends("WebView") => WEB_VIEW,
        _ if ends("TextView") => STATIC_TEXT,
        _ if ends("ImageView") => IMAGE,
        // indeterminate or not can't be told from the dump: one without text is taken for a spinner
        _ if has("ProgressBar") || has("ProgressIndicator") => {
            if text.is_empty() {
                ACTIVITY_INDICATOR
            } else {
                PROGRESS_BAR
            }
        }
        _ if has("SeekBar") || ends("Slider") || ends("RatingBar") => SLIDER,
        _ if ends("RecyclerView") || ends("ListView") || ends("GridView") || ends("ScrollView") || has("ViewPager") => {
            SCROLL_VIEW
        }
        _ if ends("Toolbar") => NAVIGATION_BAR,
        _ if ends("BottomNavigationView") || short == "NavigationBarView" || ends("TabLayout") => TAB_BAR,
        _ if ends("NavigationItemView") || short == "NavigationBarItemView" || short == "TabView" => TAB,
        _ if short == "View" || ends("ViewGroup") || ends("Layout") || ends("View") || ends("Group") => OTHER,
        _ => return None,
    })
}

/// A node and what is under it. Only this recurses, with a small frame: the mapping and the clean-up are calls of
/// their own, so a tree as deep as [`MAX_DEPTH`] fits a thread's stack
fn convert(mut raw: Raw, parent: &Context) -> Node {
    let children = std::mem::take(&mut raw.children);
    let (mut n, ctx) = map(raw, parent, children.is_empty());
    n.children = children.into_iter().map(|c| convert(c, &ctx)).collect();
    finish(&mut n);
    n
}

/// The node itself, without its children, and the context they are mapped in
#[inline(never)]
fn map(raw: Raw, parent: &Context, leaf: bool) -> (Node, Context) {
    let short = short_class(&raw.class).to_owned();
    let sid = short_id(&raw.id).to_owned();
    let mapped = class_kind(&short, &raw.text, raw.state.password);
    let known = mapped.is_some();
    let mut kind = mapped.unwrap_or(&short).to_owned();
    let package = if raw.package.is_empty() { parent.package.clone() } else { raw.package.clone() };
    // a plain container, or a class this doesn't know: what ids, states and children may still make more specific
    let container = kind == OTHER || !known;
    let ime = is_ime(&package);

    // conventional ids standing in for the bar and dialog classes Android doesn't have
    let sys_bar = SYSTEM_BAR_IDS.contains(&raw.id.as_str()) || (package == SYSTEM_UI && sid.starts_with("status_bar"));
    if sys_bar {
        kind = STATUS_BAR.to_owned();
    } else if ime && !parent.in_ime {
        // the input method window's top node: everything in it is the keyboard
        kind = KEYBOARD.to_owned();
    } else if container && DIALOG_IDS.contains(&sid.as_str()) {
        kind = ALERT.to_owned();
    } else if container && (sid.starts_with("action_bar") || sid == "toolbar" || sid.ends_with("_toolbar")) {
        kind = NAVIGATION_BAR.to_owned();
    } else if container && sid.contains("bottom_nav") {
        kind = TAB_BAR.to_owned();
    } else if container && raw.checkable {
        // a checkable view of no known class (Compose's toggleable rows and switches)
        kind = SWITCH.to_owned();
    } else if container && raw.state.scrollable {
        kind = SCROLL_VIEW.to_owned();
    }

    let ctx =
        Context { package: package.clone(), in_web: parent.in_web || kind == WEB_VIEW, in_ime: parent.in_ime || ime };
    let clickable = raw.state.clickable;
    // what can be tapped: a key of the keyboard, a link in a page, a button
    // still a plain container after the refinements above
    let container = kind == OTHER || (!known && kind == short);
    if ctx.in_ime && kind != KEYBOARD && leaf && !(raw.text.is_empty() && raw.desc.is_empty()) {
        kind = KEY.to_owned();
    } else if clickable && leaf && (kind == IMAGE || container) {
        kind = (if ctx.in_web { LINK } else { BUTTON }).to_owned();
    } else if clickable && !leaf && container {
        kind = (if ctx.in_web { LINK } else { CELL }).to_owned();
    }

    // a password node of any class is a password field: its text is never taken for a label
    if raw.state.password && !matches!(kind.as_str(), TEXT_FIELD | SECURE_TEXT_FIELD | SEARCH_FIELD) {
        kind = SECURE_TEXT_FIELD.to_owned();
    }
    let editable = matches!(kind.as_str(), TEXT_FIELD | SECURE_TEXT_FIELD | SEARCH_FIELD);
    let (label, name, value) = if editable {
        // the hint stands in for the text while the field is empty (older dumps report it as the text)
        let typed = if raw.text == raw.hint { String::new() } else { raw.text.clone() };
        let label = [&raw.desc, &raw.hint].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default();
        (label, String::new(), typed)
    } else {
        let label = if raw.text.is_empty() { raw.desc.clone() } else { raw.text.clone() };
        let name = if !raw.text.is_empty() && !raw.desc.is_empty() && raw.desc != raw.text {
            raw.desc.clone()
        } else {
            String::new()
        };
        let value = raw.state.checked.map(checked_value).unwrap_or_default();
        (label, name, value)
    };
    let n =
        Node { kind, label, name, value, id: raw.id, package, state: raw.state, frame: raw.frame, children: vec![] };
    (n, ctx)
}

/// What a node takes from its children once they are mapped
#[inline(never)]
fn finish(n: &mut Node) {
    if matches!(n.kind.as_str(), CELL | BUTTON | LINK | TAB | SWITCH | CHECK_BOX | RADIO_BUTTON) && n.state.clickable {
        adopt_toggle(n);
        inherit_label(n);
    }
    if n.kind == ALERT {
        inherit_label(n);
    }
}

fn checked_value(on: bool) -> String {
    (if on { "1" } else { "0" }).to_owned()
}

/// A text-less container takes the text of what it holds: a row its title, a dialog its title
fn inherit_label(n: &mut Node) {
    if !n.label.is_empty() || !n.name.is_empty() {
        return;
    }
    let title = n.nodes().find(|d| short_id(&d.id) == ALERT_TITLE_ID && !d.label.is_empty()).map(|d| d.label.clone());
    // text first: an avatar's description ("Profile picture") before the name next to it isn't the row's title
    let inner = || n.children.iter().filter(|c| !c.state.clickable);
    let text = || inner().find_map(Node::first_text).map(str::to_owned);
    let first = || inner().find_map(Node::first_label).map(str::to_owned);
    if let Some(l) = title.or_else(text).or_else(first) {
        n.label = l;
    }
}

/// A row that toggles the one checkable control in it (the control isn't clickable by itself) is that control:
/// the row takes its kind and state, the control loses its text and state so it isn't listed apart from its row
fn adopt_toggle(row: &mut Node) {
    /// Checkable descendants not inside a clickable one (those are tapped by themselves)
    fn count(n: &Node) -> usize {
        n.children
            .iter()
            .filter(|c| !c.state.clickable)
            .map(|c| usize::from(c.state.checked.is_some()) + count(c))
            .sum()
    }
    fn take(n: &mut Node) -> Option<(String, Option<bool>, String)> {
        for c in n.children.iter_mut().filter(|c| !c.state.clickable) {
            if c.state.checked.is_some() {
                // the row stands for it now: without text or state it isn't listed (nor kept by its resource id)
                c.label.clear();
                c.name.clear();
                return Some((c.kind.clone(), c.state.checked.take(), std::mem::take(&mut c.value)));
            }
            if let Some(t) = take(c) {
                return Some(t);
            }
        }
        None
    }
    /// The first of them
    fn first(n: &Node) -> Option<&Node> {
        n.children
            .iter()
            .filter(|c| !c.state.clickable)
            .find_map(|c| c.state.checked.is_some().then_some(c).or_else(|| first(c)))
    }
    // only a control without text of its own: one with text ("Remember me") is a control of its own in a larger
    // clickable area, and keeps its text
    if row.kind != CELL || count(row) != 1 || first(row).is_none_or(|c| !c.label.is_empty() || !c.name.is_empty()) {
        return;
    }
    let id = first(row).map(|c| c.id.clone()).unwrap_or_default();
    if let Some((kind, checked, value)) = take(row) {
        row.kind = kind;
        row.state.checked = checked;
        row.value = value;
        // selected by the control's id as before
        if row.id.is_empty() {
            row.id = id;
        }
    }
}

/// A dialog window with no panel id known to [`DIALOG_IDS`] (an app's own `AlertDialog` theme, a permission prompt
/// laid out differently) still counts as one: its top node is the `Alert`
fn mark_dialog_window(root: &mut Node) {
    if root.nodes().any(|n| n.kind == ALERT) {
        return;
    }
    let dialog = root.package == PERMISSION_CONTROLLER || root.nodes().any(|n| short_id(&n.id) == ALERT_TITLE_ID);
    if dialog && root.kind == OTHER {
        root.kind = ALERT.to_owned();
        inherit_label(root);
    }
}

#[cfg(test)]
pub(super) fn short_class_for_test(class: &str) -> &str {
    short_class(class)
}

#[cfg(test)]
pub(super) fn bounds_for_test(s: &str, scale: f64) -> Rect {
    bounds(s, scale)
}
