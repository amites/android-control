//! `android-control doctor`: a layer-by-layer diagnosis (adb, the USB connection, the device, scrcpy-server,
//! instances, extras), with a fix for every failure.

use std::path::PathBuf;
use std::time::Duration;

use actl_device::{ConnState, DeviceError, UsbDevice};

use crate::core::{Daemon, Inner};

/// How long `adb version` may take
const PROBE: Duration = Duration::from_secs(5);
/// How long reading the element tree may take here (it waits for the screen to be still)
const TREE_WAIT: Duration = Duration::from_secs(10);
/// API level of Android 7, the oldest release this was meant for (streamed installs, scrcpy-server's features)
const OLDEST_SDK: u32 = 24;
/// How to install adb, by system
const INSTALL_ADB_MAC: &str = "brew install --cask android-platform-tools";
const INSTALL_ADB_LINUX: &str = "sudo apt install adb";

impl Daemon {
    /// What [`Self::doctor`] checks without the phone, done before it takes the device lock (`adb version` can
    /// take seconds, and the phone would be held meanwhile)
    pub(crate) async fn doctor_host(&self) -> DoctorHost {
        let adb = actl_device::adb_binary();
        let adb_version = match &adb {
            Some(p) => Some(probe_version(p, "version", |l| l.split_whitespace().last().map(str::to_owned)).await),
            None => None,
        };
        DoctorHost {
            adb,
            adb_version,
            server: actl_device::list_devices().await.map_err(|e| e.to_string()),
            usb: actl_device::host_android_usb_present().await,
            removed_env: crate::protocol::env::active_removed(),
        }
    }

