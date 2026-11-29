//! What is kept in `state.json` (no secrets)

use std::path::Path;

use super::*;

/// The state kept in `state.json` (no secrets)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Persisted {
    /// The last ready device's screen size in points, in its natural (portrait) orientation
    pub screen: Option<ScreenSize>,
    /// Whose `screen` is; also the device that was last ready (picked first when choosing automatically)
    pub screen_serial: Option<String>,
    /// Every device's screen size, by serial
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub screens: std::collections::BTreeMap<String, ScreenSize>,
    /// The device chosen while running (`android-control select`, `android_select_device`); `None` picks
    /// automatically. `ANDROID_SERIAL` overrides it
    pub selected_serial: Option<String>,
}

impl Persisted {
    /// The recorded screen size of `serial` (`None`: no device): its own entry, else `screen` if it is this device's
    /// (or from an older version that didn't say whose)
    pub fn screen_for(&self, serial: Option<&str>) -> Option<ScreenSize> {
        if let Some(u) = serial
            && let Some(s) = self.screens.iter().find(|(k, _)| k.eq_ignore_ascii_case(u)).map(|(_, s)| *s)
        {
            return Some(s);
        }
        let same = match (&self.screen_serial, serial) {
            (Some(s), Some(u)) => s.eq_ignore_ascii_case(u),
            (Some(_), None) => false,
            (None, _) => true,
        };
        self.screen.filter(|_| same)
    }

    /// Records `serial`'s screen size; whether anything changed (then save)
    pub fn record_screen(&mut self, serial: &str, size: ScreenSize) -> bool {
        let changed = self.screen != Some(size)
            || self.screen_serial.as_deref() != Some(serial)
            || self.screens.get(serial) != Some(&size);
        self.screen = Some(size);
        self.screen_serial = Some(serial.to_owned());
        self.screens.insert(serial.to_owned(), size);
        changed
    }

    pub fn load(path: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else { return Self::default() };
        serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            // a damaged file: start empty, and leave a trace
            tracing::warn!(
                "{}",
                actl_l10n::log_trf!(
                    "state.json 解析失败，按空状态启动：{e}",
                    "Parsing state.json failed, starting with an empty state: {e}"
                )
            );
            Self::default()
        })
    }

    pub(crate) fn save(&self, path: &Path) {
        if let Err(e) = self.try_save(path) {
            tracing::warn!("{}", actl_l10n::log_trf!("保存 state.json 失败：{e}", "Saving state.json failed: {e}"));
        }
    }

    /// [`Self::save`] that says when it failed: for what mustn't be taken as done unless it is on disk (the
    /// selected device, docs/dev/multi-instance.md 4.1)
    pub(crate) fn try_save(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let tmp = path.with_extension("json.tmp");
        // nothing written when it doesn't serialize: an empty file in its place would lose the whole state
        let data = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        // sync before the rename, or a power cut can leave state.json empty
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)?;
        if let Some(dir) = path.parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    }
}
