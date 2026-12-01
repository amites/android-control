//! The adb server's wire protocol, spoken directly over TCP (default `127.0.0.1:5037`).
//!
//! A request is four lowercase hex digits giving the payload length, then the payload (`000chost:version`). The
//! server answers `OKAY`, or `FAIL` followed by a hex length and a message. Host queries (`host:devices-l`,
//! `host-serial:<s>:features`) then send one length-prefixed message; `host:transport:<serial>` switches the same
//! socket over to that device, after which a second request names a device service (`shell,v2,raw:…`, `exec:…`,
//! `sync:`, `localabstract:…`) and the socket carries that service's bytes.
//!
//! The `adb` binary is only spawned to start the server when nothing listens on the port (`adb start-server`):
//! the server keeps the USB connection and the RSA key, and other tools (Android Studio, scrcpy) share it.
//!
//! Every call has a time limit (`crate::limit`) so a stuck device can't hold the caller.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::{ConnState, DeviceError, QUERY, Result, UsbDevice, limit};

/// The port the adb server listens on unless `ANDROID_ADB_SERVER_PORT` says otherwise (the real adb honours it too)
pub const DEFAULT_PORT: u16 = 5037;
/// Environment variable with the adb server's port, shared with the real `adb`
pub const PORT_ENV: &str = "ANDROID_ADB_SERVER_PORT";
/// Environment variable naming the `adb` binary to start the server with
pub const ADB_ENV: &str = "ACTL_ADB";

/// `adb start-server` waits until the server answers; a cold start (key generation, USB scan) takes a few seconds
const START_SERVER: Duration = Duration::from_secs(20);
/// Largest chunk of one sync `DATA` packet (`SYNC_DATA_MAX` in adb)
const SYNC_DATA_MAX: usize = 64 * 1024;
/// File type bits adb's own client sends with the mode of a pushed regular file (`S_IFREG`)
const S_IFREG: u32 = 0o100000;
/// Marker the shell protocol v1 fallback prints after the command to learn its exit code
const RC_MARKER: &str = "__actl_rc=";

// shell protocol v2 packet ids (adb `shell_protocol.h`)
const SHELL_STDOUT: u8 = 1;
const SHELL_STDERR: u8 = 2;
const SHELL_EXIT: u8 = 3;
const SHELL_CLOSE_STDIN: u8 = 4;

const OKAY: &[u8; 4] = b"OKAY";
const FAIL: &[u8; 4] = b"FAIL";

tokio::task_local! {
    /// The adb server to talk to instead of the default one: tests point it at a fake server in the same process
    static SERVER: SocketAddr;
}

/// The adb server's address: an override set with [`with_server`], else `127.0.0.1` and `ANDROID_ADB_SERVER_PORT`
/// (or 5037)
pub(crate) fn server_addr() -> SocketAddr {
    SERVER.try_with(|a| *a).unwrap_or_else(|_| default_addr())
}

fn default_addr() -> SocketAddr {
    let port = std::env::var(PORT_ENV).ok().and_then(|p| p.trim().parse().ok()).unwrap_or(DEFAULT_PORT);
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// Runs `f` against the adb server at `addr` (a session's clean-up keeps the server it was opened with). Tests use it
/// for an in-process fake server (`fake`, also for other crates' tests through the `test-support` feature); it also
/// never spawns `adb start-server`, since that would start a real server somewhere else
pub async fn with_server<F: std::future::Future>(addr: SocketAddr, f: F) -> F::Output {
    SERVER.scope(addr, f).await
}

fn overridden() -> bool {
    SERVER.try_with(|_| ()).is_ok()
}

/// The `adb` binary: `ACTL_ADB`, else `adb` on `PATH`, else the usual SDK and Homebrew locations
pub(crate) fn binary() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(ADB_ENV).filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let exe = format!("adb{}", std::env::consts::EXE_SUFFIX);
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|d| d.join(&exe)).collect::<Vec<_>>())
        .unwrap_or_default();
    let sdk = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|d| PathBuf::from(d).join("platform-tools").join(&exe));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let usual = home
        .iter()
        .flat_map(|h| [h.join("Library/Android/sdk/platform-tools"), h.join("Android/Sdk/platform-tools")])
        .chain([PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin")])
        .map(|d| d.join(&exe));
    on_path.into_iter().chain(sdk).chain(usual).find(|p| p.is_file())
}

/// Serialises starting the server: several calls failing at once must not spawn several `adb start-server`
static STARTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A connection to the adb server, starting it (once) when nothing listens
async fn connect() -> Result<TcpStream> {
    let addr = server_addr();
    match TcpStream::connect(addr).await {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused && !overridden() => {
            let _one = STARTING.lock().await;
            // someone else may have started it while this call waited for the lock
            if let Ok(s) = TcpStream::connect(addr).await {
                return Ok(s);
            }
            start_server().await?;
            TcpStream::connect(addr).await.map_err(|e| DeviceError::AdbUnavailable(e.to_string()))
        }
        Err(e) => Err(DeviceError::AdbUnavailable(e.to_string())),
    }
}

async fn start_server() -> Result<()> {
    let Some(adb) = binary() else {
        return Err(DeviceError::AdbUnavailable(
            actl_l10n::tr!(
                "没找到 adb：装上 Android SDK Platform-Tools，或者用 ACTL_ADB 指定它的路径",
                "adb not found: install the Android SDK Platform-Tools, or point ACTL_ADB at it"
            )
            .to_owned(),
        ));
    };
    tracing::info!("{}", actl_l10n::log_trf!("启动 adb 服务：{}", "Starting the adb server: {}", adb.display()));
    let mut cmd = tokio::process::Command::new(&adb);
    cmd.arg("start-server").stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(START_SERVER, cmd.output())
        .await
        .map_err(|_| DeviceError::AdbUnavailable(format!("{} start-server: timed out", adb.display())))?
        .map_err(|e| DeviceError::AdbUnavailable(format!("{}: {e}", adb.display())))?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        return Err(DeviceError::AdbUnavailable(format!("{} start-server: {}", adb.display(), text.trim())));
    }
    Ok(())
}

