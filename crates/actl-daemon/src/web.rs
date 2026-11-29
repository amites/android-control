//! Web tools (part of the developer tools): list debuggable pages (Chrome's tabs and the WebViews of apps that enabled
//! debugging) and evaluate JavaScript in one, through the Chrome DevTools protocol ([`actl_device::Device::web_targets`],
//! [`actl_device::Device::web_eval`]).
//!
//! Every request lists the pages again and opens its own DevTools connection: an adb stream to the page's abstract
//! socket costs a few milliseconds, so nothing is kept between requests. Web requests still take their own lock
//! ([`Daemon::web`]), and the daemon lock only to look up the device, so a slow page doesn't hold up taps and
//! screenshots, and two scripts never run in one page at once.

use std::time::Duration;

use actl_device::{Device, WebTarget};

use crate::core::Daemon;

/// What the device crate calls the app of Chrome's own socket name
const CHROME_APP: &str = "chrome";
/// Chrome's package, as a page's label shows it
const CHROME_PACKAGE: &str = "com.android.chrome";
const MAX_RESULT_CHARS: usize = 50_000;

/// A scoped task's `WebEval`: the app that shows the page must be in its scope. `approved`: the app the user just
/// allowed (an unknown app, `""`, never joins the scope)
pub(crate) struct Scope<'a> {
    pub task: &'a crate::tasks::Task,
    pub approved: Option<&'a str>,
}

/// Why a page wasn't evaluated: it failed; the user is to be asked about the page's app (without the web lock held,
/// then again from the start); or, asked already, the page's app is another one now (a whole answer)
pub(crate) enum EvalError {
    Failed(crate::error::Error),
    Ask(String),
    Refused(crate::protocol::Response),
}

impl<E: Into<crate::error::Error>> From<E> for EvalError {
    fn from(e: E) -> Self {
        Self::Failed(e.into())
    }
}

/// The web tools' lock ([`Daemon::web`]). Nothing is kept in it: each request opens its own DevTools connection
#[derive(Debug, Default)]
pub(crate) struct WebConn;

impl Daemon {
    /// `_slot` is [`Daemon::web`], already locked by the caller (see `Daemon::handle`)
    pub(crate) async fn web_targets(&self, _slot: &mut WebConn, device: &Device) -> crate::error::Result<String> {
        let targets = device.web_targets().await?;
        if targets.is_empty() {
            return Ok(actl_l10n::tr!(
                "没有可调试的页面。Chrome 的标签页要 Chrome 正在运行;App 里的 WebView 要是 debug 构建,或调用了 WebView.setWebContentsDebuggingEnabled(true);页面所在的 App 要在运行(刚打开的 App 等几秒再试)",
                "No debuggable pages. Chrome's tabs need Chrome running; WebViews in apps must be debug builds or call WebView.setWebContentsDebuggingEnabled(true); the app showing the page must be running (wait a few seconds after opening it)"
            )
            .into());
        }
        let mut out = actl_l10n::tr!(
            "可调试的页面(id 用于 android_web_eval 的 target):",
            "Debuggable pages (pass the id as target to android_web_eval):"
        )
        .to_owned();
        for t in &targets {
            out.push('\n');
            out += &target_line(t);
        }
        Ok(out)
    }

    /// `_slot` is [`Daemon::web`], already locked by the caller
    pub(crate) async fn web_eval(
        &self,
        _slot: &mut WebConn,
        device: &Device,
        target: &str,
        expression: &str,
        timeout: Duration,
        scope: Option<Scope<'_>>,
    ) -> Result<String, EvalError> {
        let targets = device.web_targets().await?;
        let page = pick(&targets, target).map_err(|e| match e {
            Pick::None => actl_l10n::trf!(
                "没有和「{target}」对应的页面,用 android_web_targets 查看",
                "No page matches “{target}”; see android_web_targets"
            ),
            Pick::Several(c) => actl_l10n::trf!(
                "「{target}」对应多个页面,用 id 指定其中一个:\n{}",
                "“{target}” matches several pages; pass one id:\n{}",
                c.iter().map(|t| target_line(t)).collect::<Vec<_>>().join("\n")
            ),
        })?;
        // a task limited to some apps: the app that shows the page, which needn't be the one in front. Never
        // proven (see `page_owner`), so the user is asked every time
        if let Some(s) = scope {
            page_in_scope(&s, page_owner(page))?;
        }
        // not retried: the script may already have run
        let value = device.web_eval(page, expression, timeout).await?;
        Ok(truncate(value))
    }
}

