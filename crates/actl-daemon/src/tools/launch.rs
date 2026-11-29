//! Apps: listing, resolving a name to a package name, launching, stopping, opening links

use super::*;

/// How long a launched app is waited for to come to the front
const LAUNCH_WAIT: Duration = Duration::from_secs(8);
/// How long a link is given to bring something to the front (it may open in the app already there)
const OPEN_WAIT: Duration = Duration::from_secs(3);
/// Between two looks at which app is in front
const FRONT_POLL: Duration = Duration::from_millis(200);
/// Once the app is in front its first screen is still being drawn; an action sooner than this often hits nothing
const LAUNCH_SETTLE: Duration = Duration::from_millis(500);

/// Packages whose activities are system dialogs over whatever was in front: permission requests, the package
/// installer's confirmations, the "open with" chooser (plain `android` is the framework's own resolver)
const DIALOG_PACKAGES: [&str; 6] = [
    "com.android.permissioncontroller",
    "com.google.android.permissioncontroller",
    "com.android.packageinstaller",
    "com.google.android.packageinstaller",
    "com.android.intentresolver",
    "android",
];

/// Whether the package in front is a system dialog rather than an app ([`DIALOG_PACKAGES`])
pub(super) fn system_dialog(package: &str) -> bool {
    DIALOG_PACKAGES.contains(&package)
}

/// What became of a launch
enum Launched {
    /// The package is in front
    Front,
    /// A system dialog is in front instead (its package)
    Blocked(String),
    /// Neither within the wait: what is in front
    Slow(String),
}

impl Daemon {
    pub(crate) async fn list_apps(&self, g: &mut Inner, include_system: bool) -> crate::error::Result<Vec<AppInfo>> {
        if let Some(a) = g.dev.apps.get(&include_system) {
            return Ok(a.clone());
        }
        let device = self.ready_device(g)?;
        // with the scrcpy-server jar the apps come with the names people know them by; without it, package names
        let a = device.list_apps(include_system, g.jar.as_ref()).await?;
        g.dev.apps.insert(include_system, a.clone());
        Ok(a)
    }

    pub(crate) async fn resolve_app(&self, g: &mut Inner, app: &str) -> crate::error::Result<String> {
        if apps::looks_like_package(app) {
            return Ok(app.to_owned());
        }
        if let Some(b) = self.resolve_cached(g, app).await? {
            return Ok(b);
        }
        // an app installed since the lists were read isn't in them: read once more
        g.dev.apps.clear();
        self.resolve_cached(g, app).await?.ok_or_else(|| {
            actl_l10n::trf!(
                "找不到名为 \"{app}\" 的 App,用 android_list_apps 查看",
                "No app named \"{app}\"; see android_list_apps"
            )
            .into()
        })
    }

    pub(super) async fn resolve_cached(&self, g: &mut Inner, app: &str) -> crate::error::Result<Option<String>> {
        // the user's apps first; the system's are only read when the name isn't among them
        let user = self.list_apps(g, false).await?;
        if let Some(b) = user.iter().find(|a| a.name == app) {
            return Ok(Some(b.package.clone()));
        }
        let system = self.list_apps(g, true).await?;
        Ok(apps::resolve(app, [&user[..], &system[..]]))
    }

    /// Waits for `package` to be in front, or a system dialog over it
    async fn wait_front(&self, device: &Device, package: &str, wait: Duration) -> Launched {
        let deadline = Instant::now() + wait;
        let mut front = String::new();
        loop {
            if let Ok(f) = device.foreground().await {
                front = f.package;
                if front == package {
                    return Launched::Front;
                }
                if system_dialog(&front) {
                    return Launched::Blocked(front);
                }
            }
            if Instant::now() >= deadline {
                return Launched::Slow(front);
            }
            tokio::time::sleep(FRONT_POLL).await;
        }
    }

    /// A system dialog's words for the answer: read from the screen, its package when that can't be read
    async fn dialog_words(&self, g: &mut Inner, package: String) -> String {
        match self.alert_check(g).await {
            Ok((_, Some(text))) => text,
            _ => package,
        }
    }

    /// What the screen holds is of another app now
    fn left_screen(&self, g: &mut Inner) {
        g.dev.metrics = None;
        g.elements_cache = None;
        g.swiped_tree = None;
    }

