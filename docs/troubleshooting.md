# Troubleshooting

Start with these two commands:

```bash
android-control status    # device and daemon state, recent log lines
android-control doctor    # checks each layer in order and prints a fix for every failure
```

Messages are English by default and Chinese with `ANDROID_CONTROL_LANG=zh`. The English wording is quoted below so you
can match it. Settings live in `~/.config/android-control/env` ([configuration](configuration.md)); after editing it
run `android-control service restart`.

## States

`status` shows the device state on its first line.

| State | Message (shortened) | What to do |
|---|---|---|
| Absent | "Phone not connected" | Connect it with a data cable and turn on USB debugging; see below |
| Needs trust | "Not authorized: tap Allow on the Allow USB debugging? prompt" | Unlock the phone and tap Allow |
| Offline | "adb reports the device as ..., so it can't be used for now" | Replug the cable; `adb kill-server` |
| Preparing | "Preparing the phone" or "Preparing the phone failed, retrying later: ..." | Wait; retries start at 15 s and double up to 300 s. Unlock the phone; see scrcpy-server below |
| Ready | "Ready" | |
| Claimed elsewhere | "This device is controlled by the instance ..." | Another named instance holds it; it is let go when that instance stops or you remove it |
| Needs selection | "With named instances the default instance only controls the device selected for it" | `android-control select <serial>` |

## Device not listed

`doctor` prints "adb lists no device" or "No Android device on USB". Check in this order:

- **USB debugging is off.** The host cannot read this setting: a phone with it off is simply missing from adb's list.
  On the phone: Settings, About phone, tap Build number 7 times, then Developer options, USB debugging. Replug.
- **Cable.** Some cables only charge. Try another cable or port, and set the USB mode to file transfer if the phone asks.
- **adb not found.** "adb not found: install the Android SDK Platform-Tools, or point ACTL_ADB at it." On macOS:
  `brew install --cask android-platform-tools`. When adb is not on `PATH` for the service, set `ACTL_ADB` in the
  settings file.
- **adb server unreachable.** "Can't reach the adb server": run `adb kill-server && adb start-server`. If its port is
  taken, set `ANDROID_ADB_SERVER_PORT`.
- **Linux permissions.** adb shows "no permissions": install the udev rules
  (`sudo apt install android-sdk-platform-tools-common`), add your user to the `plugdev` group and replug.
- **Wrong device selected.** With `ANDROID_SERIAL` set, or after `android-control select <serial>`, only that device is
  used and it counts as offline when absent. Change or clear it with `android-control select auto`; remove
  `ANDROID_SERIAL` from the settings file if it is there.

## Unauthorized

The phone shows "Allow USB debugging?" and the state is "Not authorized". Unlock the phone, tick "Always allow from this
computer" and tap Allow. A notification is sent for this event when notifications are set up. If no prompt appears, use
"Revoke USB debugging authorizations" in Developer options and replug the cable. The setup guide waits for the prompt
and tells you when it times out.

## Offline

adb lists the phone as `offline`. Replug the cable; if it persists, `adb kill-server` and retry. A phone that is booting,
or in a state such as `authorizing` or `recovery`, shows as "adb reports ... which can't be used now": boot it normally
and wait. After 3 failed device-list rounds in a row (about 30 s) the daemon counts the device as gone. A notification
is sent after `OFFLINE_ALERT_MIN` minutes (default 10; `0` never) and again when the phone is back.

## No element tree

"This screen has no readable elements (it never goes idle: a video, an animation or a game); use screenshots and
coordinates instead."

`uiautomator dump` waits for the screen to go idle and gives up after about 10 seconds ("could not get idle state").
That is a property of Android, not a fault: video players, games, animated wallpapers and live screens never go idle.
Use `android_screenshot` and `android_tap` with coordinates (zoom into small targets with a region). Retry on a still
screen. `doctor` reports this as a warning, not a failure.

If the tree cannot be read even on a still screen, `doctor` says "Can't read the element tree": unlock the phone; some
phones (Xiaomi and others) also need "USB debugging (Security settings)" allowed in Developer options.

## scrcpy-server cannot be fetched

Symptoms: `doctor` shows "No scrcpy-server, and downloading it isn't allowed yet", "Downloading scrcpy-server failed",
the log says "Live video, non-ASCII typing and app names need scrcpy-server, which isn't allowed to be downloaded yet"
or "Couldn't get scrcpy-server (...), retrying later", or `android_status` shows "adb shell (no scrcpy-server: ...)".