    pub(crate) async fn doctor(&self, g: &mut Inner, host: DoctorHost) -> String {
        let mut out: Vec<String> = Vec::new();
        let mut fails = 0;

        out.push("== adb".into());
        match (&host.adb, &host.adb_version) {
            (Some(p), Some(Ok(v))) => out.push(actl_l10n::trf!("✅ adb {v}({})", "✅ adb {v} ({})", p.display())),
            (Some(p), Some(Err(e))) => {
                out.push(actl_l10n::trf!(
                    "⚠️  找到了 adb({}),但 adb version 失败:{e}",
                    "⚠️  adb found ({}), but adb version failed: {e}",
                    p.display()
                ));
            }
            _ => {
                out.push(actl_l10n::trf!(
                    "❌ 没找到 adb\n     → 安装 Android platform-tools({}),或在 ~/.config/android-control/env 里设 ACTL_ADB=adb 的路径",
                    "❌ adb not found\n     → install Android platform-tools ({}), or set ACTL_ADB to adb's path in ~/.config/android-control/env",
                    install_adb()
                ));
                fails += 1;
            }
        }
        match &host.server {
            Ok(list) => out.push(actl_l10n::trf!(
                "✅ adb 服务可用,列出 {} 台设备",
                "✅ The adb server answers, listing {} device(s)",
                list.len()
            )),
            Err(e) => {
                out.push(actl_l10n::trf!(
                    "❌ 连不上 adb 服务:{e}\n     → adb kill-server && adb start-server;端口被占用时设 ANDROID_ADB_SERVER_PORT",
                    "❌ Can't reach the adb server: {e}\n     → adb kill-server && adb start-server; if its port is taken, set ANDROID_ADB_SERVER_PORT"
                ));
                fails += 1;
            }
        }

        out.push(actl_l10n::tr!("== 设备连接", "== Device connection").into());
        // can't tell (not Linux/macOS): nothing said, rather than a false "no device"
        match host.usb {
            Some(true) => out.push(actl_l10n::tr!("✅ USB 上有 Android 设备", "✅ An Android device is on USB").into()),
            Some(false) => {
                out.push(actl_l10n::tr!("❌ USB 上没有 Android 设备\n     → 插好数据线(要能传数据,不是只能充电的线),解锁手机;换一根线或一个 USB 口试试", "❌ No Android device on USB\n     → plug in the cable (a data cable, not a charge-only one) and unlock the phone; try another cable or port").into());
                fails += 1;
            }
            None => {}
        }
        let listed: &[UsbDevice] = host.server.as_deref().unwrap_or_default();
        let wanted = g.device.as_ref().map(|d| d.serial.clone()).or_else(|| self.pinned(g));
        let entry = match &wanted {
            Some(w) => listed.iter().find(|d| d.serial.eq_ignore_ascii_case(w)),
            None => listed.first(),
        };
        match entry {
            Some(d) => match conn_line(d) {
                Ok(l) => out.push(l),
                Err(l) => {
                    out.push(l);
                    fails += 1;
                }
            },
            // the selected one isn't connected but others are: adb is fine, nothing to restart
            None if self.pinned(g).is_some() && !listed.is_empty() => {
                let p = self.pinned(g).unwrap_or_default();
                // what select would do (as the device hints say): a named instance doesn't switch, the default
                // one only to a device no other instance has or is registered to
                let sw = self.switchable(None, g.connected.iter().map(|d| d.serial.as_str()));
                let how = match (&self.cfg.instance, &self.cfg.serial) {
                    (Some(_), _) => None,
                    (None, Some(_)) => Some(actl_l10n::tr!(
                        "或改 ~/.config/android-control/env 里的 ANDROID_SERIAL",
                        "or change ANDROID_SERIAL in ~/.config/android-control/env"
                    )),
                    (None, None) if !sw.free(None, g.connected.iter().map(|d| d.serial.as_str())) => None,
                    // beside named instances the default one can't go back to automatic
                    (None, None) if sw.no_auto => Some(actl_l10n::tr!(
                        "或 android-control select 换成接着的另一台",
                        "or switch to another connected device with android-control select"
                    )),
                    (None, None) => Some(actl_l10n::tr!(
                        "或 android-control select 换成接着的另一台(auto 改回自动选)",
                        "or switch to another connected device with android-control select (auto for automatic)"
                    )),
                };
                let how = how.map(|h| actl_l10n::trf!(";{h}", "; {h}")).unwrap_or_default();
                out.push(actl_l10n::trf!(
                    "❌ 选定的设备 {p} 没连接\n     → 接上它{how}",
                    "❌ The selected device {p} is not connected\n     → plug it in{how}"
                ));
                fails += 1;
            }
            None if host.server.is_ok() => {
                out.push(actl_l10n::tr!("❌ adb 没列出任何设备\n     → 在手机上打开 USB 调试:设置 → 关于手机 → 连点「版本号」7 次打开开发者选项,再到 开发者选项 → USB 调试 打开;然后重新插拔数据线", "❌ adb lists no device\n     → turn on USB debugging on the phone: Settings → About phone → tap “Build number” 7 times to enable Developer options, then Developer options → USB debugging; then replug the cable").into());
                fails += 1;
            }
            // the adb server failed above: that is the fix
            None => {}
        }
        out.push(actl_l10n::trf!("   状态:{}", "   State: {}", g.state.describe()));
        if let Some(l) = self.devices_line(g) {
            out.push(format!("   {l}"));
        }

        out.push(actl_l10n::tr!("== 设备", "== Device").into());
        match g.device.clone() {
            None => out.push(
                actl_l10n::tr!(
                    "⚠️  没在控制设备,下面的检查跳过",
                    "⚠️  No device controlled, the checks below are skipped"
                )
                .into(),
            ),
            Some(d) => {
                let i = g.info.clone().unwrap_or_default();
                out.push(actl_l10n::trf!(
                    "✅ {} {} {},Android {}(API {})",
                    "✅ {} {} {}, Android {} (API {})",
                    d.serial,
                    i.manufacturer,
                    i.product_type,
                    i.product_version,
                    i.sdk
                ));
                if i.sdk > 0 && i.sdk < OLDEST_SDK {
                    out.push(
                        actl_l10n::tr!(
                            "⚠️  Android 低于 7  没在这个版本上测试过,有的功能可能不可用",
                            "⚠️  Android below 7  not tested on this version; some features may not work"
                        )
                        .into(),
                    );
                }
                match d.display().await {
                    Ok(disp) => {
                        let pt = disp.points();
                        out.push(actl_l10n::trf!(
                            "✅ 屏幕 {}×{} 像素,{} dpi = {}×{} 点",
                            "✅ Screen {}×{} px at {} dpi = {}×{} points",
                            disp.width,
                            disp.height,
                            disp.density,
                            pt.width,
                            pt.height
                        ));
                    }
                    Err(e) => {
                        out.push(actl_l10n::trf!("❌ 读不到屏幕信息:{e}\n     → 解锁手机后重试;仍不行就重新插拔数据线", "❌ Can't read the display: {e}\n     → unlock the phone and retry; if it persists, replug the cable"));
                        fails += 1;
                    }
                }
                match tokio::time::timeout(TREE_WAIT, d.ui_dump()).await {
                    Ok(Ok(_)) => out.push(actl_l10n::tr!("✅ 能读元素树(uiautomator)", "✅ The element tree can be read (uiautomator)").into()),
                    Ok(Err(DeviceError::Refused(_))) | Err(_) => out.push(actl_l10n::tr!(
                        "⚠️  现在读不到元素树:界面一直在动(视频、动画、游戏),uiautomator 等不到它静止  截图和按坐标操作照常可用;换到静止的界面再试",
                        "⚠️  The element tree can't be read now: the screen keeps moving (video, animation, a game), so uiautomator never sees it still  screenshots and coordinates still work; retry on a still screen"
                    ).into()),
                    Ok(Err(e)) => {
                        out.push(actl_l10n::trf!("❌ 读不了元素树:{e}\n     → 解锁手机;有的手机(如小米)还要在开发者选项里允许「USB 调试(安全设置)」", "❌ Can't read the element tree: {e}\n     → unlock the phone; some phones (Xiaomi and others) also need “USB debugging (Security settings)” allowed in Developer options"));
                        fails += 1;
                    }
                }
                match d.lock_state().await {
                    Ok(l) if !l.awake => out.push(
                        actl_l10n::tr!(
                            "ℹ️  屏幕关着(操作前会先点亮)",
                            "ℹ️  The screen is off (it is woken before acting)"
                        )
                        .into(),
                    ),
                    Ok(l) if l.locked => out.push(
                        match l.secure {
                            Some(true) => {
                                actl_l10n::tr!("ℹ️  锁着,要输 PIN 或密码", "ℹ️  Locked, a PIN or password is needed")
                            }
                            Some(false) => actl_l10n::tr!(
                                "ℹ️  锁屏界面在前(滑一下就能解锁)",
                                "ℹ️  The lock screen is in front (a swipe unlocks it)"
                            ),
                            None => actl_l10n::tr!("ℹ️  锁着", "ℹ️  Locked"),
                        }
                        .into(),
                    ),
                    Ok(_) => out.push(actl_l10n::tr!("✅ 没锁屏", "✅ Unlocked").into()),
                    Err(e) if crate::tools::lock_unreadable(&e) => {
                        self.note_lock_unreadable(g);
                        out.push(lock_unreadable_line().into());
                    }
                    Err(e) => out.push(actl_l10n::trf!("⚠️  读不到锁屏状态:{e}", "⚠️  Can't read the lock state: {e}")),
                }
            }
        }

        out.push("== scrcpy-server".into());
        let setting = crate::config::env(crate::protocol::env::SCRCPY_SERVER);
        let source = actl_device::ServerSource::parse(setting.as_deref());
        let off = source == actl_device::ServerSource::Off;
        if off {
            out.push(actl_l10n::tr!(
                "ℹ️  scrcpy-server 已关闭(ACTL_SCRCPY_SERVER=off)  实时画面、实时手指、中文输入和 App 名字不可用,其他功能照常\n     → 要用就运行 android-control setup --reconfigure,或在 ~/.config/android-control/env 里改成 ACTL_SCRCPY_SERVER=auto",
                "ℹ️  scrcpy-server is turned off (ACTL_SCRCPY_SERVER=off)  the live picture, the live finger, non-ASCII typing and app names are unavailable, everything else works\n     → to use it, run android-control setup --reconfigure, or set ACTL_SCRCPY_SERVER=auto in ~/.config/android-control/env"
            ).into());
        } else if let actl_device::ServerSource::Path(local) = &source {
            let exists = local.is_file();
            let local = local.display();
            if exists {
                out.push(actl_l10n::trf!(
                    "✅ 用本地的 scrcpy-server:{local}",
                    "✅ Using a local scrcpy-server: {local}"
                ));
            } else {
                out.push(actl_l10n::trf!(
                    "❌ ACTL_SCRCPY_SERVER 指向的 {local} 不存在\n     → 改成 scrcpy-server v{} 的路径,或改成 auto 下载固定版本",
                    "❌ {local}, named by ACTL_SCRCPY_SERVER, doesn't exist\n     → point it at scrcpy-server v{}, or set it to auto to download the pinned release",
                    actl_device::SCRCPY_VERSION
                ));
                fails += 1;
            }
        }
        if !off {
            let now = JarNow {
                jar: g.jar.as_ref().map(|j| j.path()),
                wait: &g.jar_wait,
                preparing: g.preparing.is_some(),
                device: g.device.is_some(),
                fetch: source == actl_device::ServerSource::Fetch,
            };
            let (line, failed) = jar_line(&now, &self.cfg.scrcpy_dir());
            out.push(line);
            fails += u32::from(failed);
        }
        if off {
            // nothing to say about sessions: scrcpy-server is declined
        } else if g.session.is_some() {
            out.push(actl_l10n::tr!("✅ scrcpy 会话已打开", "✅ A scrcpy session is open").into());
        } else if let Some(at) = g.session_failed {
            out.push(actl_l10n::trf!(
                "⚠️  上次打开 scrcpy 会话失败({}前)  会过一会儿再试;一直失败的话看 daemon.log,有的系统要在开发者选项里允许「USB 调试(安全设置)」",
                "⚠️  Opening a scrcpy session failed {} ago  it is tried again later; if it keeps failing, see daemon.log; some phones need “USB debugging (Security settings)” allowed in Developer options",
                ago(at.elapsed())
            ));
        } else if g.jar.is_some() {
            out.push(
                actl_l10n::tr!(
                    "ℹ️  现在没有 scrcpy 会话(要用时才打开)",
                    "ℹ️  No scrcpy session now (opened when needed)"
                )
                .into(),
            );
        }

        let (lines, failed) = self.instance_lines();
        out.extend(lines);
        fails += failed;

        out.push(actl_l10n::tr!("== 附加功能", "== Extras").into());
        if self.cfg.notify.any() {
            out.push(actl_l10n::tr!("✅ 通知已配置", "✅ Notifications configured").into());
        } else {
            out.push(actl_l10n::tr!("⚠️  没有配置通知  手机离线、要允许 USB 调试、自动解锁失败时不会提醒你", "⚠️  No notifications configured  you won't be alerted when the phone goes offline, asks to allow USB debugging, or auto-unlock fails").into());
        }
        let unlock = self.unlock_cfg(g.device.as_ref().map(|d| d.serial.as_str()));
        if unlock.disabled_by_failure() {
            out.push(
                actl_l10n::tr!("❌ 自动解锁已停用(之前输错过或输入中途出错)\n     → 核对密码后 android-control unlock-reset", "❌ Auto-unlock is disabled (a wrong passcode or an error while entering it)\n     → check the passcode, then android-control unlock-reset").into(),
            );
            fails += 1;
        } else if unlock.enabled() {
            out.push(
                actl_l10n::tr!(
                    "✅ 自动解锁已启用(这台设备;图案锁不支持)",
                    "✅ Auto-unlock enabled (this device; pattern locks aren't supported)"
                )
                .into(),
            );
        } else if g.device.is_some() {
            out.push(actl_l10n::tr!("⚠️  这台设备没设自动解锁密码  锁屏时需要人工解锁(可选:android-control passcode set)", "⚠️  No auto-unlock passcode for this device  unlock it by hand when locked (optional: android-control passcode set)").into());
        } else {
            out.push(
                actl_l10n::tr!("⚠️  没接设备,看不了自动解锁", "⚠️  No device connected, can't check auto-unlock")
                    .into(),
            );
        }
        if !self.cfg.unlock_disabled().settled() {
            out.push(
                actl_l10n::tr!("⚠️  自动解锁的停用记录没整理好(上次中断或数据目录不可写),所有设备暂时停用;看 daemon.log,修好后重启守护进程", "⚠️  The auto-unlock disabled records aren't in order (cut short last time, or the data directory isn't writable), so every device is disabled for now; see daemon.log and restart the daemon once fixed").into(),
            );
        }
        out.push(picture_line());
        out.extend(format_removed_env_notices(&host.removed_env));
        out.push(String::new());
        out.push(if fails == 0 {
            actl_l10n::tr!("全部正常", "All good").into()
        } else {
            actl_l10n::trf!("{fails} 项需要处理", "{fails} item(s) need attention")
        });
        out.join("\n")
    }
}

