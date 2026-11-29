//! The first-run guide: `android-control` with no arguments.
//!
//! Until setup has been completed once it walks the user through everything, one step at a time, in a terminal:
//! language, proxy, the background service, the phone (USB debugging and its authorization), scrcpy-server, the
//! optional auto-unlock PIN or password and notifications, and registering the MCP server with Claude Code and Codex.
//! Steps that are already done say so and move on, so it is safe to run again. Settings go to
//! `~/.config/android-control/env` ([`crate::envfile`]); the daemon is restarted when they change.
//!
//! When it is done it leaves a marker ([`marker`]); from then on `android-control` only makes sure the daemon runs
//! and shows the status. `android-control setup --reconfigure` redoes all of it or one part.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::Duration;

use actl_l10n::Lang;
use anyhow::bail;

use actl_daemon::protocol::env as vars;

use crate::envfile::{self, EnvFile};
use crate::{Cli, MCP_SERVER, service};

mod terminal;
use terminal::{ask_yes, choose};

use actl_daemon::config::DEFAULT_BARK_SERVER;

/// `ACTL_SCRCPY_SERVER` set to this: the user declined scrcpy-server, nothing is downloaded
const SCRCPY_OFF: &str = actl_device::SERVER_OFF;
/// `ACTL_SCRCPY_SERVER` set to this: the user agreed to the pinned release being downloaded
const SCRCPY_AUTO: &str = actl_device::SERVER_AUTO;
/// How long the guide waits for the daemon to have scrcpy-server at hand
const SCRCPY_WAIT: Duration = Duration::from_secs(90);
/// Where the pinned scrcpy-server comes from, as the guide names it
const SCRCPY_RELEASES: &str = "https://github.com/Genymobile/scrcpy/releases";
/// The daemon took longer than this to come back: something is wrong with the service
const DAEMON_WAIT: Duration = Duration::from_secs(60);
/// The proxy settings the guide writes (the usual variables, which reqwest reads)
const PROXY_VARS: [&str; 2] = ["HTTP_PROXY", "HTTPS_PROXY"];

/// Esc dismisses the guide. Ctrl+C also tells the calling shell it was interrupted.
fn finish(result: anyhow::Result<()>) -> anyhow::Result<()> {
    match result {
        Err(error) if error.is::<terminal::Cancelled>() => {
            println!(
                "\n{}",
                actl_l10n::tr!(
                    "已取消当前向导。已保存的设置和已完成的步骤会保留；当前未保存的输入会丢弃。重新运行可继续设置。",
                    "Setup cancelled. Saved settings and completed steps are kept; unsaved input is discarded. Run setup again to continue."
                )
            );
            if error.downcast_ref::<terminal::Cancelled>() == Some(&terminal::Cancelled::Interrupt) {
                std::process::exit(128 + libc::SIGINT);
            }
            Ok(())
        }
        other => other,
    }
}

fn marker() -> PathBuf {
    envfile::config_dir().join("setup-done")
}

pub fn done() -> bool {
    marker().is_file()
}

fn mark_done() -> anyhow::Result<()> {
    std::fs::create_dir_all(envfile::config_dir())?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    std::fs::write(marker(), format!("version={}\ncompleted_at={now}\n", env!("CARGO_PKG_VERSION")))?;
    Ok(())
}

fn heading(zh: &str, en: &str) {
    println!("\n━━ {} ━━", if actl_l10n::is_en() { en } else { zh });
}

fn need_terminal() -> anyhow::Result<()> {
    // Keep setup's existing safety boundary: piped answers must not start
    // services or change a device. TERM=dumb still works with line prompts.
    if !std::io::stdin().is_terminal() {
        bail!(
            "{}",
            actl_l10n::tr!(
                "设置要在终端里交互完成：直接在终端里运行 android-control",
                "Setup is interactive: run android-control in a terminal"
            )
        );
    }
    Ok(())
}

/// `android-control` with no arguments
pub async fn first_run(cli: &Cli) -> anyhow::Result<()> {
    finish(first_run_inner(cli).await)
}

async fn first_run_inner(cli: &Cli) -> anyhow::Result<()> {
    if done() {
        return already_set_up(cli).await;
    }
    need_terminal()?;
    println!(
        "{}",
        actl_l10n::tr!(
            "欢迎使用 android-control。接下来一步步完成设置，已经做好的步骤会自动跳过，中途退出后再运行 android-control 会接着做。",
            "Welcome to android-control. Setup goes step by step; steps already done are skipped, and if you stop halfway, running android-control again picks up where you left."
        )
    );
    full(cli).await
}

