//! Apps: which are installed and launchable (with their labels from scrcpy-server, or `cmd package` without it), the
//! one in front, launching, stopping, installing and uninstalling, opening links. Parsers are pure functions.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::adb::quote;
use crate::display::{SEP, sections};
use crate::{Device, DeviceError, Foreground, LABEL, QUERY, Result, limit};

const LAUNCHER: &str = "android.intent.category.LAUNCHER";
const MAIN: &str = "android.intent.action.MAIN";
/// `FLAG_ACTIVITY_NEW_TASK | FLAG_ACTIVITY_RESET_TASK_IF_NEEDED`: what the launcher starts apps with, so an app
/// already running comes to the front as it was
const LAUNCH_FLAGS: &str = "0x10200000";
/// scrcpy-server lists apps by loading every label: a few seconds on a phone with many apps
const LIST_APPS: Duration = Duration::from_secs(45);
/// Installing verifies and optimises the APK after the transfer
const INSTALL_EXTRA: Duration = Duration::from_secs(120);
/// First API level with `cmd package install -S` (streamed install, Android 7)
const STREAMED_INSTALL_SDK: u32 = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    /// The label people see; the package when no label could be read
    pub name: String,
    pub package: String,
    /// Has `FLAG_SYSTEM` (preinstalled; updated system apps too)
    pub system: bool,
}

/// Whether `app` is written like a package name (`com.example.app`): two or more dot-separated parts, each starting
/// with a letter, made of letters, digits and `_`
pub fn looks_like_package(app: &str) -> bool {
    let parts: Vec<&str> = app.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|p| {
            let mut c = p.chars();
            c.next().is_some_and(|f| f.is_ascii_alphabetic()) && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// The package `app` names in `lists` (searched in order): an exact package, else an exact name (case-insensitive),
/// else the only app whose name contains it (case-insensitive). `None` when nothing or several apps match
pub fn resolve<'a>(app: &str, lists: impl IntoIterator<Item = &'a [AppInfo]> + Clone) -> Option<String> {
    let app = app.trim();
    if app.is_empty() {
        return None;
    }
    for apps in lists.clone() {
        if let Some(a) = apps.iter().find(|a| a.package == app) {
            return Some(a.package.clone());
        }
    }
    let needle = app.to_lowercase();
    for apps in lists.clone() {
        if let Some(a) = apps.iter().find(|a| a.name.to_lowercase() == needle) {
            return Some(a.package.clone());
        }
    }
    let mut found: Vec<&str> = Vec::new();
    for apps in lists {
        for a in apps.iter().filter(|a| a.name.to_lowercase().contains(&needle)) {
            if !found.contains(&a.package.as_str()) {
                found.push(&a.package);
            }
        }
    }
    match found.as_slice() {
        [one] => Some((*one).to_owned()),
        _ => None,
    }
}

fn check_package(package: &str) -> Result<()> {
    if looks_like_package(package) {
        Ok(())
    } else {
        Err(DeviceError::InvalidInput(actl_l10n::textf!("{:?} 不是包名", "{:?} is not a package name", package)))
    }
}

/// `pkg/.Activity` (or `pkg/fully.qualified.Activity`) as package and fully qualified class
pub(crate) fn split_component(c: &str) -> Option<Foreground> {
    let (pkg, act) = c.trim().trim_end_matches('}').split_once('/')?;
    if !looks_like_package(pkg) {
        return None;
    }
    let activity = if let Some(rest) = act.strip_prefix('.') { format!("{pkg}.{rest}") } else { act.to_owned() };
    Some(Foreground { package: pkg.to_owned(), activity })
}

/// The first `pkg/activity` word in lines like `mResumedActivity: ActivityRecord{b1c u0 com.android.settings/.Settings
/// t12}` (up to Android 9), `topResumedActivity=ActivityRecord{…}` (10+), `ResumedActivity: ActivityRecord{…}` (12+),
/// or `mCurrentFocus=Window{… u0 com.foo/com.foo.Main}`
pub(crate) fn parse_foreground(text: &str) -> Option<Foreground> {
    text.lines().flat_map(str::split_whitespace).find_map(split_component)
}

pub(crate) async fn foreground(dev: &Device) -> Result<Foreground> {
    // the window dump is big: only when the activity dump has no resumed activity (keyguard, early Android)
    let cmd = format!(
        "r=$(dumpsys activity activities | grep -E 'ResumedActivity'); echo \"$r\"; echo {SEP}; \
         if [ -z \"$r\" ]; then dumpsys window | grep -E 'mCurrentFocus|mFocusedApp'; fi; true"
    );
    let (_, out) = dev.shell_status(&cmd, QUERY).await?;
    let s = sections(&out, 2);
    Ok(parse_foreground(&s[0]).or_else(|| parse_foreground(&s[1])).unwrap_or_default())
}

// ---- listing ----

/// The apps in scrcpy-server's `list_apps=true` output (`LogUtils.buildAppListMessage`): after the line
/// `[server] INFO: List of apps:`, one line per app, ` * ` (system) or ` - `, the label padded to 30 columns, a
/// space and the package. A label of 30 characters or more is followed by a line break and 33 spaces before the
/// package
pub(crate) fn parse_scrcpy_apps(out: &str) -> Vec<AppInfo> {
    const LONG_NAME_INDENT: &str = "                                 "; // 3 + 30 spaces
    let lines: Vec<&str> = out.lines().map(|l| l.trim_end_matches('\r')).collect();
    let Some(start) = lines.iter().position(|l| l.ends_with("List of apps:")) else { return Vec::new() };
    let mut apps = Vec::new();
    let mut i = start + 1;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        let system = match line.get(..3) {
            Some(" * ") => true,
            Some(" - ") => false,
            _ => continue,
        };
        let content = &line[3..];
        let next_is_package =
            lines.get(i).is_some_and(|n| n.starts_with(LONG_NAME_INDENT) && looks_like_package(n.trim()));
        let (name, package) = if next_is_package {
            i += 1;
            (content.trim_end().to_owned(), lines[i - 1].trim().to_owned())
        } else {
            let content = content.trim_end();
            match content.rsplit_once(' ') {
                Some((name, pkg)) if looks_like_package(pkg) => (name.trim_end().to_owned(), pkg.to_owned()),
                _ => continue,
            }
        };
        let name = if name.is_empty() { package.clone() } else { name };
        apps.push(AppInfo { name, package, system });
    }
    apps
}