/// What is known of the scrcpy-server jar when `doctor` runs (`ACTL_SCRCPY_SERVER` isn't `off`)
struct JarNow<'a> {
    jar: Option<&'a std::path::Path>,
    wait: &'a crate::core::JarWait,
    /// Being looked for (and, with `auto`, downloaded) in the background right now
    preparing: bool,
    /// A phone is controlled: the jar is prepared only once one is
    device: bool,
    /// `ACTL_SCRCPY_SERVER=auto`: downloading is allowed
    fetch: bool,
}

/// The scrcpy-server line of `doctor`, saying what is true now (ready / no phone yet / not allowed yet / being
/// fetched / failed), and whether it is a failure. `dir`: where a fetched jar is kept
fn jar_line(now: &JarNow, dir: &std::path::Path) -> (String, bool) {
    use crate::core::JarWait;
    let missing = actl_l10n::tr!(
        "实时画面、实时手指、中文输入和 App 名字暂时用不了,其他功能照常",
        "the live picture, the live finger, non-ASCII typing and app names are unavailable meanwhile, everything else works"
    );
    let dir = dir.display();
    let line = match (now.jar, now.wait) {
        (Some(p), _) => actl_l10n::trf!(
            "✅ scrcpy-server v{} 就绪({})",
            "✅ scrcpy-server v{} ready ({})",
            actl_device::SCRCPY_VERSION,
            p.display()
        ),
        (None, JarWait::Off) => actl_l10n::tr!("ℹ️  scrcpy-server 已关闭", "ℹ️  scrcpy-server is turned off").into(),
        // not fetched before, and downloading isn't allowed: the user's choice to make
        (None, JarWait::NotAllowed) => actl_l10n::trf!(
            "ℹ️  没有 scrcpy-server,也还没允许下载  实时画面、实时手指、中文输入和 App 名字不可用,其他功能照常\n     → 运行 android-control setup --reconfigure 选择,或设 ACTL_SCRCPY_SERVER=auto 下载 v{}(GitHub 上的官方版本,核对 SHA-256),或设成本地 jar 的路径",
            "ℹ️  No scrcpy-server, and downloading it isn't allowed yet  the live picture, the live finger, non-ASCII typing and app names are unavailable, everything else works\n     → choose in android-control setup --reconfigure, or set ACTL_SCRCPY_SERVER=auto to download v{} (the official release on GitHub, SHA-256 checked), or to the path of a local jar",
            actl_device::SCRCPY_VERSION
        ),
        (None, JarWait::Failed(e)) => {
            return (
                actl_l10n::trf!(
                    "❌ 下载 scrcpy-server 失败:{e}\n     → 检查网络或 HTTPS_PROXY;离线时自己下载 scrcpy-server v{} 放到 {dir},或把 ACTL_SCRCPY_SERVER 设成它的路径",
                    "❌ Downloading scrcpy-server failed: {e}\n     → check the network or HTTPS_PROXY; offline, download scrcpy-server v{} yourself into {dir}, or set ACTL_SCRCPY_SERVER to its path",
                    actl_device::SCRCPY_VERSION,
                ),
                true,
            );
        }
        (None, JarWait::Pending) if now.preparing && now.fetch => actl_l10n::trf!(
            "⏳ 正在准备 scrcpy-server:在 {dir} 里找,没有就下载固定版本 v{}(核对 SHA-256)  {missing}",
            "⏳ scrcpy-server is being prepared: looked for in {dir}, and the pinned v{} downloaded if it isn't there (SHA-256 checked)  {missing}",
            actl_device::SCRCPY_VERSION
        ),
        (None, JarWait::Pending) if now.preparing => actl_l10n::trf!(
            "⏳ 正在 {dir} 里找之前下载过的 scrcpy-server(不会下载)  {missing}",
            "⏳ Looking in {dir} for a scrcpy-server fetched earlier (nothing is downloaded)  {missing}"
        ),
        (None, JarWait::Pending) if !now.device => actl_l10n::trf!(
            "ℹ️  还没接手机:scrcpy-server 等手机连上才准备(放在 {dir}){}",
            "ℹ️  No phone yet: scrcpy-server is prepared once one connects (kept in {dir}){}",
            if now.fetch {
                ""
            } else {
                actl_l10n::tr!(
                    ";还没允许下载,只用之前下载过的",
                    "; downloading isn't allowed, only a jar fetched earlier is used"
                )
            }
        ),
        (None, JarWait::Pending) => actl_l10n::trf!(
            "ℹ️  scrcpy-server 还没开始准备(马上就会,放在 {dir})  {missing}",
            "ℹ️  scrcpy-server hasn't been looked for yet (it will be shortly, kept in {dir})  {missing}"
        ),
    };
    (line, false)
}

