//! Every environment variable of this project, in one place: the code reads them through these names, and the
//! tests below keep the list, the code and the documentation in step (a name only in the code, or a setting the
//! configuration page, docs/configuration.md, doesn't mention, fails them).
//!
//! Once released, a name stays as it is: it is in people's settings files (`~/.config/android-control/env`),
//! service units and scripts. `ANDROID_CONTROL_*` is for user settings, `ACTL_*` for paths and advanced ones;
//! `ANDROID_SERIAL` and `ANDROID_ADB_SERVER_PORT` are adb's own variables, read here too.
//! System and other programs' variables (`HOME`, `PATH`, `XDG_*`, `CODEX_HOME`…) aren't listed.

/// The page that documents every variable in [`ALL`]
pub const DOC_PAGE: &str = "docs/configuration.md";
/// The settings file's template
pub const TEMPLATE: &str = "packaging/env.example";

/// What a variable is for, which says where it is documented
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The user's setting
    Setting,
    /// Where notifications go
    Notify,
    /// An experiment that is off by default
    Experiment,
    /// Set by this program for a command it starts (`task run`, the control page's agent), read by
    /// `android-control` inside it
    Given,
    /// Read when building (`option_env!`): who publishes releases and their signing keys
    Build,
    /// For diagnostics and tests only
    Dev,
}

/// One variable: its name, what it is for, and whether `packaging/env.example` (the settings file's template)
/// lists it
#[derive(Debug, Clone, Copy)]
pub struct Var {
    pub name: &'static str,
    pub kind: Kind,
    pub in_settings_file: bool,
}

// the device and the daemon
/// The device to control (an adb serial); adb itself reads the same variable
pub const SERIAL: &str = "ANDROID_SERIAL";
pub const OFFLINE_ALERT_MIN: &str = "OFFLINE_ALERT_MIN";
pub const DATA_DIR: &str = "ACTL_DATA_DIR";
pub const SOCKET: &str = "ACTL_SOCKET";
pub const LOG: &str = "ACTL_LOG";
/// The `adb` binary used to start the adb server (default: `adb` on `PATH`, then the usual SDK locations)
pub const ADB: &str = "ACTL_ADB";
/// Where scrcpy-server comes from: unset, only a jar fetched before (never downloads); `auto`, the pinned release is
/// downloaded; a path, that local jar; `off`, never used
pub const SCRCPY_SERVER: &str = "ACTL_SCRCPY_SERVER";
/// adb's own variable: the adb server's port on 127.0.0.1 (default 5037), read by the device crate
pub const ADB_SERVER_PORT: &str = "ANDROID_ADB_SERVER_PORT";
/// Read by `actl_l10n` (below this crate), so its name is kept there
pub const LANG: &str = actl_l10n::ENV;
pub const DEV_TOOLS: &str = "ANDROID_CONTROL_DEV_TOOLS";

// notifications
pub const TG_BOT_TOKEN: &str = "TG_BOT_TOKEN";
pub const TG_CHAT_ID: &str = "TG_CHAT_ID";
pub const BARK_SERVER: &str = "BARK_SERVER";
pub const BARK_KEY: &str = "BARK_KEY";

// the control page
pub const VIEWER_PORT: &str = "ANDROID_CONTROL_VIEWER_PORT";
pub const VIEWER_LAN: &str = "ANDROID_CONTROL_VIEWER_LAN";
pub const VIEWER_LAN_HOSTS: &str = "ANDROID_CONTROL_VIEWER_LAN_HOSTS";
pub const VIEWER_MCP: &str = "ANDROID_CONTROL_VIEWER_MCP";
pub const VIEWER_TLS: &str = "ANDROID_CONTROL_VIEWER_TLS";
pub const VIEWER_TLS_CERT: &str = "ANDROID_CONTROL_VIEWER_TLS_CERT";
pub const VIEWER_TLS_KEY: &str = "ANDROID_CONTROL_VIEWER_TLS_KEY";

// instances: which one a command, service or MCP server is for, and the id
// `instance add` gives it (in its registry file, `instances/<name>.env`)
pub const INSTANCE: &str = "ANDROID_CONTROL_INSTANCE";
pub const INSTANCE_ID: &str = "ANDROID_CONTROL_INSTANCE_ID";

// another machine's control page (`--url`)
pub const URL: &str = "ANDROID_CONTROL_URL";
pub const CA: &str = "ANDROID_CONTROL_CA";
pub const VIEWER_TOKEN: &str = "ANDROID_CONTROL_VIEWER_TOKEN";

