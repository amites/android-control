//! scrcpy-server: live H.264 video of the screen, and low-latency control (touch, keys, Unicode text through the
//! clipboard, clipboard access) without `input`'s JVM start per action.
//!
//! The server jar is pushed to `/data/local/tmp` and run with `app_process` over an adb shell stream; nothing is
//! installed. It runs with `tunnel_forward=true`, so it listens on the abstract socket `scrcpy_<scid>` and this side
//! connects through adb's `localabstract:` service (no `adb forward`, no host port). The protocol is scrcpy's
//! internal one and changes between versions, so it is pinned to [`SCRCPY_VERSION`] (the server refuses any other
//! client version). Read from the v5.0.1 sources (`doc/develop.md`, `DesktopConnection`, `Streamer`,
//! `ControlMessageReader`, `DeviceMessageWriter`, `app/src/control_msg.c`, `app/src/demuxer.c`):
//!
//! - sockets, in order: video (if enabled), then control. The first one carries a dummy byte (forward tunnel) and
//!   the device meta: the device name in 64 bytes, NUL-padded
//! - video: the codec id (`u32` BE, `"h264"`), then 12-byte headers. MSB set: a session packet
//!   (`flags u32, width u32, height u32`, sent on every capture start: rotation, `RESET_VIDEO`). MSB clear: a media
//!   packet, `pts_and_flags u64` (bit 62 config, bit 61 key frame) and `size u32`, then `size` bytes of Annex-B
//! - control (client to device): one type byte, big-endian fields (see the `encode_*` functions)
//! - device messages (device to client): `0` clipboard (`u32` length + UTF-8), `1` clipboard ack (`u64` sequence),
//!   `2` UHID output (`u16` id, `u16` size, data)

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio::task::JoinHandle;

use crate::{Device, DeviceError, LABEL, QUERY, Result, limit};

/// The scrcpy release whose server this crate speaks to (the protocol has no compatibility between versions)
pub const SCRCPY_VERSION: &str = "5.0.1";
/// SHA-256 of `scrcpy-server-v5.0.1`, from the release's `SHA256SUMS.txt`
pub const SCRCPY_SERVER_SHA256: &str = "764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536";
/// Where the official release puts the server
pub const SCRCPY_SERVER_URL: &str =
    "https://github.com/Genymobile/scrcpy/releases/download/v5.0.1/scrcpy-server-v5.0.1";
/// Where scrcpy-server comes from ([`ServerSource`]): unset, only a jar fetched before; `auto`, the pinned release is
/// fetched when it isn't there yet; a path, that jar (as is, not verified); `off`, never used
pub const SERVER_ENV: &str = "ACTL_SCRCPY_SERVER";
/// [`SERVER_ENV`] set to this word: scrcpy-server is declined and never fetched (nor used when already fetched)
pub const SERVER_OFF: &str = "off";
/// [`SERVER_ENV`] set to this word: the pinned release may be downloaded (the user agreed to it)
pub const SERVER_AUTO: &str = "auto";

/// The video bitrate cap normally used (bit/s)
pub const FULL_BITRATE: u32 = 6_000_000;
/// The viewer's low-bandwidth mode
pub const LOW_BANDWIDTH_BITRATE: u32 = 2_000_000;

const SERVER_CLASS: &str = "com.genymobile.scrcpy.Server";
/// The release jar is about 720 KB: anything far bigger is not it
const MAX_JAR: usize = 8 * 1024 * 1024;
const DOWNLOAD: Duration = Duration::from_secs(120);

/// The server needs a moment to start its JVM and listen: scrcpy's own client tries for 10 s (100 × 100 ms)
const CONNECT: Duration = Duration::from_secs(10);
const CONNECT_RETRY: Duration = Duration::from_millis(100);
/// The first capture (encoder start) before the first session packet
const FIRST_SESSION: Duration = Duration::from_secs(10);
/// Waits for the device's answer to a clipboard request
const CLIPBOARD_WAIT: Duration = Duration::from_secs(3);
/// How long a tap's finger stays down: long enough for every app to see a press, far from a long press (400 ms+)
const TAP_HOLD: Duration = Duration::from_millis(50);
/// Interval between the interpolated moves of a drag
const MOVE_EVERY: f64 = 0.010;
/// Key frame requests at most this often: each restarts the encoder (a new session packet, config, key frame)
const KEYFRAME_EVERY: Duration = Duration::from_millis(500);
/// About a second and a half of frames: a subscriber further behind gets `Lagged` and waits for a key frame
const FEED_CAPACITY: usize = 90;
/// Lines of the server's own output kept for error messages
const OUTPUT_LINES: usize = 20;

const DEVICE_NAME_LEN: usize = 64;
const CODEC_H264: u32 = 0x6832_3634;

// control message types (`ControlMessage.TYPE_*`)
const TYPE_INJECT_KEYCODE: u8 = 0;
const TYPE_INJECT_TEXT: u8 = 1;
const TYPE_INJECT_TOUCH_EVENT: u8 = 2;
const TYPE_GET_CLIPBOARD: u8 = 8;
const TYPE_SET_CLIPBOARD: u8 = 9;
const TYPE_RESET_VIDEO: u8 = 17;
// device message types (`DeviceMessage.TYPE_*`)
const DEVICE_CLIPBOARD: u8 = 0;
const DEVICE_ACK_CLIPBOARD: u8 = 1;
const DEVICE_UHID_OUTPUT: u8 = 2;

/// `SC_CONTROL_MSG_INJECT_TEXT_MAX_LENGTH`: longer text is cut by the client, so it is sent in pieces
const INJECT_TEXT_MAX: usize = 300;
/// `SC_CONTROL_MSG_CLIPBOARD_TEXT_MAX_LENGTH`: 256 KiB minus type, sequence, paste flag and length
const CLIPBOARD_TEXT_MAX: usize = (1 << 18) - 14;
/// Largest device message accepted (`DeviceMessageWriter.MESSAGE_MAX_SIZE`)
const DEVICE_MESSAGE_MAX: usize = 1 << 18;
/// `SC_POINTER_ID_GENERIC_FINGER`: a finger, not the mouse (so no hover, no buttons)
const POINTER_ID_FINGER: u64 = -2i64 as u64;

const PACKET_FLAG_SESSION: u64 = 1 << 63;
const PACKET_FLAG_CONFIG: u64 = 1 << 62;
const PACKET_FLAG_KEY_FRAME: u64 = 1 << 61;
const PACKET_PTS_MASK: u64 = PACKET_FLAG_KEY_FRAME - 1;

// `KeyEvent.ACTION_*`
const KEY_DOWN: u8 = 0;
const KEY_UP: u8 = 1;

/// What the server is started with
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrcpyOptions {
    /// Stream the screen; without it only the control socket is opened
    pub video: bool,
    /// Longest video side in pixels, 0 = the display's own size
    pub max_size: u32,
    /// Video bitrate cap, bit/s
    pub bit_rate: u32,
    /// 0 = as fast as the screen changes
    pub max_fps: u32,
}

impl Default for ScrcpyOptions {
    fn default() -> Self {
        Self { video: true, max_size: 0, bit_rate: FULL_BITRATE, max_fps: 0 }
    }
}

/// One video frame: Annex-B. A key frame starts with the SPS/PPS it needs (the encoder sends them once per capture
/// session, as a config packet), so any key frame decodes on its own
#[derive(Debug, Clone)]
pub struct ScreenFrame {
    pub key: bool,
    /// The first frame of a new codec configuration (start, rotation, a key frame request): a decoder must be
    /// configured again from this frame's SPS (size and profile may have changed)
    pub config: bool,
    pub data: Arc<Vec<u8>>,
}

/// The session's video: subscribe to get every frame from then on. Cheap to clone. Holds only a weak sender, so
/// subscribers see `Closed` (and [`Self::subscribe`] `None`) once the stream stops, even while someone keeps a feed
#[derive(Clone)]
pub struct ScreenFeed {
    frames: broadcast::WeakSender<ScreenFrame>,
    keyframe: mpsc::UnboundedSender<()>,
    size: Arc<AtomicU64>,
}

impl std::fmt::Debug for ScreenFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenFeed").field("size", &self.size()).finish()
    }
}

impl ScreenFeed {
    /// `None`: the stream has stopped
    pub fn subscribe(&self) -> Option<broadcast::Receiver<ScreenFrame>> {
        self.frames.upgrade().map(|f| f.subscribe())
    }

    /// Asks for a key frame soon (a new subscriber, or one that lagged). Requests closer than
    /// `KEYFRAME_EVERY` are merged
    pub fn request_keyframe(&self) {
        let _ = self.keyframe.send(());
    }

    /// The video's size in pixels now (it follows rotation; the server sends it with every capture session)
    pub fn size(&self) -> (u32, u32) {
        unpack(self.size.load(Ordering::Relaxed))
    }
}

