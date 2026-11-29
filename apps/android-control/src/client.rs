//! Talking to the daemon from this program: the CLI's commands, the setup guide, the viewer and the updater ask
//! through these, not through the CLI's entry point

use std::path::Path;
use std::time::Duration;

use actl_daemon::config::env as env_nonempty;
use actl_daemon::protocol::{self, Request, Response};
use anyhow::{Context, bail};

/// How long a command waits for the daemon's answer, even while it is busy
const ANSWER_LIMIT: Duration = Duration::from_secs(180);

pub async fn ask(socket: &Path, req: Request) -> anyhow::Result<Response> {
    protocol::call(socket, &req, Some(ANSWER_LIMIT)).await.with_context(|| {
        actl_l10n::trf!("连不上守护进程（{}）：先启动它（android-control service start；没装后台服务的，运行 android-control 按引导装，或在另一个终端运行 android-control daemon）；\
             守护进程以别的用户运行时，用 --socket 或 ACTL_SOCKET 指到它的控制接口", "Can't reach the daemon ({}): start it first (android-control service start; without a background service, run android-control and let the guide set one up, or run android-control daemon in another terminal); if the daemon runs as another user, point --socket or ACTL_SOCKET at its control socket",
            socket.display()
        )
    })
}

pub async fn print_text(socket: &Path, req: Request) -> anyhow::Result<()> {
    match ask(socket, req).await? {
        Response::Text { text, .. } => {
            println!("{text}");
            Ok(())
        }
        Response::Error { message, .. } => bail!("{message}"),
        Response::Image { caption, .. } => {
            println!("{caption}");
            Ok(())
        }
    }
}

pub async fn snapshot(socket: &Path) -> anyhow::Result<actl_daemon::Snapshot> {
    match ask(socket, Request::Daemon).await? {
        Response::Text { text, .. } => Ok(serde_json::from_str(&text)?),
        Response::Error { message, .. } => bail!("{message}"),
        Response::Image { .. } => {
            bail!("{}", actl_l10n::tr!("守护进程返回了意外的响应", "The daemon sent an unexpected response"))
        }
    }
}

/// The data directory this command was started with (`--data-dir`, `ACTL_DATA_DIR`, a named instance's), set once
/// clap has read the command line ([`set_data_dir`])
static DATA_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Records the data directory clap worked out, for whatever works with a device directly ([`devices_dir`])
pub fn set_data_dir(dir: &Path) {
    let _ = DATA_DIR.set(dir.to_owned());
}

/// The device leases' directory, as the daemon of this command's instance and data directory sees it: the one a
/// daemon started with the same `--data-dir` locks
pub fn devices_dir() -> std::path::PathBuf {
    let data = DATA_DIR.get().cloned().unwrap_or_else(|| {
        env_nonempty(actl_daemon::protocol::env::DATA_DIR)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(protocol::default_data_dir)
    });
    actl_daemon::Config::from_env(&data).devices_dir()
}

/// The device a command is for: `ANDROID_SERIAL` > the one the daemon controls (or has selected) > the only one
/// connected. With `query` (a serial or a device name), it is looked up among the connected devices
pub async fn target_device(socket: &Path, query: Option<&str>) -> anyhow::Result<actl_device::DeviceInfo> {
    let snap = snapshot(socket).await.ok();
    let mut infos = snap.as_ref().map(|s| s.devices.clone()).unwrap_or_default();
    if infos.is_empty() {
        let dir = devices_dir();
        for d in actl_device::list_devices().await.unwrap_or_default() {
            // a device another instance controls isn't read: its lease says what it is
            let i = match actl_daemon::lease::holder(&dir, &d.serial) {
                Some(h) => actl_device::DeviceInfo {
                    name: h.name,
                    product_type: h.model,
                    product_version: h.version,
                    ..Default::default()
                },
                None => actl_device::Device::from_usb(&d).info().await.unwrap_or_default(),
            };
            infos.push(actl_device::DeviceInfo { serial: d.serial, ..i });
        }
    }
    let pick = |u: &str| {
        infos
            .iter()
            .find(|d| d.serial.eq_ignore_ascii_case(u))
            .cloned()
            .unwrap_or_else(|| actl_device::DeviceInfo { serial: u.to_owned(), ..Default::default() })
    };
    if let Some(q) = query {
        let i = actl_daemon::devices::resolve_device(&infos, q).map_err(anyhow::Error::msg)?;
        return Ok(infos[i].clone());
    }
    if let Some(u) = env_nonempty(actl_daemon::protocol::env::SERIAL) {
        return Ok(pick(&u));
    }
    if let Some(s) = &snap {
        if let Some(d) = &s.device {
            return Ok(d.clone());
        }
        if let Some(p) = &s.pinned {
            return Ok(pick(p));
        }
    }
    match &infos[..] {
        [one] => Ok(one.clone()),
        [] => bail!(
            "{}",
            actl_l10n::tr!(
                "没接设备：用数据线接好，并在开发者选项里打开 USB 调试",
                "No device connected: plug it in with a data cable and turn on USB debugging in Developer options"
            )
        ),
        _ => bail!(
            "{}",
            actl_l10n::trf!(
                "接着 {} 台设备，不知道是哪台：先用 android-control select 选一台，或加 --device 指定",
                "{} devices connected, not sure which one: choose one with android-control select, or pass --device",
                infos.len()
            )
        ),
    }
}
