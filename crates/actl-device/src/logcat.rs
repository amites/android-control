//! Developer tools: the system log (`logcat`, from now on, parsed line by line) and the crash and ANR reports the
//! system keeps in its dropbox (`dumpsys dropbox`).

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;

use crate::{Device, DeviceError, QUERY, Result};

/// One log line
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub pid: u32,
    /// The tag (Android logs by tag, not by process name)
    pub process: String,
    pub level: LogLevel,
    /// The log buffer (`main`, `system`, `crash`…) when logcat said which, else `None`
    pub subsystem: Option<String>,
    pub message: String,
}

/// Android's priorities on the scale the tools share (V and D are both `Debug`, W is `Notice`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogLevel {
    Debug,
    Info,
    Notice,
    Error,
    Fault,
}

impl LogLevel {
    /// The letter in `threadtime` lines
    pub fn from_letter(c: char) -> Option<Self> {
        Some(match c {
            'V' | 'D' => Self::Debug,
            'I' => Self::Info,
            'W' => Self::Notice,
            'E' => Self::Error,
            'F' | 'A' => Self::Fault,
            _ => return None,
        })
    }
}

/// `--------- beginning of main` / `--------- switch to system`: the buffer of the lines that follow
pub(crate) fn buffer_marker(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("--------- ")?;
    rest.strip_prefix("beginning of ").or_else(|| rest.strip_prefix("switch to ")).map(str::trim)
}

/// A `threadtime` line: `11-29 12:34:56.789  1234  5678 I ActivityManager: Start proc …`. The tag is padded to
/// 8 columns and ends at the first `: `
pub(crate) fn parse_line(line: &str, buffer: Option<&str>) -> Option<LogEntry> {
    let line = line.trim_end_matches(['\r', '\n']);
    let date = line.split(char::is_whitespace).next()?;
    if date.len() != 5 || date.as_bytes().get(2) != Some(&b'-') {
        return None;
    }
    // the rest after date and time: pid, tid, level, tag: message, with runs of spaces between
    let rest = line[date.len()..].trim_start();
    let (_time, rest) = rest.split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    let (pid, rest) = rest.split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    let (_tid, rest) = rest.split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    let mut chars = rest.chars();
    let level = LogLevel::from_letter(chars.next()?)?;
    let rest = chars.as_str().strip_prefix(' ')?;
    let (tag, message) = match rest.find(": ") {
        Some(at) => (&rest[..at], &rest[at + 2..]),
        None => (rest.strip_suffix(':').unwrap_or(rest), ""),
    };
    Some(LogEntry {
        pid: pid.parse().ok()?,
        process: tag.trim().to_owned(),
        level,
        subsystem: buffer.map(str::to_owned),
        message: message.to_owned(),
    })
}

/// `logcat -v threadtime` from the moment it started
pub struct LogStream {
    lines: BufReader<TcpStream>,
    buffer: Option<String>,
    line: String,
}

impl LogStream {
    /// The next entry. Waits as long as nothing is logged; the end of the stream (device gone, logcat killed) is an
    /// error
    pub async fn next(&mut self) -> Result<LogEntry> {
        loop {
            self.line.clear();
            if self.lines.read_line(&mut self.line).await? == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
            }
            if let Some(b) = buffer_marker(&self.line) {
                self.buffer = Some(b.to_owned());
                continue;
            }
            if let Some(e) = parse_line(&self.line, self.buffer.as_deref()) {
                return Ok(e);
            }
        }
    }
}

/// logcat with `-T <time>` prints from that time on and keeps following; the phone's own clock gives "now", so
/// nothing from before the call shows up whatever the host's clock says
pub(crate) const LOGCAT_FROM_NOW: &str = "logcat -v threadtime -T \"$(date +'%m-%d %H:%M:%S.000')\"";

pub(crate) async fn stream(dev: &Device) -> Result<LogStream> {
    let s = crate::adb::open(&dev.serial, &format!("exec:{LOGCAT_FROM_NOW}")).await?;
    Ok(LogStream { lines: BufReader::new(s), buffer: None, line: String::new() })
}

// ---- crash reports ----

/// The dropbox tags of crash and ANR reports
pub(crate) const CRASH_TAGS: [&str; 7] = [
    "data_app_crash",
    "data_app_anr",
    "data_app_native_crash",
    "system_app_crash",
    "system_app_anr",
    "system_app_native_crash",
    "SYSTEM_TOMBSTONE",
];

