# What is android-control?

android-control lets an AI agent such as Claude use a real Android phone or tablet that is plugged into a Linux machine or a Mac: look at the screen, read the element tree, tap, swipe, type, press Back, open apps, like a person holding the phone.

It works as a set of [MCP](https://modelcontextprotocol.io) (Model Context Protocol) tools, so any MCP client (Claude Code, Codex, Claude Desktop, Cursor and others) can use it directly.

The core is device control: a long-running daemon owns the phone and keeps serving with the browser's control page closed. The control page and remote access are optional; see [Viewer and Remote Use](./remote).

## What you can do with it

- Let an agent get things done on the phone: look things up, fill in forms, change settings.
- Test your own app or website on a real device, with logcat, crash reports and WebView JavaScript available as [developer tools](./tools#developer-tools-opt-in).
- Turn a spare Android phone into a device you can script, locally or from another machine.
- Watch and act on the phone from a control page in the browser, or hand tasks to a local Claude Code or Codex there and pause, take over or confirm each step.

## How it works

[![Architecture: AI clients start android-control mcp over stdio, and the optional control page serves browsers and remote agents over HTTPS; both talk to the daemon over a Unix socket. The daemon talks to the adb server, which reaches the phone over USB: adb shell commands for the element tree, screenshots and input, and the optional scrcpy-server for live video and a live finger](/architecture-light.svg){.light-only}](../architecture-light.svg){.light-only target="_blank"}
[![Architecture: AI clients start android-control mcp over stdio, and the optional control page serves browsers and remote agents over HTTPS; both talk to the daemon over a Unix socket. The daemon talks to the adb server, which reaches the phone over USB: adb shell commands for the element tree, screenshots and input, and the optional scrcpy-server for live video and a live finger](/architecture-dark.svg){.dark-only}](../architecture-dark.svg){.dark-only target="_blank"}

- A **daemon** runs all the time and is the only process that talks to the phone. It speaks the adb server's wire protocol directly (the `adb` binary is only started to bring the server up) and learns about plugging and unplugging from adb's device tracking.
- The **MCP server** is started by the AI client on demand, as a thin client that forwards tool calls to the daemon over a local Unix socket.
- On the phone it uses what Android already has:
  - the element tree comes from `uiautomator dump`;
  - screenshots, taps, swipes, key events and ASCII typing go through `adb shell` (`screencap`, `input`);
  - apps are started through their launcher activity with `am start` (`monkey` on Android 6 and older) and stopped with `am force-stop`; the lock state is read from `dumpsys`.
- **scrcpy-server** (optional) is the server half of [scrcpy](https://github.com/Genymobile/scrcpy), pinned to v5.0.1 and checked against a pinned SHA-256. It is pushed to `/data/local/tmp` and run with `app_process`; nothing is installed. It adds the live H.264 picture for the control page, a live finger (taps and swipes without starting a process per action), typing of non-ASCII text through the clipboard, and app display names. It is never downloaded unless you allow it; see [Configuration](./configuration#scrcpy-server).
- All coordinates are **points** (dp, `pixels × 160 / density`), the same as the pixels of a full-screen screenshot, so an agent can tap what it reads off a screenshot.

### With and without scrcpy-server

| | adb shell only | With scrcpy-server |
|---|---|---|
| Screenshots, element tree, Back/Home/Recents, apps, URLs | Yes | Yes |
| Taps and swipes | Yes, 0.3 to 1 s per command | Yes, through the live finger while a session is open |
| Typing | ASCII only | ASCII, plus any other text (Chinese, emoji) pasted through the clipboard |
| App names | Package names stand in | Display names |
| Control page picture | Screenshots, about 3 per second | The phone's own H.264 video |

`android_status` and `android-control doctor` say which path is in use, and why scrcpy-server isn't available when it isn't.

## Compatibility

| | |
|---|---|
| Host | Linux or macOS, as a regular user (not root). Built from source with Rust 1.89 or later; `adb` (Android SDK Platform-Tools) installed. No Windows |
| Phone | An Android phone or tablet, Android 7 or later (`doctor` warns below that), with Developer options and USB debugging on, connected with a cable that carries data |
| Account | None. No Google account, nothing signed, nothing installed on the phone |
| Verified on | Pixel 6 Pro, Android 17 (see the status below) |

Other models and Android versions should work but are untested; [reports](https://github.com/amites/android-control/issues) are welcome.

::: tip Output language
Tool texts, CLI output, logs and notifications are in English by default; `ANDROID_CONTROL_LANG=zh` switches them to Chinese. See [Configuration](./configuration).
:::

## Status and limitations {#status}

android-control is young: version 0.1.0, unreleased. There are no prebuilt packages; you [build it from source](../deploy/source).

**Verified on a real device** (Pixel 6 Pro, Android 17): `status` and `doctor`, screenshots, the element tree in portrait and landscape, tap by text, ASCII and Unicode typing, swipes, `android_scroll_collect`, launching apps, opening URLs, app display names, the control page's H.264 video (about half a second to the first picture) and its fallback to screenshots.

**Not yet exercised on a real device:** auto-unlock, the `lock` button, APK install, the WebView tools, rotating the phone while the video plays, and phones from other makers. They are covered by unit tests against fakes, not by a phone.

**Limits to know about:**

- **Pattern locks aren't supported** by [auto-unlock](./auto-unlock): only a PIN or password of 4 or more printable ASCII characters.
- **The lock state comes from `dumpsys`.** On a phone whose `dumpsys` output isn't recognised, the lock state counts as unknown, never as unlocked: auto-unlock doesn't run, and typing, Enter and taps that could land on a lock screen are refused unless the element tree positively shows the app in front. See [FAQ](../troubleshoot/faq#lock-state-unknown).
- **Non-ASCII text goes through the clipboard.** `adb shell input text` types ASCII only, so other text is put on the phone's clipboard through the scrcpy session and pasted; the previous clipboard is put back, best effort. Keyboards with clipboard history can keep it, so don't have an agent type secrets that contain non-ASCII characters.
- **The element tree needs an idle screen.** `uiautomator dump` waits for the screen to stop changing. Video, games, maps and animations never do: agents work from screenshots and coordinates there.
- **Makers differ.** Some phones (Xiaomi and others) also need *USB debugging (Security settings)* before input or scrcpy-server works; launchers, system dialogs and `dumpsys` output vary between makers and Android versions.
- **One device at a time per daemon.** A host can have several phones connected; one daemon controls one of them, see [Several Devices](./multi-device). To control several at once, add [instances](./instances).
- **The adb server is shared.** It listens on `127.0.0.1:5037` without authentication, as adb always does: every local user of the host can reach the authorized phones through it. See [Security](./security).

## Origin

android-control is a port of [iphone-control](https://github.com/Derrors/iphone-control) (MIT) from iOS to Android. The daemon, task control, MCP server, control page, service management and update code come from that project, and this site follows its documentation; the Android device layer is new. Credit for the original design and most of the code goes to its authors.

Next: [Getting Started](./getting-started).
