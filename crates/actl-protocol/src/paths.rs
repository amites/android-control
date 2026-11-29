//! Default socket/data paths and privilege helpers.

use std::path::PathBuf;

/// The control socket and data directory when running as root (a system service)
pub const SYSTEM_SOCKET: &str = "/run/android-control/ctl.sock";
pub const SYSTEM_DATA_DIR: &str = "/var/lib/android-control";

pub fn running_as_root() -> bool {
    // SAFETY: geteuid has no preconditions and can't fail
    unsafe { libc::geteuid() == 0 }
}

/// The default data directory: [`SYSTEM_DATA_DIR`] for root; for a regular user `$XDG_DATA_HOME/android-control`,
/// i.e. `~/.local/share/android-control`
pub fn default_data_dir() -> PathBuf {
    if running_as_root() {
        return SYSTEM_DATA_DIR.into();
    }
    let xdg = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from);
    match xdg
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".local/share")))
    {
        Some(base) => base.join("android-control"),
        None => SYSTEM_DATA_DIR.into(),
    }
}

/// The default control socket: [`SYSTEM_SOCKET`] for root; for a regular user
/// `$XDG_RUNTIME_DIR/android-control/ctl.sock`, or in the default data directory without that variable. The daemon,
/// the MCP server and the CLI work it out with this same function, so they find each other without configuration
pub fn default_socket() -> PathBuf {
    if running_as_root() {
        return SYSTEM_SOCKET.into();
    }
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        Some(run) => PathBuf::from(run).join("android-control/ctl.sock"),
        None => default_data_dir().join("ctl.sock"),
    }
}
