//! Developer tools (`ANDROID_CONTROL_DEV_TOOLS`): the phone's logcat, crash reports, installing and removing apps.
//!
//! The MCP server only lists these tools when the switch is on; the daemon always understands the requests.
//!
//! Logs come from `logcat` (`actl_device::Device::log_stream`), which here only streams what happens from now on, so
//! the first `AppLogs` request starts a capture into a ring buffer (at most [`MAX_LINES`]); later requests read from
//! it, which is what makes `since` work. The capture follows the controlled device: it stops when the daemon switches
//! to another device or the device goes offline, and after [`IDLE`] without a request (checked by the health check,
//! see [`Daemon::log_housekeeping`]), so a session that used the tool once doesn't keep a log stream running.
//!
//! The reader task only ever awaits the next entry: cancelling a read half-way (as a `select!` against a timer would)
//! could leave the stream out of step.
//!
//! Verbose and debug lines are dropped ([`kept`]). The rest is still every app and service, tens of lines a second,
//! so the buffer is bounded by size as well as by count ([`MAX_BYTES`]): messages are cut to [`MAX_LINE_CHARS`]. How
//! far back it reaches depends on how busy the phone is, so every answer says so.
//!
//! Logcat lines carry a tag and a pid, not a package: an app is found by its package's running processes (`pidof`),
//! by its package name in the message (a crash names it), or by a tag equal to what was asked.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use actl_device::{AppInfo, LogEntry, LogLevel};
use tokio::task::JoinHandle;

use crate::core::{Daemon, Inner};

const MAX_LINES: usize = 20_000;
/// Text kept in the buffer (messages, tags, buffer names); the oldest lines go first
const MAX_BYTES: usize = 8 * 1024 * 1024;
const IDLE: Duration = Duration::from_secs(15 * 60);
/// Longest crash report text returned; the start holds the process, the package and the exception
const MAX_REPORT_CHARS: usize = 40_000;
const MAX_LINE_CHARS: usize = 600;
/// The first line arrives a moment after recording starts; a gap larger than this means older lines were dropped
const DROPPED_MARGIN: u64 = 3;
/// Most crash reports listed
const MAX_REPORTS: usize = 50;
/// The file name an APK must have
const APK_EXTENSION: &str = "apk";