/// `doctor`'s line for a phone whose lock state can't be read (its `dumpsys` format isn't recognised): a limitation,
/// not something to fix here, so not counted as a failure
fn lock_unreadable_line() -> &'static str {
    actl_l10n::tr!(
        "⚠️  锁屏状态未知(这台手机的 dumpsys 格式不认识)  不会自动解锁;除非元素树明确显示前台 App 且焦点在它自己的输入框,输入文字和回车会被拒绝(以免输进 PIN 框算作输错);读得到元素树却看不出是前台 App 时,点按和滑动也会被拒绝\n     → 锁着时手动解锁;截图、读元素、启动 App 照常可用",
        "⚠️  Lock state unknown (this phone's dumpsys format isn't recognised)  auto-unlock won't run; typing and Enter are refused unless the element tree positively shows the app in front with its own field focused (so nothing lands in a PIN entry as a wrong attempt), and taps and swipes are refused whenever a readable tree doesn't positively show the app\n     → unlock it by hand when locked; screenshots, reading elements and launching apps work as usual"
    )
}

/// The line for the device adb lists: `Ok` when it is usable, `Err` (a failure, with its fix) otherwise
fn conn_line(d: &UsbDevice) -> Result<String, String> {
    let serial = &d.serial;
    let how = if d.usb { "USB" } else { actl_l10n::tr!("网络或模拟器", "network or emulator") };
    match &d.state {
        ConnState::Device => {
            Ok(actl_l10n::trf!("✅ adb 列出 {serial}({how}),已授权", "✅ adb lists {serial} ({how}), authorized"))
        }
        ConnState::Unauthorized => Err(actl_l10n::trf!(
            "❌ {serial} 没授权这台电脑\n     → 解锁手机,在「允许 USB 调试吗?」弹窗里勾选「一律允许这台计算机」并点「允许」;没有弹窗就在开发者选项里点「撤消 USB 调试授权」,再重新插拔数据线",
            "❌ {serial} hasn't authorized this computer\n     → unlock the phone, tick “Always allow from this computer” on the “Allow USB debugging?” prompt and tap “Allow”; with no prompt, tap “Revoke USB debugging authorizations” in Developer options and replug the cable"
        )),
        ConnState::Offline => Err(actl_l10n::trf!(
            "❌ adb 报 {serial} offline\n     → 重新插拔数据线;仍不行就 adb kill-server 后再试",
            "❌ adb says {serial} is offline\n     → replug the cable; if it persists, adb kill-server and retry"
        )),
        ConnState::Other(s) if s.contains("permission") => Err(actl_l10n::trf!(
            "❌ adb 没有权限访问 {serial}({s})\n     → Linux 上要装 udev 规则(sudo apt install android-sdk-platform-tools-common)并把用户加进 plugdev 组,重新插拔",
            "❌ adb has no permission to use {serial} ({s})\n     → on Linux install the udev rules (sudo apt install android-sdk-platform-tools-common) and add your user to the plugdev group, then replug"
        )),
        ConnState::Other(s) => Err(actl_l10n::trf!(
            "❌ adb 报 {serial} 的状态是 {s},现在用不了\n     → 让手机正常开机进系统;授权中(authorizing)的话等几秒",
            "❌ adb reports {serial} as {s}, which can't be used now\n     → boot the phone normally; if it says authorizing, wait a few seconds"
        )),
    }
}

