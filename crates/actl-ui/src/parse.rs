//! From a tree as read ([`Source`]) to a [`Tree`]: which elements are kept, in which layer, and what covers what

use super::kind::*;
use super::query::clip;
use super::*;

/// Scrolling content areas
const SCROLLERS: [&str; 5] = [SCROLL_VIEW, TABLE, COLLECTION_VIEW, WEB_VIEW, TEXT_VIEW];
/// Layers above everything else
const MODALS: [&str; 4] = [KEYBOARD, ALERT, SHEET, POPOVER];
/// Layers that are a group of their own: what is in one doesn't cover the rest of it (a dialog's buttons come before
/// the dialog's own background layers)
const GROUPS: [&str; 7] = [TOOLBAR, TAB_BAR, NAVIGATION_BAR, KEYBOARD, ALERT, SHEET, POPOVER];

/// A child text that their label already contains isn't listed apart from them
const CONTAINERS: [&str; 13] =
    [BUTTON, CELL, LINK, ICON, MENU_ITEM, SEARCH_FIELD, TEXT_FIELD, SWITCH, CHECK_BOX, RADIO_BUTTON, TAB, KEY, ALERT];

/// Input fields: kept even without any text, so they can be typed into
pub(super) const EDITABLE: [&str; 4] = [TEXT_FIELD, SEARCH_FIELD, TEXT_VIEW, SECURE_TEXT_FIELD];

/// What a text-less layer that covers something is called, for the caller: its first text otherwise
fn unnamed(kind: &str) -> String {
    match kind {
        KEYBOARD => actl_l10n::tr!("键盘", "the keyboard").to_owned(),
        STATUS_BAR => actl_l10n::tr!("系统栏", "the system bar").to_owned(),
        _ => String::new(),
    }
}

/// Only an identifier a developer gave, no text for people: `label-view`, `launch_logo`, a UUID
fn looks_like_identifier(s: &str) -> bool {
    s.len() >= 3 && s.is_ascii() && !s.contains(char::is_whitespace) && s.contains(['_', '-', '.', ':'])
}

/// A scroll bar: an `Other` whose value is the scroll position as a percentage, about 30 points across and running
/// most of the way along what it scrolls (`within`: the scroll view's visible size, or the screen when there is none,
/// as on the home screen). In the device samples the bars are 25-31 points thick and at least 68% as long as that, but
/// aren't flush with its edge. A custom progress strip reporting a percentage is thinner or shorter, so it stays.
/// The label depends on the system language ("垂直滚动条, 1页", "Vertikaler Rollbalken, 1 Seite", …), so it is only an
/// extra hint for Chinese and English
pub(super) fn is_scroll_bar(kind: &str, label: &str, value: &str, size: (f64, f64), within: (f64, f64)) -> bool {
    if kind != OTHER {
        return false;
    }
    if label.contains("滚动条") || label.to_lowercase().contains("scroll bar") {
        return true;
    }
    let (thick, long, room) = if size.1 >= size.0 { (size.0, size.1, within.1) } else { (size.1, size.0, within.0) };
    is_percentage(value) && (24.0..=32.0).contains(&thick) && long >= room * 0.6
}

/// "0%", "73 %" (with a no-break space in German and French), "%40" (Turkish)
pub(super) fn is_percentage(v: &str) -> bool {
    let v = v.trim();
    let n = v.strip_suffix('%').or_else(|| v.strip_prefix('%')).map(str::trim);
    n.is_some_and(|n| !n.is_empty() && n.chars().all(char::is_numeric))
}

/// Python's `round()` (to even): half a point doesn't matter here, but output matches the original toolkit's exactly
fn py_round(v: f64) -> i64 {
    let r = v.round();
    if (v - v.trunc()).abs() == 0.5 && (r as i64) % 2 != 0 { (r - v.signum()) as i64 } else { r as i64 }
}

pub fn parse(xml: &str, view: impl Into<View>) -> Vec<Element> {
    parse_tree(xml, view).elements
}

/// The XCUITest-style XML as a [`Tree`] ([`Source::from_xml`], then [`Tree::of`])
pub fn parse_tree(xml: &str, view: impl Into<View>) -> Tree {
    Tree::of(&Source::from_xml(xml), view)
}

