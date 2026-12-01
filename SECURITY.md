# Security

## Reporting a vulnerability

Please report vulnerabilities privately through the hosting service's private vulnerability reporting for the
repository you got this code from (on GitHub: Security tab, then "Report a vulnerability"). Do not open a public issue
for security problems.

This is a young project with no releases yet: fixes go into the latest source, and older versions are not patched.

## What this software has access to

android-control is, by design, a remote control for a phone. Anyone who can talk to it can see the screen and do
anything the phone's owner can do while it is unlocked. Treat the machine that runs it like the phone itself.

| Asset | Where | Who can reach it |
|---|---|---|
| Phone control (taps, typing, screenshots, apps) | The daemon's control socket: `$XDG_RUNTIME_DIR/android-control/ctl.sock`, or `ctl.sock` in the data directory when that variable is not set (for example on macOS); mode 0600 | The user the daemon runs as, and root |
| The adb server | `127.0.0.1:5037` (adb's own default, started by `adb` and shared with other tools; `ANDROID_ADB_SERVER_PORT` changes it) | **Every local user** of the host. adb has no authentication on that port, and whoever reaches it can run commands on every authorized phone. This is how adb works, not something android-control adds, but the phone is as exposed as the host's loopback |
| scrcpy-server on the phone | Pushed to `/data/local/tmp`, run with the shell user's rights (as `adb shell` does); the host reaches it through adb's `localabstract:` service, so no host port is opened. The abstract socket on the phone is named with a random session id | Other apps on the phone could in principle connect to that socket if they guessed the id; scrcpy relies on the random id. The session closes after about 60 seconds without use |
| Control page (`android-control viewer`, opt-in; can run as a service) | A page on `127.0.0.1` (port 8200 by default); with `--lan` also on the local network over HTTPS (connections only from loopback, private, link-local and `100.64.0.0/10` addresses); MCP over HTTP on the same port (`/mcp`). Nothing listens unless you run it. Login tokens are in `viewer-tokens.json` in the data directory (0600); the self-signed HTTPS key is in `viewer-tls/` (key 0600). Its AI tasks run Claude Code or Codex as the user who started the viewer | Whoever has a token: every HTTP request needs one, from `127.0.0.1` too (a reverse proxy on the host makes visitors look local). An operating token can watch the screen, control the phone and start AI tasks (which use that user's agent login); a read-only token can only watch. Wrong tokens are rate-limited (20 a minute for the whole viewer). Other web pages in a browser are blocked by `Host`, `Origin`, JSON content type and `Sec-Fetch-Site` checks. An agent working for a task gets only the task's token: it acts for that task and cannot pause, resume or confirm it |
| Lock screen PIN or password | `secrets/passcodes/<serial>` in the data directory (directory 0700, file 0600), one file per device, **plain text**, only if you ran `passcode set` | Whoever can read the data directory |
| Notification credentials (Bark key, Telegram token) | `~/.config/android-control/env` (mode 0600) | Whoever can read that file |

The data directory is `~/.local/share/android-control` (`/var/lib/android-control` for root, which is not
recommended). Everything is meant to run as your regular user.

## Design choices that limit exposure

- No network listener by default. `viewer` is opt-in and binds `127.0.0.1`; `--lan` adds the local network over HTTPS.
  `viewer` requires a login token for every HTTP request, checks the `Host` header, requires an `Origin` of the page
  itself and a JSON body for actions, refuses reads that a browser marks as coming from another site, and each action
  carries the serial of the device the page follows, so the daemon refuses it once another device is controlled.
- The control socket is a Unix socket with mode 0600, not TCP.
- The daemon needs no root. It talks to the phone through the adb server and a pinned scrcpy server.
- Auto-unlock is off by default. When enabled, it submits the stored passcode once. Before that it writes a durable
  per-device "disabled" record (under `secrets/unlock-disabled/` in the data directory); the record is removed only
  when the phone is confirmed unlocked. A wrong passcode, an error while entering it, a crash or a power cut all leave
  auto-unlock disabled for that device until `android-control unlock-reset`, and a notification is sent. A wrong
  passcode is therefore never entered twice. Pattern locks are not supported. The passcode never appears in an error,
  a log line, a notification or the disabled record: typing it reports only which step failed. An unreadable lock
  state is never taken for unlocked (nothing is typed, and after a submit the record stays), and a SIM PIN screen gets
  no passcode.
- scrcpy-server is downloaded only after you allow it (the setup guide's choice, or `ACTL_SCRCPY_SERVER=auto`), from its
  official release, and checked against a pinned SHA-256 before it is used. Unset, nothing is downloaded. A jar named by
  `ACTL_SCRCPY_SERVER` is used as is, not verified.
- Dependencies are pinned to exact versions and `Cargo.lock` is committed. CI runs gitleaks. A build with a release
  channel checks an Ed25519 signature, name, size and SHA-256 before installing an update; a build without one never
  contacts anything.

## Known risks and recommendations

- **Anyone who can act as your user can control the phone**, and every local user can reach the adb server. Keep the
  account and the host locked down. Keep USB debugging authorizations for computers you trust, and revoke them in
  Developer options when you no longer need them.
- **Auto-unlock stores your PIN or password in plain text.** Anyone with root on the host, or access to backups of the
  data directory, can read it, and the same code protects the phone's data and accounts. Only enable it on a host you
  fully control, and prefer a phone dedicated to automation.
- **Agents act with your hands.** An agent with these tools can send messages, make purchases and change settings. The
  MCP server tells agents to ask before paying, deleting, sending messages or changing account or privacy settings, but
  that is an instruction, not enforcement. The same goes for AI tasks started from the viewer: the agent is told to
  call `android_confirm` first and the page waits for your answer, and a step you reject is refused, but an agent that
  skips the call is not stopped. A task can be limited to some apps (`--app`): before acting in any other app it asks
  the same way, and a rejected step is refused, but pressing buttons and quitting apps are never checked, since they
  are how the agent gets back after you say no. Tasks started from the viewer give the agent only the phone tools
  (Claude Code without its shell and file tools, Codex in a read-only sandbox).
- **Screens can leak.** Screenshots and element lists go into the agent's context. Passwords typed into fields appear
  as whatever uiautomator reports (usually dots), but notifications, messages and other apps' content are readable.
- **Back up the data directory securely**, and never commit it or the settings file.
- **Non-ASCII text is typed through the clipboard.** It is placed on the phone's clipboard for a moment and pasted;
  keyboards with clipboard history can keep it, and the previous clipboard is restored only best effort. Don't have an
  agent type passwords or other secrets that contain non-ASCII characters.
- **The lock state is read from `dumpsys`.** A ROM whose output isn't recognized gets no auto-unlock (the state counts
  as unreadable). On such a phone typing and Enter are refused unless the element tree positively shows the foreground
  app with its own field focused and no SystemUI beyond the status and navigation bars; taps and swipes are refused
  whenever a readable tree doesn't positively show the app, and allowed only when no tree can be read at all (see
  [troubleshooting](docs/troubleshooting.md#known-limitations) for the table). Factory reset protection and the pre-boot password screen of full-disk encryption aren't recognized as
  such: nothing is typed there, so unlock them by hand.
- **Coordinates are rounded** to whole pixels and points: a position can be off by up to about 0.4% of the screen.

## Developer tools

`ANDROID_CONTROL_DEV_TOOLS=1` adds nine MCP tools that reach well beyond the screen. They are off by default; turn them
on for the work that needs them and off again afterwards.

- **`android_web_eval` runs arbitrary JavaScript** in any debuggable Chrome tab or WebView (found over Chrome DevTools
  sockets). Which app listens on such a socket can't be proven without root (any app can name its socket like Chrome's
  or another app's), so in a task limited to some apps every `android_web_eval` asks you first; the app shown for a
  page is what its socket's name claims. A script can read cookies that are not HttpOnly and `localStorage`, and submit forms or send requests as
  the logged-in user.
- **`android_install_app` accepts any `.apk` path on the machine that runs the daemon** that the daemon's user can
  read, and replaces an installed copy of the same app.
- **`android_app_logs` reads logcat for every process**, and `android_crash_reports` returns crash and ANR reports from
  the system dropbox. Both end up in the agent's context and can contain private data.
- **`android_uninstall_app` deletes an app and its data.** A system app is only removed when given by its exact
  package name.
- **`android_record_start` and `android_record_stop` record the screen.** The recording captures everything on screen,
  including notifications from other apps. Nothing is captured while the screen is off, and the segment may end then.
  DRM and secure windows are black. The recorder runs on the phone and keeps going if the cable is unplugged, writing
  into a private directory under `/data/local/tmp`; `android_record_stop` copies the segments to a directory on the
  machine that runs the daemon (by default `recordings/<UTC time>/` in the data directory, mode 0700; files mode 0600,
  never overwriting an existing file) and deletes them from the phone. The files are not encrypted. A recording is
  large: about 60 MB per minute at the default 8 Mbps, up to roughly 4.5 GB at 20 Mbps for 30 minutes. It is written to
  the phone's `/data/local/tmp` first and then copied to this machine; free space is not checked on either side. If the
  copy fails, the recording stays on the phone for another `android_record_stop`. A task limited to
  some apps is asked before a recording starts, and before one is saved to a directory the caller chose.
- **`android_set_permission` grants or revokes a runtime permission** of any installed app with `pm grant` or
  `pm revoke`, so an agent can give an app access (camera, notifications, location) without the prompt on the phone.
  Revoking a permission makes Android kill the app's process. It is meant for test builds. The permission name may hold
  only letters, digits, `_` and `.`. Appops are not supported. A task limited to some apps is asked first.
- **The switch is not a permission boundary.** `ANDROID_CONTROL_DEV_TOOLS` only decides whether the MCP server offers
  these tools; it hides them in the MCP server and nothing more. The daemon's control socket accepts these requests (web
  evaluation, install, uninstall, recording, permission changes, logs) from any process running as the same user, or as
  root (the socket is mode 0600), with the switch off.