/// `android-control setup [--reconfigure]`
pub async fn setup(cli: &Cli, reconfigure: bool) -> anyhow::Result<()> {
    finish(setup_inner(cli, reconfigure).await)
}

async fn setup_inner(cli: &Cli, reconfigure: bool) -> anyhow::Result<()> {
    need_terminal()?;
    if !reconfigure {
        return full(cli).await;
    }
    let items = [
        actl_l10n::tr!("全部重新走一遍", "All of it"),
        actl_l10n::tr!("语言", "Language"),
        actl_l10n::tr!("代理", "Proxy"),
        actl_l10n::tr!("后台服务", "Background service"),
        actl_l10n::tr!("手机（USB 调试、授权）", "Phone (USB debugging, authorization)"),
        "scrcpy-server",
        actl_l10n::tr!("自动解锁（PIN 码或密码）", "Auto-unlock (PIN or password)"),
        actl_l10n::tr!("通知", "Notifications"),
        actl_l10n::tr!("注册 MCP（Claude Code、Codex）", "MCP registration (Claude Code, Codex)"),
    ];
    let pick = choose(actl_l10n::tr!("要重新设置哪一项？", "What do you want to set up again?"), &items, 0)?;
    let mut env = EnvFile::open(&envfile::path())?;
    match pick {
        0 => return full_with(cli, true).await,
        1 => {
            if language(&mut env, true)? {
                env.save()?;
                daemon(cli, true).await?;
            }
        }
        2 => {
            if proxy(&mut env, true)? {
                env.save()?;
                daemon(cli, true).await?;
            }
        }
        3 => reinstall_service(cli).await?,
        4 => {
            daemon(cli, false).await?;
            crate::device_setup(cli).await?;
        }
        5 => {
            daemon(cli, false).await?;
            scrcpy_step(cli, &mut env, true).await?;
        }
        6 => {
            daemon(cli, false).await?;
            passcode(cli, true).await?;
        }
        7 => {
            notify_step(cli, &mut env, true).await?;
        }
        _ => register_mcp(cli, true)?,
    }
    println!("\n{}", actl_l10n::tr!("完成。", "Done."));
    Ok(())
}

async fn full(cli: &Cli) -> anyhow::Result<()> {
    full_with(cli, false).await
}

/// Every step; `force` asks again about the optional ones that are already set
async fn full_with(cli: &Cli, force: bool) -> anyhow::Result<()> {
    let mut env = EnvFile::open(&envfile::path())?;

    heading("语言 / Language", "Language / 语言");
    // Save these together immediately before applying them to the daemon.
    // Cancelling at the proxy menu leaves the previous settings intact.
    let mut changed = language(&mut env, force)?;
    heading("代理", "Proxy");
    changed |= proxy(&mut env, force)?;
    if changed {
        env.save()?;
    }

    heading("后台服务", "Background service");
    daemon(cli, changed).await?;

    heading("手机", "Phone");
    crate::device_setup(cli).await?;

    heading("scrcpy-server", "scrcpy-server");
    scrcpy_step(cli, &mut env, force).await?;

    heading("自动解锁（可选）", "Auto-unlock (optional)");
    passcode(cli, force).await?;

    heading("通知（可选）", "Notifications (optional)");
    notify_step(cli, &mut env, force).await?;

    heading("注册 MCP", "MCP registration");
    register_mcp(cli, force)?;

    mark_done()?;
    heading("完成", "All set");
    println!(
        "{}",
        actl_l10n::trf!(
            "设置保存在 {}，以后直接运行 android-control 就能查看状态，不用再设置。\n\
             - 在 AI 客户端里使用：开一个新的 Claude Code 或 Codex 会话，试着说「打开时钟，切到秒表并启动」\n\
             - 在浏览器里看画面、操作手机、交给本机的 AI 执行任务：android-control viewer\n\
             - 改设置：android-control setup --reconfigure",
            "Settings are in {}. From now on, running android-control just shows the status; no more setup.\n\
             - In an AI client: open a new Claude Code or Codex session and ask, for example, “Open Clock, switch to the stopwatch and start it”\n\
             - In a browser, to watch and control the phone and hand tasks to a local AI: android-control viewer\n\
             - To change settings: android-control setup --reconfigure",
            envfile::path().display()
        )
    );
    Ok(())
}