/// Packages in `cmd package query-activities --brief …` output: lines that are a bare component `pkg/.Activity`
pub(crate) fn parse_query_activities(out: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    out.lines()
        .filter_map(|l| {
            let l = l.trim();
            (!l.contains(' ') && !l.contains('=')).then_some(l)?;
            split_component(l).map(|f| f.package)
        })
        .filter(|p| seen.insert(p.clone()))
        .collect()
}

/// Packages in `pm list packages` output (`package:com.foo`)
pub(crate) fn parse_pm_packages(out: &str) -> Vec<String> {
    out.lines().filter_map(|l| l.trim().strip_prefix("package:")).map(str::to_owned).collect()
}

fn sorted(mut apps: Vec<AppInfo>, include_system: bool) -> Vec<AppInfo> {
    apps.retain(|a| include_system || !a.system);
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.package.cmp(&b.package)));
    apps.dedup_by(|a, b| a.package == b.package);
    apps
}

pub(crate) async fn list(dev: &Device, include_system: bool, jar: Option<&crate::JarFile>) -> Result<Vec<AppInfo>> {
    if let Some(jar) = jar {
        let remote = crate::scrcpy::push_server(dev, jar).await?;
        let cmd = crate::scrcpy::server_command(&remote, &["list_apps=true", "cleanup=false", "log_level=info"]);
        let (code, out) = dev.shell_status(&cmd, LIST_APPS).await?;
        let apps = parse_scrcpy_apps(&out);
        if !apps.is_empty() {
            return Ok(sorted(apps, include_system));
        }
        tracing::warn!(code, "scrcpy-server list_apps gave no apps: {}", out.trim());
    }
    // without labels: launcher activities (Android 7+), else every package
    let cmd = format!(
        "cmd package query-activities --brief -a {MAIN} -c {LAUNCHER} 2>/dev/null; echo {SEP}; \
         pm list packages -s; echo {SEP}; pm list packages; true"
    );
    let (_, out) = dev.shell_status(&cmd, QUERY).await?;
    let s = sections(&out, 3);
    let system: HashSet<String> = parse_pm_packages(&s[1]).into_iter().collect();
    let mut packages = parse_query_activities(&s[0]);
    if packages.is_empty() {
        packages = parse_pm_packages(&s[2]);
    }
    let apps =
        packages.into_iter().map(|p| AppInfo { name: p.clone(), system: system.contains(&p), package: p }).collect();
    Ok(sorted(apps, include_system))
}

