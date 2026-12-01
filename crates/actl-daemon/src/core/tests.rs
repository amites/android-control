use super::dispatch::{Lane, Waiting, admit, check_request, lane, recheck_front, with_unlock_note};
use super::*;

/// What takes seconds without needing the device lock doesn't hold it: `doctor` checks this machine before
/// taking it, crash reports and uninstalling (commands of their own) don't take it at all
#[test]
fn slow_checks_and_apart_tools_dont_hold_the_device_lock() {
    assert!(matches!(lane(&Request::Doctor), Lane::Doctor));
    assert!(matches!(lane(&Request::CrashReports { filter: String::new(), name: String::new() }), Lane::Apart));
    assert!(matches!(lane(&Request::UninstallApp { app: "x".into() }), Lane::Apart));
    assert!(matches!(
        lane(&Request::AppLogs {
            process: String::new(),
            grep: String::new(),
            since_secs: 10,
            limit: 10,
            errors_only: false
        }),
        Lane::Device
    ));
}

#[test]
fn raw_scroll_collect_validates_scope_and_bounds() {
    let mut scan = crate::protocol::ScrollCollect {
        down: true,
        max_scrolls: 1,
        filter: String::new(),
        until: String::new(),
        limit: 1,
        x: None,
    };
    let req = Request::ScrollCollect(scan.clone());
    assert!(check_request(&req).is_ok());
    assert_eq!(crate::tasks::scope_check(&req), Some(crate::tasks::Check::Foreground));
    assert!(!crate::tasks::observes(&req), "this cannot clear a takeover's observation requirement");
    let mut wire = serde_json::to_value(&req).unwrap();
    assert_eq!(serde_json::from_value::<Request>(wire.clone()).unwrap(), req);
    // a key this daemon doesn't know (a newer client's) is ignored, as for every other request
    wire["added_by_a_newer_client"] = serde_json::json!(true);
    assert_eq!(serde_json::from_value::<Request>(wire.clone()).unwrap(), req);
    // the scan's own fields are still checked: a wrong type is an error
    wire["max_scrolls"] = serde_json::json!("sideways");
    assert!(serde_json::from_value::<Request>(wire).is_err());
    for (max, limit) in [(0, 1), (16, 1), (1, 0), (1, 151)] {
        scan.max_scrolls = max;
        scan.limit = limit;
        assert!(check_request(&Request::ScrollCollect(scan.clone())).is_err());
    }
    (scan.max_scrolls, scan.limit) = (1, 1);
    for (x, ok) in [(Some(160.0), true), (Some(0.0), true), (Some(-1.0), false), (Some(f64::NAN), false)] {
        scan.x = x;
        assert_eq!(check_request(&Request::ScrollCollect(scan.clone())).is_ok(), ok, "{x:?}");
    }
}

