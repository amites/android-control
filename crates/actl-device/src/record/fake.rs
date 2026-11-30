//! A phone's recording directory, as far as the commands of [`super`] can tell: answers them from state.

use std::sync::{Arc, Mutex};

use super::{
    LOOP_NAME, RecordOptions, Segment, Signal, discard_command, start_command, state_command, stop_marker_command,
};
use crate::adb::fake::{self, Reply};

/// Pid the fake loop and recorder have
pub const LOOP_PID: u32 = 1000;
pub const RECORDER_PID: u32 = 4321;

#[derive(Debug, Default)]
pub struct Phone {
    pub exists: bool,
    pub alive: bool,
    /// Whether `screenrecord` takes a SIGINT (it doesn't when this is set)
    pub ignores_int: bool,
    pub stopping: bool,
    pub started: u64,
    pub ended: Option<u64>,
    /// The loop gave up after this many quick ends, with this exit code
    pub early: Option<(u32, i32)>,
    pub now: u64,
    pub segments: Vec<Segment>,
    /// Every command that acted, in order: `start`, `marker`, `int`, `term`, `kill`, `discard`
    pub acted: Vec<String>,
    /// The sizes shown by the next reads, one per read, before the segments' own (a file still growing)
    pub growing: Vec<Vec<Segment>>,
}

/// The handler for `adb::fake::start`
pub fn handler(phone: Arc<Mutex<Phone>>) -> impl Fn(&str) -> Reply + Send + Sync + 'static {
    let opts = RecordOptions { max_seconds: 120, bit_rate_mbps: 8, size: None };
    let _ = start_command(&opts);
    move |req| {
        if req.ends_with(":features") {
            return Reply::Message("shell_v2".into());
        }
        if req == "sync:" {
            return Reply::Sync;
        }
        let Some(cmd) = req.strip_prefix("shell,v2,raw:") else { return Reply::Fail(format!("unexpected {req}")) };
        let mut p = phone.lock().unwrap();
        if cmd == state_command() {
            if !p.exists {
                return fake::shell("none\n", 0);
            }
            let segments = if p.growing.is_empty() { p.segments.clone() } else { p.growing.remove(0) };
            let mut out = format!("dir\nalive={}\n", u8::from(p.alive));
            if p.alive {
                out += &format!("pid={LOOP_PID}\nrecorder={RECORDER_PID}\n");
            }
            out += &format!(
                "started={}\nended={}\nerror={}\nearly={}\nnow={}\n",
                p.started,
                p.ended.map_or(String::new(), |e| e.to_string()),
                p.early.map_or(String::new(), |e| e.1.to_string()),
                p.early.map_or(String::new(), |e| e.0.to_string()),
                p.now
            );
            if p.stopping {
                out += "stopping=1\n";
            }
            for s in segments {
                out += &format!("seg {} {}\n", s.name, s.bytes);
            }
            fake::shell(&out, 0)
        } else if cmd == stop_marker_command() {
            p.acted.push("marker".into());
            p.stopping = true;
            fake::shell("", 0)
        } else if cmd == discard_command() {
            p.acted.push("discard".into());
            p.exists = false;
            p.alive = false;
            p.segments.clear();
            fake::shell("", 0)
        } else if cmd.starts_with("D=") && cmd.contains(&format!(" {LOOP_NAME} </dev/null")) {
            p.acted.push("start".into());
            p.exists = true;
            p.alive = true;
            p.started = p.now;
            fake::shell("started\n", 0)
        } else if cmd.contains("kill -") {
            let (name, sig) = [("INT", Signal::Int), ("TERM", Signal::Term), ("KILL", Signal::Kill)]
                .into_iter()
                .find(|(n, _)| cmd.contains(&format!("kill -{n} ")))
                .unwrap();
            let _ = sig;
            p.acted.push(name.to_lowercase());
            let ends = if name == "INT" { !p.ignores_int } else { true };
            if ends && p.alive {
                p.alive = false;
                p.ended = Some(p.now + 5);
            }
            fake::shell("signalled\n", 0)
        } else {
            Reply::Fail(format!("unexpected command {cmd}"))
        }
    }
}
