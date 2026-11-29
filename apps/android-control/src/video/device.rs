//! The phone's own screen video (`GET /video`): the H.264 scrcpy-server encodes on the phone, as the daemon hands it
//! on ([`actl_daemon::protocol::Request::ScreenStream`]), passed to the page in the messages the module docs describe.
//! Nothing is encoded or decoded here.
//!
//! - The daemon's config message (`{ "codec": "avc1.PPCCLL" }`) gets this stream's id for the page's reports
//!   (`stream`, see [`super::Acks`]); frames are Annex-B, a key frame with its SPS and PPS in front, which is how
//!   WebCodecs takes H.264 without a `description`.
//! - The daemon's orientation message ([`ScreenMsg::Info`]) isn't passed on: the video is already in the screen's
//!   current orientation (its `rotation` is always 0). When the phone turns, the next key frame's SPS has the new size
//!   and the page reconfigures its decoder.
//! - Falling behind can't be met by encoding fewer frames. Frames first wait while the page is behind ([`Hold`]: up to
//!   [`HOLD`]; over Wi-Fi a report is now and then a few hundred ms late though the link keeps up) and go together
//!   once it caught up; past that they are dropped until a key frame, which is asked for (asking is limited to every
//!   [`ASK_EVERY`], so the picture stops for 0.5 to 1 s).
//!
//! Browsers that can't decode the stream (no WebCodecs: an `http://` page opened at a network address; a codec string
//! `isConfigSupported` refuses) and phones without scrcpy-server get MJPEG instead; the page decides.

use std::sync::Arc;
use std::time::{Duration, Instant};

use actl_daemon::protocol::{SCREEN_KEYFRAME, ScreenMsg};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use super::{AbortOnDrop, Acks, Flow, QUEUE, STREAM_IDLE, message, send_video};

/// Asking for keyframes at most this often while dropping frames
const ASK_EVERY: Duration = Duration::from_millis(500);
/// How long frames wait for a page that is behind before they are dropped until a keyframe
const HOLD: Duration = Duration::from_millis(400);
/// … and how much of them
const HOLD_BYTES: usize = 1024 * 1024;
/// Largest message accepted from the daemon (a keyframe is well under 1 MB)
const MAX_MESSAGE: usize = 16 * 1024 * 1024;

/// Why the screen stream couldn't be opened
pub struct OpenError {
    /// The daemon answered that it can't stream this phone's video (no scrcpy-server, no device…): the page gives
    /// this way up. Otherwise the daemon couldn't be reached (restarting): the page tries again later
    pub refused: bool,
    pub message: String,
}

/// Opens the daemon's screen stream for `serial`, at a lower bitrate for `low_bandwidth`
pub async fn open(
    socket: &std::path::Path,
    serial: &str,
    low_bandwidth: bool,
) -> Result<(tokio::io::BufReader<tokio::net::unix::OwnedReadHalf>, tokio::net::unix::OwnedWriteHalf), OpenError> {
    match actl_daemon::protocol::open_screen_stream(socket, Some(serial), low_bandwidth).await {
        Ok(Ok(r)) => Ok(r),
        Ok(Err(message)) => Err(OpenError { refused: true, message }),
        Err(e) => Err(OpenError { refused: false, message: e.to_string() }),
    }
}