fn pack((w, h): (u32, u32)) -> u64 {
    (u64::from(w) << 32) | u64::from(h)
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchAction {
    Down,
    Move,
    Up,
}

impl TouchAction {
    /// `MotionEvent.ACTION_*`
    fn code(self) -> u8 {
        match self {
            Self::Down => 0,
            Self::Up => 1,
            Self::Move => 2,
        }
    }
}

// ---- wire format ----

/// `INJECT_TOUCH_EVENT`: type, action `u8`, pointer id `u64`, position (`x i32, y i32, width u16, height u16`),
/// pressure `u16` fixed point (1.0 = 0xffff), action button `u32`, buttons `u32`. 32 bytes
#[allow(clippy::too_many_arguments)]
pub(crate) fn encode_touch(
    action: u8,
    pointer_id: u64,
    x: i32,
    y: i32,
    width: u16,
    height: u16,
    pressure: f32,
    action_button: u32,
    buttons: u32,
) -> [u8; 32] {
    let mut b = [0u8; 32];
    b[0] = TYPE_INJECT_TOUCH_EVENT;
    b[1] = action;
    b[2..10].copy_from_slice(&pointer_id.to_be_bytes());
    b[10..14].copy_from_slice(&x.to_be_bytes());
    b[14..18].copy_from_slice(&y.to_be_bytes());
    b[18..20].copy_from_slice(&width.to_be_bytes());
    b[20..22].copy_from_slice(&height.to_be_bytes());
    b[22..24].copy_from_slice(&u16_fixed(pressure).to_be_bytes());
    b[24..28].copy_from_slice(&action_button.to_be_bytes());
    b[28..32].copy_from_slice(&buttons.to_be_bytes());
    b
}

/// `sc_float_to_u16fp`: [0, 1] to 16-bit fixed point, 1.0 saturating to 0xffff
fn u16_fixed(f: f32) -> u16 {
    let u = (f.clamp(0.0, 1.0) * 65536.0) as u32;
    u.min(0xffff) as u16
}

/// `INJECT_KEYCODE`: type, action `u8`, keycode `u32`, repeat `u32`, meta state `u32`. 14 bytes
pub(crate) fn encode_keycode(action: u8, keycode: u32, repeat: u32, meta: u32) -> [u8; 14] {
    let mut b = [0u8; 14];
    b[0] = TYPE_INJECT_KEYCODE;
    b[1] = action;
    b[2..6].copy_from_slice(&keycode.to_be_bytes());
    b[6..10].copy_from_slice(&repeat.to_be_bytes());
    b[10..14].copy_from_slice(&meta.to_be_bytes());
    b
}

/// A `u32` BE length and the UTF-8 bytes
fn push_string(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

/// `INJECT_TEXT`: type, then the text (`u32` length, UTF-8, at most [`INJECT_TEXT_MAX`] bytes)
pub(crate) fn encode_text(text: &str) -> Vec<u8> {
    let mut b = vec![TYPE_INJECT_TEXT];
    push_string(&mut b, text);
    b
}

/// `SET_CLIPBOARD`: type, sequence `u64` (0 = no ack wanted), paste `u8`, text
pub(crate) fn encode_set_clipboard(sequence: u64, paste: bool, text: &str) -> Vec<u8> {
    let mut b = vec![TYPE_SET_CLIPBOARD];
    b.extend_from_slice(&sequence.to_be_bytes());
    b.push(u8::from(paste));
    push_string(&mut b, text);
    b
}

/// `GET_CLIPBOARD` with copy key none: just read it, don't press COPY first
pub(crate) fn encode_get_clipboard() -> [u8; 2] {
    [TYPE_GET_CLIPBOARD, 0]
}

/// `text` in pieces of at most `max` bytes, cut at character boundaries
pub(crate) fn utf8_chunks(text: &str, max: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = rest.len().min(max);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        out.push(&rest[..end]);
        rest = &rest[end..];
    }
    out
}

/// A message from the device on the control socket
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeviceMessage {
    Clipboard(String),
    AckClipboard(u64),
    UhidOutput,
}

pub(crate) async fn read_device_message<R: AsyncRead + Unpin>(r: &mut R) -> Result<DeviceMessage> {
    match r.read_u8().await? {
        DEVICE_CLIPBOARD => {
            let len = r.read_u32().await? as usize;
            if len > DEVICE_MESSAGE_MAX {
                return Err(DeviceError::Scrcpy(format!("clipboard message of {len} bytes")));
            }
            let mut buf = vec![0u8; len];
            r.read_exact(&mut buf).await?;
            Ok(DeviceMessage::Clipboard(String::from_utf8_lossy(&buf).into_owned()))
        }
        DEVICE_ACK_CLIPBOARD => Ok(DeviceMessage::AckClipboard(r.read_u64().await?)),
        DEVICE_UHID_OUTPUT => {
            let _id = r.read_u16().await?;
            let size = r.read_u16().await?;
            let mut buf = vec![0u8; usize::from(size)];
            r.read_exact(&mut buf).await?;
            Ok(DeviceMessage::UhidOutput)
        }
        // the protocol can't be resynchronised after an unknown type: its length is unknown
        t => Err(DeviceError::Scrcpy(format!("unknown device message type {t}"))),
    }
}

/// One packet on the video socket
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VideoPacket {
    Session { width: u32, height: u32 },
    Media { config: bool, key: bool, pts: u64, data: Vec<u8> },
}

/// Largest video packet accepted: a key frame at 4K with a high bitrate stays far below
const MAX_PACKET: usize = 32 * 1024 * 1024;

pub(crate) async fn read_video_packet<R: AsyncRead + Unpin>(r: &mut R) -> Result<VideoPacket> {
    let mut h = [0u8; 12];
    r.read_exact(&mut h).await?;
    let first = u64::from_be_bytes(h[..8].try_into().expect("8 bytes"));
    let size_or_height = u32::from_be_bytes(h[8..].try_into().expect("4 bytes"));
    if first & PACKET_FLAG_SESSION != 0 {
        return Ok(VideoPacket::Session {
            width: u32::from_be_bytes(h[4..8].try_into().expect("4 bytes")),
            height: size_or_height,
        });
    }
    let len = size_or_height as usize;
    if len > MAX_PACKET {
        return Err(DeviceError::Scrcpy(format!("video packet of {len} bytes")));
    }
    let mut data = vec![0u8; len];
    r.read_exact(&mut data).await?;
    Ok(VideoPacket::Media {
        config: first & PACKET_FLAG_CONFIG != 0,
        key: first & PACKET_FLAG_KEY_FRAME != 0,
        pts: first & PACKET_PTS_MASK,
        data,
    })
}

/// Turns media packets into frames: keeps the last config packet (SPS/PPS) and puts it in front of every key frame
#[derive(Default)]
pub(crate) struct Assembler {
    config: Vec<u8>,
    /// A config packet arrived and no key frame has carried it yet
    fresh: bool,
}

impl Assembler {
    /// A new capture session: the next config packet replaces the old one
    pub(crate) fn session(&mut self) {
        self.fresh = true;
    }

    pub(crate) fn push(&mut self, config: bool, key: bool, data: Vec<u8>) -> Option<ScreenFrame> {
        if config {
            self.config = data;
            self.fresh = true;
            return None;
        }
        if !key {
            return Some(ScreenFrame { key: false, config: false, data: Arc::new(data) });
        }
        // the encoder may already repeat SPS/PPS in the key frame: then it isn't prepended a second time
        let carries_sps = nal_units(&data).iter().any(|n| h264_nal_type(n) == Some(H264_SPS));
        let data = if carries_sps || self.config.is_empty() {
            data
        } else {
            let mut d = Vec::with_capacity(self.config.len() + data.len());
            d.extend_from_slice(&self.config);
            d.extend_from_slice(&data);
            d
        };
        let config = std::mem::take(&mut self.fresh);
        Some(ScreenFrame { key: true, config, data: Arc::new(data) })
    }
}

// ---- H.264 ----

const H264_SPS: u8 = 7;

/// The NAL units of Annex-B data, each with its start code
pub(crate) fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(if i > 0 && data[i - 1] == 0 { i - 1 } else { i });
            i += 3;
        } else {
            i += 1;
        }
    }
    starts.iter().enumerate().map(|(k, &s)| &data[s..starts.get(k + 1).copied().unwrap_or(data.len())]).collect()
}

/// The NAL payload after the start code
fn nal_body(nal: &[u8]) -> Option<&[u8]> {
    nal.strip_prefix(&[0, 0, 0, 1]).or_else(|| nal.strip_prefix(&[0, 0, 1]))
}

/// H.264: the low 5 bits of the NAL header
fn h264_nal_type(nal: &[u8]) -> Option<u8> {
    nal_body(nal)?.first().map(|b| b & 0x1f)
}

/// The WebCodecs codec string of an H.264 stream (`avc1.PPCCLL`: profile_idc, constraint flags, level_idc) from
/// the SPS in an Annex-B key frame
pub fn h264_codec(frame: &[u8]) -> Option<String> {
    let sps = nal_units(frame).into_iter().find(|n| h264_nal_type(n) == Some(H264_SPS))?;
    let body = nal_body(sps)?;
    // emulation prevention bytes (00 00 03) removed; the three bytes after the header are what's needed
    let mut raw = Vec::with_capacity(3);
    let mut zeros = 0;
    for &b in body.get(1..)? {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        raw.push(b);
        if raw.len() == 3 {
            break;
        }
    }
    let [profile, constraints, level] = raw[..] else { return None };
    Some(format!("avc1.{profile:02X}{constraints:02X}{level:02X}"))
}

// ---- the server jar ----

fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// The file name of the release asset
fn jar_name() -> String {
    format!("scrcpy-server-v{SCRCPY_VERSION}")
}

/// Where scrcpy-server may come from, as [`SERVER_ENV`] says. Nothing is ever downloaded unless it says
/// [`ServerSource::Fetch`]: the user's own choice (the setup guide's scrcpy-server step writes it)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerSource {
    /// Unset: a jar of [`SCRCPY_VERSION`] fetched earlier, if it is in the scrcpy directory with the pinned SHA-256;
    /// never downloaded
    Cached,
    /// `auto`: as [`Self::Cached`], else the pinned release is downloaded, verified and kept
    Fetch,
    /// A path: that jar, as it is (not verified)
    Path(PathBuf),
    /// `off`: never used, not even a jar fetched earlier
    Off,
}

impl ServerSource {
    /// From [`SERVER_ENV`] in this process's environment
    pub fn from_env() -> Self {
        Self::parse(std::env::var_os(SERVER_ENV).as_deref().map(|v| v.to_string_lossy()).as_deref())
    }

    /// From a value of [`SERVER_ENV`] (`None` or blank: unset). The words are matched in any case, blanks around them
    /// ignored
    pub fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim).filter(|v| !v.is_empty()) {
            None => Self::Cached,
            Some(v) if v.eq_ignore_ascii_case(SERVER_OFF) => Self::Off,
            Some(v) if v.eq_ignore_ascii_case(SERVER_AUTO) => Self::Fetch,
            Some(v) => Self::Path(PathBuf::from(v)),
        }
    }
}

/// A scrcpy-server jar to push, and whether its bytes must match the pinned SHA-256 when they are pushed. A jar from
/// the cache or a download ([`ServerSource::Cached`], [`ServerSource::Fetch`]) is pinned: it was verified when it was
/// found, and the bytes read for the push are verified again ([`push_server`]), so a file swapped in the data
/// directory afterwards never runs on the phone. A jar the user named ([`ServerSource::Path`]) is theirs, used as it is
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JarFile {
    path: PathBuf,
    /// The SHA-256 (hex) the bytes must have; `None` for the user's own jar
    pin: Option<String>,
}

