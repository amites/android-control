use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

use actl_device::adb::fake as adb_fake;
use actl_device::adb::with_server;
use actl_device::record::Segment;
use actl_device::record::fake::{Phone, handler};

use super::*;
use crate::core::tests::test_daemon;

const SERIAL: &str = "REC0001";

fn seg(name: &str, bytes: u64) -> Segment {
    Segment { name: name.into(), bytes }
}

fn remote(name: &str) -> String {
    format!("{}/{name}", actl_device::record::DIR)
}

/// A phone with a running recording of two segments, and a fake adb server serving their files
async fn recording_phone(extra: bool) -> (Arc<Mutex<Phone>>, adb_fake::Fake, Vec<u8>, Vec<u8>) {
    let (a, b) = ((0..150_000u32).map(|i| (i % 253) as u8).collect::<Vec<u8>>(), vec![9u8; 4000]);
    let phone = Arc::new(Mutex::new(Phone {
        exists: true,
        alive: true,
        started: 100,
        now: 160,
        segments: vec![seg("seg_001.mp4", a.len() as u64), seg("seg_002.mp4", b.len() as u64)],
        ..Default::default()
    }));
    let f = adb_fake::start(handler(phone.clone())).await;
    {
        let mut log = f.log.lock().unwrap();
        log.served.insert(remote("seg_001.mp4"), a.clone());
        if extra {
            log.served.insert(remote("seg_002.mp4"), b.clone());
        }
    }
    (phone, f, a, b)
}

#[test]
fn the_stamp_is_a_utc_directory_name() {
    assert_eq!(utc_stamp(1_793_448_000), "20261031T120000Z");
}

