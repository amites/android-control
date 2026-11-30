//! Finding in a parsed tree: elements by text, where to tap, comparing with the previous read

use super::kind::*;
use super::parse::EDITABLE;
use super::*;

impl Tree {
    /// Looks the same as another tree: the same elements with the same texts, at most `tol` points apart.
    /// The tail of a list's fling moves a point or two per read; waiting for exactly the same takes a second or two more
    pub fn close_to(&self, o: &Tree, tol: i64) -> bool {
        self.loading == o.loading
            && self.elements.len() == o.elements.len()
            && self.elements.iter().zip(&o.elements).all(|(a, b)| {
                (&a.kind, &a.label, &a.name, &a.value, a.size) == (&b.kind, &b.label, &b.name, &b.value, b.size)
                    && (a.center.0 - b.center.0).abs() <= tol
                    && (a.center.1 - b.center.1).abs() <= tol
            })
    }

    /// Whether a list stopped after a swipe: only positions along the swipe (`vertical`) count, not values or the
    /// other axis. A page's carousel or a playback position keeps changing while the list has stopped
    pub fn still_along(&self, o: &Tree, vertical: bool, tol: i64) -> bool {
        self.elements.len() == o.elements.len()
            && self.elements.iter().zip(&o.elements).all(|(a, b)| {
                let (pa, pb) = if vertical { (a.center.1, b.center.1) } else { (a.center.0, b.center.0) };
                (&a.kind, &a.label, &a.name) == (&b.kind, &b.label, &b.name) && (pa - pb).abs() <= tol
            })
    }

    /// [`Self::still_along`], judged on the elements both reads have: a list that scrolls moves cells in and out at its
    /// edges, so the two lists differ while it moves and right after it stops. Matched by type, label and name, in
    /// order of appearance; at least half of the smaller read (and 3) must match, and all of them stand still
    pub fn still_along_common(&self, o: &Tree, vertical: bool, tol: i64) -> bool {
        fn key(e: &Element) -> (&str, &str, &str) {
            (e.kind.as_str(), e.label.as_str(), e.name.as_str())
        }
        let mut theirs: std::collections::HashMap<(&str, &str, &str), std::collections::VecDeque<&Element>> =
            std::collections::HashMap::new();
        for e in &o.elements {
            theirs.entry(key(e)).or_default().push_back(e);
        }
        let mut matched = 0usize;
        for a in &self.elements {
            let Some(b) = theirs.get_mut(&key(a)).and_then(|q| q.pop_front()) else { continue };
            let (pa, pb) = if vertical { (a.center.1, b.center.1) } else { (a.center.0, b.center.0) };
            if (pa - pb).abs() > tol {
                return false;
            }
            matched += 1;
        }
        let smaller = self.elements.len().min(o.elements.len());
        matched >= 3 && matched * 2 >= smaller
    }

    /// A dialog (a permission prompt, an app's own alert)
    pub fn alert(&self) -> Option<&Element> {
        self.elements.iter().find(|e| e.kind == ALERT)
    }