pub(crate) struct Capture {
    serial: String,
    started: Instant,
    buf: Arc<Mutex<Buffer>>,
    last_query: Instant,
    task: JoinHandle<()>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Daemon {
    pub(crate) async fn app_logs(
        &self,
        g: &mut Inner,
        process: &str,
        grep: &str,
        since: Duration,
        limit: usize,
        errors_only: bool,
    ) -> crate::error::Result<String> {
        let device = g.device.clone().ok_or(actl_l10n::tr!("手机未连接", "Phone not connected"))?;
        let running = g.dev.log_capture.as_ref().is_some_and(|c| c.serial == device.serial && !c.task.is_finished());
        if !running {
            let mut stream = device.log_stream().await?;
            let buf = Arc::new(Mutex::new(Buffer::default()));
            let b = buf.clone();
            let task = tokio::spawn(async move {
                // never cancelled mid-entry (see the module docs); stopped by aborting the task
                while let Ok(e) = stream.next().await {
                    if kept(&e) {
                        b.lock().unwrap_or_else(|p| p.into_inner()).push(Instant::now(), compact(e));
                    }
                }
            });
            let now = Instant::now();
            g.dev.log_capture =
                Some(Capture { serial: device.serial.clone(), started: now, buf, last_query: now, task });
        }
        if let Some(c) = g.dev.log_capture.as_mut() {
            c.last_query = Instant::now();
        }

        // an app's name or package name → its package and running processes; anything else is taken as a tag
        let wanted = if process.is_empty() { None } else { Some(self.log_target(g, &device, process).await) };
        let c = g.dev.log_capture.as_ref().expect("set above");
        let filter = LogFilter::new(wanted.as_ref(), grep, errors_only);
        let from = Instant::now().checked_sub(since);
        let (lines, oldest) = {
            let b = c.buf.lock().unwrap_or_else(|p| p.into_inner());
            let mut hits: Vec<String> = b
                .lines
                .iter()
                .rev()
                .filter(|(t, _)| from.is_none_or(|f| *t >= f))
                .filter(|(_, e)| filter.matches(e))
                .take(limit)
                .map(|(t, e)| format_line(t.elapsed(), e))
                .collect();
            hits.reverse();
            (hits, b.lines.front().map(|(t, _)| t.elapsed().as_secs()))
        };
        let mut out = if running {
            actl_l10n::trf!(
                "最近 {} 秒内 {} 行匹配(日志从 {} 秒前开始记录):",
                "In the last {} s, {} lines match (capture running for {} s):",
                since.as_secs(),
                lines.len(),
                c.started.elapsed().as_secs()
            )
        } else {
            actl_l10n::tr!(
                "刚开始记录日志,这次调用之前的日志拿不到。复现问题后再调一次。",
                "Log capture started just now; lines from before this call aren't available. Reproduce the problem, then call again."
            )
            .to_owned()
        };
        if running && lines.is_empty() {
            out += actl_l10n::tr!(" 没有。", " none.");
        }
        // the buffer may reach back less far than `since`: say how far, so a missing line isn't taken as "didn't happen"
        // (only when lines were really dropped: right after the start the first sentence already says how far it goes)
        let recording_for = c.started.elapsed().as_secs();
        if running && let Some(o) = oldest.filter(|o| *o < since.as_secs() && o + DROPPED_MARGIN < recording_for) {
            out += &actl_l10n::trf!(
                "\n(缓冲里最早一行是 {o} 秒前,更早的已经挤出去了)",
                "\n(the oldest line in the buffer is from {o} s ago; earlier lines have been dropped)"
            );
        }
        for l in lines {
            out.push('\n');
            out += &l;
        }
        Ok(out)
    }

    /// Stops the log capture after [`IDLE`] without a request, or once its stream has ended. Called from the health
    /// check, which holds the daemon lock
    pub(crate) fn log_housekeeping(g: &mut Inner) {
        if g.dev.log_capture.as_ref().is_some_and(|c| c.last_query.elapsed() > IDLE || c.task.is_finished()) {
            g.dev.log_capture = None;
        }
    }

    /// What `process` stands for in the log: an installed app (by package or display name) with the pids it runs
    /// as now, or a tag
    async fn log_target(&self, g: &mut Inner, device: &actl_device::Device, process: &str) -> LogTarget {
        let mut package = None;
        for system in [false, true] {
            if let Ok(apps) = self.list_apps(g, system).await
                && let Some(a) = apps.iter().find(|a| a.package == process || a.name.eq_ignore_ascii_case(process))
            {
                package = Some(a.package.clone());
                break;
            }
        }
        let package = package.or_else(|| actl_device::apps::looks_like_package(process).then(|| process.to_owned()));
        let mut pids = Vec::new();
        if let Some(p) = package.as_deref().filter(|p| actl_device::apps::looks_like_package(p))
            && let Ok(found) = device.pids(p).await
        {
            pids = found;
        }
        LogTarget { tag: process.to_owned(), package, pids }
    }

    pub(crate) async fn crash_reports(
        &self,
        device: &actl_device::Device,
        filter: &str,
        name: &str,
    ) -> crate::error::Result<String> {
        if !name.is_empty() {
            if name.contains('/') || name.contains("..") {
                return Err(actl_l10n::tr!(
                    "name 要是 android_crash_reports 列出的名字",
                    "name must be a name listed by android_crash_reports"
                )
                .into());
            }
            let data = device.crash_report(name).await?;
            let text = String::from_utf8_lossy(&data);
            let n = text.chars().count();
            if n <= MAX_REPORT_CHARS {
                return Ok(text.into_owned());
            }
            let head: String = text.chars().take(MAX_REPORT_CHARS).collect();
            return Ok(head
                + &actl_l10n::trf!(
                    "\n…(共 {n} 个字符,只返回前 {MAX_REPORT_CHARS} 个)",
                    "\n… ({n} characters in total, only the first {MAX_REPORT_CHARS} returned)"
                ));
        }
        let names = device.crash_reports().await?;
        let list = crash_list(names, filter);
        if list.is_empty() {
            return Ok(if filter.is_empty() {
                actl_l10n::tr!("没有崩溃报告", "No crash reports").into()
            } else {
                actl_l10n::trf!("没有包含「{filter}」的崩溃报告", "No crash reports containing “{filter}”")
            });
        }
        Ok(actl_l10n::tr!(
            "崩溃报告(新的在前;用 name 取其中一份的内容):\n",
            "Crash reports (newest first; pass one as name to read it):\n"
        )
        .to_owned()
            + &list.join("\n"))
    }

    /// Runs without holding the daemon lock (an install can take minutes)
    /// Installs are queued one at a time inside `Device::install`
    pub(crate) async fn install_app(
        &self,
        device: &actl_device::Device,
        pass: &crate::admission::Pass,
        path: &str,
    ) -> crate::error::Result<String> {
        let p = std::path::Path::new(path);
        check_apk(p)?;
        device.install(p).await?;
        // the lists are another device's by now if the lease changed (it can't while this holds its pass)
        let mut g = self.inner.lock().await;
        if pass.current() {
            g.dev.apps.clear();
        }
        Ok(actl_l10n::trf!("已安装 {path}", "Installed {path}"))
    }

    /// The package name to uninstall for `app`. Uninstalling deletes the app's data, so unlike launching, the name must
    /// match exactly: a package name or the whole display name, and a system app only by its package name. The app
    /// lists are read again first, so an app installed a moment ago is found. The uninstall itself is the caller's,
    /// without the device lock (`core`'s `Lane::Apart`)
    pub(crate) async fn uninstall_target_of(&self, g: &mut Inner, app: &str) -> crate::error::Result<String> {
        g.dev.apps.clear();
        let mut all = self.list_apps(g, false).await?;
        all.extend(self.list_apps(g, true).await?);
        Ok(uninstall_target(app, &all)?)
    }
}

/// An install path must be an existing `.apk` file on this machine
fn check_apk(p: &std::path::Path) -> Result<(), String> {
    let path = p.display();
    if !p.is_file() {
        return Err(actl_l10n::trf!(
            "找不到文件 {path}(路径要在运行守护进程的机器上)",
            "No file {path} (the path is on the machine that runs the daemon)"
        ));
    }
    if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case(APK_EXTENSION)) {
        return Err(actl_l10n::trf!("{path} 不是 .apk 文件", "{path} isn't an .apk file"));
    }
    Ok(())
}