/// Already set up: make sure the daemon runs, then show where things stand
async fn already_set_up(cli: &Cli) -> anyhow::Result<()> {
    if crate::client::snapshot(&cli.socket).await.is_err()
        && let Some(s) = service::find()
    {
        println!("{}", actl_l10n::tr!("守护进程没在运行，正在启动…", "The daemon isn't running, starting it…"));
        service::start(&s)?;
        wait_daemon(&cli.socket, DAEMON_WAIT).await;
    }
    crate::status(&cli.socket).await?;
    println!(
        "\n{}",
        actl_l10n::tr!(
            "浏览器控制台：android-control viewer · 排查问题：android-control doctor · 改设置：android-control setup --reconfigure",
            "Control page: android-control viewer · Troubleshoot: android-control doctor · Change settings: android-control setup --reconfigure"
        )
    );
    Ok(())
}

/// Asks for the language and switches this run to it. Returns whether the file changed
fn language(env: &mut EnvFile, force: bool) -> anyhow::Result<bool> {
    let current = env.get(actl_l10n::ENV).and_then(|v| actl_l10n::parse(&v));
    if let (Some(l), false) = (current, force) {
        actl_l10n::set(l);
        println!("{}", actl_l10n::tr!("  中文（已设置）", "  English (already set)"));
        return Ok(false);
    }
    // English unless Chinese was chosen before
    let default = usize::from(current.unwrap_or(Lang::En) == Lang::En);
    let l = if choose("Language / 界面语言", &["中文", "English"], default)? == 1 { Lang::En } else { Lang::Zh };
    actl_l10n::set(l);
    env.set(actl_l10n::ENV, Some(l.code()))
}

fn proxy(env: &mut EnvFile, force: bool) -> anyhow::Result<bool> {
    let [http, https] = PROXY_VARS;
    let current = env.get(https).or_else(|| env.get(http));
    if !force && let Some(p) = &current {
        println!("{}", actl_l10n::trf!("  已设置：{p}", "  Already set: {p}"));
        return Ok(false);
    }
    println!(
        "{}",
        actl_l10n::tr!(
            "从 GitHub 下载 scrcpy-server、检查更新、发通知都要访问外网；直连访问 GitHub 慢的话可以设代理。",
            "Downloading scrcpy-server from GitHub, checking for updates and sending notifications go out to the internet; set a proxy if GitHub is slow to reach directly."
        )
    );
    if !ask_yes(actl_l10n::tr!("要用代理吗？", "Use a proxy?"), current.is_some())? {
        let a = env.set(http, None)?;
        return Ok(env.set(https, None)? | a);
    }
    let prompt = match &current {
        Some(p) => actl_l10n::trf!("代理地址（回车保留 {p}）: ", "Proxy URL (Enter keeps {p}): "),
        None => {
            actl_l10n::tr!("代理地址，例如 http://127.0.0.1:7890 : ", "Proxy URL, e.g. http://127.0.0.1:7890 : ").into()
        }
    };
    let mut url = crate::read_line(&prompt)?;
    if url.is_empty() {
        url = current.unwrap_or_default();
    }
    if !url.is_empty() && !url.contains("://") {
        url = format!("http://{url}");
    }
    let a = env.set(http, Some(&url))?;
    Ok(env.set(https, Some(&url))? | a)
}

async fn wait_daemon(socket: &Path, timeout: Duration) -> bool {
    crate::wait_until(timeout, Duration::from_secs(1), || async { crate::client::snapshot(socket).await.is_ok() }).await
}

