# FAQ

Start with these two commands; they explain most problems:

```bash
android-control status    # device and daemon state, recent log
android-control doctor    # checks each layer and prints a fix for every failure
```

## States

`status` shows the device state on its first line. The daemon checks every 10 seconds, and at once when adb reports a change, and moves on by itself once the cause is fixed.

| `status` shows | Meaning | What to do |
|---|---|---|
| Phone not connected | adb doesn't list the phone | Check USB debugging and the cable; see [below](#not-detected). With several devices, a selected device that isn't connected also shows this: run `select auto` or see [Several Devices](../guide/multi-device) |
| Not authorized: tap Allow on the Allow USB debugging? prompt | adb lists it as `unauthorized` | Unlock the phone, tick *Always allow from this computer* and tap *Allow* |
| adb reports the device as …, so it can't be used for now | `offline`, or booting, `recovery` and the like | Replug the cable; `adb kill-server`; boot the phone normally |
| Preparing the phone | Reading the display, looking for scrcpy-server | Wait, a few seconds |
| Preparing the phone failed, retrying later: … | Something failed while preparing | Read the error after the colon and run `doctor`. Retries start at 15 s and double up to 300 s |
| Ready | Everything works | |
| This device is controlled by the instance … | Another [instance](../guide/instances) holds the device's lease | Have that instance let go of it, or select another device for this one |
| With named instances the default instance only controls the device selected for it | Beside named instances the default one doesn't choose a device by itself | `android-control select <serial>` (not another instance's device) |

## The phone isn't detected {#not-detected}

`doctor` says "adb lists no device". Check in this order:

- **USB debugging is off.** The host can't read that setting: a phone with it off is simply missing from adb's list. Turn it on as in [Getting Started](../guide/getting-started#usb-debugging) and replug.
- **The cable.** Some cables only charge. Try another cable or port, and pick file transfer if the phone asks what the USB connection is for.
- **adb not found.** "adb not found: install the Android SDK Platform-Tools, or point ACTL_ADB at it." On macOS `brew install --cask android-platform-tools`, on Debian and Ubuntu `sudo apt install adb`. When the service doesn't find `adb` on its `PATH`, set `ACTL_ADB` in the settings file.
- **adb server unreachable.** "Can't reach the adb server": run `adb kill-server && adb start-server`. If its port is taken, set `ANDROID_ADB_SERVER_PORT`.
- **Linux permissions.** `adb devices` shows "no permissions": install the udev rules (`sudo apt install android-sdk-platform-tools-common`), add yourself to the `plugdev` group and replug; see [Build from Source](../deploy/source#linux).
- **Wrong device selected.** With `ANDROID_SERIAL` set, or after `select <serial>`, only that device is used. Change it with `android-control select auto`, and remove `ANDROID_SERIAL` from the settings file if it is there.

## No "Allow USB debugging?" prompt

Unlock the phone and replug the cable. If the prompt still doesn't come, tap *Revoke USB debugging authorizations* in Developer options and plug it in again. The setup guide waits for the prompt and says when it gives up.

## "This screen has no readable elements"

`uiautomator dump` waits for the screen to go idle and gives up after about 10 seconds. Video players, games, maps, animated wallpapers and live screens never go idle: that is Android, not a fault. Use `android_screenshot` and `android_tap` with coordinates (zoom into small targets with a region), or retry on a still screen. `doctor` reports this as a warning.

If the tree can't be read even on a still screen ("Can't read the element tree"), unlock the phone; some phones (Xiaomi and others) also need *USB debugging (Security settings)* in Developer options.

## No scrcpy-server

`doctor` says "No scrcpy-server, and downloading it isn't allowed yet" or "Downloading scrcpy-server failed", and `android_status` shows "adb shell (no scrcpy-server: …)".

- Nothing is downloaded until you allow it: run `android-control setup --reconfigure`, pick scrcpy-server, and choose *Download it from the official release*; or set `ACTL_SCRCPY_SERVER=auto` in the settings file and restart the daemon.
- Behind a firewall set `HTTPS_PROXY` (the guide's proxy step writes it).
- Offline: download `scrcpy-server-v5.0.1` from [scrcpy's releases](https://github.com/Genymobile/scrcpy/releases) yourself and set `ACTL_SCRCPY_SERVER=/path/to/scrcpy-server-v5.0.1`. It must be exactly that version.
- "Opening a scrcpy session failed": see `daemon.log`; some phones (Xiaomi and others) need *USB debugging (Security settings)*. The session is tried again later.
- "The scrcpy session broke, the action may or may not have reached the phone; take a screenshot first": look before repeating the action.

## Non-ASCII text can't be typed

"This text has characters adb's input can't type …": text other than ASCII is pasted through a scrcpy session, so get scrcpy-server working (above). "No text field has focus" means nothing was typed: tap the field first. If an app rewrites the field while you type, type shorter pieces.

## Auto-unlock is disabled

"The phone is locked; auto-unlock was disabled after an earlier failure." Unlock it by hand, check or save the passcode with `android-control passcode set`, then `android-control unlock-reset`. Other messages:

- "The phone is locked and no passcode is configured": unlock it yourself, or `passcode set`.
- "Auto-unlock only supports a PIN or password of at least 4 printable ASCII characters; a pattern lock can't be entered automatically".
- "The phone asks for the SIM card's PIN (or PUK), so the passcode wasn't typed": unlock the SIM by hand.
- "Error while entering the passcode (…); the result can't be confirmed": the passcode may or may not have been taken, so auto-unlock stays disabled.

See [Auto-unlock](../guide/auto-unlock).

## "Lock state unknown" {#lock-state-unknown}

The lock state comes from `dumpsys` only. When its output doesn't positively say whether the screen is on and the keyguard showing (a ROM that prints neither known key, a `dumpsys` that fails), `status` says "lock state unknown (this phone's dumpsys format isn't recognised)" and still reports the phone as ready. Auto-unlock doesn't run, and actions that could land on a lock screen as an unlock attempt need the element tree to positively show the app in front:

| Screen | Typing, replacing text, Enter | Taps, swipes | Screenshots, reading elements, launching, Home/Back/Recents |
|---|---|---|---|
| Lock screen likely (keyguard ids, or only SystemUI) | Refused | Refused | Work |
| Positively the foreground app (for typing: its own focused field) | Work | Work | Work |
| A tree that shows neither (mixed, cut short, another package's field) | Refused | Refused | Work |
| No tree at all (games, video) | Refused | Work | Work |

The control page's own finger is a person's and is never refused. Unlock such a phone by hand. If your phone shows this, a [report](https://github.com/amites/android-control/issues) with its model and Android version helps.

## AI clients

- **The MCP client can't connect** ("connection closed"): the MCP process ended or couldn't start. Reconnect from the client (in Claude Code, `/mcp`) and check the registered command with `android-control mcp-config`.
- **The tools are old after a rebuild**: a running MCP process keeps the old tool list. Reconnect, or start a new session.
- **"AI task … is operating this device … To act yourself, take it over or stop it first"**: a task holds the phone; take over on the control page or with `android-control task takeover <id>`, or stop the task.

## Actions

- **"The daemon is busy and this action waited in the queue for more than 30 seconds, so it was dropped"**: rather than tap a screen that changed meanwhile. Take a screenshot and try again.
- **Taps do nothing**: a system dialog may cover the screen; the tool result says so. Or the app ignores `input tap`: with scrcpy-server, taps go through the live finger instead.
- **"Screen just rotated (coordinates for A x B, now C x D): look at the screen again"**: take a new screenshot.
- **Text went into the wrong field**: `android_type_text` types into whatever has focus, and tapping a field raises the keyboard and shifts the layout, so a tap at earlier coordinates can land elsewhere. The result names the field the text went into. Tap fields with `android_tap_element`, and pass `field` (for example `password`) to `android_type_text`, especially in `android_batch`: it types nothing when another field has focus.
- **Coordinates are slightly off**: points become whole pixels on the phone and back, so a position can be off by up to about 0.4% of the screen.

## The control page

- **It asks for a login, or says the token is wrong**: every visit needs a token, from this machine too. Run `android-control viewer token` and open the link it prints. A replaced or removed token logs browsers out.
- **The browser warns about the certificate on the local network**: the certificate is self-signed. Compare the SHA-256 fingerprint with the one `android-control service status` (or the viewer at startup) prints, then go on; or use your own certificate. See [Viewer and Remote Use](../guide/remote#lan).
- **Pictures instead of video**: the page falls back to screenshots (about 3 per second) when there is no scrcpy-server for this phone, or when the browser can't decode H.264 with WebCodecs, which includes an `http://` page opened at a network address. Use HTTPS (`--lan` turns it on) or `http://127.0.0.1`.
- **The picture stutters on a slow link**: turn on *Low-bandwidth mode* on the page (6 to 2 Mbit/s).
- **Can't reach it from another machine**: the viewer needs `--lan`; only local-network and Tailscale addresses are let in; a proxy on the client needs this machine in `NO_PROXY`.

## Daemon and service

- **An unexpected daemon restart notification (`daemon`)**: the previous daemon crashed, was killed, or the watchdog restarted it after about 600 seconds stuck. Look at `status` and `logs/daemon.log`.
- **`doctor` warns about removed settings**: the settings file still sets a variable the program no longer reads. Remove the line and run `service restart`.
- **macOS**: run as your regular user, never with `sudo`.

## Logs

- Event log: `~/.local/share/android-control/logs/daemon.log` (rotates at 5 MB).
- Linux service: `journalctl --user -u android-control`.
- macOS service: `~/Library/Logs/android-control/daemon.log`.
- A daemon started by hand logs to its terminal.
- More detail: set `ACTL_LOG=debug` in the settings file and `service restart`; remove it afterwards.

## Reporting a problem

[Open an issue](https://github.com/amites/android-control/issues) with the phone model and Android version, whether scrcpy-server is in use (`android_status`), the host system (Linux or macOS), how you built it, and the output of `android-control doctor`. Remove anything private (serials, tokens, notification keys) first. Security problems: [report them privately](https://github.com/amites/android-control/security/advisories/new).