fn install_adb() -> &'static str {
    if cfg!(target_os = "macos") { INSTALL_ADB_MAC } else { INSTALL_ADB_LINUX }
}

/// Runs `bin arg` (killed if it doesn't answer in [`PROBE`]) and picks the version from its first line
async fn probe_version(
    bin: &std::path::Path,
    arg: &str,
    pick: impl Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let run = tokio::process::Command::new(bin).arg(arg).stdin(std::process::Stdio::null()).kill_on_drop(true).output();
    match tokio::time::timeout(PROBE, run).await {
        Ok(Ok(o)) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            let line = text.lines().next().unwrap_or_default();
            Ok(pick(line).unwrap_or_else(|| "?".into()))
        }
        Ok(Ok(o)) => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(actl_l10n::tr!("没有回应", "no answer").into()),
    }
}

impl Daemon {
    /// The instances' part, only when there are named ones: the output of a lone default instance stays short
    fn instance_lines(&self) -> (Vec<String>, u32) {
        let (mut out, mut fails) = (Vec::new(), 0);
        let scan = match crate::instance::scan(&self.cfg.registry_dir()) {
            Ok(s) => s,
            Err(e) => {
                out.push(actl_l10n::tr!("== 实例", "== Instances").into());
                out.push(actl_l10n::trf!(
                    "❌ 读不了实例登记（{}）：{e}",
                    "❌ The instance registry can't be read ({}): {e}",
                    self.cfg.registry_dir().display()
                ));
                return (out, 1);
            }
        };
        if !scan.any() && self.cfg.instance.is_none() {
            return (out, 0);
        }
        out.push(actl_l10n::tr!("== 实例", "== Instances").into());
        let names: Vec<&str> = scan.registered.iter().map(|r| r.name.as_str()).collect();
        out.push(actl_l10n::trf!(
            "✅ 这是实例 {}；登记的命名实例：{}",
            "✅ This is the instance {}; named instances registered: {}",
            self.cfg.instance_name(),
            if names.is_empty() { "-".into() } else { names.join(", ") }
        ));
        let mut seen_serial: Vec<(String, &str)> = Vec::new();
        let mut seen_port: Vec<(u16, &str)> = Vec::new();
        for r in &scan.registered {
            let u = r.managed.serial.to_ascii_uppercase();
            if let Some((_, other)) = seen_serial.iter().find(|(x, _)| *x == u) {
                out.push(actl_l10n::trf!(
                    "❌ 实例 {} 和 {other} 登记了同一台设备 {u}",
                    "❌ The instances {} and {other} have the same device {u}",
                    r.name
                ));
                fails += 1;
            }
            if let Some((_, other)) = seen_port.iter().find(|(p, _)| *p == r.managed.port) {
                out.push(actl_l10n::trf!(
                    "❌ 实例 {} 和 {other} 登记了同一个端口 {}",
                    "❌ The instances {} and {other} have the same port {}",
                    r.name,
                    r.managed.port
                ));
                fails += 1;
            }
            seen_serial.push((u, &r.name));
            seen_port.push((r.managed.port, &r.name));
        }
        if self.cfg.instance.is_none()
            && let Some(u) = &self.cfg.serial
            && let Some(by) = scan.reserved_by(u)
        {
            out.push(actl_l10n::trf!(
                "❌ 共用设置里的 ANDROID_SERIAL={u} 是实例 {by} 的设备\n     → 从 ~/.config/android-control/env 删掉它，用 android-control select 给默认实例选另一台",
                "❌ ANDROID_SERIAL={u} in the shared settings is the instance {by}'s device\n     → remove it from ~/.config/android-control/env and select another device for the default instance with android-control select"
            ));
            fails += 1;
        }
        for p in &scan.pending {
            out.push(actl_l10n::trf!(
                "⚠️  实例 {} 的添加没做完\n     → android-control instance add --resume {} 继续，或 instance remove {} 清掉",
                "⚠️  Adding the instance {} didn't finish\n     → continue with android-control instance add --resume {}, or clear it with instance remove {}",
                p.name, p.name, p.name
            ));
        }
        if !crate::protocol::running_as_root() && std::path::Path::new(crate::protocol::SYSTEM_SOCKET).exists() {
            out.push(
                actl_l10n::tr!(
                    "⚠️  root 的守护进程也在运行：它和本用户的实例会争同一批设备",
                    "⚠️  A daemon of root's is running too: it and this user's instances would compete for the same devices"
                )
                .into(),
            );
        }
        (out, fails)
    }
}