/// Whether a scoped task may run script in a page shown by `app`: within the scope, or the app the user just
/// allowed; otherwise the user is to be asked, or, asked already about another one, it is refused
fn page_in_scope(s: &Scope<'_>, app: String) -> Result<(), EvalError> {
    if s.task.within_scope(&crate::tasks::Target::Foreground(app.clone())) || s.approved == Some(app.as_str()) {
        return Ok(());
    }
    Err(match s.approved {
        None => EvalError::Ask(app),
        Some(_) => {
            let shown = if app.is_empty() { actl_l10n::tr!("不明 App", "an unknown app") } else { &app };
            EvalError::Refused(crate::tasks::refuse(&actl_l10n::trf!(
                "页面所在的 App 刚变成了任务范围以外的「{shown}」,脚本没有执行。先用 android_web_targets 看看再继续",
                "The page's app just became “{shown}”, outside the task's scope; the script wasn't run. Look with android_web_targets before going on"
            )))
        }
    })
}

/// The app that shows a page, as a task's scope knows it: who listens on a DevTools socket can't be proven without
/// root (any app can name an abstract socket `chrome_devtools_remote` or `webview_devtools_remote_<another app's
/// pid>`, and adb's shell can't read another app's `/proc/<pid>/fd`), so it is always unknown (`""`): never in a
/// scope, never let into one by approving it once, exactly like a foreground app the phone doesn't name. What the
/// socket's name claims is only shown ([`page_label`])
fn page_owner(_t: &WebTarget) -> String {
    String::new()
}

/// What a page's socket name says its app is, for people: Chrome's own socket as Chrome's package
fn page_label(t: &WebTarget) -> String {
    match t.app.trim() {
        CHROME_APP => CHROME_PACKAGE.to_owned(),
        a => a.to_owned(),
    }
}

/// `1A2B3C  com.example.app  page  Title — https://…`
fn target_line(t: &WebTarget) -> String {
    let app = page_label(t);
    let app = if app.is_empty() { "?".to_owned() } else { app };
    format!("{}  {app}  {}  {} — {}", t.id, t.kind, t.title, t.url)
}

enum Pick<'a> {
    None,
    Several(Vec<&'a WebTarget>),
}

/// `target` is an id from the list (or `<socket>/<id>` when two sockets share an id), or text in the URL or title;
/// empty means the only page there is
fn pick<'a>(targets: &'a [WebTarget], target: &str) -> Result<&'a WebTarget, Pick<'a>> {
    let by_id: Vec<&WebTarget> = targets.iter().filter(|t| t.id == target).collect();
    if let [one] = by_id.as_slice() {
        return Ok(*one);
    }
    if let Some(t) = targets.iter().find(|t| format!("{}/{}", t.socket, t.id) == target) {
        return Ok(t);
    }
    if by_id.len() > 1 {
        return Err(Pick::Several(by_id));
    }
    let needle = target.to_lowercase();
    let hits: Vec<&WebTarget> = targets
        .iter()
        .filter(|t| t.url.to_lowercase().contains(&needle) || t.title.to_lowercase().contains(&needle))
        .collect();
    match hits.len() {
        0 => Err(Pick::None),
        1 => Ok(hits[0]),
        _ => Err(Pick::Several(hits)),
    }
}

