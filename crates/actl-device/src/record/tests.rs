use std::sync::{Arc, Mutex};

use super::fake::{self, Phone};
use super::*;
use crate::adb::{fake as adb_fake, with_server};

fn opts() -> RecordOptions {
    RecordOptions { max_seconds: 120, bit_rate_mbps: 8, size: None }
}

fn seg(name: &str, bytes: u64) -> Segment {
    Segment { name: name.into(), bytes }
}

/// The exact text the phone's shell is given: a change here is a change in what runs on phones
#[test]
fn the_loop_script_is_exactly_this() {
    let expected = "D=/data/local/tmp/android-control-rec; echo $$ > $D/pid; end=$(( $(date +%s) + 120 )); n=0; q=0; \
         while [ ! -e $D/stop ]; do \
         left=$(( end - $(date +%s) )); [ $left -le 0 ] && break; \
         [ $left -gt 180 ] && left=180; \
         i=$(( 1000 + n + 1 )); f=$D/seg_${i#1}.mp4; t=$(date +%s); \
         screenrecord --time-limit $left --bit-rate 8000000 $f & echo $! > $D/rpid; \
         wait $!; rc=$?; e=$(( $(date +%s) - t )); ok=0; \
         if [ -s $f ]; then n=$(( n + 1 )); ok=1; else rm -f $f; fi; \
         if [ $rc -eq 0 ] && [ $ok -eq 1 ]; then rm -f $D/error; q=0; \
         else echo $rc > $D/error; if [ $e -lt 3 ]; then q=$(( q + 1 )); else q=0; fi; fi; \
         if [ $q -ge 5 ]; then echo $q > $D/early; break; fi; \
         [ $e -lt 3 ] && sleep 2; \
         done; date +%s > $D/ended";
    assert_eq!(loop_script(&opts()), expected);
    let sized = RecordOptions { size: Some((720, 1280)), bit_rate_mbps: 20, ..opts() };
    assert!(loop_script(&sized).contains("--bit-rate 20000000 --size 720x1280 $f &"));
    assert!(!loop_script(&sized).contains('\''), "it sits inside single quotes");
}

#[test]
fn the_start_command_detaches_the_loop() {
    let c = start_command(&opts());
    assert!(
        c.starts_with(
            "D=/data/local/tmp/android-control-rec; mkdir \"$D\" && chmod 700 \"$D\" && date +%s > \"$D/started\" || exit 1; \
             if command -v setsid >/dev/null 2>&1; then S=setsid; else S=; fi; nohup $S sh -c '"
        ),
        "{c}"
    );
    assert!(c.ends_with("' actl-recorder-loop </dev/null >/dev/null 2>&1 & echo started"), "{c}");
    // the quoted script is the whole loop, once
    assert_eq!(c.matches(&loop_script(&opts())).count(), 1);
}

#[test]
fn signals_check_who_they_hit() {
    assert_eq!(
        signal_command(Signal::Int, 4321, "screenrecord"),
        "if tr '\\0' '\\n' < /proc/4321/cmdline 2>/dev/null | grep -qx screenrecord; then kill -INT 4321 && echo signalled; fi; true"
    );
    assert!(signal_command(Signal::Kill, 7, LOOP_NAME).contains("kill -KILL 7"));
    assert_eq!(discard_command(), "rm -rf /data/local/tmp/android-control-rec");
    assert_eq!(stop_marker_command(), "D=/data/local/tmp/android-control-rec; [ -d $D ] && : > $D/stop; true");
}

#[test]
fn state_output_is_parsed() {
    assert_eq!(parse_state("none\n"), RecordState::default());
    let st = parse_state(
        "dir\nalive=1\npid=1000\nrecorder=4321\nstarted=100\nended=\nerror=\nearly=\nnow=190\nstopping=1\n\
         seg seg_002.mp4 2048\nseg seg_001.mp4  1000\nseg ../../etc/passwd 5\nseg seg_x.mp4 5\n",
    );
    assert!(st.exists && st.alive && st.stopping);
    assert_eq!(
        (st.pid, st.recorder, st.started, st.ended, st.now),
        (Some(1000), Some(4321), Some(100), None, Some(190))
    );
    assert_eq!(st.segments, [seg("seg_001.mp4", 1000), seg("seg_002.mp4", 2048)]);
    assert_eq!((st.total_bytes(), st.seconds()), (3048, Some(90)));
    assert_eq!(parse_state("dir\nstarted=100\nended=160\nnow=999\n").seconds(), Some(60));
    let st = parse_state("dir\nerror=1\nearly=5\n");
    assert_eq!((st.error, st.early), (Some(1), Some(5)));
    assert_eq!(
        Segment { name: "seg_001.mp4".into(), bytes: 1 }.remote(),
        "/data/local/tmp/android-control-rec/seg_001.mp4"
    );
}