pub(crate) fn test_daemon(tag: &str) -> (Arc<Daemon>, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("actl-core-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    (Daemon::new(Config::from_env(&dir)), dir)
}

/// A background check (the page's status and alert polls) gives way: it doesn't wait for the device lock, nor
/// start while an action waits for it; without the flag the same request waits as before
#[tokio::test]
async fn a_background_check_gives_way_to_actions() {
    let (d, dir) = test_daemon("background");
    let busy = |r: &Response| matches!(r, Response::Text { data: Some(crate::protocol::Data::Busy), .. });
    let bg = || CallCtx { background: true, ..Default::default() };
    // the lock taken (an action runs): at once, busy
    let held = d.inner.lock().await;
    let t = Instant::now();
    let r = d.handle(Request::AlertCheck, Instant::now(), bg()).await;
    assert!(busy(&r) && t.elapsed() < Duration::from_millis(100), "{r:?}");
    let plain = d.handle(Request::Status, Instant::now(), CallCtx::default());
    tokio::pin!(plain);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut plain).await.is_err(),
        "a check without the flag waits for the lock"
    );
    drop(held);
    assert!(!busy(&plain.await));
    // an action waiting for the lock: not started
    let waiting = Waiting::new(&d);
    assert!(busy(&d.handle(Request::Status, Instant::now(), bg()).await));
    drop(waiting);
    // nothing else wants the phone: it runs
    let r = d.handle(Request::Status, Instant::now(), bg()).await;
    assert!(matches!(r, Response::Text { data: Some(crate::protocol::Data::Status(_)), .. }), "{r:?}");
    // right after an action: not yet (the alert check waits longer than the status check)
    *d.last_action.lock().unwrap() = Some(Instant::now() - Duration::from_secs(2));
    assert!(d.acting_now(Duration::from_secs(3)) && !d.acting_now(Duration::from_secs(1)), "slow requests wait too");
    assert!(!busy(&d.handle(Request::Status, Instant::now(), bg()).await), "status: 1 s after");
    assert!(busy(&d.handle(Request::AlertCheck, Instant::now(), bg()).await), "the alert check: 4 s after");
    assert!(!busy(&d.handle(Request::AlertCheck, Instant::now(), CallCtx::default()).await), "unless asked outright");
    std::fs::remove_dir_all(dir).unwrap();
}

