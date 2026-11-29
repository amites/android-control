//! Element tapping by name and scroll-to-find helpers.

use super::super::*;
use super::Stroke;

/// How long one swipe of a scroll search takes: a slow swipe ends with hardly any fling, so the content moves about
/// as far as the finger and two viewports overlap (a fast one flings the list past what is looked for)
const SEARCH_SWIPE_SECONDS: f64 = 1.0;

/// Found, for a scroll search: there is a match, and the one to tap isn't covered completely (one resting under a
/// bottom bar needs another swipe). An index past the matches counts as found too: swiping on wouldn't make the index
/// mean more, and what follows reports it
fn reachable_in(tree: &Tree, matches: &[&elements::Element], index: usize) -> bool {
    match matches.get(index) {
        Some(e) => !matches!(tree.tap_point(e), TapPoint::Covered { .. }),
        None => !matches.is_empty(),
    }
}

/// There is a reachable match, by [`elements::find`]: one that contains the text when none is exactly the same
#[cfg(test)]
pub(in crate::tools) fn reachable(tree: &Tree, text: &str, index: usize) -> bool {
    reachable_matching(tree, elements::Selector::text(text), index)
}

pub(in crate::tools) fn reachable_matching(tree: &Tree, sel: elements::Selector<'_>, index: usize) -> bool {
    reachable_in(tree, &elements::find_matching(&tree.elements, sel), index)
}

/// There is a reachable match whose text (label or name) is exactly the same. A scroll search stops only then: one
/// that merely contains it ("Apps & notifications" when looking for "App") doesn't count, the target is likely further on
#[cfg(test)]
pub(in crate::tools) fn reachable_exact(tree: &Tree, text: &str, index: usize) -> bool {
    reachable_exact_matching(tree, elements::Selector::text(text), index)
}

/// Preferred scroll-stop match for `sel`: when `mode == Contains` or `text` is empty, any matching element stops
/// scrolling immediately; otherwise require an exact text match first.
pub(in crate::tools) fn reachable_exact_matching(tree: &Tree, sel: elements::Selector<'_>, index: usize) -> bool {
    let exact_sel = match sel.mode {
        elements::MatchMode::Contains => sel,
        elements::MatchMode::Auto | elements::MatchMode::Exact => {
            elements::Selector { mode: elements::MatchMode::Exact, ..sel }
        }
    };
    reachable_in(tree, &elements::find_matching(&tree.elements, exact_sel), index)
}

/// One swipe of a scroll search: in the middle of the screen, vertical, over 35% of its height (two viewports
/// overlap, so no row is skipped). `down` looks further down: the finger goes up
pub(in crate::tools) fn search_stroke(width: f64, height: f64, down: bool) -> ((f64, f64), (f64, f64)) {
    let x = (width / 2.0).round();
    let (low, high) = ((height * 0.68).round(), (height * 0.33).round());
    if down { ((x, low), (x, high)) } else { ((x, high), (x, low)) }
}

/// Target specification for [`Daemon::tap_element`]
pub(crate) struct TapTarget<'a> {
    pub text: &'a str,
    pub index: usize,
    pub max_age: Duration,
    pub scroll: Option<crate::protocol::ScrollSearch>,
    pub selector: &'a crate::protocol::ElementSelector,
}

impl Daemon {
    /// One slow swipe of a scroll search ([`search_stroke`]), then the tree once the list has stopped. `x`: swipe at
    /// this horizontal position (one column of a split view); the middle of the screen otherwise
    pub(in crate::tools) async fn search_scroll(
        &self,
        g: &mut Inner,
        down: bool,
        x: Option<f64>,
    ) -> crate::error::Result<Tree> {
        let screen = self.screen(g).await.map_err(Error::preflight)?;
        let (mut from, mut to) = search_stroke(screen.width, screen.height, down);
        if let Some(x) = x {
            (from.0, to.0) = (x, x);
        }
        Box::pin(self.swipe(g, Stroke { from, to, seconds: SEARCH_SWIPE_SECONDS, hold: 0.0 }, None, false)).await?;
        // the read that saw the list stop is the screen now: not read again (about 0.3 s a swipe, 8 to 15 a search)
        if let Some(tree) = self.swiped(g) {
            g.elements_cache = Some((Instant::now(), tree.clone()));
            g.dev.seen.saw_tree(&tree);
            return Ok(tree);
        }
        // the swipe's own read, when it confirmed nothing (few elements), is still the newest there is
        self.tree(g, SWIPED_TREE_FRESH).await
    }

