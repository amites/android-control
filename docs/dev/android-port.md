# Android port: design notes

android-control is a port of [iphone-control](https://github.com/Derrors/iphone-control) (MIT) from iOS to Android.
The daemon, task control, MCP server, viewer, service and update code are kept; the device layer is new. This file
records the decisions every part of the port relies on.

## What replaced what

| iphone-control | android-control |
| --- | --- |
| usbmuxd (`Listen`, lockdown, pairing) | adb server on 127.0.0.1:5037, wire protocol spoken directly (`host:devices-l`, `host:track-devices-l`, `shell,v2`, `exec:`, `sync:`, `localabstract:`); the `adb` binary is only spawned to start the server |
| "Trust This Computer" | "Allow USB debugging?" (`unauthorized` in the device list) |
| Developer Mode, developer disk image | Developer options → USB debugging (cannot be read from the host: an unlisted device is simply absent) |
| WebDriverAgent, Apple ID, signing, re-signing | nothing: removed with `ictl-sign`, `ictl-wda`, `vendor/` |
| `remoteAXService` element tree (`ictl-ax`) | `uiautomator dump` XML → `actl_ui::Source::from_uiautomator` |
| HID session + HEVC media stream | scrcpy-server session (H.264 video + control socket), started with `app_process`, nothing installed |
| HID fallback | `input tap/swipe/keyevent/text` over adb shell: always available, slower (0.3–1 s per command) |
| Pasteboard paste for non-ASCII text | scrcpy `SET_CLIPBOARD` with paste |
| CoreDevice app launch / terminate | resolved launcher activity + `am start` (`monkey` on Android 6 and older), `am force-stop` |
| Web Inspector (`ictl-webinspector`) | Chrome DevTools protocol over `*_devtools_remote` abstract sockets |
| os_trace logs, crash reports | `logcat`, dropbox entries |
| `.ipa` install | `.apk` install (`cmd package install -S`) |
| UDID | adb serial (`ANDROID_SERIAL`, the variable adb itself reads) |
| bundle ID | package name |

## Coordinates

One unit everywhere above the device crate: **points = dp** (`pixels × 160 / density`). A 1080×2400 px phone at
420 dpi is 411×914 points, about what an iPhone reports, so the imaging code (screenshots scaled to the point size,
region zoom, thumbnails) and the element-tree geometry are unchanged, and a screenshot's pixels are tap coordinates.
`actl-device` works in physical pixels of the current orientation; the daemon multiplies by `Display::scale()` on the
way down and `Source::from_uiautomator(xml, scale)` divides on the way up.

Android reports coordinates in the current orientation and `input`/scrcpy take them the same way, so the iOS
"convert to portrait for HID" step is gone. Rotation is only reported (viewer, `DisplayGeometry`).

## Device states

`Absent` → `NeedsTrust` (unauthorized) / `Offline` → `Preparing` (reading display, pushing scrcpy-server) → `Ready`,
plus `ClaimedElsewhere` and `NeedsSelection` from multi-instance. The iOS-only states (`DeveloperModeOff`,
`NeedsUnlock`, `NeedsSigning`, `WdaStarting`, `NeedsAutomationPin`) are gone.

## Two ways to act

- **adb shell** (`Device::tap`, `swipe`, `press`, `type_ascii`): the baseline; works on every device.
- **scrcpy session** (`ScrcpySession`): opened lazily when the jar is available, kept while used or watched, closed
  after an idle period. Used for the viewer's live video and finger (down/move/up), for Unicode text, for app labels,
  and for taps and swipes while it is open (no process start per action).

If scrcpy-server can't be had (no download, unsupported phone), everything except live video, the live finger,
non-ASCII typing and app labels still works.

## scrcpy-server

A pinned release, fetched once into `<data>/scrcpy/` from the official GitHub release and checked against a pinned
SHA-256, but only with the user's consent. `ACTL_SCRCPY_SERVER` decides ([`actl_device::ServerSource`], passed to
`actl_device::ensure_scrcpy_server` explicitly so no caller can download by accident):

| Value | Jar used | Network |
| --- | --- | --- |
| unset | one fetched before, if it verifies (`cached_scrcpy_server`) | never |
| `auto` | the cached one, else the pinned release downloaded and verified | once, when not cached |
| a path | that jar, as is (not verified) | never |
| `off` | none, not even a cached one | never |

