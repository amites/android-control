//! Developer tools: screen recording on the phone (`RecordStart`, `RecordStop`) and `SetPermission`.
//!
//! The recorder itself runs on the phone ([`actl_device::record`]); this side starts and stops it and copies the
//! segments to this machine. Nothing is kept here about a recording: the phone's directory is the state, so a stop
//! works after the cable was unplugged, or after the daemon was restarted.

use std::path::{Path, PathBuf};

use actl_device::Device;
use actl_device::record::{self, RecordOptions, StopReport};

use crate::core::Daemon;
use crate::error::Result;

/// The default place for recordings, in the data directory
const RECORDINGS_DIR: &str = "recordings";
/// Host file names: `segment-001.mp4`, then `segment-001-1.mp4` where that name is taken
const FILE_STEM: &str = "segment-";
const FILE_EXT: &str = "mp4";
/// Most name variants tried before giving up on a clashing name
const MAX_NAME_TRIES: u32 = 1000;
const MIB: u64 = 1024 * 1024;

/// What a recording captures, said in every start and stop result
pub(crate) fn notice() -> &'static str {
    actl_l10n::tr!(
        "注意:录屏会录下屏幕上的一切,包括其他 App 的通知。屏幕熄灭时不会录到任何内容,当时那一段可能就此结束。有 DRM 或安全标记的窗口是黑的。文件只留在这台机器上,没有加密。",
        "Note: the recording captures everything on screen, including notifications from other apps. Nothing is captured while the screen is off, and the segment may end then. DRM and secure windows are black. The files stay on this machine, unencrypted."
    )
}

/// `20261130T153000Z` for `secs` since the epoch (UTC)
pub(crate) fn utc_stamp(secs: u64) -> String {
    let t = crate::eventlog::format_utc(secs);
    let mut out: String = t.chars().filter(|c| !matches!(c, '-' | ':')).collect();
    out = out.replace(' ', "T");
    out.push('Z');
    out
}

/// A directory made private (mode 0700) where it is new; one that exists is left as it is
fn make_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    if !dir.is_dir() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotADirectory, "not a directory"));
    }
    Ok(())
}