/// `payload` framed as a request: four hex digits of length, then the bytes
pub(crate) fn encode_request(payload: &str) -> Result<Vec<u8>> {
    if payload.len() > 0xffff {
        return Err(DeviceError::InvalidInput(actl_l10n::text!("adb 请求太长", "adb request too long")));
    }
    let mut out = format!("{:04x}", payload.len()).into_bytes();
    out.extend_from_slice(payload.as_bytes());
    Ok(out)
}

async fn send<S: AsyncWrite + Unpin>(s: &mut S, payload: &str) -> Result<()> {
    s.write_all(&encode_request(payload)?).await?;
    Ok(())
}

/// Reads `OKAY`, or turns `FAIL <message>` into an error
async fn status<S: AsyncRead + Unpin>(s: &mut S) -> Result<()> {
    let mut word = [0u8; 4];
    s.read_exact(&mut word).await?;
    match &word {
        OKAY => Ok(()),
        FAIL => Err(fail_error(read_message(s).await?)),
        other => Err(DeviceError::Adb(format!("unexpected reply {:?}", String::from_utf8_lossy(other)))),
    }
}

/// One hex-length-prefixed message
async fn read_message<S: AsyncRead + Unpin>(s: &mut S) -> Result<String> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len).await?;
    let len = std::str::from_utf8(&len)
        .ok()
        .and_then(|l| usize::from_str_radix(l, 16).ok())
        .ok_or_else(|| DeviceError::Adb(format!("bad length {:?}", String::from_utf8_lossy(&len))))?;
    let mut buf = vec![0u8; len];
    s.read_exact(&mut buf).await?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// A `FAIL` message from the server, as the error callers can act on
pub(crate) fn fail_error(msg: String) -> DeviceError {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("unauthorized") {
        DeviceError::Unauthorized
    } else if lower.contains("device offline") {
        DeviceError::Offline
    } else if (lower.starts_with("device '") && lower.contains("' not found"))
        || lower.contains("no devices/emulators found")
        || lower.contains("device not found")
    {
        DeviceError::NotConnected
    } else {
        DeviceError::Adb(msg)
    }
}

/// A host query answered by one message (`host:devices-l`, `host-serial:<s>:features`)
async fn host_query(request: &str) -> Result<String> {
    let mut s = connect().await?;
    send(&mut s, request).await?;
    status(&mut s).await?;
    read_message(&mut s).await
}

/// A host service that keeps sending (`host:track-devices-l`), after its `OKAY`
pub(crate) async fn open_host(request: &str) -> Result<TcpStream> {
    let mut s = connect().await?;
    send(&mut s, request).await?;
    status(&mut s).await?;
    Ok(s)
}

/// A stream to `service` on the device (`localabstract:…`, `exec:…`, `sync:`…), after the server said `OKAY` to both
/// the transport switch and the service. Opening it is limited to [`QUERY`]; reads and writes on it are not
pub async fn open(serial: &str, service: &str) -> Result<TcpStream> {
    limit(actl_l10n::textf!("打开 {}", "open {}", short(service)), QUERY, open_now(serial, service)).await
}

async fn open_now(serial: &str, service: &str) -> Result<TcpStream> {
    let mut s = connect().await?;
    s.set_nodelay(true)?;
    send(&mut s, &format!("host:transport:{serial}")).await?;
    status(&mut s).await?;
    send(&mut s, service).await?;
    status(&mut s).await?;
    Ok(s)
}

/// Every device the server lists
pub(crate) async fn devices() -> Result<Vec<UsbDevice>> {
    let text = limit(actl_l10n::text!("列出设备", "list devices"), QUERY, host_query("host:devices-l")).await?;
    Ok(parse_devices(&text))
}

/// Keys adb prints after the state in the long listing (`usb:` is the device path of a cable connection)
const LISTING_KEYS: [&str; 5] = ["usb:", "product:", "model:", "device:", "transport_id:"];
/// What adb prints for a device without a serial number (it contains spaces, so it is matched whole)
const NO_SERIAL: &str = "(no serial number)";

/// Parses `host:devices-l` (and each `host:track-devices-l` message):
/// `<serial padded to 22> <state> [usb:<path>] [product:<p>] [model:<m>] [device:<d>] transport_id:<n>`.
/// The state is several words for `no permissions (…); see [<url>]`, so it runs up to the first known key
pub(crate) fn parse_devices(text: &str) -> Vec<UsbDevice> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() || line.starts_with('*') || line.starts_with("List of devices") {
            continue;
        }
        let (serial, rest) = match line.strip_prefix(NO_SERIAL) {
            Some(rest) => (NO_SERIAL.to_owned(), rest),
            None => {
                let mut it = line.splitn(2, char::is_whitespace);
                (it.next().unwrap_or_default().to_owned(), it.next().unwrap_or_default())
            }
        };
        let mut state_words = Vec::new();
        let (mut model, mut usb, mut transport_id) = (String::new(), false, 0u64);
        let mut in_state = true;
        for tok in rest.split_whitespace() {
            if in_state && !LISTING_KEYS.iter().any(|k| tok.starts_with(k)) {
                state_words.push(tok);
                continue;
            }
            in_state = false;
            if tok.starts_with("usb:") {
                usb = true;
            } else if let Some(m) = tok.strip_prefix("model:") {
                model = m.to_owned();
            } else if let Some(id) = tok.strip_prefix("transport_id:") {
                transport_id = id.parse().unwrap_or(0);
            }
        }
        if serial.is_empty() || state_words.is_empty() {
            continue;
        }
        let state = match state_words.join(" ").as_str() {
            "device" => ConnState::Device,
            "unauthorized" => ConnState::Unauthorized,
            "offline" => ConnState::Offline,
            other => ConnState::Other(other.to_owned()),
        };
        out.push(UsbDevice { serial, state, transport_id, model, usb });
    }
    out
}

