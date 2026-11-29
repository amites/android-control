//! The phone's own screen video for the control page ([`crate::protocol::Request::ScreenStream`]).
//!
//! scrcpy-server encodes the screen on the phone (H.264, hardware) and sends it over its video socket. The scrcpy
//! session already owns that socket; here the frames are handed on: `actl_device` turns the stream into Annex-B frames
//! ([`actl_device::ScreenFeed`]), this sends them to the viewer, which passes them to the page. The host encodes
//! nothing.
//!
//! While a page watches, the session stays open (`Inner::screen_viewers`).
//!
//! A page in low-bandwidth mode ([`crate::protocol::LOW_BANDWIDTH`]) gets the video capped at
//! [`actl_device::LOW_BANDWIDTH_BITRATE`] while it watches. There is one stream per phone and its cap is set when it
//! starts, so the session is closed and opened again when the cap has to change: when the first such page comes, and
//! when the last one goes while others still watch (they get the full rate back). Every page's picture stops for
//! about half a second then, and a touch under way ends ([`crate::tools::video_bitrate`]).
//!
//! The video is in the screen's current orientation (scrcpy starts the encoder again when the phone turns, with a
//! new size), so the page never turns the picture: the rotation sent alongside ([`ScreenMsg::Info`]) is always 0.
//! A frame that brings a new configuration makes the daemon read the display again, so the geometry the page maps
//! its pointer with follows the turn at once.
//!
//! When the session closes under a stream (a bitrate change, an action that found it broken), the connection stays
//! and waits for the next one ([`Daemon::reopen_feed`]): the page sees the picture pause instead of losing it and
//! reconnecting each time. Not without end: at most [`REOPEN_TRIES`] in a row without a frame, and at most
//! [`REOPENS_PER_WINDOW`] in [`REOPEN_WINDOW`] whatever came in between ([`ReopenBudget`]), so a server that sends a
//! frame and dies doesn't start a new process on the phone every second. A session that dies that young also counts
//! as failing to open ([`crate::tools::close_session`]), so nothing opens it again for a while.
//!
//! A bitrate change that can't be opened (the phone refuses a second encoder setting, the server dies) falls back to
//! the session as it was, so the other pages keep their video, and doesn't count against opening sessions.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::broadcast::error::RecvError;

use crate::core::Daemon;
use crate::protocol::{Response, SCREEN_KEYFRAME, ScreenMsg};
use crate::tools::video_bitrate;

/// A video stream that closed under a page is waited for again after this long ([`Daemon::reopen_feed`])
const REOPEN_AFTER: Duration = Duration::from_millis(200);
/// … this many times in a row without a frame in between; then the page reconnects
const REOPEN_TRIES: u32 = 10;
/// … and at most this many times in [`REOPEN_WINDOW`], frames or not; then the stream ends
const REOPENS_PER_WINDOW: usize = 6;
const REOPEN_WINDOW: Duration = Duration::from_secs(60);

/// When one connection's stream was reopened lately ([`REOPENS_PER_WINDOW`] in [`REOPEN_WINDOW`])
#[derive(Debug, Default)]
pub(crate) struct ReopenBudget(std::collections::VecDeque<Instant>);

impl ReopenBudget {
    /// Counts a reopen at `now`; false when the window's budget is spent (the stream should end)
    pub(crate) fn take(&mut self, now: Instant) -> bool {
        while self.0.front().is_some_and(|t| now.saturating_duration_since(*t) >= REOPEN_WINDOW) {
            self.0.pop_front();
        }
        if self.0.len() >= REOPENS_PER_WINDOW {
            return false;
        }
        self.0.push_back(now);
        true
    }
}
/// The rotation the page is told: the video already is in the screen's orientation (see the module docs)
const VIDEO_ROTATION: u32 = 0;

/// One watching page: counted while it lives, so the session isn't closed under it. The flag: in low-bandwidth mode
/// (`Inner::low_bandwidth_viewers`)
struct Viewer(Arc<Daemon>, bool);

