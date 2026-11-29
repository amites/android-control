//! The answers that go on: the phone's picture, a task's events, a task's lease. Each checks what it needs first
//! (and answers an error as an ordinary answer), then streams from a handler on a [`Pipe`] ([`super::pipe`]), which
//! ends with the connection, and when the token it logged in with goes (the answer is cut off, see
//! [`super::server`]).

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::events::personalize_event;
use super::pipe::{Pipe, streamed};
use super::server::{Reply, in_lang, json_reply, reply, stream};
use super::{Ctx, FeedGuard, Head, Pass, protocol, sse};

/// `GET /video` (the phone's own H.264, [`crate::video::device`]) or `/stream` (MJPEG, [`crate::video::hub`]) of the
/// device the page shows. `/video` answers 404 when the daemon says it can't stream the phone's video (no
/// scrcpy-server for it): the page takes that as "not this way" and falls back to `/stream`
pub(super) async fn picture(ctx: Arc<Ctx>, head: &Head, feed: Option<FeedGuard>) -> Reply {
    // the device the page shows (`?serial=`), so a page that hasn't noticed a switch keeps its own picture instead of
    // silently showing another phone
    let serial = head.query("serial").filter(|u| !u.is_empty()).unwrap_or_else(|| ctx.serial());
    if serial.is_empty() {
        return reply(503, "text/plain", "no device yet");
    }
    let lang = head.lang;
    if head.path == VIDEO_PATH {
        // the page's low-bandwidth mode (`?low=1`): the phone's video at a lower bitrate, for every page on that phone
        // (see `actl_daemon::protocol::LOW_BANDWIDTH`)
        let low = head.query("low").as_deref() == Some("1");
        return match crate::video::device::open(&ctx.socket, &serial, low).await {
            // 404: the page takes it as "not this way" and goes to MJPEG for good; 503 (the daemon not reachable): it
            // retries this way later
            Err(e) => reply(if e.refused { 404 } else { 503 }, "text/plain; charset=utf-8", e.message),
            Ok((src, w)) => {
                let acks = ctx.acks.clone();
                octet_stream(lang, move |pipe| async move {
                    let _feed = feed;
                    crate::video::device::serve(src, w, acks, pipe).await;
                })
            }
        };
    }
    // shared with the other pages on this phone (one screenshot loop per phone). The daemon opens it (the viewer
    // doesn't reach for the phone itself, D2) and passes its answer on as it comes
    let socket = ctx.socket.clone();
    let connect = || async {
        match protocol::open_mjpeg_stream(&socket, Some(&serial)).await? {
            Ok(stream) => anyhow::Ok(stream),
            Err(why) => anyhow::bail!(why),
        }
    };
    let remote = match tokio::time::timeout(MJPEG_OPEN, ctx.mjpeg.subscribe(&serial, connect)).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return reply(502, "text/plain; charset=utf-8", e.to_string()),
        Err(_) => return reply(502, "text/plain", "device feed unavailable"),
    };
    stream(
        "multipart/x-mixed-replace; boundary=actl",
        streamed(move |pipe| {
            in_lang(lang, async move {
                let _feed = feed;
                crate::video::serve_mjpeg(remote, pipe, crate::video::STREAM_IDLE).await;
            })
        }),
    )
}

/// The phone's H.264 (`GET /video`); anything else of [`picture`]'s is MJPEG (`GET /stream`)
pub(super) const VIDEO_PATH: &str = "/video";
/// How long the MJPEG stream may take to open (the daemon answers once it has the device)
const MJPEG_OPEN: Duration = Duration::from_secs(10);

/// A binary stream (the phone's H.264) written by `handler`
fn octet_stream<F, Fut>(lang: Option<actl_l10n::Lang>, handler: F) -> Reply
where
    F: FnOnce(Pipe) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    stream("application/octet-stream", streamed(move |pipe| in_lang(lang, handler(pipe))))
}