    /// Where a tap on `e` lands. The tree says nothing about visibility, so it is worked out from positions: what
    /// comes after it in the tree (later windows included), isn't its descendant and can cover it is drawn above it.
    /// Order alone would mislead (a row's background layer after its button), so it is limited by layer:
    /// - elements in bars are only covered by the keyboard and dialogs
    /// - elements in scrolling content are covered by anything outside the content (a floating bar, a banner), but
    ///   not by non-modal layers as large as the whole scroll area or larger: those are its background or edge effects
    /// - other elements are only covered by the floating layers (toolbars, tab bars, keyboard, dialogs)
    pub fn tap_point(&self, e: &Element) -> TapPoint {
        let can_cover = |b: &Blocker| {
            (e.group == 0 || b.group != e.group)
                && match e.layer {
                    Layer::Bar => b.modal,
                    Layer::Scroll => b.modal || !e.scroller.is_some_and(|s| b.rect.covers(&s)),
                    Layer::Plain => b.floating,
                }
        };
        let cover =
            |p: (f64, f64)| self.blockers.iter().find(|b| b.span.0 > e.span.1 && can_cover(b) && b.rect.contains(p));
        let center = (e.center.0 as f64, e.center.1 as f64);
        let Some(first) = cover(center) else { return TapPoint::Center(center) };
        let v = e.visible;
        let inset = (v.w / 4.0).min(v.h / 4.0).min(4.0);
        let along =
            |start: f64, len: f64, n: usize, i: usize| start + inset + (len - 2.0 * inset) * i as f64 / (n - 1) as f64;
        let mut points: Vec<(f64, f64)> = (0..7)
            .flat_map(|i| (0..5).map(move |j| (i, j)))
            .map(|(i, j)| (along(v.x, v.w, 7, i), along(v.y, v.h, 5, j)))
            .collect();
        let d = |p: &(f64, f64)| (p.0 - center.0).powi(2) + (p.1 - center.1).powi(2);
        points.sort_by(|a, b| d(a).total_cmp(&d(b)));
        let by = if first.name.is_empty() {
            actl_l10n::tr!("没有文字的浮层", "an overlay without text").to_owned()
        } else {
            first.name.clone()
        };
        match points.into_iter().find(|p| cover(*p).is_none()) {
            Some(p) => TapPoint::Moved { at: (p.0.round(), p.1.round()), by },
            None => TapPoint::Covered { by },
        }
    }
}

/// Long text clipped for display (filtering and tapping by text still use all of it)
pub(super) fn clip(s: &str, max: usize, keep: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        s.to_owned()
    } else {
        actl_l10n::trf!("{}…(共 {n} 字)", "{}…({n} characters)", s.chars().take(keep).collect::<String>())
    }
}

/// The longest label returned whole when the caller asks for full text
pub const FULL_TEXT_MAX: usize = 4000;

/// `s` cut to `max` characters, with `…` after the cut when something was left out
pub fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_owned() } else { s.chars().take(max).chain(['…']).collect() }
}

impl Element {
    /// Inside a scroll area's content (a list's rows, a page): what a swipe moves. Bars, a scroll area itself and
    /// what lies outside one don't move with it. A tree read natively has no scroll areas: nothing is
    pub fn in_scroll(&self) -> bool {
        self.layer == Layer::Scroll
    }

    /// `needle` is already lowercase so a page of elements can share it. Matches the kind and the short resource id
    /// too, which a search by text doesn't
    pub fn matches_filter(&self, needle: &str) -> bool {
        self.contains_text(needle)
            || self.kind.to_lowercase().contains(needle)
            || (!self.id.is_empty() && short_id(&self.id).to_lowercase().contains(needle))
    }

    /// Has resource id `id`, in full or after `id/`. An element without one (the XCUITest-style XML) is matched by
    /// its name, the accessibility identifier there
    pub fn has_id(&self, id: &str) -> bool {
        if self.id.is_empty() { self.name == id } else { self.id == id || short_id(&self.id) == id }
    }

    /// No text at all: known only by its resource id (an icon button, a switch) or its kind
    fn textless(&self) -> bool {
        self.label.is_empty() && self.name.is_empty() && self.text_value().is_empty()
    }

    /// The value as text: a toggle's `1` / `0` isn't (it shows as `checked` / `unchecked`)
    fn text_value(&self) -> &str {
        let toggle = self.state.checked.is_some() && matches!(self.value.as_str(), "1" | "0");
        if toggle { "" } else { &self.value }
    }

    /// Exactly `text`: its label or name, or, for an element without text, its short resource id (what
    /// [`Self::describe`] shows for it)
    fn says(&self, text: &str) -> bool {
        self.label == text
            || self.name == text
            || (self.textless() && !self.id.is_empty() && short_id(&self.id) == text)
    }

    pub fn contains_text(&self, needle: &str) -> bool {
        needle.is_empty() || self.haystack().contains(needle)
    }

    fn haystack(&self) -> String {
        format!("{} {} {}", self.label, self.name, self.value).to_lowercase()
    }