impl Tree {
    /// The tree read, on a screen like `view`: the elements kept, and what can cover them (see the crate's docs).
    /// Frames are taken as they are: in screen coordinates of the current orientation
    pub fn of(source: &Source, view: impl Into<View>) -> Tree {
        let view = view.into();
        let mut w = Walk {
            screen: view.screen,
            seen: std::collections::HashSet::new(),
            tree: Tree::default(),
            stack: Vec::new(),
            n: 0,
        };
        for r in &source.roots {
            w.walk(r);
        }
        w.tree.incomplete = source.incomplete;
        w.tree.screen = Some(view.screen);
        w.tree
    }
}

/// A node being walked, for its descendants
struct Open {
    /// In a toolbar or tab bar
    in_bar: bool,
    /// In a navigation bar, toolbar or tab bar
    on_bar: bool,
    /// In scrolling content
    in_scroll: bool,
    /// Itself when it is a scroll area, else its parent's (screen coordinates)
    scroller: Option<Rect>,
    /// In a keyboard or dialog
    modal: bool,
    group: usize,
    in_status_bar: bool,
    kind: String,
    kept: Option<usize>,
    blocker: Option<usize>,
}

/// One walk of the tree
struct Walk {
    screen: ScreenSize,
    /// (text, place) of what was kept: a child repeating its parent is dropped
    seen: std::collections::HashSet<(String, i64, i64, i64, i64)>,
    tree: Tree,
    stack: Vec<Open>,
    /// Node number (preorder, from 1)
    n: usize,
}

impl Walk {
    fn walk(&mut self, node: &Node) {
        let o = self.open(node);
        self.stack.push(o);
        for c in &node.children {
            self.walk(c);
        }
        let o = self.stack.pop().expect("pushed above");
        // all descendants walked: their numbers end here
        if let Some(i) = o.kept {
            self.tree.elements[i].span.1 = self.n;
        }
        if let Some(i) = o.blocker {
            self.tree.blockers[i].span.1 = self.n;
        }
    }