// given to a task's command
pub const TASK_TOKEN: &str = "ANDROID_CONTROL_TASK_TOKEN";
pub const TASK_ID: &str = "ANDROID_CONTROL_TASK_ID";
pub const MCP_URL: &str = "ANDROID_CONTROL_MCP_URL";

// diagnostics (`cargo test … -- --ignored`)
pub const RECORDING: &str = "ACTL_RECORDING";
pub const QPS: &str = "ACTL_QPS";

const fn var(name: &'static str, kind: Kind, in_settings_file: bool) -> Var {
    Var { name, kind, in_settings_file }
}

/// All of them
pub const ALL: &[Var] = &[
    var(SERIAL, Kind::Setting, true),
    var(OFFLINE_ALERT_MIN, Kind::Setting, true),
    var(DATA_DIR, Kind::Setting, true),
    var(SOCKET, Kind::Setting, true),
    var(LOG, Kind::Setting, true),
    var(ADB, Kind::Setting, true),
    var(SCRCPY_SERVER, Kind::Setting, true),
    var(ADB_SERVER_PORT, Kind::Setting, false),
    var(LANG, Kind::Setting, true),
    var(DEV_TOOLS, Kind::Setting, true),
    var(TG_BOT_TOKEN, Kind::Notify, true),
    var(TG_CHAT_ID, Kind::Notify, true),
    var(BARK_SERVER, Kind::Notify, true),
    var(BARK_KEY, Kind::Notify, true),
    var(VIEWER_PORT, Kind::Setting, true),
    var(VIEWER_LAN, Kind::Setting, true),
    var(VIEWER_LAN_HOSTS, Kind::Setting, true),
    var(VIEWER_MCP, Kind::Setting, true),
    var(VIEWER_TLS, Kind::Setting, true),
    var(VIEWER_TLS_CERT, Kind::Setting, true),
    var(VIEWER_TLS_KEY, Kind::Setting, true),
    var(INSTANCE, Kind::Setting, false),
    var(INSTANCE_ID, Kind::Given, false),
    var(URL, Kind::Setting, false),
    var(CA, Kind::Setting, false),
    var(VIEWER_TOKEN, Kind::Setting, false),
    var(TASK_TOKEN, Kind::Given, false),
    var(TASK_ID, Kind::Given, false),
    var(MCP_URL, Kind::Given, false),
    var("ANDROID_CONTROL_RELEASE_REPO", Kind::Build, false),
    var("ANDROID_CONTROL_RELEASE_PUBKEY", Kind::Build, false),
    var("ANDROID_CONTROL_RELEASE_TAP", Kind::Build, false),
    var(RECORDING, Kind::Dev, false),
    var(QPS, Kind::Dev, false),
];

/// A removed environment variable kept here only so the daemon and `doctor` can gently remind users who still have a
/// non-empty value set in `~/.config/android-control/env` or their shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemovedVar {
    pub name: &'static str,
    pub reason_zh: &'static str,
    pub reason_en: &'static str,
}

impl RemovedVar {
    /// Human-readable reason in the current request/thread language (`actl_l10n::lang()`).
    pub fn reason(&self) -> &'static str {
        if actl_l10n::is_en() { self.reason_en } else { self.reason_zh }
    }
}

/// Environment variables removed in earlier releases: non-empty values trigger a gentle notice in daemon startup logs
/// and `doctor` instead of failing or being silently ignored. Empty so far: nothing has been removed yet
pub const REMOVED: &[RemovedVar] = &[];

/// A variable's value, trimmed; `None` when it isn't set or is empty
pub fn get(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// Removed variables currently set to a non-empty value in this process's environment.
pub fn active_removed() -> Vec<&'static RemovedVar> {
    active_removed_with(get)
}

