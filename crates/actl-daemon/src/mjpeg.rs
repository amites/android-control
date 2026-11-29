//! A picture stream for the control page without scrcpy-server ([`crate::protocol::Request::MjpegStream`]): the
//! fallback when the phone's H.264 video isn't available (the jar couldn't be fetched, the session won't open).
//!
//! The daemon takes screenshots over adb one after the other and sends them as a `multipart/x-mixed-replace` HTTP
//! answer, the format the viewer's MJPEG reader already understands (`video::hub`, one stream per phone for all its
//! pages). A screenshot takes a few hundred milliseconds, so this is a few frames a second at best; a frame equal to
//! the last one isn't sent again.
//!
//! No device lock is taken: a screenshot is its own adb stream and touches nothing the lock protects, and a page
//! shouldn't wait behind a long action to see the screen. The device is the one the published snapshot names.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use crate::core::Daemon;
use crate::protocol::Response;

/// The multipart boundary (the one the viewer's reader expects)
const BOUNDARY: &str = "--BoundaryString";
/// The pause between two screenshots: with the capture itself this gives about three frames a second
const FRAME_GAP: Duration = Duration::from_millis(100);
/// After a screenshot failed, the next one is tried this much later; this many failures in a row end the stream
const RETRY_AFTER: Duration = Duration::from_secs(1);
const MAX_FAILURES: u32 = 5;
/// The longer side of a frame, in pixels: a full-resolution phone screen would be megabytes a second
const MAX_SIDE: u32 = 1280;
const JPEG_QUALITY: u8 = 70;

/// Serves one [`crate::protocol::Request::MjpegStream`] connection until either side closes it
pub(crate) async fn stream(
    d: &Daemon,
    reader: BufReader<OwnedReadHalf>,
    mut w: OwnedWriteHalf,
    expect_serial: Option<String>,
) {
    // held while the stream runs; a switch to another device ends it ([`crate::admission`])
    let pass = match d.gate.admit(None) {
        Ok(p) => p,
        Err(e) => return answer(&mut w, Response::error(e)).await,
    };
    let device = match open(d, expect_serial.as_deref()) {
        Ok(p) => p,
        Err(e) => return answer(&mut w, Response::error(e)).await,
    };
    let mut line = serde_json::to_string(&Response::text("streaming")).unwrap_or_default();
    line.push('\n');
    if w.write_all(line.as_bytes()).await.is_err() {
        return;
    }
    // ends when the daemon switches to another device: the page then asks for that one's picture
    let until = async {
        tokio::select! {
            () = d.controlled_changes_from(&device.serial) => {}
            () = pass.revoked() => {}
        }
    };
    let shots = Shots { device: device.clone() };
    relay(shots, reader, w, until).await;
}

async fn answer(w: &mut OwnedWriteHalf, r: Response) {
    let mut line = serde_json::to_string(&r).unwrap_or_default();
    line.push('\n');
    let _ = w.write_all(line.as_bytes()).await;
}

/// The controlled phone: the device the page shows (`expect_serial`) or else none
fn open(d: &Daemon, expect_serial: Option<&str>) -> Result<actl_device::Device, String> {
    let serial = d.controlled_serial().ok_or(actl_l10n::tr!("手机未连接", "Phone not connected"))?;
    if expect_serial.is_some_and(|u| !u.eq_ignore_ascii_case(&serial)) {
        return Err(actl_l10n::tr!("正在控制的设备变了", "The controlled device changed").into());
    }
    Ok(actl_device::Device { serial })
}

/// Where the frames come from: the phone, or a test's own
trait Frames {
    /// The next picture as JPEG
    async fn next(&mut self) -> Result<Vec<u8>, String>;
}

struct Shots {
    device: actl_device::Device,
}

impl Frames for Shots {
    async fn next(&mut self) -> Result<Vec<u8>, String> {
        let png = self.device.screenshot_png().await.map_err(|e| e.to_string())?;
        // decoding and encoding a full screen is CPU work: off the daemon's single thread
        tokio::task::spawn_blocking(move || frame_jpeg(&png)).await.map_err(|e| e.to_string())?
    }
}

