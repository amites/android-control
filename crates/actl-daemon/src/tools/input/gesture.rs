//! Coordinate preparation, taps, the control page's finger, long presses, and swipes.

use super::super::*;
use crate::protocol::MAX_TAP_COUNT;
use actl_device::TouchAction;

/// One swipe ([`Daemon::swipe`]): from `from` to `to` in `seconds`; with `hold` above 0, pressed at the start for
/// that long before moving
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Stroke {
    pub from: (f64, f64),
    pub to: (f64, f64),
    pub seconds: f64,
    pub hold: f64,
}

/// How an action that went through adb shell is marked in its answer: it is the slower way, and an agent that sees
/// it knows why (and that `android-control doctor` says what the scrcpy session lacks)
fn via_note(via: Via) -> &'static str {
    match via {
        Via::Live => "",
        Via::Shell => actl_l10n::tr!("(经 adb shell)", " (via adb shell)"),
    }
}

impl Daemon {
    /// A pointer from an older picture must neither unlock nor act on a new display. Unlocking can itself turn the
    /// screen, so the display is measured once it is done. `feeds`: what the gesture would enter on a keyguard
    /// ([`unknown_lock_policy`])
    pub(in crate::tools) async fn prepare_coordinates(
        &self,
        g: &mut Inner,
        view: Option<&str>,
        start: bool,
        feeds: Feeds,
    ) -> crate::error::Result<()> {
        let changed = || {
            actl_l10n::tr!(
                "画面已变化或尺寸尚未确认，请在新画面上重试",
                "The display changed or its geometry is unavailable. Retry on the new picture."
            )
            .to_owned()
        };
        if let Some(id) = view
            && g.dev.display.as_ref().is_none_or(|v| v.id != id)
        {
            return Err(changed().into());
        }
        // Move and Up belong to the finger that went down: a display that changed since has a new id (checked
        // above) and lifted that finger ([`Daemon::metrics`])
        if !start {
            return Ok(());
        }
        self.ensure_unlocked_for(g, feeds).await?;
        let Some(id) = view else { return Ok(()) };
        self.metrics(g).await?;
        if g.dev.display.as_ref().is_none_or(|v| v.id != id) {
            return Err(changed().into());
        }
        Ok(())
    }

    /// Taps `count` times (1 = an ordinary tap)
    pub(crate) async fn tap(
        &self,
        g: &mut Inner,
        x: f64,
        y: f64,
        count: u32,
        view: Option<&str>,
    ) -> crate::error::Result<String> {
        if !(1..=MAX_TAP_COUNT).contains(&count) {
            return Err(Error::preflight(actl_l10n::trf!(
                "count 要是 1 到 {MAX_TAP_COUNT} 的整数",
                "count must be a whole number from 1 to {MAX_TAP_COUNT}"
            )));
        }
        self.ready_device(g).map_err(Error::preflight)?;
        self.prepare_coordinates(g, view, true, Feeds::Touch).await.map_err(Error::preflight)?;
        let pos = format!("({},{})", fmt_g(x), fmt_g(y));
        let times = if count > 1 { actl_l10n::trf!(",连点 {count} 下", ", {count} times") } else { String::new() };
        let via = via_note(Box::pin(self.act(g, Gesture::Tap { at: (x, y), count })).await?);
        Ok(actl_l10n::trf!("已点击 {pos}{times}{via}", "Tapped {pos}{times}{via}"))
    }

    /// Taps several points in turn (`android_batch`'s `one_gesture`)
    pub(crate) async fn tap_sequence(&self, g: &mut Inner, points: &[(f64, f64)]) -> crate::error::Result<String> {
        if points.is_empty() || points.len() > crate::protocol::MAX_SEQUENCE_POINTS {
            return Err(Error::preflight(actl_l10n::trf!(
                "一个手势要点 1 到 {} 个点",
                "a gesture takes 1 to {} points",
                crate::protocol::MAX_SEQUENCE_POINTS
            )));
        }
        self.ready_device(g).map_err(Error::preflight)?;
        self.prepare_coordinates(g, None, true, Feeds::Touch).await.map_err(Error::preflight)?;
        let n = points.len();
        let list: Vec<String> = points.iter().map(|(x, y)| format!("({},{})", fmt_g(*x), fmt_g(*y))).collect();
        let list = list.join(" ");
        let via = via_note(Box::pin(self.act(g, Gesture::Taps(points.to_vec()))).await?);
        Ok(actl_l10n::trf!("依次点了 {n} 个点{via}:{list}", "Tapped {n} points{via}: {list}"))
    }

