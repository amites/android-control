//! Several devices connected: listing them, choosing the one to control.
//!
//! One is controlled at a time (one scrcpy session, one device lock). Which one: [`crate::machine::pick_device`]:
//! a selected device is the only one taken; with none selected, the one controlled stays until it disconnects.
//! Switching closes the previous device's session and prepares the new one

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use actl_device::{ConnState, Device, DeviceInfo, UsbDevice};

use crate::core::{Daemon, Elsewhere, Inner, device_label};

/// Finds a device by serial or name and returns its index: the serial first (ignoring case), then the exact name,
/// last the one device whose name contains the text
pub fn resolve_device(devices: &[DeviceInfo], query: &str) -> Result<usize, String> {
    let q = query.trim();
    let listed = || devices.iter().map(device_label).collect::<Vec<_>>().join(actl_l10n::tr!("、", ", "));
    if devices.is_empty() {
        return Err(actl_l10n::tr!("adb 没有列出设备", "No device listed by adb").into());
    }
    if let Some(i) = devices.iter().position(|d| d.serial.eq_ignore_ascii_case(q)) {
        return Ok(i);
    }
    let by_name: Vec<usize> = (0..devices.len()).filter(|&i| devices[i].name == q).collect();
    let hits = if by_name.is_empty() {
        let lq = q.to_lowercase();
        (0..devices.len()).filter(|&i| !lq.is_empty() && devices[i].name.to_lowercase().contains(&lq)).collect()
    } else {
        by_name
    };
    match hits[..] {
        [i] => Ok(i),
        [] => Err(actl_l10n::trf!("没有接着「{q}」,接着的有 {}", "“{q}” is not connected; connected are {}", listed())),
        _ => Err(actl_l10n::trf!(
            "「{q}」对上了不止一台:{};用 serial 指定",
            "“{q}” matches more than one device: {}; use the serial",
            hits.iter().map(|&i| device_label(&devices[i])).collect::<Vec<_>>().join(actl_l10n::tr!("、", ", "))
        )),
    }
}

const METADATA_RETRY: Duration = Duration::from_secs(60);
/// Other devices' details are read in the background, this many at a time, each within [`PROBE_BUDGET`]
/// (docs/dev/multi-instance.md 4.1)
pub(crate) const PROBES_AT_ONCE: usize = 2;
const PROBE_BUDGET: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct CachedInfo {
    pub value: Option<DeviceInfo>,
    retry_at: Option<Instant>,
}

impl CachedInfo {
    /// Whether the details are to be read now: incomplete, and not tried within [`METADATA_RETRY`]. A read due is
    /// counted as tried
    fn due(&mut self, now: Instant) -> bool {
        if self.retry_at.is_some_and(|retry| now < retry) {
            return false;
        }
        if self
            .value
            .as_ref()
            .is_some_and(|i| !i.name.is_empty() && !i.product_type.is_empty() && !i.product_version.is_empty())
        {
            return false;
        }
        self.retry_at = Some(now + METADATA_RETRY);
        true
    }

    /// Takes what a read gave, keeping the fields it left empty from before
    fn take(&mut self, mut info: DeviceInfo) {
        if let Some(cached) = &self.value {
            for (field, previous) in [
                (&mut info.product_type, &cached.product_type),
                (&mut info.name, &cached.name),
                (&mut info.product_version, &cached.product_version),
                (&mut info.manufacturer, &cached.manufacturer),
            ] {
                if field.is_empty() {
                    field.clone_from(previous);
                }
            }
            if info.sdk == 0 {
                info.sdk = cached.sdk;
            }
        }
        self.value = Some(info);
    }

    /// A device adb can't talk to yet (unauthorized, offline…) has no readable details: only its serial and the
    /// model adb gave, if any. Not counted as a read, so its details are read as soon as it is usable
    fn unreadable(&mut self, d: &UsbDevice) {
        if self.value.is_none() {
            self.value =
                Some(DeviceInfo { serial: d.serial.clone(), product_type: d.model.clone(), ..Default::default() });
        }
    }
}

#[cfg(test)]
impl CachedInfo {
    /// [`Self::due`], then the read's details [`taken`](Self::take)
    async fn refresh(&mut self, now: Instant, probe: impl Future<Output = Option<DeviceInfo>>) {
        if self.due(now)
            && let Some(info) = probe.await
        {
            self.take(info);
        }
    }
}

/// Details read in the background, by serial and the adb transport they were read over ([`Daemon::probed`])
pub(crate) type Probed = std::sync::Arc<std::sync::Mutex<HashMap<(String, u64), DeviceInfo>>>;

/// Reads a device other than the one controlled, for display (#243)
struct Aside {
    slot: Probed,
    probes: std::sync::Arc<tokio::sync::Semaphore>,
    dir: std::path::PathBuf,
    me: String,
}