impl JarFile {
    /// The user's own jar, used as it is (not verified)
    pub fn unverified(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), pin: None }
    }

    /// A jar whose bytes must have the SHA-256 `sha256` (hex) whenever they are read to be pushed
    pub(crate) fn pinned(path: impl Into<PathBuf>, sha256: &str) -> Self {
        Self { path: path.into(), pin: Some(sha256.to_owned()) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether its bytes are checked against the pinned SHA-256 before each push
    pub fn is_pinned(&self) -> bool {
        self.pin.is_some()
    }

    /// The jar's bytes, read once: what is checked is what is pushed. A pinned jar whose bytes don't match is refused
    pub(crate) async fn read(&self) -> Result<Vec<u8>> {
        use tokio::io::AsyncReadExt;
        let file = tokio::fs::File::open(&self.path).await?;
        // as with a download: a jar is well under this, and nothing larger is read into memory
        let mut data = Vec::new();
        file.take(MAX_JAR as u64 + 1).read_to_end(&mut data).await?;
        if data.len() > MAX_JAR {
            return Err(DeviceError::Refused(actl_l10n::trf!(
                "{} 大于 {MAX_JAR} 字节,不像 scrcpy-server,没有推送到手机",
                "{} is larger than {MAX_JAR} bytes, which no scrcpy-server is, so it wasn't pushed to the phone",
                self.path.display()
            )));
        }
        if let Some(pin) = &self.pin {
            let got = sha256_hex(&data);
            if got != *pin {
                return Err(DeviceError::Refused(actl_l10n::trf!(
                    "{} 的 SHA-256 是 {got},不是固定版本的 {pin}:文件在校验之后被换过,没有推送到手机(删掉它,让守护进程重新准备)",
                    "{} has the SHA-256 {got}, not the pinned {pin}: the file changed after it was verified, so it wasn't pushed to the phone (delete it and let the daemon prepare it again)",
                    self.path.display()
                )));
            }
        }
        Ok(data)
    }
}

/// What [`ensure_scrcpy_server`] found
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerJar {
    /// The jar to use
    Ready(JarFile),
    /// Unset, and no jar fetched earlier: downloading needs `ACTL_SCRCPY_SERVER=auto` (or a path)
    NotAllowed,
    /// `ACTL_SCRCPY_SERVER=off`
    Off,
}

/// The scrcpy-server jar of [`SCRCPY_VERSION`] as `source` allows: see [`ServerSource`]. A download goes to `dir`,
/// is verified, and only then takes the jar's name (a partial or wrong download never does). The network is used for
/// [`ServerSource::Fetch`] alone, and only when the verified jar isn't there yet
pub async fn ensure_scrcpy_server(dir: &Path, source: &ServerSource) -> Result<ServerJar> {
    ensure_with(dir, source, SCRCPY_SERVER_URL, SCRCPY_SERVER_SHA256).await
}

/// The verified jar already in `dir`, if there is one. Never uses the network
pub async fn cached_scrcpy_server(dir: &Path) -> Option<JarFile> {
    cached(dir, SCRCPY_SERVER_SHA256).await
}

pub(crate) async fn ensure_with(dir: &Path, source: &ServerSource, url: &str, sha256: &str) -> Result<ServerJar> {
    Ok(match source {
        ServerSource::Off => ServerJar::Off,
        ServerSource::Path(p) => ServerJar::Ready(JarFile::unverified(p.clone())),
        ServerSource::Cached => cached(dir, sha256).await.map_or(ServerJar::NotAllowed, ServerJar::Ready),
        ServerSource::Fetch => ServerJar::Ready(JarFile::pinned(ensure_from(dir, url, sha256).await?, sha256)),
    })
}

async fn cached(dir: &Path, sha256: &str) -> Option<JarFile> {
    let dest = dir.join(jar_name());
    let data = tokio::fs::read(&dest).await.ok()?;
    (sha256_hex(&data) == sha256).then(|| JarFile::pinned(dest, sha256))
}

/// Whether a [`SERVER_ENV`] value is the word [`SERVER_OFF`] (any case, surrounding blanks ignored)
pub fn is_server_off(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case(SERVER_OFF)
}

pub(crate) async fn ensure_from(dir: &Path, url: &str, sha256: &str) -> Result<PathBuf> {
    let dest = dir.join(jar_name());
    if let Ok(data) = tokio::fs::read(&dest).await {
        if sha256_hex(&data) == sha256 {
            return Ok(dest);
        }
        tracing::warn!(
            "{}",
            actl_l10n::log_trf!(
                "{} 校验不对，重新下载",
                "{} has the wrong checksum, downloading it again",
                dest.display()
            )
        );
    }
    tokio::fs::create_dir_all(dir).await?;
    tracing::info!("{}", actl_l10n::log_trf!("下载 scrcpy-server：{url}", "Downloading scrcpy-server: {url}"));
    let data = limit(actl_l10n::text!("下载 scrcpy-server", "download scrcpy-server"), DOWNLOAD, download(url)).await?;
    let got = sha256_hex(&data);
    if got != sha256 {
        return Err(DeviceError::Download(format!("{url}: SHA-256 {got}, expected {sha256}")));
    }
    let tmp = dir.join(format!(".{}.{}.part", jar_name(), std::process::id()));
    tokio::fs::write(&tmp, &data).await?;
    if let Err(e) = tokio::fs::rename(&tmp, &dest).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e.into());
    }
    Ok(dest)
}

async fn download(url: &str) -> Result<Vec<u8>> {
    let err = |e: reqwest::Error| DeviceError::Download(format!("{url}: {e}"));
    let client = reqwest::Client::builder().timeout(DOWNLOAD).build().map_err(err)?;
    let mut resp = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(err)?;
    let mut data = Vec::new();
    while let Some(piece) = resp.chunk().await.map_err(err)? {
        data.extend_from_slice(&piece);
        if data.len() > MAX_JAR {
            return Err(DeviceError::Download(format!("{url}: more than {MAX_JAR} bytes")));
        }
    }
    Ok(data)
}

/// Where the jar goes on the phone (named by version, so a running server of another version is never overwritten)
pub(crate) fn remote_jar() -> String {
    format!("/data/local/tmp/{LABEL}-scrcpy-server-v{SCRCPY_VERSION}.jar")
}

/// One push at a time: two sessions starting together must not write the same file at once
static PUSHING: Mutex<()> = Mutex::const_new(());

/// Pushes `jar` unless it is pinned and the phone's copy has the pinned SHA-256 already; returns its path on the
/// phone. The server runs with `cleanup=false`, so the jar stays for the next start. A pinned jar is verified first,
/// on the very bytes that are pushed ([`JarFile::read`]): one that no longer matches is refused before the phone is
/// asked anything. The phone's copy is checked with `sha256sum` (toybox); a phone without it, or a copy with another
/// hash (same size or not), gets the jar again. The user's own jar is always pushed: nothing says what it should be
pub(crate) async fn push_server(dev: &Device, jar: &JarFile) -> Result<String> {
    let _one = PUSHING.lock().await;
    let data = jar.read().await?;
    let remote = remote_jar();
    if let Some(pin) = &jar.pin {
        let (code, out) = dev.shell_status(&format!("sha256sum {remote}"), QUERY).await?;
        if code == 0 && remote_sha256(&out).is_some_and(|h| h.eq_ignore_ascii_case(pin)) {
            return Ok(remote);
        }
    }
    dev.push(&data, &remote, 0o644).await?;
    Ok(remote)
}

/// The hash `sha256sum` printed (`<64 hex>  <path>`), or None for anything else (an error, a missing tool)
fn remote_sha256(out: &str) -> Option<&str> {
    let h = out.split_whitespace().next()?;
    (h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).then_some(h)
}

/// The shell command that runs the server from `remote` with `key=value` arguments
pub(crate) fn server_command(remote: &str, args: &[&str]) -> String {
    format!("CLASSPATH={remote} app_process / {SERVER_CLASS} {SCRCPY_VERSION} {}", args.join(" "))
}

/// The server's arguments for a session
pub(crate) fn session_args(scid: u32, opts: &ScrcpyOptions) -> Vec<String> {
    let mut a = vec![
        format!("scid={scid:08x}"),
        "log_level=info".to_owned(),
        "tunnel_forward=true".to_owned(),
        "audio=false".to_owned(),
        "control=true".to_owned(),
        // the jar stays (pushed once), and nothing it would restore is changed by these options
        "cleanup=false".to_owned(),
        // the daemon wakes the screen itself when it means to
        "power_on=false".to_owned(),
        // the clipboard is sent only when asked (GET_CLIPBOARD); otherwise every copy on the phone would arrive
        "clipboard_autosync=false".to_owned(),
    ];
    if opts.video {
        a.push("video_codec=h264".to_owned());
        a.push(format!("video_bit_rate={}", opts.bit_rate.max(1)));
        if opts.max_size > 0 {
            a.push(format!("max_size={}", opts.max_size));
        }
        if opts.max_fps > 0 {
            a.push(format!("max_fps={}", opts.max_fps));
        }
    } else {
        a.push("video=false".to_owned());
    }
    a
}

/// A session id for the socket name: 31 bits, different for every session of this process and between processes
fn new_scid() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    h.write_u32(std::process::id());
    (h.finish() as u32) & 0x7fff_ffff
}

/// Kills the server of session `scid`: every process whose command line has `scid=<scid>` (the `[x]` keeps the
/// shell running this loop, whose own command line has the pattern, from matching itself)
pub(crate) fn kill_command(scid: u32) -> String {
    let id = format!("{scid:08x}");
    let pattern = format!("scid=[{}]{}", &id[..1], &id[1..]);
    format!(
        "for f in /proc/[0-9]*/cmdline; do if grep -q '{pattern}' \"$f\" 2>/dev/null; then p=${{f#/proc/}}; \
         kill ${{p%/cmdline}} 2>/dev/null; fi; done; true"
    )
}

// ---- the session ----

/// The tail of the server's output, for error messages
#[derive(Default)]
struct Output {
    lines: std::collections::VecDeque<String>,
    exited: bool,
}

impl Output {
    fn text(&self) -> String {
        self.lines.iter().cloned().collect::<Vec<_>>().join("\n")
    }
}

/// A running scrcpy-server with its sockets. Drop or [`Self::close`] it to stop it
pub struct ScrcpySession {
    serial: String,
    server: std::net::SocketAddr,
    scid: u32,
    max_bitrate: u32,
    control: Arc<Mutex<OwnedWriteHalf>>,
    clipboard: mpsc::Receiver<String>,
    acks: mpsc::Receiver<u64>,
    next_sequence: u64,
    feed: Option<ScreenFeed>,
    alive: Arc<AtomicBool>,
    output: Arc<std::sync::Mutex<Output>>,
    /// The video socket's write half: dropping it would shut the socket down, and adb closes the whole stream
    _video_write: Option<OwnedWriteHalf>,
    tasks: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for ScrcpySession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScrcpySession")
            .field("serial", &self.serial)
            .field("scid", &format_args!("{:08x}", self.scid))
            .finish()
    }
}