/// Removed variables that are non-empty under `lookup` (for tests and inspecting parsed env files without mutating
/// the process environment).
pub fn active_removed_with(mut lookup: impl FnMut(&str) -> Option<String>) -> Vec<&'static RemovedVar> {
    REMOVED.iter().filter(|v| lookup(v.name).is_some_and(|s| !s.trim().is_empty())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn read(rel: &str) -> String {
        std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    fn known() -> BTreeSet<&'static str> {
        ALL.iter().map(|v| v.name).collect()
    }

    /// Every name a text mentions that looks like one of ours (`ANDROID_CONTROL_…`, `ACTL_…` and the earlier
    /// unprefixed ones)
    fn mentioned(text: &str) -> BTreeSet<String> {
        let unprefixed: BTreeSet<&str> = ALL
            .iter()
            .map(|v| v.name)
            .filter(|n| !n.starts_with("ANDROID_CONTROL_") && !n.starts_with("ACTL_"))
            .collect();
        let mut out = BTreeSet::new();
        for word in text.split(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')) {
            let word = word.trim_matches('_');
            if ((word.starts_with("ANDROID_CONTROL_") || word.starts_with("ACTL_")) && !word.ends_with('_'))
                || unprefixed.contains(word)
            {
                out.insert(word.to_owned());
            }
        }
        out
    }

    #[test]
    fn each_name_once() {
        assert_eq!(known().len(), ALL.len());
    }

    #[test]
    fn removed_env_vars_are_disjoint_from_all() {
        let active = known();
        let mut seen = BTreeSet::new();
        for v in REMOVED {
            assert!(seen.insert(v.name), "duplicate removed env var {}", v.name);
            assert!(!active.contains(v.name), "removed env var {} must not also be in env::ALL", v.name);
            assert!(!v.reason_zh.trim().is_empty() && !v.reason_en.trim().is_empty(), "empty reason for {}", v.name);
        }
        // nothing set: nothing reported, whatever the list holds
        assert!(active_removed_with(|_| None).is_empty());
    }

    /// The notice mechanism, on a sample list (the real one is empty)
    #[test]
    fn removed_reason_follows_the_language() {
        let v = RemovedVar {
            name: "SAMPLE_REMOVED_SETTING",
            reason_zh: "不再起作用",
            reason_en: "no longer has any effect",
        };
        actl_l10n::with_lang(actl_l10n::Lang::Zh, || assert_eq!(v.reason(), v.reason_zh));
        actl_l10n::with_lang(actl_l10n::Lang::En, || assert_eq!(v.reason(), v.reason_en));
    }

    /// The page describes what there is, and nothing that isn't there any more
    #[test]
    fn the_documentation_matches_the_list() {
        let on_page = mentioned(&read(DOC_PAGE));
        for v in ALL {
            assert!(on_page.contains(v.name), "{DOC_PAGE} doesn't mention {}", v.name);
        }
        for name in &on_page {
            assert!(known().contains(name.as_str()), "{DOC_PAGE} mentions {name}, which isn't in env::ALL");
        }
        let template = read(TEMPLATE);
        let in_template = mentioned(&template);
        for v in ALL {
            assert_eq!(in_template.contains(v.name), v.in_settings_file, "{TEMPLATE} and {}", v.name);
        }
    }

    fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                sources(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }

    /// The code reads them through the names here (`env::VIEWER_PORT`), so this list is all there is: a name in a
    /// string elsewhere fails this. Build-time ones (`option_env!` takes only a literal) and the test harnesses'
    /// own (`ACTL_TEST_…`, integration tests) are the exceptions
    #[test]
    fn the_code_uses_the_names_from_here() {
        let mut files = Vec::new();
        for dir in ["crates", "apps"] {
            sources(&root().join(dir), &mut files);
        }
        let this = Path::new(file!()).file_name().unwrap();
        let mut found = Vec::new();
        for f in files {
            let rel = f.strip_prefix(root()).unwrap().display().to_string();
            // actl-l10n is below this crate: it keeps the language's name itself, and LANG is that one
            if f.file_name() == Some(this) && rel.contains("actl-protocol")
                || rel.contains("/tests/")
                || rel.contains("actl-l10n")
            {
                continue;
            }
            // actl-device is below this crate too: it spells out the names it reads (`ACTL_ADB`,
            // `ANDROID_ADB_SERVER_PORT`…), which must still be ones listed here
            let below = rel.contains("actl-device");
            let text = std::fs::read_to_string(&f).unwrap();
            for (n, l) in text.lines().enumerate() {
                if l.contains("option_env!") || l.trim_start().starts_with("//") {
                    continue;
                }
                for quoted in l.split('"').skip(1).step_by(2) {
                    let looks_ours = (quoted.starts_with("ANDROID_CONTROL_") || quoted.starts_with("ACTL_"))
                        && quoted.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                        && !quoted.starts_with("ACTL_TEST_");
                    let ours = if below {
                        looks_ours && !known().contains(quoted)
                    } else {
                        known().contains(quoted) || looks_ours
                    };
                    if ours {
                        found.push(format!("{rel}:{}: \"{quoted}\"", n + 1));
                    }
                }
            }
        }
        assert!(
            found.is_empty(),
            "use the names in actl_protocol::env instead (in actl-device: add the name to env::ALL):\n{}",
            found.join("\n")
        );
    }
}