impl Aside {
    /// Under a probe's lease, within [`PROBE_BUDGET`]; a device another instance controls is described by its
    /// lease's hint instead
    async fn read(self, d: UsbDevice) {
        let Ok(_permit) = self.probes.acquire_owned().await else { return };
        use crate::lease::{Claim, Holder};
        let info = match crate::lease::try_claim(&self.dir, &d.serial, Holder::probe(&self.me)) {
            Ok(Claim::Got(_probe)) => {
                tokio::time::timeout(PROBE_BUDGET, Device::from_usb(&d).info()).await.ok().and_then(Result::ok)
            }
            Ok(Claim::Held(Some(h))) if h.instance_name().is_some() => Some(DeviceInfo {
                serial: d.serial.clone(),
                name: h.name,
                product_type: h.model,
                product_version: h.version,
                ..Default::default()
            }),
            _ => None,
        };
        if let Some(info) = info {
            self.slot.lock().unwrap_or_else(|p| p.into_inner()).insert((d.serial, d.transport_id), info);
        }
    }
}

impl Daemon {
    /// Reads the details of the devices adb lists, for those it can talk to (`device`); the others keep their serial
    /// and model only ([`CachedInfo::unreadable`]). The device whose lease this instance holds is read here, under the device lock: its details are used at once
    /// (`online`). The others are read in the background and taken at the next round, each under a short lease of
    /// its own (`Aside`), so a device another instance controls is never read
    pub(crate) async fn note_connected(&self, g: &mut Inner, devices: Vec<UsbDevice>) {
        g.infos.retain(|serial, _| devices.iter().any(|d| d.serial == *serial));
        let probed = std::mem::take(&mut *self.probed.lock().unwrap_or_else(|p| p.into_inner()));
        let now = Instant::now();
        let mine = g.lease.as_ref().map(|l| l.serial().to_owned());
        let mut here = Vec::new();
        for d in &devices {
            // a replug (another transport) or a change of state (authorized at last): read again
            if !g.connected.contains(d) {
                g.infos.remove(&d.serial);
            }
            let cached = g.infos.entry(d.serial.clone()).or_default();
            if d.state != ConnState::Device {
                cached.unreadable(d);
                continue;
            }
            // read over this very transport: one from before a replug may be out of date
            if let Some(info) = probed.get(&(d.serial.clone(), d.transport_id)) {
                cached.take(info.clone());
            }
            if !cached.due(now) {
                continue;
            }
            if mine.as_deref().is_some_and(|m| m.eq_ignore_ascii_case(&d.serial)) {
                here.push(d.clone());
            } else {
                let aside = Aside {
                    slot: self.probed.clone(),
                    probes: self.probes.clone(),
                    dir: self.cfg.devices_dir(),
                    me: self.cfg.instance_name().to_owned(),
                };
                tokio::task::spawn_local(aside.read(d.clone()));
            }
        }
        // the ones read here, at once rather than one after another
        let mut reads = tokio::task::JoinSet::new();
        for d in here {
            reads.spawn_local(async move { (d.serial.clone(), Device::from_usb(&d).info().await.ok()) });
        }
        while let Some(done) = reads.join_next().await {
            if let Ok((serial, Some(info))) = done
                && let Some(cached) = g.infos.get_mut(&serial)
            {
                cached.take(info);
            }
        }
        g.connected = devices;
    }

    /// The details of the device whose lease was just taken, read now when there are none yet: `online` needs them
    /// at once. Read whatever the retry delay says: reading the device aside (before its lease was taken) may have
    /// spent it without getting there. Not for a device adb can't talk to yet
    pub(crate) async fn read_leased(&self, g: &mut Inner, d: &UsbDevice) {
        let cached = g.infos.entry(d.serial.clone()).or_default();
        if d.state != ConnState::Device {
            cached.unreadable(d);
            return;
        }
        if cached.value.as_ref().is_some_and(|i| !i.product_version.is_empty()) {
            return;
        }
        if let Ok(info) = Device::from_usb(d).info().await
            && let Some(cached) = g.infos.get_mut(&d.serial)
        {
            cached.take(info);
        }
    }

    /// The instance controlling `serial`, when it isn't this one (its lease's hint)
    pub(crate) fn controlled_elsewhere(&self, g: &Inner, serial: &str) -> Option<String> {
        if g.lease.as_ref().is_some_and(|l| l.is_for(serial)) {
            return None;
        }
        crate::lease::holder(&self.cfg.devices_dir(), serial).and_then(|h| h.instance_name().map(str::to_owned))
    }