/// [`Daemon::doctor`]'s checks of this machine ([`Daemon::doctor_host`])
pub(crate) struct DoctorHost {
    adb: Option<PathBuf>,
    /// `adb version`, when there is an adb
    adb_version: Option<Result<String, String>>,
    server: Result<Vec<UsbDevice>, String>,
    usb: Option<bool>,
    removed_env: Vec<&'static crate::protocol::env::RemovedVar>,
}

/// Gentle `doctor` warning lines for removed environment variables that are still set to a non-empty value.
fn format_removed_env_notices(removed: &[&crate::protocol::env::RemovedVar]) -> Vec<String> {
    removed
        .iter()
        .map(|v| {
            actl_l10n::trf!(
                "⚠️  已移除的配置项 {}（{}），可从 ~/.config/android-control/env 或环境中移除，移除后重启守护进程生效",
                "⚠️  Removed setting {} ({}); you can remove it from ~/.config/android-control/env or your environment and restart the daemon",
                v.name,
                v.reason()
            )
        })
        .collect()
}

/// The viewer's picture line: the phone's own H.264 video from scrcpy-server, shown as it is
fn picture_line() -> String {
    actl_l10n::tr!(
        "✅ 控制台画面是手机经 scrcpy-server 发来的 H.264 视频,不转码;没有 scrcpy 会话时用截图拼的 MJPEG,流量大一些",
        "✅ The viewer shows the phone's own H.264 video from scrcpy-server, not transcoded; without a scrcpy session it falls back to MJPEG from screenshots, with more traffic"
    )
    .into()
}