/// Whether the device's adbd speaks shell protocol v2 (Android 7+), from `host-serial:<s>:features`. Cached per
/// serial: features only change with an adbd update, and asking costs a round trip on every command
async fn shell_v2(serial: &str) -> Result<bool> {
    static CACHE: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
    if let Some(v) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|c| c.get(serial).copied()) {
        return Ok(v);
    }
    let features = host_query(&format!("host-serial:{serial}:features")).await?;
    let v = features.split(',').any(|f| f.trim() == "shell_v2");
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(serial.to_owned(), v);
    Ok(v)
}

/// The start of `s` for messages (commands can be whole scripts)
fn short(s: &str) -> String {
    const MAX: usize = 60;
    match s.char_indices().nth(MAX) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}

/// Runs `cmd` with `sh -c` and returns its exit code and stdout (with stderr appended when the code isn't 0)
pub(crate) async fn shell(serial: &str, cmd: &str, d: Duration) -> Result<(i32, String)> {
    limit(actl_l10n::textf!("在手机上运行 {}", "run on the phone: {}", short(cmd)), d, shell_any(serial, cmd)).await
}

async fn shell_any(serial: &str, cmd: &str) -> Result<(i32, String)> {
    if shell_v2(serial).await? { shell_v2_run(serial, cmd).await } else { shell_v1_run(serial, cmd).await }
}

/// [`shell`] for a command whose text must never be shown: what it types (a lock screen PIN, a password an agent
/// enters in an app). Returns the exit code only: the command's output is dropped unread, since `input` echoes its
/// arguments in its usage error. Every error names `what` instead of the command (a time limit, a failure, an `adb`
/// message, which could quote the service request), and nothing about it is logged at any level
pub(crate) async fn shell_redacted(serial: &str, cmd: &str, d: Duration, what: &actl_l10n::Text) -> Result<i32> {
    match limit(what.clone(), d, shell_any(serial, cmd)).await {
        Ok((code, _output)) => Ok(code),
        Err(e) => Err(redact(e, what)),
    }
}

/// `e` with nothing in it that can come from the command: errors that are about the connection alone are kept (they
/// say what to do: plug in, allow debugging), every other one says only `what` failed
pub(crate) fn redact(e: DeviceError, what: &actl_l10n::Text) -> DeviceError {
    match e {
        e @ (DeviceError::NotConnected
        | DeviceError::Unauthorized
        | DeviceError::Offline
        | DeviceError::AdbUnavailable(_)) => e,
        DeviceError::Timeout(_) => DeviceError::Timeout(what.clone()),
        // an I/O error's own message is the system's (no command in it); only its kind is kept to be sure
        DeviceError::Io(io) => DeviceError::Io(std::io::Error::from(io.kind())),
        DeviceError::Shell { code, .. } => DeviceError::Shell { code, output: what.to_string() },
        _ => DeviceError::Adb(what.to_string()),
    }
}

/// Overwrites the bytes of a string that held a secret before it is freed (best effort: copies made on the way, in
/// the request buffer sent to the adb server, are not reached)
pub(crate) fn wipe(s: String) {
    let mut bytes = s.into_bytes();
    bytes.iter_mut().for_each(|b| *b = 0);
    std::hint::black_box(&bytes);
}

async fn shell_v2_run(serial: &str, cmd: &str) -> Result<(i32, String)> {
    let mut s = open_now(serial, &format!("shell,v2,raw:{cmd}")).await?;
    // without it the command's stdin stays open, and anything reading it (pm, cat…) waits forever
    s.write_all(&[SHELL_CLOSE_STDIN, 0, 0, 0, 0]).await?;
    let (code, stdout, stderr) = read_shell_v2(&mut s).await?;
    Ok((code, join_output(code, &stdout, &stderr)))
}

/// stdout, then stderr when the command failed (that's where the reason usually is)
fn join_output(code: i32, stdout: &[u8], stderr: &[u8]) -> String {
    let mut out = String::from_utf8_lossy(stdout).into_owned();
    if code != 0 && !stderr.is_empty() {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&String::from_utf8_lossy(stderr));
    }
    out
}

/// Reads shell v2 packets (1-byte id, u32 LE length, data) up to the exit packet
pub(crate) async fn read_shell_v2<S: AsyncRead + Unpin>(s: &mut S) -> Result<(i32, Vec<u8>, Vec<u8>)> {
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    loop {
        let Some((id, data)) = read_shell_packet(s).await? else {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        };
        match id {
            SHELL_STDOUT => stdout.extend_from_slice(&data),
            SHELL_STDERR => stderr.extend_from_slice(&data),
            SHELL_EXIT => return Ok((i32::from(data.first().copied().unwrap_or(0)), stdout, stderr)),
            _ => {}
        }
    }
}

/// One shell v2 packet, `None` at the end of the stream
pub(crate) async fn read_shell_packet<S: AsyncRead + Unpin>(s: &mut S) -> Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 5];
    match s.read_exact(&mut head).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    let mut data = vec![0u8; len];
    s.read_exact(&mut data).await?;
    Ok(Some((head[0], data)))
}