/// The time and tag of a dropbox entry header: `2026-11-28 10:15:32 data_app_crash (text, 2345 bytes)`
pub(crate) fn parse_header(line: &str) -> Option<(String, String)> {
    let mut it = line.split_whitespace();
    let (date, time, tag) = (it.next()?, it.next()?, it.next()?);
    let date_ok = date.len() == 10 && date.as_bytes()[4] == b'-' && date.as_bytes()[7] == b'-';
    let time_ok = time.len() >= 8 && time.as_bytes()[2] == b':' && time.as_bytes()[5] == b':';
    (date_ok && time_ok).then(|| (format!("{date}T{time}"), tag.to_owned()))
}

/// Report names (`<tag>@<date>T<time>`, a `#2`… suffix for a second report with the same tag and second), newest
/// first, from `dumpsys dropbox` (oldest first)
pub(crate) fn parse_crash_list(out: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (stamp, tag) in out.lines().filter_map(parse_header) {
        if !CRASH_TAGS.contains(&tag.as_str()) {
            continue;
        }
        let base = format!("{tag}@{stamp}");
        let n = names.iter().filter(|n| n.split('#').next() == Some(base.as_str())).count();
        names.push(if n == 0 { base } else { format!("{base}#{}", n + 1) });
    }
    names.reverse();
    names
}

/// A name from [`parse_crash_list`] as (tag, `date time`, which one of that second)
fn split_name(name: &str) -> Option<(&str, String, usize)> {
    let (tag, rest) = name.split_once('@')?;
    let (stamp, nth) = match rest.split_once('#') {
        Some((s, n)) => (s, n.parse().ok()?),
        None => (rest, 1),
    };
    let (date, time) = stamp.split_once('T')?;
    (CRASH_TAGS.contains(&tag) && nth >= 1).then(|| (tag, format!("{date} {time}"), nth))
}

/// The contents of entry `name` in `dumpsys dropbox --print <tag>` output: entries are separated by a line of `=`
/// and start with their header
pub(crate) fn extract_report(out: &str, name: &str) -> Option<String> {
    let (tag, when, nth) = split_name(name)?;
    let mut seen = 0;
    let mut lines = out.lines().peekable();
    while let Some(line) = lines.next() {
        let Some((stamp, t)) = parse_header(line) else { continue };
        if t != tag || stamp.replacen('T', " ", 1) != when {
            continue;
        }
        seen += 1;
        if seen < nth {
            continue;
        }
        let mut body = String::new();
        while let Some(l) = lines.peek() {
            if l.starts_with("========================================") {
                break;
            }
            body.push_str(l);
            body.push('\n');
            lines.next();
        }
        return Some(body);
    }
    None
}

pub(crate) async fn crash_reports(dev: &Device) -> Result<Vec<String>> {
    let out = dev.exec_out("dumpsys dropbox", QUERY).await?;
    Ok(parse_crash_list(&String::from_utf8_lossy(&out)))
}

