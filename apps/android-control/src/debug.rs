//! `android-control debug …`: real-device diagnostics (compiled only with `--features debug-cmds`). They call the
//! device layer straight through adb, not through the daemon. `scrcpy` starts scrcpy-server on the phone, which the
//! daemon's own session would compete with: stop the daemon first.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use actl_device::{Device, ScrcpyOptions};
use clap::{Args, Subcommand};

#[derive(Args)]
pub struct DebugArgs {
    #[command(subcommand)]
    check: Check,
}

#[derive(Subcommand)]
enum Check {
    /// What adb and getprop say: the device list, name, model, Android version, display, lock state, the app in front
    Info,
    /// The window hierarchy as uiautomator's XML (`uiautomator dump`): prints how long it took and its size, and
    /// saves it to `out` (it contains the screen's text: delete it afterwards)
    UiDump {
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// A full-resolution PNG of the screen (`screencap -p`)
    Screenshot { out: PathBuf },
    /// Runs a command on the phone with `sh -c` and prints its output and exit code
    Shell {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
        /// Time limit in seconds
        #[arg(long, default_value_t = 15)]
        timeout: u64,
    },
    /// A tap through `input tap`, in physical pixels (compare screenshots: a call that succeeds needn't have hit)
    Tap { x: f64, y: f64 },
    /// Types printable ASCII through `input text` (tap a text field on the phone first)
    Type { text: String },
    /// Smoke test of a scrcpy-server session: gets the jar (`--jar`, `ACTL_SCRCPY_SERVER`, or the pinned release in
    /// the data directory), pushes it, starts it and connects its sockets, keeps the session open `seconds`, then
    /// closes it
    Scrcpy {
        #[arg(long)]
        jar: Option<PathBuf>,
        #[arg(long, default_value_t = 5)]
        seconds: u64,
    },
}

fn elapsed(t0: Instant) -> String {
    format!("{} ms", t0.elapsed().as_millis())
}

/// The jar for `debug scrcpy`: the one given, else what the daemon would use (`ACTL_SCRCPY_SERVER`: downloaded only
/// with `auto`)
async fn scrcpy_jar(data_dir: &Path, given: Option<PathBuf>) -> anyhow::Result<actl_device::JarFile> {
    use actl_device::{JarFile, ServerJar, ServerSource};
    if let Some(j) = given {
        anyhow::ensure!(j.is_file(), "{}: not a file", j.display());
        return Ok(JarFile::unverified(j));
    }
    let source = ServerSource::parse(actl_daemon::config::env(actl_daemon::protocol::env::SCRCPY_SERVER).as_deref());
    let dir = actl_daemon::Config::from_env(data_dir).scrcpy_dir();
    match actl_device::ensure_scrcpy_server(&dir, &source).await? {
        ServerJar::Ready(j) => {
            anyhow::ensure!(j.path().is_file(), "{}: not a file", j.path().display());
            Ok(j)
        }
        ServerJar::Off => anyhow::bail!("ACTL_SCRCPY_SERVER=off: pass --jar to test a session anyway"),
        ServerJar::NotAllowed => anyhow::bail!(
            "no scrcpy-server fetched yet, and ACTL_SCRCPY_SERVER isn't `auto`: set it (or pass --jar) to download it"
        ),
    }
}

pub async fn run(serial: Option<&str>, data_dir: &Path, args: DebugArgs) -> anyhow::Result<()> {
    let device = Device::find(serial).await?;
    println!("device {}", device.serial);
    match args.check {
        Check::Info => {
            for d in actl_device::list_devices().await? {
                println!(
                    "adb     {} {:?} usb={} model={} transport={}",
                    d.serial, d.state, d.usb, d.model, d.transport_id
                );
            }
            let info = device.info().await?;
            println!(
                "info    name={} model={} manufacturer={} android={} sdk={}",
                info.name, info.product_type, info.manufacturer, info.product_version, info.sdk
            );
            println!("display {:?}", device.display().await?);
            println!("lock    {:?}", device.lock_state().await?);
            println!("front   {:?}", device.foreground().await?);
        }
        Check::UiDump { out } => {
            let t0 = Instant::now();
            let xml = device.ui_dump().await?;
            println!("ui dump {} bytes, {} nodes, {}", xml.len(), xml.matches("<node").count(), elapsed(t0));
            match out {
                Some(out) => {
                    std::fs::write(&out, &xml)?;
                    println!("saved {}", out.display());
                }
                None => println!("{xml}"),
            }
        }
        Check::Screenshot { out } => {
            let t0 = Instant::now();
            let png = device.screenshot_png().await?;
            std::fs::write(&out, &png)?;
            println!("screenshot {} bytes, {} -> {}", png.len(), elapsed(t0), out.display());
        }
        Check::Shell { command, timeout } => {
            let t0 = Instant::now();
            let (code, output) = device.shell_status(&command.join(" "), Duration::from_secs(timeout)).await?;
            print!("{output}");
            println!("exit {code}, {}", elapsed(t0));
            anyhow::ensure!(code == 0, "exit code {code}");
        }
        Check::Tap { x, y } => {
            let t0 = Instant::now();
            device.tap(x, y).await?;
            println!("tap ({x}, {y}) {}", elapsed(t0));
        }
        Check::Type { text } => {
            let t0 = Instant::now();
            device.type_ascii(&text).await?;
            println!("typed {} characters, {}", text.chars().count(), elapsed(t0));
        }
        Check::Scrcpy { jar, seconds } => {
            let jar = scrcpy_jar(data_dir, jar).await?;
            println!("jar     {} (scrcpy {})", jar.path().display(), actl_device::SCRCPY_VERSION);
            let t0 = Instant::now();
            let session = device.scrcpy(&jar, ScrcpyOptions::default()).await?;
            println!("session open, {}", elapsed(t0));
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            drop(session);
            println!("session closed after {seconds} s");
        }
    }
    Ok(())
}