The first-run guide's scrcpy-server step writes `auto` (download), the path (local jar) or `off` (decline); its
default is "Not now", which writes nothing (unset: no download, and the guide asks again next time), so the download is
always picked deliberately. Someone who skips the guide gets no download. The daemon says once in its event log when the jar is withheld (declined, or not
allowed yet) and checks the cache again quietly with its back-off (another instance may have fetched it into the shared
directory); `doctor` tells off / no phone yet / not allowed yet / being looked for or fetched / allowed but the
download failed / ready apart. A jar from the cache or a download is a pinned `actl_device::JarFile`: the bytes read for
each push are checked against the pinned SHA-256 again, so a file swapped in the data directory after it was verified is
refused and never pushed (a local jar named by the user is used as it is). It is Apache-2.0, not
linked: pushed to `/data/local/tmp` and run on the phone.

## Lock screen and auto-unlock

Lock state comes from `dumpsys` (`Device::lock_state`), not from the element tree. Auto-unlock (off by default) wakes
the phone, dismisses the keyguard and, on a secure one, types the stored PIN or password **once**; if the phone is
still locked, auto-unlock is disabled for that device until `android-control unlock-reset` (the durable per-device
records of `actl-unlock` are kept from the original). Pattern locks are not supported.

- `lock_state` succeeds only on positive evidence: a known wakefulness value (`Awake`/`Asleep`/`Dozing`/`Dreaming`; any
  other value is unreadable) or display power line from `dumpsys power` AND a keyguard key with a `true`/`false` value
  from `dumpsys window policy`. Only a strong key (`showing=`, `mIsShowing=`, `mShowingLockscreen=`,
  `isKeyguardShowing`, `mKeyguardShowing`) can say "unlocked"; the weak `mDreamingLockscreen=` can only confirm locked.
  Anything else is `DeviceError::Refused`, never "unlocked". Before anything is touched an unreadable state is
  `Outcome::StateUnknown`: nothing is woken, dismissed or typed (passcode configured or not); after the submit it is no
  answer, and the attempt stays uncertain (the disabled record stays).
- On a phone whose lock state is unreadable (its `dumpsys` format isn't recognised) the daemon degrades, it doesn't
  fail: `status` reports Ready with the foreground app and screen size and `locked: null` ("lock state unknown"),
  `doctor` says what that means, and the event log says it once per connection. `press_button lock` goes by
  `Device::screen_awake` (`dumpsys power` alone): it presses power only when the screen is on and presses nothing when
  that can't be told either. A read-only element read (`keep_locked`) goes ahead. Actions that could feed a keyguard
  follow `tools::unknown_lock_policy`, with the element tree judged against the foreground package
  (`actl_ui::keyguard_look`, fail-closed) as the second opinion, else SystemUI in front: text, `replace_text` and Enter
  run only on positive evidence (complete read, a window of the foreground app, no SystemUI or keyguard-package node
  besides the status and navigation bars and the IME, no other package's focused field, and the focused field the
  foreground app's); taps and swipes need the same evidence minus the focused field, except that with no tree at all
  (games, video) they run; everything else runs. A PIN pad takes typed
  text and taps as attempts, and enough wrong ones lock the phone out. The control page's own finger is a person's and
  isn't held to it.
- `mSimSecure=true` (a SIM asking for its PIN/PUK) stops before anything is typed (`UnlockError::SimLocked`).
- The passcode is typed with `Device::type_secret`: errors and log lines name the step only, the command's output is
  dropped unread (`input` echoes its arguments in its usage error), and the unlock crate shows only an error's kind
  (`ScreenErrorKind`), never its text, in its errors and in the disabled record.

## MCP tools

The same 19 tools as `android_*`, with `android_press_button` gaining `back`, `recents` and `enter`. Developer tools
(`ANDROID_CONTROL_DEV_TOOLS=1`): `android_app_logs`, `android_crash_reports`, `android_install_app` (APK),
`android_uninstall_app`, `android_web_targets`, `android_web_eval`, `android_record_start`, `android_record_stop`,
`android_set_permission`. `android_wait_for_device` waits on the daemon's published state snapshot (no lock, no adb
polling). Recording runs as a detached `sh` loop on the phone (`actl_device::record`), so its state lives in
`/data/local/tmp/android-control-rec/` and `android_record_stop` works after a reconnect or a daemon restart.

## Language

Texts stay bilingual in place (`tr!("中文", "English")`); the default is English (`ANDROID_CONTROL_LANG=zh` for
Chinese).