pub(crate) async fn crash_report(dev: &Device, name: &str) -> Result<Vec<u8>> {
    let Some((tag, _, _)) = split_name(name) else {
        return Err(DeviceError::InvalidInput(actl_l10n::textf!(
            "{:?} 不是崩溃报告的名字",
            "{:?} is not a crash report name",
            name
        )));
    };
    // filtered by tag only: every Android version takes a tag as the filter
    let out = dev.exec_out(&format!("dumpsys dropbox --print {tag}"), QUERY).await?;
    extract_report(&String::from_utf8_lossy(&out), name).map(String::into_bytes).ok_or_else(|| {
        DeviceError::Refused(actl_l10n::trf!(
            "找不到崩溃报告 {name}（可能已被系统清掉）",
            "No crash report {name} (the system may have dropped it)"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threadtime_lines() {
        let e = parse_line(
            "11-29 12:34:56.789  1234  5678 I ActivityManager: Start proc 4321:com.foo/u0a12\n",
            Some("main"),
        )
        .unwrap();
        assert_eq!(
            e,
            LogEntry {
                pid: 1234,
                process: "ActivityManager".into(),
                level: LogLevel::Info,
                subsystem: Some("main".into()),
                message: "Start proc 4321:com.foo/u0a12".into()
            }
        );
        let e = parse_line("01-02 03:04:05.006   999   999 E AndroidRuntime: FATAL EXCEPTION: main", None).unwrap();
        assert_eq!(
            (e.level, e.process.as_str(), e.message.as_str()),
            (LogLevel::Error, "AndroidRuntime", "FATAL EXCEPTION: main")
        );
        // a short tag padded to 8 columns, and a tag with a space
        let e = parse_line("01-02 03:04:05.006   10   11 W chatty  : uid=1000 expire 3 lines", None).unwrap();
        assert_eq!((e.level, e.process.as_str()), (LogLevel::Notice, "chatty"));
        let e = parse_line("01-02 03:04:05.006   10   11 D My Tag: hi", None).unwrap();
        assert_eq!((e.level, e.process.as_str(), e.message.as_str()), (LogLevel::Debug, "My Tag", "hi"));
        let e = parse_line("01-02 03:04:05.006   10   11 F libc    : Fatal signal 11", None).unwrap();
        assert_eq!(e.level, LogLevel::Fault);
        let e = parse_line("01-02 03:04:05.006   10   11 V Tag: ", None).unwrap();
        assert_eq!((e.level, e.message.as_str()), (LogLevel::Debug, ""));
    }

    #[test]
    fn markers_and_noise() {
        assert_eq!(buffer_marker("--------- beginning of crash\n"), Some("crash"));
        assert_eq!(buffer_marker("--------- switch to system"), Some("system"));
        assert_eq!(buffer_marker("11-29 12:34:56.789 1 1 I x: y"), None);
        assert!(parse_line("--------- beginning of main", None).is_none());
        assert!(parse_line("", None).is_none());
        assert!(parse_line("garbage line", None).is_none());
    }

    const DROPBOX: &str = "Drop box contents: 5 entries\nMax entries: 1000\n\n\
        ========================================\n\
        2026-11-28 09:00:01 SYSTEM_BOOT (text, 123 bytes)\n    Build: google/shiba/shiba:15/AP4A\n\
        ========================================\n\
        2026-11-28 10:15:32 data_app_crash (text, 2345 bytes)\n    Process: com.example.app\n\
        ========================================\n\
        2026-11-28 10:15:32 data_app_crash (text, 2001 bytes)\n    Process: com.example.app\n\
        ========================================\n\
        2026-11-28 11:00:00 data_app_anr (text, 9999 bytes)\n    Process: com.example.slow\n\
        ========================================\n\
        2026-11-28 12:00:00 SYSTEM_TOMBSTONE (compressed text, 40000 bytes)\n    *** *** ***\n";

    #[test]
    fn crash_list_is_newest_first_and_unique() {
        assert_eq!(
            parse_crash_list(DROPBOX),
            vec![
                "SYSTEM_TOMBSTONE@2026-11-28T12:00:00",
                "data_app_anr@2026-11-28T11:00:00",
                "data_app_crash@2026-11-28T10:15:32#2",
                "data_app_crash@2026-11-28T10:15:32",
            ]
        );
    }

    #[test]
    fn one_report_out_of_the_printed_dump() {
        let printed = "Drop box contents: 2 entries\n\n\
            ========================================\n\
            2026-11-28 10:15:32 data_app_crash (text, 2345 bytes)\n\
            Process: com.example.app\nFlags: 0x38c83e46\n\njava.lang.IllegalStateException: first\n\
            ========================================\n\
            2026-11-28 10:15:32 data_app_crash (text, 2001 bytes)\n\
            Process: com.example.app\njava.lang.NullPointerException: second\n";
        let first = extract_report(printed, "data_app_crash@2026-11-28T10:15:32").unwrap();
        assert!(first.starts_with("Process: com.example.app") && first.contains("first") && !first.contains("second"));
        let second = extract_report(printed, "data_app_crash@2026-11-28T10:15:32#2").unwrap();
        assert!(second.contains("second"));
        assert!(extract_report(printed, "data_app_crash@2026-11-28T10:15:32#3").is_none());
        assert!(extract_report(printed, "data_app_anr@2026-11-28T10:15:32").is_none());
        assert!(split_name("SYSTEM_BOOT@2026-11-28T09:00:01").is_none());
    }

    #[test]
    fn log_from_now_uses_the_phones_clock() {
        assert!(LOGCAT_FROM_NOW.contains("-T \"$(date"));
    }
}