/// The captured lines, bounded by [`MAX_LINES`] and [`MAX_BYTES`]
#[derive(Default)]
pub(crate) struct Buffer {
    lines: VecDeque<(Instant, LogEntry)>,
    bytes: usize,
}

impl Buffer {
    fn push(&mut self, at: Instant, e: LogEntry) {
        self.bytes += size(&e);
        self.lines.push_back((at, e));
        while self.lines.len() > MAX_LINES || self.bytes > MAX_BYTES {
            let Some((_, old)) = self.lines.pop_front() else { break };
            self.bytes -= size(&old);
        }
    }
}

fn size(e: &LogEntry) -> usize {
    e.process.len() + e.message.len() + e.subsystem.as_ref().map_or(0, String::len)
}

/// Verbose and debug lines (both [`LogLevel::Debug`]) are dropped: they are most of logcat's volume, and the tool is
/// for finding what went wrong
fn kept(e: &LogEntry) -> bool {
    !matches!(e.level, LogLevel::Debug)
}

/// What the buffer keeps of an entry: the message cut to [`MAX_LINE_CHARS`] (marked with `…`)
fn compact(mut e: LogEntry) -> LogEntry {
    if let Some((i, _)) = e.message.char_indices().nth(MAX_LINE_CHARS) {
        e.message.truncate(i);
        e.message.push('…');
    }
    e.message.shrink_to_fit();
    e
}

