//! Screen recording that runs on the phone itself, so it survives the adb connection dropping.
//!
//! A small `sh` loop is started with `nohup` and `setsid`. It runs `screenrecord` (which ends a file after 180 s) one
//! segment after another into a private directory under `/data/local/tmp`, until the time is up or a stop marker file
//! appears. Everything the loop needs to be found again (its pid, the start time) is written to files in that
//! directory, so a later daemon process can still stop it and collect the segments.
//!
//! Nothing here is built from caller text: the only inputs are numbers and a size made of two numbers, so no
//! shell quoting is needed beyond the fixed scripts below.

use std::time::{Duration, Instant};

use crate::{Device, DeviceError, QUERY, Result};

/// The private directory on the phone that holds a recording
pub const DIR: &str = "/data/local/tmp/android-control-rec";
/// Argument 0 of the recorder loop: how it is told apart from any process that reuses its pid
pub const LOOP_NAME: &str = "actl-recorder-loop";
/// `screenrecord` ends a file after this long
pub const SEGMENT_SECONDS: u32 = 180;
const RECORDER: &str = "screenrecord";
const PID_FILE: &str = "pid";
const RECORDER_PID_FILE: &str = "rpid";
const STARTED_FILE: &str = "started";
const ENDED_FILE: &str = "ended";
const STOP_FILE: &str = "stop";
const ERROR_FILE: &str = "error";
/// Written when the loop gave up because the recorder kept ending early (the number of such ends in a row)
const EARLY_FILE: &str = "early";
/// This many quick ends in a row stop the loop
pub const QUICK_END_LIMIT: u32 = 5;
const SEGMENT_PREFIX: &str = "seg_";
const SEGMENT_EXT: &str = ".mp4";
/// A segment that ends sooner than this counts as a failed start; the loop waits before trying again
const QUICK_END_SECONDS: u32 = 3;
const RETRY_PAUSE_SECONDS: u32 = 2;
/// How long a start waits for the loop to show up
const START_WAIT: Duration = Duration::from_secs(6);
/// How long after SIGINT the recorder gets to finish its file, then after SIGTERM
const INT_WAIT: Duration = Duration::from_secs(10);
const TERM_WAIT: Duration = Duration::from_secs(4);
const KILL_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(400);
/// File sizes must be equal across two reads this far apart before they count as final
const STABLE_GAP: Duration = Duration::from_millis(500);
const STABLE_WAIT: Duration = Duration::from_secs(6);

/// What a recording is started with (numbers only)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordOptions {
    pub max_seconds: u32,
    pub bit_rate_mbps: u32,
    /// Width and height in pixels; the phone's own size when `None`
    pub size: Option<(u32, u32)>,
}

/// One finished or growing file on the phone
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// `seg_001.mp4`
    pub name: String,
    pub bytes: u64,
}

impl Segment {
    /// The path on the phone
    pub fn remote(&self) -> String {
        format!("{DIR}/{}", self.name)
    }
}

/// What the phone's recording directory holds
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordState {
    /// The directory exists (a recording is running, or its files are still there)
    pub exists: bool,
    /// The recorder loop is running
    pub alive: bool,
    pub pid: Option<u32>,
    /// The `screenrecord` process now recording, when there is one
    pub recorder: Option<u32>,
    /// Phone clock, seconds since the epoch
    pub started: Option<u64>,
    pub ended: Option<u64>,
    pub now: Option<u64>,
    pub stopping: bool,
    /// The exit code of the last `screenrecord` that produced nothing
    pub error: Option<i32>,
    /// The loop stopped by itself because the recorder kept ending early: how many times in a row
    pub early: Option<u32>,
    pub segments: Vec<Segment>,
}

impl RecordState {
    pub fn total_bytes(&self) -> u64 {
        self.segments.iter().map(|s| s.bytes).sum()
    }

    /// How long the recording ran (or has run so far), by the phone's clock
    pub fn seconds(&self) -> Option<u64> {
        let end = self.ended.or(self.now)?;
        Some(end.saturating_sub(self.started?))
    }
}