/// An action counts as waiting for the phone (background checks give way) only while it waits for the lock, not
/// while its task is paused: the page's checks went on giving way for as long as the pause lasted
#[tokio::test]
async fn waiting_for_a_paused_task_doesnt_hold_off_the_checks() {
    use std::sync::atomic::Ordering::SeqCst;
    let (d, dir) = test_daemon("waiting-paused");
    let t = d.tasks.open("x", "test", Some("phone"), Vec::new(), None).unwrap();
    let tap = Request::Tap { x: 1.0, y: 1.0, count: 1 };
    let admission = crate::tasks::Admission::Actor(t.clone());
    let (mut queued, mut gone) = (Instant::now(), None);
    {
        let held = d.inner.lock().await;
        let locked = d.lock_admitted(&d.inner, &tap, &admission, &mut queued, &mut gone, true);
        tokio::pin!(locked);
        assert!(tokio::time::timeout(Duration::from_millis(30), &mut locked).await.is_err());
        assert_eq!(d.waiting.load(SeqCst), 1, "waits for the lock: counted");
        t.control_as_user("pause").unwrap();
        drop(held);
        assert!(tokio::time::timeout(Duration::from_millis(30), &mut locked).await.is_err(), "the task is paused");
        assert_eq!(d.waiting.load(SeqCst), 0, "waits for the task: not counted");
        t.control_as_user("resume").unwrap();
        assert!(locked.await.is_ok());
        assert_eq!(d.waiting.load(SeqCst), 0);
    }
    // the Web lane's lock isn't the device's: never counted
    let held = d.web.lock().await;
    let web = d.lock_admitted(&d.web, &tap, &admission, &mut queued, &mut gone, false);
    tokio::pin!(web);
    assert!(tokio::time::timeout(Duration::from_millis(30), &mut web).await.is_err());
    assert_eq!(d.waiting.load(SeqCst), 0);
    drop(held);
    assert!(web.await.is_ok());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scoped task's action on the app in front is checked again with the lock held; it can't act blind. Unscoped
/// tasks, requests that don't act on the front app and scripts in pages (checked by the page's app) aren't
#[tokio::test]
async fn a_scoped_action_is_checked_again_with_the_lock_held() {
    let (d, dir) = test_daemon("scope-recheck");
    let scoped = d.tasks.open("x", "test", Some("phone"), vec!["com.android.settings".into()], None).unwrap();
    let tap = Request::Tap { x: 1.0, y: 1.0, count: 1 };
    let mut g = d.inner.lock().await;
    let actor = crate::tasks::Admission::Actor(scoped.clone());
    let r = d.scope_recheck(&mut g, &tap, &actor, false).await;
    assert!(
        matches!(&r, Err(Response::Error { message, .. }) if message.contains("看不出前台") || message.contains("Can't tell")),
        "{r:?}"
    );
    let home = Request::PressButton { button: "home".into() };
    assert!(d.scope_recheck(&mut g, &home, &actor, false).await.is_ok(), "the way back is never held");
    let eval = Request::WebEval { target: String::new(), expression: "1".into(), timeout_ms: 1000 };
    assert!(d.scope_recheck(&mut g, &eval, &actor, false).await.is_ok(), "the page's app is checked in the Web lane");
    assert!(d.scope_recheck(&mut g, &tap, &crate::tasks::Admission::Free, false).await.is_ok());
    scoped.end(crate::tasks::End::Cancelled, "");
    let open = d.tasks.open("y", "test", Some("phone"), Vec::new(), None).unwrap();
    let r = d.scope_recheck(&mut g, &tap, &crate::tasks::Admission::Actor(open), false).await;
    assert!(r.is_ok(), "no scope: nothing to look up");
    drop(g);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The app in front, read again with the lock held: within the scope it goes on; another one is refused and
/// named; an unknown one only when the user just allowed acting on an unknown screen (it never joins the scope)
#[test]
fn the_app_in_front_is_judged_again_without_asking() {
    let ts = crate::tasks::Tasks::load(None);
    let t = ts.open("x", "test", Some("phone"), vec!["com.android.settings".into()], None).unwrap();
    let refused = |r: Result<(), Response>| match r {
        Err(Response::Error { message, .. }) => message,
        other => panic!("{other:?}"),
    };
    assert!(recheck_front(&t, "com.android.settings", false).is_ok());
    assert!(recheck_front(&t, "com.android.launcher3", false).is_ok(), "the home screen is always in scope");
    let m = refused(recheck_front(&t, "com.tencent.xin", false));
    assert!(m.contains("com.tencent.xin"), "{m}");
    assert!(refused(recheck_front(&t, "com.tencent.xin", true)).contains("com.tencent.xin"), "allowed was the unknown");
    assert!(recheck_front(&t, "", true).is_ok(), "the user just allowed this on an unknown screen");
    let m = refused(recheck_front(&t, "", false));
    assert!(m.contains("看不出前台") || m.contains("Can't tell"), "{m}");
    assert!(!m.contains("的 ，"), "no empty name in the text: {m}");
}

/// Requests that can't run are refused before they take the device lock and drop the cached tree
#[test]
fn hopeless_requests_are_refused_up_front() {
    let bad = [
        Request::Tap { x: 1.0, y: 1.0, count: 0 },
        Request::Tap { x: 1.0, y: 1.0, count: crate::protocol::MAX_TAP_COUNT + 1 },
        Request::Tap { x: f64::NAN, y: 1.0, count: 1 },
        Request::LongPress { x: 1.0, y: f64::INFINITY, seconds: 1.0 },
        Request::Swipe { from: (1.0, f64::NAN), to: (1.0, 2.0), seconds: 0.3, hold: 0.0 },
        Request::TapSequence { points: vec![] },
        Request::TapSequence { points: vec![(1.0, 1.0); crate::protocol::MAX_SEQUENCE_POINTS + 1] },
        Request::TapSequence { points: vec![(1.0, f64::NAN)] },
        Request::PressButton { button: "camera".into() },
    ];
    for r in bad {
        assert!(check_request(&r).is_err(), "{r:?}");
    }
    let good = [
        Request::Tap { x: 1.0, y: 1.0, count: crate::protocol::MAX_TAP_COUNT },
        Request::TapSequence { points: vec![(1.0, 1.0); crate::protocol::MAX_SEQUENCE_POINTS] },
        Request::PressButton { button: "home".into() },
        Request::PressButton { button: "volume_up".into() },
    ];
    for r in good {
        assert!(check_request(&r).is_ok(), "{r:?}");
    }
}

#[test]
fn a_tap_by_text_scrolls_within_bounds() {
    let tap = |max| Request::TapElement {
        text: "x".into(),
        index: 0,
        max_age_ms: 0,
        scroll: Some(crate::protocol::ScrollSearch { down: true, max }),
        selector: crate::protocol::ElementSelector::default(),
    };
    for (max, ok) in
        [(0, false), (1, true), (crate::protocol::MAX_SEARCH_SCROLLS, true), (16, false), (u32::MAX, false)]
    {
        assert_eq!(check_request(&tap(max)).is_ok(), ok, "{max}");
    }
    let plain = Request::TapElement {
        text: "x".into(),
        index: 0,
        max_age_ms: 0,
        scroll: None,
        selector: crate::protocol::ElementSelector::default(),
    };
    assert!(check_request(&plain).is_ok());
}

/// 调用方已经断开：还在排队等设备锁的请求不执行
#[tokio::test]
async fn queued_request_is_dropped_when_caller_is_gone() {
    let (d, dir) = test_daemon("gone");
    let busy = d.inner.lock().await;
    let (tx, rx) = tokio::sync::oneshot::channel();
    tx.send(()).unwrap();
    let r = d
        .handle(Request::Status, Instant::now(), CallCtx { gone: Some(rx), expect_serial: None, ..Default::default() })
        .await;
    drop(busy);
    assert!(
        matches!(&r, Response::Error { message, .. } if message.contains("已取消") || message.contains("cancelled")),
        "{r:?}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn display_identity_expires_on_rotation_resize_and_reconnect() {
    let size = ScreenSize { width: 393.0, height: 852.0 };
    let portrait = Some((size, Rotation::Portrait));
    let mut display = None;
    assert!(DisplayGeometry::update(&mut display, portrait));
    let first = display.clone().unwrap().id;
    assert!(!DisplayGeometry::update(&mut display, portrait));
    assert_eq!(display.as_ref().unwrap().id, first);
    assert!(DisplayGeometry::update(&mut display, Some((size, Rotation::UpsideDown))));
    assert_ne!(display.as_ref().unwrap().id, first);
    let zoom = ScreenSize { width: 375.0, height: 812.0 };
    assert!(DisplayGeometry::update(&mut display, Some((zoom, Rotation::UpsideDown))));
    assert!(DisplayGeometry::update(&mut display, None));
    assert!(!DisplayGeometry::update(&mut display, None));
    assert!(DisplayGeometry::update(&mut display, portrait));
    assert_ne!(display.as_ref().unwrap().id, first);
}

#[test]
fn a_down_dropped_in_the_queue_cannot_be_replayed() {
    let req = Request::Touch { phase: crate::protocol::TouchPhase::Down, x: 1., y: 2. };
    let ctx =
        CallCtx { expect_serial: Some("phone".into()), expect_view: Some("portrait".into()), ..Default::default() };
    let expired = Instant::now() - STALE - Duration::from_secs(1);
    assert!(matches!(admit(&req, expired, &ctx, Some("phone")), Err(Response::Error { retry_as_gesture: false, .. })));
}

/// The refusal of a coordinate measured on another display (either language)
fn is_display_changed(message: &str) -> bool {
    message.contains("画面已变化") || message.contains("display changed")
}

/// A fixture device that counts as connected and ready, so a request gets as far as checking the display
fn ready(g: &mut Inner) {
    g.state = crate::machine::DeviceState::Ready;
    g.device = Some(actl_device::Device { serial: "phone".into() });
}

#[tokio::test]
async fn coordinate_from_a_previous_view_is_rejected_before_dispatch() {
    let (d, dir) = test_daemon("previous-view");
    ready(&mut *d.inner.lock().await);
    let ctx = CallCtx { expect_view: Some("old-view".into()), ..Default::default() };
    let r = d.handle(Request::Tap { x: 3.0, y: 4.0, count: 1 }, Instant::now(), ctx).await;
    assert!(matches!(r, Response::Error { message, retry_as_gesture: false, .. } if is_display_changed(&message)));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn drag_continuations_only_validate_the_existing_view() {
    let (d, dir) = test_daemon("display-move-up");
    let mut g = d.inner.lock().await;
    ready(&mut g);
    DisplayGeometry::update(&mut g.dev.display, Some((ScreenSize { width: 393., height: 852. }, Rotation::Portrait)));
    let id = g.dev.display.as_ref().unwrap().id.clone();
    // A fresh measurement is held, so nothing asks adb; the touch stops at the missing scrcpy session
    let shown = actl_device::Display { width: 393, height: 852, density: 160, rotation: Rotation::Portrait };
    g.dev.metrics = Some((Instant::now(), shown));
    for phase in [crate::protocol::TouchPhase::Move, crate::protocol::TouchPhase::Up] {
        g.dev.touch_down = true;
        let _ = d.touch(&mut g, phase, 20., 50., Some(&id)).await;
        assert_eq!(g.dev.display.as_ref().unwrap().id, id);
        let stale = d.touch(&mut g, phase, 20., 50., Some("old")).await.unwrap_err();
        assert!(
            matches!(stale, Response::Error { message, retry_as_gesture: false, .. } if is_display_changed(&message))
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_known_view_losing_its_measurement_cannot_start_a_finger() {
    let (d, dir) = test_daemon("lost-display");
    let mut g = d.inner.lock().await;
    ready(&mut g);
    let size = ScreenSize { width: 393.0, height: 852.0 };
    DisplayGeometry::update(&mut g.dev.display, Some((size, Rotation::Portrait)));
    let ctx = CallCtx { expect_view: Some(g.dev.display.as_ref().unwrap().id.clone()), ..Default::default() };
    // what a reconnect does: the measurement goes, the view the page holds is no longer known
    d.drop_session(&mut g).await;
    drop(g);
    let req = Request::Touch { phase: crate::protocol::TouchPhase::Down, x: 20.0, y: 50.0 };
    let response = d.handle(req, Instant::now(), ctx).await;
    assert!(
        matches!(response, Response::Error { message, retry_as_gesture: false, .. } if is_display_changed(&message))
    );
    let g = d.inner.lock().await;
    assert!(g.dev.display.is_none());
    assert!(!g.dev.touch_down);
    std::fs::remove_dir_all(dir).unwrap();
}

/// 批量执行要求的设备不是正在控制的那台（例如拔线后改控了另一台）：不执行
#[tokio::test]
async fn request_for_another_device_is_refused() {
    let (d, dir) = test_daemon("expect");
    let ctx = CallCtx { gone: None, expect_serial: Some("00008130-AAAA".into()), ..Default::default() };
    let r = d.handle(Request::Status, Instant::now(), ctx).await;
    assert!(
        matches!(&r, Response::Error { message, .. } if message.contains("设备变了") || message.contains("device changed")),
        "{r:?}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn gesture_seconds_are_bounded() {
    let swipe = |s| Request::Swipe { from: (0.0, 0.0), to: (1.0, 1.0), seconds: s, hold: 0.0 };
    assert!(check_request(&swipe(0.3)).is_ok());
    // a held drag counts the hold too, and the hold can't be negative
    let held = |s, h| Request::Swipe { from: (0.0, 0.0), to: (1.0, 1.0), seconds: s, hold: h };
    assert!(check_request(&held(0.7, 0.6)).is_ok());
    assert!(check_request(&held(5.0, 5.0)).is_ok());
    let too_long = check_request(&held(5.0, 5.5)).unwrap_err();
    assert!(too_long.contains("hold"), "{too_long}");
    // a negative seconds isn't made up for by the hold
    assert!(check_request(&held(-0.5, 1.0)).is_err());
    assert!(check_request(&held(0.3, 20.0)).is_err());
    assert!(check_request(&held(0.7, -0.1)).is_err());
    assert!(check_request(&held(0.7, f64::NAN)).is_err());
    assert!(check_request(&swipe(1e6)).is_err());
    assert!(check_request(&swipe(-1.0)).is_err());
    assert!(check_request(&swipe(f64::NAN)).is_err());
    assert!(check_request(&Request::LongPress { x: 0.0, y: 0.0, seconds: 10.0 }).is_ok());
}

#[test]
fn corrupt_state_file_loads_as_default() {
    let p = std::env::temp_dir().join(format!("actl-state-{}.json", std::process::id()));
    std::fs::write(&p, b"{not json").unwrap();
    assert!(Persisted::load(&p).selected_serial.is_none());
    std::fs::remove_file(&p).unwrap();
}

#[test]
fn an_unlock_first_is_said_on_the_answers_first_line() {
    let took = Some(Duration::from_millis(14_100));
    // an action with `then=elements`: the note goes on the action's line, the screen after it stays below
    let r = with_unlock_note(
        Response::text_with("已按 home\n--- 操作后的界面 ---\nButton \"设置\"", Default::default()),
        took,
    );
    let Response::Text { text, outcome, .. } = &r else { panic!("{r:?}") };
    let lines: Vec<_> = text.lines().collect();
    assert!(lines[0].starts_with("已按 home") && lines[0].contains("14.1"), "{text}");
    assert_eq!(lines[1..], ["--- 操作后的界面 ---", "Button \"设置\""]);
    assert!(outcome.is_some());
    // a screenshot's caption, and an action that failed after the unlock
    let r =
        with_unlock_note(Response::Image { jpeg_base64: "x".into(), caption: "430x932".into(), geometry: None }, took);
    assert!(
        matches!(&r, Response::Image { caption, .. } if caption.starts_with("430x932") && caption.contains("14.1"))
    );
    let r = with_unlock_note(Response::error("没找到"), took);
    assert!(matches!(&r, Response::Error { message, .. } if message.starts_with("没找到") && message.contains("14.1")));
    // no unlock: the answer as it was
    let plain = Response::text_with("已按 home", Default::default());
    assert_eq!(with_unlock_note(plain.clone(), None), plain);
}

/// An older version's single flag is migrated when the daemon starts: every device counts as disabled, and
/// unlock-reset re-enables only the device it is for; with no device to go by it refuses
#[tokio::test]
async fn unlock_reset_re_enables_only_its_device() {
    use actl_l10n::{Lang, with_lang};
    const A: &str = "00008130-0019295E012B803A";
    const B: &str = "00008020-000925043499002E";
    let dir = std::env::temp_dir().join(format!("actl-core-unlock-reset-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    std::fs::write(dir.join("logs/UNLOCK-DISABLED"), "1700000000 still locked after entering the whole passcode\n")
        .unwrap();
    let d = Daemon::new(Config::from_env(&dir));
    d.cfg.write_passcode(A, "1111").unwrap();
    d.cfg.write_passcode(B, "2222").unwrap();
    assert!(d.unlock_cfg(Some(A)).disabled_by_failure() && d.unlock_cfg(Some(B)).disabled_by_failure());
    let mut g = d.inner.lock().await;
    assert!(d.unlock_reset(&g, None, None).is_err(), "no device controlled, none named");
    connect(&mut g, A, "phone");
    let text = with_lang(Lang::En, || d.unlock_reset(&g, Some(A), None)).unwrap();
    assert!(text.contains("re-enabled") && text.contains("older version"), "{text}");
    assert!(!d.unlock_cfg(Some(A)).disabled_by_failure());
    assert!(d.unlock_cfg(Some(B)).disabled_by_failure(), "B wasn't reset");
    assert!(dir.join("logs/UNLOCK-DISABLED").is_file(), "a downgraded daemon still sees B disabled");
    // B, the last device with a passcode: the older version's flag goes, a device connected later isn't disabled
    connect(&mut g, B, "Pixel");
    let text = with_lang(Lang::En, || d.unlock_reset(&g, Some(B), None)).unwrap();
    assert!(text.contains("is removed"), "{text}");
    assert!(!dir.join("logs/UNLOCK-DISABLED").exists() && !d.unlock_cfg(Some("NEW-DEVICE")).disabled_by_failure());
    drop(g);
    std::fs::remove_dir_all(dir).unwrap();
}

fn connect(g: &mut Inner, serial: &str, name: &str) {
    g.connected.push(actl_device::UsbDevice {
        serial: serial.into(),
        state: actl_device::ConnState::Device,
        transport_id: g.connected.len() as u64 + 1,
        model: String::new(),
        usb: true,
    });
    g.infos.entry(serial.into()).or_default().value =
        Some(actl_device::DeviceInfo { serial: serial.into(), name: name.into(), ..Default::default() });
}

/// unlock-reset never waits behind what holds the device (it may be entering a passcode whose wrong entry it would
/// clear), and an AI task can't send it
#[tokio::test]
async fn unlock_reset_is_refused_while_busy_and_to_tasks() {
    use actl_l10n::Lang;
    const A: &str = "00008130-0019295E012B803A";
    let (d, dir) = test_daemon("unlock-reset-busy");
    connect(&mut *d.inner.lock().await, A, "phone");
    let req = || Request::UnlockResetDevice { serial: Some(A.into()) };
    let refused = |r: &Response| matches!(r, Response::Error { .. });
    let held = d.inner.lock().await;
    let r = tokio::time::timeout(Duration::from_secs(2), d.handle(req(), Instant::now(), CallCtx::default()))
        .await
        .expect("answered at once, not queued");
    assert!(refused(&r), "{r:?}");
    drop(held);
    let r = d.handle(req(), Instant::now(), CallCtx::default()).await;
    assert!(!refused(&r), "{r:?}");
    // what older clients send means the controlled device: with none, there is nothing to re-enable
    let old = actl_l10n::scope(Lang::En, d.handle(Request::UnlockReset, Instant::now(), CallCtx::default())).await;
    assert!(matches!(&old, Response::Error { message, .. } if message.contains("--device")), "{old:?}");
    let task = CallCtx { task: Some("some-task-token".into()), ..Default::default() };
    assert!(refused(&d.handle(req(), Instant::now(), task).await));
    std::fs::remove_dir_all(dir).unwrap();
}

/// unlock-reset --device takes the serial of a device connected now, in either case: never a name (which may be
/// another device's by now), nor a device that isn't there; the caller's expected device is checked against the one
/// re-enabled
#[tokio::test]
async fn unlock_reset_takes_a_connected_serial_only() {
    const A: &str = "00008130-0019295E012B803A";
    const B: &str = "00008020-000925043499002E";
    let (d, dir) = test_daemon("unlock-reset-serial");
    // an older version's flag: every device disabled until reset one by one
    std::fs::create_dir_all(d.cfg.logs()).unwrap();
    std::fs::write(d.cfg.unlock_disabled_flag(), "1700000000 x\n").unwrap();
    d.cfg.unlock_disabled().migrate().unwrap();
    d.cfg.write_passcode(A, "1111").unwrap();
    d.cfg.write_passcode(B, "2222").unwrap();
    let mut g = d.inner.lock().await;
    assert!(d.unlock_reset(&g, Some(B), None).is_err(), "not connected");
    connect(&mut g, B, "Pixel");
    assert!(d.unlock_reset(&g, Some("Pixel"), None).is_err(), "a name, even one that matches now");
    assert!(d.unlock_cfg(Some(B)).disabled_by_failure());
    d.unlock_reset(&g, Some(&B.to_lowercase()), None).unwrap();
    assert!(!d.unlock_cfg(Some(B)).disabled_by_failure() && d.unlock_cfg(Some(A)).disabled_by_failure());
    connect(&mut g, A, "phone");
    drop(g);
    let wrong = CallCtx { expect_serial: Some(B.into()), ..Default::default() };
    let r = d.handle(Request::UnlockResetDevice { serial: Some(A.into()) }, Instant::now(), wrong).await;
    assert!(matches!(r, Response::Error { .. }), "{r:?}");
    assert!(d.unlock_cfg(Some(A)).disabled_by_failure(), "the expected device didn't match: nothing re-enabled");
    let right = CallCtx { expect_serial: Some(A.into()), ..Default::default() };
    let r = d.handle(Request::UnlockResetDevice { serial: Some(A.into()) }, Instant::now(), right).await;
    assert!(!matches!(r, Response::Error { .. }), "{r:?}");
    assert!(!d.unlock_cfg(Some(A)).disabled_by_failure());
    std::fs::remove_dir_all(dir).unwrap();
}

/// The wait takes no lock and is no action; recording and permissions go where a phone's own commands go; the scoped
/// task is asked about the ones that reach beyond the task's apps
#[test]
fn the_new_requests_take_the_lanes_and_checks_they_should() {
    use crate::protocol::PermissionState;
    let wait = Request::WaitForDevice { timeout_ms: 5000 };
    assert!(matches!(lane(&wait), Lane::WaitDevice));
    assert!(!wait.is_device_action(), "read-only: no stale drop, no refusal during a task");
    assert_eq!(crate::tasks::scope_check(&wait), None, "no confirmation in a scoped task");
    assert!(!crate::tasks::observes(&wait), "it doesn't show the agent the screen");
    let start = Request::RecordStart { max_seconds: 60, bit_rate_mbps: 8, size: None };
    let stop = Request::RecordStop { path: None };
    let perm = Request::SetPermission { app: "x".into(), permission: "CAMERA".into(), state: PermissionState::Grant };
    assert!(matches!(lane(&start), Lane::Apart) && matches!(lane(&perm), Lane::Apart));
    assert!(matches!(lane(&stop), Lane::Install), "copying takes long: a long pass");
    for r in [&start, &stop, &perm] {
        assert!(r.is_device_action());
    }
    assert!(matches!(crate::tasks::scope_check(&start), Some(crate::tasks::Check::Always { .. })));
    assert!(matches!(crate::tasks::scope_check(&perm), Some(crate::tasks::Check::Always { .. })));
}

#[test]
fn the_new_requests_are_checked_before_the_phone() {
    use crate::protocol::PermissionState;
    let ok = |r: Request| check_request(&r).is_ok();
    assert!(ok(Request::WaitForDevice { timeout_ms: 1000 }) && ok(Request::WaitForDevice { timeout_ms: 600_000 }));
    assert!(!ok(Request::WaitForDevice { timeout_ms: 999 }) && !ok(Request::WaitForDevice { timeout_ms: 600_001 }));
    let start = |s: u32, b: u32, size: Option<&str>| Request::RecordStart {
        max_seconds: s,
        bit_rate_mbps: b,
        size: size.map(Into::into),
    };
    assert!(ok(start(5, 1, None)) && ok(start(1800, 20, Some("1080x2400"))));
    assert!(!ok(start(4, 8, None)) && !ok(start(1801, 8, None)) && !ok(start(60, 0, None)) && !ok(start(60, 21, None)));
    for bad in ["1080x2400; reboot", "$(id)", "1080 x 2400", "1080x", "x1080", "-1080x20", "1080x2400\nid"] {
        assert!(!ok(start(60, 8, Some(bad))), "{bad:?}");
    }
    assert!(!ok(Request::RecordStop { path: Some("relative/dir".into()) }));
    assert!(ok(Request::RecordStop { path: Some("/tmp/x".into()) }));
    let perm =
        |p: &str| Request::SetPermission { app: "x".into(), permission: p.into(), state: PermissionState::Revoke };
    assert!(ok(perm("POST_NOTIFICATIONS")) && ok(perm("android.permission.CAMERA")));
    for bad in ["x; rm -rf /", "a b", "$(id)", "a|b", ""] {
        assert!(!ok(perm(bad)), "{bad:?}");
    }
}
