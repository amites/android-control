//! The phone's part of the guided setup (USB debugging, the "Allow USB debugging?" authorization, waiting for the
//! daemon to have the phone ready), the auto-unlock PIN or password (`passcode set|clear`), and the terminal input
//! helpers the guide shares.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use actl_daemon::machine::DeviceState;
use actl_daemon::protocol::{Request, Response, SetupStepKind};
use anyhow::bail;

use crate::Cli;
use crate::PasscodeAction;
use crate::client::{ask, devices_dir, snapshot, target_device};

/// What [`SetupStepKind::Authorize`] answers once the computer is allowed to debug the phone
const AUTHORIZED: &str = "authorized";
/// What it answers while the phone still shows its prompt
const PENDING: &str = "pending";
/// How long the guide waits for the phone to show up in adb
const CONNECT_WAIT: Duration = Duration::from_secs(600);
/// How long it waits for "Allow USB debugging?" to be accepted
const AUTHORIZE_WAIT: Duration = Duration::from_secs(300);
/// How long it waits for the daemon to have the phone ready
const READY_WAIT: Duration = Duration::from_secs(120);
/// The shortest PIN or password Android accepts
const MIN_SECRET: usize = 4;
/// Longer than any lock screen password Android takes
const MAX_SECRET: usize = 64;
/// The longest line the terminal readers take
const MAX_LINE: usize = 4096;

/// Checks every `every` until `check` returns true or `timeout` passes
pub(crate) async fn wait_until<F, Fut>(timeout: Duration, every: Duration, mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if check().await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(every).await;
    }
}

/// How to get adb onto this machine, for when there is none
fn install_adb_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        actl_l10n::tr!(
            "装上 Android 平台工具：brew install --cask android-platform-tools；或用 ACTL_ADB 指向已有的 adb",
            "Install the Android platform tools: brew install --cask android-platform-tools; or point ACTL_ADB at an adb you have"
        )
    } else {
        actl_l10n::tr!(
            "装上 adb：sudo apt install adb（或发行版的 android-tools 包）；或用 ACTL_ADB 指向已有的 adb",
            "Install adb: sudo apt install adb (or your distribution's android-tools package); or point ACTL_ADB at an adb you have"
        )
    }
}

/// How to turn on USB debugging, shown before waiting for the phone
fn usb_debugging_steps() -> &'static str {
    actl_l10n::tr!(
        "  在手机上打开 USB 调试：\n\
         \x20 1. 设置 → 关于手机，连续点「版本号」7 次，直到提示「您已处于开发者模式」（可能要输锁屏密码）\n\
         \x20 2. 设置 → 系统 → 开发者选项（有的手机在「更多设置」里），打开「USB 调试」\n\
         \x20 3. 用数据线把手机接到这台电脑（选「仅充电」以外的模式也可以）",
        "  Turn on USB debugging on the phone:\n\
         \x20 1. Settings → About phone: tap “Build number” 7 times until it says you are now a developer (it may ask for the lock screen PIN)\n\
         \x20 2. Settings → System → Developer options (on some phones under “Additional settings”): turn on “USB debugging”\n\
         \x20 3. Connect the phone to this computer with a data cable"
    )
}

