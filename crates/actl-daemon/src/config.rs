//! The daemon's configuration: all of it from environment variables (the service reads them from
//! `~/.config/android-control/env`, a manual run gets them from the shell), each with a default. Secrets live only in
//! files.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where Bark notifications go unless `BARK_SERVER` says otherwise
pub const DEFAULT_BARK_SERVER: &str = "https://api.day.app";
/// Minutes offline before a notification unless `OFFLINE_ALERT_MIN` says otherwise
const DEFAULT_OFFLINE_ALERT_MIN: u64 = 10;
/// Under the data root: the scrcpy-server jar, shared by every instance
const SCRCPY_DIR: &str = "scrcpy";
const SECRETS_DIR: &str = "secrets";
const LOGS_DIR: &str = "logs";

/// The anchor and registry of this host's instances. An anchor that can't be read is checked again, as an error,
/// before a daemon starts ([`Config::check_instance`])
#[cfg(not(test))]
fn host_registry() -> (Option<crate::instance::Anchor>, PathBuf) {
    let anchor = crate::instance::anchor().ok().flatten();
    let registry = anchor.as_ref().map(|a| a.registry.clone());
    (anchor, registry.unwrap_or_else(|| crate::instance::config_dir().join("instances")))
}

/// Unit tests never see the host's instances
#[cfg(test)]
fn host_registry() -> (Option<crate::instance::Anchor>, PathBuf) {
    (None, std::env::temp_dir().join(format!("actl-test-no-registry-{}", std::process::id())))
}

#[derive(Debug, Clone)]
pub struct Config {
    /// This instance's own data directory (state, tasks, logs)
    pub data_dir: PathBuf,
    /// What every instance on this host shares (passcodes, auto-unlock's disabled records, device leases, the
    /// scrcpy-server jar): the default instance's data directory ([`crate::instance`]). The same as
    /// [`Self::data_dir`] for the default instance
    pub root: PathBuf,
    /// The named instance this is, `None` for the default one ([`crate::instance`])
    pub instance: Option<String>,
    /// This instance's id ([`crate::instance::DEFAULT_ID`] for the default one): a name can be used again, an id isn't
    pub instance_id: String,
    /// The instance registry directory
    pub registry: PathBuf,
    pub socket: PathBuf,
    /// The phone to control, fixed (`ANDROID_SERIAL`); `None` lets it be selected while running (see
    /// [`crate::core::Persisted::selected_serial`]). Nothing selected is automatic: the device being controlled is
    /// kept until it disconnects, and only when there is none the first one adb lists is taken
    pub serial: Option<String>,
    /// How long a device may be offline before a notification; zero: never
    pub offline_alert: Duration,
    pub notify: NotifyConfig,
}

#[derive(Clone, Default)]
pub struct NotifyConfig {
    pub tg_bot_token: Option<String>,
    pub tg_chat_id: Option<String>,
    pub bark_server: String,
    pub bark_key: Option<String>,
}

/// Written out (a `{:?}` of the [`Config`] in a log or a panic) without the keys: only whether each is set
impl std::fmt::Debug for NotifyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = |v: &Option<String>| if v.is_some() { "<set>" } else { "<unset>" };
        f.debug_struct("NotifyConfig")
            .field("tg_bot_token", &set(&self.tg_bot_token))
            .field("tg_chat_id", &set(&self.tg_chat_id))
            .field("bark_server", &self.bark_server)
            .field("bark_key", &set(&self.bark_key))
            .finish()
    }
}

impl NotifyConfig {
    pub fn any(&self) -> bool {
        (self.tg_bot_token.is_some() && self.tg_chat_id.is_some()) || self.bark_key.is_some()
    }
}

/// An environment variable, trimmed; an empty value counts as unset (settings files often keep `KEY=`)
pub fn env(k: &str) -> Option<String> {
    crate::protocol::env::get(k)
}

/// A serial as a passcode file's name: letters, digits and dashes, anything else replaced (never a path)
fn passcode_name(serial: &str) -> String {
    serial.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
}

