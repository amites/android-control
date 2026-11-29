//! The control page's live picture, two ways:
//!
//! - `GET /video`: the phone's own H.264 (scrcpy-server encodes the screen on the phone), as the daemon hands it on
//!   ([`actl_daemon::protocol::Request::ScreenStream`]); passed to the page as it comes ([`device`]). Nothing is
//!   encoded or decoded here: the page decodes it with WebCodecs.
//! - `GET /stream`: MJPEG, when there is no H.264 (no scrcpy-server for this phone, a browser without WebCodecs). The
//!   daemon takes screenshots and sends them as `multipart/x-mixed-replace` ([`actl_daemon::protocol::Request::MjpegStream`],
//!   about 3 frames a second, identical frames not repeated); one such stream per phone is shared by all its pages
//!   ([`hub`]).
//!
//! The H.264 goes to the page as messages of one type byte, a 4-byte big-endian length and the payload:
//!
//! - `0` JSON: `codec` (the WebCodecs string, `avc1.PPCCLL`) and `stream` (the id for `POST /api/video/ack`). Before
//!   the first frame, and again when the phone's encoder restarts with another codec string (the phone turned)
//! - `1` a key frame, Annex-B, with its SPS and PPS in front; `2` any other frame, Annex-B. When the phone turns,
//!   scrcpy restarts the encoder and the next key frame brings an SPS with the new size: the page reconfigures its
//!   decoder and resizes the picture. The video is always in the screen's current orientation at its real aspect, so
//!   the page neither turns nor crops it
//!
//! Falling behind: buffers between here and the page (the kernel's, an SSH tunnel's window of a few MB) take in
//! frames far faster than a slow link delivers them, so how full the queue here is says nothing. The page therefore
//! reports how many bytes it has read (`POST /api/video/ack`, every 100 ms while frames arrive, [`Acks`]), and
//! [`Flow::behind`] says when it is behind: the oldest frame it hasn't confirmed is older than the usual round trip
//! plus [`SLACK`] and the link's usual variation, or more is on the way than the link delivers in that time. What is
//! done then is [`device`]'s (frames wait a little, then are dropped until a key frame, which is asked for).

pub mod device;
pub mod hub;
mod mjpeg;

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

/// Maximum time to wait for progress writing to the page
pub(super) const STREAM_IDLE: Duration = Duration::from_secs(8);
/// Messages waiting for the page; more means it is falling behind
const QUEUE: usize = 8;
/// How much later than usual the page may confirm a frame before frames are held back
const SLACK: Duration = Duration::from_millis(300);
/// On top of [`SLACK`], how much the round trip is seen to vary (its 90th percentile over [`BASE_WINDOW`] less its
/// shortest), at most this much. Over Wi-Fi each report is a new connection and TLS handshake, about three round
/// trips, and a round trip that is 2 ms at best was 30 to 80 ms at times: reports 400 ms late now and then, which
/// would make the picture skip to the next key frame again and again although the link kept up
const MAX_JITTER: Duration = Duration::from_millis(700);
/// The usual round trip is the shortest seen over this long
const BASE_WINDOW: Duration = Duration::from_secs(10);
/// The link's speed is the fastest delivery seen over this long
const RATE_WINDOW: Duration = Duration::from_secs(5);
/// No report for this long (one got lost, the page is gone or its timers are throttled): stop waiting for them
const REPORTS_STALE: Duration = Duration::from_secs(3);

/// Pages' reports of how much of each picture stream they have read, by stream id
#[derive(Default)]
pub struct Acks(std::sync::Mutex<std::collections::HashMap<String, watch::Sender<u64>>>);

impl Acks {
    /// The page read `bytes` of stream `id` so far. False for a stream that has ended
    pub fn report(&self, id: &str, bytes: u64) -> bool {
        let map = self.0.lock().unwrap_or_else(|p| p.into_inner());
        map.get(id).is_some_and(|tx| {
            tx.send_replace(bytes);
            true
        })
    }

    fn register(self: &Arc<Self>) -> (AckGuard, watch::Receiver<u64>) {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let (tx, rx) = watch::channel(0);
        self.0.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), tx);
        (AckGuard { acks: self.clone(), id }, rx)
    }
}

struct AckGuard {
    acks: Arc<Acks>,
    id: String,
}

impl Drop for AckGuard {
    fn drop(&mut self) {
        self.acks.0.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.id);
    }
}