    pub(crate) async fn launch_app(&self, g: &mut Inner, app: &str) -> crate::error::Result<(String, bool)> {
        let device = self.ready_device(g).map_err(Error::preflight)?;
        let pkg = self.resolve_app(g, app).await.map_err(Error::preflight)?;
        self.ensure_unlocked(g).await.map_err(Error::preflight)?;
        device.launch(&pkg).await.map_err(|e| match e {
            // the phone answered: no such package, or nothing in it to launch
            e @ DeviceError::Refused(_) => Error::preflight(e),
            e => shell_error(e),
        })?;
        self.left_screen(g);
        Ok(match self.wait_front(&device, &pkg, LAUNCH_WAIT).await {
            Launched::Front => {
                tokio::time::sleep(LAUNCH_SETTLE).await;
                (actl_l10n::trf!("已启动 {pkg}", "Launched {pkg}"), false)
            }
            Launched::Blocked(dialog) => {
                let text = self.dialog_words(g, dialog).await;
                (
                    actl_l10n::trf!(
                        "已启动 {pkg},但{};{TAP_ALERT}",
                        "Launched {pkg}, but {}; {TAP_ALERT_EN}",
                        blocking(&text)
                    ),
                    true,
                )
            }
            Launched::Slow(front) => (
                actl_l10n::trf!(
                    "已启动 {pkg},但 {} 秒内没到前台(前台是 {front},可能启动慢),先截图确认",
                    "Launched {pkg}, but it didn't come to the foreground within {} s (in front: {front}; maybe slow to start); check with a screenshot",
                    LAUNCH_WAIT.as_secs()
                ),
                false,
            ),
        })
    }

    pub(crate) async fn terminate_app(&self, g: &mut Inner, app: &str) -> crate::error::Result<String> {
        let device = self.ready_device(g).map_err(Error::preflight)?;
        let pkg = self.resolve_app(g, app).await.map_err(Error::preflight)?;
        // `am force-stop` succeeds on an app that isn't running: asked first, to say which it was
        if matches!(device.running(&pkg).await, Ok(false)) {
            return Ok(actl_l10n::trf!("{pkg} 没在运行", "{pkg} wasn't running"));
        }
        device.terminate(&pkg).await.map_err(shell_error)?;
        self.left_screen(g);
        Ok(actl_l10n::trf!("已结束 {pkg}", "Terminated {pkg}"))
    }

    pub(crate) async fn open_url(&self, g: &mut Inner, url: &str) -> crate::error::Result<(String, bool)> {
        let device = self.ready_device(g).map_err(Error::preflight)?;
        self.ensure_unlocked(g).await.map_err(Error::preflight)?;
        let before = device.foreground().await.map(|f| f.package).unwrap_or_default();
        device.open_url(url).await.map_err(|e| match e {
            // nothing on the phone opens this link
            e @ DeviceError::Refused(_) => Error::preflight(e),
            e => shell_error(e),
        })?;
        self.left_screen(g);
        // whichever app takes the link comes to the front, unless the one already there takes it: waited for a
        // change, not for long
        let deadline = Instant::now() + OPEN_WAIT;
        let mut front = before.clone();
        loop {
            if let Ok(f) = device.foreground().await {
                front = f.package;
            }
            if front != before || Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(FRONT_POLL).await;
        }
        if system_dialog(&front) {
            let text = self.dialog_words(g, front).await;
            return Ok((
                actl_l10n::trf!(
                    "已打开 {url},但{}(可能要选用哪个 App 打开);{TAP_ALERT}",
                    "Opened {url}, but {} (perhaps a choice of app to open it with); {TAP_ALERT_EN}",
                    blocking(&text)
                ),
                true,
            ));
        }
        tokio::time::sleep(LAUNCH_SETTLE).await;
        Ok((actl_l10n::trf!("已打开 {url}(前台 {front})", "Opened {url} (foreground {front})"), false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A permission request or the app chooser in front is a dialog over the app, not the app that was launched
    #[test]
    fn system_dialogs_are_known_by_their_package() {
        assert!(system_dialog("com.google.android.permissioncontroller"));
        assert!(system_dialog("android"));
        assert!(!system_dialog("com.android.settings"));
        assert!(!system_dialog(""));
    }
}
