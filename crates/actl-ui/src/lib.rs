//! The element tree (pure functions): what is on the screen, where, what can be tapped and what covers what.
//!
//! A read starts as a [`Source`]: the tree as it came, made of [`Node`]s. On Android it comes from
//! `uiautomator dump` ([`Source::from_uiautomator`]); the XCUITest-style XML of [`Source::from_xml`] stays as a
//! compact debug format (samples written with `debug … --out`, tests). [`Tree::of`] then works out which elements
//! are kept, where they are on the screen and what covers them:
//!
//! - only elements with text (label, name or value) are kept, plus text-less ones an agent can still act on:
//!   clickable or checkable nodes with a resource id (described by the id), input fields, and the keyboard
//! - elements outside the screen, full-screen containers, and children repeating their parent (same text, same
//!   place) are dropped; so is text repeating a row's or a button's own label, an icon inside a labelled button, the
//!   status bar's contents and containers labelled only by a developer identifier (they only cost tokens)
//! - the tap point is the centre of the part on the screen; when something drawn later (above) covers it, another
//!   uncovered point is chosen ([`Tree::tap_point`])
//!
//! All coordinates are in the current orientation, in points (Android: dp, the dump's pixels divided by the
//! density scale), the unit taps and screenshots use. Nothing is rotated: Android reports every window in the current
//! orientation already.
//!
//! Files: `geometry` (rectangles, orientation), `node` (the XCUITest-style XML), `uiautomator` (Android's dump),
//! `parse` (from nodes to a [`Tree`]), `query` (finding and tapping), `keyguard` (what the lock screen says). The
//! types are all here, their implementations in those files

mod geometry;
mod keyguard;
mod kind;
mod node;
mod parse;
mod query;
#[cfg(test)]
mod tests;
mod uiautomator;

pub use keyguard::{KeyguardLook, keyguard_look, keyguard_message, system_ui_package};
pub use parse::{parse, parse_tree};
pub use query::{
    FULL_TEXT_MAX, MatchMode, Selector, field_values, filter, find, find_matching, find_shown, find_shown_matching,
    shorten,
};
pub use uiautomator::{SYSTEM_UI, short_id};

/// Interaction state of a node, as Android reports it. Defaults to enabled and nothing else, which is what a node
/// from a source without states (the XCUITest-style XML) is taken for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub clickable: bool,
    pub long_clickable: bool,
    pub enabled: bool,
    /// `Some` for checkable controls (switches, check boxes, radio buttons): whether it is on
    pub checked: Option<bool>,
    pub selected: bool,
    pub focused: bool,
    pub scrollable: bool,
    /// A password field: its text is what the dump shows (usually dots), never the secret
    pub password: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            clickable: false,
            long_clickable: false,
            enabled: true,
            checked: None,
            selected: false,
            focused: false,
            scrollable: false,
            password: false,
        }
    }
}

/// One node of the tree as it was read: kind, texts and frame, before working out whether it is on the screen and
/// what covers it ([`Tree::of`]). Texts are trimmed
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Node {
    /// The kind vocabulary shared by both sources: `Button`, `StaticText`, `Cell`, `TextField`… (Android classes are
    /// mapped onto it, unknown ones keep their short class name)
    pub kind: String,
    /// What a person reads: Android's text, else its content description
    pub label: String,
    /// A second text to search by: Android's content description when it differs from the text
    pub name: String,
    /// An input field's text, or a checkable control's state as `1` / `0`
    pub value: String,
    /// Android resource id in full (`com.android.settings:id/title`); empty when there is none
    pub id: String,
    /// Android package of the window the node is in
    pub package: String,
    pub state: State,
    /// In points, current orientation
    pub frame: Rect,
    pub children: Vec<Node>,
}

/// A tree as it was read: its roots (one per window; later roots are drawn above earlier ones), and whether the read
/// was complete. In a read that stopped early (XML cut off, an error), what wasn't found can't be taken as absent
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Source {
    pub roots: Vec<Node>,
    pub incomplete: bool,
}

/// A rectangle in screen coordinates (points)
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Logical screen size (points)
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ScreenSize {
    pub width: f64,
    pub height: f64,
}

