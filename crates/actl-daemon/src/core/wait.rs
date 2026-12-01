//! `WaitForDevice`: returns once the controlled phone is ready. It watches the published snapshot (the same channel
//! `status` reads, which every supervision round and every request publishes to), so it adds no polling of adb and
//! never takes the device lock.

use super::*;

/// Pends for good unless the caller goes away (see [`CallCtx::gone`])
async fn caller_gone(gone: &mut Option<tokio::sync::oneshot::Receiver<()>>) {
    match gone {
        Some(rx) => {
            if rx.await.is_err() {
                std::future::pending::<()>().await;
            }
        }
        None => std::future::pending::<()>().await,
    }
}

/// What a wait that ran out says: how long, the state the phone is in and what to do about it
pub(super) fn timeout_message(waited: Duration, state: &DeviceState) -> String {
    let secs = waited.as_secs();
    actl_l10n::trf!(
        "等了 {secs} 秒,手机还没就绪。现在的状态:{}",
        "The phone wasn't ready after {secs} s. Current state: {}",
        state.describe()
    )
}

impl Daemon {
    /// Waits up to `timeout` for the state to be `Ready`. `expect_serial`: the device the caller (a task) is bound to
    pub(crate) async fn wait_for_device(
        &self,
        timeout: Duration,
        expect_serial: Option<&str>,
        gone: &mut Option<tokio::sync::oneshot::Receiver<()>>,
    ) -> Response {
        let began = Instant::now();
        let mut snap = self.snap.subscribe();
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        loop {
            let (state, device) = {
                let s = snap.borrow_and_update();
                (s.state.clone(), s.device.clone())
            };
            if state == DeviceState::Ready {
                let label = device.as_ref().map(device_label).unwrap_or_default();
                if let (Some(want), Some(d)) = (expect_serial, &device)
                    && !d.serial.eq_ignore_ascii_case(want)
                {
                    return Response::error(actl_l10n::trf!(
                        "正在控制的设备变了(原来是 {want},现在是 {})",
                        "The controlled device changed (it was {want}, now {})",
                        d.serial
                    ));
                }
                let waited = began.elapsed();
                let text = if waited < Duration::from_millis(100) {
                    actl_l10n::trf!("手机已就绪:{label}(不用等)", "The phone is ready: {label} (no wait needed)")
                } else {
                    actl_l10n::trf!(
                        "手机已就绪:{label}(等了 {:.1} 秒)",
                        "The phone is ready: {label} (waited {:.1} s)",
                        waited.as_secs_f64()
                    )
                };
                return Response::text(text);
            }
            tokio::select! {
                r = snap.changed() => {
                    if r.is_err() {
                        return Response::error(timeout_message(began.elapsed(), &state));
                    }
                }
                () = &mut deadline => return Response::error(timeout_message(began.elapsed(), &state)),
                () = caller_gone(gone) => {
                    return Response::error(actl_l10n::tr!(
                        "调用方已取消,不再等手机",
                        "The caller cancelled; no longer waiting for the phone"
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::test_daemon;
    use super::*;

    fn set(d: &Daemon, state: DeviceState, serial: &str) {
        d.snap.send_modify(|s| {
            s.state = state;
            s.device = Some(DeviceInfo { serial: serial.into(), name: "Pixel".into(), ..Default::default() });
        });
    }

    fn text(r: &Response) -> String {
        match r {
            Response::Text { text, .. } => text.clone(),
            Response::Error { message, .. } => format!("ERR {message}"),
            Response::Image { .. } => String::new(),
        }
    }

    #[tokio::test]
    async fn a_ready_phone_returns_at_once_with_its_serial() {
        let (d, dir) = test_daemon("wait-ready");
        set(&d, DeviceState::Ready, "R58M1");
        let t = Instant::now();
        let r =
            actl_l10n::scope(actl_l10n::Lang::En, d.wait_for_device(Duration::from_secs(30), None, &mut None)).await;
        assert!(t.elapsed() < Duration::from_secs(1));
        assert!(
            matches!(&r, Response::Text { text, .. } if text.contains("R58M1") && text.contains("no wait needed")),
            "{r:?}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_phone_that_becomes_ready_ends_the_wait_and_says_how_long() {
        let (d, dir) = test_daemon("wait-becomes");
        set(&d, DeviceState::Preparing { last_error: None }, "R58M1");
        let d2 = d.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            set(&d2, DeviceState::Ready, "R58M1");
        });
        let r =
            actl_l10n::scope(actl_l10n::Lang::En, d.wait_for_device(Duration::from_secs(30), None, &mut None)).await;
        let t = text(&r);
        assert!(t.contains("is ready") && t.contains("waited 0.") && t.contains("R58M1"), "{t}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Every state a phone can be stuck in is named, with what to do, when the time runs out
    #[tokio::test]
    async fn a_timeout_names_the_state_and_what_to_do() {
        let (d, dir) = test_daemon("wait-timeout");
        let cases = [
            (DeviceState::Absent, "not connected"),
            (DeviceState::NeedsTrust, "tap “Allow”"),
            (DeviceState::Offline { adb: "offline".into() }, "replug the cable"),
            (DeviceState::Preparing { last_error: None }, "Preparing the phone"),
            (DeviceState::NeedsSelection, "android-control select"),
            (DeviceState::ClaimedElsewhere { by: "work".into() }, "controlled by the instance work"),
        ];
        for (state, want) in cases {
            set(&d, state, "R58M1");
            let r =
                actl_l10n::scope(actl_l10n::Lang::En, d.wait_for_device(Duration::from_millis(150), None, &mut None))
                    .await;
            let t = text(&r);
            assert!(t.starts_with("ERR The phone wasn't ready after 0 s") && t.contains(want), "{want}: {t}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_cancelled_caller_ends_the_wait_promptly() {
        let (d, dir) = test_daemon("wait-cancel");
        set(&d, DeviceState::Absent, "");
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let _ = tx.send(());
        });
        let t = Instant::now();
        let r = d.wait_for_device(Duration::from_secs(60), None, &mut Some(rx)).await;
        assert!(t.elapsed() < Duration::from_secs(5));
        assert!(text(&r).starts_with("ERR"), "{r:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Other requests are served while one waits: it holds no lock
    #[tokio::test]
    async fn status_style_requests_are_served_during_a_wait() {
        let (d, dir) = test_daemon("wait-lock");
        set(&d, DeviceState::Absent, "");
        let waiting = d.handle(Request::WaitForDevice { timeout_ms: 20_000 }, Instant::now(), CallCtx::default());
        let meanwhile = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let r = tokio::time::timeout(
                Duration::from_secs(5),
                d.handle(Request::ListDevices, Instant::now(), CallCtx::default()),
            )
            .await
            .expect("the device lock is free during a wait");
            assert!(!matches!(r, Response::Image { .. }));
            set(&d, DeviceState::Ready, "R58M1");
        };
        let (r, ()) =
            tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(waiting, meanwhile) }).await.unwrap();
        assert!(text(&r).contains("R58M1"), "{r:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