- Nothing is downloaded until you allow it: pick "Download it from the official release" in the setup guide's
  scrcpy-server step (`android-control setup --reconfigure`; its default, "Not now", downloads nothing), or set `ACTL_SCRCPY_SERVER=auto` in `~/.config/android-control/env` and
  restart the daemon. Unset, only a jar fetched before is used.
- With `auto`, the pinned release (v5.0.1) is downloaded once from the official scrcpy GitHub release into `scrcpy/` in
  the data directory and checked against a pinned SHA-256. Behind a firewall set `HTTP_PROXY` and `HTTPS_PROXY` (the
  setup guide's proxy step writes them).
- Offline: download `scrcpy-server-v5.0.1` yourself and set `ACTL_SCRCPY_SERVER=/path/to/scrcpy-server-v5.0.1`. A named
  file is used as is, without a checksum check, and it must be that exact version: the protocol is not compatible across
  versions.
- To never use it: `ACTL_SCRCPY_SERVER=off` (or the setup guide's scrcpy-server step); a jar fetched before is then not
  used either. Everything except live video, the live finger, non-ASCII typing and app display names then still works.
- "Opening a scrcpy session failed ... ago": see daemon.log; on some phones (Xiaomi and others) it needs "USB debugging
  (Security settings)". The session is tried again later. "The scrcpy session broke, the action may or may not have
  reached the phone; take a screenshot first" means the action may have happened: look before repeating it.

## Non-ASCII text cannot be typed

"This text has characters adb's input can't type (non-ASCII, emoji...); they are pasted through the scrcpy session, and
there is no scrcpy-server now. Run android-control doctor to see why. Plain ASCII can still be typed."

`adb shell input text` handles ASCII only, so other text goes through the clipboard of a scrcpy session. Get
scrcpy-server working (previous section). Also tap the field first: "No text field has focus" means nothing was typed.
When the text typed does not read back correctly, the tool types missing trailing characters again; if it still does not
match, it reports an error and does not press Enter. Type shorter pieces when an app rewrites the field while you type.

## Auto-unlock is disabled

"The phone is locked; auto-unlock was disabled after an earlier failure. Unlock it by hand, check the passcode, then run
android-control unlock-reset." A notification "auto-unlock failed and was disabled" comes with it.

Auto-unlock submits the stored PIN or password once. If the phone is still locked afterwards, or an error happened while
typing it, auto-unlock is turned off for that device so a wrong passcode is never entered twice. To recover: unlock the
phone by hand, check or set the stored passcode with `android-control passcode set`, then
`android-control unlock-reset` (`--device <serial>` for another device). Other messages:

- "The phone is locked and no passcode is configured; unlock it by hand": run `android-control passcode set` or unlock
  yourself.
- "Auto-unlock only supports a PIN or password of at least 4 printable ASCII characters; a pattern lock can't be entered
  automatically".
- "The lock screen didn't go away when dismissed (no passcode was entered)": unlock by hand.
- "The phone asks for the SIM card's PIN (or PUK), so the passcode wasn't typed": unlock the SIM by hand; the phone's
  passcode would count as a wrong SIM PIN there.
- "Error while entering the passcode (...); the result can't be confirmed": typing failed or the lock state couldn't be
  read afterwards. The passcode may or may not have been taken, so auto-unlock stays disabled; the message never
  contains the passcode, only what kind of step failed.
- "The auto-unlock disabled records aren't in order ... every device is disabled for now" (in `doctor`): see daemon.log
  and restart the daemon once the data directory is writable.

## Known limitations

- **Lock state comes from `dumpsys` only.** When its answer doesn't positively say whether the screen is on and the
  keyguard showing (a ROM that prints neither known key, a `dumpsys` that fails), the state counts as unreadable, never
  as unlocked: `status` says "lock state unknown (this phone's dumpsys format isn't recognised)" and still reports the
  phone as ready with its foreground app and screen size, `doctor` and the event log say auto-unlock won't run, and
  nothing is woken or typed by auto-unlock. What could land on a lock screen as an unlock attempt then needs the
  element tree to positively show the app in front: the read is complete, a window of the foreground app is in it,
  nothing of SystemUI (or a keyguard package) is in it besides the status bar, the navigation bar and the keyboard, no
  other package's input field is focused, and for typing the focused field is the foreground app's.

  | Screen | Typing, replacing text, Enter | Taps, swipes | Screenshots, reading elements, launching, Home/Back/Recents |
  |---|---|---|---|
  | Lock screen likely (keyguard ids, or SystemUI only) | refused | refused | work |
  | Positively the foreground app (for typing: its focused field) | work | work | work |
  | A tree that shows neither (mixed, cut short, a field of another package) | refused | refused | work |
  | No tree at all (games, video) | refused | work | work |

  The control page's own finger is never refused. Unlock such a phone by hand. After the passcode was submitted, an
  unreadable state leaves auto-unlock disabled. A phone whose lock state is read never goes through these rules.
- **Screens the keyguard keys don't describe.** A SIM PIN/PUK screen is recognized (`mSimSecure`) and gets no
  passcode. Factory reset protection (the setup wizard asking for the previous Google account) and the "enter password
  to start Android" screen of full-disk encryption (Android 9 and older) aren't a keyguard: `dumpsys` reports no
  keyguard (nothing is typed) or nothing usable (unreadable, nothing is typed). Unlock those by hand.
- **Non-ASCII text goes through the clipboard.** Text `input` can't type (other scripts, emoji) is put on the phone's
  clipboard through the scrcpy session and pasted; the previous clipboard is put back afterwards, best effort. For that
  moment a keyboard with clipboard history (Gboard, SwiftKey…) can keep it. Don't type secrets that way; the lock screen
  passcode never is (it's printable ASCII, typed with `input`).
- **Coordinates are rounded.** Points become whole pixels on the phone, and pixels whole points in the tree: a position
  can be off by up to about 0.4% of the screen (a pixel or two).

## The control page shows pictures instead of video

The page prefers the phone's own H.264 video from scrcpy-server and falls back to screenshots (about 3 per second):

- no scrcpy-server for this phone: "The live screen needs scrcpy-server, which isn't ready yet (run android-control
  doctor to see why)": see "scrcpy-server cannot be fetched";
- the browser cannot decode H.264 (WebCodecs): this includes an `http://` page opened at a network address; use HTTPS
  (`--lan` turns it on) or `http://127.0.0.1`;
- the page lost the stream and retries. "Low-bandwidth mode" in the page lowers the bit rate from 6 to 2 Mbit/s.

## Actions

- **"The daemon is busy and this action waited in the queue for more than 30 seconds, so it was dropped":** an action waited more than 30 seconds for the device, so it was
  dropped instead of tapping a changed screen. Take a screenshot and try again.
- **Taps do nothing:** a system dialog may cover the screen; the tool result says so. Dismiss it with
  `android_tap_element`. Or the app ignores `input tap` and wants the live finger: get scrcpy-server working.
- **"Screen just rotated (coordinates for A x B, now C x D): look at the screen again":** take a new screenshot.
- **Text went into the wrong field:** `android_type_text` types into whatever has focus, and tapping a field raises the
  keyboard and shifts the layout, so a tap at coordinates read earlier can land elsewhere. The result names the field
  the text went into; check it. Tap fields with `android_tap_element`, and pass `field` (for example `password`) to
  `android_type_text`, especially in `android_batch`: it types nothing when another field has focus.
- **The MCP client cannot connect** ("connection closed"): the MCP process ended or could not start. Reconnect from the
  client (in Claude Code, `/mcp`) and check the registered command with `android-control mcp-config`. After an upgrade,
  reconnect too: a running MCP process keeps the old tool list.
- **"AI task ... is operating this device ... To act yourself, take it over or stop it first":** a task holds the phone;
  take over from the control page or with `android-control task takeover`, or stop the task.

## Daemon and service

- **Daemon restarted unexpectedly (`daemon` notification):** the daemon keeps a running marker in `run-state.json` and
  clears it on a clean shutdown. After a crash, a kill, or the 600-second watchdog (a request stuck for that long), the
  service manager restarts it and the new process logs the event and sends the notification (at most once per 30
  minutes during a crash loop).
- **Removed settings warning in `doctor`:** if the settings file still sets a variable the program no longer reads, remove the
  line and restart the service.
- **macOS:** run as your regular user, never with `sudo` (as root the Linux system paths are used).

## Logs

- Event log: `~/.local/share/android-control/logs/daemon.log` (rotates at 5 MB).
- Linux service: `journalctl --user -u android-control`.
- macOS service: `~/Library/Logs/android-control/daemon.log`.
- A daemon started by hand logs to its terminal.
- `android-control service status` shows which service is set up and whether the daemon runs.
- More detail: set `ACTL_LOG=debug` in the settings file and restart the service; remove it afterwards.

## Reporting a bug

Include the phone model and Android version, whether scrcpy-server is in use (`android_status`), how you built or
installed it, the host system (Linux or macOS) and the output of `android-control doctor`. Remove anything private
(serials, tokens, notification keys) first.