/// Passes the stream to `client` until either ends. The HTTP head is already sent
pub async fn serve(
    mut src: tokio::io::BufReader<tokio::net::unix::OwnedReadHalf>,
    mut daemon_w: tokio::net::unix::OwnedWriteHalf,
    acks: Arc<Acks>,
    client: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
) {
    let (ack_guard, mut acked) = acks.register();
    let mut flow = Flow::default();

    // messages from the daemon, read on their own so a slow page never stalls the daemon's side
    let (msg_tx, mut msgs) = mpsc::channel::<(u8, Vec<u8>)>(8);
    let reader = tokio::spawn(async move {
        loop {
            let mut head = [0u8; 5];
            if src.read_exact(&mut head).await.is_err() {
                return;
            }
            let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
            if len > MAX_MESSAGE {
                return;
            }
            let mut body = vec![0u8; len];
            if src.read_exact(&mut body).await.is_err() || msg_tx.send((head[0], body)).await.is_err() {
                return;
            }
        }
    });
    let _reader = AbortOnDrop(reader);

    let (out_tx, out_rx) = mpsc::channel(QUEUE);
    let _writer = AbortOnDrop(tokio::spawn(send_video(client, out_rx, STREAM_IDLE)));

    // dropping frames until a keyframe (the page fell behind, or its queue was full)
    let mut need_key = false;
    let mut asked: Option<Instant> = None;
    let mut held = Hold::default();
    loop {
        let wait_until = held.deadline().map(tokio::time::Instant::from_std);
        tokio::select! {
            _ = out_tx.closed() => return,
            m = msgs.recv() => {
                let Some((kind, body)) = m else { return };
                let now = Instant::now();
                match ScreenMsg::from_byte(kind) {
                    Some(ScreenMsg::Config) => {
                        let Some(m) = config_message(&body, &ack_guard.id) else { continue };
                        flow.sent(m.len(), now);
                        if out_tx.send(m).await.is_err() {
                            return;
                        }
                    }
                    // the video is in the screen's orientation already (see the module docs)
                    Some(ScreenMsg::Info) => {}
                    Some(k @ (ScreenMsg::Key | ScreenMsg::Delta)) => {
                        let key = k == ScreenMsg::Key;
                        // frames were dropped: only a key frame continues the picture
                        if need_key && !key {
                            if asked.is_none_or(|t| t.elapsed() >= ASK_EVERY) {
                                asked = Some(now);
                                if daemon_w.write_all(&[SCREEN_KEYFRAME]).await.is_err() {
                                    return;
                                }
                            }
                            continue;
                        }
                        let m = message(if key { 1 } else { 2 }, &body);
                        // the page is behind (or frames already wait): this one waits too, a while
                        if flow.behind(now) || !held.is_empty() {
                            held.push(m, key, now);
                            if held.expired(now) {
                                held.clear();
                                need_key = true;
                                if asked.is_none_or(|t| t.elapsed() >= ASK_EVERY) {
                                    asked = Some(now);
                                    if daemon_w.write_all(&[SCREEN_KEYFRAME]).await.is_err() {
                                        return;
                                    }
                                }
                            }
                            continue;
                        }
                        match send(&out_tx, &mut flow, m, now) {
                            Sent::Yes => {
                                if key {
                                    need_key = false;
                                }
                            }
                            Sent::Full => need_key = true,
                            Sent::Closed => return,
                        }
                    }
                    None => {}
                }
            }
            r = acked.changed() => {
                if r.is_err() {
                    return;
                }
                let bytes = *acked.borrow_and_update();
                flow.ack(bytes, Instant::now());
                // caught up while frames waited: they go now, in order
                if !held.is_empty() && !flow.behind(Instant::now()) {
                    for (m, key) in held.take() {
                        match send(&out_tx, &mut flow, m, Instant::now()) {
                            Sent::Yes => {
                                if key {
                                    need_key = false;
                                }
                            }
                            Sent::Full => {
                                need_key = true;
                                break;
                            }
                            Sent::Closed => return,
                        }
                    }
                }
                // caught up after dropping frames: a keyframe now rather than at the next request
                if need_key && !flow.behind(Instant::now()) && asked.is_none_or(|t| t.elapsed() >= ASK_EVERY) {
                    asked = Some(Instant::now());
                    if daemon_w.write_all(&[SCREEN_KEYFRAME]).await.is_err() {
                        return;
                    }
                }
            }
            // frames waited as long as they may and the page is still behind: drop them, a keyframe instead
            () = async { tokio::time::sleep_until(wait_until.unwrap_or_else(tokio::time::Instant::now)).await }, if wait_until.is_some() => {
                held.clear();
                need_key = true;
                if asked.is_none_or(|t| t.elapsed() >= ASK_EVERY) {
                    asked = Some(Instant::now());
                    if daemon_w.write_all(&[SCREEN_KEYFRAME]).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

/// The page's config message for the daemon's (`body`: `{ "codec": … }`): the codec string and this stream's id
fn config_message(body: &[u8], stream: &str) -> Option<Vec<u8>> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let codec = v["codec"].as_str().filter(|c| !c.is_empty())?;
    let out = serde_json::json!({ "codec": codec, "stream": stream });
    Some(message(ScreenMsg::Config as u8, out.to_string().as_bytes()))
}

enum Sent {
    Yes,
    Full,
    Closed,
}

fn send(out: &mpsc::Sender<Vec<u8>>, flow: &mut Flow, m: Vec<u8>, now: Instant) -> Sent {
    let len = m.len();
    match out.try_send(m) {
        Ok(()) => {
            flow.sent(len, now);
            Sent::Yes
        }
        Err(mpsc::error::TrySendError::Full(_)) => Sent::Full,
        Err(mpsc::error::TrySendError::Closed(_)) => Sent::Closed,
    }
}

/// Frames waiting for a page that is a little behind ([`HOLD`]): a key frame makes those before it needless
#[derive(Default)]
struct Hold {
    frames: Vec<(Vec<u8>, bool)>,
    bytes: usize,
    since: Option<Instant>,
}

impl Hold {
    fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    fn push(&mut self, m: Vec<u8>, key: bool, now: Instant) {
        if key {
            self.clear();
        }
        self.since.get_or_insert(now);
        self.bytes += m.len();
        self.frames.push((m, key));
    }

    fn clear(&mut self) {
        self.frames.clear();
        self.bytes = 0;
        self.since = None;
    }

    /// Waited too long, or too much waits
    fn expired(&self, now: Instant) -> bool {
        self.since.is_some_and(|t| now.saturating_duration_since(t) >= HOLD) || self.bytes > HOLD_BYTES
    }

    /// When the waiting frames are given up
    fn deadline(&self) -> Option<Instant> {
        self.since.map(|t| t + HOLD)
    }

    fn take(&mut self) -> Vec<(Vec<u8>, bool)> {
        let f = std::mem::take(&mut self.frames);
        self.clear();
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page gets the codec string and the stream's id, nothing else; a config without a codec isn't passed on
    #[test]
    fn the_config_names_the_codec_and_the_stream() {
        let m = config_message(br#"{"codec":"avc1.64002a","width":1080}"#, "s1").unwrap();
        assert_eq!(m[0], ScreenMsg::Config as u8);
        let v: serde_json::Value = serde_json::from_slice(&m[5..]).unwrap();
        assert_eq!(v, serde_json::json!({ "codec": "avc1.64002a", "stream": "s1" }));
        assert!(config_message(br#"{"codec":""}"#, "s1").is_none());
        assert!(config_message(b"not json", "s1").is_none());
    }

    /// Frames wait up to [`HOLD`] (or [`HOLD_BYTES`]); a key frame replaces whatever waited before it
    #[test]
    fn frames_wait_a_while_for_a_late_page() {
        let t0 = Instant::now();
        let mut h = Hold::default();
        assert!(h.deadline().is_none());
        h.push(vec![2; 100], false, t0);
        h.push(vec![2; 100], false, t0 + Duration::from_millis(40));
        assert!(!h.expired(t0 + Duration::from_millis(390)));
        assert!(h.expired(t0 + HOLD));
        assert_eq!(h.deadline(), Some(t0 + HOLD));
        h.push(vec![1; 50], true, t0 + Duration::from_millis(100));
        assert_eq!(h.frames.len(), 1, "the key frame alone");
        assert_eq!(h.deadline(), Some(t0 + Duration::from_millis(100) + HOLD), "and it waits from now");
        assert_eq!(h.take().len(), 1);
        assert!(h.is_empty() && h.bytes == 0);
        h.push(vec![2; HOLD_BYTES + 1], false, t0);
        assert!(h.expired(t0), "too much waiting");
    }
}
