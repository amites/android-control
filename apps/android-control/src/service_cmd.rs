//! `android-control service …` subcommand handlers (daemon and viewer background services).

use std::path::Path;

use actl_daemon::config::env as env_nonempty;

use crate::client::snapshot;
use crate::{ServiceAction, ViewerServiceAction, agent, service, viewer};

pub(crate) async fn service_cmd(socket: &Path, data_dir: &Path, action: ServiceAction) -> anyhow::Result<()> {
    let none = || {
        anyhow::anyhow!(
            "{}",
            actl_l10n::tr!(
                "没有装后台服务：android-control service install",
                "No service is set up: android-control service install"
            )
        )
    };
    match action {
        ServiceAction::Install => {
            let s = service::install()?;
            println!("{}", actl_l10n::trf!("已安装并启动：{}", "Installed and started: {}", s.describe()));
        }
        ServiceAction::Uninstall => {
            service::uninstall()?;
        }
        ServiceAction::Start => service::start(&service::find().ok_or_else(none)?)?,
        ServiceAction::Stop => {
            service::stop(&service::find().ok_or_else(none)?)?;
        }
        ServiceAction::Restart => service::restart(&service::find().ok_or_else(none)?)?,
        ServiceAction::Viewer { action } => viewer_service_cmd(action)?,
        ServiceAction::Status => {
            match service::find() {
                Some(s) => println!("{}", actl_l10n::trf!("后台服务  {}", "Service   {}", s.describe())),
                None => println!(
                    "{}",
                    actl_l10n::tr!(
                        "后台服务  没有装（android-control service install）",
                        "Service   not set up (android-control service install)"
                    )
                ),
            }
            match service::viewer_find() {
                Some(s) => println!(
                    "{}",
                    if service::running(&s) {
                        actl_l10n::trf!("控制台    {}，在运行", "Viewer    {}, running", s.describe())
                    } else {
                        actl_l10n::trf!("控制台    {}，没在运行", "Viewer    {}, not running", s.describe())
                    }
                ),
                None => println!(
                    "{}",
                    actl_l10n::tr!(
                        "控制台    没装成服务（android-control service viewer install）",
                        "Viewer    no service (android-control service viewer install)"
                    )
                ),
            }
            // to check against the browser's warning when the page is opened from another machine
            if let Some(fp) = viewer::tls::made_fingerprint(data_dir) {
                println!(
                    "{}",
                    actl_l10n::trf!(
                        "          本机生成的 HTTPS 证书 SHA-256 {fp}",
                        "          HTTPS certificate made here, SHA-256 {fp}"
                    )
                );
            }
            let up = snapshot(socket).await.is_ok();
            println!(
                "{}",
                if up {
                    actl_l10n::tr!("守护进程  在运行", "Daemon    running")
                } else {
                    actl_l10n::tr!("守护进程  没在运行", "Daemon    not running")
                }
            );
        }
    }
    Ok(())
}

fn viewer_service_cmd(action: ViewerServiceAction) -> anyhow::Result<()> {
    let none = || {
        anyhow::anyhow!(
            "{}",
            actl_l10n::tr!(
                "没有装控制台服务：android-control service viewer install",
                "No viewer service is set up: android-control service viewer install"
            )
        )
    };
    match action {
        ViewerServiceAction::Install => {
            let s = service::viewer_install()?;
            let port = env_nonempty(actl_daemon::protocol::env::VIEWER_PORT)
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(crate::DEFAULT_VIEWER_PORT);
            println!("{}", actl_l10n::trf!("已安装并启动：{}", "Installed and started: {}", s.describe()));
            println!("{}", actl_l10n::trf!("控制台：http://127.0.0.1:{port}/", "Viewer: http://127.0.0.1:{port}/"));
            let lan = env_nonempty(actl_daemon::protocol::env::VIEWER_LAN)
                .is_some_and(|v| !matches!(v.as_str(), "0" | "false" | "no" | "off"));
            println!(
                "{}",
                if lan {
                    actl_l10n::tr!(
                        "已对局域网开放（ANDROID_CONTROL_VIEWER_LAN）。登录用的令牌：android-control viewer token。",
                        "Open to the local network (ANDROID_CONTROL_VIEWER_LAN). The login token: android-control viewer token."
                    )
                } else {
                    actl_l10n::tr!(
                        "只在本机。要对局域网开放：设置文件里设 ANDROID_CONTROL_VIEWER_LAN=1，再 android-control service viewer restart。",
                        "Local only. To open it to the local network: ANDROID_CONTROL_VIEWER_LAN=1 in the settings file, then android-control service viewer restart."
                    )
                }
            );
            let found: Vec<&str> = agent::Backend::ALL.iter().filter(|b| b.find().is_some()).map(|b| b.id()).collect();
            if found.is_empty() {
                println!(
                    "{}",
                    actl_l10n::tr!(
                        "这个终端的 PATH 里没有 claude 或 codex，服务里的控制台也用不了 AI 任务；装好后在 PATH 里能找到它们的终端里再装一次。",
                        "Neither claude nor codex is on this shell's PATH, so the service's viewer can't run AI tasks either; install again from a shell where they are."
                    )
                );
            }
        }
        ViewerServiceAction::Uninstall => service::viewer_uninstall()?,
        ViewerServiceAction::Start => service::start(&service::viewer_find().ok_or_else(none)?)?,
        ViewerServiceAction::Stop => service::stop(&service::viewer_find().ok_or_else(none)?)?,
        ViewerServiceAction::Restart => service::restart(&service::viewer_find().ok_or_else(none)?)?,
    }
    Ok(())
}