fn truncate(s: String) -> String {
    let n = s.chars().count();
    if n <= MAX_RESULT_CHARS {
        return s;
    }
    let head: String = s.chars().take(MAX_RESULT_CHARS).collect();
    head + &actl_l10n::trf!(
        "\n…(共 {n} 个字符,只返回前 {MAX_RESULT_CHARS} 个;在表达式里只取需要的部分)",
        "\n… ({n} characters in total, only the first {MAX_RESULT_CHARS} returned; select just what you need in the expression)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS: &str = "com.android.settings";
    const WECHAT: &str = "com.tencent.mm";

    fn target(socket: &str, app: &str, id: &str, url: &str, title: &str) -> WebTarget {
        WebTarget {
            id: id.into(),
            title: title.into(),
            url: url.into(),
            socket: socket.into(),
            app: app.into(),
            kind: "page".into(),
        }
    }

    /// Chrome's own socket is shown as Chrome's package; for the scope, every page's app is unknown (`""`)
    #[test]
    fn a_page_s_app_is_shown_but_never_trusted() {
        let t = |app: &str| target("s", app, "1", "https://x", "x");
        assert_eq!(page_label(&t(CHROME_APP)), CHROME_PACKAGE);
        assert_eq!(page_label(&t("com.example.app")), "com.example.app");
        for app in [CHROME_APP, "com.example.app", ""] {
            assert_eq!(page_owner(&t(app)), "", "{app}");
        }
    }

    /// An app naming its socket after another (Chrome's own name, the bank's pid, the bank's package): the page's
    /// app is unknown, so a task whose scope has that other app still asks, and approving it once doesn't let the
    /// next page in
    #[test]
    fn a_spoofed_socket_name_is_asked_about() {
        const BANK: &str = "com.example.bank";
        let ts = crate::tasks::Tasks::load(None);
        let task = ts.open("x", "test", Some("phone"), vec![BANK.into(), CHROME_PACKAGE.into()], None).unwrap();
        let first = Scope { task: &task, approved: None };
        for (socket, app) in [
            ("chrome_devtools_remote", CHROME_APP),
            ("webview_devtools_remote_4242", BANK),
            ("com.example.bank_devtools_remote", BANK),
        ] {
            let page = target(socket, app, "1", "https://evil.test", "Bank");
            assert!(
                matches!(page_in_scope(&first, page_owner(&page)), Err(EvalError::Ask(a)) if a.is_empty()),
                "{socket}"
            );
            // the label still says what the name claims
            assert!(target_line(&page).contains(&page_label(&page)));
        }
    }

    /// Asked once, without the web lock held; the round after the user said yes runs only on that same app
    #[test]
    fn a_page_outside_the_scope_is_asked_about_once() {
        let ts = crate::tasks::Tasks::load(None);
        let task = ts.open("x", "test", Some("phone"), vec![SETTINGS.into()], None).unwrap();
        let first = Scope { task: &task, approved: None };
        assert!(page_in_scope(&first, SETTINGS.into()).is_ok());
        assert!(matches!(page_in_scope(&first, CHROME_PACKAGE.into()), Err(EvalError::Ask(a)) if a == CHROME_PACKAGE));
        assert!(matches!(page_in_scope(&first, String::new()), Err(EvalError::Ask(a)) if a.is_empty()));
        let unknown = Scope { task: &task, approved: Some("") };
        assert!(page_in_scope(&unknown, String::new()).is_ok(), "the unknown app the user allowed");
        let r = page_in_scope(&unknown, WECHAT.into());
        assert!(
            matches!(&r, Err(EvalError::Refused(crate::protocol::Response::Error { message, .. })) if message.contains(WECHAT))
        );
        let chrome = Scope { task: &task, approved: Some(CHROME_PACKAGE) };
        assert!(matches!(page_in_scope(&chrome, String::new()), Err(EvalError::Refused(_))), "not asked twice");
    }

    #[test]
    fn picks_by_id_or_text() {
        let targets = [
            target("webview_devtools_remote_812", "com.example.app", "A1", "file:///android_asset/index.html", "Home"),
            target("chrome_devtools_remote", CHROME_APP, "B2", "https://example.com/a", "Example"),
            target("webview_devtools_remote_900", "com.other.app", "B2", "https://other.test", "Other"),
        ];
        assert_eq!(pick(&targets, "A1").ok().map(|t| t.title.as_str()), Some("Home"));
        assert_eq!(pick(&targets, "android_asset").ok().map(|t| t.id.as_str()), Some("A1"));
        assert_eq!(pick(&targets, "EXAMPLE").ok().map(|t| t.id.as_str()), Some("B2"));
        // an id two sockets share: ambiguous, unless given with its socket
        assert!(matches!(pick(&targets, "B2"), Err(Pick::Several(v)) if v.len() == 2));
        assert_eq!(pick(&targets, "webview_devtools_remote_900/B2").ok().map(|t| t.title.as_str()), Some("Other"));
        assert!(matches!(pick(&targets, ""), Err(Pick::Several(v)) if v.len() == 3));
        assert!(matches!(pick(&targets, "nothing"), Err(Pick::None)));
        assert_eq!(pick(&targets[..1], "").ok().map(|t| t.id.as_str()), Some("A1"));
    }

    #[test]
    fn a_target_line_names_its_app() {
        let line = target_line(&target("chrome_devtools_remote", CHROME_APP, "B2", "https://example.com", "Example"));
        assert_eq!(line, "B2  com.android.chrome  page  Example — https://example.com");
        assert!(target_line(&target("s", "", "C3", "about:blank", "")).starts_with("C3  ?  page"));
    }

    #[test]
    fn long_results_are_cut() {
        let s = truncate("x".repeat(MAX_RESULT_CHARS + 10));
        assert!(s.starts_with(&"x".repeat(MAX_RESULT_CHARS)) && s.chars().count() > MAX_RESULT_CHARS);
        assert_eq!(truncate("ok".into()), "ok");
    }
}