/// What was sent to the page and what it confirmed
#[derive(Default)]
struct Flow {
    sent: u64,
    /// End offset and time of each message not confirmed yet
    in_flight: VecDeque<(u64, Instant)>,
    /// Bytes confirmed so far, and when the last report with more of them came
    acked: u64,
    last_report: Option<Instant>,
    /// When the last report of any kind came
    heard: Option<Instant>,
    /// Round trips measured over [`BASE_WINDOW`]
    trips: VecDeque<(Instant, Duration)>,
    /// Delivery rates (bytes per second between two reports) over [`RATE_WINDOW`]
    rates: VecDeque<(Instant, f64)>,
    /// The page reports at all
    reports: bool,
}

impl Flow {
    fn sent(&mut self, len: usize, now: Instant) {
        self.sent += len as u64;
        self.in_flight.push_back((self.sent, now));
    }

    fn ack(&mut self, bytes: u64, now: Instant) {
        // the page can't have read what wasn't sent; anything past it is a broken or hostile report
        let bytes = bytes.min(self.sent);
        self.reports = true;
        self.heard = Some(now);
        if bytes > self.acked {
            if let Some(t) = self.last_report {
                let dt = now.saturating_duration_since(t).as_secs_f64();
                if dt > 0.01 {
                    self.rates.push_back((now, (bytes - self.acked) as f64 / dt));
                }
            }
            self.acked = bytes;
            self.last_report = Some(now);
        }
        while self.rates.front().is_some_and(|(t, _)| now.saturating_duration_since(*t) > RATE_WINDOW) {
            self.rates.pop_front();
        }
        let mut last = None;
        while let Some(&(end, at)) = self.in_flight.front()
            && end <= bytes
        {
            last = Some(at);
            self.in_flight.pop_front();
        }
        if let Some(at) = last {
            self.trips.push_back((now, now.saturating_duration_since(at)));
        }
        while self.trips.front().is_some_and(|(t, _)| now.saturating_duration_since(*t) > BASE_WINDOW) {
            self.trips.pop_front();
        }
    }

    /// How late a confirmation may be: the usual round trip (the shortest seen) plus [`SLACK`], plus how much the
    /// round trip varies on this link (up to [`MAX_JITTER`])
    fn allowance(&self) -> Duration {
        let mut d: Vec<Duration> = self.trips.iter().map(|(_, d)| *d).collect();
        d.sort();
        let Some(&min) = d.first() else { return SLACK };
        let p90 = d[(d.len() * 9 / 10).min(d.len() - 1)];
        min + SLACK + p90.saturating_sub(min).min(MAX_JITTER)
    }

    /// The page is behind: its oldest unconfirmed message is older than a usual round trip plus [`SLACK`], or more
    /// is on the way than the link delivers in that time (without this, the pictures arriving in the first [`SLACK`]
    /// after catching up would all go out at once). The rate is what was delivered, which on a fast link is only
    /// what was sent; with the round trip in the allowance the normal amount on the way (rate × round trip) stays
    /// under it, so the limit doesn't feed on itself. Nothing on the way is never behind: one frame always goes
    fn behind(&self, now: Instant) -> bool {
        let Some((_, oldest)) = self.in_flight.front() else { return false };
        if !self.reports || self.heard.is_some_and(|t| now.saturating_duration_since(t) > REPORTS_STALE) {
            return false;
        }
        let allowed = self.allowance();
        if now.saturating_duration_since(*oldest) > allowed {
            return true;
        }
        let rate = self.rates.iter().map(|(_, r)| *r).fold(0.0, f64::max);
        rate > 0.0 && self.sent.saturating_sub(self.acked) as f64 > rate * allowed.as_secs_f64()
    }
}

fn message(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(5 + payload.len());
    m.push(kind);
    m.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    m.extend_from_slice(payload);
    m
}

/// The MJPEG picture (`GET /stream`, when there is no H.264): the phone's frames (the hub drops repeated ones), and
/// only the newest frame when the page reads slower than they come, so a slow link skips frames instead of falling
/// behind more and more. Each frame
/// is followed right away by the next boundary and the next part's headers: Chrome shows a part only once it has
/// those (seen on Chrome 14x), and on a still screen no next frame would come. So the parts carry no
/// `Content-Length` (the next one isn't known yet); browsers cut at the boundary anyway. The HTTP response head is
/// the server's (`multipart/x-mixed-replace; boundary=actl`)
pub async fn serve_mjpeg(src: hub::Subscription, client: impl AsyncRead + AsyncWrite + Unpin, idle: Duration) {
    let rx = src.frames.clone();
    let _src = src;
    let (rd, wr) = tokio::io::split(client);
    tokio::select! {
        _ = client_disconnected(rd) => {}
        _ = write_mjpeg(wr, rx, idle) => {}
    }
}