/// Makes sure the daemon runs (as a service if the user agrees); `restart` reloads changed settings
async fn daemon(cli: &Cli, restart: bool) -> anyhow::Result<()> {
    let running = crate::client::snapshot(&cli.socket).await.is_ok();
    match (running, service::find()) {
        (true, Some(s)) if restart => {
            println!(
                "{}",
                actl_l10n::tr!("  重启守护进程，让新设置生效…", "  Restarting the daemon so the new settings apply…")
            );
            service::restart(&s)?;
            // stopping takes up to half a minute (it ends the phone's sessions first)
            tokio::time::sleep(Duration::from_secs(2)).await;
            if !wait_daemon(&cli.socket, DAEMON_WAIT).await {
                bail!(
                    "{}",
                    actl_l10n::tr!(
                        "守护进程 1 分钟内没起来，运行 android-control service status 看看",
                        "The daemon didn't come up within a minute; see android-control service status"
                    )
                );
            }
        }
        (true, Some(s)) => println!("{}", actl_l10n::trf!("  在运行：{}", "  Running: {}", s.describe())),
        (true, None) => {
            println!(
                "{}",
                actl_l10n::tr!(
                    "  守护进程是手动启动的（不是后台服务）。要改成登录后自动启动、崩溃后自动重启的后台服务，先把它停掉（在它的终端里按 Ctrl-C），再运行 android-control service install。",
                    "  The daemon was started by hand (not as a service). To run it as a service that starts at login and restarts after a crash, stop it (Ctrl-C in its terminal), then run android-control service install."
                )
            );
            if restart {
                println!(
                    "{}",
                    actl_l10n::tr!("  改过的设置要重启它才生效。", "  Restart it for the changed settings to apply.")
                );
            }
        }
        (false, Some(s)) => {
            println!("{}", actl_l10n::trf!("  启动 {}…", "  Starting {}…", s.describe()));
            service::start(&s)?;
            if !wait_daemon(&cli.socket, DAEMON_WAIT).await {
                bail!(
                    "{}",
                    actl_l10n::tr!(
                        "守护进程 1 分钟内没起来，运行 android-control service status 看看",
                        "The daemon didn't come up within a minute; see android-control service status"
                    )
                );
            }
            println!("{}", actl_l10n::tr!("  已启动", "  Started"));
        }
        (false, None) => {
            println!(
                "{}",
                actl_l10n::tr!(
                    "  守护进程负责通过 adb 和手机保持连接，所有操作都经过它。建议装成后台服务：登录后自动启动，崩溃后自动重启。",
                    "  The daemon keeps the connection to the phone over adb, and every action goes through it. A background service is recommended: it starts at login and restarts after a crash."
                )
            );
            if ask_yes(actl_l10n::tr!("  装成后台服务？", "  Set it up as a service?"), true)? {
                let s = service::install()?;
                println!("{}", actl_l10n::trf!("  已安装并启动：{}", "  Installed and started: {}", s.describe()));
                if !wait_daemon(&cli.socket, DAEMON_WAIT).await {
                    bail!(
                        "{}",
                        actl_l10n::tr!(
                            "守护进程 1 分钟内没起来，运行 android-control service status 看看",
                            "The daemon didn't come up within a minute; see android-control service status"
                        )
                    );
                }
            } else {
                println!(
                    "{}",
                    actl_l10n::tr!(
                        "  在另一个终端运行 android-control daemon，这里会等它起来…",
                        "  Run android-control daemon in another terminal; waiting for it…"
                    )
                );
                if !wait_daemon(&cli.socket, Duration::from_secs(600)).await {
                    bail!("{}", actl_l10n::tr!("10 分钟内没等到守护进程", "The daemon didn't start within 10 minutes"));
                }
            }
        }
    }
    Ok(())
}

async fn reinstall_service(cli: &Cli) -> anyhow::Result<()> {
    match service::find() {
        Some(s) => {
            println!("{}", actl_l10n::trf!("后台服务：{}", "Service: {}", s.describe()));
            service::restart(&s)?;
            wait_daemon(&cli.socket, DAEMON_WAIT).await;
            println!("{}", actl_l10n::tr!("已重启", "Restarted"));
            Ok(())
        }
        None => daemon(cli, false).await,
    }
}

async fn passcode(cli: &Cli, force: bool) -> anyhow::Result<()> {
    let cfg = actl_daemon::Config::from_env(&cli.data_dir);
    let device = crate::client::target_device(&cli.socket, None).await?;
    let set = cfg.passcode_file_for(&device.serial).is_file();
    println!(
        "{}",
        actl_l10n::tr!(
            "  手机锁屏时，操作前用锁屏 PIN 码或密码自动解锁（不支持图案锁；输错一次就停用）。不设的话，锁屏后要有人手动解锁。",
            "  When the phone is locked, actions unlock it with its PIN or password first (pattern locks aren't supported; one wrong attempt disables it). Without it, someone has to unlock it by hand."
        )
    );
    if set && !force {
        println!("{}", actl_l10n::tr!("  这台设备已设置", "  Already set for this device"));
        return Ok(());
    }
    let what = if set {
        choose(
            actl_l10n::tr!("  这台设备已设置自动解锁：", "  This device has auto-unlock set up:"),
            &[
                actl_l10n::tr!("保留", "Keep it"),
                actl_l10n::tr!("重新输入", "Enter it again"),
                actl_l10n::tr!("删除（关闭自动解锁）", "Delete it (auto-unlock off)"),
            ],
            0,
        )?
    } else if ask_yes(actl_l10n::tr!("  设置自动解锁？", "  Set up auto-unlock?"), false)? {
        1
    } else {
        0
    };
    match what {
        1 => crate::passcode(&cli.data_dir, &cli.socket, crate::PasscodeAction::Set { device: None }).await,
        2 => {
            crate::passcode(&cli.data_dir, &cli.socket, crate::PasscodeAction::Clear { device: None, all: false }).await
        }
        _ => Ok(()),
    }
}