impl Drop for Viewer {
    fn drop(&mut self) {
        let (d, low) = (self.0.clone(), self.1);
        // on the daemon's LocalSet like the connection it ends (`screen_stream`, the only place a Viewer is made): a
        // task of the runtime's own outlived the LocalSet when the daemon stopped, and could touch the session again
        // after `Daemon::shutdown`
        tokio::task::spawn_local(async move {
            let mut g = d.inner.lock().await;
            g.screen_viewers = g.screen_viewers.saturating_sub(1);
            if low {
                g.low_bandwidth_viewers = g.low_bandwidth_viewers.saturating_sub(1);
                // the last page in low-bandwidth mode is gone: the others get the full rate (their connections wait
                // for the new stream, see the module docs)
                let full = video_bitrate(&g);
                if g.low_bandwidth_viewers == 0
                    && g.screen_viewers > 0
                    && g.session.as_ref().is_some_and(|s| s.max_bitrate() < full)
                {
                    crate::tools::close_session(&mut g).await;
                    tracing::info!(
                        "{}",
                        actl_l10n::log_tr!(
                            "控制台上没有弱网模式的页面了：屏幕视频按原码率重新开始",
                            "No control page is in low-bandwidth mode any more: the screen video starts again at the full bitrate"
                        )
                    );
                }
            }
            // the idle countdown starts now
            g.session_used = Some(Instant::now());
        });
    }
}

/// Returns once the page's side of the connection closes. What it sends meanwhile (keyframe requests) is dropped: a
/// reopened stream asks for a keyframe anyway
async fn page_gone(reader: &mut tokio::io::BufReader<OwnedReadHalf>) {
    let mut b = [0u8; 64];
    while matches!(reader.read(&mut b).await, Ok(n) if n > 0) {}
}