async fn write_mjpeg(
    mut client: impl AsyncWrite + Unpin,
    mut rx: watch::Receiver<Option<Arc<Vec<u8>>>>,
    idle: Duration,
) {
    const NEXT: &[u8] = b"\r\n--actl\r\nContent-Type: image/jpeg\r\n\r\n";
    // the first part's boundary and headers, without the line break that ends a part (the response head is the
    // server's: `multipart/x-mixed-replace; boundary=actl`)
    if !write_with_progress(&mut client, &NEXT[2..], idle).await {
        return;
    }
    while rx.changed().await.is_ok() {
        let Some(j) = rx.borrow_and_update().clone() else { continue };
        let mut part = Vec::with_capacity(j.len() + NEXT.len());
        part.extend_from_slice(&j);
        part.extend_from_slice(NEXT);
        if !write_with_progress(&mut client, &part, idle).await {
            return;
        }
    }
}

// A still picture may never need another write. Watch the request socket for EOF as well.
async fn client_disconnected(mut reader: impl AsyncRead + Unpin) {
    let mut buf = [0; 256];
    while matches!(reader.read(&mut buf).await, Ok(n) if n > 0) {}
}

// A large frame can take time over a tunnel. Apply the idle limit between successful writes.
async fn write_with_progress(writer: &mut (impl AsyncWrite + Unpin), mut data: &[u8], idle: Duration) -> bool {
    while !data.is_empty() {
        match tokio::time::timeout(idle, writer.write(data)).await {
            Ok(Ok(n)) if n > 0 => data = &data[n..],
            _ => return false,
        }
    }
    // over TLS the last record may still be buffered: each message (a frame) goes out now
    matches!(tokio::time::timeout(idle, writer.flush()).await, Ok(Ok(())))
}