/// Marker, SIGINT, wait, copy, clean-up; files are 0600 in a 0700 directory; a file that exists is never replaced
#[tokio::test]
async fn stop_copies_every_segment_and_never_overwrites() {
    let (d, dir) = test_daemon("rec-stop");
    let (phone, f, a, b) = recording_phone(true).await;
    let target = dir.join("out/nested");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("segment-001.mp4"), b"mine").unwrap();
    let device = Device { serial: SERIAL.into() };
    let text = actl_l10n::scope(
        actl_l10n::Lang::En,
        with_server(f.addr, d.record_stop(&device, Some(target.to_str().unwrap()))),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(target.join("segment-001.mp4")).unwrap(), b"mine", "an existing file stays");
    assert_eq!(std::fs::read(target.join("segment-001-1.mp4")).unwrap(), a);
    assert_eq!(std::fs::read(target.join("segment-002.mp4")).unwrap(), b);
    for n in ["segment-001-1.mp4", "segment-002.mp4"] {
        assert_eq!(std::fs::metadata(target.join(n)).unwrap().permissions().mode() & 0o777, 0o600, "{n}");
    }
    assert_eq!(phone.lock().unwrap().acted, ["marker", "int", "discard"]);
    assert!(text.contains("Stopped the recording") && text.contains("2 segment(s)"), "{text}");
    assert!(text.contains("not joined") && text.contains("no ffmpeg"), "{text}");
    assert!(text.contains("notifications from other apps") && text.contains("screen is off"), "{text}");
    assert!(text.contains("secure windows are black") && text.contains("unencrypted"), "{text}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Without a path the files go to `<data dir>/recordings/<UTC time>/`, made private
#[tokio::test]
async fn the_default_destination_is_in_the_data_directory() {
    let (d, dir) = test_daemon("rec-default");
    let (_phone, f, _, _) = recording_phone(true).await;
    let device = Device { serial: SERIAL.into() };
    with_server(f.addr, d.record_stop(&device, None)).await.unwrap();
    let base = d.cfg.data_dir.join(RECORDINGS_DIR);
    let stamped: Vec<_> = std::fs::read_dir(&base).unwrap().flatten().collect();
    assert_eq!(stamped.len(), 1);
    let name = stamped[0].file_name().into_string().unwrap();
    assert!(name.len() == 16 && name.ends_with('Z') && name.contains('T'), "{name}");
    assert_eq!(std::fs::metadata(stamped[0].path()).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::read_dir(stamped[0].path()).unwrap().count(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A segment that can't be copied: what was copied is removed, the phone keeps everything, the error says to retry
#[tokio::test]
async fn a_failed_copy_leaves_the_phone_untouched() {
    let (d, dir) = test_daemon("rec-fail");
    let (phone, f, _, _) = recording_phone(false).await;
    let target = dir.join("fail");
    let device = Device { serial: SERIAL.into() };
    let e = actl_l10n::scope(
        actl_l10n::Lang::En,
        with_server(f.addr, d.record_stop(&device, Some(target.to_str().unwrap()))),
    )
    .await
    .unwrap_err();
    assert!(e.to_string().contains("still on the phone") && e.to_string().contains("retry"), "{e}");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0, "partial files are removed");
    assert!(!phone.lock().unwrap().acted.contains(&"discard".to_owned()));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn stop_with_nothing_recording_says_so_and_collects_leftovers() {
    let (d, dir) = test_daemon("rec-none");
    let device = Device { serial: SERIAL.into() };
    let phone = Arc::new(Mutex::new(Phone::default()));
    let f = adb_fake::start(handler(phone.clone())).await;
    let t = actl_l10n::scope(actl_l10n::Lang::En, with_server(f.addr, d.record_stop(&device, None))).await.unwrap();
    assert!(t.contains("Nothing is recording"), "{t}");
    assert!(!d.cfg.data_dir.join(RECORDINGS_DIR).exists(), "no directory made for nothing");
    // a finished recorder, files left behind: collected, and said to have ended already
    {
        let mut p = phone.lock().unwrap();
        p.exists = true;
        p.segments = vec![seg("seg_001.mp4", 3)];
        p.started = 10;
        p.ended = Some(40);
    }
    f.log.lock().unwrap().served.insert(remote("seg_001.mp4"), vec![1, 2, 3]);
    let target = dir.join("left");
    let t = actl_l10n::scope(
        actl_l10n::Lang::En,
        with_server(f.addr, d.record_stop(&device, Some(target.to_str().unwrap()))),
    )
    .await
    .unwrap();
    assert!(t.contains("had already ended") && t.contains("about 30 s"), "{t}");
    assert_eq!(std::fs::read(target.join("segment-001.mp4")).unwrap(), [1, 2, 3]);
    assert_eq!(phone.lock().unwrap().acted, ["discard"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn start_says_what_is_recorded_and_how_to_stop() {
    let (d, dir) = test_daemon("rec-start");
    let phone = Arc::new(Mutex::new(Phone { now: 5, ..Default::default() }));
    let f = adb_fake::start(handler(phone.clone())).await;
    let device = Device { serial: SERIAL.into() };
    let t =
        actl_l10n::scope(actl_l10n::Lang::En, with_server(f.addr, d.record_start(&device, 120, 8, Some("720x1280"))))
            .await
            .unwrap();
    assert!(t.contains("up to 120 s") && t.contains("720x1280") && t.contains("android_record_stop"), "{t}");
    assert!(t.contains("notifications from other apps"), "{t}");
    assert_eq!(phone.lock().unwrap().acted, ["start"]);
    // a second start while it runs says so and how to stop
    let e = actl_l10n::scope(actl_l10n::Lang::En, with_server(f.addr, d.record_start(&device, 120, 8, None)))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("already running") && e.to_string().contains("android_record_stop"), "{e}");
    // a size that isn't a size never gets near the phone
    for bad in ["720x1280; reboot", "1080", "x", "0x0", "99999x10", "$(id)"] {
        assert!(d.record_start(&device, 120, 8, Some(bad)).await.is_err(), "{bad}");
    }
    assert_eq!(phone.lock().unwrap().acted, ["start"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn set_permission_expands_bare_names_and_refuses_bad_ones() {
    let (d, dir) = test_daemon("perm");
    let f = adb_fake::start(|req| match req {
        r if r.ends_with(":features") => adb_fake::Reply::Message("shell_v2".into()),
        "shell,v2,raw:pm grant com.example.app android.permission.POST_NOTIFICATIONS" => adb_fake::shell("", 0),
        other => adb_fake::Reply::Fail(format!("unexpected {other}")),
    })
    .await;
    let device = Device { serial: SERIAL.into() };
    let t = actl_l10n::scope(
        actl_l10n::Lang::En,
        with_server(f.addr, d.set_permission_on(&device, "com.example.app", "POST_NOTIFICATIONS", true)),
    )
    .await
    .unwrap();
    assert!(t.contains("Granted android.permission.POST_NOTIFICATIONS to com.example.app"), "{t}");
    for bad in ["x; rm -rf /", "$(reboot)", "a b", "", "..", "a`id`"] {
        assert!(d.set_permission_on(&device, "com.example.app", bad, true).await.is_err(), "{bad:?}");
    }
    assert!(f.requests().iter().all(|r| !r.contains("rm -rf")), "{:?}", f.requests());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A recorder that kept ending early: stop still collects what exists and says so
#[tokio::test]
async fn a_recorder_that_kept_ending_early_is_reported_and_its_segments_collected() {
    let (d, dir) = test_daemon("rec-early");
    let device = Device { serial: SERIAL.into() };
    let phone = Arc::new(Mutex::new(Phone {
        exists: true,
        segments: vec![seg("seg_001.mp4", 3)],
        started: 10,
        ended: Some(40),
        early: Some((5, 1)),
        ..Default::default()
    }));
    let f = adb_fake::start(handler(phone.clone())).await;
    f.log.lock().unwrap().served.insert(remote("seg_001.mp4"), vec![1, 2, 3]);
    let target = dir.join("early");
    let t = actl_l10n::scope(
        actl_l10n::Lang::En,
        with_server(f.addr, d.record_stop(&device, Some(target.to_str().unwrap()))),
    )
    .await
    .unwrap();
    assert!(t.contains("kept ending early") && t.contains("5 times") && t.contains("exit code 1"), "{t}");
    assert_eq!(std::fs::read(target.join("segment-001.mp4")).unwrap(), [1, 2, 3]);
    // with no video at all it is said too
    {
        let mut p = phone.lock().unwrap();
        p.exists = true;
        p.segments.clear();
    }
    let t = actl_l10n::scope(actl_l10n::Lang::En, with_server(f.addr, d.record_stop(&device, None))).await.unwrap();
    assert!(t.contains("no video") && t.contains("kept ending early"), "{t}");
    std::fs::remove_dir_all(dir).unwrap();
}