    /// One node: whether it is kept, whether it covers others, and what its children need to know
    fn open(&mut self, node: &Node) -> Open {
        let Walk { screen, seen, tree, stack, n } = self;
        let (sw, sh) = (screen.width, screen.height);
        *n += 1;
        let n = *n;
        let (label, name, value) = (node.label.clone(), node.name.clone(), node.value.clone());
        let scr = node.frame;
        let kind = node.kind.clone();
        let parent = stack.last();
        let in_status_bar = kind == STATUS_BAR || parent.is_some_and(|p| p.in_status_bar);
        let in_bar = matches!(kind.as_str(), TOOLBAR | TAB_BAR) || parent.is_some_and(|p| p.in_bar);
        let on_bar = in_bar || kind == NAVIGATION_BAR || parent.is_some_and(|p| p.on_bar);
        // the children are in the scrolling content (the scroll area itself isn't: it is the area)
        let in_scroll = parent.is_some_and(|p| p.in_scroll || SCROLLERS.contains(&p.kind.as_str()));
        let modal = MODALS.contains(&kind.as_str()) || parent.is_some_and(|p| p.modal);
        let group = if GROUPS.contains(&kind.as_str()) { n } else { parent.map_or(0, |p| p.group) };
        let onscreen =
            scr.w > 0.0 && scr.h > 0.0 && scr.x < sw && scr.y < sh && scr.x + scr.w > 0.0 && scr.y + scr.h > 0.0;
        let (vx1, vy1) = (scr.x.max(0.0), scr.y.max(0.0));
        let visible = Rect { x: vx1, y: vy1, w: (scr.x + scr.w).min(sw) - vx1, h: (scr.y + scr.h).min(sh) - vy1 };
        let text = [&label, &name, &value].into_iter().find(|s| !s.is_empty()).cloned();
        let scroll_area = parent.and_then(|p| p.scroller).map_or((sw, sh), |s| (s.w, s.h));
        let scroll_bar = is_scroll_bar(&kind, &label, &value, (scr.w, scr.h), scroll_area);
        if kind == ACTIVITY_INDICATOR && onscreen {
            tree.loading = true;
        }
        // a dialog covers what is behind it however large it is: a full-screen dialog window dims the whole screen
        let dialog = kind == ALERT;

        // what can cover others: on the screen, not a transparent container over most of it, not a line or scroll bar
        let blocker = (onscreen
            && !in_scroll
            && !SCROLLERS.contains(&kind.as_str())
            && !scroll_bar
            && !matches!(kind.as_str(), APPLICATION | WINDOW)
            && visible.w >= 8.0
            && visible.h >= 8.0
            && (dialog || visible.w * visible.h < sw * sh * 0.5))
            .then(|| {
                let name = text.as_deref().map_or_else(|| unnamed(&kind), |t| clip(t, 20, 20));
                tree.blockers.push(Blocker {
                    span: (n, n),
                    rect: visible,
                    floating: in_bar || modal,
                    modal,
                    group,
                    name,
                });
                tree.blockers.len() - 1
            });
        // A window holding a dialog takes every touch while it is up (a modal window: a touch outside dismisses it or
        // is swallowed), so it covers everything drawn before it, wherever its own bounds end
        if stack.is_empty()
            && let Some(alert) = node.nodes().find(|d| d.kind == ALERT)
        {
            let name = clip(alert.first_label().unwrap_or_default(), 20, 20);
            let rect = Rect { x: 0.0, y: 0.0, w: sw, h: sh };
            tree.blockers.push(Blocker { span: (n, n), rect, floating: true, modal: true, group: n, name });
        }
        if let Some(t) = &text {
            for o in stack.iter() {
                if let Some(i) = o.blocker
                    && tree.blockers[i].name.is_empty()
                {
                    tree.blockers[i].name = clip(t, 20, 20);
                }
            }
        }

        let scroller = if SCROLLERS.contains(&kind.as_str()) { Some(visible) } else { parent.and_then(|p| p.scroller) };
        let kind_for_children = kind.clone();
        // text-less nodes an agent can still act on: the keyboard, input fields, and controls with a resource id
        // (an icon button), which they are described and selected by
        // (an icon button), which they are described and selected by. Not bars and scroll areas: what is in them says
        // what they are
        let container = GROUPS.contains(&kind.as_str()) || SCROLLERS.contains(&kind.as_str());
        let actionable = kind == KEYBOARD
            || EDITABLE.contains(&kind.as_str())
            || (!container && !node.id.is_empty() && (node.state.clickable || node.state.checked.is_some()));
        let key = text.clone().or_else(|| actionable.then(|| format!("#{}", node.id)));
        let kept = key.filter(|key| {
            let text = text.as_deref().unwrap_or_default();
            let noise = !onscreen
                || (scr.w >= sw && scr.h >= sh && !dialog)
                || scroll_bar
                || (in_status_bar && kind != BUTTON)
                || (matches!(kind.as_str(), OTHER | IMAGE)
                    && value.is_empty()
                    && (label.is_empty() || label == name)
                    && looks_like_identifier(&name))
                // an icon in a labelled button or row, and text repeating its label
                || (!text.is_empty()
                    && matches!(kind.as_str(), STATIC_TEXT | IMAGE)
                    && stack.iter().filter_map(|o| o.kept).map(|i| &tree.elements[i]).any(|a| {
                        CONTAINERS.contains(&a.kind.as_str())
                            && !a.label.is_empty()
                            && (kind == IMAGE || a.label.contains(text))
                    }));
            !noise && seen.insert((key.clone(), py_round(scr.x), py_round(scr.y), py_round(scr.w), py_round(scr.h)))
        });
        let kept = kept.map(|_| {
            tree.elements.push(Element {
                kind,
                label,
                name,
                value,
                id: node.id.clone(),
                package: node.package.clone(),
                state: node.state,
                center: (py_round(visible.x + visible.w / 2.0), py_round(visible.y + visible.h / 2.0)),
                size: (py_round(scr.w), py_round(scr.h)),
                visible,
                span: (n, n),
                layer: if on_bar {
                    Layer::Bar
                } else if in_scroll {
                    Layer::Scroll
                } else {
                    Layer::Plain
                },
                group,
                scroller: parent.and_then(|p| p.scroller),
            });
            tree.elements.len() - 1
        });
        Open {
            in_bar,
            on_bar,
            in_scroll,
            scroller,
            modal,
            group,
            kind: kind_for_children,
            in_status_bar,
            kept,
            blocker,
        }
    }
}