    /// One compact line, as sent to agents: `Button "Display" @(215,676) 390x53`, with the content description when
    /// it differs (`desc="…"`), a field's value, the state when it matters (`checked`, `unchecked`, `disabled`,
    /// `focused`, `selected`), and the short resource id only for an element without text. Long texts are clipped
    pub fn describe(&self) -> String {
        self.describe_with(false)
    }

    /// [`Self::describe`]; with `full` the texts are given whole (up to [`FULL_TEXT_MAX`] characters)
    pub fn describe_with(&self, full: bool) -> String {
        format!(
            "{} @({},{}) {}x{}",
            self.describe_text_with(full),
            self.center.0,
            self.center.1,
            self.size.0,
            self.size.1
        )
    }

    /// Text, identifier and state without a position. Suitable for rows collected from earlier viewports.
    pub fn describe_text(&self) -> String {
        self.describe_text_with(false)
    }

    /// Whether [`Self::describe`] leaves out part of a text that `describe_with(true)` gives
    pub fn shortened(&self) -> bool {
        self.describe_text_with(false) != self.describe_text_with(true)
    }

    /// Whether a text of this element is longer than [`FULL_TEXT_MAX`], so even the full listing cuts it
    pub fn over_full_text_max(&self) -> bool {
        [&self.label, &self.name, &self.value].into_iter().any(|s| s.chars().count() > FULL_TEXT_MAX)
    }

    /// [`Self::describe_text`]; with `full` the texts are given whole (up to [`FULL_TEXT_MAX`] characters)
    pub fn describe_text_with(&self, full: bool) -> String {
        let cut = |s: &str, max: usize, keep: usize| if full { shorten(s, FULL_TEXT_MAX) } else { clip(s, max, keep) };
        let value = self.text_value();
        let text = [self.label.as_str(), &self.name, value].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
        let mut s = if !text.is_empty() {
            format!("{} \"{}\"", self.kind, cut(text, 80, 60))
        } else if !self.id.is_empty() {
            format!("{} id=\"{}\"", self.kind, cut(short_id(&self.id), 48, 40))
        } else {
            self.kind.clone()
        };
        if !self.name.is_empty() && !self.label.is_empty() && self.name != self.label {
            s += &format!(" desc=\"{}\"", cut(&self.name, 48, 40));
        }
        if !value.is_empty() && value != text && value != self.label && value != self.name {
            s += &format!(" value=\"{}\"", cut(value, 60, 60));
        }
        let flags = [
            (self.state.checked == Some(true), CHECKED),
            (self.state.checked == Some(false), UNCHECKED),
            (!self.state.enabled, DISABLED),
            (self.state.focused, FOCUSED),
            (self.state.selected, SELECTED),
        ];
        for (_, f) in flags.iter().filter(|(on, _)| *on) {
            s.push(' ');
            s += f;
        }
        s
    }
}

/// State words in [`Element::describe`]: the same in every language, like the kinds, so agents can rely on them
const CHECKED: &str = "checked";
const UNCHECKED: &str = "unchecked";
const DISABLED: &str = "disabled";
const FOCUSED: &str = "focused";
const SELECTED: &str = "selected";

/// How [`Selector::text`] is matched against elements
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MatchMode {
    /// Exact label or name first, falling back to case-insensitive substring match
    #[default]
    Auto,
    /// Exact label or name match only
    Exact,
    /// Case-insensitive substring match in label, name, or value
    Contains,
}

/// Combined element filter: optional text plus optional type (`kind`), resource id (`id`: in full or the part after
/// `id/`; the name for elements without one), and [`MatchMode`]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Selector<'a> {
    pub text: &'a str,
    pub kind: Option<&'a str>,
    pub id: Option<&'a str>,
    pub mode: MatchMode,
}

impl<'a> Selector<'a> {
    pub fn text(text: &'a str) -> Self {
        Self { text, kind: None, id: None, mode: MatchMode::Auto }
    }