impl Drop for ScrcpySession {
    fn drop(&mut self) {
        // the tasks hold the server's shell stream and the sockets: without them the server's writes fail and it
        // exits by itself
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl ScrcpySession {
    /// The video, `None` when opened with `video: false`
    pub fn feed(&self) -> Option<ScreenFeed> {
        self.feed.clone()
    }

    /// The server still runs and its sockets are open
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// The video bitrate cap it was started with
    pub fn max_bitrate(&self) -> u32 {
        self.max_bitrate
    }

    /// The last lines the server printed (its errors when it stopped)
    pub fn output(&self) -> String {
        self.output.lock().map(|o| o.text()).unwrap_or_default()
    }

    async fn send(&mut self, bytes: &[u8]) -> Result<()> {
        write_control(&self.control, &self.alive, bytes).await
    }

    /// The pixel size touches are sent in: the video's (scrcpy drops events for any other size), or without video
    /// the caller's (the server then uses the coordinates as they are)
    fn touch_space(&self, screen: (u32, u32)) -> Result<(u32, u32)> {
        let Some(feed) = &self.feed else { return Ok(screen) };
        let video = feed.size();
        let landscape = |(w, h): (u32, u32)| w > h;
        if video.0 == 0 || video.1 == 0 {
            return Err(DeviceError::Scrcpy("no video size yet".into()));
        }
        if screen.0 != screen.1 && video.0 != video.1 && landscape(screen) != landscape(video) {
            return Err(DeviceError::Refused(actl_l10n::trf!(
                "屏幕刚转了方向（坐标按 {}x{}，现在是 {}x{}）：重新看一下屏幕",
                "The screen just rotated (coordinates for {}x{}, now {}x{}): look at the screen again",
                screen.0,
                screen.1,
                video.0,
                video.1
            )));
        }
        Ok(video)
    }

    /// One finger (a fixed pointer id) at `x, y`, given in pixels of a screen of size `screen`
    pub async fn touch(&mut self, action: TouchAction, x: f64, y: f64, screen: (u32, u32)) -> Result<()> {
        if screen.0 == 0 || screen.1 == 0 {
            return Err(DeviceError::InvalidInput(actl_l10n::text!("屏幕尺寸为 0", "Screen size is 0")));
        }
        let space = self.touch_space(screen)?;
        let (px, py) = map_point(x, y, screen, space);
        let pressure = if action == TouchAction::Up { 0.0 } else { 1.0 };
        let msg = encode_touch(
            action.code(),
            POINTER_ID_FINGER,
            px,
            py,
            space.0.min(u32::from(u16::MAX)) as u16,
            space.1.min(u32::from(u16::MAX)) as u16,
            pressure,
            0,
            0,
        );
        self.send(&msg).await
    }

    pub async fn tap(&mut self, x: f64, y: f64, screen: (u32, u32)) -> Result<()> {
        self.touch(TouchAction::Down, x, y, screen).await?;
        tokio::time::sleep(TAP_HOLD).await;
        self.touch(TouchAction::Up, x, y, screen).await
    }

    /// Down at `from`, moves along the line every ~10 ms for `seconds`, up at `to`
    pub async fn drag(&mut self, from: (f64, f64), to: (f64, f64), seconds: f64, screen: (u32, u32)) -> Result<()> {
        self.touch(TouchAction::Down, from.0, from.1, screen).await?;
        self.glide(from, to, seconds, screen).await?;
        self.touch(TouchAction::Up, to.0, to.1, screen).await
    }

    /// Down at `from`, still for `hold` seconds (a long press that picks something up), then a drag to `to`
    pub async fn held_drag(
        &mut self,
        from: (f64, f64),
        to: (f64, f64),
        hold: f64,
        seconds: f64,
        screen: (u32, u32),
    ) -> Result<()> {
        self.touch(TouchAction::Down, from.0, from.1, screen).await?;
        tokio::time::sleep(secs(hold)).await;
        self.glide(from, to, seconds, screen).await?;
        self.touch(TouchAction::Up, to.0, to.1, screen).await
    }

    pub async fn long_press(&mut self, x: f64, y: f64, seconds: f64, screen: (u32, u32)) -> Result<()> {
        self.touch(TouchAction::Down, x, y, screen).await?;
        tokio::time::sleep(secs(seconds)).await;
        self.touch(TouchAction::Up, x, y, screen).await
    }

    /// The moves of a drag, on a fixed schedule so slow writes don't stretch it
    async fn glide(&mut self, from: (f64, f64), to: (f64, f64), seconds: f64, screen: (u32, u32)) -> Result<()> {
        let seconds = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
        let steps = ((seconds / MOVE_EVERY).round() as u32).max(1);
        let start = tokio::time::Instant::now();
        for i in 1..=steps {
            let t = f64::from(i) / f64::from(steps);
            tokio::time::sleep_until(start + secs(seconds * t)).await;
            let (x, y) = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            self.touch(TouchAction::Move, x, y, screen).await?;
        }
        Ok(())
    }

    /// A key press (down and up) with `meta` state (`KeyEvent.META_*`)
    pub async fn keycode(&mut self, keycode: u32, meta: u32) -> Result<()> {
        self.send(&encode_keycode(KEY_DOWN, keycode, 0, meta)).await?;
        self.send(&encode_keycode(KEY_UP, keycode, 0, meta)).await
    }

    /// Types `text` as key events (`INJECT_TEXT`): characters the keyboard map can't produce are skipped by the
    /// server, so Unicode text should go through [`Self::paste`]
    pub async fn text(&mut self, text: &str) -> Result<()> {
        for piece in utf8_chunks(text, INJECT_TEXT_MAX) {
            self.send(&encode_text(piece)).await?;
        }
        Ok(())
    }

    fn sequence(&mut self) -> u64 {
        self.next_sequence += 1;
        self.next_sequence
    }

    async fn set_clipboard_with(&mut self, text: &str, paste: bool) -> Result<()> {
        if text.len() > CLIPBOARD_TEXT_MAX {
            return Err(DeviceError::InvalidInput(actl_l10n::textf!(
                "文本太长（{} 字节，最多 {}）",
                "Text too long ({} bytes, at most {})",
                text.len(),
                CLIPBOARD_TEXT_MAX
            )));
        }
        let seq = self.sequence();
        while self.acks.try_recv().is_ok() {}
        self.send(&encode_set_clipboard(seq, paste, text)).await?;
        let wait = async {
            loop {
                match self.acks.recv().await {
                    Some(s) if s == seq => return Ok(()),
                    Some(_) => continue,
                    None => return Err(DeviceError::Scrcpy("control socket closed".into())),
                }
            }
        };
        limit(actl_l10n::text!("等手机确认剪贴板", "wait for the phone to confirm the clipboard"), CLIPBOARD_WAIT, wait)
            .await
    }

    /// Puts `text` on the phone's clipboard and presses PASTE (Android 7+), waiting for the server's ack
    pub async fn paste(&mut self, text: &str) -> Result<()> {
        self.set_clipboard_with(text, true).await
    }

    pub async fn set_clipboard(&mut self, text: &str) -> Result<()> {
        self.set_clipboard_with(text, false).await
    }

    /// The phone's clipboard text; empty when it holds no text (the server then sends nothing)
    pub async fn clipboard(&mut self) -> Result<String> {
        while self.clipboard.try_recv().is_ok() {}
        self.send(&encode_get_clipboard()).await?;
        match tokio::time::timeout(CLIPBOARD_WAIT, self.clipboard.recv()).await {
            Ok(Some(t)) => Ok(t),
            Ok(None) => Err(DeviceError::Scrcpy("control socket closed".into())),
            Err(_) if self.alive() => Ok(String::new()),
            Err(_) => Err(DeviceError::Scrcpy("control socket closed".into())),
        }
    }

    /// Stops the server process (its jar stays on the phone)
    pub async fn close(self) {
        let (serial, server, scid) = (self.serial.clone(), self.server, self.scid);
        drop(self);
        let dev = Device { serial };
        let kill = crate::adb::with_server(server, dev.shell_status(&kill_command(scid), QUERY)).await;
        if let Err(e) = kill {
            tracing::debug!("scrcpy-server {scid:08x}: kill failed: {e}");
        }
    }
}

async fn write_control(control: &Mutex<OwnedWriteHalf>, alive: &AtomicBool, bytes: &[u8]) -> Result<()> {
    if !alive.load(Ordering::Relaxed) {
        return Err(DeviceError::Scrcpy(actl_l10n::tr!("scrcpy-server 已经停了", "scrcpy-server has stopped").into()));
    }
    let mut w = control.lock().await;
    let r = limit(actl_l10n::text!("发控制消息", "send a control message"), QUERY, async {
        w.write_all(bytes).await?;
        Ok(())
    })
    .await;
    if r.is_err() {
        alive.store(false, Ordering::Relaxed);
    }
    r
}

fn secs(s: f64) -> Duration {
    Duration::from_secs_f64(if s.is_finite() { s.clamp(0.0, 3600.0) } else { 0.0 })
}

/// `x, y` in a screen of size `from` as whole pixels in one of size `to`, inside it
pub(crate) fn map_point(x: f64, y: f64, from: (u32, u32), to: (u32, u32)) -> (i32, i32) {
    let scale = |v: f64, a: u32, b: u32| {
        let v = if v.is_finite() { v } else { 0.0 };
        let p = if a == b { v } else { v * f64::from(b) / f64::from(a) };
        p.round().clamp(0.0, f64::from(b.saturating_sub(1))) as i32
    };
    (scale(x, from.0, to.0), scale(y, from.1, to.1))
}

/// Reads one byte with a time limit: the dummy byte that says the server accepted the connection
async fn read_dummy(s: &mut TcpStream) -> bool {
    matches!(tokio::time::timeout(Duration::from_secs(2), s.read_u8()).await, Ok(Ok(_)))
}

pub(crate) async fn open(dev: &Device, jar: &JarFile, opts: ScrcpyOptions) -> Result<ScrcpySession> {
    let remote = push_server(dev, jar).await?;
    let scid = new_scid();
    let args = session_args(scid, &opts);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let cmd = server_command(&remote, &args);
    let server = crate::adb::server_addr();

    // the server's shell stream: it lives as long as the server; its output is kept for errors
    let mut shell = crate::adb::open(&dev.serial, &format!("shell,v2,raw:{cmd}")).await?;
    shell.write_all(&[4, 0, 0, 0, 0]).await?; // CLOSE_STDIN
    let output = Arc::new(std::sync::Mutex::new(Output::default()));
    let alive = Arc::new(AtomicBool::new(true));
    let mut tasks = vec![tokio::spawn(server_output(shell, output.clone(), alive.clone(), scid))];
    let failed = |e: DeviceError, output: &Arc<std::sync::Mutex<Output>>, tasks: &[JoinHandle<()>]| {
        for t in tasks {
            t.abort();
        }
        let out = output.lock().map(|o| o.text()).unwrap_or_default();
        if out.is_empty() { e } else { DeviceError::Scrcpy(format!("{e}: {out}")) }
    };

    let service = format!("localabstract:scrcpy_{scid:08x}");
    let first = match connect_first(dev, &service, &output).await {
        Ok(s) => s,
        Err(e) => {
            let _ = dev.shell_status(&kill_command(scid), QUERY).await;
            return Err(failed(e, &output, &tasks));
        }
    };
    let setup = async {
        let mut first = first;
        // the server accepts every socket before it writes the device meta: the control socket comes first
        let control = if opts.video { Some(crate::adb::open(&dev.serial, &service).await?) } else { None };
        let mut meta = [0u8; DEVICE_NAME_LEN];
        first.read_exact(&mut meta).await?;
        if let Some(control) = control {
            let codec = first.read_u32().await?;
            if codec != CODEC_H264 {
                return Err(DeviceError::Scrcpy(match codec {
                    0 => "video disabled by the device".to_owned(),
                    1 => "video configuration error".to_owned(),
                    c => format!("unexpected codec {c:#010x}"),
                }));
            }
            let size = match tokio::time::timeout(FIRST_SESSION, read_video_packet(&mut first)).await {
                Ok(Ok(VideoPacket::Session { width, height })) => (width, height),
                Ok(Ok(_)) => return Err(DeviceError::Scrcpy("video started without a session packet".into())),
                Ok(Err(e)) => return Err(e),
                Err(_) => {
                    return Err(DeviceError::Timeout(actl_l10n::text!(
                        "等第一帧视频",
                        "wait for the first video frame"
                    )));
                }
            };
            Ok((Some(first), control, size))
        } else {
            Ok((None, first, (0, 0)))
        }
    };
    let (video, control, size) =
        match limit(actl_l10n::text!("连接 scrcpy-server", "connect to scrcpy-server"), QUERY, setup).await {
            Ok(v) => v,
            Err(e) => {
                let _ = dev.shell_status(&kill_command(scid), QUERY).await;
                return Err(failed(e, &output, &tasks));
            }
        };

    let (control_read, control_write) = control.into_split();
    let control_write = Arc::new(Mutex::new(control_write));
    let (clip_tx, clipboard) = mpsc::channel(4);
    let (ack_tx, acks) = mpsc::channel(16);
    tasks.push(tokio::spawn(device_messages(control_read, clip_tx, ack_tx, alive.clone())));

    let (feed, video_write) = match video {
        Some(v) => {
            let (read, write) = v.into_split();
            let (frames, _) = broadcast::channel(FEED_CAPACITY);
            let (keyframe, keyframe_rx) = mpsc::unbounded_channel();
            let size = Arc::new(AtomicU64::new(pack(size)));
            let feed = ScreenFeed { frames: frames.downgrade(), keyframe, size: size.clone() };
            tasks.push(tokio::spawn(video_frames(read, frames, size, alive.clone())));
            tasks.push(tokio::spawn(keyframes(keyframe_rx, control_write.clone(), alive.clone())));
            (Some(feed), Some(write))
        }
        None => (None, None),
    };
    Ok(ScrcpySession {
        serial: dev.serial.clone(),
        server,
        scid,
        max_bitrate: opts.bit_rate,
        control: control_write,
        clipboard,
        acks,
        next_sequence: 0,
        feed,
        alive,
        output,
        _video_write: video_write,
        tasks,
    })
}

/// Connects to the server's socket once it listens: the dummy byte proves it accepted (adb may accept a
/// `localabstract:` stream and close it right after when nothing listens yet)
async fn connect_first(dev: &Device, service: &str, output: &std::sync::Mutex<Output>) -> Result<TcpStream> {
    let deadline = Instant::now() + CONNECT;
    loop {
        if output.lock().map(|o| o.exited).unwrap_or(false) {
            return Err(DeviceError::Scrcpy(
                actl_l10n::tr!("scrcpy-server 启动后马上退出了", "scrcpy-server exited right after starting").into(),
            ));
        }
        match crate::adb::open(&dev.serial, service).await {
            Ok(mut s) => {
                if read_dummy(&mut s).await {
                    return Ok(s);
                }
            }
            Err(
                e @ (DeviceError::NotConnected
                | DeviceError::Unauthorized
                | DeviceError::Offline
                | DeviceError::AdbUnavailable(_)),
            ) => {
                return Err(e);
            }
            Err(_) => {}
        }
        if Instant::now() >= deadline {
            return Err(DeviceError::Timeout(actl_l10n::text!(
                "等 scrcpy-server 启动",
                "wait for scrcpy-server to start"
            )));
        }
        tokio::time::sleep(CONNECT_RETRY).await;
    }
}

/// Reads the server's shell stream: its output goes to the log (and the last lines are kept), its end means the
/// server is gone
async fn server_output(mut shell: TcpStream, output: Arc<std::sync::Mutex<Output>>, alive: Arc<AtomicBool>, scid: u32) {
    let mut partial = String::new();
    loop {
        match crate::adb::read_shell_packet(&mut shell).await {
            Ok(Some((1 | 2, data))) => {
                partial.push_str(&String::from_utf8_lossy(&data));
                while let Some(at) = partial.find('\n') {
                    let line: String = partial.drain(..=at).collect();
                    let line = line.trim_end().to_owned();
                    tracing::debug!("scrcpy-server {scid:08x}: {line}");
                    if let Ok(mut o) = output.lock() {
                        o.lines.push_back(line);
                        while o.lines.len() > OUTPUT_LINES {
                            o.lines.pop_front();
                        }
                    }
                }
            }
            Ok(Some((3, code))) => {
                tracing::debug!("scrcpy-server {scid:08x} exited with {:?}", code.first());
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
    if let Ok(mut o) = output.lock() {
        o.exited = true;
    }
    alive.store(false, Ordering::Relaxed);
}

async fn device_messages(
    mut read: OwnedReadHalf,
    clipboard: mpsc::Sender<String>,
    acks: mpsc::Sender<u64>,
    alive: Arc<AtomicBool>,
) {
    loop {
        match read_device_message(&mut read).await {
            // nobody waiting: the newest text wins, an old one is dropped
            Ok(DeviceMessage::Clipboard(t)) => {
                let _ = clipboard.try_send(t);
            }
            Ok(DeviceMessage::AckClipboard(s)) => {
                let _ = acks.try_send(s);
            }
            Ok(DeviceMessage::UhidOutput) => {}
            Err(e) => {
                tracing::debug!("scrcpy control socket: {e}");
                break;
            }
        }
    }
    alive.store(false, Ordering::Relaxed);
}

async fn video_frames(
    mut read: OwnedReadHalf,
    frames: broadcast::Sender<ScreenFrame>,
    size: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
) {
    let mut asm = Assembler::default();
    loop {
        match read_video_packet(&mut read).await {
            Ok(VideoPacket::Session { width, height }) => {
                size.store(pack((width, height)), Ordering::Relaxed);
                asm.session();
            }
            Ok(VideoPacket::Media { config, key, data, .. }) => {
                if let Some(f) = asm.push(config, key, data)
                    && frames.receiver_count() > 0
                {
                    let _ = frames.send(f);
                }
            }
            Err(e) => {
                tracing::debug!("scrcpy video socket: {e}");
                break;
            }
        }
    }
    alive.store(false, Ordering::Relaxed);
    // `frames` is dropped here: subscribers get `Closed`
}

/// Sends `RESET_VIDEO` for key frame requests, merging those closer than [`KEYFRAME_EVERY`]
async fn keyframes(
    mut requests: mpsc::UnboundedReceiver<()>,
    control: Arc<Mutex<OwnedWriteHalf>>,
    alive: Arc<AtomicBool>,
) {
    let mut last: Option<tokio::time::Instant> = None;
    while requests.recv().await.is_some() {
        if let Some(l) = last {
            tokio::time::sleep_until(l + KEYFRAME_EVERY).await;
        }
        while requests.try_recv().is_ok() {}
        if write_control(&control, &alive, &[TYPE_RESET_VIDEO]).await.is_err() {
            return;
        }
        last = Some(tokio::time::Instant::now());
    }
}

/// A fake phone running scrcpy-server, for other crates' tests (through the `test-support` feature): a handler for
/// [`crate::adb::fake::start`] that pushes the jar, starts a server per session, and serves its sockets (a video
/// socket announcing 1080x2400, then a control socket that takes whatever is sent). A server started with a bitrate in
/// `refused_rates` exits at once, as one whose encoder can't be configured does
#[cfg(any(test, feature = "test-support"))]
pub mod fake_phone {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    use crate::adb::fake::{self, Reply};

    /// What the fake phone saw
    #[derive(Debug, Default)]
    pub struct Seen {
        /// The `video_bit_rate` of every server started (0: without video), refused ones included
        pub started: Vec<u32>,
    }

    struct Server {
        video: bool,
        sockets: u32,
    }

    /// Reads until the other side closes
    async fn drain(mut s: TcpStream) {
        let mut b = [0u8; 256];
        while s.read(&mut b).await.is_ok_and(|n| n > 0) {}
    }

    fn meta() -> Vec<u8> {
        let mut name = b"Fake phone".to_vec();
        name.resize(super::DEVICE_NAME_LEN, 0);
        name
    }

    /// The handler, and what it saw
    pub fn handler(refused_rates: Vec<u32>) -> (impl Fn(&str) -> Reply + Send + Sync + 'static, Arc<Mutex<Seen>>) {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let servers: Arc<Mutex<HashMap<String, Server>>> = Arc::default();
        let s2 = seen.clone();
        let h = move |req: &str| -> Reply {
            match req {
                q if q.ends_with(":features") => Reply::Message("shell_v2".into()),
                q if q.starts_with("shell,v2,raw:sha256sum ") => fake::shell("", 1),
                "sync:" => Reply::Sync,
                q if q.starts_with("shell,v2,raw:CLASSPATH=") => {
                    let arg = |k: &str| q.split_whitespace().find_map(|w| w.strip_prefix(k)).map(str::to_owned);
                    let scid = arg("scid=").unwrap_or_default();
                    let video = arg("video=").as_deref() != Some("false");
                    let rate = if video { arg("video_bit_rate=").and_then(|r| r.parse().ok()).unwrap_or(0) } else { 0 };
                    s2.lock().unwrap().started.push(rate);
                    if refused_rates.contains(&rate) {
                        return Reply::Shell {
                            out: String::new(),
                            err: "[server] ERROR: Could not configure the encoder\n".into(),
                            code: 1,
                        };
                    }
                    servers.lock().unwrap().insert(scid, Server { video, sockets: 0 });
                    Reply::Custom(Arc::new(|s| Box::pin(drain(s))))
                }
                q if q.starts_with("localabstract:scrcpy_") => {
                    let scid = q.trim_start_matches("localabstract:scrcpy_").to_owned();
                    let mut all = servers.lock().unwrap();
                    let Some(server) = all.get_mut(&scid) else { return Reply::Raw(Vec::new()) };
                    server.sockets += 1;
                    let first = server.sockets == 1;
                    match (server.video, first) {
                        // the video socket: the dummy byte, the meta, the codec and the first session packet
                        (true, true) => Reply::Custom(Arc::new(|mut s: TcpStream| {
                            Box::pin(async move {
                                let mut out = vec![0];
                                out.extend(meta());
                                out.extend(super::CODEC_H264.to_be_bytes());
                                out.extend(0x8000_0000u32.to_be_bytes());
                                out.extend(1080u32.to_be_bytes());
                                out.extend(2400u32.to_be_bytes());
                                // the meta goes out once the control socket was accepted: a moment later is close
                                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                                let _ = s.write_all(&out).await;
                                drain(s).await;
                            })
                        })),
                        (true, false) => Reply::Custom(Arc::new(|s| Box::pin(drain(s)))),
                        // without video the control socket is the first: the dummy byte and the meta
                        (false, _) => Reply::Custom(Arc::new(|mut s: TcpStream| {
                            Box::pin(async move {
                                let mut out = vec![0];
                                out.extend(meta());
                                let _ = s.write_all(&out).await;
                                drain(s).await;
                            })
                        })),
                    }
                }
                q if q.contains("cmdline") => fake::shell("", 0),
                _ => fake::shell("", 0),
            }
        };
        (h, seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adb::fake::{self, Reply};
    use crate::adb::with_server;
    use std::sync::Mutex as StdMutex;

    // byte layouts from scrcpy v5.0.1 app/tests/test_control_msg_serialize.c
    #[test]
    fn keycode_matches_scrcpys_own_test() {
        // AKEY_EVENT_ACTION_UP, AKEYCODE_ENTER, repeat 5, AMETA_SHIFT_ON | AMETA_SHIFT_LEFT_ON
        let b = encode_keycode(1, 66, 5, 0x41);
        assert_eq!(b, [0x00, 0x01, 0, 0, 0, 0x42, 0, 0, 0, 0x05, 0, 0, 0, 0x41]);
    }

    #[test]
    fn touch_matches_scrcpys_own_test() {
        let b = encode_touch(0, 0x1234_5678_8765_4321, 100, 200, 1080, 1920, 1.0, 1, 1);
        let expected = [
            0x02, 0x00, 0x12, 0x34, 0x56, 0x78, 0x87, 0x65, 0x43, 0x21, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0xc8,
            0x04, 0x38, 0x07, 0x80, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
        ];
        assert_eq!(b, expected);
        assert_eq!(u16_fixed(0.0), 0);
        assert_eq!(u16_fixed(0.5), 0x8000);
        assert_eq!(POINTER_ID_FINGER, 0xffff_ffff_ffff_fffe);
    }

    #[test]
    fn text_and_clipboard_match_scrcpys_own_tests() {
        let t = encode_text("hello, world!");
        assert_eq!(t.len(), 18);
        assert_eq!(&t[..5], &[0x01, 0, 0, 0, 0x0d]);
        assert_eq!(&t[5..], b"hello, world!");
        let c = encode_set_clipboard(0x0102_0304_0506_0708, true, "hello, world!");
        assert_eq!(c.len(), 27);
        assert_eq!(&c[..14], &[0x09, 1, 2, 3, 4, 5, 6, 7, 8, 1, 0, 0, 0, 0x0d]);
        assert_eq!(encode_get_clipboard(), [0x08, 0x00]);
    }

    #[test]
    fn long_text_is_cut_at_character_boundaries() {
        let s = "é".repeat(200); // 400 bytes
        let c = utf8_chunks(&s, INJECT_TEXT_MAX);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].len(), 300);
        assert_eq!(c.concat(), s);
        let s = format!("a{}", "你".repeat(100)); // 1 + 300 bytes: 300 isn't a boundary
        let c = utf8_chunks(&s, INJECT_TEXT_MAX);
        assert_eq!(c[0].len(), 298);
        assert_eq!(c.concat(), s);
        assert!(utf8_chunks("", 300).is_empty());
    }

    #[tokio::test]
    async fn device_messages_decode() {
        // test_device_msg_deserialize.c: clipboard "ABC", ack 0x0102030405060708
        let mut data: &[u8] = &[
            0x00, 0x00, 0x00, 0x00, 0x03, b'A', b'B', b'C', 0x01, 1, 2, 3, 4, 5, 6, 7, 8, 0x02, 0, 1, 0, 2, 9, 9, 0x07,
        ];
        assert_eq!(read_device_message(&mut data).await.unwrap(), DeviceMessage::Clipboard("ABC".into()));
        assert_eq!(read_device_message(&mut data).await.unwrap(), DeviceMessage::AckClipboard(0x0102_0304_0506_0708));
        assert_eq!(read_device_message(&mut data).await.unwrap(), DeviceMessage::UhidOutput);
        assert!(read_device_message(&mut data).await.is_err());
    }

    fn session_packet(w: u32, h: u32) -> Vec<u8> {
        let mut b = 0x8000_0000u32.to_be_bytes().to_vec();
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b
    }

    fn media_packet(config: bool, key: bool, pts: u64, data: &[u8]) -> Vec<u8> {
        let mut flags = if config { PACKET_FLAG_CONFIG } else { pts };
        if key {
            flags |= PACKET_FLAG_KEY_FRAME;
        }
        let mut b = flags.to_be_bytes().to_vec();
        b.extend_from_slice(&(data.len() as u32).to_be_bytes());
        b.extend_from_slice(data);
        b
    }

    /// SPS (High profile 0x64, constraints 0x00, level 4.0 = 0x28) and PPS
    const CONFIG: &[u8] = &[0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0xac, 0x2b, 0x40, 0, 0, 0, 1, 0x68, 0xee, 0x3c, 0x80];
    const IDR: &[u8] = &[0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00, 0x33];
    const P: &[u8] = &[0, 0, 0, 1, 0x41, 0x9a, 0x02];

    #[tokio::test]
    async fn video_packets_parse() {
        let mut stream = session_packet(1080, 2400);
        stream.extend(media_packet(true, false, 0, CONFIG));
        stream.extend(media_packet(false, true, 123_456, IDR));
        let mut r: &[u8] = &stream;
        assert_eq!(read_video_packet(&mut r).await.unwrap(), VideoPacket::Session { width: 1080, height: 2400 });
        assert_eq!(
            read_video_packet(&mut r).await.unwrap(),
            VideoPacket::Media { config: true, key: false, pts: 0, data: CONFIG.to_vec() }
        );
        assert_eq!(
            read_video_packet(&mut r).await.unwrap(),
            VideoPacket::Media { config: false, key: true, pts: 123_456, data: IDR.to_vec() }
        );
        assert!(read_video_packet(&mut r).await.is_err());
    }

    #[test]
    fn key_frames_carry_the_config_and_new_sessions_are_flagged() {
        let mut a = Assembler::default();
        a.session();
        assert!(a.push(true, false, CONFIG.to_vec()).is_none());
        let k = a.push(false, true, IDR.to_vec()).unwrap();
        assert!(k.key && k.config);
        assert_eq!(&k.data[..CONFIG.len()], CONFIG);
        assert_eq!(&k.data[CONFIG.len()..], IDR);
        let p = a.push(false, false, P.to_vec()).unwrap();
        assert!(!p.key && !p.config);
        assert_eq!(p.data.as_slice(), P);
        // a periodic key frame without SPS gets the stored config, but is not a new configuration
        let k2 = a.push(false, true, IDR.to_vec()).unwrap();
        assert!(k2.key && !k2.config && k2.data.starts_with(CONFIG));
        // an encoder that repeats SPS/PPS itself: nothing prepended
        let mut both = CONFIG.to_vec();
        both.extend_from_slice(IDR);
        let k3 = a.push(false, true, both.clone()).unwrap();
        assert_eq!(k3.data.as_slice(), both.as_slice());
    }

    #[test]
    fn codec_string_from_the_sps() {
        let mut frame = CONFIG.to_vec();
        frame.extend_from_slice(IDR);
        assert_eq!(h264_codec(&frame).as_deref(), Some("avc1.640028"));
        // Constrained Baseline 3.1 with a 3-byte start code
        assert_eq!(h264_codec(&[0, 0, 1, 0x67, 0x42, 0xc0, 0x1f, 0x8c]).as_deref(), Some("avc1.42C01F"));
        // an emulation prevention byte inside the first three bytes
        assert_eq!(h264_codec(&[0, 0, 0, 1, 0x67, 0x42, 0x00, 0x00, 0x03, 0x1e]).as_deref(), Some("avc1.420000"));
        assert_eq!(h264_codec(IDR), None);
        assert_eq!(h264_codec(&[]), None);
    }

    #[test]
    fn points_map_between_screen_and_video_sizes() {
        assert_eq!(map_point(540.0, 1200.0, (1080, 2400), (1080, 2400)), (540, 1200));
        assert_eq!(map_point(540.0, 1200.0, (1080, 2400), (540, 1200)), (270, 600));
        assert_eq!(map_point(1080.0, 2400.0, (1080, 2400), (540, 1200)), (539, 1199));
        assert_eq!(map_point(-5.0, f64::NAN, (100, 100), (100, 100)), (0, 0));
    }

    #[test]
    fn server_arguments() {
        let a =
            session_args(0x0012_abcd, &ScrcpyOptions { video: true, max_size: 1920, bit_rate: 2_000_000, max_fps: 30 });
        assert!(a.contains(&"scid=0012abcd".to_owned()));
        for want in
            ["tunnel_forward=true", "audio=false", "cleanup=false", "clipboard_autosync=false", "video_codec=h264"]
        {
            assert!(a.contains(&want.to_owned()), "{want}");
        }
        assert!(a.contains(&"video_bit_rate=2000000".to_owned()) && a.contains(&"max_size=1920".to_owned()));
        assert!(a.contains(&"max_fps=30".to_owned()));
        let b = session_args(1, &ScrcpyOptions { video: false, ..Default::default() });
        assert!(b.contains(&"video=false".to_owned()) && !b.iter().any(|x| x.starts_with("max_size")));
        let cmd = server_command("/data/local/tmp/x.jar", &["list_apps=true"]);
        assert_eq!(
            cmd,
            "CLASSPATH=/data/local/tmp/x.jar app_process / com.genymobile.scrcpy.Server 5.0.1 list_apps=true"
        );
        // scrcpy's client refuses arguments with shell characters; ours never have any
        assert!(a.iter().all(|x| !x.contains([' ', ';', '\'', '"', '$', '&', '|'])));
        assert!(new_scid() <= 0x7fff_ffff);
        assert_ne!(new_scid(), new_scid());
    }

    #[test]
    fn kill_pattern_does_not_match_its_own_shell() {
        let k = kill_command(0x0abc_1234);
        assert!(k.contains("grep -q 'scid=[0]abc1234'"));
        // the regex matches the server's argument, not the loop's own text
        let re = regex_lite("scid=[0]abc1234");
        assert!(re("app_process\0/\0com.genymobile.scrcpy.Server\x005.0.1\0scid=0abc1234\0"));
        assert!(!re(&k));
    }

    /// The one bracket expression in the kill pattern, matched by hand (no regex crate needed for one test)
    fn regex_lite(p: &str) -> impl Fn(&str) -> bool {
        let (pre, rest) = p.split_once('[').unwrap();
        let (class, post) = rest.split_once(']').unwrap();
        let needle = format!("{pre}{class}{post}");
        move |s: &str| s.contains(&needle)
    }

    #[test]
    fn the_pinned_release() {
        assert_eq!(SCRCPY_SERVER_SHA256.len(), 64);
        assert!(SCRCPY_SERVER_URL.ends_with(&format!("/v{SCRCPY_VERSION}/scrcpy-server-v{SCRCPY_VERSION}")));
        assert_eq!(remote_jar(), "/data/local/tmp/android-control-scrcpy-server-v5.0.1.jar");
    }

    // ---- the jar download, against a local HTTP server ----

    async fn http_server(body: Vec<u8>) -> (String, Arc<StdMutex<usize>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/scrcpy-server-v{SCRCPY_VERSION}", l.local_addr().unwrap());
        let hits = Arc::new(StdMutex::new(0));
        let h = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                *h.lock().unwrap() += 1;
                let body = body.clone();
                tokio::spawn(async move {
                    let mut req = vec![0u8; 4096];
                    let _ = s.read(&mut req).await;
                    let head =
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = s.write_all(head.as_bytes()).await;
                    let _ = s.write_all(&body).await;
                });
            }
        });
        (url, hits)
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("actl-scrcpy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[tokio::test]
    async fn the_jar_is_downloaded_verified_and_then_reused() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let jar = b"PK\x03\x04 pretend jar".to_vec();
        let sha = sha256_hex(&jar);
        let (url, hits) = http_server(jar.clone()).await;
        let dir = temp_dir("ok");
        let p = ensure_from(&dir, &url, &sha).await.unwrap();
        assert_eq!(p, dir.join("scrcpy-server-v5.0.1"));
        assert_eq!(std::fs::read(&p).unwrap(), jar);
        // no partial file left behind
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        ensure_from(&dir, &url, &sha).await.unwrap();
        assert_eq!(*hits.lock().unwrap(), 1, "the verified jar is reused");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_setting_says_where_the_jar_may_come_from() {
        assert_eq!(ServerSource::parse(None), ServerSource::Cached);
        assert_eq!(ServerSource::parse(Some("  ")), ServerSource::Cached);
        assert_eq!(ServerSource::parse(Some(" AUTO ")), ServerSource::Fetch);
        assert_eq!(ServerSource::parse(Some("Off")), ServerSource::Off);
        assert_eq!(ServerSource::parse(Some("/opt/s.jar")), ServerSource::Path("/opt/s.jar".into()));
    }

    /// Unset never opens a connection: no jar yet is "not allowed", not a download, and one fetched before is used
    #[tokio::test]
    async fn unset_never_downloads() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let jar = b"PK\x03\x04 pretend jar".to_vec();
        let sha = sha256_hex(&jar);
        let (url, hits) = http_server(jar.clone()).await;
        let dir = temp_dir("unset");
        assert_eq!(ensure_with(&dir, &ServerSource::Cached, &url, &sha).await.unwrap(), ServerJar::NotAllowed);
        assert!(!dir.exists(), "nothing made either");
        // a jar on disk that doesn't verify isn't used, and isn't fetched again
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(jar_name()), b"tampered").unwrap();
        assert_eq!(ensure_with(&dir, &ServerSource::Cached, &url, &sha).await.unwrap(), ServerJar::NotAllowed);
        std::fs::write(dir.join(jar_name()), &jar).unwrap();
        let got = ensure_with(&dir, &ServerSource::Cached, &url, &sha).await.unwrap();
        assert_eq!(got, ServerJar::Ready(JarFile::pinned(dir.join(jar_name()), &sha)));
        assert_eq!(*hits.lock().unwrap(), 0, "no request ever reached the server");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `auto` downloads and verifies; `off` wins over a jar already there
    #[tokio::test]
    async fn auto_downloads_and_off_wins_over_a_cached_jar() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let jar = b"PK\x03\x04 pretend jar".to_vec();
        let sha = sha256_hex(&jar);
        let (url, hits) = http_server(jar.clone()).await;
        let dir = temp_dir("auto");
        let got = ensure_with(&dir, &ServerSource::Fetch, &url, &sha).await.unwrap();
        assert_eq!(got, ServerJar::Ready(JarFile::pinned(dir.join(jar_name()), &sha)));
        assert_eq!(std::fs::read(dir.join(jar_name())).unwrap(), jar);
        assert_eq!(*hits.lock().unwrap(), 1);
        assert_eq!(ensure_with(&dir, &ServerSource::Off, &url, &sha).await.unwrap(), ServerJar::Off);
        let p = ServerSource::Path("/elsewhere/s.jar".into());
        let own = ensure_with(&dir, &p, &url, &sha).await.unwrap();
        assert_eq!(own, ServerJar::Ready(JarFile::unverified("/elsewhere/s.jar")));
        assert!(matches!(own, ServerJar::Ready(j) if !j.is_pinned()), "the user's own jar isn't checked");
        assert_eq!(*hits.lock().unwrap(), 1, "neither of those fetched");
        // a wrong download under `auto` is an error, not a jar
        let (bad, _) = http_server(b"tampered".to_vec()).await;
        let dir2 = temp_dir("auto-bad");
        assert!(ensure_with(&dir2, &ServerSource::Fetch, &bad, &sha).await.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// A verified jar swapped in the data directory after it was prepared: opening a session refuses it, and nothing
    /// reaches the phone (not even the size check). The user's own jar isn't held to the pin
    #[tokio::test]
    async fn a_jar_swapped_after_it_was_verified_is_never_pushed() {
        let jar = b"PK\x03\x04 pretend jar".to_vec();
        let sha = sha256_hex(&jar);
        let dir = temp_dir("swapped");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(jar_name()), &jar).unwrap();
        let ServerJar::Ready(ready) =
            ensure_with(&dir, &ServerSource::Cached, "http://127.0.0.1:9/", &sha).await.unwrap()
        else {
            panic!("the cached jar verifies");
        };
        assert!(ready.is_pinned());
        std::fs::write(ready.path(), b"PK\x03\x04 something else").unwrap();
        let f = fake::start(|req| match req {
            q if q.ends_with(":features") => Reply::Message("shell_v2".into()),
            q if q.starts_with("shell,v2,raw:sha256sum ") => fake::shell("", 1),
            "sync:" => Reply::Sync,
            other => Reply::Fail(format!("unexpected {other}")),
        })
        .await;
        let dev = Device { serial: "S".into() };
        let e = with_server(f.addr, dev.scrcpy(&ready, ScrcpyOptions::default())).await.unwrap_err();
        assert!(matches!(&e, DeviceError::Refused(m) if m.contains("SHA-256")), "{e:?}");
        assert!(f.log.lock().unwrap().pushed.is_empty(), "nothing pushed");
        assert!(f.requests().iter().all(|r| !r.contains("stat") && r != "sync:"), "{:?}", f.requests());
        // listing apps goes through the same push
        let e = with_server(f.addr, dev.list_apps(false, Some(&ready))).await.unwrap_err();
        assert!(matches!(&e, DeviceError::Refused(_)), "{e:?}");
        assert!(f.log.lock().unwrap().pushed.is_empty());
        // the same bytes as the user's own jar: pushed as they are
        let own = JarFile::unverified(ready.path());
        with_server(f.addr, push_server(&dev, &own)).await.unwrap();
        assert_eq!(f.log.lock().unwrap().pushed.len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A pinned jar is skipped only when the phone's copy has the pinned SHA-256: another hash (a same-size file
    /// included) or no `sha256sum` gets it pushed again
    #[tokio::test]
    async fn a_pinned_jar_is_pushed_unless_the_phones_copy_has_its_hash() {
        let jar = b"PK\x03\x04 pretend jar".to_vec();
        let sha = sha256_hex(&jar);
        let dir = temp_dir("remote-hash");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(jar_name());
        std::fs::write(&path, &jar).unwrap();
        let pinned = JarFile::pinned(&path, &sha);
        let same_size_other = sha256_hex(b"PK\x03\x04 pretend jaR");
        for (reply, code, pushed) in [
            (format!("{sha}  {}\n", remote_jar()), 0, 0),
            (format!("{}  {}\n", sha.to_uppercase(), remote_jar()), 0, 0),
            (format!("{same_size_other}  {}\n", remote_jar()), 0, 1),
            ("/system/bin/sh: sha256sum: not found\n".to_owned(), 127, 1),
            (format!("sha256sum: {}: No such file or directory\n", remote_jar()), 1, 1),
            ("garbage\n".to_owned(), 0, 1),
        ] {
            let f = fake::start(move |req| match req {
                q if q.ends_with(":features") => Reply::Message("shell_v2".into()),
                q if q.starts_with("shell,v2,raw:sha256sum ") => fake::shell(&reply, code),
                "sync:" => Reply::Sync,
                other => Reply::Fail(format!("unexpected {other}")),
            })
            .await;
            let dev = Device { serial: "S".into() };
            assert_eq!(with_server(f.addr, push_server(&dev, &pinned)).await.unwrap(), remote_jar());
            assert_eq!(f.log.lock().unwrap().pushed.len(), pushed, "{:?}", f.requests());
            assert!(f.requests().iter().any(|r| r.contains("sha256sum")));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A jar larger than any scrcpy-server is refused before anything reaches the phone, pinned or not
    #[tokio::test]
    async fn an_oversized_jar_is_never_read_in_full_or_pushed() {
        let dir = temp_dir("oversized");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(jar_name());
        std::fs::write(&path, vec![0u8; MAX_JAR + 1]).unwrap();
        let f = fake::start(|req| match req {
            q if q.ends_with(":features") => Reply::Message("shell_v2".into()),
            "sync:" => Reply::Sync,
            other => Reply::Fail(format!("unexpected {other}")),
        })
        .await;
        let dev = Device { serial: "S".into() };
        for jar in [JarFile::unverified(&path), JarFile::pinned(&path, &"0".repeat(64))] {
            let e = with_server(f.addr, push_server(&dev, &jar)).await.unwrap_err();
            assert!(matches!(&e, DeviceError::Refused(m) if m.contains(&MAX_JAR.to_string())), "{e:?}");
        }
        assert!(f.log.lock().unwrap().pushed.is_empty());
        // exactly the cap is fine
        std::fs::write(&path, vec![0u8; MAX_JAR]).unwrap();
        assert_eq!(JarFile::unverified(&path).read().await.unwrap().len(), MAX_JAR);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_jar_with_the_wrong_checksum_is_refused_and_not_kept() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (url, _) = http_server(b"tampered".to_vec()).await;
        let dir = temp_dir("bad");
        let e = ensure_from(&dir, &url, SCRCPY_SERVER_SHA256).await.unwrap_err();
        assert!(matches!(&e, DeviceError::Download(m) if m.contains("SHA-256")), "{e:?}");
        assert!(!dir.join("scrcpy-server-v5.0.1").exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // ---- a whole session against the fake adb server ----

    /// What the fake device's control socket received
    type Received = Arc<StdMutex<Vec<u8>>>;

    /// The video socket of the fake server: like `DesktopConnection`, the device meta only once the control socket
    /// was accepted too (`controlled` is set when it is)
    fn video_socket(controlled: Arc<AtomicBool>) -> fake::Custom {
        Arc::new(move |mut s: TcpStream| {
            let controlled = controlled.clone();
            Box::pin(async move {
                s.write_all(&[0]).await.unwrap(); // dummy byte
                while !controlled.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let mut out = Vec::new();
                let mut name = b"Pixel 8".to_vec();
                name.resize(DEVICE_NAME_LEN, 0);
                out.extend(name);
                out.extend(CODEC_H264.to_be_bytes());
                out.extend(session_packet(1080, 2400));
                s.write_all(&out).await.unwrap();
                // frames only after the test subscribed
                tokio::time::sleep(Duration::from_millis(200)).await;
                let mut out = media_packet(true, false, 0, CONFIG);
                out.extend(media_packet(false, true, 1000, IDR));
                out.extend(media_packet(false, false, 2000, P));
                // the phone rotated: a new session
                out.extend(session_packet(2400, 1080));
                s.write_all(&out).await.unwrap();
                tokio::time::sleep(Duration::from_millis(300)).await;
                // then the stream ends (server stopped)
            })
        })
    }

    fn control_socket(received: Received) -> fake::Custom {
        Arc::new(move |s: TcpStream| {
            let received = received.clone();
            Box::pin(async move {
                let (mut r, mut w) = s.into_split();
                // messages are split by their layout, as ControlMessageReader does: writes may arrive merged
                loop {
                    let Ok(t) = r.read_u8().await else { return };
                    let fixed = match t {
                        TYPE_INJECT_KEYCODE => 13,
                        TYPE_INJECT_TOUCH_EVENT => 31,
                        TYPE_GET_CLIPBOARD => 1,
                        TYPE_RESET_VIDEO => 0,
                        TYPE_INJECT_TEXT => 4,
                        TYPE_SET_CLIPBOARD => 13,
                        other => panic!("unexpected control message {other}"),
                    };
                    let mut msg = vec![t];
                    let mut rest = vec![0u8; fixed];
                    r.read_exact(&mut rest).await.unwrap();
                    msg.extend_from_slice(&rest);
                    if matches!(t, TYPE_INJECT_TEXT | TYPE_SET_CLIPBOARD) {
                        let len = u32::from_be_bytes(msg[msg.len() - 4..].try_into().unwrap()) as usize;
                        let mut text = vec![0u8; len];
                        r.read_exact(&mut text).await.unwrap();
                        msg.extend_from_slice(&text);
                    }
                    received.lock().unwrap().extend_from_slice(&msg);
                    // answer clipboard requests like the server does
                    if t == TYPE_SET_CLIPBOARD {
                        let mut ack = vec![DEVICE_ACK_CLIPBOARD];
                        ack.extend_from_slice(&msg[1..9]);
                        w.write_all(&ack).await.unwrap();
                    } else if t == TYPE_GET_CLIPBOARD {
                        let mut m = vec![DEVICE_CLIPBOARD];
                        push_string(&mut m, "剪贴板 text");
                        w.write_all(&m).await.unwrap();
                    }
                }
            })
        })
    }

    #[tokio::test]
    async fn a_session_streams_frames_and_sends_control_messages() {
        let jar = std::env::temp_dir().join(format!("actl-test-scrcpy-{}.jar", std::process::id()));
        std::fs::write(&jar, b"fake jar").unwrap();
        let received: Received = Arc::default();
        let connects = Arc::new(StdMutex::new(0));
        let (r, c) = (received.clone(), connects.clone());
        let controlled = Arc::new(AtomicBool::new(false));
        let f = fake::start(move |req| match req {
            q if q.ends_with(":features") => Reply::Message("shell_v2".into()),
            q if q.starts_with("shell,v2,raw:sha256sum ") => fake::shell("", 1),
            "sync:" => Reply::Sync,
            q if q.starts_with("shell,v2,raw:CLASSPATH=") => {
                assert!(q.contains(" com.genymobile.scrcpy.Server 5.0.1 ") && q.contains("tunnel_forward=true"));
                // the server: runs until its stream is closed
                Reply::Custom(Arc::new(|mut s: TcpStream| {
                    Box::pin(async move {
                        let mut b = [0u8; 64];
                        while s.read(&mut b).await.is_ok_and(|n| n > 0) {}
                    })
                }))
            }
            q if q.starts_with("localabstract:scrcpy_") => {
                let mut n = c.lock().unwrap();
                *n += 1;
                match *n {
                    // not listening yet: adb accepts and closes
                    1 => Reply::Raw(Vec::new()),
                    2 => Reply::Custom(video_socket(controlled.clone())),
                    _ => {
                        controlled.store(true, Ordering::Relaxed);
                        Reply::Custom(control_socket(r.clone()))
                    }
                }
            }
            q if q.contains("/proc/[0-9]*/cmdline") => fake::shell("", 0),
            other => Reply::Fail(format!("unexpected {other}")),
        })
        .await;
        let dev = Device { serial: "S".into() };
        with_server(f.addr, async {
            let mut s = dev.scrcpy(&JarFile::unverified(&jar), ScrcpyOptions::default()).await.unwrap();
            assert!(s.alive());
            assert_eq!(s.max_bitrate(), FULL_BITRATE);
            let feed = s.feed().unwrap();
            assert_eq!(feed.size(), (1080, 2400));
            let mut frames = feed.subscribe().unwrap();

            // a tap in a half-size screen lands at the same place in the video's pixels
            s.tap(270.0, 600.0, (540, 1200)).await.unwrap();
            s.keycode(3, 0).await.unwrap();
            s.text("hi").await.unwrap();
            s.paste("你好").await.unwrap();
            assert_eq!(s.clipboard().await.unwrap(), "剪贴板 text");

            let k = frames.recv().await.unwrap();
            assert!(k.key && k.config && k.data.starts_with(CONFIG));
            assert_eq!(h264_codec(&k.data).as_deref(), Some("avc1.640028"));
            let p = frames.recv().await.unwrap();
            assert!(!p.key);
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(feed.size(), (2400, 1080), "the size follows the new session");

            // coordinates for the old orientation are refused rather than sent distorted
            assert!(matches!(s.tap(10.0, 10.0, (1080, 2400)).await, Err(DeviceError::Refused(_))));

            feed.request_keyframe();
            tokio::time::sleep(Duration::from_millis(50)).await;

            // the video ends: subscribers hear it, the feed can't be subscribed any more
            assert!(matches!(frames.recv().await, Err(broadcast::error::RecvError::Closed)));
            assert!(feed.subscribe().is_none());
            assert!(!s.alive());
            s.close().await;
        })
        .await;

        let got = received.lock().unwrap().clone();
        let mut expect = Vec::new();
        let down = encode_touch(0, POINTER_ID_FINGER, 540, 1200, 1080, 2400, 1.0, 0, 0);
        let up = encode_touch(1, POINTER_ID_FINGER, 540, 1200, 1080, 2400, 0.0, 0, 0);
        expect.extend(down);
        expect.extend(up);
        expect.extend(encode_keycode(0, 3, 0, 0));
        expect.extend(encode_keycode(1, 3, 0, 0));
        expect.extend(encode_text("hi"));
        expect.extend(encode_set_clipboard(1, true, "你好"));
        expect.extend(encode_get_clipboard());
        expect.push(TYPE_RESET_VIDEO);
        assert_eq!(got, expect);
        let reqs = f.requests();
        assert!(reqs.iter().any(|r| r.contains("/proc/[0-9]*/cmdline")), "close kills the server");
        let pushed = &f.log.lock().unwrap().pushed;
        assert_eq!(pushed[0].0, "/data/local/tmp/android-control-scrcpy-server-v5.0.1.jar,33188");
        let _ = std::fs::remove_file(&jar);
    }

    #[tokio::test]
    async fn a_server_that_exits_reports_its_output() {
        let jar = std::env::temp_dir().join(format!("actl-test-scrcpy-exit-{}.jar", std::process::id()));
        std::fs::write(&jar, b"fake jar").unwrap();
        let f = fake::start(|req| match req {
            q if q.ends_with(":features") => Reply::Message("shell_v2".into()),
            "sync:" => Reply::Sync,
            q if q.starts_with("shell,v2,raw:CLASSPATH=") => Reply::Shell {
                out: String::new(),
                err: "[server] ERROR: The server version (5.0) does not match the client (5.0.1)\n".into(),
                code: 1,
            },
            q if q.starts_with("localabstract:") => Reply::Raw(Vec::new()),
            q if q.contains("cmdline") => fake::shell("", 0),
            other => Reply::Fail(format!("unexpected {other}")),
        })
        .await;
        let dev = Device { serial: "S".into() };
        let e = with_server(
            f.addr,
            dev.scrcpy(&JarFile::unverified(&jar), ScrcpyOptions { video: false, ..Default::default() }),
        )
        .await
        .unwrap_err();
        assert!(matches!(&e, DeviceError::Scrcpy(m) if m.contains("does not match")), "{e:?}");
        // the user's own jar is pushed every time, without asking the phone what it has
        assert_eq!(f.log.lock().unwrap().pushed.len(), 1);
        assert!(f.requests().iter().all(|r| !r.contains("sha256sum") && !r.contains("stat ")), "{:?}", f.requests());
        let _ = std::fs::remove_file(&jar);
    }
}