/// `GET /api/events`: on-demand, diff-deduplicated device/daemon/status/tasks SSE stream shared across pages.
pub(super) fn state_events(ctx: Arc<Ctx>, head: &Head, pass: &Pass) -> Reply {
    let lang = head.lang;
    let login = pass.who.as_ref().map(|w| (w.name.clone(), w.role.name().to_owned()));
    stream(
        "text/event-stream",
        streamed(move |mut pipe| {
            in_lang(lang, async move {
                let (initial, mut rx) = ctx.events.subscribe(&ctx);
                let login_ref = login.as_ref().map(|(n, r)| (n.as_str(), r.as_str()));
                for ev in initial {
                    let frame = personalize_event(&ev, login_ref).sse_frame();
                    if pipe.write_all(frame.as_bytes()).await.is_err() {
                        return;
                    }
                }
                loop {
                    tokio::select! {
                        msg = rx.recv() => match msg {
                            Ok(ev) => {
                                let frame = personalize_event(&ev, login_ref).sse_frame();
                                if pipe.write_all(frame.as_bytes()).await.is_err() {
                                    return;
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                for ev in ctx.events.snapshot() {
                                    let frame = personalize_event(&ev, login_ref).sse_frame();
                                    if pipe.write_all(frame.as_bytes()).await.is_err() {
                                        return;
                                    }
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                        },
                        _ = tokio::time::sleep(Duration::from_secs(15)) => {
                            if pipe.write_all(b": ping\n\n").await.is_err() {
                                return;
                            }
                        }
                    }
                }
            })
        }),
    )
}

/// The task's events so far, then new ones as they come (from the daemon), as server-sent events, until it is done
pub(super) fn events(head: &Head, mut tasks: protocol::TaskStream) -> Reply {
    let lang = head.lang;
    stream(
        "text/event-stream",
        streamed(move |mut pipe| {
            in_lang(lang, async move {
                loop {
                    tokio::select! {
                        e = tasks.next() => match e {
                            Some(e) => {
                                if pipe.write_all(sse(&e).as_bytes()).await.is_err() || e.event == "done" {
                                    return;
                                }
                            }
                            // the daemon went away (restarting): the page reconnects
                            None => return,
                        },
                        // a comment now and then finds a page that went away
                        _ = tokio::time::sleep(Duration::from_secs(15)) => {
                            if pipe.write_all(b": ping\n\n").await.is_err() {
                                return;
                            }
                        }
                    }
                }
            })
        }),
    )
}

/// `POST /api/agent/tasks/open` (docs/task-control.md 7.6): a task opened from another machine, as `task_open` on
/// the socket. The answer is server-sent events: `opened` with `{id, token}` first, then the task's events until it
/// ends. The connection is the task's lease: when the client goes away before the task ended, it is abandoned (the
/// handler, holding the lease, is dropped with the connection). `by`: the login token's name, the task's owner unless
/// the request names one
pub(super) async fn open_task(ctx: &Ctx, head: &Head, b: &Value, by: &str) -> Reply {
    let title = b["title"].as_str().unwrap_or_default();
    let owner = b["owner"].as_str().map(str::trim).filter(|o| !o.is_empty()).unwrap_or(by);
    let apps: Vec<String> = match &b["apps"] {
        Value::Null => Vec::new(),
        Value::Array(a) if a.iter().all(Value::is_string) => {
            a.iter().filter_map(Value::as_str).map(str::to_owned).collect()
        }
        _ => return json_reply(400, &json!({"ok": false, "message": "apps must be a list of strings"})),
    };
    let (opened, mut lease) = match protocol::open_task(&ctx.socket, title, owner, &apps).await {
        Ok(o) => o,
        Err(m) => return json_reply(409, &json!({"ok": false, "message": m})),
    };
    let first = format!("event: opened\ndata: {}\n\n", json!({"id": opened.id, "token": opened.token}));
    let lang = head.lang;
    stream(
        "text/event-stream",
        streamed(move |mut pipe| {
            in_lang(lang, async move {
                if pipe.write_all(first.as_bytes()).await.is_err() {
                    return;
                }
                loop {
                    tokio::select! {
                        e = lease.next() => match e {
                            Some(e) => {
                                if pipe.write_all(sse(&e).as_bytes()).await.is_err() || e.event == "done" {
                                    return;
                                }
                            }
                            // the daemon went away (restarting): the task was interrupted, which the client learns
                            // from the end
                            None => return,
                        },
                        // a comment now and then keeps proxies from closing a quiet connection
                        _ = tokio::time::sleep(Duration::from_secs(15)) => {
                            if pipe.write_all(b": ping\n\n").await.is_err() {
                                return;
                            }
                        }
                    }
                }
            })
        }),
    )
}