// ---- launching and stopping ----

/// The launcher component in `cmd package resolve-activity --brief` output (its last line, `pkg/.Activity`), or
/// `None` for "No activity found"
pub(crate) fn parse_resolved(out: &str) -> Option<String> {
    let last = out.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    split_component(last).map(|_| last.to_owned())
}

/// `am start` prints errors but often exits 0: `Error: Activity not started, unable to resolve Intent …`,
/// `Error type 3`, `Error: Activity class {…} does not exist.`
pub(crate) fn am_error(out: &str) -> Option<String> {
    let errors: Vec<&str> =
        out.lines().map(str::trim).filter(|l| l.starts_with("Error") || l.contains("Exception")).collect();
    (!errors.is_empty()).then(|| errors.join(" "))
}

async fn am_start(dev: &Device, args: &str) -> Result<()> {
    let (code, out) = dev.shell_status(&format!("am start {args}"), QUERY).await?;
    if let Some(e) = am_error(&out) {
        return Err(DeviceError::Refused(e));
    }
    if code != 0 {
        return Err(DeviceError::Shell { code, output: out.trim().to_owned() });
    }
    Ok(())
}

pub(crate) async fn launch(dev: &Device, package: &str) -> Result<()> {
    check_package(package)?;
    let (_, out) =
        dev.shell_status(&format!("cmd package resolve-activity --brief -c {LAUNCHER} {package}"), QUERY).await?;
    match parse_resolved(&out) {
        Some(component) => {
            am_start(dev, &format!("-n {} -a {MAIN} -c {LAUNCHER} -f {LAUNCH_FLAGS}", quote(&component))).await
        }
        None => {
            // Android 6 and earlier have no `cmd`; monkey finds the launcher activity by itself
            let (_, out) = dev.shell_status(&format!("monkey -p {package} -c {LAUNCHER} 1"), QUERY).await?;
            if out.contains("No activities found") || out.contains("monkey aborted") || out.contains("Error") {
                Err(DeviceError::Refused(actl_l10n::trf!(
                    "{package} 没有可以启动的界面（没装，或者没有桌面图标）",
                    "{package} has nothing to launch (not installed, or no launcher icon)"
                )))
            } else {
                Ok(())
            }
        }
    }
}

pub(crate) async fn terminate(dev: &Device, package: &str) -> Result<()> {
    check_package(package)?;
    dev.shell(&format!("am force-stop {package}")).await.map(drop)
}

pub(crate) async fn pids(dev: &Device, package: &str) -> Result<Vec<u32>> {
    check_package(package)?;
    let (code, out) = dev.shell_status(&format!("pidof {package}"), QUERY).await?;
    // 1: no such process
    Ok(if code == 0 { out.split_whitespace().filter_map(|w| w.parse().ok()).collect() } else { Vec::new() })
}