/// How far the interface is turned from the device held upright. Android's display rotation maps onto it as
/// 0 → Portrait, 1 → TopToLeft, 2 → UpsideDown, 3 → TopToRight ([`Rotation::from_android`])
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rotation {
    #[default]
    Portrait,
    /// The upright top edge is now on the right of the screen
    TopToRight,
    UpsideDown,
    /// The upright top edge is now on the left of the screen
    TopToLeft,
}

/// The screen a tree is laid out on: its size in the current orientation, and the orientation when known. The
/// orientation is informational only: coordinates are never converted with it (Android's already are in the current
/// orientation), so callers may pass `None`
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub screen: ScreenSize,
    pub rotation: Option<Rotation>,
}

#[derive(Debug, Clone, Default)]
pub struct Element {
    pub kind: String,
    pub label: String,
    pub name: String,
    pub value: String,
    /// Full Android resource id; empty when there is none ([`short_id`] gives the part after `id/`)
    pub id: String,
    pub package: String,
    pub state: State,
    pub center: (i64, i64),
    pub size: (i64, i64),
    /// The part on the screen (screen coordinates)
    pub visible: Rect,
    /// Position in the whole tree: (itself, its last descendant). What comes later is drawn above
    span: (usize, usize),
    /// Which layer it is in, for what can cover it (see [`Tree::tap_point`])
    layer: Layer,
    /// Number of the nearest bar, keyboard or dialog ancestor (itself included); 0 = none. What is in one such group
    /// doesn't cover the rest of it
    group: usize,
    /// The scroll area it is in (screen coordinates); None outside scrolling content
    scroller: Option<Rect>,
}

/// The layer an element is in
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Layer {
    /// Ordinary interface
    #[default]
    Plain,
    /// Inside scrolling content (lists, web pages)
    Scroll,
    /// In a navigation bar, toolbar or tab bar
    Bar,
}

/// Something that can cover other elements, text-less containers included (a dialog's panel, the keyboard).
/// Nodes inside scrolling content don't count (a row's background, a row scrolled under a bar)
#[derive(Debug, Clone)]
struct Blocker {
    span: (usize, usize),
    rect: Rect,
    /// In a tab bar, toolbar, keyboard or dialog (a layer floating above the content)
    floating: bool,
    /// In a keyboard or dialog (it covers bars too)
    modal: bool,
    /// As [`Element::group`]
    group: usize,
    /// Its own text or its first descendant's, to tell the caller what is in the way
    name: String,
}

/// Why a read of the element tree stopped before visiting every node
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncompleteReason {
    /// Reached the element count limit
    ElementLimit,
    /// Reached the read time budget
    Timeout,
    /// Reached the maximum hierarchy depth
    DepthLimit,
    /// One or more live elements could not be read
    Unreadable,
    /// Overlay windows (dialogs, system windows) were not read in full
    OverlaysIncomplete,
}

impl IncompleteReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ElementLimit => "element_limit",
            Self::Timeout => "timeout",
            Self::DepthLimit => "depth_limit",
            Self::Unreadable => "unreadable",
            Self::OverlaysIncomplete => "overlays_incomplete",
        }
    }
}

/// The parsed element tree
#[derive(Debug, Clone, Default)]
pub struct Tree {
    pub elements: Vec<Element>,
    blockers: Vec<Blocker>,
    /// A loading indicator is on the screen (ActivityIndicator, with or without text)
    pub loading: bool,
    /// Some nodes may not have been observed. Missing text on this tree does not prove absence.
    pub incomplete: bool,
    /// Why [`Self::incomplete`] was set, when known
    pub incomplete_reason: Option<IncompleteReason>,
    /// Oriented screen dimensions in points when this tree was parsed
    pub screen: Option<ScreenSize>,
    /// Foreground application's process id, when the reader knows it
    pub app_pid: Option<i64>,
}

/// Where a tap by text actually lands
#[derive(Debug, Clone, PartialEq)]
pub enum TapPoint {
    Center((f64, f64)),
    /// The centre is covered by `by`: the uncovered point `at` of the element instead
    Moved {
        at: (f64, f64),
        by: String,
    },
    /// All of it is covered by `by`
    Covered {
        by: String,
    },
}