    /// The tree read as the last swipe's list stopped, if still fresh ([`SWIPED_TREE_FRESH`]) and one that shows
    /// what moves (a screen with few elements doesn't); taken
    fn swiped(&self, g: &mut Inner) -> Option<Tree> {
        g.swiped_tree.take().filter(|s| s.still && s.at.elapsed() < SWIPED_TREE_FRESH).map(|s| s.read)
    }

    pub(crate) async fn tap_element(
        &self,
        g: &mut Inner,
        target: TapTarget<'_>,
        may_continue: &mut dyn FnMut() -> bool,
    ) -> crate::error::Result<(String, bool)> {
        let TapTarget { text, index, max_age, scroll, selector } = target;
        self.ensure_unlocked_for(g, Feeds::Touch).await.map_err(Error::preflight)?;
        let sel = ui_selector(text, selector);
        let target_desc = describe_selector(text, selector);
        let mut tree = match self.tree(g, max_age).await {
            Ok(t) => t,
            Err(e) if no_tree(&e) => return Err(Error::preflight(no_tree_text())),
            Err(e) => return Err(Error::preflight(e)),
        };
        // not on screen and to be searched for: a short slow swipe (no fling past the target), a fresh tree, until an
        // exact match or the end. On the way, the first viewport that held one containing the text is remembered
        let mut scrolled = 0;
        let mut back = 0;
        let mut at_end = false;
        if let Some(s) = scroll {
            let failed_scroll = |e: Error, completed: u32| {
                let message = actl_l10n::trf!(
                    "查找目标时滚动失败（此前已完成 {completed} 次滑动），尚未点击目标；请查看屏幕：{e}",
                    "Scroll search failed after {completed} completed swipes; the target was not tapped. Inspect the screen: {e}"
                );
                e.with_message(message)
            };
            let mut partial_at = None;
            loop {
                if reachable_exact_matching(&tree, sel, index) {
                    break;
                }
                if partial_at.is_none() && reachable_matching(&tree, sel, index) {
                    partial_at = Some(scrolled);
                }
                if at_end || scrolled >= s.max {
                    break;
                }
                // the task was paused or the caller went away: no more swiping, and nothing tapped
                if !may_continue() {
                    return Err(Error::preflight(stopped_searching(scrolled)));
                }
                let next =
                    Box::pin(self.search_scroll(g, s.down, None)).await.map_err(|e| failed_scroll(e, scrolled))?;
                scrolled += 1;
                at_end = super::scroll::unchanged_viewport(&tree, &next);
                tree = next;
            }
            // no exact match, and the one that contains it was scrolled past: back to where it was seen (one swipe
            // more: two viewports overlap)
            if !reachable_exact_matching(&tree, sel, index)
                && !reachable_matching(&tree, sel, index)
                && let Some(k) = partial_at
            {
                while back <= scrolled - k && !reachable_matching(&tree, sel, index) {
                    if !may_continue() {
                        return Err(Error::preflight(stopped_searching(scrolled + back)));
                    }
                    tree = Box::pin(self.search_scroll(g, !s.down, None))
                        .await
                        .map_err(|e| failed_scroll(e, scrolled + back))?;
                    back += 1;
                }
            }
        }
        // no extra wait for the target to come to rest: the read that found it waited for the screen to go idle
        let searched = match (scrolled, at_end, back) {
            (0, ..) => String::new(),
            (n, _, b @ 1..) => actl_l10n::trf!(
                "(滑了 {n} 次没有文字完全相同的,又往回滑了 {b} 次)",
                " (scrolled {n} times without an exact match, then {b} back)"
            ),
            (n, true, 0) => actl_l10n::trf!("(滑了 {n} 次,已到尽头)", " (scrolled {n} times, reached the end)"),
            (n, false, 0) => actl_l10n::trf!("(滑了 {n} 次)", " (scrolled {n} times)"),
        };
        // searched by scrolling and what gets tapped isn't an exact match: said, so the agent sees it differs
        let partial_only = scroll.is_some()
            && sel.mode == elements::MatchMode::Auto
            && !text.is_empty()
            && !reachable_exact_matching(&tree, sel, index);
        // the tree read just before tapping is the screen before the action (newer than what was recorded as it began)
        g.dev.before_action = Some(std::mem::take(&mut g.dev.seen));
        let matches = elements::find_matching(&tree.elements, sel);
        if matches.is_empty() {
            let limited = snapshot_note(&tree);
            let hint = if scroll.is_some() {
                String::new()
            } else {
                actl_l10n::tr!(
                    ";可能在屏幕外,可带 scroll 边滑边找",
                    "; it may be off screen: pass scroll to look further"
                )
                .to_owned()
            };
            return Ok((
                if selector.is_empty() {
                    actl_l10n::trf!(
                        "没找到包含 \"{text}\" 的元素{searched},先用 android_list_elements 或截图看看屏幕{limited}{hint}",
                        "Not found: no element contains \"{text}\"{searched}; look at the screen with android_list_elements or a screenshot first{limited}{hint}",
                    )
                } else {
                    actl_l10n::trf!(
                        "没找到匹配 {target_desc} 的元素{searched},先用 android_list_elements 或截图看看屏幕{limited}{hint}",
                        "Not found: no element matches {target_desc}{searched}; look at the screen with android_list_elements or a screenshot first{limited}{hint}",
                    )
                },
                true,
            ));
        }
        if index >= matches.len() {
            let list: Vec<_> = matches.iter().map(|e| e.describe()).collect();
            return Ok((
                actl_l10n::trf!(
                    "只匹配到 {} 个:\n{}",
                    "Only matched {} (index out of range):\n{}",
                    matches.len(),
                    list.join("\n")
                ),
                true,
            ));
        }
        let e = matches[index];
        // a center covered by a floating bar, the keyboard or an overlay: a tap there lands on what covers it
        let ((x, y), moved) = match tree.tap_point(e) {
            TapPoint::Center(p) => (p, String::new()),
            TapPoint::Moved { at, by } => (
                at,
                actl_l10n::trf!(
                    ";它的中心被「{by}」盖住,改点没被盖住的 ({},{})",
                    "; its center is covered by “{by}”, tapped an uncovered part at ({},{}) instead",
                    fmt_g(at.0),
                    fmt_g(at.1)
                ),
            ),
            TapPoint::Covered { by } => {
                return Ok((
                    actl_l10n::trf!(
                        "被挡住:{} 整个被「{by}」盖住,没有点;先滑动让它露出来,或截图后按坐标点",
                        "Covered: {} is completely covered by “{by}”, not tapped; scroll to reveal it first, or tap by coordinates from a screenshot",
                        e.describe()
                    ),
                    true,
                ));
            }
        };
        // paused, taken over or left while the tree was read or the list moved: nothing is tapped
        if !may_continue() {
            return Err(Error::preflight(stopped_searching(scrolled + back)));
        }
        if let Some(drift) = self.check_tap_target_context(g, &tree, x, y) {
            g.elements_cache = None;
            return Ok((drift, true));
        }
        self.tap_at(g, x, y).await?;
        let note = if matches.len() > 1 {
            actl_l10n::trf!("(共匹配 {} 个,点的是第 {index} 个)", " ({} matches, tapped number {index})", matches.len())
        } else {
            String::new()
        };
        let found = match (scrolled, partial_only) {
            (0, false) => String::new(),
            (0, true) => {
                actl_l10n::tr!("(没有文字完全相同的,点的是包含它的)", " (no exact match, tapped one that contains it)")
                    .to_owned()
            }
            (_, true) => actl_l10n::trf!(
                "{searched}(没有文字完全相同的,点的是包含它的)",
                "{searched} (no exact match, tapped one that contains it)"
            ),
            (n, false) => actl_l10n::trf!("(滑了 {n} 次后找到)", " (found after {n} scrolls)"),
        };
        Ok((actl_l10n::trf!("已点击 {}{found}{note}{moved}", "Tapped {}{found}{note}{moved}", e.describe()), false))
    }