pub(crate) async fn running(dev: &Device, package: &str) -> Result<bool> {
    check_package(package)?;
    let (code, out) = dev.shell_status(&format!("pidof {package}"), QUERY).await?;
    match code {
        0 => Ok(!out.trim().is_empty()),
        1 => Ok(false),
        // no pidof (old toolbox): the process list, whose last column is the name
        _ => {
            let (_, ps) = dev.shell_status("ps", QUERY).await?;
            Ok(ps.lines().any(|l| l.split_whitespace().last() == Some(package)))
        }
    }
}

pub(crate) async fn open_url(dev: &Device, url: &str) -> Result<()> {
    if url.trim().is_empty() || url.chars().any(char::is_control) {
        return Err(DeviceError::InvalidInput(actl_l10n::text!(
            "链接为空或者含控制字符",
            "The link is empty or has control characters"
        )));
    }
    am_start(dev, &format!("-a android.intent.action.VIEW -d {}", quote(url))).await
}

// ---- installing ----

/// `Success`, else the `Failure [INSTALL_FAILED_…]` line (or all of it) as the reason
pub(crate) fn install_result(out: &str) -> Result<()> {
    if out.lines().any(|l| l.trim() == "Success") {
        return Ok(());
    }
    let reason =
        out.lines().map(str::trim).find(|l| l.starts_with("Failure") || l.starts_with("Error")).unwrap_or(out.trim());
    Err(DeviceError::Refused(if reason.is_empty() { "install: no answer".to_owned() } else { reason.to_owned() }))
}

/// One install at a time: package manager sessions are per device, and two big transfers would just share the cable
static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) async fn install(dev: &Device, apk: &Path) -> Result<()> {
    let _one = INSTALL.lock().await;
    let (mut file, size) = crate::adb::local_file(apk).await?;
    let sdk: u32 = dev.shell("getprop ro.build.version.sdk").await?.trim().parse().unwrap_or(0);
    let d = crate::adb::transfer_limit(size as usize) + INSTALL_EXTRA;
    limit(actl_l10n::textf!("安装 {}", "install {}", apk.display()), d, async {
        if sdk != 0 && sdk < STREAMED_INSTALL_SDK {
            // no streamed install: through a file
            let data = tokio::fs::read(apk).await?;
            let remote = format!("/data/local/tmp/{LABEL}-install.apk");
            dev.push(&data, &remote, 0o644).await?;
            let (_, out) = dev.shell_status(&format!("pm install -r {remote}; rm -f {remote}"), d).await?;
            return install_result(&out);
        }
        // streamed: the APK goes to the package manager as the command's stdin, nothing is left on the phone
        let mut s = crate::adb::open(&dev.serial, &format!("exec:cmd package install -r -S {size}")).await?;
        tokio::io::copy(&mut file, &mut s).await?;
        s.flush().await?;
        let mut out = Vec::new();
        s.read_to_end(&mut out).await?;
        install_result(&String::from_utf8_lossy(&out))
    })
    .await
}

pub(crate) async fn uninstall(dev: &Device, package: &str) -> Result<()> {
    check_package(package)?;
    let (_, out) = dev.shell_status(&format!("pm uninstall {package}"), QUERY).await?;
    install_result(&out)
}

/// A permission name as `pm` takes it: letters, digits, `_` and `.` only
fn check_permission(permission: &str) -> Result<()> {
    let ok = !permission.is_empty()
        && permission.len() <= 200
        && permission.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.');
    if ok {
        Ok(())
    } else {
        Err(DeviceError::InvalidInput(actl_l10n::textf!(
            "{:?} 不是权限名",
            "{:?} is not a permission name",
            permission
        )))
    }
}

