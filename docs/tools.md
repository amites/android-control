# MCP tools

The MCP server (`android-control mcp`) exposes 19 tools (28 with the [developer tools](#developer-tools-opt-in), and
one more, `android_confirm`, inside a task). The definitions are in
[`crates/actl-mcp/src/schema.rs`](../crates/actl-mcp/src/schema.rs). Tool descriptions and result texts are English by
default and Chinese with `ANDROID_CONTROL_LANG=zh` ([configuration](configuration.md)).

Coordinates are in **points (dp)**, the same unit as the pixels of a full-screen `android_screenshot`. A 1080 x 2400
phone at 420 dpi is 411 x 914 points. An agent can read a position off a screenshot and tap it. Coordinates follow the
current orientation: after a rotation the same spot has different coordinates, so take a new screenshot. Screen sizes
differ per device; do not assume one.

Elements use a small vocabulary of kinds shared with the iOS project (`Button`, `StaticText`, `Cell`, `TextField`,
`SecureTextField`, `SearchField`, `Switch`, `CheckBox`, `RadioButton`, `Image`, `ScrollView`, `WebView`,
`NavigationBar`, `TabBar`, `Keyboard`, `Alert`, ...), mapped from Android classes. An element's `id` is its resource id
(`com.android.settings:id/title`; the short form `title` also matches). Labels come from the node's text, else its
content description.

## Looking at the screen

| Tool | Parameters | Notes |
|---|---|---|
| `android_status` | none | Whether the phone is ready (connected, USB debugging allowed), locked or not and whether it can be auto-unlocked, the foreground package, screen size in points, whether a scrcpy session is available, and the daemon state |
| `android_screenshot` | `x`, `y`, `width`, `height` (all optional, points, all four together) | Full screen scaled to points, as JPEG. With a region: cropped from the full-resolution capture and enlarged; the text gives the zoom factor, and the structured result has `width`, `height`, `point_width`, `point_height`, `region`, `coordinate_scale` |
| `android_list_elements` | `filter` (default `""`), `limit` (default 150), `full_text` (default false) | Elements that carry text: type, label, id, value, center point and size. `filter` matches type, label, id or value, case-insensitive. Visibility is judged by position, so something behind a dialog can still be listed. Long labels are shortened (the text listing at about 80 characters, the structured labels at 200) and the cut is marked with `…`; a note at the end of the listing says so once. `full_text: true` returns labels whole, up to 4000 characters, in both. The structured result has `matched_count`, `truncated`, and `incomplete` with `incomplete_reason` when the read stopped early. On a screen that never goes idle there is no tree: the tool says so, use `android_screenshot` |
| `android_wait_for` | `text`, `kind`, `id` (optional), `match` (`auto`/`exact`/`contains`, default `auto`), `state` (`appeared` by default or `disappeared`), `timeout` (seconds, default 5, at most 30) | Returns as soon as a match appears (or, with `disappeared`, as soon as none remains). Text inside input fields does not count. `text` may be `""` when `kind` or `id` is given. Checks every 0.3 s and uses no context meanwhile |
| `android_list_apps` | `include_system` (default false) | Launchable apps: display name and package name. Without a scrcpy session display names cannot be read and the package name stands in. Results are cached |

## Acting

| Tool | Parameters | Notes |
|---|---|---|
| `android_tap` | `x`, `y`, `count` (default 1, at most 10) | For targets without text, in games and maps. `count` taps the same point repeatedly in one gesture, about 0.1 s apart: 2 is a double tap; also for entries that need several fast taps, such as the build number in About phone |
| `android_tap_element` | `text`, `kind`, `id`, `match`, `index` (default 0), `scroll` (`down`/`up`), `max_scrolls` (default 8, at most 15) | Exact match of label or id first, then substring. If the center is covered (floating bar, keyboard, overlay) it taps an uncovered part; if fully covered it does not tap and says so. With `scroll` it scrolls a slow third of the screen at a time without momentum until the element is found, the screen stops changing, or `max_scrolls`. `text` may be `""` with `kind` or `id` |
| `android_scroll_collect` | `scroll` (`down` default, or `up`), `filter`, `until`, `max_scrolls` (default 8, at most 15), `limit` (default and maximum 150), `x` | Collects text rows across overlapping viewports and merges the overlaps. Swipes in the middle of the screen, or at `x` (for a two-pane tablet layout, give an `x` inside the pane to scroll). Stops on a visible text match (`found`), an unchanged screen (`end`), `max_scrolls` or the row `limit`. Only scrolls, never taps |
| `android_long_press` | `x`, `y`, `seconds` (default 1, at most 10) | Holds one finger still, then lifts: context menus, launcher shortcuts, text selection |
| `android_swipe` | `from_x`, `from_y`, `to_x`, `to_y`, `seconds` (default 0.3), `hold` (default 0) | Returns after the list has stopped scrolling (up to 2.5 s). To see content further down swipe up (`from_y` larger than `to_y`). `hold` keeps the finger still at the start before moving, to drag things that need a long press first (launcher icons, reorderable rows): about 0.6 to 1 s; under 0.5 s usually picks nothing up. `seconds` plus `hold` is at most 10 |
| `android_type_text` | `text`, `replace` (default false), `submit` (default false), `field` (optional) | Types into the focused field. ASCII goes in as key input; any other text (Chinese, emoji) is pasted through the clipboard, which needs a scrcpy session and fails with a clear message without one. Reads the field back and retypes dropped trailing characters; if it still does not match it reports an error and does not press Enter. `replace` replaces the content of a readable focused field (not a password field), and empty `text` empties it. `submit` presses Enter at the end. The result names the field the text went into, such as `Typed 20 characters into the password field “Password”` or `Typed 34 characters into “Email” (TextField)` (the label, else the last part of the resource id, else the kind); the typed text is never repeated for a password field. The structured result has the same field as `readback.target` (`kind`, `label`, `id`). `field` says which field the text is meant for: it is checked before anything is sent, and when the focused field is another one, or none can be read, the call fails with delivery `not_sent` and types nothing. `field` must be at least 3 characters. `password` and `secure` match only a password field (`SecureTextField`), never a plain field, whatever its label or id says. Any other value matches, case-insensitively, a field whose label or resource id contains it, or whose kind equals it; a kind name such as `TextField` matches every plain text field, so it is a weak check. A shorter `field` is refused before anything is sent, as is a daemon older than this check (restart the service). Pass it for passwords and wherever a wrong field would matter, and inside `android_batch`. Fails if no text field has focus |
| `android_press_button` | `button`: `home`, `back`, `recents`, `lock`, `volume_up`, `volume_down`, `enter` | `home` is not pressed while a system dialog covers the screen (it would have no effect) and waits until the launcher is in front. After `lock`, the next action unlocks first when auto-unlock is configured |
| `android_launch_app` | `app` (package name such as `com.android.settings`, or display name) | Brings the app to the foreground (a running app returns to where it was; otherwise a cold start). Returns once it is in front, up to about 8 s; says so when a system dialog (such as a permission prompt) blocks it |
| `android_terminate_app` | `app` | `am force-stop`, like "Force stop" in the app's settings. Unsaved input is lost. No error if it was not running |
| `android_open_url` | `url` | Opens a web address or deep link the way the system does: `http(s)` in the default browser, other schemes in their app. The system may ask which app to use |

Taps, long presses, swipes and text input report the delivery of the requested input in `structuredContent.delivery`:
`not_sent` (safe to reconsider and retry), `unknown` (look at the phone first, it may have taken effect) or `sent`.
With `then`, the `readback` object says separately how the read-back went.

A result with `structuredContent` also has a string `message` in it: the same text as the first text block (for
`android_batch` the numbered line of each step, for an action the result line with its notes, such as "field contents
could not be verified"). Some MCP clients show the structured content instead of the text blocks, so the text would be
lost without it. With `then=elements`, `message` leaves out the element listing, which is in `elements`.

## Several devices

Only one device is controlled at a time; every tool acts on it. With one device connected nothing changes.

| Tool | Parameters | Notes |
|---|---|---|
| `android_wait_for_device` | `timeout` (seconds, default 60, 1 to 600) | Returns once the phone is connected and ready, with its serial and model and how long it waited; at once if it is already ready. On timeout it is an error naming the state (not connected, not authorized, offline, preparing, needs a device selected, controlled by another instance) and what to do. Sends no input and never auto-unlocks; other requests are served while it waits. Allowed in `android_batch` |
| `android_list_devices` | none | Every device adb sees: name, model, Android version, serial; marks the one being controlled, whether it has an auto-unlock passcode and whether it still waits for USB debugging to be allowed |
| `android_select_device` | `device`: serial, name (a unique part works) or `auto` | Switches and keeps the choice across restarts. `auto` goes back to automatic (the controlled device stays until it disconnects). The daemon then reads the new device's display and prepares a scrcpy session, a few seconds: check `android_status`. Refused while `ANDROID_SERIAL` is set |

## Developer tools (opt-in)

With `ANDROID_CONTROL_DEV_TOOLS=1` in the MCP server's environment, nine more tools are listed. See
[SECURITY.md](../SECURITY.md#developer-tools) before turning them on.

| Tool | Parameters | Notes |
|---|---|---|
| `android_app_logs` | `process`, `grep`, `since` (seconds, default 60, at most 3600), `limit` (default 100, 1 to 1000), `errors_only` | logcat, one line per entry: seconds ago, tag and pid, level, message. `process` is an app (name or package) or a log tag. Read-only |
| `android_crash_reports` | `filter`, `name` | Lists crash, ANR and similar reports from the system dropbox, newest first (at most 50); with `name`, returns that report (cut at 40,000 characters). Read-only |
| `android_install_app` | `path` | Installs an `.apk` from a path on the machine that runs the daemon, replacing an installed copy of the same app. Destructive |
| `android_uninstall_app` | `app` | Removes an app and its data. A system app is only removed when given by its exact package name. Destructive |
| `android_web_targets` | none | Debuggable web pages: Chrome tabs and WebViews in apps that enable WebView debugging (debug builds, or apps that call `setWebContentsDebuggingEnabled`). One line each: id, package name, title, URL. Read-only |
| `android_web_eval` | `expression`, `target`, `timeout` (default 10 s, at most 60) | Runs JavaScript in a page and returns the result as JSON; a promise is awaited. `target` is an id from `android_web_targets` or text in its URL or title; it may be left out with one page. Results over 50,000 characters are cut. Destructive: a script can change the page and send requests |
| `android_record_start` | `max_seconds` (default 180, 5 to 1800), `bit_rate_mbps` (default 8, 1 to 20), `size` (`WIDTHxHEIGHT`, default the phone's own) | Starts recording the screen on the phone. The recorder runs on the phone and keeps going if the cable is unplugged. It writes one file per 180 s until `max_seconds` or `android_record_stop`. An error if one is already running, or if the files of an earlier recording are still on the phone |
| `android_record_stop` | `path` (absolute directory on the daemon's machine; default `<data dir>/recordings/<UTC time>/`) | Ends the recording, copies every segment to the directory and cleans up the phone. Works after a reconnect or a daemon restart. If nothing is recording it says so, and still copies files left on the phone. Existing files are never overwritten; files are mode 0600. The result lists the files, sizes, segment count and rough duration. Segments are separate MP4 files: they are not joined and no ffmpeg is used |
| `android_set_permission` | `app` (package or display name), `permission` (full name or a bare name such as `POST_NOTIFICATIONS`), `state` (`grant` or `revoke`) | `pm grant` or `pm revoke` of a runtime permission, for test builds. `permission` may hold only letters, digits, `_` and `.`. If the phone refuses (not a changeable permission, not declared by the app) the result gives the reason and the phone's own words. Revoking a permission makes Android kill the app's process. App operations (appops) are not supported |

A recording is large: about 60 MB per minute at the default 8 Mbps, and up to roughly 4.5 GB at 20 Mbps for the full 30 minutes. It is written to the phone's `/data/local/tmp` first and then copied to the daemon's machine. Free space is not checked on either side. If the copy fails, the recording stays on the phone and another `android_record_stop` tries again.

Recording captures everything on screen, including notifications from other apps. Nothing is captured while the screen
is off, and the segment may end then. DRM and secure windows are black. The files stay on the machine that runs the
daemon, unencrypted.

How `android_app_logs` records:

- The first call starts recording, so earlier lines are not available: call once, reproduce the problem, call again.
- The buffer keeps the last 20,000 lines and at most 8 MB of text; each message is cut to 600 characters.
- Recording stops after 15 minutes without a call, when the daemon switches device, and when the device goes offline.

## Tasks

An AI task ([task-control.md](task-control.md)) is kept by the daemon. While one runs, only requests carrying its token
act on the phone; others may look but are refused for actions until a person takes over. The task token reaches this
MCP server in `ANDROID_CONTROL_TASK_TOKEN` (over HTTP, the header `Android-Control-Task-Token`). With it set, every tool
call is announced to the daemon first, recorded as a step, held while the task is paused, taken over or waiting for a
confirmation, and refused once the task ended. One more tool is then listed:

| Tool | Parameters | Notes |
|---|---|---|
| `android_confirm` | `action`, `detail` | Asks the user to confirm a step (paying, deleting, sending a message, changing account settings) and waits for the answer, given on the control page or with `android-control task approve` / `reject`. A normal result means approved; an error means rejected or the task ended, and the step must not be done |

## Auto-unlock and "read-only" tools

When auto-unlock is configured for the controlled device, a locked phone is unlocked first by the action tools and by
`android_screenshot`, `android_list_elements` and `android_wait_for`. `android_status`, `android_list_apps`,
`android_list_devices`, `android_select_device`, the developer tools and `android_press_button` with `lock` never
unlock it.

MCP annotations: `android_status`, `android_screenshot`, `android_list_elements`, `android_list_apps`,
`android_wait_for`, `android_wait_for_device` and `android_list_devices` are `readOnlyHint: true`, and so are `android_app_logs`,
`android_crash_reports` and `android_web_targets` when listed. "Read-only" means they do not change the screen; with
auto-unlock on, three of them still unlock the phone first. `android_tap`, `android_tap_element`, `android_long_press`,
`android_terminate_app` and `android_batch` carry `destructiveHint: true`, since what they hit can delete or send
things. So do `android_web_eval`, `android_install_app` and `android_uninstall_app`.

## Returning the screen after an action: `then`

The input tools above and `android_batch` accept:

| Parameter | Meaning |
|---|---|
| `then` | `none` (default), `elements` (up to 80) or `screenshot` |
| `then_filter` | With `elements`: only elements matching this text or type |
| `then_region` | With `screenshot`: `[x, y, width, height]` to return only an enlarged region |
| `then_settle` | Seconds to wait for the screen to settle first (default 1.5, 0 to 10) |

"Settled" means two consecutive element trees match and no progress indicator is shown. On screens with no readable
tree (games, video) it compares screenshots. The result says how long it waited, whether something is probably still
loading and whether a dialog is in the way. If the screen was looked at before the action, the result also says whether
it changed; when exactly the same action leaves the screen unchanged again and again, it says how many times and to try
something else. Without `then`, the result still warns when a system dialog covers the screen, because taps would land
on it.

## Batches: `android_batch`

`steps` is a list of up to 20 objects `{"tool": <name>, ...parameters}`. Allowed tools: `android_tap`,
`android_tap_element`, `android_long_press`, `android_swipe`, `android_type_text`, `android_press_button`,
`android_launch_app`, `android_terminate_app`, `android_open_url`, `android_wait_for`, `android_wait_for_device`, and `{"tool": "wait", "seconds": n}`
(0 to 5). All parameters are checked first; if any is wrong, no step runs. Steps run in order and the batch stops at
the first error or the first `android_tap_element` that taps nothing, naming the step. `then` applies once, after the
last step (or where it stopped). `reuse_elements: true` lets `android_tap_element` reuse an element tree from the last
10 seconds, only when the steps do not change the layout. `one_gesture: true`, for a batch made only of `android_tap`
steps, taps the points one after another without waiting for the interface in between (nothing is checked meanwhile).
If the MCP client cancels the call, the remaining steps do not run. The numbered line of each step, and where it
stopped, are in the text and in `structuredContent.message`. A `field` on an `android_type_text` step is checked for that
step; a mismatch stops the batch there.

```json
{
  "steps": [
    {"tool": "android_launch_app", "app": "com.android.settings"},
    {"tool": "android_tap_element", "text": "Network & internet"},
    {"tool": "android_press_button", "button": "back"}
  ],
  "then": "screenshot"
}
```

## Without a scrcpy session

Taps, swipes and keys go through `adb shell` (0.3 to 1 s each). Non-ASCII typing fails with a message; app display
names are not available (package names stand in). `android_status` says which path is active, and `android-control
doctor` says why a session is not available.

## Tips for agents

- Prefer `android_tap_element` over coordinates when the element has text or a resource id.
- Press `back` to leave a screen; it is more reliable than an edge gesture.
- Games, maps and video have no useful element tree: work from screenshots and zoom into small icons with a region.
- Ask the user before anything that pays, deletes, sends a message or changes account or privacy settings.