/// What [`stop`] found and did
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopReport {
    pub state: RecordState,
    /// The recorder loop was running when stop was asked for
    pub was_running: bool,
    /// The recorder had to be terminated or killed: its last file may not play
    pub forced: bool,
}

/// The loop's script. It holds no single quote, so it can sit inside one
pub fn loop_script(o: &RecordOptions) -> String {
    let size = o.size.map(|(w, h)| format!(" --size {w}x{h}")).unwrap_or_default();
    let bits = u64::from(o.bit_rate_mbps) * 1_000_000;
    let max = o.max_seconds;
    format!(
        "D={DIR}; echo $$ > $D/{PID_FILE}; end=$(( $(date +%s) + {max} )); n=0; q=0; \
         while [ ! -e $D/{STOP_FILE} ]; do \
         left=$(( end - $(date +%s) )); [ $left -le 0 ] && break; \
         [ $left -gt {SEGMENT_SECONDS} ] && left={SEGMENT_SECONDS}; \
         i=$(( 1000 + n + 1 )); f=$D/{SEGMENT_PREFIX}${{i#1}}{SEGMENT_EXT}; t=$(date +%s); \
         {RECORDER} --time-limit $left --bit-rate {bits}{size} $f & echo $! > $D/{RECORDER_PID_FILE}; \
         wait $!; rc=$?; e=$(( $(date +%s) - t )); ok=0; \
         if [ -s $f ]; then n=$(( n + 1 )); ok=1; else rm -f $f; fi; \
         if [ $rc -eq 0 ] && [ $ok -eq 1 ]; then rm -f $D/{ERROR_FILE}; q=0; \
         else echo $rc > $D/{ERROR_FILE}; if [ $e -lt {QUICK_END_SECONDS} ]; then q=$(( q + 1 )); else q=0; fi; fi; \
         if [ $q -ge {QUICK_END_LIMIT} ]; then echo $q > $D/{EARLY_FILE}; break; fi; \
         [ $e -lt {QUICK_END_SECONDS} ] && sleep {RETRY_PAUSE_SECONDS}; \
         done; date +%s > $D/{ENDED_FILE}"
    )
}

/// The command that creates the directory, notes the start time and starts the loop detached
pub fn start_command(o: &RecordOptions) -> String {
    let script = loop_script(o);
    format!(
        "D={DIR}; mkdir \"$D\" && chmod 700 \"$D\" && date +%s > \"$D/{STARTED_FILE}\" || exit 1; \
         if command -v setsid >/dev/null 2>&1; then S=setsid; else S=; fi; \
         nohup $S sh -c '{script}' {LOOP_NAME} </dev/null >/dev/null 2>&1 & echo started"
    )
}

/// Reads the directory: one `key=value` line each, then a `seg <name> <bytes>` line per file
pub fn state_command() -> String {
    format!(
        "D={DIR}; if [ ! -d $D ]; then echo none; exit 0; fi; echo dir; \
         p=$(cat $D/{PID_FILE} 2>/dev/null); case $p in ''|*[!0-9]*) p=;; esac; a=0; \
         if [ -n \"$p\" ] && tr '\\0' '\\n' < /proc/$p/cmdline 2>/dev/null | grep -qx {LOOP_NAME}; then a=1; fi; \
         echo alive=$a; echo pid=$p; \
         r=$(cat $D/{RECORDER_PID_FILE} 2>/dev/null); case $r in ''|*[!0-9]*) r=;; esac; \
         if [ -n \"$r\" ] && tr '\\0' '\\n' < /proc/$r/cmdline 2>/dev/null | grep -qx {RECORDER}; then echo recorder=$r; fi; \
         echo started=$(cat $D/{STARTED_FILE} 2>/dev/null); echo ended=$(cat $D/{ENDED_FILE} 2>/dev/null); \
         echo error=$(cat $D/{ERROR_FILE} 2>/dev/null); echo early=$(cat $D/{EARLY_FILE} 2>/dev/null); echo now=$(date +%s); \
         [ -e $D/{STOP_FILE} ] && echo stopping=1; \
         for f in $D/{SEGMENT_PREFIX}*{SEGMENT_EXT}; do [ -f \"$f\" ] && echo \"seg ${{f##*/}} $(wc -c < \"$f\")\"; done; true"
    )
}