    /// Lightweight TOCTOU check right before tapping an element: the tap point still lies inside the screen the tree
    /// was read on, and the screen wasn't turned since (as far as the last measurement, at most a second old, says:
    /// asking again before every tap would cost more than the rare turn in that second). Returns a user-facing
    /// refusal if the context drifted
    fn check_tap_target_context(&self, g: &Inner, tree: &Tree, x: f64, y: f64) -> Option<String> {
        let landscape = g.dev.metrics.as_ref().map(|(_, d)| d.rotation.is_landscape());
        target_context_drift(tree.screen, (x, y), landscape, tree.app_pid, None).map(TargetDrift::message)
    }
}

/// Why a tap derived from an earlier tree was refused right before sending input
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TargetDrift {
    OutOfBounds,
    OrientationChanged,
    ForegroundChanged,
}

impl TargetDrift {
    fn message(self) -> String {
        match self {
            Self::OutOfBounds => actl_l10n::tr!(
                "目标坐标超出了当前屏幕范围,没有点;请重新读界面或截图确认",
                "Target coordinates are outside the screen, not tapped; read the screen or take a screenshot again"
            ),
            Self::OrientationChanged => actl_l10n::tr!(
                "点击前屏幕方向刚发生变化,没有点;请重新读界面或截图后再点",
                "The screen orientation changed before tapping, not tapped; read the screen or take a screenshot and try again"
            ),
            Self::ForegroundChanged => actl_l10n::tr!(
                "点击前前台 App 刚发生变化,没有点;请先截图或读界面确认当前页面",
                "The foreground app changed before tapping, not tapped; take a screenshot or list elements to inspect the new screen"
            ),
        }
        .to_owned()
    }
}