/// Encodes a shell v2 packet
#[allow(dead_code)]
pub fn shell_packet(id: u8, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + data.len());
    out.push(id);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

/// Old adbd (Android 6 and earlier) has only `shell:`: no separate stderr, no exit code. The command runs in a
/// subshell (so its own `exit` can't skip the marker), then prints the marker with `$?`. Its output may have CRLF
/// line ends (a pty)
async fn shell_v1_run(serial: &str, cmd: &str) -> Result<(i32, String)> {
    let mut s = open_now(serial, &format!("shell:({cmd}); printf '\\n{RC_MARKER}%s\\n' $?")).await?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await?;
    Ok(parse_v1_output(&String::from_utf8_lossy(&raw)))
}

pub(crate) fn parse_v1_output(raw: &str) -> (i32, String) {
    let text = raw.replace("\r\n", "\n");
    let marker = format!("\n{RC_MARKER}");
    match text.rfind(&marker) {
        Some(at) => {
            let code = text[at + marker.len()..].trim().parse().unwrap_or(-1);
            (code, text[..at].to_owned())
        }
        // the connection ended before the marker: the command was killed
        None => (-1, text),
    }
}

/// Raw stdout of `cmd` (`exec:`), up to the end of the stream
pub(crate) async fn exec(serial: &str, cmd: &str, d: Duration) -> Result<Vec<u8>> {
    limit(actl_l10n::textf!("在手机上运行 {}", "run on the phone: {}", short(cmd)), d, async {
        let mut s = open_now(serial, &format!("exec:{cmd}")).await?;
        let mut out = Vec::new();
        s.read_to_end(&mut out).await?;
        Ok(out)
    })
    .await
}

/// Time a push may take: generous for USB 2 (about 30 MB/s in practice), plus the fixed cost of the round trips
pub(crate) fn transfer_limit(bytes: usize) -> Duration {
    QUERY + Duration::from_secs((bytes / (1024 * 1024)) as u64)
}

/// Writes `data` to `remote` with permissions `mode` (sync `SEND`, `DATA`…, `DONE`)
pub(crate) async fn push(serial: &str, data: &[u8], remote: &str, mode: u32) -> Result<()> {
    limit(actl_l10n::textf!("把文件传到手机 {}", "push the file to {}", remote), transfer_limit(data.len()), async {
        let mut s = open_now(serial, "sync:").await?;
        sync_send(&mut s, data, remote, mode).await
    })
    .await
}

/// The client side of one sync `SEND`, then `QUIT`
pub(crate) async fn sync_send<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    data: &[u8],
    remote: &str,
    mode: u32,
) -> Result<()> {
    let spec = format!("{remote},{}", S_IFREG | (mode & 0o7777));
    s.write_all(&sync_header(b"SEND", spec.len())).await?;
    s.write_all(spec.as_bytes()).await?;
    for chunk in data.chunks(SYNC_DATA_MAX) {
        s.write_all(&sync_header(b"DATA", chunk.len())).await?;
        s.write_all(chunk).await?;
    }
    let mtime =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0);
    s.write_all(b"DONE").await?;
    s.write_all(&mtime.to_le_bytes()).await?;
    s.flush().await?;
    let mut head = [0u8; 8];
    s.read_exact(&mut head).await?;
    let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
    match &head[..4] {
        b"OKAY" => {}
        b"FAIL" => {
            let mut msg = vec![0u8; len];
            s.read_exact(&mut msg).await?;
            return Err(DeviceError::Adb(String::from_utf8_lossy(&msg).into_owned()));
        }
        other => return Err(DeviceError::Adb(format!("sync: unexpected reply {:?}", String::from_utf8_lossy(other)))),
    }
    s.write_all(&sync_header(b"QUIT", 0)).await?;
    Ok(())
}

/// The longest remote path sync takes (adb's own limit)
const SYNC_PATH_MAX: usize = 1024;
/// Longest `FAIL` message read from a sync stream
const SYNC_MESSAGE_MAX: usize = 4096;

/// Copies `remote` from the phone into `out` (sync `RECV`), returning the bytes copied. Binary safe and streamed: the
/// file is never held whole in memory. `size_hint` (the file's size, 0 when unknown) sets the time limit
pub(crate) async fn pull<W: AsyncWrite + Unpin>(
    serial: &str,
    remote: &str,
    out: &mut W,
    size_hint: u64,
) -> Result<u64> {
    let bytes = usize::try_from(size_hint).unwrap_or(usize::MAX);
    limit(actl_l10n::textf!("从手机取文件 {}", "pull {} from the phone", remote), transfer_limit(bytes), async {
        let mut s = open_now(serial, "sync:").await?;
        sync_recv(&mut s, remote, out).await
    })
    .await
}

/// The client side of one sync `RECV`, then `QUIT`: `DATA` packets until `DONE`, or `FAIL` with a message
pub(crate) async fn sync_recv<S: AsyncRead + AsyncWrite + Unpin, W: AsyncWrite + Unpin>(
    s: &mut S,
    remote: &str,
    out: &mut W,
) -> Result<u64> {
    if remote.is_empty() || remote.len() > SYNC_PATH_MAX || remote.contains('\0') {
        return Err(DeviceError::InvalidInput(actl_l10n::text!("手机上的路径无效", "invalid path on the phone")));
    }
    s.write_all(&sync_header(b"RECV", remote.len())).await?;
    s.write_all(remote.as_bytes()).await?;
    s.flush().await?;
    let mut total = 0u64;
    let mut chunk = Vec::new();
    loop {
        let mut head = [0u8; 8];
        s.read_exact(&mut head).await?;
        let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        match &head[..4] {
            b"DATA" => {
                if len > SYNC_DATA_MAX {
                    return Err(DeviceError::Adb(format!("sync: DATA packet of {len} bytes")));
                }
                chunk.resize(len, 0);
                s.read_exact(&mut chunk).await?;
                out.write_all(&chunk).await?;
                total += len as u64;
            }
            // the length of `DONE` is unused
            b"DONE" => break,
            b"FAIL" => {
                let mut msg = vec![0u8; len.min(SYNC_MESSAGE_MAX)];
                s.read_exact(&mut msg).await?;
                return Err(DeviceError::Adb(String::from_utf8_lossy(&msg).into_owned()));
            }
            other => {
                return Err(DeviceError::Adb(format!("sync: unexpected reply {:?}", String::from_utf8_lossy(other))));
            }
        }
    }
    out.flush().await?;
    // the file is complete either way; the phone only needs to be told we are done
    let _ = s.write_all(&sync_header(b"QUIT", 0)).await;
    Ok(total)
}

