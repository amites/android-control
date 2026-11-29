//! Device arrival and departure (`host:track-devices-l`), and a look at the host's USB bus that doesn't need adb.

use tokio::io::AsyncReadExt;

use crate::{DeviceError, QUERY, Result, UsbDevice, limit};

/// Follows `host:track-devices-l`: calls `on_connected` once the stream is up, then `on_change` with the full list
/// every time adb reports a change (the first report, right away, is the current list), until the stream ends or
/// errors. Starts the adb server if it isn't running
pub async fn watch_devices(on_connected: impl FnOnce(), mut on_change: impl FnMut(Vec<UsbDevice>)) -> Result<()> {
    let mut s = limit(actl_l10n::text!("连接 adb 服务", "connect to the adb server"), QUERY, async {
        let s = crate::adb::open_host("host:track-devices-l").await?;
        s.set_nodelay(true)?;
        Ok(s)
    })
    .await?;
    on_connected();
    loop {
        let mut len = [0u8; 4];
        match s.read_exact(&mut len).await {
            Ok(_) => {}
            // the server went away (adb kill-server, update): the caller reconnects
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        let len = std::str::from_utf8(&len).ok().and_then(|l| usize::from_str_radix(l, 16).ok()).ok_or_else(|| {
            DeviceError::Adb(format!("track-devices: bad length {:?}", String::from_utf8_lossy(&len)))
        })?;
        let mut buf = vec![0u8; len];
        s.read_exact(&mut buf).await?;
        on_change(crate::adb::parse_devices(&String::from_utf8_lossy(&buf)));
    }
}

// ---- the host's USB bus ----

/// USB interface class, subclass and protocol of adb (`ADB_CLASS`, `ADB_SUBCLASS`, `ADB_PROTOCOL` in adb)
const ADB_CLASS: u32 = 0xff;
const ADB_SUBCLASS: u32 = 0x42;

/// Vendor ids that (nearly) only make phones and tablets, for a phone plugged in without USB debugging (it then has
/// no adb interface). Samsung also makes SSDs: a Samsung drive counts as a phone here, which only softens a hint
const ANDROID_VENDORS: [u32; 12] = [
    0x18d1, // Google
    0x04e8, // Samsung
    0x2717, // Xiaomi
    0x2a70, // OnePlus
    0x12d1, // Huawei
    0x22b8, // Motorola
    0x0fce, // Sony
    0x22d9, // OPPO / realme
    0x2d95, // vivo
    0x19d2, // ZTE
    0x0bb4, // HTC
    0x1004, // LG
];

/// Number after `"key" = ` in `ioreg -l` output lines (`"bInterfaceClass" = 255`)
fn ioreg_number(line: &str, key: &str) -> Option<u32> {
    let rest = line.trim().trim_start_matches(['|', ' ']).strip_prefix(&format!("\"{key}\" = "))?;
    rest.trim().parse().ok()
}

/// Whether `ioreg -r -c IOUSBHostInterface -l` lists an adb interface: class 255 and subclass 66 in the same block
/// (each interface's properties are between `{` and `}`)
pub(crate) fn ioreg_has_adb_interface(out: &str) -> bool {
    let (mut class, mut subclass) = (None, None);
    for line in out.lines() {
        if line.contains("+-o ") {
            class = None;
            subclass = None;
        }
        if let Some(c) = ioreg_number(line, "bInterfaceClass") {
            class = Some(c);
        }
        if let Some(s) = ioreg_number(line, "bInterfaceSubClass") {
            subclass = Some(s);
        }
        if class == Some(ADB_CLASS) && subclass == Some(ADB_SUBCLASS) {
            return true;
        }
    }
    false
}

/// Whether `ioreg -p IOUSB -l` lists a device of a phone vendor
pub(crate) fn ioreg_has_android_vendor(out: &str) -> bool {
    out.lines().filter_map(|l| ioreg_number(l, "idVendor")).any(|v| ANDROID_VENDORS.contains(&v))
}

/// Linux: interface directories (`1-1:1.0`) with `bInterfaceClass` `ff` and `bInterfaceSubClass` `42`, or device
/// directories with a phone vendor's `idVendor`
fn sysfs_android_present(root: &std::path::Path) -> Option<bool> {
    let read =
        |p: std::path::PathBuf| std::fs::read_to_string(p).ok().and_then(|s| u32::from_str_radix(s.trim(), 16).ok());
    let mut any = false;
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        any = true;
        let dir = entry.path();
        if read(dir.join("bInterfaceClass")) == Some(ADB_CLASS)
            && read(dir.join("bInterfaceSubClass")) == Some(ADB_SUBCLASS)
        {
            return Some(true);
        }
        if read(dir.join("idVendor")).is_some_and(|v| ANDROID_VENDORS.contains(&v)) {
            return Some(true);
        }
    }
    any.then_some(false)
}

async fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = tokio::time::timeout(
        QUERY,
        tokio::process::Command::new(cmd).args(args).stdin(std::process::Stdio::null()).kill_on_drop(true).output(),
    )
    .await
    .ok()?
    .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

pub(crate) async fn host_android_usb_present() -> Option<bool> {
    if cfg!(target_os = "macos") {
        let interfaces = run("ioreg", &["-r", "-c", "IOUSBHostInterface", "-l", "-w", "0"]).await;
        if interfaces.as_deref().is_some_and(ioreg_has_adb_interface) {
            return Some(true);
        }
        let devices = run("ioreg", &["-p", "IOUSB", "-l", "-w", "0"]).await?;
        Some(ioreg_has_android_vendor(&devices))
    } else if cfg!(target_os = "linux") {
        tokio::task::spawn_blocking(|| sysfs_android_present(std::path::Path::new("/sys/bus/usb/devices")))
            .await
            .ok()
            .flatten()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ConnState;
    use crate::adb::fake::{self, Reply};
    use crate::adb::with_server;

    #[tokio::test]
    async fn track_devices_reports_every_change_then_ends() {
        let f = fake::start(|req| {
            assert_eq!(req, "host:track-devices-l");
            Reply::Messages(vec![
                String::new(),
                "R58M12345              unauthorized usb:1-1 transport_id:4\n".into(),
                "R58M12345              device usb:1-1 product:r9q model:SM_G990B device:r9q transport_id:4\n".into(),
                String::new(),
            ])
        })
        .await;
        let mut connected = false;
        let mut seen = Vec::new();
        with_server(f.addr, watch_devices(|| connected = true, |d| seen.push(d))).await.unwrap();
        assert!(connected);
        assert_eq!(seen.len(), 4);
        assert!(seen[0].is_empty() && seen[3].is_empty());
        assert_eq!(seen[1][0].state, ConnState::Unauthorized);
        assert_eq!((seen[2][0].state.clone(), seen[2][0].model.as_str()), (ConnState::Device, "SM_G990B"));
    }

    #[tokio::test]
    async fn a_refused_track_is_an_error_before_on_connected() {
        let f = fake::start(|_| Reply::Fail("unknown host service".into())).await;
        let mut connected = false;
        let r = with_server(f.addr, watch_devices(|| connected = true, |_| {})).await;
        assert!(r.is_err() && !connected);
    }

    #[test]
    fn ioreg_interfaces_and_vendors() {
        let adb = r#"+-o IOUSBHostInterface@0  <class IOUSBHostInterface, id 0x100000a1b>
    {
      "bInterfaceProtocol" = 1
      "bInterfaceClass" = 255
      "bInterfaceSubClass" = 66
      "USB Interface Name" = "ADB Interface"
    }
"#;
        assert!(ioreg_has_adb_interface(adb));
        let mtp = r#"+-o IOUSBHostInterface@0  <class IOUSBHostInterface>
    {
      "bInterfaceClass" = 255
      "bInterfaceSubClass" = 255
    }
+-o IOUSBHostInterface@1  <class IOUSBHostInterface>
    {
      "bInterfaceSubClass" = 66
      "bInterfaceClass" = 6
    }
"#;
        assert!(!ioreg_has_adb_interface(mtp));
        let devices = r#"  | +-o Pixel 8@01100000  <class IOUSBHostDevice>
  |     {
  |       "idProduct" = 20193
  |       "idVendor" = 6353
  |     }
"#;
        assert!(ioreg_has_android_vendor(devices));
        assert!(!ioreg_has_android_vendor("  |       \"idVendor\" = 1452\n"));
    }

    #[test]
    fn sysfs_adb_interface() {
        let root = std::env::temp_dir().join(format!("actl-usb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let iface = root.join("1-1:1.0");
        std::fs::create_dir_all(&iface).unwrap();
        std::fs::write(iface.join("bInterfaceClass"), "ff\n").unwrap();
        std::fs::write(iface.join("bInterfaceSubClass"), "08\n").unwrap();
        assert_eq!(sysfs_android_present(&root), Some(false));
        std::fs::write(iface.join("bInterfaceSubClass"), "42\n").unwrap();
        assert_eq!(sysfs_android_present(&root), Some(true));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(sysfs_android_present(&root), None);
    }
}