impl Daemon {
    /// Serves one [`crate::protocol::Request::ScreenStream`] connection until either side closes it
    pub(crate) async fn screen_stream(
        self: &Arc<Self>,
        mut reader: tokio::io::BufReader<OwnedReadHalf>,
        mut w: OwnedWriteHalf,
        expect_serial: Option<String>,
        low_bandwidth: bool,
    ) {
        // held while the stream runs; a switch to another device ends it ([`crate::admission`])
        let opened = match self.gate.admit(None) {
            Ok(pass) => self.screen_feed(expect_serial.as_deref(), low_bandwidth).await.map(|f| (f, pass)),
            Err(e) => Err(crate::error::Error::from(e)),
        };
        let ((feed, viewer), pass) = match opened {
            Ok(f) => f,
            Err(e) => {
                let mut line = serde_json::to_string(&Response::error(e)).unwrap_or_default();
                line.push('\n');
                let _ = w.write_all(line.as_bytes()).await;
                return;
            }
        };
        let mut line = serde_json::to_string(&Response::text("streaming")).unwrap_or_default();
        line.push('\n');
        if w.write_all(line.as_bytes()).await.is_err() {
            return;
        }
        let _viewer = viewer;
        let mut feed = feed;
        // stopped already (the session closed meanwhile): the viewer reconnects
        let Some(mut frames) = feed.subscribe() else { return };
        feed.request_keyframe();
        // media streams that closed one after the other without a frame in between, and all reopens lately
        let mut reopened = 0;
        let mut budget = ReopenBudget::default();
        // nothing decodes before a keyframe (and the config message it brings)
        let mut need_key = true;
        let mut codec: Option<String> = None;
        // the page waits for a rotation before it shows the picture
        let info = serde_json::json!({ "rotation": VIDEO_ROTATION }).to_string();
        if w.write_all(&ScreenMsg::Info.frame(info.as_bytes())).await.is_err() {
            return;
        }
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let mut buf = [0u8; 64];
        loop {
            let out = tokio::select! {
                r = frames.recv() => match r {
                    Ok(f) => {
                        reopened = 0;
                        if need_key && !f.key {
                            continue;
                        }
                        let mut out = Vec::new();
                        if f.key {
                            need_key = false;
                            // a new configuration: the phone turned or changed its size
                            if f.config {
                                self.display_changed();
                            }
                            if let Some(c) = actl_device::h264_codec(&f.data)
                                && codec.as_deref() != Some(c.as_str())
                            {
                                out.extend(ScreenMsg::Config.frame(serde_json::json!({ "codec": c }).to_string().as_bytes()));
                                codec = Some(c);
                            }
                        }
                        if codec.is_none() {
                            continue;
                        }
                        out.extend(if f.key { ScreenMsg::Key } else { ScreenMsg::Delta }.frame(&f.data));
                        out
                    }
                    // this connection fell more than the feed's buffer behind: go on from the next keyframe
                    Err(RecvError::Lagged(_)) => {
                        need_key = true;
                        feed.request_keyframe();
                        continue;
                    }
                    // the session (and its video stream) closed: wait for the next one on this connection. Not
                    // forever: a stream that closes again and again without a frame is given up (the viewer reconnects)
                    Err(RecvError::Closed) => {
                        reopened += 1;
                        if reopened > REOPEN_TRIES || !budget.take(Instant::now()) {
                            tracing::info!(
                                "{}",
                                actl_l10n::log_tr!(
                                    "屏幕视频一再中断，这个页面的视频流结束（页面会改看截图或重连）",
                                    "The screen video kept stopping: this page's stream ends (it falls back to pictures or reconnects)"
                                )
                            );
                            return;
                        }
                        let reopened = tokio::select! {
                            r = self.reopen_feed(&mut reader, expect_serial.as_deref(), low_bandwidth) => r,
                            () = pass.revoked() => None,
                        };
                        let Some((f, sub)) = reopened else { return };
                        (feed, frames) = (f, sub);
                        need_key = true;
                        feed.request_keyframe();
                        continue;
                    }
                },
                // switching devices: the page connects again, to the new one
                () = pass.revoked() => return,
                r = reader.read(&mut buf) => match r {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        if buf[..n].contains(&SCREEN_KEYFRAME) {
                            feed.request_keyframe();
                        }
                        continue;
                    }
                },
                _ = tick.tick() => {
                    // still waiting for a keyframe: ask again. One asked for right as the stream starts can be
                    // ignored by the phone, and the stream's own first keyframe may have passed before subscribing
                    if need_key {
                        feed.request_keyframe();
                    }
                    continue;
                }
            };
            if w.write_all(&out).await.is_err() {
                return;
            }
        }
    }

    /// The video brought a new configuration: the display is read again right away (not at the next supervision
    /// round), so taps from the page land where the turned picture shows them
    fn display_changed(self: &Arc<Self>) {
        let d = self.clone();
        tokio::task::spawn_local(async move {
            let mut g = d.inner.lock().await;
            g.dev.metrics = None;
            if d.metrics(&mut g).await.is_ok() {
                d.publish(&g);
            }
        });
    }

    /// The next video stream after the last one closed under a watching page (see the module docs): taken once the
    /// device is free, for the same device and rate. `None` when there is none to be had: the page went meanwhile,
    /// the device changed or went, the session can't be opened.
    ///
    /// Only the wait races the page going away (`reader` at its end). Once the device lock is taken nothing is
    /// cancelled: opening the session must not stop halfway (a server started on the phone and never stopped)
    async fn reopen_feed(
        self: &Arc<Self>,
        reader: &mut tokio::io::BufReader<OwnedReadHalf>,
        expect_serial: Option<&str>,
        low_bandwidth: bool,
    ) -> Option<(actl_device::ScreenFeed, tokio::sync::broadcast::Receiver<actl_device::ScreenFrame>)> {
        // whoever closed it may go on with the device for a moment
        let mut g = tokio::select! {
            g = async {
                tokio::time::sleep(REOPEN_AFTER).await;
                self.inner.lock().await
            } => g,
            () = page_gone(reader) => return None,
        };
        let feed = self.open_feed(&mut g, expect_serial, low_bandwidth).await.ok()?;
        g.session_used = Some(Instant::now());
        let frames = feed.subscribe()?;
        Some((feed, frames))
    }

    /// The screen feed of the controlled device, opening the scrcpy session with video for it if needed (again, at
    /// the lower rate, for a page in low-bandwidth mode: see the module docs)
    async fn screen_feed(
        self: &Arc<Self>,
        expect_serial: Option<&str>,
        low_bandwidth: bool,
    ) -> crate::error::Result<(actl_device::ScreenFeed, Viewer)> {
        let mut g = self.inner.lock().await;
        let g = &mut *g;
        // counted first: a session opened from here on has video ([`Daemon::session`])
        g.screen_viewers += 1;
        if low_bandwidth {
            g.low_bandwidth_viewers += 1;
        }
        let viewer = Viewer(self.clone(), low_bandwidth);
        let feed = self.open_feed(g, expect_serial, low_bandwidth).await?;
        g.session_used = Some(Instant::now());
        Ok((feed, viewer))
    }

    /// [`Self::screen_feed`] without counting the page
    async fn open_feed(
        &self,
        g: &mut crate::core::Inner,
        expect_serial: Option<&str>,
        low_bandwidth: bool,
    ) -> crate::error::Result<actl_device::ScreenFeed> {
        let serial =
            g.device.as_ref().map(|d| d.serial.clone()).ok_or(actl_l10n::tr!("手机未连接", "Phone not connected"))?;
        if expect_serial.is_some_and(|u| !u.eq_ignore_ascii_case(&serial)) {
            return Err(actl_l10n::tr!("正在控制的设备变了", "The controlled device changed").into());
        }
        if g.state != crate::machine::DeviceState::Ready {
            return Err(crate::core::not_ready(g));
        }
        if g.jar.is_none() {
            return Err(actl_l10n::tr!(
                "实时画面要用 scrcpy-server，还没有准备好（运行 android-control doctor 看原因）",
                "The live screen needs scrcpy-server, which isn't ready yet (run android-control doctor to see why)"
            )
            .into());
        }
        let rate = if low_bandwidth { actl_device::LOW_BANDWIDTH_BITRATE } else { video_bitrate(g) };
        let usable = |g: &crate::core::Inner| {
            g.session.as_ref().filter(|s| s.alive() && s.max_bitrate() == rate).and_then(|s| s.feed())
        };
        if let Some(feed) = usable(g) {
            return Ok(feed);
        }
        if g.session.as_ref().is_some_and(|s| s.feed().is_some() && s.max_bitrate() != rate) {
            tracing::info!(
                "{}",
                if low_bandwidth {
                    actl_l10n::log_tr!(
                        "控制台有页面开了弱网模式：屏幕视频降低码率重新开始",
                        "A control page is in low-bandwidth mode: the screen video starts again at a lower bitrate"
                    )
                } else {
                    actl_l10n::log_tr!(
                        "控制台上没有弱网模式的页面了：屏幕视频按原码率重新开始",
                        "No control page is in low-bandwidth mode any more: the screen video starts again at the full bitrate"
                    )
                }
            );
        }
        // a session that died is cleaned up first: dying young, it counts as failing ([`crate::tools::close_session`])
        if g.session.as_ref().is_some_and(|s| !s.alive()) {
            crate::tools::close_session(g).await;
        }
        if g.session.is_none() && g.session_failed.is_some_and(|t| t.elapsed() < crate::tools::SESSION_RETRY) {
            return Err(actl_l10n::tr!(
                "scrcpy 会话刚才打不开或一打开就断了，过一会儿再试（运行 android-control doctor 看原因）",
                "The scrcpy session couldn't be opened, or ended right after opening, a moment ago; it is tried again later (run android-control doctor to see why)"
            )
            .into());
        }
        // what works now, to come back to if the new rate can't be opened
        let previous = g.session.as_ref().filter(|s| s.alive()).map(|s| (s.feed().is_some(), s.max_bitrate()));
        // closes whatever is open (no video, or another rate) and opens one with video
        if let Err(e) = self.open_session_at(g, true, rate).await {
            match previous {
                // the other pages keep their video: back to how it was, and not counted as a failure to open
                Some((video, old)) => {
                    self.log.log(&actl_l10n::log_trf!(
                        "换码率打不开新的屏幕视频，恢复原来的设置：{e}",
                        "The screen video couldn't be opened at the new bitrate, back to the previous settings: {e}"
                    ));
                    if self.open_session_at(g, video, old).await.is_err() {
                        g.session_failed = Some(Instant::now());
                    }
                }
                None => g.session_failed = Some(Instant::now()),
            }
            return Err(e);
        }
        usable(g).ok_or(actl_l10n::tr!("屏幕视频已停止", "The screen video stopped").into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At most a handful of reopens a minute, whatever came in between; older ones leave the window
    #[test]
    fn reopens_are_bounded_by_time() {
        let t0 = Instant::now();
        let mut b = ReopenBudget::default();
        for i in 0..REOPENS_PER_WINDOW {
            assert!(b.take(t0 + Duration::from_millis(700 * i as u64)), "{i}");
        }
        assert!(!b.take(t0 + Duration::from_secs(5)), "a server dying every 0.7 s is given up");
        assert!(b.take(t0 + REOPEN_WINDOW + Duration::from_millis(1)), "a minute later the first one left");
    }

    /// A session that ended by itself soon after opening counts as failing; one closed alive, or one that ran long, not
    #[test]
    fn a_session_that_dies_young_counts_as_failing() {
        let t0 = Instant::now();
        let soon = t0 + Duration::from_secs(1);
        assert!(crate::tools::died_young(false, Some(t0), soon));
        assert!(!crate::tools::died_young(true, Some(t0), soon), "closed on purpose");
        assert!(!crate::tools::died_young(false, Some(t0), t0 + crate::tools::SESSION_DIED_YOUNG), "ran long enough");
        assert!(!crate::tools::died_young(false, None, soon));
    }

    /// A page asking for the low bitrate when the phone can't start a second encoder setting: the session goes back to
    /// how it was (the other pages keep their video), and that doesn't count as the session failing to open
    #[tokio::test]
    async fn a_bitrate_change_that_cant_open_falls_back() {
        use actl_device::{FULL_BITRATE, LOW_BANDWIDTH_BITRATE};
        let (d, dir) = crate::core::tests::test_daemon("video-fallback");
        let jar = dir.join("scrcpy-server.jar");
        std::fs::write(&jar, b"fake jar").unwrap();
        let (handler, seen) = actl_device::scrcpy::fake_phone::handler(vec![LOW_BANDWIDTH_BITRATE]);
        let f = actl_device::adb::fake::start(handler).await;
        let mut g = d.inner.lock().await;
        g.device = Some(actl_device::Device { serial: "FALLBACK".into() });
        g.state = crate::machine::DeviceState::Ready;
        g.jar = Some(actl_device::JarFile::unverified(jar));
        actl_device::adb::with_server(f.addr, async {
            d.open_feed(&mut g, None, false).await.expect("full rate opens");
            assert_eq!(g.session.as_ref().map(|s| s.max_bitrate()), Some(FULL_BITRATE));
            let e = d.open_feed(&mut g, None, true).await.expect_err("the low rate can't be opened");
            assert!(!e.to_string().is_empty());
            let s = g.session.as_ref().expect("back at the previous settings");
            assert!(s.alive() && s.feed().is_some());
            assert_eq!(s.max_bitrate(), FULL_BITRATE);
            assert!(g.session_failed.is_none(), "not counted as failing to open");
            // the other pages' streams reopen at once
            d.open_feed(&mut g, None, false).await.expect("full rate still there");
            crate::tools::close_session(&mut g).await;
        })
        .await;
        assert_eq!(seen.lock().unwrap().started, [FULL_BITRATE, LOW_BANDWIDTH_BITRATE, FULL_BITRATE]);
        drop(g);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Opening fails with nothing to fall back to: remembered, so no page opens it again at once
    #[tokio::test]
    async fn a_first_session_that_cant_open_is_remembered() {
        let (d, dir) = crate::core::tests::test_daemon("video-first-fails");
        let jar = dir.join("scrcpy-server.jar");
        std::fs::write(&jar, b"fake jar").unwrap();
        let (handler, seen) = actl_device::scrcpy::fake_phone::handler(vec![actl_device::FULL_BITRATE]);
        let f = actl_device::adb::fake::start(handler).await;
        let mut g = d.inner.lock().await;
        g.device = Some(actl_device::Device { serial: "FIRSTFAIL".into() });
        g.state = crate::machine::DeviceState::Ready;
        g.jar = Some(actl_device::JarFile::unverified(jar));
        actl_device::adb::with_server(f.addr, async {
            assert!(d.open_feed(&mut g, None, false).await.is_err());
            assert!(g.session_failed.is_some());
            assert!(d.open_feed(&mut g, None, false).await.is_err());
        })
        .await;
        assert_eq!(seen.lock().unwrap().started.len(), 1, "not started again within the retry time");
        drop(g);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// After a session failed a moment ago no new one is opened for the page: it is told so, nothing is started
    #[tokio::test]
    async fn a_failed_session_isnt_reopened_for_a_page_at_once() {
        let (d, dir) = crate::core::tests::test_daemon("video-failed");
        let mut g = d.inner.lock().await;
        g.device = Some(actl_device::Device { serial: "A".into() });
        g.state = crate::machine::DeviceState::Ready;
        g.jar = Some(actl_device::JarFile::unverified(dir.join("jar")));
        g.session_failed = Some(Instant::now());
        let e = d.open_feed(&mut g, None, false).await.expect_err("failed a moment ago").to_string();
        assert!(e.contains("later") || e.contains("再试"), "{e}");
        drop(g);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Without scrcpy-server there is no video: the page is told why and falls back to pictures
    #[tokio::test]
    async fn no_video_without_scrcpy_server() {
        let (d, dir) = crate::core::tests::test_daemon("no-video");
        let mut g = d.inner.lock().await;
        g.device = Some(actl_device::Device { serial: "A".into() });
        g.state = crate::machine::DeviceState::Ready;
        let e = d.open_feed(&mut g, None, false).await.expect_err("no jar").to_string();
        assert!(e.contains("scrcpy-server"), "{e}");
        let e = d.open_feed(&mut g, Some("B"), false).await.expect_err("another device").to_string();
        assert!(e.contains("changed") || e.contains("变了"), "{e}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
