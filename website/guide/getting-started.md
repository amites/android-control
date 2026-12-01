# Getting Started

Build the program, turn on USB debugging on the phone, plug it in, run `android-control` and follow the guide. The steps are the same on Linux and a Mac.

## You need

- A host: Linux or macOS, used as your regular user
- [Rust](https://rustup.rs) 1.89 or later and a C compiler, to build it (there are no prebuilt packages yet)
- `adb` from the Android SDK Platform-Tools
- An Android phone or tablet and a cable that carries data
- Internet access from the host only if you choose to download scrcpy-server or use notifications (the guide asks for a proxy if you need one)

::: warning One phone, one owner
android-control shares the adb server with other tools, which is fine for looking (`adb devices`, `adb logcat`). Don't drive the same phone from another automation tool (Appium, a second android-control daemon, scrcpy's own client) while android-control controls it.
:::

## 1. Build and install {#install}

```bash
git clone https://github.com/amites/android-control && cd android-control
cargo install --path apps/android-control --locked   # installs ~/.cargo/bin/android-control
```

Install `adb` first if you don't have it: `brew install --cask android-platform-tools` on macOS, `sudo apt install adb` on Debian and Ubuntu, or your distribution's `android-tools` package. Details, Linux USB permissions and other ways to build are in [Build from Source](../deploy/source).

::: tip Why `cargo install`
The background service and the MCP registration remember the program's path. `~/.cargo/bin/android-control` stays put when you rebuild; `target/release/android-control` works too, but then keep that checkout where it is.
:::

## 2. Turn on USB debugging {#usb-debugging}

On the phone:

1. *Settings → About phone*: tap *Build number* 7 times until it says you are now a developer (it may ask for the lock screen PIN).
2. *Settings → System → Developer options* (on some phones under *Additional settings*): turn on *USB debugging*.
3. Connect the phone to the computer with a data cable.

Some phones (Xiaomi and others) also need *USB debugging (Security settings)* turned on before input or scrcpy-server works.

## 3. Run android-control {#first-run}

[![First-run setup: build the binary, turn on USB debugging on the phone, then run android-control: language, proxy, background service, connect the phone and allow USB debugging, choose where scrcpy-server comes from, optional auto-unlock and notifications, and register the MCP server with Claude Code or Codex](/diagrams/setup-flow-en-light.svg){.light-only}](../diagrams/setup-flow-en-light.svg){.light-only target="_blank"}
[![First-run setup: build the binary, turn on USB debugging on the phone, then run android-control: language, proxy, background service, connect the phone and allow USB debugging, choose where scrcpy-server comes from, optional auto-unlock and notifications, and register the MCP server with Claude Code or Codex](/diagrams/setup-flow-en-dark.svg){.dark-only}](../diagrams/setup-flow-en-dark.svg){.dark-only target="_blank"}

In a terminal, as your regular user (never with `sudo`):

```bash
android-control
```

The first time, it walks you through setup step by step. Steps that are already done are skipped; if you stop halfway (Esc or Ctrl-C), running `android-control` again picks up where you left. It needs an interactive terminal.

| Step | What you do |
|---|---|
| Language | Pick 中文 or English (English is the default) |
| Proxy | Enter a proxy URL if GitHub or Telegram is slow to reach directly, e.g. `http://127.0.0.1:7890`; it is used for the scrcpy-server download and notifications |
| Background service | If no service is set up yet, press Enter to set one up and start it: launchd on macOS, a systemd user service on Linux. Or run `android-control daemon` in another terminal |
| Phone: connecting | If adb doesn't see the phone, the guide shows the USB debugging steps above and waits |
| Phone: allowing USB debugging | On the phone, "Allow USB debugging?": unlock it, tick *Always allow from this computer* and tap *Allow* |
| Phone: getting ready | The daemon reads the display; a few seconds |
| scrcpy-server | Choose where it comes from: *Not now* (the default: nothing is downloaded and the guide asks again next time), *Download it from the official release*, *Use a jar already on this machine*, or *Don't use it* |
| Auto-unlock (optional) | Enter the lock screen PIN or password if you want it; see [Auto-unlock](./auto-unlock) |
| Notifications (optional) | Pick Bark or Telegram and enter the key or token; a test message is sent. See [Notifications](./notifications) |
| MCP registration | If Claude Code or Codex is found, press Enter to register with it |

You're finished when it says *All set*. Settings are saved in `~/.config/android-control/env`; see [Configuration](./configuration#settings-file).

::: tip Should I download scrcpy-server?
Without it everything works through plain adb, but the control page shows screenshots instead of video, non-ASCII text can't be typed and app names show as package names. With it, the pinned release (v5.0.1, Apache-2.0) is downloaded once from scrcpy's GitHub releases, checked against a pinned SHA-256, and pushed to `/data/local/tmp` on the phone when needed. See [Configuration](./configuration#scrcpy-server).
:::

From then on, `android-control` just shows the status, and starts the daemon first if it isn't running. To change a setting, run `android-control setup --reconfigure` and pick the part to set up again; see [CLI](./cli#setup).

## 4. Try it

Open a new Claude Code or Codex session and say:

> Open Settings on the Android phone and tell me which Android version it runs.

The agent will use `android_launch_app`, `android_tap_element`, `android_list_elements` and friends. Other clients: [Connect an AI Client](./mcp-clients).

You can also watch and control the phone in a browser, or hand tasks to a local Claude Code or Codex there:

```bash
android-control viewer          # the control page, on http://127.0.0.1:8200
android-control viewer token    # in another terminal: open the link it prints to log in
```

The page needs a login, on this machine too; a browser stays logged in for 30 days. The local network, read-only tokens and use from other machines: [Viewer and Remote Use](./remote).

## Checking on it

```bash
android-control status   # device and daemon state, adb shell or scrcpy, recent log
android-control doctor   # layer-by-layer checks with a fix for each failure
```

Something wrong? See the [FAQ](../troubleshoot/faq).

## Uninstall

```bash
android-control service viewer uninstall   # if you set up the viewer's service
android-control service uninstall          # stop and remove the background service
claude mcp remove android -s user          # and/or: codex mcp remove android
cargo uninstall android-control
```

The settings in `~/.config/android-control` and the data directory `~/.local/share/android-control` (auto-unlock passcodes, viewer tokens, the scrcpy-server jar, task history) stay; delete them if you no longer need them. On the phone, *Revoke USB debugging authorizations* in Developer options forgets this computer. scrcpy-server was never installed, but its jar stays in `/data/local/tmp`; remove it with `adb shell rm /data/local/tmp/android-control-scrcpy-server-v5.0.1.jar`.