/// The phone's part of the guide: USB debugging, the authorization prompt, and the daemon getting the phone ready.
/// Needs the daemon running ([`crate::guide`] starts it first)
pub(crate) async fn device_setup(cli: &Cli) -> anyhow::Result<()> {
    let socket = &cli.socket;

    println!("{}", actl_l10n::tr!("[1/3] 连接手机", "[1/3] Connecting the phone"));
    let listed = match actl_device::list_devices().await {
        Ok(d) => d,
        Err(actl_device::DeviceError::AdbUnavailable(e)) => {
            bail!("{}\n{}", actl_l10n::trf!("连不上 adb：{e}", "Can't reach adb: {e}"), install_adb_hint())
        }
        Err(e) => return Err(e.into()),
    };
    if listed.is_empty() {
        println!("{}", usb_debugging_steps());
        println!("{}", actl_l10n::tr!("  等待手机出现在 adb 里…", "  Waiting for the phone to show up in adb…"));
        let found = wait_until(CONNECT_WAIT, Duration::from_secs(3), || async {
            actl_device::list_devices().await.map(|d| !d.is_empty()).unwrap_or(false)
        })
        .await;
        if !found {
            bail!(
                "{}",
                actl_l10n::tr!(
                    "10 分钟内 adb 没看到手机：确认开发者选项里的「USB 调试」开着、数据线能传数据（换根线或换个口试试），再运行 android-control setup",
                    "adb didn't see the phone within 10 minutes: check that “USB debugging” is on in Developer options and that the cable carries data (try another cable or port), then run android-control setup again"
                )
            );
        }
    }
    // the same phone the daemon controls: it is the one that does the authorization step and gets it ready
    let target = target_device(socket, None).await?;
    let serial = target.serial.clone();
    println!("{}", actl_l10n::trf!("  手机 {}", "  Phone {}", actl_daemon::core::device_label(&target)));

    println!("{}", actl_l10n::tr!("[2/3] 允许 USB 调试", "[2/3] Allowing USB debugging"));
    if setup_step(socket, &serial, SetupStepKind::Authorize).await.is_ok_and(|a| a == AUTHORIZED) {
        println!("{}", actl_l10n::tr!("  已允许", "  Already allowed"));
    } else {
        println!(
            "{}",
            actl_l10n::tr!(
                "  手机上会弹出「允许 USB 调试吗?」：解锁手机，勾选「一律允许使用这台计算机进行调试」，点「允许」。\n\
                 \x20 没看到弹窗的话，重新插拔数据线；还不行就在开发者选项里点「撤消 USB 调试授权」，再插一次。",
                "  The phone shows “Allow USB debugging?”: unlock it, tick “Always allow from this computer” and tap “Allow”.\n\
                 \x20 No prompt? Replug the cable; if it still doesn't come, tap “Revoke USB debugging authorizations” in Developer options and plug it in again."
            )
        );
        let ok = wait_until(AUTHORIZE_WAIT, Duration::from_secs(2), || async {
            match setup_step(socket, &serial, SetupStepKind::Authorize).await {
                Ok(a) => a == AUTHORIZED,
                Err(e) => {
                    eprintln!("  {e}");
                    false
                }
            }
        })
        .await;
        if !ok {
            bail!(
                "{}",
                actl_l10n::tr!(
                    "5 分钟内手机上没有允许 USB 调试",
                    "USB debugging wasn't allowed on the phone within 5 minutes"
                )
            );
        }
        println!("{}", actl_l10n::tr!("  已允许", "  Allowed"));
    }

    println!(
        "{}",
        actl_l10n::tr!("[3/3] 等待守护进程准备好手机", "[3/3] Waiting for the daemon to get the phone ready")
    );
    let ready = wait_until(READY_WAIT, Duration::from_secs(2), || async {
        snapshot(socket)
            .await
            .is_ok_and(|s| s.state == DeviceState::Ready && s.device.as_ref().is_none_or(|d| d.serial == serial))
    })
    .await;
    if ready {
        println!("{}", actl_l10n::tr!("  就绪", "  Ready"));
    } else {
        let now = snapshot(socket).await.map(|s| s.state.describe()).unwrap_or_default();
        println!(
            "{}",
            actl_l10n::trf!(
                "  2 分钟内没准备好（{now}）；运行 android-control doctor 看看卡在哪",
                "  Not ready within 2 minutes ({now}); run android-control doctor to see where it is stuck"
            )
        );
    }
    Ok(())
}

/// A step of the phone's setup, done by the instance that holds the phone: the daemon this command talks to. When no
/// instance holds it (the daemon hasn't taken it yet, or doesn't run), here, under a short lease of this command's
/// own, let go of before anything else is asked of the daemon. Answers as [`SetupStepKind`] says
async fn setup_step(socket: &Path, serial: &str, step: SetupStepKind) -> anyhow::Result<String> {
    use actl_daemon::lease::{Claim, Holder};
    let refused = match ask(socket, Request::SetupStep { serial: serial.to_owned(), step }).await {
        Ok(Response::Text { text, .. }) => return Ok(text),
        Ok(Response::Error { message, .. }) => message,
        Ok(Response::Image { .. }) => {
            bail!("{}", actl_l10n::tr!("守护进程返回了意外的响应", "The daemon sent an unexpected response"))
        }
        Err(e) => e.to_string(),
    };
    let _lease = match actl_daemon::lease::try_claim(&devices_dir(), serial, Holder::probe("setup"))? {
        Claim::Got(l) => l,
        // an instance holds it, and refused: its answer stands
        Claim::Held(_) => bail!("{refused}"),
    };
    let device = actl_device::Device { serial: serial.to_owned() };
    Ok(match step {
        SetupStepKind::Authorize => match device.state().await? {
            actl_device::ConnState::Device => AUTHORIZED.into(),
            actl_device::ConnState::Unauthorized => PENDING.into(),
            actl_device::ConnState::Other(s) if s == "authorizing" => PENDING.into(),
            actl_device::ConnState::Offline => bail!("{}", DeviceState::Offline { adb: "offline".into() }.describe()),
            actl_device::ConnState::Other(s) => bail!("{}", DeviceState::Offline { adb: s }.describe()),
        },
    })
}

