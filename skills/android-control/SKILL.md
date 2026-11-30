---
name: android-control
description: Control a real USB-connected Android phone or tablet through the android-control MCP server. Use whenever automating Android UI, reading the screen or element tree, scrolling lists, typing text, using the Back button, launching apps by package name, handling permission dialogs, reading logcat or crash reports, or inspecting WebView and Chrome pages on a real device.
---

# Driving a real Android device with `android-control`

`android-control` controls a physical Android phone or tablet through one daemon (`android-control daemon`) over adb.
Coordinates are always in **points (dp)**: the pixels of a full-screen `android_screenshot` image are tap coordinates,
and they change with the screen orientation.

## Core loop

1. **Inspect before acting.** Start with `android_status` if the device state is unknown, then `android_list_elements`
   or `android_screenshot`.
2. **Choose the observation tool:**
   - Normal app UI (Settings, lists, forms, dialogs): `android_list_elements`. It is faster and uses far fewer tokens
     than a screenshot.
   - Games, maps, video, camera, custom canvases, icons without text, or any screen where `android_list_elements`
     says there are no readable elements (uiautomator needs an idle screen, and moving content never gives one): use
     `android_screenshot`, and zoom into small targets with `x`, `y`, `width`, `height`.
3. **Prefer semantic targeting.** Use `android_tap_element` with `text`, and disambiguate with `id` (resource id, such
   as `com.android.settings:id/title` or just `title`), `kind` or `match`. Use `android_tap` only for icons without text
   and canvas views.
4. **Navigate with Back.** `android_press_button` with `back` leaves a screen, closes a dialog or the keyboard, and is
   more reliable than an edge gesture. `home` goes to the launcher, `recents` opens the recent apps.
5. **Name apps by package name.** `android_launch_app` takes a package name (`com.android.settings`,
   `com.android.chrome`) or a display name. Package names are exact; display names need a scrcpy session to be read, so
   without one use `android_list_apps` (add `include_system` for built-in apps) to find the package name.
6. **Combine read-back with `then`.** Pass `then: "elements"` or `then: "screenshot"` on action tools so the daemon waits
   for the screen to settle and returns the new state in the same call.
7. **Wait instead of polling.** `android_wait_for` (`state: "appeared"` or `"disappeared"`) instead of looping on
   screenshots. After the cable was unplugged and replugged, or the phone or daemon restarted, use
   `android_wait_for_device` (up to 600 s) instead of polling `android_status`; it sends no input and doesn't unlock.
8. **Batch predictable sequences.** `android_batch` for menu drills, keypad entry (`one_gesture: true`) and known forms.
9. **Name the field when typing.** `android_type_text` types into whatever has focus. For passwords, and anywhere a
   wrong field would matter, pass `field` (at least 3 characters): if another field has focus, nothing is
   typed. `password` or `secure` match only a password field; any other value matches a field whose label or id
   contains it, or whose kind equals it. A kind such as `TextField` matches every plain field, so it is a weak check. Do this especially inside `android_batch`. The result names the field the text went into.
10. **Tap fields by name.** Tapping a text field raises the keyboard and the layout shifts, so coordinates read before
    the keyboard came up are stale. Tap fields with `android_tap_element`, or read the screen again once the keyboard
    is up.
11. **Let a closing dialog finish.** The next tap after dismissing a dialog may be swallowed by its closing animation.
    In a batch put a short `{"tool": "wait", "seconds": 0.5}` step, or `android_wait_for`, before the next tap.
12. **Read long texts whole.** `android_list_elements` shortens long labels and marks the cut with `…`. Pass
    `full_text: true` to read terms, disclosures and other long texts.

## Read references on demand

| Situation | Reference |
| --- | --- |
| Duplicate labels, `id` / `kind` / `match`, long lists, tablets with two panes, `android_batch` | [references/navigation-and-selectors.md](references/navigation-and-selectors.md) |
| Typing (ASCII versus Chinese or emoji), screenshots and zoom, drags and long presses, coordinate math | [references/text-and-visual.md](references/text-and-visual.md) |
| Permission dialogs, lock screen, no element tree, scrcpy-server, logcat, crash reports, WebViews | [references/troubleshooting-and-dev.md](references/troubleshooting-and-dev.md) |

## Safety and reliability rules

- **Confirm destructive or external actions first.** Before paying, ordering, transferring money, deleting data,
  sending messages, emails or posts, or changing account, password or privacy settings, ask the user (or call
  `android_confirm` when running inside a task).
- **Never blindly repeat an action that changed nothing.** If `then` reports the screen did not change, or the same
  action has left it unchanged twice, take a screenshot and look for a dialog, the keyboard, an overlay or wrong
  coordinates before acting again.
- **Respect `delivery` on failures.** When a result says `delivery: "unknown"` or `"sent"`, look at the screen before
  retrying, so you do not submit twice.
- **Watch for incomplete reads.** If `android_list_elements` reports `incomplete: true`, do not assume a missing label is
  absent: verify with a screenshot, or narrow down after scrolling.
- **One device at a time.** Check `android_list_devices` and switch with `android_select_device` when several phones are
  connected.
