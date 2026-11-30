//! Looking at the screen: the element tree, waiting for it to settle or for a text, system dialogs

use super::*;

/// While a page shows a spinner, the tree is read again after this long (each read already waits for the screen to
/// go idle)
const LOADING_POLL: Duration = Duration::from_millis(200);
/// Labels in the structured element list are cut at this many characters unless `full_text` is asked for
const LABEL_CUT: usize = 200;
/// Between two reads while waiting for a text: `uiautomator dump` itself takes a second or more
const WAIT_POLL: Duration = Duration::from_millis(150);

/// One read of the screen: the nodes as uiautomator gave them (for what the filtered tree leaves out: which field has
/// focus), and the tree made of them
pub(super) struct Read {
    pub src: elements::Source,
    pub tree: Tree,
}

/// The screen has no element tree to read: `uiautomator dump` waits for the screen to go idle and gives up on one
/// that never does (a video, a game, an endless animation). Such screens are worked by picture and coordinates
pub(super) fn no_tree(e: &Error) -> bool {
    matches!(e, Error::Device(DeviceError::Refused(_)))
}

/// What a tool that needs elements says on a screen without them ([`no_tree`])
pub(super) fn no_tree_text() -> &'static str {
    actl_l10n::tr!(
        "这个界面读不出元素(画面一直在动:视频、动画或游戏),改用截图和坐标操作",
        "This screen has no readable elements (it never goes idle: a video, an animation or a game); use screenshots and coordinates instead"
    )
}

impl Daemon {
    /// Reads the screen with `uiautomator dump` (a second or more: it waits for the screen to be idle first, so what
    /// comes back is a settled screen) and records it as seen and as the cached tree
    pub(super) async fn read_screen(&self, g: &mut Inner) -> crate::error::Result<Read> {
        let device = self.ready_device(g)?;
        let display = self.metrics(g).await?;
        let xml = device.ui_dump().await?;
        let (src, rotation) = elements::Source::from_uiautomator(&xml, display.scale());
        // the dump says how the screen is turned: measured before it turned, the size is asked again (the scale
        // doesn't change with rotation, so the nodes stand)
        let screen = if rotation.is_some_and(|r| r != display.rotation) {
            g.dev.metrics = None;
            self.screen(g).await?
        } else {
            display.points()
        };
        let tree = Tree::of(&src, elements::View { screen, rotation: None });
        g.elements_cache = Some((Instant::now(), tree.clone()));
        g.dev.seen.saw_tree(&tree);
        Ok(Read { src, tree })
    }

    /// The element tree of the screen now. A cached one no older than `max_age` is used as it is (0 = always read)
    pub(super) async fn tree(&self, g: &mut Inner, max_age: Duration) -> crate::error::Result<Tree> {
        if !max_age.is_zero()
            && let Some((t, tree)) = &g.elements_cache
            && t.elapsed() <= max_age
        {
            let tree = tree.clone();
            g.dev.seen.saw_tree(&tree);
            return Ok(tree);
        }
        Ok(Box::pin(self.read_screen(g)).await?.tree)
    }

    pub(crate) async fn list_elements(
        &self,
        g: &mut Inner,
        filter: &str,
        limit: usize,
        max_age: Duration,
        keep_locked: bool,
        full_text: bool,
    ) -> crate::error::Result<(String, crate::protocol::Data)> {
        if keep_locked {
            // only looking (a read-only viewer): the PIN isn't typed for it. A lock state that can't be read stops
            // nothing here: reading the tree enters nothing on a keyguard
            let device = self.ready_device(g)?;
            match device.lock_state().await {
                Ok(l) if l.locked => {
                    return Err(actl_l10n::tr!(
                        "手机锁着:只看不操作时不会替你解锁",
                        "The phone is locked: it isn't unlocked for someone who only watches"
                    )
                    .into());
                }
                Ok(_) => {}
                Err(e) if lock_unreadable(&e) => self.note_lock_unreadable(g),
                Err(e) => return Err(e.into()),
            }
        } else {
            self.ensure_unlocked(g).await?;
        }
        let tree = match self.tree(g, max_age).await {
            Ok(t) => t,
            Err(e) if no_tree(&e) => return Err(e.with_message(no_tree_text().to_owned())),
            Err(e) => return Err(e),
        };
        let els = &tree.elements;
        let shown: Vec<&elements::Element> =
            if filter.is_empty() { els.iter().collect() } else { elements::filter(els, filter) };
        let lines: Vec<_> = shown.iter().take(limit).map(|e| e.describe_with(full_text)).collect();
        let cut_note = cut_note(&shown[..shown.len().min(limit)], full_text);
        let matched_count = shown.len();
        let truncated = matched_count > limit;
        let data = crate::protocol::Data::Elements {
            elements: shown.iter().take(limit).map(|e| element_data(e, full_text)).collect(),
            matched_count: Some(matched_count),
            truncated: Some(truncated),
            incomplete: tree.incomplete.then_some(true),
            incomplete_reason: tree.incomplete_reason.map(|r| r.as_str().to_owned()),
        };
        let more = if truncated {
            actl_l10n::trf!(
                "\n……另有 {} 个未列出,可用 filter 缩小范围",
                "\n…{} more not listed, narrow it down with filter",
                shown.len() - limit
            )
        } else {
            String::new()
        };
        let limited = snapshot_note(&tree);
        Ok((
            if lines.is_empty() { no_elements_text(filter, els.len()) } else { lines.join("\n") }
                + &more
                + cut_note
                + &limited,
            data,
        ))
    }