pub(crate) fn read_line(prompt: &str) -> anyhow::Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    // Not Stdin's global BufReader: it can read ahead into the next menu's pasted answer, which the raw terminal
    // reader can't see
    use std::io::Read;
    use std::os::fd::AsFd;
    let mut input = std::fs::File::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    let mut bytes = Vec::new();
    let mut byte = [0];
    let mut overflow = false;
    loop {
        match input.read(&mut byte) {
            Ok(0) => break,
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => {
                if bytes.len() < MAX_LINE {
                    bytes.push(byte[0]);
                } else {
                    overflow = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::ensure!(!overflow, "{}", actl_l10n::trf!("输入超过 {MAX_LINE} 字节", "Input exceeds {MAX_LINE} bytes"));
    if byte[0] != b'\n' {
        bail!(
            "{}",
            actl_l10n::tr!(
                "读不到输入（标准输入已关闭）：在终端里运行",
                "Can't read input (stdin is closed): run it in a terminal"
            )
        );
    }
    Ok(String::from_utf8(bytes)?.trim().to_owned())
}

/// Reads a line without echoing it (echo turned off with stty, no extra dependency)
pub(crate) fn read_secret(prompt: &str) -> anyhow::Result<String> {
    let stty = |arg: &str| {
        std::process::Command::new("stty")
            .arg(arg)
            .stdin(
                std::fs::File::open("/dev/tty").map(std::process::Stdio::from).unwrap_or(std::process::Stdio::null()),
            )
            .status()
    };
    let echo_off = stty("-echo").map(|s| s.success()).unwrap_or(false);
    let r = read_line(prompt);
    if echo_off {
        let _ = stty("echo");
        println!();
    }
    r
}

/// Whether `s` can be stored as a lock screen PIN or password: printable ASCII (what `input text` types without
/// scrcpy-server), [`MIN_SECRET`] to [`MAX_SECRET`] characters
fn valid_secret(s: &str) -> bool {
    (MIN_SECRET..=MAX_SECRET).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
}

/// `passcode set|clear`: the PIN or password auto-unlock types, one per device
pub(crate) async fn passcode(data_dir: &Path, socket: &Path, action: PasscodeAction) -> anyhow::Result<()> {
    let cfg = actl_daemon::Config::from_env(data_dir);
    match action {
        PasscodeAction::Clear { all: true, .. } => {
            cfg.clear_all_passcodes()?;
            println!(
                "{}",
                actl_l10n::tr!(
                    "已删除所有设备的锁屏密码，自动解锁关闭。",
                    "Deleted the PINs and passwords of all devices, auto-unlock is off."
                )
            );
        }
        PasscodeAction::Clear { device, .. } => {
            let d = target_device(socket, device.as_deref()).await?;
            cfg.clear_passcode(&d.serial)?;
            println!(
                "{}",
                actl_l10n::trf!(
                    "已删除 {} 的锁屏密码，这台的自动解锁关闭。",
                    "Deleted the PIN or password of {}, auto-unlock is off for it.",
                    actl_daemon::core::device_label(&d)
                )
            );
        }
        PasscodeAction::Set { device } => {
            let d = target_device(socket, device.as_deref()).await?;
            println!("{}", actl_l10n::trf!("设备：{}", "Device: {}", actl_daemon::core::device_label(&d)));
            println!(
                "{}",
                actl_l10n::tr!(
                    "自动解锁：锁屏后，操作前先点亮屏幕、划开锁屏，再输入这个 PIN 码或密码。不支持图案锁。",
                    "Auto-unlock: when the phone is locked, actions first wake it, dismiss the lock screen and enter this PIN or password. Pattern locks aren't supported."
                )
            );
            println!(
                "{}",
                actl_l10n::tr!(
                    "风险：能登录这台机器、或能调用这个 MCP 的人，都能解锁你的手机。",
                    "Risk: anyone who can log in to this machine or call this MCP server can unlock your phone."
                )
            );
            println!(
                "{}",
                actl_l10n::tr!(
                    "保护：只输一次；输完手机仍锁着，就停用这台的自动解锁并推送通知，不会累计输错（android-control unlock-reset 重新启用）。",
                    "Safeguard: it is entered once; if the phone is still locked afterwards, auto-unlock is disabled for this device and a notification is sent, so wrong attempts don't pile up (android-control unlock-reset re-enables it)."
                )
            );
            let p = read_secret(actl_l10n::tr!(
                "锁屏 PIN 码或密码(输入不显示): ",
                "Lock screen PIN or password (hidden): "
            ))?;
            if !valid_secret(&p) {
                bail!(
                    "{}",
                    actl_l10n::trf!(
                        "PIN 码或密码要 {MIN_SECRET} 到 {MAX_SECRET} 个字符，只能是英文字母、数字、符号和空格",
                        "The PIN or password must be {MIN_SECRET} to {MAX_SECRET} characters of ASCII letters, digits, symbols and spaces"
                    )
                );
            }
            cfg.write_passcode(&d.serial, &p)?;
            println!("{}", actl_l10n::tr!("已保存（只用于这台设备）。", "Saved (for this device only)."));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_pin_or_password_is_printable_ascii_of_android_length() {
        for ok in ["1234", "123456", "correct horse", "p@ss-W0rd"] {
            assert!(super::valid_secret(ok), "{ok}");
        }
        for bad in ["", "123", "密码密码", "tab\there", &"x".repeat(65)] {
            assert!(!super::valid_secret(bad), "{bad}");
        }
    }
}