#[tokio::test]
async fn out_of_range_options_are_refused_before_the_phone() {
    let f = adb_fake::start(|_| adb_fake::Reply::Fail("no".into())).await;
    let dev = Device { serial: "S".into() };
    for bad in [
        RecordOptions { max_seconds: 0, ..opts() },
        RecordOptions { bit_rate_mbps: 0, ..opts() },
        RecordOptions { size: Some((0, 100)), ..opts() },
    ] {
        let e = with_server(f.addr, start(&dev, &bad)).await.unwrap_err();
        assert!(matches!(e, DeviceError::InvalidInput(_)));
    }
    assert!(f.requests().is_empty());
}

fn phone(p: Phone) -> (Arc<Mutex<Phone>>, Device) {
    (Arc::new(Mutex::new(p)), Device { serial: "S".into() })
}

#[tokio::test]
async fn start_refuses_a_running_recorder_and_uncollected_files() {
    let (p, dev) = phone(Phone { exists: true, alive: true, started: 10, now: 70, ..Default::default() });
    let f = adb_fake::start(fake::handler(p.clone())).await;
    let e = with_server(f.addr, start(&dev, &opts())).await.unwrap_err();
    assert!(
        matches!(&e, DeviceError::Refused(m) if m.contains("already running") && m.contains("android_record_stop")),
        "{e}"
    );
    {
        let mut g = p.lock().unwrap();
        g.alive = false;
        g.segments = vec![seg("seg_001.mp4", 5 * 1024 * 1024)];
    }
    let e = with_server(f.addr, start(&dev, &opts())).await.unwrap_err();
    assert!(matches!(&e, DeviceError::Refused(m) if m.contains("still on the phone") && m.contains("1 files")), "{e}");
    assert!(p.lock().unwrap().acted.is_empty(), "nothing was started or deleted");
}

#[tokio::test]
async fn start_cleans_an_empty_stale_directory_and_starts() {
    let (p, dev) = phone(Phone { exists: true, now: 50, ..Default::default() });
    let f = adb_fake::start(fake::handler(p.clone())).await;
    let st = with_server(f.addr, start(&dev, &opts())).await.unwrap();
    assert!(st.alive);
    assert_eq!(p.lock().unwrap().acted, ["discard", "start"]);
}

/// SIGINT first, once; the marker before it; sizes read until they stop changing; the directory is left for the
/// caller to delete after copying
#[tokio::test]
async fn stop_marks_interrupts_waits_and_reports() {
    let segs = vec![seg("seg_001.mp4", 100), seg("seg_002.mp4", 200)];
    let (p, dev) = phone(Phone {
        exists: true,
        alive: true,
        started: 10,
        now: 40,
        segments: segs.clone(),
        // the last file is still growing for one read after the recorder is gone
        growing: vec![vec![], vec![seg("seg_001.mp4", 100), seg("seg_002.mp4", 150)]],
        ..Default::default()
    });
    let f = adb_fake::start(fake::handler(p.clone())).await;
    let r = with_server(f.addr, stop(&dev)).await.unwrap();
    assert!(r.was_running && !r.forced);
    assert_eq!(r.state.segments, segs);
    assert_eq!(p.lock().unwrap().acted, ["marker", "int"]);
    assert!(p.lock().unwrap().exists, "nothing deleted yet");
}

#[tokio::test]
async fn stop_without_a_recorder_only_collects() {
    let (p, dev) = phone(Phone {
        exists: true,
        segments: vec![seg("seg_001.mp4", 9)],
        ended: Some(30),
        started: 10,
        ..Default::default()
    });
    let f = adb_fake::start(fake::handler(p.clone())).await;
    let r = with_server(f.addr, stop(&dev)).await.unwrap();
    assert!(!r.was_running && r.state.segments.len() == 1);
    assert!(p.lock().unwrap().acted.is_empty());
    let (p, dev) = phone(Phone::default());
    let f = adb_fake::start(fake::handler(p)).await;
    let r = with_server(f.addr, stop(&dev)).await.unwrap();
    assert!(!r.state.exists && !r.was_running);
}