fn sync_header(id: &[u8; 4], len: usize) -> [u8; 8] {
    let mut h = [0u8; 8];
    h[..4].copy_from_slice(id);
    h[4..].copy_from_slice(&(len as u32).to_le_bytes());
    h
}

/// `s` as one word for `sh`: as is when it has nothing the shell would interpret, else in single quotes
pub(crate) fn quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':' | '=' | '@' | '+' | ',' | '%')
        });
    if plain { s.to_owned() } else { format!("'{}'", s.replace('\'', "'\\''")) }
}

/// Reads a local file for streaming to the phone, with its size
#[allow(dead_code)]
pub(crate) async fn local_file(path: &Path) -> Result<(tokio::fs::File, u64)> {
    let f = tokio::fs::File::open(path).await?;
    let len = f.metadata().await?.len();
    Ok((f, len))
}

/// An in-process fake adb server for tests: answers each request with what a handler returns for its service
#[cfg(any(test, feature = "test-support"))]
pub mod fake {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    pub type Custom = Arc<dyn Fn(TcpStream) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

    pub enum Reply {
        /// `FAIL` with this message
        Fail(String),
        /// `OKAY` and one length-prefixed message (host queries)
        Message(String),
        /// `OKAY` and several messages (`track-devices`), then the end of the stream
        Messages(Vec<String>),
        /// `OKAY`, then shell v2 packets for this output and exit code
        Shell { out: String, err: String, code: u8 },
        /// `OKAY`, then these bytes and the end of the stream (`exec:`, `shell:`)
        Raw(Vec<u8>),
        /// `OKAY`, then act as the sync service: pushed files are recorded
        Sync,
        /// `OKAY`, read what the client sends until it stops writing, record it, then send these bytes
        Stdin(Vec<u8>),
        /// `OKAY`, then the stream is handed to this function
        Custom(Custom),
    }

    pub fn shell(out: &str, code: u8) -> Reply {
        Reply::Shell { out: out.into(), err: String::new(), code }
    }

    #[derive(Default)]
    pub struct Log {
        /// Every request, in order (`host:transport:X`, then the service)
        pub requests: Vec<String>,
        /// Files pushed through sync: (path,mode spec, contents)
        pub pushed: Vec<(String, Vec<u8>)>,
        /// What clients wrote for [`Reply::Stdin`]
        pub stdin: Vec<Vec<u8>>,
        /// Files the sync service hands out (`RECV`): path → contents. Set before the client asks
        pub served: std::collections::HashMap<String, Vec<u8>>,
    }

    pub struct Fake {
        pub addr: std::net::SocketAddr,
        pub log: Arc<Mutex<Log>>,
    }

    impl Fake {
        pub fn requests(&self) -> Vec<String> {
            self.log.lock().unwrap().requests.clone()
        }
    }