    /// Whether `e` satisfies the structural constraints (`kind` and `id`), ignoring `text`
    pub fn matches_structure(&self, e: &Element) -> bool {
        if let Some(kind) = self.kind.filter(|k| !k.is_empty()) {
            const PREFIX: &str = "XCUIElementType";
            let wanted = kind
                .get(..PREFIX.len())
                .filter(|p| p.eq_ignore_ascii_case(PREFIX))
                .map_or(kind, |_| &kind[PREFIX.len()..]);
            if !e.kind.eq_ignore_ascii_case(wanted) {
                return false;
            }
        }
        if let Some(id) = self.id.filter(|s| !s.is_empty())
            && !e.has_id(id)
        {
            return false;
        }
        true
    }
}

/// Elements whose kind, label, name, value or short resource id contains `text` (case-insensitive). For listing
/// elements: can filter by kind (`TextField`)
pub fn filter<'a>(elements: &'a [Element], text: &str) -> Vec<&'a Element> {
    let t = text.to_lowercase();
    elements.iter().filter(|e| e.matches_filter(&t)).collect()
}

/// Elements by text: those whose label or name is exactly it first (a text-less element's short resource id counts),
/// else those whose label, name or value contains it (not the kind)
pub fn find<'a>(elements: &'a [Element], text: &str) -> Vec<&'a Element> {
    find_matching(elements, Selector::text(text))
}

/// Elements by a combined selector: filtered by `kind` / `id`, then matched by `text` and `mode`
pub fn find_matching<'a>(elements: &'a [Element], sel: Selector<'_>) -> Vec<&'a Element> {
    let pool: Vec<_> = elements.iter().filter(|e| sel.matches_structure(e)).collect();
    if sel.text.is_empty() {
        return pool;
    }
    if matches!(sel.mode, MatchMode::Auto | MatchMode::Exact) {
        let exact: Vec<_> = pool.iter().copied().filter(|e| e.says(sel.text)).collect();
        if !exact.is_empty() || sel.mode == MatchMode::Exact {
            return exact;
        }
    }
    let t = sel.text.to_lowercase();
    pool.into_iter().filter(|e| e.contains_text(&t)).collect()
}

/// For waiting for a text to appear: as [`find`], but not counting what is typed into fields (a search term just
/// typed isn't "the results are in")
pub fn find_shown<'a>(elements: &'a [Element], text: &str) -> Vec<&'a Element> {
    find_shown_matching(elements, Selector::text(text))
}

/// As [`find_shown`], with `kind`, `id` and `mode` too
pub fn find_shown_matching<'a>(elements: &'a [Element], sel: Selector<'_>) -> Vec<&'a Element> {
    let pool: Vec<_> = elements.iter().filter(|e| sel.matches_structure(e)).collect();
    if sel.text.is_empty() {
        return pool;
    }
    let shown = |e: &Element| -> Vec<String> {
        if !EDITABLE.contains(&e.kind.as_str()) {
            return vec![e.label.clone(), e.name.clone(), e.value.clone()];
        }
        [&e.label, &e.name].into_iter().filter(|s| **s != e.value).cloned().collect()
    };
    if matches!(sel.mode, MatchMode::Auto | MatchMode::Exact) {
        let exact: Vec<_> = pool.iter().copied().filter(|e| shown(e).iter().any(|s| s == sel.text)).collect();
        if !exact.is_empty() || sel.mode == MatchMode::Exact {
            return exact;
        }
    }
    let t = sel.text.to_lowercase();
    pool.into_iter().filter(|e| shown(e).iter().any(|s| s.to_lowercase().contains(&t))).collect()
}

/// What the input fields on the screen hold, to check that typing lost nothing. None when there is a password
/// field (its value is dots, it can't be checked)
pub fn field_values(elements: &[Element]) -> Option<Vec<String>> {
    if elements.iter().any(|e| e.kind == SECURE_TEXT_FIELD || e.state.password) {
        return None;
    }
    Some(elements.iter().filter(|e| EDITABLE.contains(&e.kind.as_str())).map(|e| e.value.clone()).collect())
}