async fn send_video(
    client: impl AsyncRead + AsyncWrite + Unpin,
    mut messages: mpsc::Receiver<Vec<u8>>,
    idle: Duration,
) {
    let (rd, mut wr) = tokio::io::split(client);
    tokio::select! {
        _ = client_disconnected(rd) => {}
        _ = async {
            while let Some(msg) = messages.recv().await {
                if !write_with_progress(&mut wr, &msg, idle).await {
                    return;
                }
            }
        } => {}
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn leaving_a_still_mjpeg_picture_releases_the_source() {
        let (mut phone, src) = tokio::io::duplex(512);
        let (client, mut browser) = tokio::io::duplex(512);
        let hub = hub::MjpegHub::default();
        let sub = hub.subscribe("A", || async { Ok(src) }).await.unwrap();
        let relay = tokio::spawn(serve_mjpeg(sub, client, Duration::from_secs(30)));
        phone
            .write_all(b"HTTP/1.1 200 OK\r\n\r\n--BoundaryString\r\nContent-Length: 4\r\n\r\n\xff\xd8\xff\xd9\r\n")
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(2), async {
            let mut frame = Vec::new();
            tokio::io::AsyncBufReadExt::read_until(&mut tokio::io::BufReader::new(&mut browser), 0xd9, &mut frame)
                .await
                .unwrap();
            assert!(frame.ends_with(b"\xff\xd8\xff\xd9"));
            drop(browser);
            relay.await.unwrap();
            assert_eq!(phone.read(&mut [0]).await.unwrap(), 0);
        })
        .await
        .expect("closing the page releases the source without waiting for another picture");
    }

    #[tokio::test]
    async fn video_writer_closes_its_queue_if_output_stops_making_progress() {
        let (client, mut browser) = tokio::io::duplex(2);
        let (tx, rx) = mpsc::channel(1);
        let writer = tokio::spawn(send_video(client, rx, Duration::from_millis(40)));
        tx.send(vec![1, 2, 3, 4, 5]).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            assert_eq!(browser.read_u8().await.unwrap(), 1);
            tx.closed().await;
            writer.await.unwrap();
        })
        .await
        .expect("the sender is told when its writer gives up");
    }

    /// A report of more than was sent (a broken or hostile page) counts as all of it, instead of wrapping the
    /// bytes on the way around (a panic in a debug build, a frozen picture in a release one)
    #[test]
    fn a_report_beyond_what_was_sent_is_taken_as_all_of_it() {
        let t0 = Instant::now();
        let mut f = Flow::default();
        f.sent(100, t0);
        f.ack(u64::MAX, t0 + Duration::from_millis(10));
        assert_eq!(f.acked, 100);
        f.sent(100, t0 + Duration::from_millis(20));
        assert!(!f.behind(t0 + Duration::from_millis(30)));
    }

    /// A page that confirms in time is never behind; one whose confirmations stop coming is, once the oldest
    /// unconfirmed message is older than the usual round trip plus the slack
    #[test]
    fn behind_means_late_beyond_the_usual_round_trip() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut f = Flow::default();
        f.sent(100, ms(0));
        assert!(!f.behind(ms(5000)), "no reports yet: an older page, never throttled");
        f.ack(100, ms(50));
        f.sent(100, ms(100));
        f.sent(100, ms(140));
        f.ack(300, ms(190));
        assert!(!f.behind(ms(1000)), "everything confirmed");
        f.sent(100, ms(1000));
        assert!(!f.behind(ms(1340)), "within 50 ms round trip + 300 ms");
        assert!(f.behind(ms(1360)));
        f.ack(400, ms(1400));
        assert!(!f.behind(ms(1400)));
        // reports stop coming (one got lost): no waiting for them forever. That one took 400 ms, so this link's round
        // trip varies by 350 ms, on top of the 50 + 300
        f.sent(100, ms(1500));
        assert!(!f.behind(ms(2150)));
        assert!(f.behind(ms(2250)));
        assert!(!f.behind(ms(4500)), "nothing heard for over 3 s");
    }

    /// Over Wi-Fi the reports come 100 ms after the frames as a rule and now and then 450 ms: such a late one isn't
    /// falling behind. One that stops coming still is, a little later (at most [`MAX_JITTER`] later)
    #[test]
    fn a_link_that_varies_gets_its_variation_on_top() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut f = Flow::default();
        // 50 frames, each confirmed 100 ms later, every 10th 450 ms later
        let mut t = 0;
        for i in 0..50u64 {
            f.sent(1000, ms(t));
            f.ack((i + 1) * 1000, ms(t + if i % 10 == 9 { 450 } else { 100 }));
            t += 500;
        }
        f.sent(1000, ms(t));
        assert!(!f.behind(ms(t + 450)), "as late as this link's slow reports");
        assert!(f.behind(ms(t + 800)), "later than that: behind");
        // a link that varied wildly: the allowance stops growing
        let mut g = Flow::default();
        for i in 0..20u64 {
            g.sent(1000, ms(i * 3000));
            g.ack((i + 1) * 1000, ms(i * 3000 + if i % 2 == 0 { 50 } else { 2500 }));
        }
        assert_eq!(g.allowance(), Duration::from_millis(50) + SLACK + MAX_JITTER);
    }

    /// On a link that delivers 20 KB/s, a second 20 KB frame waits for the first: 300 ms of that link is 6 KB. On a
    /// link with a 200 ms round trip that keeps up, frames keep flowing
    #[test]
    fn no_more_on_the_way_than_the_link_carries_in_the_slack() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut f = Flow::default();
        f.sent(20_000, ms(0));
        f.ack(2_000, ms(100));
        f.ack(4_000, ms(200));
        assert!(f.behind(ms(250)), "16 KB still on the way, the link does 20 KB/s");
        f.ack(20_000, ms(1000));
        assert!(!f.behind(ms(1000)), "all delivered: the next frame goes");
        // 20 KB every 40 ms (500 KB/s) over a 200 ms round trip, reported every 100 ms as the page does: about
        // 120 KB is always on the way, and that is no reason to wait
        let mut g = Flow::default();
        for i in 0..100u64 {
            let t = i * 40;
            if t >= 200 && t % 100 == 0 {
                // what was sent up to 200 ms ago has arrived
                g.ack(((t - 200) / 40 + 1) * 20_000, ms(t));
            }
            assert!(!g.behind(ms(t)), "at {t} ms");
            g.sent(20_000, ms(t));
        }
    }

    #[test]
    fn messages_have_type_and_length() {
        assert_eq!(message(2, b"abc"), [2, 0, 0, 0, 3, b'a', b'b', b'c']);
    }

    #[tokio::test]
    async fn reports_reach_their_stream_only() {
        let acks = Arc::new(Acks::default());
        let (g, mut rx) = acks.register();
        assert!(acks.report(&g.id, 42));
        rx.changed().await.unwrap();
        assert_eq!(*rx.borrow(), 42);
        assert!(!acks.report("other", 1));
        let id = g.id.clone();
        drop(g);
        assert!(!acks.report(&id, 43), "gone with the stream");
    }
}
