//! App-scope checks for a task: what each request touches, whether it stays in scope, and user confirmation when
//! it leaves.

use tokio::sync::oneshot;

use crate::protocol::{Request, Response, TouchPhase};

use super::{Asked, Task, cancelled, ended_message, refuse};

/// The launcher (home screen), the lock screen, the notification shade and the recent apps: always in a task's scope
/// (getting back from elsewhere). The system UI, and the launchers of the common makers (which one a phone uses is
/// its own choice)
pub(super) const ALWAYS_IN_SCOPE: [&str; 8] = [
    "com.android.systemui",
    "com.google.android.apps.nexuslauncher",
    "com.android.launcher3",
    "com.android.launcher",
    "com.sec.android.app.launcher",
    "com.miui.home",
    "com.huawei.android.launcher",
    "com.oppo.launcher",
];
/// Where http(s) links open on most phones (the default browser is the user's choice: another one is asked about
/// when it comes to the front)
pub(super) const BROWSER: &str = "com.android.chrome";

/// What a request of a scoped task needs looked up before it may run ([`scope_check`])
#[derive(Debug, PartialEq)]
pub enum Check {
    /// Launches this app (a name or a package name, to resolve)
    Launch(String),
    /// Opens this URL
    Url(String),
    /// Acts on whatever app is in front
    Foreground,
    /// Runs script in a web page: checked against the app that shows the page, which needn't be the one in front, once
    /// the page is known (`Daemon::web_eval`)
    Page,
    /// Always asks, whatever the scope
    Always { action: String, detail: String },
}

/// What a scoped task's action touches, once looked up
#[derive(Debug, PartialEq)]
pub enum Target {
    Launch(String),
    Url(String),
    /// The foreground app's package name; empty when the phone didn't say
    Foreground(String),
    Always {
        action: String,
        detail: String,
    },
}

/// What a request does to the app scope. Pressing buttons and quitting apps aren't checked: they are how an agent
/// gets back after the user said no (as on the iPhone side). The exception is Enter, a button only Android has: it
/// submits what was typed in the app in front, so it is checked like typing. Back, Recents and Home stay free. Every
/// variant is listed (no `_`), so a new request type has to be decided here
pub fn scope_check(req: &Request) -> Option<Check> {
    match req {
        Request::PressButton { button } if submits_in_foreground(button) => Some(Check::Foreground),
        Request::LaunchApp { app } => Some(Check::Launch(app.clone())),
        Request::OpenUrl { url } => Some(Check::Url(url.clone())),
        Request::Tap { .. }
        | Request::TapSequence { .. }
        | Request::ScrollCollect(_)
        | Request::TapElement { .. }
        | Request::LongPress { .. }
        | Request::Swipe { .. }
        | Request::TypeText { .. }
        | Request::ReplaceText { .. }
        | Request::TypeTextInto { .. }
        | Request::ReplaceTextIn { .. }
        | Request::Touch { phase: TouchPhase::Down | TouchPhase::Move, .. } => Some(Check::Foreground),
        Request::WebEval { .. } => Some(Check::Page),
        Request::InstallApp { path } => {
            Some(Check::Always { action: actl_l10n::tr!("安装 App", "Install an app").into(), detail: path.clone() })
        }
        Request::UninstallApp { app } => Some(Check::Always {
            action: actl_l10n::tr!("卸载 App（连同它的数据）", "Uninstall an app (with its data)").into(),
            detail: app.clone(),
        }),
        Request::SetPermission { app, permission, state } => Some(Check::Always {
            action: actl_l10n::tr!("修改 App 的权限", "Change an app's permission").into(),
            detail: format!("{app}: {} {permission}", state.as_str()),
        }),
        // writing to a directory the caller chose is asked about; the default place in the data directory is not
        Request::RecordStop { path: Some(path) } => Some(Check::Always {
            action: actl_l10n::tr!("把录屏存到指定目录", "Save the screen recording to a chosen directory").into(),
            detail: path.clone(),
        }),
        Request::RecordStop { path: None } => None,
        Request::RecordStart { .. } => Some(Check::Always {
            action: actl_l10n::tr!("录屏(会录下屏幕上的一切)", "Record the screen (captures everything on it)").into(),
            detail: String::new(),
        }),
        Request::Touch { phase: TouchPhase::Prepare | TouchPhase::Up, .. }
        | Request::PressButton { .. }
        | Request::TerminateApp { .. }
        | Request::SelectDevice { .. }
        | Request::Status
        | Request::ScreenStream
        | Request::MjpegStream
        | Request::Screenshot { .. }
        | Request::ListElements { .. }
        | Request::ListApps { .. }
        | Request::Settle { .. }
        | Request::AlertCheck
        | Request::WaitFor { .. }
        | Request::WaitForDisappearance { .. }
        | Request::WaitForDevice { .. }
        | Request::Daemon
        | Request::Doctor
        | Request::UnlockReset
        | Request::UnlockResetDevice { .. }
        | Request::SetupStep { .. }
        | Request::PinCurrent { .. }
        | Request::ListDevices
        | Request::AppLogs { .. }
        | Request::CrashReports { .. }
        | Request::WebTargets
        | Request::TaskOpen { .. }
        | Request::TaskEvents { .. }
        | Request::TaskList
        | Request::TaskControl { .. }
        | Request::TaskAgent
        | Request::TaskCheck
        | Request::TaskStep { .. }
        | Request::TaskStepDone { .. }
        | Request::TaskConfirm { .. }
        | Request::TaskNote { .. }
        | Request::TaskFinish { .. } => None,
    }
}

