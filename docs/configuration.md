# Configuration

android-control reads every setting from environment variables. The service reads them from
`~/.config/android-control/env` (the template is `packaging/env.example`); a command run by hand also takes them from
the shell, and a variable already set in the environment wins over the file. Every entry may stay empty: an empty
value means the default. After a change run `android-control service restart`.

## Settings

| Variable | Default | What it does |
| --- | --- | --- |
| `ANDROID_SERIAL` | empty (automatic) | The device to control, by adb serial; fixed, no switching while set. adb itself reads the same variable |
| `ANDROID_CONTROL_LANG` | `en` | Language of tool texts, CLI output, logs and notifications: `en` or `zh` |
| `ANDROID_CONTROL_DEV_TOOLS` | off | `1` adds nine MCP developer tools: logcat, crash reports, APK install, uninstall, web targets, JavaScript evaluation, screen recording (start and stop), permission grant and revoke |
| `OFFLINE_ALERT_MIN` | `10` | Minutes a device may be offline before a notification; `0` never notifies |
| `ACTL_ADB` | `adb` on `PATH`, then the usual SDK locations | Path of the `adb` binary used to start the adb server |
| `ANDROID_ADB_SERVER_PORT` | `5037` | adb's own variable: the adb server's port on 127.0.0.1 |
| `ACTL_SCRCPY_SERVER` | unset: only a jar fetched before (in `<data root>/scrcpy`, checksum verified); never downloads | `auto` downloads the pinned release once into `<data root>/scrcpy` (the setup guide writes it when you choose the download); a path uses that local jar instead (as is, not verified); `off` never uses scrcpy-server, even one fetched before (the live picture, the live finger, Unicode typing and app names are then unavailable) |
| `ACTL_DATA_DIR` | root: `/var/lib/android-control`; a user: `$XDG_DATA_HOME/android-control` | Data directory (same as `--data-dir`); the daemon, the CLI and MCP must use the same value |
| `ACTL_SOCKET` | root: `/run/android-control/ctl.sock`; a user: `$XDG_RUNTIME_DIR/android-control/ctl.sock` | Control socket (same as `--socket`) |
| `ACTL_LOG` | `info` | Log level, in tracing's EnvFilter syntax |

## The control page (viewer)

| Variable | Default | What it does |
| --- | --- | --- |
| `ANDROID_CONTROL_VIEWER_PORT` | `8200` | The viewer's port |
| `ANDROID_CONTROL_VIEWER_LAN` | off | `1` also opens the viewer to the local network (HTTPS there, login with a token) |
| `ANDROID_CONTROL_VIEWER_LAN_HOSTS` | empty | More host names the viewer answers to on the network, comma-separated |
| `ANDROID_CONTROL_VIEWER_MCP` | `on` | MCP over HTTP (`/mcp`) on the viewer's port: `on` or `off` |
| `ANDROID_CONTROL_VIEWER_TLS` | `auto` | The viewer's HTTPS: `auto` (on when open to the network or given a certificate), `on`, `off` |
| `ANDROID_CONTROL_VIEWER_TLS_CERT` | a self-signed one made here | The viewer's certificate (PEM) |
| `ANDROID_CONTROL_VIEWER_TLS_KEY` | a self-signed one made here | The viewer's private key (PEM) |

## Notifications

Whichever channel is configured is used. Events: the phone asks "Allow USB debugging?", a device offline and back,
auto-unlock disabled after a failure, the daemon restarted after a crash.

| Variable | Default | What it does |
| --- | --- | --- |
| `TG_BOT_TOKEN` | empty | Telegram bot token |
| `TG_CHAT_ID` | empty | Telegram chat to send to |
| `BARK_SERVER` | `https://api.day.app` | Bark server |
| `BARK_KEY` | empty | Bark device key |

## Instances and remote use

| Variable | Default | What it does |
| --- | --- | --- |
| `ANDROID_CONTROL_INSTANCE` | the default instance | Which instance a command, service or MCP server is for |
| `ANDROID_CONTROL_INSTANCE_ID` | set by `instance add` | An instance's id, in its registry file |
| `ANDROID_CONTROL_URL` | empty | Another machine's control page, for `--url` |
| `ANDROID_CONTROL_CA` | empty | The CA certificate (PEM) to trust for that page, for `--ca` |
| `ANDROID_CONTROL_VIEWER_TOKEN` | empty | The login token for that page |

## Given to a task's command

Set by `android-control task run` (and the control page's agent) for the command it starts; not set by hand.

| Variable | What it holds |
| --- | --- |
| `ANDROID_CONTROL_TASK_TOKEN` | The task's token: requests carrying it act as part of the task |
| `ANDROID_CONTROL_TASK_ID` | The task's id |
| `ANDROID_CONTROL_MCP_URL` | The viewer's MCP endpoint for the task |

## Build time

Read when building (`option_env!`), for whoever publishes releases.

| Variable | What it holds |
| --- | --- |
| `ANDROID_CONTROL_RELEASE_REPO` | `owner/name` of the GitHub repository whose releases the build installs |
| `ANDROID_CONTROL_RELEASE_PUBKEY` | The Ed25519 public key(s) release signatures are checked against |
| `ANDROID_CONTROL_RELEASE_TAP` | The Homebrew tap (`owner/tap`) updates come from, optional |

## Diagnostics

For measurements in tests run with `--ignored` only.

| Variable | What it holds |
| --- | --- |
| `ACTL_RECORDING` | A directory of recorded frames (`<ms>.jpg`) for the encoder measurement |
| `ACTL_QPS` | The H.264 quality values to measure, comma-separated |
