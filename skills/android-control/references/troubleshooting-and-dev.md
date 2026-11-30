# Troubleshooting, scrcpy-server and developer tools

## What changes with scrcpy-server

| Aspect | With a scrcpy session | Without (adb shell only) |
| --- | --- | --- |
| Taps and swipes | Sent over the session, no process start per action | `input tap` / `input swipe`, 0.3 to 1 s each |
| Non-ASCII typing | Pasted through the clipboard | Fails with a clear message; ASCII still works |
| App display names | Read, and `android_launch_app "Settings"` works | Package names stand in; use `android_list_apps` |
| Control page | Live H.264 video | Screenshots, about 3 per second |

`android_status` shows which path is active.

## Dialogs, lock screen and stuck screens

- **System dialogs** (runtime permission prompts, "Allow USB debugging" is on the phone only): if a tool says a dialog
  covers the screen, deal with it first, for example `android_tap_element` with `text: "Allow"` or `"While using the
  app"`, or `"Don't allow"`. Permission prompts are recognised by the permission controller's package and resource ids;
  `kind: "Button"` helps when the same word is also in the dialog text. Ask the user before granting access to
  contacts, location, camera, microphone or storage.
- **Lock screen:** when an auto-unlock passcode is configured, reading elements, screenshots and action tools unlock the
  phone first. `android_status`, `android_list_apps`, `android_list_devices`, `android_select_device`, the developer tools
  and `android_press_button` with `lock` do not. If auto-unlock is disabled after a failure, or no passcode is
  configured, stop and ask the user to unlock by hand. Never try to enter a PIN yourself.
- **No readable elements:** "This screen has no readable elements (it never goes idle ...)" means a video, animation or
  game is on screen. Take screenshots and use coordinates, or wait for a still screen and read again.
- **`incomplete: true`** (with `incomplete_reason` such as `element_limit`, `timeout`, `depth_limit`, `unreadable`,
  `overlays_incomplete`): the read stopped early. Do not conclude a target is absent; verify with a screenshot, filter, or
  scroll and read again.
- **Phone shows "Allow USB debugging?"** `android_status` reports it as not authorized. Ask the user to unlock the phone
  and tap Allow; you cannot do it for them.
- **Keyboard in the way:** press `back` once to close the keyboard before tapping what it covers.

## Developer tools (`ANDROID_CONTROL_DEV_TOOLS=1`)

- **`android_app_logs` (two-call pattern):** logcat is recorded from the first call onward. Call once to start, reproduce
  the problem, then call again with `process` (an app name, package name or log tag), `grep`, `since` or
  `errors_only: true`. Recording stops after 15 minutes without a call.
- **`android_crash_reports`:** call without `name` to list recent crash and ANR reports (optionally `filter`), then pass
  the exact `name` to read one.
- **`android_install_app` / `android_uninstall_app`:** install takes an `.apk` path on the machine that runs the daemon and
  replaces an installed copy; uninstall deletes the app's data. Confirm with the user before either.
- **`android_web_targets` / `android_web_eval`:** list debuggable Chrome tabs and WebViews, and run JavaScript in them.
  When the content is a web page, reading the DOM is cheaper and more accurate than a screenshot. WebViews appear only in
  apps that enable WebView debugging (debug builds, or apps calling `setWebContentsDebuggingEnabled`). A script can
  change the page or submit forms: take the same care as with taps.
- **`android_record_start` / `android_record_stop`:** start records the screen on the phone itself, so it keeps going if
  the cable is unplugged (`max_seconds` 5 to 1800, one file per 180 s). Stop, even after a reconnect or a daemon restart,
  copies the segments to a directory on the daemon's machine (`path`, or `recordings/<UTC time>/` in the data directory);
  they are separate MP4 files, not joined. It captures everything on screen, including other apps' notifications;
  nothing is captured while the screen is off; DRM and secure windows are black; files are not encrypted. Tell the user
  before recording.
- **`android_set_permission`:** `pm grant` / `pm revoke` of a runtime permission (a full name or a bare one such as
  `POST_NOTIFICATIONS`) for test builds. Revoking kills the app's process. No appops. Confirm with the user first.