pub(super) fn target_context_drift(
    tree_screen: Option<ScreenSize>,
    point: (f64, f64),
    current_landscape: Option<bool>,
    tree_pid: Option<i64>,
    current_pid: Option<i64>,
) -> Option<TargetDrift> {
    if let (Some(expected), Some(actual)) = (tree_pid, current_pid)
        && expected != actual
    {
        return Some(TargetDrift::ForegroundChanged);
    }
    if let Some(screen) = tree_screen {
        if let Some(land) = current_landscape
            && (screen.width - screen.height).abs() > 1.0
            && (screen.width > screen.height) != land
        {
            return Some(TargetDrift::OrientationChanged);
        }
        if !(point.0.is_finite()
            && point.1.is_finite()
            && point.0 >= 0.0
            && point.1 >= 0.0
            && point.0 <= screen.width
            && point.1 <= screen.height)
        {
            return Some(TargetDrift::OutOfBounds);
        }
    }
    None
}

/// [`Daemon::tap_element`] stopped before tapping: the task was paused or taken over, or the caller went away
fn stopped_searching(completed: u32) -> String {
    actl_l10n::trf!(
        "点击前被打断（任务暂停、被接管或调用方已离开），此前已完成 {completed} 次滑动，没有点击；请先查看屏幕",
        "Interrupted before tapping (the task was paused or taken over, or the caller went away) after {completed} swipes; nothing was tapped. Look at the screen first"
    )
}