    /// Follows the control page's pointer, one touch event per call, through the scrcpy session: `input` can only do
    /// whole gestures. Without a session the first event says so, and the page sends the whole gesture instead
    /// (`retry_as_gesture`)
    pub(crate) async fn touch(
        &self,
        g: &mut Inner,
        phase: TouchPhase,
        x: f64,
        y: f64,
        view: Option<&str>,
    ) -> Result<(), Response> {
        let no_session = |g: &Inner, retry: bool| Response::Error {
            message: if g.state == DeviceState::Ready {
                actl_l10n::tr!(
                    "没有 scrcpy 会话,不能跟手操作;整个手势会改用 adb shell 发",
                    "No scrcpy session, so the finger can't be followed; whole gestures go through adb shell instead"
                )
                .to_owned()
            } else {
                not_ready(g).to_string()
            },
            retry_as_gesture: retry,
            failure: None,
        };
        if phase == TouchPhase::Prepare {
            // opens the session ahead of the first touch, so that one isn't late
            if g.state == DeviceState::Ready && self.session(g).await.is_some() {
                return Ok(());
            }
            return Err(no_session(g, false));
        }
        let down = phase == TouchPhase::Down;
        if g.state != DeviceState::Ready {
            g.dev.touch_down = false;
            return Err(no_session(g, down));
        }
        // the control page's finger is a person's, who sees the screen: unlocking by hand through it is allowed
        if let Err(e) = self.prepare_coordinates(g, view, down, Feeds::Nothing).await {
            if down {
                g.dev.touch_down = false;
            }
            return Err(Response::error(e));
        }
        if !down && !g.dev.touch_down {
            return Err(Response::error(actl_l10n::tr!(
                "没有按下的手指,先发 down",
                "No finger is down; send down first"
            )));
        }
        // a move every few milliseconds doesn't ask for the display again: the measurement the finger went down on
        // stands until the display changes (which lifts the finger)
        let held = if down { None } else { g.dev.metrics.as_ref().map(|(_, d)| *d) };
        let display = match held {
            Some(d) => d,
            None => self.metrics(g).await.map_err(Response::error)?,
        };
        let px = Px::of(&display);
        let (px_x, px_y) = px.point((x, y));
        let action = match phase {
            TouchPhase::Down => TouchAction::Down,
            TouchPhase::Move => TouchAction::Move,
            _ => TouchAction::Up,
        };
        let sent = match self.session(g).await {
            Some(s) => s.touch(action, px_x, px_y, px.screen).await,
            None => {
                g.dev.touch_down = false;
                return Err(no_session(g, down));
            }
        };
        match sent {
            // the finger is up once that was sent, not before: an up refused below leaves it down, to be lifted
            Ok(()) => g.dev.touch_down = phase != TouchPhase::Up,
            // refused before anything was sent (a point that isn't a number): the session is fine; a finger that is
            // down stays where it was
            Err(e @ DeviceError::InvalidInput(_)) => {
                if down {
                    g.dev.touch_down = false;
                }
                return Err(Response::error(e.to_string()).with_failure(Delivery::NotSent, FailureStage::Preflight));
            }
            Err(e) => {
                // a failed write may still have reached the phone; closing the session lifts whatever is down
                self.session_broke(g, &e).await;
                return Err(Response::error(actl_l10n::trf!("scrcpy 会话出错:{e}", "The scrcpy session failed: {e}")));
            }
        }
        Ok(())
    }

    pub(crate) async fn long_press(
        &self,
        g: &mut Inner,
        x: f64,
        y: f64,
        seconds: f64,
        view: Option<&str>,
    ) -> crate::error::Result<String> {
        self.ready_device(g).map_err(Error::preflight)?;
        self.prepare_coordinates(g, view, true, Feeds::Touch).await.map_err(Error::preflight)?;
        let via = via_note(Box::pin(self.act(g, Gesture::LongPress { at: (x, y), seconds })).await?);
        let (px, py, s) = (fmt_g(x), fmt_g(y), fmt_g(seconds));
        Ok(actl_l10n::trf!("已长按 ({px},{py}) {s} 秒{via}", "Long-pressed ({px},{py}) for {s} s{via}"))
    }

    /// `watched`: someone watches the screen ([`crate::protocol::WATCHED`]) and sees when the list stops, so it isn't
    /// waited for
    pub(crate) async fn swipe(
        &self,
        g: &mut Inner,
        stroke: Stroke,
        view: Option<&str>,
        watched: bool,
    ) -> crate::error::Result<String> {
        let Stroke { from, to, seconds, hold } = stroke;
        self.ready_device(g).map_err(Error::preflight)?;
        self.prepare_coordinates(g, view, true, Feeds::Touch).await.map_err(Error::preflight)?;
        let mut desc = format!("({},{}) → ({},{})", fmt_g(from.0), fmt_g(from.1), fmt_g(to.0), fmt_g(to.1));
        if hold > 0.0 {
            desc = actl_l10n::trf!("{desc},先按住 {} 秒", "{desc}, held {} s first", fmt_g(hold));
        }
        let gesture = if hold > 0.0 {
            Gesture::HeldDrag { from, to, hold, seconds }
        } else {
            Gesture::Drag { from, to, seconds }
        };
        let via = Box::pin(self.act(g, gesture)).await?;
        g.swiped_tree = None;
        g.elements_cache = None;
        let mut note = via_note(via).to_owned();
        if via == Via::Shell && hold > 0.0 {
            note += actl_l10n::tr!(
                "(input draganddrop 按住的时长由系统定,不是 hold)",
                " (input draganddrop holds for the system's own long-press time, not for hold)"
            );
        }
        // a list still scrolling only stops at the next tap, which then hits nothing: the read that follows waits for
        // the screen to go idle (that is what `uiautomator dump` does first), and what it reads is the screen the
        // next step starts from ([`Daemon::settle`], a scroll search)
        if !watched {
            match self.tree(g, Duration::ZERO).await {
                Ok(tree) => {
                    // few elements (a game, a map): the tree doesn't show what moves, so it confirms nothing
                    let still = tree.elements.len() >= VISUAL_SETTLE_BELOW;
                    g.swiped_tree = Some(crate::core::Swiped::now(tree, still));
                }
                Err(e) if no_tree(&e) => {}
                Err(e) => tracing::debug!("reading the screen after a swipe: {e}"),
            }
        }
        Ok(actl_l10n::trf!("已滑动 {desc}{note}", "Swiped {desc}{note}"))
    }
}