/// Creates the stop marker (only when the directory is there)
pub fn stop_marker_command() -> String {
    format!("D={DIR}; [ -d $D ] && : > $D/{STOP_FILE}; true")
}

/// A signal [`signal_command`] sends
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// Lets `screenrecord` finish its file
    Int,
    Term,
    Kill,
}

impl Signal {
    fn name(self) -> &'static str {
        match self {
            Self::Int => "INT",
            Self::Term => "TERM",
            Self::Kill => "KILL",
        }
    }
}

/// Sends `signal` to `pid`, but only when that process is still the one named `who` (a pid can be reused)
pub fn signal_command(signal: Signal, pid: u32, who: &str) -> String {
    let name = signal.name();
    format!(
        "if tr '\\0' '\\n' < /proc/{pid}/cmdline 2>/dev/null | grep -qx {who}; then kill -{name} {pid} && echo signalled; fi; true"
    )
}

/// Removes the recording directory
pub fn discard_command() -> String {
    format!("rm -rf {DIR}")
}

/// Parses [`state_command`]'s output
pub fn parse_state(out: &str) -> RecordState {
    let mut st = RecordState::default();
    for line in out.lines().map(str::trim) {
        if line == "dir" {
            st.exists = true;
        } else if let Some(rest) = line.strip_prefix("seg ") {
            let mut it = rest.split_whitespace();
            if let (Some(name), Some(bytes)) = (it.next(), it.next().and_then(|b| b.parse().ok()))
                && is_segment_name(name)
            {
                st.segments.push(Segment { name: name.to_owned(), bytes });
            }
        } else if let Some((k, v)) = line.split_once('=') {
            let num = || v.trim().parse::<u64>().ok();
            match k {
                "alive" => st.alive = v.trim() == "1",
                "pid" => st.pid = num().and_then(|n| u32::try_from(n).ok()),
                "recorder" => st.recorder = num().and_then(|n| u32::try_from(n).ok()),
                "started" => st.started = num(),
                "ended" => st.ended = num(),
                "now" => st.now = num(),
                "stopping" => st.stopping = true,
                "error" => st.error = v.trim().parse().ok(),
                "early" => st.early = num().and_then(|n| u32::try_from(n).ok()),
                _ => {}
            }
        }
    }
    st.segments.sort_by(|a, b| a.name.cmp(&b.name));
    st
}

/// `seg_` and digits, `.mp4`: the only names taken from the phone's listing
pub fn is_segment_name(name: &str) -> bool {
    name.strip_prefix(SEGMENT_PREFIX)
        .and_then(|r| r.strip_suffix(SEGMENT_EXT))
        .is_some_and(|d| !d.is_empty() && d.len() <= 6 && d.bytes().all(|b| b.is_ascii_digit()))
}

fn check_options(o: &RecordOptions) -> Result<()> {
    let side = |n: u32| (1..=16384).contains(&n);
    let ok = (1..=86_400).contains(&o.max_seconds)
        && (1..=100).contains(&o.bit_rate_mbps)
        && o.size.is_none_or(|(w, h)| side(w) && side(h));
    if ok {
        Ok(())
    } else {
        Err(DeviceError::InvalidInput(actl_l10n::text!("录屏参数超出范围", "recording options out of range")))
    }
}

/// The recording directory as it is now
pub async fn state(dev: &Device) -> Result<RecordState> {
    let (_, out) = dev.shell_status(&state_command(), QUERY).await?;
    Ok(parse_state(&out))
}

