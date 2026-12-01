# Configuration

Everything is configured with environment variables, and all of them are optional: an empty value means the default.

## Settings file {#settings-file}

Settings go in `~/.config/android-control/env`, one `KEY=value` per line, mode 0600 (it holds notification secrets: don't commit or share it). The first-run guide of `android-control` and `android-control setup --reconfigure` write it for you; you can also edit it by hand. The template, with a comment on every entry, is [`packaging/env.example`](https://github.com/amites/android-control/blob/main/packaging/env.example) in the repository.

The daemon reads the file when it starts, and so does every other command (`notify-test`, `mcp-config`, the `mcp` server the AI client starts) except `completions`, so there is no need to load it into your shell first. A variable that is already in the environment wins, so a value you set on the command line overrides the file.

After editing it by hand, restart the daemon:

```bash
android-control service restart
```

## Basics and MCP

| Variable | Default | Meaning |
|---|---|---|
| `ANDROID_CONTROL_LANG` | `en` | Language of tool descriptions and results, CLI output, logs and notifications: `en` or `zh`. The MCP server and the CLI send their own setting with each request; logs and notifications follow the daemon's |
| `ANDROID_CONTROL_DEV_TOOLS` | off | `1` adds the nine [developer tools](./tools#developer-tools-opt-in): logcat, crash reports, APK install, uninstall, web targets, screen recording (start and stop), permission grant and revoke and JavaScript in web pages. Read [Security](./security#developer-tools) first |
| `ANDROID_CONTROL_INSTANCE` | empty | Like `--instance`: the named [instance](./instances) the CLI and the MCP server use; without it, the default instance |
| `HTTP_PROXY` / `HTTPS_PROXY` | direct | Proxy for downloading scrcpy-server and sending notifications. `NO_PROXY` as usual |

The AI client starts the MCP server, and variables set in its registration win over the settings file. The guide and `android-control mcp-config` put `ANDROID_CONTROL_LANG` and `ANDROID_CONTROL_DEV_TOOLS=1` into the registration command, so after changing either one, register again (`android-control setup --reconfigure`, MCP registration) and open a new session.

## Device and adb

| Variable | Default | Meaning |
|---|---|---|
| `ANDROID_SERIAL` | automatic | Pin the device to control, by adb serial (see `adb devices`). Unset, the controlled device is kept until it disconnects, and you can switch with `select` or the `android_select_device` tool; set, switching is refused. adb itself reads the same variable |
| `ACTL_ADB` | `adb` on `PATH`, then the usual SDK locations | The `adb` binary used to start the adb server. Set it when the service can't find `adb` on its `PATH` |
| `ANDROID_ADB_SERVER_PORT` | `5037` | adb's own variable: the adb server's port on 127.0.0.1 |
| `OFFLINE_ALERT_MIN` | `10` | Notify after the phone has been offline this many minutes; `0` never notifies |

The usual SDK locations are `$ANDROID_HOME/platform-tools`, `$ANDROID_SDK_ROOT/platform-tools`, `~/Library/Android/sdk/platform-tools`, `~/Android/Sdk/platform-tools`, `/opt/homebrew/bin` and `/usr/local/bin`.

## scrcpy-server {#scrcpy-server}

`ACTL_SCRCPY_SERVER` decides where scrcpy-server comes from. Nothing is downloaded unless you choose it.

| Value | Jar used | Network |
|---|---|---|
| unset (the default) | One fetched before, in `scrcpy/` in the data directory, if its SHA-256 still matches | Never |
| `auto` | The one fetched before; otherwise the pinned release (v5.0.1) is downloaded once from scrcpy's GitHub releases and checked against a pinned SHA-256 | Once, when not fetched yet |
| a path | That local jar, used as it is (not checked); it must be exactly v5.0.1, since the protocol changes between versions | Never |
| `off` | None, not even one fetched before | Never |

The guide's scrcpy-server step writes `auto` (download), the path (local jar) or `off` (don't use it); its default, *Not now*, writes nothing. Without scrcpy-server the live picture, the live finger, non-ASCII typing and app display names aren't available; everything else works through `adb shell`. A downloaded jar is checked again each time it is pushed to the phone, so a file swapped in the data directory is refused.

## Control page {#viewer}

| Variable | Default | Meaning |
|---|---|---|
| `ANDROID_CONTROL_VIEWER_PORT` | `8200` | The viewer's port, like `viewer --port` (the viewer service reads it too) |
| `ANDROID_CONTROL_VIEWER_LAN` | off | `1` opens the viewer to the local network too, like `viewer --lan`, over HTTPS there |
| `ANDROID_CONTROL_VIEWER_LAN_HOSTS` | empty | With `--lan`, more host names the page answers to, comma-separated, like `--lan-host` |
| `ANDROID_CONTROL_VIEWER_TLS` | `auto` | The viewer's HTTPS, like `--tls`: `auto` turns it on when open to the network or given a certificate; `on`, `off`. `http://127.0.0.1` on this machine always works |
| `ANDROID_CONTROL_VIEWER_TLS_CERT`, `ANDROID_CONTROL_VIEWER_TLS_KEY` | empty | The viewer's own certificate and key (PEM), like `--tls-cert`, `--tls-key`; without them a self-signed one made on this machine |
| `ANDROID_CONTROL_VIEWER_MCP` | `on` | MCP over HTTP on the viewer's port (`/mcp`), like `--mcp`; `off` turns it off |

## Another machine

| Variable | Default | Meaning |
|---|---|---|
| `ANDROID_CONTROL_URL` | empty | Like `--url`: another machine's viewer, for `mcp` and `task` |
| `ANDROID_CONTROL_CA` | empty | Like `--ca`: trust this certificate (the other machine's self-signed `viewer-tls/cert.pem`) |
| `ANDROID_CONTROL_VIEWER_TOKEN` | empty | The login token for that viewer (shown there by `android-control viewer token`). It isn't passed to the command `task run` starts |

`task run` (and the control page's agent) sets `ANDROID_CONTROL_TASK_TOKEN`, `ANDROID_CONTROL_TASK_ID` and `ANDROID_CONTROL_MCP_URL` for the command it starts; you don't set them by hand.

## Notifications

| Variable | Default | Meaning |
|---|---|---|
| `TG_BOT_TOKEN`, `TG_CHAT_ID` | empty | Telegram bot token and the chat to send to |
| `BARK_SERVER` | `https://api.day.app` | Bark server |
| `BARK_KEY` | empty | Bark device key |

See [Notifications](./notifications).

## Directories and control socket {#directories-and-control-socket}

| Variable | Default | Meaning |
|---|---|---|
| `ACTL_DATA_DIR` | `$XDG_DATA_HOME/android-control`, i.e. `~/.local/share/android-control` (root: `/var/lib/android-control`) | Data directory, like `--data-dir` |
| `ACTL_SOCKET` | `$XDG_RUNTIME_DIR/android-control/ctl.sock`; without `XDG_RUNTIME_DIR` (macOS) `ctl.sock` in the data directory (root: `/run/android-control/ctl.sock`) | The daemon's control socket, like `--socket` |
| `ACTL_LOG` | `info` | Log level, in tracing's EnvFilter syntax, e.g. `info,actl_device=debug` |

The daemon, the CLI and the MCP server must use the same data directory and socket. Running as root isn't recommended.

## Build time

These are read when building, not at run time; they matter only to whoever publishes releases.

| Variable | Meaning |
|---|---|
| `ANDROID_CONTROL_RELEASE_REPO` | `owner/name` of the GitHub repository whose releases the build installs |
| `ANDROID_CONTROL_RELEASE_PUBKEY` | The Ed25519 public key(s) release signatures are checked against |
| `ANDROID_CONTROL_RELEASE_TAP` | The Homebrew tap updates come from, optional |

A build without the first two has no release channel: `android-control update` says so and never contacts anything. See [CLI](./cli#updates).