/// Why `pm grant` / `pm revoke` refused, in words that say what to do, followed by the phone's own first line. `None`
/// when it worked
pub(crate) fn permission_error(code: i32, out: &str) -> Option<String> {
    let failed = code != 0
        || out.lines().any(|l| {
            let l = l.trim();
            l.starts_with("Exception") || l.starts_with("Error") || l.contains("SecurityException")
        });
    if !failed {
        return None;
    }
    let said = out.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("(no text)");
    let lower = out.to_ascii_lowercase();
    let why = if lower.contains("has not requested permission") {
        actl_l10n::tr!("这个 App 没有声明这个权限", "the app does not declare this permission")
    } else if lower.contains("not a changeable permission") || lower.contains("not a runtime permission") {
        actl_l10n::tr!(
            "这不是可以授予或撤销的运行时权限(或被系统固定了)",
            "this is not a runtime permission that can be granted or revoked (or the system has fixed it)"
        )
    } else if lower.contains("unknown permission") {
        actl_l10n::tr!("手机不认识这个权限", "the phone does not know this permission")
    } else if lower.contains("unknown package") || lower.contains("not installed") || lower.contains("failed to find") {
        actl_l10n::tr!("这个 App 没有安装", "the app is not installed")
    } else if lower.contains("unknown command") || lower.contains("usage:") {
        actl_l10n::tr!(
            "这台手机的 pm 不支持 grant/revoke(要 Android 6 或更新)",
            "this phone's pm has no grant/revoke (Android 6 or newer needed)"
        )
    } else {
        actl_l10n::tr!("手机拒绝了", "the phone refused")
    };
    Some(actl_l10n::trf!("{why}。手机的原话:{said}", "{why}. The phone said: {said}"))
}