    /// Waits for the screen to settle, at most about `max`:
    /// - a screen with an element tree: one read is a settled screen (`uiautomator dump` waits for idle), unless it
    ///   shows a spinner, which is read again until it is gone
    /// - a screen with few elements or none (a game, a map: what changes isn't in the tree): by the picture, two
    ///   thumbnails in a row nearly the same
    ///
    /// A dialog on screen is mentioned in the result (seen in the tree that was read anyway)
    pub(crate) async fn settle(&self, g: &mut Inner, max: Duration) -> crate::error::Result<String> {
        let t0 = Instant::now();
        // the tree a swipe read as its list stopped is the settled screen, when two reads' worth of idle confirmed it
        let mut seed = g.swiped_tree.take().filter(|s| s.still && s.at.elapsed() < SWIPED_TREE_FRESH).map(|s| s.read);
        loop {
            let read = match seed.take() {
                Some(t) => Ok(t),
                None => self.tree(g, Duration::ZERO).await,
            };
            let tree = match read {
                Ok(t) => t,
                Err(e) if no_tree(&e) => {
                    let left = max.saturating_sub(t0.elapsed()).max(Duration::from_millis(600));
                    let msg = self.settle_visually(g, Instant::now(), left).await?;
                    return Ok(msg + &self.change_note(g, None).await);
                }
                Err(e) => return Err(e),
            };
            if tree.elements.len() < VISUAL_SETTLE_BELOW {
                let note = alert_note(&tree);
                let left = max.saturating_sub(t0.elapsed()).max(Duration::from_millis(600));
                let msg = self.settle_visually(g, Instant::now(), left).await?;
                let change = self.change_note(g, None).await;
                return Ok(msg + &change + &note);
            }
            if tree.loading && t0.elapsed() < max {
                tokio::time::sleep(LOADING_POLL).await;
                continue;
            }
            let msg = if tree.loading {
                actl_l10n::trf!(
                    "{:.1} 秒内页面一直在加载(有加载圈),按最后的状态返回;要等结果出来用 android_wait_for",
                    "The page kept loading for {:.1} s (spinner shown), returning the last state; to wait for the result use android_wait_for",
                    t0.elapsed().as_secs_f64()
                )
            } else {
                actl_l10n::trf!("界面已稳定({:.1} 秒)", "Screen settled ({:.1} s)", t0.elapsed().as_secs_f64())
            };
            let note = alert_note(&tree);
            // a spinner the app draws itself isn't in the tree: a settled tree may be a page still loading. A loading
            // page is empty in the middle: only then is the picture looked at too
            let screen = self.screen(g).await?;
            let msg = if !tree.loading && middle_is_empty(&tree, screen.height) {
                msg + &self.motion_note(g).await
            } else {
                msg
            };
            let change = self.change_note(g, Some(&tree)).await;
            g.dev.seen.saw_tree(&tree);
            // a `then=elements` right after uses this tree
            g.elements_cache = Some((Instant::now(), tree));
            return Ok(msg + &change + &note);
        }
    }

    /// Once an action is done and the screen has settled: whether it changed since before the action
    /// ([`PerDevice::before_action`](crate::core::PerDevice)), as a note after settle's result. `tree`: the tree read
    /// as it settled (`None` when the picture decided; the recorded thumbnail is used). When only a screenshot was
    /// taken before the action, one more is taken to compare; with nothing seen before, nothing is said
    async fn change_note(&self, g: &mut Inner, tree: Option<&Tree>) -> String {
        let Some(before) = g.dev.before_action.take() else { return String::new() };
        let mut thumb = g.dev.seen.thumb.clone();
        if before.tree.as_ref().zip(tree).is_none()
            && before.thumb.is_some()
            && thumb.is_none()
            && let Ok(png) = self.raw_png(g).await
            && let Ok(t) = thumbnail(png).await
        {
            g.dev.seen.saw_thumb(t.clone());
            thumb = Some(t);
        }
        let change = compare(&before, tree, thumb.as_deref());
        let n = g.dev.repeats.settled(change);
        change_text(change) + &repeat_text(n)
    }