/// How long ago, to the minute or hour
fn ago(d: Duration) -> String {
    let m = d.as_secs() / 60;
    if m < 60 { actl_l10n::trf!("{} 分钟", "{} min", m.max(1)) } else { actl_l10n::trf!("{} 小时", "{} h", m / 60) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unreadable lock state is said with what it means for auto-unlock and typing, in both languages
    #[test]
    fn the_unreadable_lock_line_says_what_it_means() {
        actl_l10n::with_lang(actl_l10n::Lang::En, || {
            let l = lock_unreadable_line();
            assert!(l.contains("dumpsys format isn't recognised") && l.contains("auto-unlock won't run"), "{l}");
        });
        actl_l10n::with_lang(actl_l10n::Lang::Zh, || {
            let l = lock_unreadable_line();
            assert!(l.contains("dumpsys 格式不认识") && l.contains("不会自动解锁"), "{l}");
        });
    }

    /// Each state of the jar is said as it is: no "being prepared" without a phone or while nothing runs
    #[test]
    fn the_scrcpy_line_says_what_is_true() {
        use crate::core::JarWait;
        let dir = std::path::Path::new("/data/scrcpy");
        let line = |jar: Option<&std::path::Path>, wait: &JarWait, preparing, device, fetch| {
            jar_line(&JarNow { jar, wait, preparing, device, fetch }, dir)
        };
        for lang in [actl_l10n::Lang::Zh, actl_l10n::Lang::En] {
            actl_l10n::with_lang(lang, || {
                let pending = JarWait::Pending;
                let jar = std::path::Path::new("/data/scrcpy/scrcpy-server-v5.0.1");
                let all = [
                    line(Some(jar), &pending, false, true, false),
                    line(None, &pending, false, false, false),
                    line(None, &pending, false, false, true),
                    line(None, &JarWait::NotAllowed, false, true, false),
                    line(None, &pending, true, true, true),
                    line(None, &pending, true, true, false),
                    line(None, &JarWait::Failed("timed out".into()), false, true, true),
                    line(None, &JarWait::Off, false, true, false),
                    line(None, &pending, false, true, true),
                ];
                let texts: Vec<&str> = all.iter().map(|(t, _)| t.as_str()).collect();
                let unique: std::collections::HashSet<_> = texts.iter().collect();
                assert_eq!(unique.len(), texts.len(), "each case has its own line: {texts:#?}");
                assert_eq!(all.iter().filter(|(_, f)| *f).count(), 1, "only the failed download is a failure");
                assert!(texts[0].starts_with('✅'), "{}", texts[0]);
                assert!(texts[6].contains("timed out"), "{}", texts[6]);
            });
        }
        actl_l10n::with_lang(actl_l10n::Lang::En, || {
            let (none, _) = line(None, &JarWait::Pending, false, false, false);
            assert!(none.contains("No phone yet") && none.contains("isn't allowed"), "{none}");
            assert!(!none.contains("being prepared"), "{none}");
            let (looking, _) = line(None, &JarWait::Pending, true, true, false);
            assert!(looking.contains("nothing is downloaded"), "{looking}");
            let (fetching, _) = line(None, &JarWait::Pending, true, true, true);
            assert!(fetching.contains("downloaded") && fetching.contains("SHA-256"), "{fetching}");
        });
    }

    #[test]
    fn ago_rounds_to_minutes_and_hours() {
        actl_l10n::with_lang(actl_l10n::Lang::Zh, || {
            assert_eq!(ago(Duration::from_secs(5)), "1 分钟");
            assert_eq!(ago(Duration::from_secs(59 * 60)), "59 分钟");
            assert_eq!(ago(Duration::from_secs(25 * 3600)), "25 小时");
        });
    }

    /// The picture line names both the phone's video and the fallback, in both languages
    #[test]
    fn the_picture_line_names_the_video_and_the_fallback() {
        for lang in [actl_l10n::Lang::Zh, actl_l10n::Lang::En] {
            actl_l10n::with_lang(lang, || {
                let line = picture_line();
                assert!(line.contains("H.264") && line.contains("MJPEG"), "{line}");
            });
        }
    }

    /// Every adb state has its line, and only `device` is usable
    #[test]
    fn adb_states_and_their_fixes() {
        let dev = |state: ConnState| UsbDevice {
            serial: "R5CT1234567".into(),
            state,
            transport_id: 1,
            model: String::new(),
            usb: true,
        };
        actl_l10n::with_lang(actl_l10n::Lang::En, || {
            assert!(conn_line(&dev(ConnState::Device)).is_ok());
            let e = conn_line(&dev(ConnState::Unauthorized)).unwrap_err();
            assert!(e.contains("Allow USB debugging?"), "{e}");
            assert!(conn_line(&dev(ConnState::Offline)).unwrap_err().contains("offline"));
            assert!(conn_line(&dev(ConnState::Other("no permissions".into()))).unwrap_err().contains("udev"));
            assert!(conn_line(&dev(ConnState::Other("recovery".into()))).unwrap_err().contains("recovery"));
        });
    }

    #[test]
    fn doctor_warns_about_removed_env_vars_in_both_languages() {
        assert!(format_removed_env_notices(&[]).is_empty());
        // the real list is empty: a sample
        let sample = crate::protocol::env::RemovedVar {
            name: "SAMPLE_REMOVED_SETTING",
            reason_zh: "不再起作用",
            reason_en: "no longer has any effect",
        };
        actl_l10n::with_lang(actl_l10n::Lang::Zh, || {
            let lines = format_removed_env_notices(&[&sample]);
            assert_eq!(lines.len(), 1);
            assert!(
                lines[0].starts_with("⚠️") && lines[0].contains(sample.name) && lines[0].contains(sample.reason_zh)
            );
        });
        actl_l10n::with_lang(actl_l10n::Lang::En, || {
            let lines = format_removed_env_notices(&[&sample]);
            assert_eq!(lines.len(), 1);
            assert!(
                lines[0].starts_with("⚠️") && lines[0].contains(sample.name) && lines[0].contains(sample.reason_en)
            );
        });
    }
}