/// A screenshot scaled down to [`MAX_SIDE`] and encoded as JPEG
fn frame_jpeg(png: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    let long = img.width().max(img.height());
    let img = if long > MAX_SIDE {
        let k = f64::from(MAX_SIDE) / f64::from(long);
        let (w, h) = ((f64::from(img.width()) * k).round() as u32, (f64::from(img.height()) * k).round() as u32);
        img.resize_exact(w.max(1), h.max(1), image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY);
    enc.encode_image(&img.to_rgb8()).map_err(|e| e.to_string())?;
    Ok(out)
}

/// One part of the multipart answer
fn part(jpeg: &[u8]) -> Vec<u8> {
    let mut p =
        format!("{BOUNDARY}\r\nContent-type: image/jpeg\r\nContent-Length: {}\r\n\r\n", jpeg.len()).into_bytes();
    p.extend_from_slice(jpeg);
    p.extend_from_slice(b"\r\n");
    p
}

/// Sends frames to the client until either side is done, or `until` (the daemon switched devices). The client sends
/// nothing after its request: end of input from it means it went away (a still screen would otherwise never show
/// that, nothing being written)
async fn relay(
    mut frames: impl Frames,
    mut client_r: impl AsyncRead + Unpin,
    mut client_w: impl AsyncWrite + Unpin,
    until: impl std::future::Future<Output = ()>,
) {
    let send = async {
        let head = format!(
            "HTTP/1.1 200 OK\r\nServer: android-control\r\nConnection: close\r\nCache-Control: no-cache\r\nContent-Type: multipart/x-mixed-replace; boundary={BOUNDARY}\r\n\r\n"
        );
        if client_w.write_all(head.as_bytes()).await.is_err() {
            return;
        }
        let mut last: Option<Vec<u8>> = None;
        let mut failures = 0;
        loop {
            match frames.next().await {
                Ok(jpeg) => {
                    failures = 0;
                    // a still screen costs the page nothing
                    if last.as_deref() != Some(jpeg.as_slice()) {
                        if client_w.write_all(&part(&jpeg)).await.is_err() || client_w.flush().await.is_err() {
                            return;
                        }
                        last = Some(jpeg);
                    }
                    tokio::time::sleep(FRAME_GAP).await;
                }
                Err(e) => {
                    failures += 1;
                    tracing::debug!("screenshot for the picture stream failed ({failures}): {e}");
                    if failures >= MAX_FAILURES {
                        return;
                    }
                    tokio::time::sleep(RETRY_AFTER).await;
                }
            }
        }
    };
    tokio::select! {
        () = until => {}
        () = send => {}
        _ = async {
            let mut b = [0u8; 64];
            while matches!(client_r.read(&mut b).await, Ok(n) if n > 0) {}
        } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives the frames it was made with, then waits for ever
    struct Fixed(std::collections::VecDeque<Vec<u8>>);

    impl Frames for Fixed {
        async fn next(&mut self) -> Result<Vec<u8>, String> {
            match self.0.pop_front() {
                Some(f) => Ok(f),
                None => std::future::pending().await,
            }
        }
    }

    const JPEG: &[u8] = b"\xff\xd8\xff\xd9";

    /// Frames reach the client as multipart parts, a repeated frame once; the client going away ends the stream
    #[tokio::test]
    async fn frames_are_sent_as_parts_and_a_still_screen_once() {
        let (client, mut page) = tokio::io::duplex(4096);
        let (client_r, client_w) = tokio::io::split(client);
        let frames = Fixed([JPEG.to_vec(), JPEG.to_vec(), b"\xff\xd8\x00\xff\xd9".to_vec()].into());
        let relayed = tokio::spawn(relay(frames, client_r, client_w, std::future::pending()));
        let mut got = Vec::new();
        let want_parts = [part(JPEG), part(b"\xff\xd8\x00\xff\xd9")].concat();
        while !got.ends_with(&want_parts) {
            let mut b = [0u8; 512];
            let n = tokio::time::timeout(Duration::from_secs(2), page.read(&mut b)).await.expect("frames").unwrap();
            assert!(n > 0);
            got.extend_from_slice(&b[..n]);
        }
        let text = String::from_utf8_lossy(&got);
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n") && text.contains("multipart/x-mixed-replace"), "{text}");
        assert_eq!(text.matches("Content-Length: 4\r\n").count(), 1, "the repeated frame is sent once");
        drop(page);
        tokio::time::timeout(Duration::from_secs(2), relayed).await.expect("ends with the page").unwrap();
    }

    /// The daemon switching to another device ends the stream (the page asks again, for the new one)
    #[tokio::test]
    async fn a_switch_to_another_device_ends_the_stream() {
        let (d, dir) = crate::core::tests::test_daemon("mjpeg-switch");
        d.fake_controlled("phone");
        let (client, _page) = tokio::io::duplex(1024);
        let (client_r, client_w) = tokio::io::split(client);
        let relayed = relay(Fixed(Default::default()), client_r, client_w, d.controlled_changes_from("phone"));
        tokio::pin!(relayed);
        assert!(tokio::time::timeout(Duration::from_millis(50), &mut relayed).await.is_err(), "same device: goes on");
        d.fake_controlled("tablet");
        tokio::time::timeout(Duration::from_secs(1), relayed).await.expect("ended by the switch");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Asked for a device the daemon doesn't control (the page hasn't noticed a switch): refused, nothing opened
    #[tokio::test]
    async fn another_device_than_the_controlled_one_is_refused() {
        let (d, dir) = crate::core::tests::test_daemon("mjpeg-other");
        let e = open(&d, Some("phone")).err().unwrap();
        assert!(e.contains("not connected") || e.contains("未连接"), "{e}");
        d.fake_controlled("phone");
        let e = open(&d, Some("tablet")).err().unwrap();
        assert!(e.contains("changed") || e.contains("变了"), "{e}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_large_screenshot_is_scaled_down() {
        let img = image::RgbImage::from_pixel(1080, 2400, image::Rgb([10, 20, 30]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let jpeg = frame_jpeg(&png).unwrap();
        let back = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((back.width(), back.height()), (576, 1280));
    }
}