    /// What `select` refuses here, read now, every time (another instance may be under way): which of `serials`
    /// (beside the one controlled, `current`) another instance controls or, for the default instance, a named one is
    /// registered to (`may_take` in `switch.rs`); and whether `select auto` is ([`Self::restricted`]).
    /// The device hints go by it, so they offer no switch `select` refuses. A registry that can't be read: no device
    /// counted as registered (whose it is isn't known), but the default instance switches to none (`select` refuses
    /// every one, saying why), nor goes back to automatic
    pub(crate) fn switchable<'a>(
        &self,
        current: Option<&str>,
        serials: impl IntoIterator<Item = &'a str>,
    ) -> Switchable {
        let scan = self.cfg.instance.is_none().then(|| crate::instance::scan(&self.cfg.registry_dir()).ok());
        let no_auto = match &scan {
            Some(Some(s)) => s.any(),
            // a named instance is pinned; a registry that can't be read counts as having some
            _ => true,
        };
        let mut elsewhere = BTreeMap::new();
        for u in serials {
            if current.is_some_and(|c| c.eq_ignore_ascii_case(u)) {
                continue;
            }
            let controlled = crate::lease::holder(&self.cfg.devices_dir(), u)
                .and_then(|h| h.instance_name().map(str::to_owned))
                .filter(|n| n != self.cfg.instance_name())
                .map(Elsewhere::Controlled);
            let registered = || {
                let s = scan.as_ref()?.as_ref()?;
                s.reserved_by(u).map(|n| Elsewhere::Registered(n.to_owned()))
            };
            if let Some(e) = controlled.or_else(registered) {
                elsewhere.insert(u.to_owned(), e);
            }
        }
        // the default instance with a registry that can't be read
        let no_switch = matches!(scan, Some(None));
        Switchable { elsewhere, no_auto, no_switch }
    }

    pub(crate) fn list_devices_text(&self, g: &Inner) -> String {
        let infos = self.connected_infos(g);
        if infos.is_empty() {
            return match self.pinned(g) {
                Some(p) => actl_l10n::trf!("adb 没有列出设备(选定的是 {p})", "No device listed by adb (selected: {p})"),
                None => actl_l10n::tr!("adb 没有列出设备", "No device listed by adb").into(),
            };
        }
        let current = g.device.as_ref().map(|d| d.serial.as_str());
        let sw = self.switchable(current, infos.iter().map(|i| i.serial.as_str()));
        let mode = match (&self.cfg.serial, self.pinned(g)) {
            (Some(u), _) => actl_l10n::trf!("ANDROID_SERIAL 固定为 {u}", "ANDROID_SERIAL pins {u}"),
            (None, Some(p)) => actl_l10n::trf!("选定了 {p}", "{p} selected"),
            // beside named instances the default one doesn't choose by itself: one has to be selected
            (None, None) if sw.no_auto => actl_l10n::tr!(
                "没选定(有命名实例时默认实例不自动选)",
                "none selected (beside named instances the default instance doesn't choose one by itself)"
            )
            .into(),
            (None, None) => actl_l10n::tr!(
                "自动选(正在控制的那台断开才换)",
                "automatic (switches only when the controlled one disconnects)"
            )
            .into(),
        };
        let mut lines = vec![actl_l10n::trf!("接着 {} 台,{mode}:", "{} connected, {mode}:", infos.len())];
        for i in &infos {
            let mark = if Some(i.serial.as_str()) == current {
                actl_l10n::tr!("→ 正在控制 ", "→ controlled ")
            } else {
                "  "
            };
            let pin = if self.cfg.passcode_file_for(&i.serial).is_file() {
                actl_l10n::tr!("已设", "set")
            } else {
                actl_l10n::tr!("没设", "not set")
            };
            let by = sw
                .elsewhere
                .get(&i.serial)
                .map(|e| actl_l10n::trf!("（{}）", " ({})", e.describe()))
                .unwrap_or_default();
            lines.push(actl_l10n::trf!(
                "{mark}{} 自动解锁密码{pin}{by}",
                "{mark}{} auto-unlock passcode {pin}{by}",
                device_label(i)
            ));
        }
        if sw.no_switch && infos.len() > 1 {
            lines.push(
                actl_l10n::tr!(
                    "读不了实例登记:现在不能切换设备(android-control select 会说明原因)",
                    "The instance registry can't be read: no device can be switched to now (android-control select says why)"
                )
                .into(),
            );
        }
        // nothing to switch to when every other device is another instance's
        if self.cfg.serial.is_none() && infos.len() > 1 && sw.free(current, infos.iter().map(|i| i.serial.as_str())) {
            lines.push(if sw.no_auto {
                actl_l10n::tr!(
                    "切换:android-control select 或 android_select_device 工具(serial 或设备名)",
                    "Switch: android-control select or the android_select_device tool (serial or device name)"
                )
            } else {
                actl_l10n::tr!(
                    "切换:android-control select 或 android_select_device 工具(serial 或设备名),auto 改回自动选",
                    "Switch: android-control select or the android_select_device tool (serial or device name), auto to go back to automatic"
                )
            }
            .into());
        }
        lines.join("\n")
    }
}

