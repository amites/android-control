# Build from Source

Building from source is the way to install android-control for now: there are no releases, packages or install script yet. It takes a few minutes on a recent machine.

## Requirements

- Linux or macOS, as your regular user
- Rust 1.89 or later ([rustup](https://rustup.rs)) and a C compiler
- `git`
- `adb` from the Android SDK Platform-Tools (to start the adb server; the daemon speaks its protocol itself)

### macOS

```bash
xcode-select --install                             # the C compiler and git, if you don't have them
brew install --cask android-platform-tools         # adb
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

The Android Studio SDK works too: android-control also finds `adb` in `~/Library/Android/sdk/platform-tools`.

### Linux {#linux}

```bash
sudo apt install build-essential git adb android-sdk-platform-tools-common   # Debian, Ubuntu
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

On other distributions install the compiler, `git` and the `android-tools` package (Fedora, Arch) instead.

To reach a phone over USB as a regular user, adb needs udev rules: `android-sdk-platform-tools-common` brings them on Debian and Ubuntu. If `adb devices` shows the phone with "no permissions", add yourself to the `plugdev` group (`sudo usermod -aG plugdev "$USER"`), log in again and replug the phone.

## Build and install

```bash
git clone https://github.com/amites/android-control && cd android-control
cargo install --path apps/android-control --locked   # installs ~/.cargo/bin/android-control
```

Or build without installing: `cargo build --release` leaves the binary at `target/release/android-control`. The background service and the MCP registration remember the program's path, so a path that stays put across rebuilds, like `~/.cargo/bin`, is the easier choice.

Check it:

```bash
android-control --version
adb version
```

## Run

Run it as your regular user, not with `sudo`. Turn on USB debugging on the phone and connect it with a cable (see [Getting Started](../guide/getting-started#first-run)), then:

```bash
android-control
```

The first run is the setup guide. Its "Background service" step sets up a per-user service so the daemon starts when you log in:

| | Service | Logs |
|---|---|---|
| macOS | launchd agent `~/Library/LaunchAgents/io.github.android-control.plist` | `~/Library/Logs/android-control/` |
| Linux | systemd user service `~/.config/systemd/user/android-control.service` | `journalctl --user -u android-control` |

Both read `~/.config/android-control/env`. You can also set the service up on its own:

```bash
android-control service install
sudo loginctl enable-linger "$USER"   # Linux: start at boot without logging in
```

For development you can skip the service and run the daemon in the foreground, with its log printed in the terminal:

```bash
android-control daemon
```

Every command reads `~/.config/android-control/env` when it starts; a variable already in the environment wins. See [Configuration](../guide/configuration#settings-file).

::: warning
- Run the daemon, the CLI and the MCP server as the same user.
- One daemon per phone: don't run the service and a foreground `daemon` at the same time. To control several phones at once, use [instances](../guide/instances).
- If the service can't find `adb` (a `PATH` that differs from your shell's), set `ACTL_ADB` in the settings file.
:::

### macOS notes

- Use your regular user, never `sudo`: as root the Linux system paths are used.
- macOS has no `XDG_RUNTIME_DIR`, so the control socket is `~/.local/share/android-control/ctl.sock`. `android-control mcp-config` prints the right path.

## Upgrade {#upgrade}

Read the [changelog](https://github.com/amites/android-control/blob/main/CHANGELOG.md) first.

```bash
git pull && cargo install --path apps/android-control --locked
android-control service restart
```

Restart the viewer's service too if you use it (`service viewer restart`), and reconnect your MCP client (`/mcp` in Claude Code) so it runs the new build. `android-control update` doesn't apply to a build from source: it has no release channel and says so.

## Uninstall

```bash
android-control service viewer uninstall   # if you set it up
android-control service uninstall          # stop and remove the background service
cargo uninstall android-control
```

The data directory `~/.local/share/android-control` and the settings in `~/.config/android-control` are kept; see [Data and Backups](./backup).