/// The package name to uninstall: `app` is an installed package name, or exactly one app's display name (ignoring
/// case) that isn't a system app. Anything else is refused, listing similar names, since a wrong guess deletes an app
/// with its data
fn uninstall_target(app: &str, apps: &[AppInfo]) -> Result<String, String> {
    let app = app.trim();
    if app.is_empty() {
        return Err(actl_l10n::tr!("app 不能为空", "app can't be empty").into());
    }
    if let Some(a) = apps.iter().find(|a| a.package == app) {
        return Ok(a.package.clone());
    }
    let line = |a: &AppInfo| format!("{}\t{}", a.name, a.package);
    let mut exact: Vec<&AppInfo> = apps.iter().filter(|a| a.name.eq_ignore_ascii_case(app)).collect();
    // the same app from the user list and the full one
    exact.sort_by(|a, b| a.package.cmp(&b.package));
    exact.dedup_by(|a, b| a.package == b.package);
    match exact.as_slice() {
        [one] if one.system => Err(actl_l10n::trf!(
            "\"{app}\" 是系统 App({}),没有卸载;确实要卸载就用完整包名指定",
            "\"{app}\" is a system app ({}), nothing uninstalled; to remove it anyway, pass its exact package name",
            one.package
        )),
        [one] => Ok(one.package.clone()),
        [] => {
            let needle = app.to_lowercase();
            let mut similar: Vec<String> = apps
                .iter()
                .filter(|a| a.name.to_lowercase().contains(&needle) || a.package.to_lowercase().contains(&needle))
                .map(line)
                .collect();
            similar.dedup();
            similar.truncate(5);
            Err(if similar.is_empty() {
                actl_l10n::trf!(
                    "没有装 \"{app}\"(卸载要用包名或完整的 App 名字),用 android_list_apps 查看",
                    "\"{app}\" is not installed (uninstalling needs the package name or the full app name); see android_list_apps"
                )
            } else {
                actl_l10n::trf!(
                    "没有名字正好是 \"{app}\" 的 App,没有卸载;卸载要用包名或完整的名字。相近的:\n{}",
                    "No app is named exactly \"{app}\", nothing uninstalled; uninstalling needs the package name or the full name. Similar:\n{}",
                    similar.join("\n")
                )
            })
        }
        many => Err(actl_l10n::trf!(
            "有 {} 个 App 叫 \"{app}\",没有卸载;用包名指定:\n{}",
            "{} apps are named \"{app}\", nothing uninstalled; pass the package name:\n{}",
            many.len(),
            many.iter().map(|a| line(a)).collect::<Vec<_>>().join("\n")
        )),
    }
}

/// What a log request's `process` stands for ([`Daemon::log_target`])
#[derive(Debug, Default)]
struct LogTarget {
    /// The text as given, matched as a tag
    tag: String,
    /// The app's package, when it names one
    package: Option<String>,
    /// The package's processes running now
    pids: Vec<u32>,
}

struct LogFilter<'a> {
    target: Option<&'a LogTarget>,
    /// already lowercased ([`LogFilter::new`]): it is matched against up to 20,000 entries
    grep: String,
    errors_only: bool,
}

impl<'a> LogFilter<'a> {
    fn new(target: Option<&'a LogTarget>, grep: &str, errors_only: bool) -> Self {
        Self { target, grep: grep.to_lowercase(), errors_only }
    }

    fn matches(&self, e: &LogEntry) -> bool {
        if self.errors_only && !matches!(e.level, LogLevel::Error | LogLevel::Fault) {
            return false;
        }
        if let Some(t) = self.target {
            let by_tag = e.process.eq_ignore_ascii_case(&t.tag);
            let by_pid = t.pids.contains(&e.pid);
            let by_name = t.package.as_deref().is_some_and(|p| e.message.contains(p));
            if !(by_tag || by_pid || by_name) {
                return false;
            }
        }
        if !self.grep.is_empty() {
            let g = &self.grep;
            if !e.message.to_lowercase().contains(g) && !e.process.to_lowercase().contains(g) {
                return false;
            }
        }
        true
    }
}