/// Starts the recorder. Refused while one runs, and while an earlier recording's files are still on the phone (they
/// are copied with [`stop`] first: nothing is deleted here that was not copied)
pub async fn start(dev: &Device, o: &RecordOptions) -> Result<RecordState> {
    check_options(o)?;
    let st = state(dev).await?;
    if st.alive {
        let secs = st.seconds().unwrap_or(0);
        return Err(DeviceError::Refused(actl_l10n::trf!(
            "手机上已经在录屏(已录 {secs} 秒)。先用 android_record_stop 结束并取回,再重新开始",
            "A recording is already running on the phone ({secs} s so far). Stop it with android_record_stop first, then start again"
        )));
    }
    if !st.segments.is_empty() {
        let (n, mb) = (st.segments.len(), st.total_bytes() / (1024 * 1024));
        return Err(DeviceError::Refused(actl_l10n::trf!(
            "手机上还留着上一次录屏的 {n} 个文件(约 {mb} MB)。先用 android_record_stop 取回,再重新开始",
            "An earlier recording is still on the phone ({n} files, about {mb} MB). Copy it with android_record_stop first, then start again"
        )));
    }
    if st.exists {
        // a directory with no recorder and no video in it: left by a recorder that died at once
        dev.shell_status(&discard_command(), QUERY).await?;
    }
    let (code, out) = dev.shell_status(&start_command(o), QUERY).await?;
    if code != 0 {
        return Err(DeviceError::Shell { code, output: out.trim().to_owned() });
    }
    let began = Instant::now();
    loop {
        let st = state(dev).await?;
        if st.alive && st.pid.is_some() {
            return Ok(st);
        }
        if began.elapsed() >= START_WAIT {
            let _ = dev.shell_status(&discard_command(), QUERY).await;
            return Err(DeviceError::Refused(
                actl_l10n::tr!(
                    "录屏进程没有起来(手机可能没有 nohup、setsid 或 screenrecord)",
                    "The recorder did not start (the phone may lack nohup, setsid or screenrecord)"
                )
                .to_owned(),
            ));
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Ends the recording and waits until its files stop changing. SIGINT first, so `screenrecord` finishes its file; only
/// when it does not exit are SIGTERM and then SIGKILL used, and the report says so
pub async fn stop(dev: &Device) -> Result<StopReport> {
    let mut st = state(dev).await?;
    let was_running = st.alive;
    let mut forced = false;
    if st.alive {
        dev.shell_status(&stop_marker_command(), QUERY).await?;
        let began = Instant::now();
        let (mut interrupted, mut terminated, mut killed, mut loop_killed) = (None, false, false, false);
        loop {
            st = state(dev).await?;
            if !st.alive {
                break;
            }
            let waited = began.elapsed();
            if waited >= INT_WAIT + TERM_WAIT + KILL_WAIT {
                break;
            }
            if let Some(r) = st.recorder {
                // one SIGINT per recorder: a second one would reach the default handler
                if waited < INT_WAIT && interrupted != Some(r) {
                    dev.shell_status(&signal_command(Signal::Int, r, RECORDER), QUERY).await?;
                    interrupted = Some(r);
                } else if waited >= INT_WAIT && !terminated {
                    forced = true;
                    terminated = true;
                    dev.shell_status(&signal_command(Signal::Term, r, RECORDER), QUERY).await?;
                } else if waited >= INT_WAIT + TERM_WAIT && !killed {
                    killed = true;
                    dev.shell_status(&signal_command(Signal::Kill, r, RECORDER), QUERY).await?;
                }
            }
            if waited >= INT_WAIT + TERM_WAIT
                && !loop_killed
                && let Some(l) = st.pid
            {
                loop_killed = true;
                forced = true;
                dev.shell_status(&signal_command(Signal::Kill, l, LOOP_NAME), QUERY).await?;
            }
            tokio::time::sleep(POLL).await;
        }
    }
    if st.exists {
        st = stable(dev, st).await?;
    }
    Ok(StopReport { state: st, was_running, forced })
}

/// Reads until two reads, [`STABLE_GAP`] apart, agree on every file's size
async fn stable(dev: &Device, mut prev: RecordState) -> Result<RecordState> {
    let began = Instant::now();
    loop {
        tokio::time::sleep(STABLE_GAP).await;
        let next = state(dev).await?;
        if next.segments == prev.segments || began.elapsed() >= STABLE_WAIT {
            return Ok(next);
        }
        prev = next;
    }
}

/// Deletes the recording directory (after its files were copied)
pub async fn discard(dev: &Device) -> Result<()> {
    dev.shell_status(&discard_command(), QUERY).await.map(drop)
}

/// A fake phone's recording directory for tests, here and in the daemon's
#[cfg(any(test, feature = "test-support"))]
pub mod fake;

#[cfg(test)]
mod tests;