/// What [`Daemon::switchable`] found
pub(crate) struct Switchable {
    /// The devices this instance can't switch to, by serial
    pub elsewhere: BTreeMap<String, Elsewhere>,
    /// `select auto` is refused
    pub no_auto: bool,
    /// `select` refuses every device: the default instance can't read the registry. Not `no_auto`: beside named
    /// instances a device registered to none can still be switched to
    pub no_switch: bool,
}

impl Switchable {
    /// Whether any of `serials` other than `current` can be switched to
    pub fn free<'a>(&self, current: Option<&str>, serials: impl IntoIterator<Item = &'a str>) -> bool {
        !self.no_switch
            && serials
                .into_iter()
                .any(|u| current.is_none_or(|c| !c.eq_ignore_ascii_case(u)) && !self.elsewhere.contains_key(u))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(serial: &str, name: &str) -> DeviceInfo {
        DeviceInfo {
            serial: serial.into(),
            name: name.into(),
            product_type: "Pixel 8".into(),
            product_version: "15".into(),
            manufacturer: "Google".into(),
            sdk: 35,
        }
    }

    #[tokio::test]
    async fn incomplete_metadata_retries_without_polling_the_device_each_tick() {
        let start = Instant::now();
        let mut cached = CachedInfo::default();
        cached.refresh(start, async { None }).await;
        cached
            .refresh(start + Duration::from_secs(10), async { panic!("retried a failed query on the next tick") })
            .await;
        let mut partial = dev("A", "Tablet");
        partial.product_version.clear();
        cached.refresh(start + METADATA_RETRY, async { Some(partial) }).await;
        cached
            .refresh(start + METADATA_RETRY + Duration::from_secs(10), async {
                panic!("retried partial metadata on the next tick")
            })
            .await;
        cached.refresh(start + 2 * METADATA_RETRY, async { Some(dev("A", "")) }).await;
        let info = cached.value.as_ref().unwrap();
        assert_eq!((&*info.name, &*info.product_version), ("Tablet", "15"));
        cached.refresh(start + 3 * METADATA_RETRY, async { panic!("retried complete metadata") }).await;
    }

    /// An unauthorized device keeps its serial and adb's model, and isn't counted as read: once usable it is read
    #[tokio::test]
    async fn an_unauthorized_device_has_only_its_serial_and_model() {
        let d = UsbDevice {
            serial: "R5CT1234567".into(),
            state: ConnState::Unauthorized,
            transport_id: 3,
            model: "SM_S911B".into(),
            usb: true,
        };
        let mut cached = CachedInfo::default();
        cached.unreadable(&d);
        let info = cached.value.clone().unwrap();
        assert_eq!((&*info.serial, &*info.product_type, &*info.name), ("R5CT1234567", "SM_S911B", ""));
        let start = Instant::now();
        cached.refresh(start, async { Some(dev("R5CT1234567", "Galaxy S23")) }).await;
        assert_eq!(cached.value.as_ref().unwrap().name, "Galaxy S23", "read once usable");
    }

    #[test]
    fn passcode_file_is_per_device_and_stays_in_its_dir() {
        let cfg = crate::Config::from_env(std::path::Path::new("/data"));
        assert_eq!(cfg.passcode_file_for("R5CT1234567"), cfg.passcodes_dir().join("R5CT1234567"));
        let odd = cfg.passcode_file_for("../../etc/x");
        assert_eq!(odd.parent(), Some(cfg.passcodes_dir().as_path()));
    }

    #[test]
    fn device_is_found_by_serial_then_name() {
        let ds = [dev("R5CT1234567", "Alex's Phone"), dev("emulator-5554", "Alex's Tablet"), dev("C", "Tablet 2")];
        assert_eq!(resolve_device(&ds, "EMULATOR-5554"), Ok(1));
        assert_eq!(resolve_device(&ds, "Alex's Phone"), Ok(0));
        assert_eq!(resolve_device(&ds, " phone "), Ok(0));
        // "tablet" is in two names: the serial is needed
        let en = |q: &str| actl_l10n::with_lang(actl_l10n::Lang::En, || resolve_device(&ds, q));
        assert!(en("tablet").unwrap_err().contains("more than one"));
        assert!(en("Watch").unwrap_err().contains("is not connected"));
        assert!(resolve_device(&[], "x").is_err());
        // an exact name wins over one containing it
        assert_eq!(resolve_device(&ds, "Tablet 2"), Ok(2));
    }
}
