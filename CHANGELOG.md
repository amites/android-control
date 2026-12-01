# Changelog

## Unreleased: 0.1.0

First version of android-control, a port of [iphone-control](https://github.com/Derrors/iphone-control) (MIT) from iOS
to Android. Checked on a Pixel 6 Pro (Android 17); other devices are not yet verified.

### New

- `android_wait_for_device` waits until the phone is connected and ready (default 60 s, 1 to 600), and says which state it
  is stuck in when the time runs out. Read-only; allowed in `android_batch`.
- Developer tools `android_record_start` / `android_record_stop` record the screen on the phone itself (a detached loop
  of `screenrecord` segments that keeps going if the cable is unplugged) and copy the segments to the daemon's machine,
  and `android_set_permission` grants or revokes a runtime permission (`pm grant` / `pm revoke`).
- Device layer for Android over the adb server's wire protocol (device list and tracking, `shell`, `exec`, `sync`,
  `localabstract` streams); the `adb` binary is only started to bring the server up.
- Element tree from `uiautomator dump`, mapped onto the existing element kinds; screens that never go idle (video,
  animation, games) report no tree and are worked from screenshots.
- Pinned scrcpy-server (v5.0.1, checked against a pinned SHA-256, or a local jar from `ACTL_SCRCPY_SERVER`) for the
  live H.264 picture, a live finger, non-ASCII typing through the clipboard and app display names. Without it,
  taps, swipes, keys and ASCII typing go through `adb shell`, and the control page shows screenshots.
- Coordinates in dp throughout, so a screenshot's pixels are tap coordinates.
- MCP tools renamed `android_*`; `android_press_button` gains `back`, `recents` and `enter`. Opt-in developer tools
  (`ANDROID_CONTROL_DEV_TOOLS=1`): logcat, crash reports, APK install and uninstall, Chrome DevTools targets and
  evaluation.
- Device states reduced to absent, needs authorization (`unauthorized`), offline, preparing, ready, claimed by another
  instance and needs selection.
- Auto-unlock from `dumpsys` lock state: wakes the phone, dismisses the keyguard and types a stored PIN or password
  once. Off by default; one failure disables it for that device until `unlock-reset`. Pattern locks are not supported.
  A phone whose `dumpsys` lock format isn't recognised stays usable: `status` reports it ready with the lock unknown,
  and typing, Enter, and taps on what looks like the lock screen are refused rather than risk wrong PIN attempts.
- Device identity is the adb serial (`ANDROID_SERIAL`); apps are identified by package name.
- English is the default language of tool texts, CLI output, logs and notifications (`ANDROID_CONTROL_LANG=zh` for
  Chinese).

- `android_type_text` names the field the text went into (`Typed 20 characters into “Email” (TextField)`, also as
  `readback.target` in the structured result), and takes an optional `field` that must match the focused field, or
  nothing is typed (at least 3 characters; `password` matches only a password field). Guarded typing is a separate
  request, so a daemon older than this refuses it and the MCP server says to restart the service. A password field's
  text is never repeated.
- Results with structured content carry a `message` string with the result text (a batch's step lines, an action's
  notes), for MCP clients that show the structured content instead of the text.
- `android_list_elements` marks shortened labels with `…` and says so at the end of the listing; `full_text: true`
  returns labels whole, up to 4000 characters.
- With no phone connected or selected, an action says so, that nothing was sent, and to check the cable or
  `android_list_devices`.

### Removed

- Everything specific to iOS: signing, Apple ID, WebDriverAgent, the developer disk image, usbmuxd, the native iOS 27
  route, Web Inspector, the vendored Apple-related components.

### Notes

- Self-update and the install script do nothing unless a release repository and signing key are configured at build
  time (`ANDROID_CONTROL_RELEASE_REPO`, `ANDROID_CONTROL_RELEASE_PUBKEY`).