fn env_num<T: std::str::FromStr>(k: &str, default: T) -> T {
    env(k).and_then(|v| v.parse().ok()).unwrap_or(default)
}

impl Config {
    pub fn from_env(data_dir: &Path) -> Self {
        let instance = env(crate::protocol::env::INSTANCE).filter(|n| crate::instance::valid_name(n));
        let (anchor, registry) = host_registry();
        // a named instance's data directory is `<root>/instances/<name>`: the root is the anchor's, or that
        let root = match (&instance, &anchor) {
            (None, _) => data_dir.to_owned(),
            (Some(_), Some(a)) => a.root.clone(),
            (Some(_), None) => data_dir.parent().and_then(Path::parent).unwrap_or(data_dir).to_owned(),
        };
        Self {
            data_dir: data_dir.to_owned(),
            root,
            instance_id: if instance.is_some() {
                env(crate::protocol::env::INSTANCE_ID).unwrap_or_default()
            } else {
                crate::instance::DEFAULT_ID.into()
            },
            instance,
            registry,
            // the actual value comes from the command line (--socket / ACTL_SOCKET, see apps/android-control)
            socket: crate::protocol::default_socket(),
            serial: env(crate::protocol::env::SERIAL),
            offline_alert: Duration::from_secs(
                env_num(crate::protocol::env::OFFLINE_ALERT_MIN, DEFAULT_OFFLINE_ALERT_MIN) * 60,
            ),
            notify: NotifyConfig {
                tg_bot_token: env(crate::protocol::env::TG_BOT_TOKEN),
                tg_chat_id: env(crate::protocol::env::TG_CHAT_ID),
                bark_server: env(crate::protocol::env::BARK_SERVER).unwrap_or_else(|| DEFAULT_BARK_SERVER.into()),
                bark_key: env(crate::protocol::env::BARK_KEY),
            },
        }
    }

    pub fn logs(&self) -> PathBuf {
        self.data_dir.join(LOGS_DIR)
    }
    /// The instance's name as shown and logged: `default` for the default one
    pub fn instance_name(&self) -> &str {
        self.instance.as_deref().unwrap_or(crate::instance::DEFAULT)
    }
    /// The device leases (`crate::lease`), shared
    pub fn devices_dir(&self) -> PathBuf {
        self.root.join("devices")
    }
    /// An update is being prepared: no task is opened while it is there
    pub fn update_intent(&self) -> PathBuf {
        self.root.join("update-intent")
    }
    /// The scrcpy-server jar fetched once for every instance (`actl_device::ensure_scrcpy_server`), once
    /// `ACTL_SCRCPY_SERVER=auto` allows it; a path there names a local one instead
    pub fn scrcpy_dir(&self) -> PathBuf {
        self.root.join(SCRCPY_DIR)
    }
    /// The registry directory as it is now: the anchor's, read again each time (a daemon started before the first
    /// `instance add` sees the registry it wrote), else the one worked out at start ([`Self::registry`])
    #[cfg(not(test))]
    pub fn registry_dir(&self) -> PathBuf {
        match crate::instance::anchor() {
            Ok(Some(a)) => a.registry,
            Ok(None) => self.registry.clone(),
            // there, but unreadable: not taken for no anchor (the registry it names could be another). A path that
            // can't be listed as a directory reads as a registry that can't be read: the default instance keeps to
            // its own device, `select auto` refused
            Err(e) => {
                tracing::warn!("the instance registry's anchor can't be read: {e}");
                PathBuf::from("/dev/null")
            }
        }
    }

    /// Unit tests never see the host's anchor
    #[cfg(test)]
    pub fn registry_dir(&self) -> PathBuf {
        self.registry.clone()
    }