pub(crate) async fn set_permission(dev: &Device, package: &str, permission: &str, grant: bool) -> Result<()> {
    check_package(package)?;
    check_permission(permission)?;
    let verb = if grant { "grant" } else { "revoke" };
    let cmd = format!("pm {verb} {} {}", quote(package), quote(permission));
    let (code, out) = dev.shell_status(&cmd, QUERY).await?;
    match permission_error(code, &out) {
        None => Ok(()),
        Some(m) => Err(DeviceError::Refused(m)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adb::fake::{self, Reply};
    use crate::adb::with_server;

    fn app(name: &str, package: &str, system: bool) -> AppInfo {
        AppInfo { name: name.into(), package: package.into(), system }
    }

    #[test]
    fn package_names_are_recognised() {
        assert!(looks_like_package("com.android.chrome"));
        assert!(looks_like_package("com.tencent.mm"));
        assert!(looks_like_package("org.mozilla.firefox_beta"));
        assert!(!looks_like_package("Chrome"));
        assert!(!looks_like_package("com..x"));
        assert!(!looks_like_package("com.1x"));
        assert!(!looks_like_package("com.x; reboot"));
        assert!(!looks_like_package(""));
    }

    #[test]
    fn resolve_prefers_package_then_exact_name_then_a_unique_match() {
        let system = vec![app("Settings", "com.android.settings", true), app("Chrome", "com.android.chrome", true)];
        let user = vec![app("WeChat", "com.tencent.mm", false), app("Settings Helper", "com.example.sh", false)];
        let lists = [system.as_slice(), user.as_slice()];
        assert_eq!(resolve("com.tencent.mm", lists).as_deref(), Some("com.tencent.mm"));
        assert_eq!(resolve("settings", lists).as_deref(), Some("com.android.settings"));
        assert_eq!(resolve("chat", lists).as_deref(), Some("com.tencent.mm"));
        // "sett" is in two names: ambiguous
        assert_eq!(resolve("sett", lists), None);
        assert_eq!(resolve("nothing", lists), None);
        assert_eq!(resolve("  ", lists), None);
    }

    #[test]
    fn scrcpy_app_list_with_long_labels() {
        let out = "[server] INFO: Device: [Google] google Pixel 8 (Android 15)\n\
                   [server] INFO: Processing Android apps... (this may take some time)\n\
                   [server] INFO: List of apps:\n \
                   * Chrome                         com.android.chrome\n \
                   * Settings                       com.android.settings\n \
                   * Android System Intelligence Extra\n                                  com.google.android.as\n \
                   - 微信                             com.tencent.mm\n \
                   - My App                         com.example.my_app\n";
        let apps = parse_scrcpy_apps(out);
        assert_eq!(
            apps,
            vec![
                app("Chrome", "com.android.chrome", true),
                app("Settings", "com.android.settings", true),
                app("Android System Intelligence Extra", "com.google.android.as", true),
                app("微信", "com.tencent.mm", false),
                app("My App", "com.example.my_app", false),
            ]
        );
        assert!(parse_scrcpy_apps("[server] ERROR: something\n").is_empty());
        let user = sorted(apps, false);
        assert_eq!(
            user.iter().map(|a| a.package.as_str()).collect::<Vec<_>>(),
            ["com.example.my_app", "com.tencent.mm"]
        );
    }

    #[test]
    fn query_activities_and_pm_list() {
        let out = "priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false\n\
                   com.android.settings/.Settings\n\
                   priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false\n\
                   com.android.chrome/com.google.android.apps.chrome.Main\n\
                   com.android.settings/.SubSettings\n";
        assert_eq!(parse_query_activities(out), vec!["com.android.settings", "com.android.chrome"]);
        assert_eq!(parse_pm_packages("package:com.a.b\npackage:android\n"), vec!["com.a.b", "android"]);
    }

    #[test]
    fn foreground_from_activity_and_window_dumps() {
        let a9 = "  mResumedActivity: ActivityRecord{b1c2d3 u0 com.android.settings/.Settings t12}\n";
        assert_eq!(
            parse_foreground(a9),
            Some(Foreground {
                package: "com.android.settings".into(),
                activity: "com.android.settings.Settings".into()
            })
        );
        let a14 = "    topResumedActivity=ActivityRecord{9f3e1a u0 com.android.chrome/com.google.android.apps.chrome.Main t87}\n\
                   ResumedActivity: ActivityRecord{9f3e1a u0 com.android.chrome/com.google.android.apps.chrome.Main t87}\n";
        assert_eq!(parse_foreground(a14).unwrap().activity, "com.google.android.apps.chrome.Main");
        let w = "  mCurrentFocus=Window{4e2 u0 com.tencent.mm/com.tencent.mm.ui.LauncherUI}\n";
        assert_eq!(parse_foreground(w).unwrap().package, "com.tencent.mm");
        assert_eq!(parse_foreground("  mCurrentFocus=Window{4e2 u0 NotificationShade}\n"), None);
    }

    #[test]
    fn resolved_component_and_am_errors() {
        let ok = "priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=true\ncom.android.settings/.Settings\n";
        assert_eq!(parse_resolved(ok).as_deref(), Some("com.android.settings/.Settings"));
        assert_eq!(parse_resolved("No activity found\n"), None);
        assert!(am_error("Starting: Intent { act=android.intent.action.VIEW dat=https://x.com/... }\n").is_none());
        assert!(
            am_error("Starting: Intent { }\nError: Activity not started, unable to resolve Intent { act=VIEW }\n")
                .unwrap()
                .contains("unable to resolve")
        );
        assert!(am_error("Warning: Activity not started, its current task has been brought to the front\n").is_none());
    }

    #[test]
    fn install_results() {
        assert!(install_result("Performing Streamed Install\nSuccess\n").is_ok());
        let e = install_result("Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: Package com.x signatures do not match]\n");
        assert!(
            matches!(e, Err(DeviceError::Refused(m)) if m.starts_with("Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE"))
        );
        assert!(matches!(install_result(""), Err(DeviceError::Refused(_))));
    }

    #[tokio::test]
    async fn streamed_install_sends_the_apk_as_stdin() {
        let apk: Vec<u8> = (0..150_000u32).map(|i| (i % 7) as u8).collect();
        let path = std::env::temp_dir().join(format!("actl-test-{}.apk", std::process::id()));
        std::fs::write(&path, &apk).unwrap();
        let size = apk.len();
        let f = fake::start(move |req| match req {
            r if r.ends_with(":features") => Reply::Message("shell_v2".into()),
            "shell,v2,raw:getprop ro.build.version.sdk" => fake::shell("34\n", 0),
            r if r == format!("exec:cmd package install -r -S {size}") => Reply::Stdin(b"Success\n".to_vec()),
            other => Reply::Fail(format!("unexpected {other}")),
        })
        .await;
        let dev = Device { serial: "S".into() };
        with_server(f.addr, dev.install(&path)).await.unwrap();
        assert_eq!(f.log.lock().unwrap().stdin, vec![apk]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn permission_refusals_are_explained_with_the_phones_words() {
        assert!(permission_error(0, "").is_none());
        let e = permission_error(
            1,
            "Exception occurred while executing 'grant':\njava.lang.SecurityException: Package com.x has not requested permission android.permission.CAMERA",
        )
        .unwrap();
        assert!(e.contains("does not declare") && e.contains("Exception occurred"), "{e}");
        let e = permission_error(
            255,
            "java.lang.SecurityException: Permission android.permission.INTERNET is not a changeable permission type",
        )
        .unwrap();
        assert!(e.contains("not a runtime permission"), "{e}");
        assert!(permission_error(0, "Error: Unknown permission: x").unwrap().contains("does not know"));
        assert!(permission_error(1, "").is_some());
    }

    /// Nothing but a package and a permission name reaches the phone's shell
    #[tokio::test]
    async fn set_permission_sends_pm_and_refuses_injection() {
        let f = fake::start(|req| match req {
            r if r.ends_with(":features") => Reply::Message("shell_v2".into()),
            "shell,v2,raw:pm grant com.example.app android.permission.POST_NOTIFICATIONS" => fake::shell("", 0),
            "shell,v2,raw:pm revoke com.example.app android.permission.CAMERA" => {
                fake::shell("java.lang.SecurityException: Package com.example.app has not requested permission android.permission.CAMERA\n", 1)
            }
            other => Reply::Fail(format!("unexpected {other}")),
        })
        .await;
        let dev = Device { serial: "S".into() };
        with_server(f.addr, dev.set_permission("com.example.app", "android.permission.POST_NOTIFICATIONS", true))
            .await
            .unwrap();
        let e = with_server(f.addr, dev.set_permission("com.example.app", "android.permission.CAMERA", false))
            .await
            .unwrap_err();
        assert!(matches!(e, DeviceError::Refused(m) if m.contains("does not declare")));
        for (app, perm) in [
            ("com.example.app", "x; rm -rf /"),
            ("com.example.app", "$(reboot)"),
            ("com.example.app", ""),
            ("x; reboot", "android.permission.CAMERA"),
            ("com.example.app && id", "android.permission.CAMERA"),
        ] {
            let e = with_server(f.addr, dev.set_permission(app, perm, true)).await.unwrap_err();
            assert!(matches!(e, DeviceError::InvalidInput(_)), "{app} {perm}");
        }
        assert!(f.requests().iter().all(|r| !r.contains("rm -rf") && !r.contains("reboot")), "{:?}", f.requests());
    }

    #[tokio::test]
    async fn launch_resolves_the_launcher_activity() {
        let f = fake::start(|req| match req {
            r if r.ends_with(":features") => Reply::Message("shell_v2".into()),
            r if r.contains("resolve-activity") => fake::shell("priority=0\ncom.example.app/.MainActivity\n", 0),
            r if r.contains("am start -n com.example.app/.MainActivity") => {
                fake::shell("Starting: Intent { cmp=com.example.app/.MainActivity }\n", 0)
            }
            other => Reply::Fail(format!("unexpected {other}")),
        })
        .await;
        let dev = Device { serial: "S".into() };
        with_server(f.addr, dev.launch("com.example.app")).await.unwrap();
        assert!(matches!(with_server(f.addr, dev.launch("x; reboot")).await, Err(DeviceError::InvalidInput(_))));
    }
}
