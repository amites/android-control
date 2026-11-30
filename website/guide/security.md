# Security and Privacy

android-control is a remote control for a phone: whoever can reach it can do anything the owner can do while the phone is unlocked. Treat the host like the phone itself.

This page has the essentials. What is stored, who can reach it and the details of each risk are in the full [SECURITY.md](https://github.com/amites/android-control/blob/main/SECURITY.md).

## What is stored

- **The data directory** (`~/.local/share/android-control`, mode 0700) holds, with auto-unlock on, the lock screen PIN or password in **plain text**, plus the control page's login tokens and HTTPS key. Keep it and its backups as safe as a password. See [Data and Backups](../deploy/backup).
- **The control socket** is a Unix socket with mode 0600: whoever can connect to it controls the phone, which means the user the daemon runs as, and root.
- **Notification keys** are in the settings file `~/.config/android-control/env`, mode 0600.
- **USB debugging authorizations** are adb's: the host's adb key lives in `~/.android/`, and the phone remembers which computers it allowed. Revoke them in Developer options when you no longer need them.

## Built-in protections

- **No network ports by default.** The daemon reaches the phone through the adb server; the control page is an explicit opt-in that binds `127.0.0.1` (`viewer --lan` also opens it to the local network, over HTTPS). Every HTTP request needs a login token, from this machine too; read-only tokens can watch but not act; other web pages in your browser can't act through it. An agent on another machine gets only its task's token: it acts for that task and can't pause or confirm it.
- **Nothing installed on the phone.** scrcpy-server runs from `/data/local/tmp` with the shell user's rights, as `adb shell` does, and is reached through adb's `localabstract:` service, so no host port is opened for it.
- **scrcpy-server only with your consent.** It is downloaded only when you allow it, from scrcpy's official release, and checked against a pinned SHA-256 before every push. A local jar you name is used as it is.
- **No root.** The daemon runs as your regular user, as a per-user service.
- **Auto-unlock is off by default**, types the passcode once and disables itself after a failure; an unreadable lock state never counts as unlocked. See [Auto-unlock](./auto-unlock).
- **Developer tools are off by default.**
- **Exact dependency versions**, with `Cargo.lock` committed. A build without a release channel never contacts an update server.

## Risks to know about

- **The adb server is open to every local user.** It listens on `127.0.0.1:5037` without authentication, and whoever reaches it can run commands on every authorized phone. That is how adb works, not something android-control adds, but the phone is only as safe as the host's other accounts.
- **The agent acts with your hands.** It can send messages, buy things and change settings. The server tells agents to ask first, and AI tasks can limit the apps and wait for your confirmation, but an agent that skips `android_confirm` isn't stopped: that is an instruction, not enforcement.
- **Screens can leak.** Screenshots and element lists go into the agent's context. Password fields show as dots, but notifications, messages and other apps' content are readable.
- **Non-ASCII text goes through the clipboard.** It sits on the phone's clipboard for a moment, and keyboards with clipboard history can keep it. Don't have an agent type secrets that contain non-ASCII characters. The lock screen passcode is always ASCII and is never typed this way.

## Developer tools {#developer-tools}

`ANDROID_CONTROL_DEV_TOOLS=1` adds nine tools that reach well beyond the screen. Turn them on for the work that needs them and off again afterwards.

- `android_web_eval` runs JavaScript in any debuggable Chrome tab or WebView: it can read cookies that aren't HttpOnly and `localStorage`, and send requests as the logged-in user.
- `android_install_app` accepts any `.apk` path the daemon's user can read.
- `android_app_logs` reads logcat for every process and `android_crash_reports` returns crash and ANR reports; both go into the agent's context and can contain private data.
- `android_uninstall_app` deletes an app and its data; a system app only when given by its exact package name.
- `android_record_start` and `android_record_stop` record the screen: everything on it, including notifications from other apps. Nothing is captured while the screen is off, and the segment may end then. DRM and secure windows are black. The recorder runs on the phone and keeps going if the cable is unplugged. `android_record_stop` copies the segments to a directory on the daemon's machine (files mode 0600, never overwriting) and deletes them from the phone. The files are not encrypted. A recording is large: about 60 MB per minute at the default 8 Mbps, up to roughly 4.5 GB at 20 Mbps for 30 minutes. It is written to the phone's `/data/local/tmp` first and then copied; free space is not checked on either side. If the copy fails, the recording stays on the phone for another `android_record_stop`.
- `android_set_permission` grants or revokes a runtime permission of any installed app (`pm grant` / `pm revoke`). Revoking kills the app's process. It is meant for test builds; appops are not supported.
- In a task limited to some apps, recording (and saving to a directory you didn't leave to the default) and `android_set_permission` always ask you first, and so does every `android_web_eval`. Which app owns a debugging socket can't be proven without root.
- **The switch is not a permission boundary.** It only hides these tools in the MCP server; the daemon's control socket accepts these requests from any process running as the same user (or root), with the switch off.

## Disclaimer

This project is not affiliated with, endorsed by, or sponsored by Google LLC or the Android Open Source Project. Android is a trademark of Google LLC. Only use it with devices and accounts you own or are authorized to control; automating third-party apps may violate their terms. The software is provided "as is", without warranty of any kind.

Found a security problem? [Report it privately](https://github.com/amites/android-control/security/advisories/new).