    /// Starts the fake server; `handler` gets each service request (after the transport switch, which is answered
    /// `OKAY` by itself) and host query
    pub async fn start(handler: impl Fn(&str) -> Reply + Send + Sync + 'static) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let log = Arc::new(Mutex::new(Log::default()));
        let handler = Arc::new(handler);
        let l = log.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                let (h, l) = (handler.clone(), l.clone());
                tokio::spawn(async move {
                    let _ = serve(s, h, l).await;
                });
            }
        });
        Fake { addr, log }
    }

    async fn read_request(s: &mut TcpStream) -> std::io::Result<String> {
        let mut len = [0u8; 4];
        s.read_exact(&mut len).await?;
        let len = usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
        let mut buf = vec![0u8; len];
        s.read_exact(&mut buf).await?;
        Ok(String::from_utf8(buf).unwrap())
    }

    fn message(text: &str) -> Vec<u8> {
        let mut out = format!("{:04x}", text.len()).into_bytes();
        out.extend_from_slice(text.as_bytes());
        out
    }

    async fn serve(
        mut s: TcpStream,
        handler: Arc<impl Fn(&str) -> Reply>,
        log: Arc<Mutex<Log>>,
    ) -> std::io::Result<()> {
        let mut req = read_request(&mut s).await?;
        log.lock().unwrap().requests.push(req.clone());
        if req.starts_with("host:transport:") {
            s.write_all(b"OKAY").await?;
            req = read_request(&mut s).await?;
            log.lock().unwrap().requests.push(req.clone());
        }
        let reply = handler(&req);
        if let Reply::Fail(msg) = &reply {
            s.write_all(b"FAIL").await?;
            s.write_all(&message(msg)).await?;
            return Ok(());
        }
        s.write_all(b"OKAY").await?;
        match reply {
            Reply::Fail(_) => unreachable!(),
            Reply::Message(m) => s.write_all(&message(&m)).await?,
            Reply::Messages(ms) => {
                for m in ms {
                    s.write_all(&message(&m)).await?;
                }
            }
            Reply::Shell { out, err, code } => {
                // the client closes stdin first
                let mut close = [0u8; 5];
                s.read_exact(&mut close).await?;
                assert_eq!(close[0], super::SHELL_CLOSE_STDIN);
                if !out.is_empty() {
                    s.write_all(&super::shell_packet(super::SHELL_STDOUT, out.as_bytes())).await?;
                }
                if !err.is_empty() {
                    s.write_all(&super::shell_packet(super::SHELL_STDERR, err.as_bytes())).await?;
                }
                s.write_all(&super::shell_packet(super::SHELL_EXIT, &[code])).await?;
            }
            Reply::Raw(bytes) => s.write_all(&bytes).await?,
            Reply::Stdin(answer) => {
                let mut got = Vec::new();
                // `cmd package install -S <n>` reads exactly n bytes; the client doesn't close its side
                let want = req.rsplit(' ').next().and_then(|n| n.parse::<usize>().ok());
                match want {
                    Some(n) if req.contains(" -S ") => {
                        got.resize(n, 0);
                        s.read_exact(&mut got).await?;
                    }
                    _ => {
                        s.read_to_end(&mut got).await?;
                    }
                }
                log.lock().unwrap().stdin.push(got);
                s.write_all(&answer).await?;
            }
            Reply::Sync => loop {
                let mut head = [0u8; 8];
                s.read_exact(&mut head).await?;
                let len = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
                match &head[..4] {
                    b"SEND" => {
                        let mut spec = vec![0u8; len];
                        s.read_exact(&mut spec).await?;
                        let mut data = Vec::new();
                        loop {
                            let mut h = [0u8; 8];
                            s.read_exact(&mut h).await?;
                            let n = u32::from_le_bytes(h[4..].try_into().unwrap()) as usize;
                            match &h[..4] {
                                b"DATA" => {
                                    assert!(n <= super::SYNC_DATA_MAX);
                                    let mut chunk = vec![0u8; n];
                                    s.read_exact(&mut chunk).await?;
                                    data.extend(chunk);
                                }
                                b"DONE" => break,
                                other => panic!("unexpected sync packet {other:?}"),
                            }
                        }
                        log.lock().unwrap().pushed.push((String::from_utf8(spec).unwrap(), data));
                        s.write_all(b"OKAY\0\0\0\0").await?;
                    }
                    b"RECV" => {
                        let mut path = vec![0u8; len];
                        s.read_exact(&mut path).await?;
                        let served = log.lock().unwrap().served.get(&String::from_utf8(path).unwrap()).cloned();
                        match served {
                            Some(data) => {
                                for chunk in data.chunks(super::SYNC_DATA_MAX) {
                                    s.write_all(&super::sync_header(b"DATA", chunk.len())).await?;
                                    s.write_all(chunk).await?;
                                }
                                s.write_all(b"DONE\0\0\0\0").await?;
                            }
                            None => {
                                let msg = b"No such file or directory";
                                s.write_all(&super::sync_header(b"FAIL", msg.len())).await?;
                                s.write_all(msg).await?;
                            }
                        }
                    }
                    b"QUIT" => break,
                    other => panic!("unexpected sync request {other:?}"),
                }
            },
            Reply::Custom(f) => f(s).await,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{self, Reply};
    use super::*;

    const SERIAL: &str = "R58M12345";

    #[test]
    fn requests_are_framed_with_four_hex_digits() {
        assert_eq!(encode_request("host:version").unwrap(), b"000chost:version");
        assert_eq!(encode_request("").unwrap(), b"0000");
        assert_eq!(&encode_request(&"x".repeat(300)).unwrap()[..4], b"012c");
        assert!(encode_request(&"x".repeat(70_000)).is_err());
    }

    #[test]
    fn devices_l_parses_every_state() {
        let text = "\
emulator-5554          device product:sdk_gphone64_arm64 model:sdk_gphone64_arm64 device:emu64a transport_id:1
R58M12345              unauthorized usb:1-1 transport_id:7
0a1b2c3d               offline usb:336592896X transport_id:8
HT7A1B234567           device usb:1-2 product:shiba model:Pixel_8 device:shiba transport_id:12
192.168.1.20:5555      device product:OnePlus8 model:IN2013 device:OnePlus8 transport_id:13
5200abcd               no permissions (missing udev rules? user is in the plugdev group); see [http://developer.android.com/tools/device.html] usb:3-1 transport_id:14
ZY22ABCD               authorizing usb:1-3 transport_id:15
(no serial number)     recovery usb:2-1 transport_id:16
";
        let d = parse_devices(text);
        assert_eq!(d.len(), 8);
        assert_eq!(
            d[0],
            UsbDevice {
                serial: "emulator-5554".into(),
                state: ConnState::Device,
                transport_id: 1,
                model: "sdk_gphone64_arm64".into(),
                usb: false
            }
        );
        assert_eq!(
            d[1],
            UsbDevice {
                serial: SERIAL.into(),
                state: ConnState::Unauthorized,
                transport_id: 7,
                model: String::new(),
                usb: true
            }
        );
        assert_eq!(d[2].state, ConnState::Offline);
        assert!(d[2].usb);
        assert_eq!((d[3].model.as_str(), d[3].transport_id, d[3].usb), ("Pixel_8", 12, true));
        assert!(!d[4].usb);
        assert_eq!(d[4].serial, "192.168.1.20:5555");
        assert!(
            matches!(&d[5].state, ConnState::Other(s) if s.starts_with("no permissions") && s.ends_with("device.html]"))
        );
        assert_eq!(d[5].transport_id, 14);
        assert_eq!(d[6].state, ConnState::Other("authorizing".into()));
        assert_eq!((d[7].serial.as_str(), &d[7].state), (NO_SERIAL, &ConnState::Other("recovery".into())));
        assert!(parse_devices("").is_empty());
        assert!(parse_devices("\n").is_empty());
    }

    #[test]
    fn fail_messages_map_to_errors_callers_act_on() {
        let unauth = "device unauthorized.\nThis adb server's $ADB_VENDOR_KEYS is not set\nTry 'adb kill-server' if that seems wrong.\nOtherwise check for a confirmation dialog on your device.";
        assert!(matches!(fail_error(unauth.into()), DeviceError::Unauthorized));
        assert!(matches!(fail_error("device offline".into()), DeviceError::Offline));
        assert!(matches!(fail_error("device 'R58M' not found".into()), DeviceError::NotConnected));
        assert!(matches!(fail_error("no devices/emulators found".into()), DeviceError::NotConnected));
        assert!(matches!(fail_error("closed".into()), DeviceError::Adb(m) if m == "closed"));
    }

    #[test]
    fn v1_output_gives_the_exit_code_from_the_marker() {
        assert_eq!(parse_v1_output("hello\r\nworld\r\n\r\n__actl_rc=0\r\n"), (0, "hello\nworld\n".into()));
        assert_eq!(parse_v1_output("no newline\n__actl_rc=127\n"), (127, "no newline".into()));
        assert_eq!(parse_v1_output("killed"), (-1, "killed".into()));
    }

    #[test]
    fn quoting_leaves_plain_words_and_wraps_the_rest() {
        assert_eq!(quote("com.android.chrome"), "com.android.chrome");
        assert_eq!(quote("/data/local/tmp/x.apk"), "/data/local/tmp/x.apk");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), "'it'\\''s'");
        assert_eq!(quote(""), "''");
        assert_eq!(quote("$(reboot)"), "'$(reboot)'");
    }

    #[tokio::test]
    async fn shell_v2_round_trip_with_exit_code_and_stderr() {
        let f = fake::start(|req| match req {
            r if r.ends_with(":features") => Reply::Message("cmd,shell_v2,stat_v2,ls_v2".into()),
            "shell,v2,raw:echo hi" => fake::shell("hi\n", 0),
            "shell,v2,raw:false" => Reply::Shell { out: "partial".into(), err: "boom\n".into(), code: 1 },
            other => Reply::Fail(format!("unexpected {other}")),
        })
        .await;
        with_server(f.addr, async {
            let serial = "v2-device";
            assert_eq!(shell(serial, "echo hi", QUERY).await.unwrap(), (0, "hi\n".into()));
            assert_eq!(shell(serial, "false", QUERY).await.unwrap(), (1, "partial\nboom\n".into()));
        })
        .await;
        let reqs = f.requests();
        // features asked once, then cached
        assert_eq!(reqs.iter().filter(|r| r.ends_with(":features")).count(), 1);
        assert!(reqs.contains(&"host:transport:v2-device".to_owned()));
    }

    #[tokio::test]
    async fn old_devices_fall_back_to_shell_v1_with_a_marker() {
        let f = fake::start(|req| {
            if req.ends_with(":features") {
                Reply::Message("cmd,stat_v2".into())
            } else if let Some(cmd) = req.strip_prefix("shell:") {
                assert!(cmd.starts_with("(getprop ro.build.version.sdk); printf"), "{cmd}");
                Reply::Raw(b"23\r\n\r\n__actl_rc=0\r\n".to_vec())
            } else {
                Reply::Fail("unexpected".into())
            }
        })
        .await;
        let r = with_server(f.addr, shell("v1-device", "getprop ro.build.version.sdk", QUERY)).await.unwrap();
        assert_eq!(r, (0, "23\n".into()));
    }

    #[tokio::test]
    async fn transport_failures_become_typed_errors() {
        let f = fake::start(|req| match req {
            r if r.contains("unauth") => Reply::Fail("device unauthorized.\nplease check".into()),
            r if r.contains("gone") => Reply::Fail("device 'gone' not found".into()),
            _ => Reply::Message("shell_v2".into()),
        })
        .await;
        with_server(f.addr, async {
            assert!(matches!(shell("unauth", "id", QUERY).await, Err(DeviceError::Unauthorized)));
            assert!(matches!(open("x", "localabstract:gone").await, Err(DeviceError::NotConnected)));
        })
        .await;
    }

    #[tokio::test]
    async fn devices_through_the_fake_server() {
        let f = fake::start(|req| {
            assert_eq!(req, "host:devices-l");
            Reply::Message(
                "R58M12345              device usb:1-1 product:a model:SM_G990 device:r9q transport_id:3\n".into(),
            )
        })
        .await;
        let d = with_server(f.addr, devices()).await.unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(
            (d[0].serial.as_str(), d[0].model.as_str(), d[0].state.clone()),
            (SERIAL, "SM_G990", ConnState::Device)
        );
    }

    #[tokio::test]
    async fn push_sends_chunks_no_bigger_than_64k_and_waits_for_okay() {
        let f = fake::start(|req| if req == "sync:" { Reply::Sync } else { Reply::Fail("unexpected".into()) }).await;
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        with_server(f.addr, push(SERIAL, &data, "/data/local/tmp/x.jar", 0o644)).await.unwrap();
        let log = f.log.lock().unwrap();
        assert_eq!(log.pushed.len(), 1);
        // 0o100644 = 33188, as adb's own client sends it
        assert_eq!(log.pushed[0].0, "/data/local/tmp/x.jar,33188");
        assert_eq!(log.pushed[0].1, data);
    }

    #[tokio::test]
    async fn push_failure_carries_the_device_message() {
        let f = fake::start(|_| {
            Reply::Custom(std::sync::Arc::new(|mut s: TcpStream| {
                Box::pin(async move {
                    let mut buf = vec![0u8; 1 << 16];
                    // read SEND + spec + DATA + DONE, whatever arrives first, then refuse
                    let _ = s.read(&mut buf).await;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let msg = b"couldn't create file: Read-only file system";
                    let mut out = b"FAIL".to_vec();
                    out.extend_from_slice(&(msg.len() as u32).to_le_bytes());
                    out.extend_from_slice(msg);
                    let _ = s.write_all(&out).await;
                })
            }))
        })
        .await;
        let e = with_server(f.addr, push(SERIAL, b"abc", "/system/x", 0o644)).await.unwrap_err();
        assert!(matches!(e, DeviceError::Adb(m) if m.contains("Read-only")));
    }

    /// A binary file (every byte value, several packets) arrives whole and in order
    #[tokio::test]
    async fn pull_streams_a_binary_file_in_packets() {
        let f = fake::start(|req| if req == "sync:" { Reply::Sync } else { Reply::Fail("unexpected".into()) }).await;
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 256) as u8).collect();
        f.log.lock().unwrap().served.insert("/data/local/tmp/x/seg_001.mp4".into(), data.clone());
        let mut out = Vec::new();
        let n = with_server(f.addr, pull(SERIAL, "/data/local/tmp/x/seg_001.mp4", &mut out, data.len() as u64))
            .await
            .unwrap();
        assert_eq!(n, data.len() as u64);
        assert_eq!(out, data);
        // an empty file is a file
        f.log.lock().unwrap().served.insert("/data/local/tmp/x/empty".into(), Vec::new());
        let mut out = Vec::new();
        assert_eq!(with_server(f.addr, pull(SERIAL, "/data/local/tmp/x/empty", &mut out, 0)).await.unwrap(), 0);
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn pull_of_a_missing_file_carries_the_phones_message() {
        let f = fake::start(|req| if req == "sync:" { Reply::Sync } else { Reply::Fail("unexpected".into()) }).await;
        let mut out = Vec::new();
        let e = with_server(f.addr, pull(SERIAL, "/data/local/tmp/missing", &mut out, 0)).await.unwrap_err();
        assert!(matches!(e, DeviceError::Adb(m) if m.contains("No such file")));
        assert!(out.is_empty());
    }

    /// A stream cut short, an oversized packet and a bad path are errors, never a short file taken for a whole one
    #[tokio::test]
    async fn pull_refuses_broken_streams() {
        fn data_then(cut: bool, big: bool) -> Reply {
            Reply::Custom(std::sync::Arc::new(move |mut s: TcpStream| {
                Box::pin(async move {
                    let mut head = [0u8; 8];
                    let _ = s.read_exact(&mut head).await;
                    let len = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
                    let mut path = vec![0u8; len];
                    let _ = s.read_exact(&mut path).await;
                    let n = if big { SYNC_DATA_MAX + 1 } else { 1000 };
                    let _ = s.write_all(&sync_header(b"DATA", n)).await;
                    let _ = s.write_all(&vec![7u8; if cut { 10 } else { n }]).await;
                    if cut {
                        // the connection ends before the packet does
                        drop(s);
                    } else {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                })
            }))
        }
        for (cut, big) in [(true, false), (false, true)] {
            let f = fake::start(move |req| if req == "sync:" { data_then(cut, big) } else { Reply::Fail("x".into()) })
                .await;
            let mut out = Vec::new();
            let e = with_server(f.addr, pull(SERIAL, "/data/local/tmp/a", &mut out, 0)).await.unwrap_err();
            assert!(matches!(e, DeviceError::Io(_) | DeviceError::Adb(_)), "{e:?}");
        }
        let f = fake::start(|_| Reply::Sync).await;
        for bad in ["", "a\0b", &"x".repeat(2000)] {
            let mut out = Vec::new();
            let e = with_server(f.addr, pull(SERIAL, bad, &mut out, 0)).await.unwrap_err();
            assert!(matches!(e, DeviceError::InvalidInput(_)), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn exec_returns_raw_bytes() {
        let png = vec![0x89, b'P', b'N', b'G', 0, 1, 2, 255];
        let p = png.clone();
        let f = fake::start(move |req| {
            assert_eq!(req, "exec:screencap -p");
            Reply::Raw(p.clone())
        })
        .await;
        let out = with_server(f.addr, exec(SERIAL, "screencap -p", QUERY)).await.unwrap();
        assert_eq!(out, png);
    }

    #[tokio::test]
    async fn a_stuck_device_times_out() {
        let f = fake::start(|_| {
            Reply::Custom(std::sync::Arc::new(|s: TcpStream| {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    drop(s);
                })
            }))
        })
        .await;
        let e = with_server(f.addr, exec(SERIAL, "sleep 100", Duration::from_millis(100))).await.unwrap_err();
        assert!(matches!(e, DeviceError::Timeout(_)));
    }

    #[tokio::test]
    async fn nothing_listening_on_an_overridden_port_is_adb_unavailable() {
        // a port that was free a moment ago: connection refused, and no `adb start-server` for an override
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        drop(l);
        let e = with_server(addr, devices()).await.unwrap_err();
        assert!(matches!(e, DeviceError::AdbUnavailable(_)), "{e:?}");
    }

    #[test]
    fn the_default_port_follows_the_environment_variable_adb_uses() {
        // only reads: setting the variable would race with other tests
        let a = default_addr();
        assert!(a.ip().is_loopback());
        if std::env::var_os(PORT_ENV).is_none() {
            assert_eq!(a.port(), DEFAULT_PORT);
        }
    }
}