/// Whether pressing `button` acts on the app in front the way typing does (Enter submits the focused field)
fn submits_in_foreground(button: &str) -> bool {
    actl_device::Button::parse(button) == Some(actl_device::Button::Enter)
}

/// Android package names are case-sensitive (`com.Example.app` and `com.example.app` are two apps): compared exactly.
/// An empty package (the phone didn't say) is never in scope
fn in_scope(scope: &[String], package: &str) -> bool {
    !package.is_empty() && (ALWAYS_IN_SCOPE.contains(&package) || scope.iter().any(|s| s == package))
}

/// `None` when `target` is within `scope` (empty: no limit); otherwise what to ask the user (action, detail) and
/// the app that approving lets the task into for the rest of it
pub(super) fn out_of_scope(scope: &[String], target: &Target) -> Option<(String, String, Option<String>)> {
    if scope.is_empty() {
        return None;
    }
    let within = || actl_l10n::trf!("任务范围：{}", "Task scope: {}", scope.join(", "));
    match target {
        Target::Launch(b) if !in_scope(scope, b) => Some((
            actl_l10n::trf!("打开任务范围以外的 App：{b}", "Open an app outside the task's scope: {b}"),
            within(),
            Some(b.clone()),
        )),
        Target::Foreground(b) if b.is_empty() => Some((
            actl_l10n::tr!("在不知道是哪个 App 的界面上操作", "Act on a screen whose app is unknown").into(),
            within(),
            None,
        )),
        Target::Foreground(b) if !in_scope(scope, b) => Some((
            actl_l10n::trf!("在任务范围以外的 App 里操作：{b}", "Act in an app outside the task's scope: {b}"),
            within(),
            Some(b.clone()),
        )),
        Target::Url(u) => {
            let web = u
                .split_once(':')
                .is_some_and(|(s, _)| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"));
            match (web, in_scope(scope, BROWSER)) {
                (true, true) => None,
                (true, false) => Some((
                    actl_l10n::trf!("在浏览器里打开链接:{u}", "Open a link in the browser: {u}"),
                    within(),
                    Some(BROWSER.into()),
                )),
                // tel:, sms:, market:, an app's own scheme…: which app it opens, and what it starts there, isn't known
                (false, _) => Some((
                    actl_l10n::trf!("打开链接：{u}", "Open the link {u}"),
                    actl_l10n::trf!(
                        "不知道它会打开哪个 App、在那里做什么。{}",
                        "Which app it opens, and what it does there, isn't known. {}",
                        within()
                    ),
                    None,
                )),
            }
        }
        Target::Always { action, detail } => Some((action.clone(), detail.clone(), None)),
        Target::Launch(_) | Target::Foreground(_) => None,
    }
}

impl Task {
    /// Whether the task is limited to some apps
    pub fn scoped(&self) -> bool {
        !self.lock().scope.is_empty()
    }

    /// Whether `target` is within the scope now, without asking anyone
    pub fn within_scope(&self, target: &Target) -> bool {
        out_of_scope(&self.lock().scope, target).is_none()
    }

    /// Before an action of a scoped task: within its scope it goes on; outside it waits for the user. Approving lets
    /// the task into that app for the rest of it; rejecting refuses this action only, so the agent can go back
    /// (unlike a rejected `Self::confirm`, the task doesn't end as rejected). `step`: the tool call the action
    /// belongs to, shown as rejected when the user says no. Returns whether it waited
    pub async fn check_scope(
        &self,
        target: &Target,
        step: Option<u64>,
        gone: &mut Option<oneshot::Receiver<()>>,
    ) -> Result<bool, Response> {
        let ask = {
            let st = self.lock();
            out_of_scope(&st.scope, target).map(|a| (a, st.scope.join(", ")))
        };
        let Some(((action, detail, adds), scope)) = ask else { return Ok(false) };
        match self.ask_user(&action, &detail, gone).await {
            Asked::Approved => {
                if let Some(a) = adds {
                    let mut st = self.lock();
                    if !in_scope(&st.scope, &a) {
                        st.scope.push(a);
                    }
                }
                Ok(true)
            }
            Asked::Rejected => Err({
                if let Some(s) = step {
                    self.lock().declined.push(s);
                }
                refuse(&actl_l10n::trf!(
                    "用户不同意超出任务范围（{action}），这一步没有执行。回到任务范围内的 App（{scope}）再继续，做不到就结束任务并说明原因",
                    "The user didn't allow going outside the task's scope ({action}); this step wasn't done. Go back to an app within the scope ({scope}) and carry on there, or if you can't, finish and say why"
                ))
            }),
            Asked::Ended => Err(refuse(ended_message())),
            Asked::Gone => Err(cancelled()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A package differing only in case is another app: not let in by the scope's
    #[test]
    fn packages_are_compared_exactly() {
        let scope = vec!["com.example.bank".to_owned()];
        assert!(in_scope(&scope, "com.example.bank"));
        assert!(!in_scope(&scope, "com.Example.Bank"));
        assert!(!in_scope(&scope, "COM.EXAMPLE.BANK"));
        assert!(in_scope(&scope, "com.android.systemui"));
        assert!(!in_scope(&scope, "com.android.SystemUI"));
        assert!(!in_scope(&scope, ""), "unknown is never in scope");
    }

    /// A recording is asked about when it starts, and when it is saved somewhere the caller chose
    #[test]
    fn recording_asks_to_start_and_to_save_to_a_chosen_directory() {
        let start = Request::RecordStart { max_seconds: 60, bit_rate_mbps: 8, size: None };
        assert!(matches!(scope_check(&start), Some(Check::Always { .. })));
        assert!(matches!(
            scope_check(&Request::RecordStop { path: Some("/tmp/out".into()) }),
            Some(Check::Always { detail, .. }) if detail == "/tmp/out"
        ));
        assert_eq!(scope_check(&Request::RecordStop { path: None }), None);
    }

    /// Enter submits in the app in front, so it is checked like typing; the buttons that get an agent back out, and
    /// quitting an app, stay free
    #[test]
    fn enter_is_checked_like_typing_and_the_way_back_stays_free() {
        let press = |b: &str| scope_check(&Request::PressButton { button: b.into() });
        assert_eq!(press("enter"), Some(Check::Foreground));
        assert_eq!(press("ENTER"), Some(Check::Foreground));
        for free in ["home", "back", "recents", "volume_up", "volume_down", "lock"] {
            assert_eq!(press(free), None, "{free}");
        }
        assert_eq!(scope_check(&Request::TerminateApp { app: "com.example".into() }), None);
        assert_eq!(scope_check(&Request::TypeText { text: "x".into(), submit: true }), Some(Check::Foreground));
    }
}