/// Whether scrcpy-server is at hand for the phone the daemon controls (the daemon fetched it, or uses a local jar)
async fn live_input(cli: &Cli) -> bool {
    crate::client::snapshot(&cli.socket).await.is_ok_and(|s| s.live_input)
}

/// scrcpy-server: fetched by the daemon from the official release once the user chose so (`ACTL_SCRCPY_SERVER=auto`),
/// a local jar (`ACTL_SCRCPY_SERVER=<path>`), or declined (`ACTL_SCRCPY_SERVER=off`). Unset, nothing is downloaded.
/// Saves and restarts the daemon when the choice changed
/// An entry of the scrcpy-server menu ([`scrcpy_menu`])
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrcpyChoice {
    /// Nothing written: unset stays unset (nothing is downloaded, and the guide asks again next time); a setting
    /// already there is kept
    Later,
    /// `auto`: the pinned release is downloaded
    Download,
    /// The path of a jar on this machine
    LocalJar,
    /// `off`
    Off,
}

/// The scrcpy-server menu for the setting there is now (`None`: unset), its default first. The default never
/// downloads anything the user hasn't chosen: unset, it is "not now", so pressing Enter writes nothing and a download
/// has to be picked deliberately; with a setting, it keeps that setting
fn scrcpy_menu(current: Option<&str>) -> [(ScrcpyChoice, &'static str); 4] {
    let later = match current {
        None => actl_l10n::tr!("先不用（以后再决定，不下载任何东西）", "Not now (decide later; nothing is downloaded)"),
        Some(_) => actl_l10n::tr!("保持现在的设置", "Keep the current setting"),
    };
    [
        (ScrcpyChoice::Later, later),
        (ScrcpyChoice::Download, actl_l10n::tr!("从官方发布页下载", "Download it from the official release")),
        (ScrcpyChoice::LocalJar, actl_l10n::tr!("用本机已有的 jar 文件", "Use a jar already on this machine")),
        (ScrcpyChoice::Off, actl_l10n::tr!("不用（以后也不问）", "Don't use it (and don't ask again)")),
    ]
}

async fn scrcpy_step(cli: &Cli, env: &mut EnvFile, force: bool) -> anyhow::Result<()> {
    let current = env.get(vars::SCRCPY_SERVER);
    if !force {
        match current.as_deref() {
            Some(SCRCPY_OFF) => {
                println!(
                    "{}",
                    actl_l10n::tr!(
                        "  已选择不用（实时画面、实时手指、Unicode 输入、应用名不可用）",
                        "  Declined (live video, the live finger, Unicode typing and app names are off)"
                    )
                );
                return Ok(());
            }
            Some(SCRCPY_AUTO) => {
                println!(
                    "{}",
                    actl_l10n::tr!("  已选择从官方发布页下载", "  Chosen: downloaded from the official release")
                );
                return Ok(());
            }
            Some(jar) => {
                println!("{}", actl_l10n::trf!("  用本机的 {jar}", "  Using the local {jar}"));
                return Ok(());
            }
            None if live_input(cli).await => {
                println!("{}", actl_l10n::tr!("  已就绪", "  Ready"));
                return Ok(());
            }
            None => {}
        }
    }
    println!(
        "{}",
        actl_l10n::trf!(
            "  scrcpy-server 是开源项目 scrcpy 的手机端（Apache-2.0）。有了它才有实时画面、实时手指、Unicode（中文等）输入和应用名；\
             没有它，点按、滑动、ASCII 输入、截图和界面树照样能用（经 adb 的 input 命令，慢一些）。\n\
             \x20 选「下载」之后（之前不会下载任何东西），守护进程才从 scrcpy 官方 GitHub 发布页（{SCRCPY_RELEASES}）下载固定的 {} 版，\
             核对写死的 SHA-256，用时推到手机的 /data/local/tmp 运行，手机上不安装任何东西。",
            "  scrcpy-server is the phone side of the open-source scrcpy project (Apache-2.0). It gives live video, the live finger, Unicode typing and app names; \
             without it, taps, swipes, ASCII typing, screenshots and the element tree still work (through adb's input command, slower).\n\
             \x20 Only once you choose to download it (nothing is downloaded before), the daemon fetches the pinned version {} from scrcpy's official GitHub releases ({SCRCPY_RELEASES}), \
             checks it against a pinned SHA-256, and pushes it to the phone's /data/local/tmp when it runs it; nothing is installed on the phone.",
            actl_device::SCRCPY_VERSION
        )
    );
    let menu = scrcpy_menu(current.as_deref());
    let labels: Vec<&str> = menu.iter().map(|(_, label)| *label).collect();
    let pick =
        choose(actl_l10n::tr!("  scrcpy-server 从哪来？", "  Where should scrcpy-server come from?"), &labels, 0)?;
    let value = match menu[pick].0 {
        ScrcpyChoice::Later => {
            println!(
                "{}",
                if current.is_none() {
                    actl_l10n::tr!(
                        "  先不用，什么都没下载。以后要用：android-control setup --reconfigure 选 scrcpy-server，或在 ~/.config/android-control/env 里设 ACTL_SCRCPY_SERVER=auto；下次运行向导还会再问",
                        "  Not now: nothing was downloaded. To use it later: android-control setup --reconfigure and pick scrcpy-server, or set ACTL_SCRCPY_SERVER=auto in ~/.config/android-control/env; the guide asks again next time"
                    )
                } else {
                    actl_l10n::tr!("  保持原来的设置", "  Kept the current setting")
                }
            );
            return Ok(());
        }
        ScrcpyChoice::Download => Some(SCRCPY_AUTO.to_owned()),
        ScrcpyChoice::LocalJar => {
            let path =
                crate::read_line(actl_l10n::tr!("  scrcpy-server 文件的路径: ", "  Path of the scrcpy-server file: "))?;
            let path = std::path::Path::new(&path);
            if !path.is_absolute() || !path.is_file() {
                bail!(
                    "{}",
                    actl_l10n::trf!(
                        "{} 不是一个文件（要写绝对路径）",
                        "{} is not a file (give an absolute path)",
                        path.display()
                    )
                );
            }
            Some(path.to_string_lossy().into_owned())
        }
        ScrcpyChoice::Off => Some(SCRCPY_OFF.to_owned()),
    };
    if env.set(vars::SCRCPY_SERVER, value.as_deref())? {
        env.save()?;
        daemon(cli, true).await?;
    }
    if value.as_deref() == Some(SCRCPY_OFF) {
        println!(
            "{}",
            actl_l10n::tr!(
                "  不用 scrcpy-server。以后要用：android-control setup --reconfigure 选 scrcpy-server",
                "  Not using scrcpy-server. To use it later: android-control setup --reconfigure and pick scrcpy-server"
            )
        );
        return Ok(());
    }
    println!(
        "{}",
        actl_l10n::tr!("  等待守护进程准备好 scrcpy-server…", "  Waiting for the daemon to get scrcpy-server ready…")
    );
    if crate::wait_until(SCRCPY_WAIT, Duration::from_secs(2), || live_input(cli)).await {
        println!("{}", actl_l10n::tr!("  已就绪", "  Ready"));
    } else {
        println!(
            "{}",
            actl_l10n::tr!(
                "  还没就绪：守护进程会在后台继续重试（下载慢的话设个代理）。android-control status 看「实时输入」一行，android-control doctor 看原因",
                "  Not ready yet: the daemon keeps retrying in the background (set a proxy if downloads are slow). See the “Live” line of android-control status, and android-control doctor for why"
            )
        );
    }
    Ok(())
}

/// Asks for a notification channel. Returns whether the file changed, and the settings to test if there are any
fn notifications(env: &mut EnvFile, force: bool) -> anyhow::Result<(bool, Option<actl_daemon::config::NotifyConfig>)> {
    let bark = env.get(vars::BARK_KEY);
    let tg = env.get(vars::TG_BOT_TOKEN).zip(env.get(vars::TG_CHAT_ID));
    println!(
        "{}",
        actl_l10n::tr!(
            "  手机要允许 USB 调试、离线、自动解锁失败、守护进程重启时推送提醒。",
            "  Alerts when the phone needs USB debugging allowed, goes offline, auto-unlock fails, or the daemon restarts."
        )
    );
    if !force && (bark.is_some() || tg.is_some()) {
        println!("{}", actl_l10n::tr!("  已配置", "  Already configured"));
        return Ok((false, None));
    }
    let pick = choose(
        actl_l10n::tr!("  用哪种方式推送？", "  How should alerts reach you?"),
        &[actl_l10n::tr!("不需要", "None"), actl_l10n::tr!("Bark（iOS 上的 App）", "Bark (an iOS app)"), "Telegram"],
        if bark.is_some() {
            1
        } else if tg.is_some() {
            2
        } else {
            0
        },
    )?;
    let mut changed = false;
    match pick {
        1 => {
            let key = crate::read_secret(actl_l10n::tr!(
                "  Bark 的 key（App 里复制的地址里那一段，输入不显示）: ",
                "  Bark key (the part in the URL the app shows, hidden): "
            ))?;
            if key.is_empty() {
                bail!("{}", actl_l10n::tr!("没有输入 key", "No key entered"));
            }
            let server = crate::read_line(&actl_l10n::trf!(
                "  Bark 服务器（回车用 {DEFAULT_BARK_SERVER}）: ",
                "  Bark server (Enter for {DEFAULT_BARK_SERVER}): "
            ))?;
            changed |= env.set(vars::BARK_KEY, Some(&key))?;
            changed |=
                env.set(vars::BARK_SERVER, Some(if server.is_empty() { DEFAULT_BARK_SERVER } else { &server }))?;
            changed |= env.set(vars::TG_BOT_TOKEN, None)? | env.set(vars::TG_CHAT_ID, None)?;
        }
        2 => {
            let token = crate::read_secret(actl_l10n::tr!(
                "  机器人 token（@BotFather 给的，输入不显示）: ",
                "  Bot token (from @BotFather, hidden): "
            ))?;
            let chat = crate::read_line(actl_l10n::tr!(
                "  chat id（给机器人发条消息后，用 @userinfobot 查）: ",
                "  Chat id (message the bot first, then ask @userinfobot): "
            ))?;
            if token.is_empty() || chat.is_empty() {
                bail!("{}", actl_l10n::tr!("token 和 chat id 都要填", "Both the token and the chat id are needed"));
            }
            changed |= env.set(vars::TG_BOT_TOKEN, Some(&token))? | env.set(vars::TG_CHAT_ID, Some(&chat))?;
            changed |= env.set(vars::BARK_KEY, None)?;
        }
        _ => {
            changed |= env.set(vars::BARK_KEY, None)?
                | env.set(vars::TG_BOT_TOKEN, None)?
                | env.set(vars::TG_CHAT_ID, None)?;
            return Ok((changed, None));
        }
    }
    if !changed {
        return Ok((false, None));
    }
    Ok((
        true,
        Some(actl_daemon::config::NotifyConfig {
            tg_bot_token: env.get(vars::TG_BOT_TOKEN),
            tg_chat_id: env.get(vars::TG_CHAT_ID),
            bark_server: env.get(vars::BARK_SERVER).unwrap_or_else(|| DEFAULT_BARK_SERVER.into()),
            bark_key: env.get(vars::BARK_KEY),
        }),
    ))
}

async fn notify_step(cli: &Cli, env: &mut EnvFile, force: bool) -> anyhow::Result<()> {
    let (changed, test) = notifications(env, force)?;
    if changed {
        env.save()?;
        daemon(cli, true).await?;
    }
    if let Some(t) = test {
        send_test(&t).await;
    }
    Ok(())
}

async fn send_test(cfg: &actl_daemon::config::NotifyConfig) {
    let ok = actl_daemon::notify::send(
        cfg,
        actl_l10n::tr!("[测试] android-control 通知已配置", "[test] android-control notifications are set up"),
        actl_l10n::tr!("收到这条说明通知能用。", "If this arrived, notifications work."),
    )
    .await;
    println!(
        "{}",
        if ok > 0 {
            actl_l10n::tr!("  已发一条测试通知，看看手机收到没有", "  Sent a test notification; check that it arrived")
        } else {
            actl_l10n::tr!(
                "  测试通知没发出去：检查 key 或 token、代理，之后可以用 android-control notify-test 再试",
                "  The test notification wasn't sent: check the key or token and the proxy, then try android-control notify-test"
            )
        }
    );
}

/// Registers the MCP server with the AI clients found on PATH
fn register_mcp(cli: &Cli, force: bool) -> anyhow::Result<()> {
    let exe = service::stable_exe()?;
    let socket = cli.socket.to_string_lossy().into_owned();
    let exe = exe.to_string_lossy().into_owned();
    let mut env_args: Vec<String> = Vec::new();
    if actl_l10n::is_en() {
        env_args.push(format!("{}=en", actl_l10n::ENV));
    }
    if actl_mcp::dev_tools_enabled() {
        env_args.push(format!("{}=1", vars::DEV_TOOLS));
    }
    let server = [exe.as_str(), "--socket", socket.as_str(), "mcp", "--local"];
    let mut any = false;
    for backend in crate::agent::Backend::ALL {
        let Some(program) = backend.find() else { continue };
        any = true;
        let name = backend.name();
        let registered = registered(backend);
        if registered && !force {
            println!("{}", actl_l10n::trf!("  {name}：已注册", "  {name}: already registered"));
            continue;
        }
        if !ask_yes(&actl_l10n::trf!("  注册到 {name}？", "  Register with {name}?"), true)? {
            continue;
        }
        let mut cmd = std::process::Command::new(&program);
        match backend {
            crate::agent::Backend::Claude => {
                let _ = std::process::Command::new(&program)
                    .args(["mcp", "remove", MCP_SERVER, "-s", "user"])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
                cmd.args(["mcp", "add", MCP_SERVER, "-s", "user"]);
                for e in &env_args {
                    cmd.args(["-e", e]);
                }
            }
            crate::agent::Backend::Codex => {
                let _ = std::process::Command::new(&program)
                    .args(["mcp", "remove", MCP_SERVER])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
                cmd.args(["mcp", "add", MCP_SERVER]);
                for e in &env_args {
                    cmd.args(["--env", e]);
                }
            }
        }
        cmd.arg("--").args(server).stdout(std::process::Stdio::null());
        match cmd.status() {
            Ok(s) if s.success() => println!(
                "{}",
                actl_l10n::trf!(
                    "  已注册到 {name}，新开的会话里可以用",
                    "  Registered with {name}; available in new sessions"
                )
            ),
            _ => println!(
                "{}",
                actl_l10n::trf!(
                    "  注册到 {name} 失败，可以手动运行：android-control mcp-config",
                    "  Registering with {name} failed; do it by hand: android-control mcp-config"
                )
            ),
        }
    }
    if !any {
        println!(
            "{}",
            actl_l10n::trf!(
                "  这台机器上没找到 Claude Code 或 Codex。装好后运行 android-control setup --reconfigure 选「注册 MCP」；其他 MCP 客户端用这条命令注册：\n  {}",
                "  Neither Claude Code nor Codex was found. Once one is installed, run android-control setup --reconfigure and pick MCP registration; for other MCP clients the server command is:\n  {}",
                server.join(" ")
            )
        );
    }
    Ok(())
}

/// Whether the client already has our server ([`MCP_SERVER`]): read from its config file, since asking the CLI also
/// connects to every server and takes seconds
fn registered(backend: crate::agent::Backend) -> bool {
    let home = envfile::home();
    match backend {
        crate::agent::Backend::Claude => std::fs::read_to_string(home.join(".claude.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .is_some_and(|v| v["mcpServers"][MCP_SERVER].is_object()),
        crate::agent::Backend::Codex => {
            let dir = std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".codex"));
            std::fs::read_to_string(dir.join("config.toml"))
                .is_ok_and(|t| t.lines().any(|l| l.trim() == format!("[mcp_servers.{MCP_SERVER}]")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With nothing set, Enter on the scrcpy-server menu picks "not now", which writes nothing: a download is only
    /// ever a deliberate choice. A setting already there is kept by default
    #[test]
    fn the_scrcpy_default_never_downloads() {
        for lang in [actl_l10n::Lang::Zh, actl_l10n::Lang::En] {
            actl_l10n::with_lang(lang, || {
                for current in [None, Some(SCRCPY_OFF), Some(SCRCPY_AUTO), Some("/opt/scrcpy-server")] {
                    let menu = scrcpy_menu(current);
                    assert_eq!(menu[0].0, ScrcpyChoice::Later, "{current:?}");
                    assert_eq!(menu.iter().filter(|(c, _)| *c == ScrcpyChoice::Download).count(), 1);
                    let labels: std::collections::HashSet<_> = menu.iter().map(|(_, l)| *l).collect();
                    assert_eq!(labels.len(), menu.len(), "distinct labels");
                }
            });
        }
        actl_l10n::with_lang(actl_l10n::Lang::En, || {
            assert!(scrcpy_menu(None)[0].1.contains("nothing is downloaded"));
            assert!(scrcpy_menu(Some(SCRCPY_AUTO))[0].1.contains("Keep"));
            assert!(scrcpy_menu(None).iter().all(|(_, l)| !l.contains("recommended")));
        });
    }
}