    pub(super) async fn settle_visually(
        &self,
        g: &mut Inner,
        t0: Instant,
        max: Duration,
    ) -> crate::error::Result<String> {
        let deadline = t0 + max;
        let mut prev: Option<Vec<u8>> = None;
        loop {
            let png = self.raw_png(g).await?;
            let cur = thumbnail(png).await?;
            // the last frame is the screen after the action: compared with before it ([`Self::change_note`]), and
            // the next action's "before"
            g.dev.seen.saw_thumb(cur.clone());
            if let Some(p) = &prev {
                let m = imaging::thumb_motion(p, &cur);
                if m.mean < VISUAL_STILL {
                    let local = if m.max_tile >= LOCAL_MOTION && imaging::mostly_blank(&cur) {
                        actl_l10n::tr!(
                            ";但有一小块还在动(可能是加载圈或小动画),内容可能还没加载完,要等结果用 android_wait_for 或稍后再截图",
                            "; but a small area is still moving (perhaps a spinner or a small animation), content may still be loading; to wait for a result use android_wait_for or take a screenshot later"
                        )
                    } else {
                        ""
                    };
                    return Ok(actl_l10n::trf!(
                        "画面已静止({:.1} 秒){local}",
                        "Picture still ({:.1} s){local}",
                        t0.elapsed().as_secs_f64()
                    ));
                }
            }
            // no time left for another screenshot and a pause before comparing
            if deadline.saturating_duration_since(Instant::now()) < Duration::from_millis(300) {
                return Ok(actl_l10n::trf!(
                    "{:.1} 秒内画面一直在动,按最后的状态返回",
                    "The picture kept moving for {:.1} s, returning the last state",
                    max.as_secs_f64()
                ));
            }
            prev = Some(cur);
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    /// Two screenshots a moment apart: a note if the picture is still moving, otherwise nothing
    pub(super) async fn motion_note(&self, g: &mut Inner) -> String {
        let mut thumbs = Vec::new();
        for i in 0..2 {
            if i > 0 {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            let Ok(png) = self.raw_png(g).await else { return String::new() };
            let Ok(t) = thumbnail(png).await else { return String::new() };
            thumbs.push(t);
        }
        let m = imaging::thumb_motion(&thumbs[0], &thumbs[1]);
        if (m.mean >= VISUAL_STILL || m.max_tile >= LOCAL_MOTION) && imaging::mostly_blank(&thumbs[1]) {
            actl_l10n::tr!(";但画面中间是空的、还有东西在动(可能还在加载),要等结果用 android_wait_for 或稍后再截图", "; but the middle of the screen is empty and something is still moving (perhaps still loading); to wait for a result use android_wait_for or take a screenshot later").into()
        } else {
            String::new()
        }
    }

    /// A system dialog in front (a permission request, the app chooser, "isn't responding"): the note for the agent,
    /// and the dialog's own text. Checked after actions that don't read the screen: taps and swipes land on the
    /// dialog while it is up. Cheap while an app is in front (one question to the phone); the tree is read only once
    /// a system dialog's package is
    pub(crate) async fn alert_check(&self, g: &mut Inner) -> crate::error::Result<(String, Option<String>)> {
        let Ok(device) = self.ready_device(g) else { return Ok((String::new(), None)) };
        let front = device.foreground().await?.package;
        if !super::launch::system_dialog(&front) {
            return Ok((String::new(), None));
        }
        let text = match self.tree(g, Duration::ZERO).await {
            Ok(tree) => dialog_text(&tree).unwrap_or(front),
            Err(_) => front,
        };
        Ok((alert_msg(&text), Some(text)))
    }

    /// Wait for text (or selector match) to appear or to be absent from a successfully read screen.
    pub(crate) async fn wait_for(
        &self,
        g: &mut Inner,
        text: &str,
        selector: &crate::protocol::ElementSelector,
        timeout: Duration,
        disappeared: bool,
        may_continue: &mut dyn FnMut() -> bool,
    ) -> crate::error::Result<String> {
        self.ensure_unlocked(g).await?;
        let device = self.ready_device(g)?;
        let t0 = Instant::now();
        let sel = ui_selector(text, selector);
        let desc = describe_selector(text, selector);
        loop {
            let why = match self.tree(g, Duration::ZERO).await {
                Ok(tree) => match wait_match_matching(&tree, sel, &desc, disappeared, t0.elapsed()) {
                    Some(result) if !disappeared => return Ok(result),
                    // the lock screen lacks the text too: asked only when it would count as gone
                    Some(result) => match device.lock_state().await {
                        Ok(l) if l.locked => return Err(wait_locked()),
                        Ok(_) => return Ok(result),
                        // this phone's dumpsys never says: a look at the screen decides (an app's screen without the
                        // text is the text gone; the lock screen is locked; SystemUI alone isn't known)
                        Err(e) if lock_unreadable(&e) => {
                            self.note_lock_unreadable(g);
                            match self.keyguard_signal(g, false).await {
                                KeyguardSignal::Likely => return Err(wait_locked()),
                                KeyguardSignal::Unlikely => return Ok(result),
                                KeyguardSignal::Unknown | KeyguardSignal::NoTree => Waited::Covered,
                            }
                        }
                        // not known whether locked: not gone yet, asked again on the next read
                        Err(e) => {
                            tracing::debug!("lock state while waiting for {desc:?} to disappear: {e}");
                            Waited::Covered
                        }
                    },
                    None => Waited::after_matching(&tree, sel, disappeared),
                },
                // a screen that never goes idle: it may yet (a loading animation ends), so it is read again
                Err(e) if no_tree(&e) => Waited::NoTree,
                Err(e) => return Err(e),
            };
            if t0.elapsed() >= timeout {
                return Err(wait_timeout(&desc, !selector.is_empty(), timeout, why));
            }
            if !may_continue() {
                return Err(wait_interrupted(&desc, t0.elapsed()));
            }
            tokio::time::sleep(WAIT_POLL.min(timeout.saturating_sub(t0.elapsed()))).await;
        }
    }
}

/// A dialog's own words: its title, else the first text on it
fn dialog_text(tree: &Tree) -> Option<String> {
    let text = |e: &elements::Element| [&e.label, &e.name].into_iter().find(|s| !s.is_empty()).cloned();
    tree.alert().and_then(text).or_else(|| tree.elements.iter().filter(|e| e.kind == "StaticText").find_map(text))
}

/// After the result of reading elements: a note (with its line break) when the read was cut short; otherwise empty
pub(super) fn snapshot_note(tree: &Tree) -> String {
    incomplete_note(tree).map(|n| format!("\n{n}")).unwrap_or_default()
}

/// [`Daemon::wait_for`] stopped before it was done: the task was paused or taken over, or the caller went away
pub(super) fn wait_interrupted(text: &str, waited: Duration) -> Error {
    let waited = waited.as_secs_f64();
    Error::from(actl_l10n::trf!(
        "等「{text}」时被打断（任务暂停、被接管或调用方已离开），已等 {waited:.1} 秒",
        "Waiting for \"{text}\" was interrupted (the task was paused or taken over, or the caller went away) after {waited:.1} s"
    ))
}

#[cfg(test)]
pub(super) fn wait_match(tree: &Tree, text: &str, disappeared: bool, elapsed: Duration) -> Option<String> {
    wait_match_matching(tree, elements::Selector::text(text), text, disappeared, elapsed)
}

pub(super) fn wait_match_matching(
    tree: &Tree,
    sel: elements::Selector<'_>,
    desc: &str,
    disappeared: bool,
    elapsed: Duration,
) -> Option<String> {
    let matches = elements::find_shown_matching(&tree.elements, sel);
    let elapsed = elapsed.as_secs_f64();
    if disappeared {
        if matches.is_empty() && !tree.incomplete && !tree.elements.is_empty() {
            return Some(actl_l10n::trf!(
                "已消失「{desc}」({elapsed:.1} 秒)",
                "Disappeared: \"{desc}\" ({elapsed:.1} s)"
            ));
        }
        return None;
    }
    matches
        .first()
        .map(|e| actl_l10n::trf!("已出现 {}({elapsed:.1} 秒)", "Appeared: {} ({elapsed:.1} s)", e.describe()))
}

/// Why [`Daemon::wait_for`] isn't done after the last read, for its timeout to say
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Waited {
    /// Waiting for text to appear: it hasn't
    NotAppeared,
    /// Waiting for it to disappear: it was read, still there
    Present,
    /// Not seen, but the read can't tell it is gone: nothing read, or cut short ([`wait_match_matching`])
    Unread,
    /// Not seen, but whether the phone is locked (the lock screen lacks the text too) couldn't be found out
    Covered,
    /// The screen couldn't be read at all: it never went idle ([`no_tree`])
    NoTree,
}

impl Waited {
    /// A read where the text didn't count as appeared, or as gone ([`wait_match_matching`] gave nothing)
    #[cfg(test)]
    pub(super) fn after(tree: &Tree, text: &str, disappeared: bool) -> Self {
        Self::after_matching(tree, elements::Selector::text(text), disappeared)
    }

    pub(super) fn after_matching(tree: &Tree, sel: elements::Selector<'_>, disappeared: bool) -> Self {
        if !disappeared {
            Self::NotAppeared
        } else if elements::find_shown_matching(&tree.elements, sel).is_empty() {
            Self::Unread
        } else {
            Self::Present
        }
    }
}

pub(super) fn wait_timeout(text: &str, composite: bool, timeout: Duration, why: Waited) -> crate::error::Error {
    let seconds = timeout.as_secs_f64();
    let target_en = if composite { text.to_owned() } else { format!("\"{text}\"") };
    match why {
        Waited::NotAppeared => {}
        Waited::Present => {
            return actl_l10n::trf!(
                "{seconds:.1} 秒内「{text}」没消失,截图看看屏幕",
                "{target_en} did not disappear within {seconds:.1} s; take a screenshot"
            )
            .into();
        }
        Waited::Unread => {
            return actl_l10n::trf!(
                "{seconds:.1} 秒内无法确认「{text}」已消失:界面没读到或没读全(元素太多、读得太慢),截图看看屏幕",
                "Couldn't confirm within {seconds:.1} s that {target_en} disappeared: the screen wasn't read, or not in full (too many elements, a slow read); take a screenshot"
            )
            .into();
        }
        Waited::Covered => {
            return actl_l10n::trf!(
                "{seconds:.1} 秒内无法确认「{text}」已消失:查不到手机是否锁屏,截图看看屏幕",
                "Couldn't confirm within {seconds:.1} s that {target_en} disappeared: the lock state couldn't be found out; take a screenshot"
            )
            .into();
        }
        Waited::NoTree => {
            return actl_l10n::trf!(
                "{seconds:.1} 秒内这个界面一直读不出元素(画面一直在动:视频、动画或游戏),没法按文字等「{text}」;改用截图判断",
                "For {seconds:.1} s this screen had no readable elements (it never went idle: a video, an animation or a game), so {target_en} can't be waited for by text; go by screenshots instead"
            )
            .into();
        }
    }
    if composite {
        actl_l10n::trf!(
            "{seconds:.0} 秒内没出现匹配 {text} 的元素,截图看看屏幕",
            "No element matching {text} appeared within {seconds:.0} s; take a screenshot to look at the screen"
        )
    } else {
        actl_l10n::trf!(
            "{seconds:.0} 秒内没出现包含 \"{text}\" 的元素,截图看看屏幕",
            "No element containing \"{text}\" appeared within {seconds:.0} s; take a screenshot to look at the screen"
        )
    }
    .into()
}

pub(super) fn wait_locked() -> crate::error::Error {
    actl_l10n::tr!(
        "等待时手机锁屏了,无法确认文字已消失;解锁后再等",
        "The phone locked while waiting, so disappearance can't be confirmed; wait again once it is unlocked"
    )
    .into()
}

/// Said once at the end of a listing that shortened a label (the cut itself shows as `…`)
fn cut_note(listed: &[&elements::Element], full_text: bool) -> &'static str {
    if full_text {
        return if listed.iter().any(|e| e.over_full_text_max()) {
            actl_l10n::tr!("\n(超过 4000 个字的文字被截断了)", "\n(Labels over 4000 characters were cut)")
        } else {
            ""
        };
    }
    if !listed.iter().any(|e| e.shortened()) {
        return "";
    }
    actl_l10n::tr!(
        "\n(带 … 的文字被缩短了;加 full_text: true 可取完整文字)",
        "\n(Labels marked with … were shortened; pass full_text: true to get them whole)"
    )
}

#[cfg(test)]
mod label_tests {
    use super::*;

    fn long(n: usize) -> elements::Element {
        let screen = ScreenSize { width: 390.0, height: 844.0 };
        let xml = format!(r#"<StaticText label="{}" x="0" y="0" width="300" height="40"/>"#, "ab".repeat(n / 2));
        elements::parse_tree(&xml, screen).elements.remove(0)
    }

    /// A structured label is cut at [`LABEL_CUT`] and the cut shows; `full_text` gives it whole, up to the cap
    #[test]
    fn a_cut_label_ends_in_an_ellipsis_and_full_text_gives_it_whole() {
        let short = element_data(&long(100), false);
        assert_eq!(short.label.chars().count(), 100);
        assert!(!short.label.ends_with('…'));
        let cut = element_data(&long(730), false);
        assert_eq!(cut.label.chars().count(), LABEL_CUT + 1);
        assert!(cut.label.ends_with('…'));
        let whole = element_data(&long(730), true);
        assert_eq!(whole.label.chars().count(), 730);
        assert!(!whole.label.ends_with('…'));
        let capped = element_data(&long(elements::FULL_TEXT_MAX + 100), true);
        assert_eq!(capped.label.chars().count(), elements::FULL_TEXT_MAX + 1);
        assert!(capped.label.ends_with('…'));
    }

    /// The listing says once that labels were shortened, only when one was and only without `full_text`
    #[test]
    fn the_listing_says_when_labels_were_shortened() {
        actl_l10n::with_lang(actl_l10n::Lang::En, || {
            let (a, b) = (long(10), long(730));
            assert_eq!(cut_note(&[&a], false), "");
            let note = cut_note(&[&a, &b], false);
            assert!(note.contains("full_text: true") && note.contains('…'), "{note}");
            assert_eq!(cut_note(&[&a, &b], true), "");
            let huge = long(elements::FULL_TEXT_MAX + 100);
            let note = cut_note(&[&a, &huge], true);
            assert!(note.contains("over 4000 characters"), "{note}");
            assert!(b.describe_with(false).contains("(730 characters)"));
            assert!(b.describe_with(true).contains(&"ab".repeat(365)));
            assert!(!b.describe_with(true).contains('…'));
        });
    }
}

#[cfg(test)]
mod wait_tests {
    use super::*;

    #[test]
    fn disappearance_requires_a_readable_complete_screen_without_the_target() {
        let screen = ScreenSize { width: 390.0, height: 844.0 };
        let mut tree = elements::parse_tree(r#"<Button label="Clock" x="0" y="0" width="80" height="40"/>"#, screen);
        assert!(wait_match(&tree, "Clock", false, Duration::ZERO).is_some());
        assert!(wait_match(&tree, "Clock", true, Duration::ZERO).is_none());
        assert!(wait_match(&tree, "Timer", true, Duration::ZERO).is_some());
        tree.incomplete = true;
        assert!(wait_match(&tree, "Timer", true, Duration::ZERO).is_none());
        assert!(wait_match(&Tree::default(), "Timer", true, Duration::ZERO).is_none());
    }

    /// The timeout says why: still there, not read in full, or not appeared
    #[test]
    fn a_timeout_tells_present_from_unread() {
        let screen = ScreenSize { width: 390.0, height: 844.0 };
        let mut tree = elements::parse_tree(r#"<Button label="Clock" x="0" y="0" width="80" height="40"/>"#, screen);
        assert_eq!(Waited::after(&tree, "Clock", true), Waited::Present);
        assert_eq!(Waited::after(&tree, "Clock", false), Waited::NotAppeared);
        tree.incomplete = true;
        assert_eq!(Waited::after(&tree, "Timer", true), Waited::Unread);
        // read even though cut short: it is still there
        assert_eq!(Waited::after(&tree, "Clock", true), Waited::Present);
        assert_eq!(Waited::after(&Tree::default(), "Timer", true), Waited::Unread);
        let msg = |w| wait_timeout("Clock", false, Duration::from_secs(2), w).to_string();
        let all = [Waited::NotAppeared, Waited::Present, Waited::Unread, Waited::Covered, Waited::NoTree].map(msg);
        assert!(all.iter().collect::<std::collections::HashSet<_>>().len() == 5, "{all:?}");
        let composite_msg = wait_timeout("kind=Button", true, Duration::from_secs(2), Waited::NotAppeared).to_string();
        assert!(
            !composite_msg.contains("\"kind=Button\""),
            "composite selector should not be double-quoted: {composite_msg}"
        );
        assert!(composite_msg.contains("kind=Button"), "{composite_msg}");
    }

    #[test]
    fn incomplete_note_reports_each_cutoff_reason() {
        let mut tree = Tree::default();
        assert_eq!(incomplete_note(&tree), None);
        tree.incomplete = true;
        let generic = incomplete_note(&tree).unwrap();
        let mut seen = std::collections::HashSet::from([generic]);
        for reason in [
            elements::IncompleteReason::ElementLimit,
            elements::IncompleteReason::Timeout,
            elements::IncompleteReason::DepthLimit,
            elements::IncompleteReason::Unreadable,
            elements::IncompleteReason::OverlaysIncomplete,
        ] {
            tree.incomplete_reason = Some(reason);
            let note = incomplete_note(&tree).unwrap();
            assert!(!note.is_empty());
            seen.insert(note);
        }
        assert_eq!(seen.len(), 6, "each cutoff reason produces a distinct note");
    }
}

/// Hardly any element in the middle of the screen (a band left out above and below for bars): loading, or a blank page
pub(super) fn middle_is_empty(tree: &Tree, screen_h: f64) -> bool {
    let (top, bottom) = ((screen_h * 0.25) as i64, (screen_h * 0.85) as i64);
    tree.elements.iter().filter(|e| e.center.1 > top && e.center.1 < bottom).count() <= 1
}

/// What listing elements says when it lists none. With a filter that matched nothing it has to say so, or the agent
/// takes the screen for empty
pub(super) fn no_elements_text(filter: &str, total: usize) -> String {
    if filter.is_empty() || total == 0 {
        actl_l10n::tr!("没有找到带文字的元素", "No elements with text found").into()
    } else {
        actl_l10n::trf!(
            "没有找到包含 \"{filter}\" 的元素(屏幕上另有 {total} 个带文字的元素,不带 filter 可全部列出)",
            "No element containing \"{filter}\" ({total} other elements with text on screen; leave out filter to list them all)"
        )
    }
}

/// The screen as someone has read it since the last action: the element tree, the picture's thumbnail (recorded by a
/// screenshot). When the next action starts, it is "the screen before the action"
/// ([`PerDevice::before_action`](crate::core::PerDevice))
#[derive(Debug, Clone, Default)]
pub(crate) struct Seen {
    at: Option<Instant>,
    pub tree: Option<Tree>,
    pub thumb: Option<Vec<u8>>,
}

/// A screen seen this long before an action isn't compared with: it may have changed by itself meanwhile
const SEEN_FRESH: Duration = Duration::from_secs(120);

impl Seen {
    pub fn saw_tree(&mut self, tree: &Tree) {
        self.at = Some(Instant::now());
        self.tree = Some(tree.clone());
    }

    pub fn saw_thumb(&mut self, thumb: Vec<u8>) {
        self.at = Some(Instant::now());
        self.thumb = Some(thumb);
    }

    /// Takes what was seen; `None` when it is too old or nothing was
    pub fn take_fresh(&mut self) -> Option<Seen> {
        let s = std::mem::take(self);
        s.at.is_some_and(|t| t.elapsed() < SEEN_FRESH).then_some(s)
    }
}

/// The screen before and after an action, compared
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    Changed,
    Same,
    /// Nothing to compare: neither a tree nor a picture from before, or a tree on one side and a picture on the other
    Unknown,
}

/// Trees first (same texts, values and sizes, positions within [`STILL_TOLERANCE`]); without trees the thumbnails
/// (the same only when the whole and every tile hardly changed: one switch flipping barely moves the mean)
pub(super) fn compare(before: &Seen, tree: Option<&Tree>, thumb: Option<&[u8]>) -> Change {
    if let (Some(a), Some(b)) = (&before.tree, tree) {
        return if a.close_to(b, STILL_TOLERANCE) { Change::Same } else { Change::Changed };
    }
    if let (Some(a), Some(b)) = (&before.thumb, thumb) {
        let m = imaging::thumb_motion(a, b);
        return if m.mean < VISUAL_STILL && m.max_tile < LOCAL_MOTION { Change::Same } else { Change::Changed };
    }
    Change::Unknown
}

pub(super) fn change_text(c: Change) -> String {
    match c {
        Change::Changed => actl_l10n::tr!(";和操作前相比界面有变化", "; the screen changed since before the action").into(),
        Change::Same => actl_l10n::tr!(
            ";但界面和操作前一样:操作可能没生效(点在了空白处、被别的东西挡住,或 App 还没反应过来),先截图看清再决定,不要原样再做一遍",
            "; but the screen is the same as before the action: it may not have taken effect (it hit an empty spot, something covered the target, or the app hasn't reacted yet); take a screenshot before deciding, rather than repeating the same action"
        )
        .into(),
        Change::Unknown => String::new(),
    }
}

/// How many times in a row the same action left the screen unchanged. [`Self::start`] as an action starts,
/// [`Self::settled`] once the screen has settled and was compared
#[derive(Debug, Default)]
pub(crate) struct Repeats {
    /// The action under way
    acting: Option<String>,
    /// The last action that left the screen unchanged, and how many times in a row
    same: Option<(String, u32)>,
}

impl Repeats {
    /// An action starts: another action (other arguments count) starts the count again
    pub(crate) fn start(&mut self, req: &crate::protocol::Request) {
        let sig = serde_json::to_string(req).unwrap_or_default();
        if self.same.as_ref().is_some_and(|(s, _)| *s != sig) {
            self.same = None;
        }
        self.acting = Some(sig);
    }

    /// The action is done and was compared: which time in a row the screen stayed the same (from 1); 0 when it
    /// changed or couldn't be compared
    pub(super) fn settled(&mut self, change: Change) -> u32 {
        let Some(sig) = self.acting.take() else { return 0 };
        match change {
            Change::Same => {
                let n = match &self.same {
                    Some((s, n)) if *s == sig => n + 1,
                    _ => 1,
                };
                self.same = Some((sig, n));
                n
            }
            Change::Changed => {
                self.same = None;
                0
            }
            // can't be compared (the screen wasn't seen before): neither counted nor reset
            Change::Unknown => 0,
        }
    }
}

/// The same action left the screen unchanged `n` times (from the second): says it is going in circles
pub(super) fn repeat_text(n: u32) -> String {
    if n < 2 {
        return String::new();
    }
    actl_l10n::trf!(
        ";这已经是连续第 {n} 次原样做这个操作、界面都没变:别再重复了,换个做法(截图看清目标在哪、换个位置或改用按名字点、先关掉挡住的东西),还不行就告诉用户卡在了哪一步",
        "; this exact action has now left the screen unchanged {n} times in a row: stop repeating it and try something else (look at a screenshot to find the target, tap elsewhere or by text, close whatever is in the way), or tell the user where it is stuck"
    )
}

/// An element as data: the text it shows (its label, else its name, else its value) and its box
/// `full_text`: the label whole (up to [`elements::FULL_TEXT_MAX`] characters), else cut at [`LABEL_CUT`]. A cut label
/// ends with `…`
pub(super) fn element_data(e: &elements::Element, full_text: bool) -> ElementData {
    let text = [&e.label, &e.name, &e.value].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default();
    let (w, h) = (e.size.0 as f64, e.size.1 as f64);
    ElementData {
        kind: e.kind.clone(),
        label: elements::shorten(&text, if full_text { elements::FULL_TEXT_MAX } else { LABEL_CUT }),
        x: e.center.0 as f64 - w / 2.0,
        y: e.center.1 as f64 - h / 2.0,
        width: w,
        height: h,
    }
}

pub(super) fn alert_msg(text: &str) -> String {
    actl_l10n::trf!(
        "\n注意:{},点击、滑动都会落在弹窗上;{TAP_ALERT}",
        "\nNote: {}, taps and swipes land on the dialog; {TAP_ALERT_EN}",
        blocking(text)
    )
}

pub(super) const TAP_ALERT: &str = "先用 android_tap_element 点弹窗上的按钮";

pub(super) const TAP_ALERT_EN: &str = "first tap a button on the dialog with android_tap_element";

/// "a system dialog is on screen: …" (clients go by [`crate::protocol::Outcome::alert_reported`])
pub(super) fn blocking(text: &str) -> String {
    actl_l10n::trf!("屏幕上有系统弹窗「{text}」挡着", "a system dialog is on screen: “{text}”")
}

/// Human-readable note when a read of the tree stopped before the end.
pub(super) fn incomplete_note(tree: &Tree) -> Option<String> {
    if !tree.incomplete && tree.incomplete_reason.is_none() {
        return None;
    }
    Some(
        match tree.incomplete_reason {
            Some(elements::IncompleteReason::ElementLimit) => actl_l10n::tr!(
                "注意：本次读界面触及元素数上限，后面的元素未读全；没找到目标时请截图确认",
                "Note: this screen read hit the element limit, so later elements may be missing; take a screenshot if the target is absent"
            ),
            Some(elements::IncompleteReason::Timeout) => actl_l10n::tr!(
                "注意：本次读界面超时，只读出了一部分元素；没找到目标时请截图确认",
                "Note: this screen read timed out, so only part of the tree was read; take a screenshot if the target is absent"
            ),
            Some(elements::IncompleteReason::DepthLimit) => actl_l10n::tr!(
                "注意：界面层级过深，深层元素未读全；没找到目标时请截图确认",
                "Note: the view hierarchy exceeded the depth limit, so nested elements may be missing; take a screenshot if the target is absent"
            ),
            Some(elements::IncompleteReason::Unreadable) => actl_l10n::tr!(
                "注意：部分界面元素未能读出，元素树可能不完整；没找到目标时请截图确认",
                "Note: some elements could not be read, so the tree may be incomplete; take a screenshot if the target is absent"
            ),
            Some(elements::IncompleteReason::OverlaysIncomplete) => actl_l10n::tr!(
                "注意：系统浮层（弹窗/横幅）未读全；如界面被弹窗挡住，请截图确认",
                "Note: system overlays (dialogs/banners) could not be read in full; take a screenshot if a dialog may be covering the screen"
            ),
            None => actl_l10n::tr!(
                "注意：本次界面未读全，部分元素可能遗漏；没找到目标时请截图确认",
                "Note: this screen read was incomplete, so some elements may be missing; take a screenshot if the target is absent"
            ),
        }
        .to_owned(),
    )
}

/// A note when the tree has a dialog in it
pub(super) fn alert_note(tree: &Tree) -> String {
    match tree.alert() {
        Some(a) => {
            let title = [&a.label, &a.name].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default();
            actl_l10n::trf!(
                "\n注意:屏幕上有弹窗「{title}」,先点弹窗上的按钮(见元素列表或截图)",
                "\nNote: a dialog “{title}” is on screen; tap a button on it first (see the element list or the screenshot)"
            )
        }
        None => String::new(),
    }
}