/// `-12.3s Tag[pid] <Error> message`, the message cut to [`MAX_LINE_CHARS`]; lines of the crash buffer say so
fn format_line(age: Duration, e: &LogEntry) -> String {
    let level = match e.level {
        LogLevel::Debug => "<Debug> ",
        LogLevel::Info => "",
        LogLevel::Notice => "<Warn> ",
        LogLevel::Error => "<Error> ",
        LogLevel::Fault => "<Fatal> ",
    };
    let buffer = match e.subsystem.as_deref() {
        Some(b @ "crash") => format!("[{b}] "),
        _ => String::new(),
    };
    // already cut when stored (`compact`); cut again for entries that didn't go through it
    let mut msg: String = e.message.chars().take(MAX_LINE_CHARS).collect();
    if msg.len() < e.message.len() {
        msg.push('…');
    }
    format!("-{:.1}s {}[{}] {level}{buffer}{}", age.as_secs_f64(), e.process, e.pid, msg.replace('\n', " ⏎ "))
}

/// Report names (newest first already, `<tag>@<date>T<time>`), filtered, at most [`MAX_REPORTS`]
fn crash_list(names: Vec<String>, filter: &str) -> Vec<String> {
    let f = filter.to_lowercase();
    names.into_iter().filter(|n| f.is_empty() || n.to_lowercase().contains(&f)).take(MAX_REPORTS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(tag: &str, pid: u32, level: LogLevel, msg: &str) -> LogEntry {
        LogEntry { pid, process: tag.into(), level, subsystem: Some("main".into()), message: msg.into() }
    }

    fn app(n: &str, p: &str, system: bool) -> AppInfo {
        AppInfo { name: n.into(), package: p.into(), system }
    }

    #[test]
    fn uninstall_needs_an_exact_name() {
        let apps = [
            app("Test Pilot", "com.example.testpilot", false),
            app("MyTest", "com.example.mytest", false),
            app("Notes", "com.example.notes", false),
            app("Notes", "com.other.notes", false),
            app("Settings", "com.android.settings", true),
        ];
        assert!(uninstall_target("", &apps).is_err(), "empty must not match the first app");
        assert!(uninstall_target("  ", &apps).is_err());
        assert_eq!(uninstall_target("com.example.mytest", &apps).as_deref(), Ok("com.example.mytest"));
        assert_eq!(uninstall_target("mytest", &apps).as_deref(), Ok("com.example.mytest"));
        let e = uninstall_target("Test", &apps).unwrap_err();
        assert!(e.contains("com.example.testpilot") && e.contains("com.example.mytest"), "{e}");
        assert!(uninstall_target("Notes", &apps).unwrap_err().contains("com.other.notes"), "ambiguous");
        assert!(uninstall_target("com.not.installed", &apps).is_err());
    }

    /// A system app goes only when addressed by its exact package; the same app in both lists is one app
    #[test]
    fn system_apps_need_their_package() {
        let apps = [
            app("Settings", "com.android.settings", true),
            app("Photos", "com.example.photos", false),
            app("Photos", "com.example.photos", false),
        ];
        let e = uninstall_target("settings", &apps).unwrap_err();
        assert!(e.contains("com.android.settings"), "{e}");
        assert_eq!(uninstall_target("com.android.settings", &apps).as_deref(), Ok("com.android.settings"));
        assert_eq!(uninstall_target("Photos", &apps).as_deref(), Ok("com.example.photos"));
    }

    #[test]
    fn only_existing_apk_files_are_installed() {
        let dir = std::env::temp_dir().join(format!("actl-apk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let apk = dir.join("app-debug.APK");
        std::fs::write(&apk, b"PK").unwrap();
        let other = dir.join("app.ipa");
        std::fs::write(&other, b"PK").unwrap();
        assert!(check_apk(&apk).is_ok());
        assert!(check_apk(&other).is_err());
        assert!(check_apk(&dir).is_err(), "a directory");
        assert!(check_apk(&dir.join("missing.apk")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn log_filter() {
        let crash = entry("AndroidRuntime", 900, LogLevel::Error, "Process: com.example.app, PID: 4321");
        let mine = entry("OkHttp", 4321, LogLevel::Notice, "Request failed: timeout");
        let other = entry("OkHttp", 77, LogLevel::Notice, "Request failed: timeout");
        let target =
            LogTarget { tag: "com.example.app".into(), package: Some("com.example.app".into()), pids: vec![4321] };
        let f = |t, grep, errors_only| LogFilter::new(t, grep, errors_only);
        assert!(f(Some(&target), "", false).matches(&crash), "its package named in the message");
        assert!(f(Some(&target), "", false).matches(&mine), "its pid");
        assert!(!f(Some(&target), "", false).matches(&other));
        let tag = LogTarget { tag: "okhttp".into(), ..Default::default() };
        assert!(f(Some(&tag), "", false).matches(&other), "a tag, ignoring case");
        assert!(f(None, "TIMEOUT", false).matches(&mine));
        assert!(f(None, "androidrun", false).matches(&crash), "grep looks at the tag too");
        assert!(!f(None, "", true).matches(&mine), "errors only");
        assert!(f(None, "", true).matches(&crash));
    }

    #[test]
    fn log_line_format() {
        let mut e = entry("libc", 42, LogLevel::Fault, "a\nb");
        assert_eq!(format_line(Duration::from_millis(1500), &e), "-1.5s libc[42] <Fatal> a ⏎ b");
        e.subsystem = Some("crash".into());
        assert_eq!(format_line(Duration::ZERO, &e), "-0.0s libc[42] <Fatal> [crash] a ⏎ b");
        let long = entry("P", 1, LogLevel::Info, &"é".repeat(700));
        assert!(format_line(Duration::ZERO, &long).ends_with("é…"));
    }

    /// Lines are kept short and the buffer stays within its byte budget, dropping the oldest lines first
    #[test]
    fn buffer_is_bounded_by_size() {
        let e = compact(entry("MyApp", 1, LogLevel::Info, &"x".repeat(5000)));
        assert_eq!(e.message.chars().count(), MAX_LINE_CHARS + 1);
        let mut b = Buffer::default();
        let t = Instant::now();
        let per = size(&e);
        for i in 0..(MAX_BYTES / per + 100) {
            b.push(t + Duration::from_micros(i as u64), e.clone());
        }
        assert!(b.bytes <= MAX_BYTES && b.lines.len() <= MAX_LINES, "{} bytes, {} lines", b.bytes, b.lines.len());
        assert_eq!(b.bytes, b.lines.iter().map(|(_, e)| size(e)).sum::<usize>());
        assert!(b.lines.front().unwrap().0 > t, "the oldest lines went first");
    }

    #[test]
    fn verbose_and_debug_entries_are_not_kept() {
        let level = |l| kept(&entry("P", 1, l, "m"));
        assert!(!level(LogLevel::Debug));
        assert!(level(LogLevel::Info) && level(LogLevel::Notice) && level(LogLevel::Error) && level(LogLevel::Fault));
    }

    #[test]
    fn crash_reports_filtered_in_order() {
        let names: Vec<String> = vec![
            "data_app_crash@2026-11-28T10:15:32".into(),
            "data_app_anr@2026-11-28T09:00:01".into(),
            "SYSTEM_TOMBSTONE@2026-11-27T08:00:00".into(),
        ];
        assert_eq!(crash_list(names.clone(), ""), names);
        assert_eq!(crash_list(names.clone(), "ANR"), ["data_app_anr@2026-11-28T09:00:01"]);
        let many: Vec<String> = (0..80).map(|i| format!("data_app_crash@2026-11-28T10:15:{i:02}")).collect();
        assert_eq!(crash_list(many, "").len(), MAX_REPORTS);
    }
}