    /// Whether other instances share the data root: this is a named one, or named ones are registered or reserved. A
    /// registry that can't be read counts as shared
    pub fn shared_with_others(&self) -> bool {
        self.instance.is_some() || crate::instance::scan(&self.registry_dir()).map(|s| s.any()).unwrap_or(true)
    }
    /// A named instance's daemon, its lifecycle lock just taken: its registration is still there, with its id and data
    /// directory (removed meanwhile, or removed and added again, it doesn't start from what it read before)
    pub fn check_still_registered(&self) -> anyhow::Result<()> {
        let Some(name) = &self.instance else { return Ok(()) };
        let reg = crate::instance::read(&self.registry_dir(), name)?;
        let ok = reg.is_some_and(|r| r.managed.id == self.instance_id && r.managed.data_dir == self.data_dir);
        anyhow::ensure!(
            ok,
            "{}",
            actl_l10n::trf!(
                "实例 {} 的登记已经不是这个进程启动时读的那份（被移除或重新添加过），不启动",
                "The instance {}'s registration isn't the one this process started from (removed, or added again): not started",
                name
            )
        );
        Ok(())
    }

    /// Before a daemon starts: the registry and data root are the ones every instance uses
    /// ([`crate::instance::check_anchor`]); a named instance has its device and id, and its data directory where the
    /// data root is worked out from
    pub fn check_instance(&self) -> anyhow::Result<()> {
        let anchor = crate::instance::check_anchor(&self.root).map_err(anyhow::Error::msg)?;
        let Some(name) = &self.instance else { return Ok(()) };
        if self.serial.is_none() || self.instance_id.is_empty() {
            anyhow::bail!(
                "{}",
                actl_l10n::trf!(
                    "实例 {} 缺 ANDROID_SERIAL 或 ANDROID_CONTROL_INSTANCE_ID：命名实例要按它的登记启动（--instance {}）",
                    "The instance {} has no ANDROID_SERIAL or ANDROID_CONTROL_INSTANCE_ID: a named instance starts from its registration (--instance {})",
                    name,
                    name
                )
            );
        }
        let at_home = self.data_dir.file_name().is_some_and(|f| f == name.as_str())
            && self.data_dir.parent().and_then(Path::file_name).is_some_and(|f| f == "instances");
        if anchor.is_none() && !at_home {
            anyhow::bail!(
                "{}",
                actl_l10n::trf!(
                    "实例 {} 的数据目录 {} 不在 <数据根>/instances/{} 下，找不到共用的数据根",
                    "The instance {}'s data directory {} isn't <data root>/instances/{}: the shared data root can't be found",
                    name,
                    self.data_dir.display(),
                    name
                )
            );
        }
        Ok(())
    }
    pub fn passcodes_dir(&self) -> PathBuf {
        self.root.join(SECRETS_DIR).join("passcodes")
    }
    /// Makes [`Self::passcodes_dir`], private to this user; a directory made now is kept in its parent too
    /// ([`actl_unlock::durable`])
    pub fn ensure_passcodes_dir(&self) -> std::io::Result<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        let dir = self.passcodes_dir();
        actl_unlock::durable::create_dir_all_from(&self.root, &dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        Ok(dir)
    }
    /// This device's lock screen PIN or password. Anything but letters, digits and `-` in the serial (an adb serial
    /// over TCP/IP has `.` and `:`) is replaced, so it never becomes a path
    pub fn passcode_file_for(&self, serial: &str) -> PathBuf {
        self.passcodes_dir().join(passcode_name(serial))
    }
    /// Saves `serial`'s passcode in place of the one it had: a crash leaves the old one or the new one whole, never a
    /// truncated file (which would read as no passcode, or as a shorter one)
    pub fn write_passcode(&self, serial: &str, code: &str) -> std::io::Result<()> {
        let _lock = self.passcodes_lock()?;
        let dir = self.ensure_passcodes_dir()?;
        let name = passcode_name(serial);
        actl_unlock::durable::remove_temps(&dir, &name)?;
        actl_unlock::durable::write_atomic(&dir, &name, code.as_bytes(), 0o600)
    }
    /// `passcode clear --device`: `serial`'s passcode gone, with any copy of it a crash left while it was being written
    pub fn clear_passcode(&self, serial: &str) -> std::io::Result<()> {
        let _lock = self.passcodes_lock()?;
        let dir = self.passcodes_dir();
        let name = passcode_name(serial);
        actl_unlock::durable::remove_temps(&dir, &name)?;
        actl_unlock::durable::remove(&dir, &name)
    }
    /// `passcode clear --all`: every device's passcode, under the same lock as [`Self::write_passcode`]
    pub fn clear_all_passcodes(&self) -> std::io::Result<()> {
        let _lock = self.passcodes_lock()?;
        match std::fs::remove_dir_all(self.passcodes_dir()) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let secrets = self.root.join(SECRETS_DIR);
        if secrets.is_dir() {
            actl_unlock::durable::sync_dir(&secrets)?;
        }
        Ok(())
    }
    /// A flag an older version left on auto-unlock ([`actl_unlock::DisableStore::retire_legacy`]) removed once every
    /// device with a saved passcode was released from it. Under the passcodes lock, so no passcode is saved
    /// meanwhile. `Ok(true)`: removed
    pub fn retire_legacy_unlock_disabled(&self) -> std::io::Result<bool> {
        let _lock = self.passcodes_lock()?;
        let mut devices = Vec::new();
        match std::fs::read_dir(self.passcodes_dir()) {
            Ok(entries) => {
                for e in entries {
                    let name = e?.file_name().to_string_lossy().into_owned();
                    if !name.starts_with('.') {
                        devices.push(name);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        self.unlock_disabled().retire_legacy(&devices)
    }
    fn passcodes_lock(&self) -> std::io::Result<std::fs::File> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        let secrets = self.root.join(SECRETS_DIR);
        actl_unlock::durable::create_dir_all_from(&self.root, &secrets)?;
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(secrets.join("passcodes.lock"))?;
        // SAFETY: a valid descriptor, owned by `f` for as long as the lock is used
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(f)
    }
    /// The single flag the disabled records keep beside them ([`actl_unlock::DisableStore`]'s shadow), in the data
    /// root's `logs/`, shared by every instance
    pub fn unlock_disabled_flag(&self) -> PathBuf {
        self.root.join(LOGS_DIR).join("UNLOCK-DISABLED")
    }
    /// Auto-unlock disabled after a failure, per device ([`actl_unlock::DisableStore`]), shared by every instance
    pub fn unlock_disabled(&self) -> actl_unlock::DisableStore {
        actl_unlock::DisableStore::new(self.root.join(SECRETS_DIR).join("unlock-disabled"), self.unlock_disabled_flag())
    }
    pub fn state_file(&self) -> PathBuf {
        self.data_dir.join("state.json")
    }
    /// Persistent daemon lifecycle marker and anti-storm alert state (`crate::watchdog`)
    pub fn run_state_file(&self) -> PathBuf {
        self.data_dir.join("run-state.json")
    }

    /// Makes the data directories and keeps them private: the lock screen passcodes are in there
    pub fn prepare_dirs(&self) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        // first, before any plain create_dir_all: the data directory and every directory above it made now, then
        // secrets/ and logs/, each kept in its parent. Auto-unlock writes durably inside those (passcodes, disabled
        // records, their shadow); a directory above them made by a plain call could be lost with a power cut,
        // taking them along ([`actl_unlock::durable`])
        if self.root != self.data_dir {
            actl_unlock::durable::create_tree(&self.root, &[SECRETS_DIR, LOGS_DIR])?;
        }
        actl_unlock::durable::create_tree(&self.data_dir, &[SECRETS_DIR, LOGS_DIR])?;
        std::fs::create_dir_all(self.scrcpy_dir())?;
        let private =
            [self.data_dir.clone(), self.data_dir.join(SECRETS_DIR), self.root.clone(), self.root.join(SECRETS_DIR)];
        for d in &private {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// A named instance's daemon, its lifecycle lock taken, starts only from the registration as it is now: removed,
    /// or added again under the same name (another id), it doesn't
    #[test]
    fn a_daemon_starts_only_from_its_registration_as_it_is() {
        let root = std::env::temp_dir().join(format!("actl-still-{}", uuid::Uuid::new_v4()));
        let data = root.join("instances/tablet");
        std::fs::create_dir_all(&data).unwrap();
        let mut cfg = Config::from_env(&data);
        cfg.registry = root.join("registry");
        std::fs::create_dir_all(&cfg.registry).unwrap();
        (cfg.instance, cfg.instance_id) = (Some("tablet".into()), "3f2a".into());
        let reg = |id: &str| crate::instance::Registered {
            name: "tablet".into(),
            managed: crate::instance::Managed {
                socket: root.join("tablet.sock"),
                data_dir: data.clone(),
                serial: "AA".into(),
                port: 8203,
                id: id.into(),
            },
            settings: Vec::new(),
        };
        let file = cfg.registry.join("tablet.env");
        assert!(cfg.check_still_registered().is_err(), "removed");
        std::fs::write(&file, crate::instance::render(&reg("3f2a")).unwrap()).unwrap();
        cfg.check_still_registered().unwrap();
        std::fs::write(&file, crate::instance::render(&reg("77aa")).unwrap()).unwrap();
        assert!(cfg.check_still_registered().is_err(), "added again: another id");
        std::fs::remove_dir_all(root).unwrap();
    }

    use super::*;

    /// A first start where the data directory and the ones above it don't exist yet: everything is made, and a
    /// passcode can be written (the order of the syncs is tested in `actl_unlock::durable`)
    #[test]
    fn a_first_start_makes_the_data_directory_and_above() {
        let root = std::env::temp_dir().join(format!("actl-config-cold-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("new/share/android-control");
        let cfg = Config::from_env(&data);
        cfg.prepare_dirs().unwrap();
        for d in [SECRETS_DIR, LOGS_DIR, SCRCPY_DIR] {
            assert!(data.join(d).is_dir(), "{d}");
        }
        cfg.write_passcode("A", "123456").unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The scrcpy-server jar is shared: a named instance keeps it in the data root, not its own directory
    #[test]
    fn scrcpy_jar_lives_in_the_data_root() {
        let root = std::env::temp_dir().join(format!("actl-config-scrcpy-{}", std::process::id()));
        let mut cfg = Config::from_env(&root.join("instances/tablet"));
        cfg.root = root.clone();
        assert_eq!(cfg.scrcpy_dir(), root.join(SCRCPY_DIR));
    }

    /// A passcode set again replaces the old one whole and stays private; clearing one device leaves the others,
    /// and an adb serial over TCP/IP never becomes a path
    #[test]
    fn passcodes_are_written_whole_and_cleared_per_device() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("actl-config-passcode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = Config::from_env(&dir);
        cfg.write_passcode("A", "123456").unwrap();
        cfg.write_passcode("A", "2468").unwrap();
        cfg.write_passcode("B", "1111").unwrap();
        let f = cfg.passcode_file_for("A");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "2468");
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        let tcp = cfg.passcode_file_for("192.168.1.5:5555");
        assert_eq!(tcp.parent(), Some(cfg.passcodes_dir().as_path()));

        // a copy a crash left while writing A's passcode goes with `passcode clear --device`
        let stray = cfg.passcodes_dir().join(".A.tmp-1-0");
        std::fs::write(&stray, "9999").unwrap();
        cfg.clear_passcode("A").unwrap();
        assert!(!stray.exists() && !cfg.passcode_file_for("A").exists());
        assert!(cfg.passcode_file_for("B").exists(), "B's stays");
        cfg.clear_all_passcodes().unwrap();
        assert!(!cfg.passcode_file_for("B").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A debug print of the settings shows whether a key is set, never the key
    #[test]
    fn notification_keys_stay_out_of_debug_output() {
        let n = NotifyConfig {
            tg_bot_token: Some("123:secret-token".into()),
            tg_chat_id: Some("42".into()),
            bark_server: DEFAULT_BARK_SERVER.into(),
            bark_key: Some("bark-secret".into()),
        };
        let s = format!("{n:?}");
        assert!(!s.contains("secret") && s.contains("<set>") && s.contains("api.day.app"), "{s}");
    }
}