/// A new file (mode 0600) in `dir` named like `n`, never replacing one that exists
fn create_unique(dir: &Path, n: usize) -> std::io::Result<(std::fs::File, PathBuf)> {
    use std::os::unix::fs::OpenOptionsExt;
    for attempt in 0..MAX_NAME_TRIES {
        let name = if attempt == 0 {
            format!("{FILE_STEM}{n:03}.{FILE_EXT}")
        } else {
            format!("{FILE_STEM}{n:03}-{attempt}.{FILE_EXT}")
        };
        let path = dir.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
            Ok(f) => return Ok((f, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no free file name"))
}

fn size_text(bytes: u64) -> String {
    if bytes >= MIB { format!("{:.1} MB", bytes as f64 / MIB as f64) } else { format!("{} KB", bytes.div_ceil(1024)) }
}

/// Says so when the recorder loop gave up because `screenrecord` kept ending early
fn early_note(st: &actl_device::record::RecordState) -> String {
    let Some(times) = st.early else { return String::new() };
    let code = st.error.map(|c| c.to_string()).unwrap_or_else(|| "?".into());
    actl_l10n::trf!(
        "\n录屏进程连续 {times} 次很快就结束了(screenrecord 退出码 {code}),所以录屏自己停了;上面是已有的片段。",
        "\nThe recorder kept ending early ({times} times in a row, screenrecord exit code {code}), so the recording stopped by itself; the segments above are what was captured."
    )
}

/// The answer to a stop that copied files
fn stop_text(report: &StopReport, files: &[(PathBuf, u64)], dir: &Path) -> String {
    let st = &report.state;
    let (n, total) = (files.len(), size_text(files.iter().map(|f| f.1).sum()));
    let secs = st.seconds().unwrap_or(0);
    let mut out = if report.was_running {
        actl_l10n::trf!(
            "已结束录屏,取回 {n} 段(共 {total}),约录了 {secs} 秒,存在 {}:",
            "Stopped the recording and copied {n} segment(s), {total} in all, about {secs} s recorded, to {}:",
            dir.display()
        )
    } else {
        actl_l10n::trf!(
            "录屏早已结束(到时间或进程已退出),取回 {n} 段(共 {total}),约录了 {secs} 秒,存在 {}:",
            "The recording had already ended (time limit reached, or the recorder exited); copied {n} segment(s), {total} in all, about {secs} s recorded, to {}:",
            dir.display()
        )
    };
    for (path, bytes) in files {
        out += &format!("\n  {}  ({})", path.display(), size_text(*bytes));
    }
    out += actl_l10n::tr!(
        "\n每段是单独的 MP4 文件(一段最长 180 秒),没有拼接,也不需要 ffmpeg。",
        "\nEach segment is a separate MP4 file (at most 180 s each); they are not joined, and no ffmpeg is used."
    );
    out += &early_note(st);
    if report.forced {
        out += actl_l10n::tr!(
            "\n录屏进程没有正常退出,被强制结束了,最后一段可能播放不了。",
            "\nThe recorder did not exit when asked and was terminated, so the last segment may not play."
        );
    }
    out + "\n" + notice()
}

impl Daemon {
    /// Starts a recording on `device`; returns at once, the recorder runs on the phone
    pub(crate) async fn record_start(
        &self,
        device: &Device,
        max_seconds: u32,
        bit_rate_mbps: u32,
        size: Option<&str>,
    ) -> Result<String> {
        let size = size.map(crate::protocol::parse_record_size).transpose()?;
        let opts = RecordOptions { max_seconds, bit_rate_mbps, size };
        let _one = self.record_lock.lock().await;
        record::start(device, &opts).await?;
        let size_text = size
            .map_or(actl_l10n::tr!("手机屏幕的大小", "the phone's own size").to_owned(), |(w, h)| {
                format!("{w}x{h}")
            });
        let segment = record::SEGMENT_SECONDS;
        Ok(actl_l10n::trf!(
            "已开始录屏:最长 {max_seconds} 秒,{bit_rate_mbps} Mbps,画面 {size_text},每 {segment} 秒一个文件。录屏进程在手机上运行,拔掉数据线也不会停;用 android_record_stop 结束并取回文件(重连或守护进程重启后也行)。\n{}",
            "Recording started: up to {max_seconds} s, {bit_rate_mbps} Mbps, {size_text}, one file every {segment} s. The recorder runs on the phone and keeps going if the cable is unplugged; end it and copy the files with android_record_stop (it also works after a reconnect or a daemon restart).\n{}",
            notice()
        ))
    }

    /// Ends the recording on `device` and copies its segments here. `path`: the directory to copy into
    pub(crate) async fn record_stop(&self, device: &Device, path: Option<&str>) -> Result<String> {
        let _one = self.record_lock.lock().await;
        let report = record::stop(device).await?;
        let st = &report.state;
        if !st.exists {
            return Ok(actl_l10n::tr!(
                "手机上没有在录屏,也没有留下录屏文件。",
                "Nothing is recording on the phone, and there are no recording files on it."
            )
            .to_owned());
        }
        if st.segments.is_empty() {
            record::discard(device).await?;
            let code = st.error.map(|c| format!(" (screenrecord {c})")).unwrap_or_default();
            return Ok(actl_l10n::trf!(
                "录屏没有产生任何视频文件{code},已清理手机上的目录。屏幕一直是熄灭的、被系统拒绝或时间太短都会这样。{}",
                "The recording produced no video{code}; the directory on the phone was cleaned up. This happens when the screen stayed off, the system refused, or it was too short.{}",
                early_note(st)
            ));
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        let dir = match path {
            Some(p) => PathBuf::from(p),
            None => self.cfg.data_dir.join(RECORDINGS_DIR).join(utc_stamp(now)),
        };
        make_dir(&dir)?;
        let mut files: Vec<(PathBuf, u64)> = Vec::new();
        for (i, seg) in st.segments.iter().enumerate() {
            let copied = copy_segment(device, seg, &dir, i + 1).await;
            match copied {
                Ok(done) => files.push(done),
                Err(e) => {
                    // what this call made is removed, so a second try starts clean; the phone still has everything
                    for (p, _) in &files {
                        let _ = std::fs::remove_file(p);
                    }
                    return Err(crate::error::Error::Msg(actl_l10n::trf!(
                        "取回录屏失败:{e}。文件还在手机上,再调一次 android_record_stop 重试",
                        "Copying the recording failed: {e}. The files are still on the phone; call android_record_stop again to retry"
                    )));
                }
            }
        }
        record::discard(device).await?;
        Ok(stop_text(&report, &files, &dir))
    }

    /// `pm grant` / `pm revoke`, for the package `package` already resolved
    pub(crate) async fn set_permission_on(
        &self,
        device: &Device,
        package: &str,
        permission: &str,
        grant: bool,
    ) -> Result<String> {
        let full = crate::protocol::normalize_permission(permission)?;
        device.set_permission(package, &full, grant).await?;
        Ok(if grant {
            actl_l10n::trf!("已授予 {package} 权限 {full}", "Granted {full} to {package}")
        } else {
            actl_l10n::trf!(
                "已撤销 {package} 的权限 {full}(安卓会因此结束这个 App 的进程)",
                "Revoked {full} from {package} (Android ends the app's process when a permission is revoked)"
            )
        })
    }
}

/// Copies one segment into `dir` as the `n`th file; removes the partial file when it fails
async fn copy_segment(
    device: &Device,
    seg: &record::Segment,
    dir: &Path,
    n: usize,
) -> std::result::Result<(PathBuf, u64), String> {
    let (file, path) = create_unique(dir, n).map_err(|e| e.to_string())?;
    let mut out = tokio::fs::File::from_std(file);
    let got = device.pull(&seg.remote(), &mut out, seg.bytes).await;
    let flushed = tokio::io::AsyncWriteExt::flush(&mut out).await;
    drop(out);
    let outcome = match (got, flushed) {
        (Ok(bytes), Ok(())) if bytes == seg.bytes => Ok((path.clone(), bytes)),
        (Ok(bytes), Ok(())) => Err(format!("{} {bytes} / {}", seg.name, seg.bytes)),
        (Err(e), _) => Err(e.to_string()),
        (_, Err(e)) => Err(e.to_string()),
    };
    if outcome.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    outcome
}

#[cfg(test)]
mod tests;
