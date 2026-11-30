# Tools

The MCP server provides 19 tools, 28 with the [developer tools](#developer-tools-opt-in), and one more, `android_confirm`, inside an [AI task](#in-an-ai-task-android-confirm). Coordinates are in **points** (dp, `pixels × 160 / density`), matching the pixels of a full-screen screenshot: a 1080 × 2400 phone at 420 dpi is 411 × 914 points. An agent can tap what it reads off a screenshot. Coordinates follow the screen orientation: after a rotation the same spot has different coordinates, so take a new screenshot. Screen sizes differ per device; go by the screenshot and `android_status`.

Elements use a small vocabulary of kinds (`Button`, `StaticText`, `Cell`, `TextField`, `SecureTextField`, `Switch`, `CheckBox`, `Image`, `ScrollView`, `WebView`, `Keyboard`, `Alert`, …) mapped from Android classes. An element's `id` is its resource id (`com.android.settings:id/title`; the short form `title` matches too). Labels come from the node's text, else its content description.

## Looking at the screen

| Tool | What it does |
|---|---|
| `android_status` | Ready or not (connected, USB debugging allowed), locked or not and whether it can be auto-unlocked, foreground app, screen size in points, whether a scrcpy session is available, daemon state |
| `android_screenshot` | Screenshot scaled to points; with `x`, `y`, `width`, `height` it returns an enlarged region for small text and icons, cropped from the full-resolution capture |
| `android_list_elements` | Elements that carry text: type, label, id, value, center and size; `filter` by text, id or type. Long labels are shortened and marked with `…`, with a note at the end; `full_text: true` returns them whole (up to 4000 characters). The structured result has `matched_count`, `truncated`, and `incomplete` when the read stopped early. A screen that never goes idle has no tree: the tool says so |
| `android_wait_for` | Wait for text (or a `kind` or `id`) to appear, or with `state: "disappeared"` to go away. Text inside input fields doesn't count. `timeout` defaults to 5 seconds, at most 30 |
| `android_wait_for_device` | Wait up to `timeout` seconds (default 60, 1 to 600) for the phone to be connected and ready, for example after the cable was replugged. Returns the serial, model and how long it waited, or an error naming the state the phone is in and what to do. Sends no input and never unlocks the phone. Allowed in `android_batch` |
| `android_list_apps` | Launchable apps: display name and package name (`include_system` adds built-in apps). Without a scrcpy session, package names stand in for display names |

## Acting

| Tool | What it does |
|---|---|
| `android_tap` | Tap coordinates; `count` taps the same point several times in one gesture (2 is a double tap; also for the build number in *About phone*) |
| `android_tap_element` | Tap by text, resource id or kind: exact match first, then substring. If the center is covered (a floating bar, the keyboard, an overlay) it taps an uncovered part; if fully covered it doesn't tap and says so. With `scroll` (`down` / `up`) it scrolls a third of the screen at a time until the element is found, the screen stops changing or `max_scrolls` (default 8) is reached |
| `android_scroll_collect` | Scroll through a list, collect its text rows across overlapping screens, optionally stop when text appears (`until`). Swipes in the middle of the screen, or at `x` for one pane of a two-pane tablet layout. Only scrolls, never taps |
| `android_long_press` | Long press; `seconds` defaults to 1, at most 10 |
| `android_swipe` | Swipe; returns once the list has stopped scrolling. `seconds` defaults to 0.3. `hold` keeps the finger still at the start first, to drag things that need a long press (launcher icons, reorderable rows): 0.6 to 1 s works |
| `android_type_text` | Type into the focused field, read it back and retype dropped trailing characters; if it still doesn't match it reports an error and doesn't press Enter. ASCII is typed as key input; other text (Chinese, emoji) is pasted through the clipboard and needs a scrcpy session. `replace: true` replaces the content of a readable field (not a password field); `submit` presses Enter. The result names the field the text went into (also as `readback.target` in the structured result). `field` names the field the text is meant for: if another one has focus, nothing is typed. At least 3 characters; `password` and `secure` match only a password field, never a plain one; any other value matches a field whose label or id contains it (case-insensitive) or whose kind equals it, and a kind such as `TextField` matches every plain text field, so it is a weak check. Use it for passwords and inside batches |
| `android_press_button` | `home`, `back`, `recents`, `lock`, `volume_up`, `volume_down`, `enter` |
| `android_launch_app` / `android_terminate_app` | Bring an app to the foreground by package name (`com.android.settings`) or display name; force-stop it (`am force-stop`, unsaved input is lost) |
| `android_open_url` | Open a web address or deep link the way the system does; the system may ask which app to use |
| `android_batch` | Up to 20 steps in one call, stopping at the first error. All parameters are checked before any step runs. `one_gesture: true`, for a batch of plain taps, taps them one after another without waiting in between (keypads). If the MCP client cancels the call, the remaining steps don't run. The step lines are in the result text and in `structuredContent.message` |

Taps, long presses, swipes and text input report the delivery of the requested input in `structuredContent.delivery`:

Results with `structuredContent` also carry a `message` string: the same text as the first text block (a batch's numbered step lines, an action's notes), for MCP clients that show the structured content instead of the text.

| `delivery` value | Meaning | What the agent should do |
|---|---|---|
| `sent` | The input reached the phone | Go on, or check `readback` for the resulting screen |
| `not_sent` | Failed before it was sent | It definitely didn't happen; safe to reconsider and retry |
| `unknown` | The connection broke or timed out after sending | **Don't retry blindly**: look at the screen first, it may have taken effect |

## Several devices

Only one device is controlled at a time; every other tool acts on it. With one device connected you can ignore these.

| Tool | What it does |
|---|---|
| `android_list_devices` | Every device adb sees: name, model, Android version, serial; marks the one being controlled, whether it has an auto-unlock passcode, and whether it still waits for USB debugging to be allowed |
| `android_select_device` | Switch to another device (serial, name or a unique part of it), remembered across restarts; `auto` goes back to automatic choice. The new device is ready in a few seconds. Not possible while `ANDROID_SERIAL` is set |

Details: [Several Devices](./multi-device).

## Developer tools (opt-in)

Set `ANDROID_CONTROL_DEV_TOOLS=1` for the MCP server to get nine more tools. They are off by default, so agents that don't need them don't pay for their descriptions.

| Tool | What it does |
|---|---|
| `android_app_logs` | Read logcat, filtered by app or tag (`process`), text (`grep`), time (`since`) and level (`errors_only`). Recording starts with the first call: call it, reproduce the problem, call it again. Keeps the last 20,000 lines |
| `android_crash_reports` | List crash, ANR and similar reports from the system dropbox, newest first, or read one with `name` |
| `android_install_app` | Install an `.apk` from a path on the machine that runs the daemon, replacing an installed copy of the same app |
| `android_uninstall_app` | Remove an app and its data. A system app is only removed when given by its exact package name |
| `android_web_targets` | List debuggable web pages: Chrome tabs and WebViews of apps that enable WebView debugging |
| `android_web_eval` | Run JavaScript in such a page and get the result as JSON; often faster and more exact than screenshots for web content |
| `android_record_start` | Start recording the screen on the phone (`max_seconds` 5 to 1800, `bit_rate_mbps` 1 to 20, `size` as `WIDTHxHEIGHT`). The recorder runs on the phone and keeps going if the cable is unplugged; one file per 180 s |
| `android_record_stop` | End the recording and copy the segments to a directory on the machine that runs the daemon (`path`, an absolute directory; default `recordings/<UTC time>/` in the data directory). Works after a reconnect or a daemon restart. Segments are separate MP4 files, not joined; existing files are never overwritten |
| `android_set_permission` | Grant or revoke a runtime permission of an app (`pm grant` / `pm revoke`), for test builds. `permission` is a full name or a bare one such as `POST_NOTIFICATIONS`. Revoking makes Android kill the app's process. Appops are not supported |

A recording is large: about 60 MB per minute at the default 8 Mbps, and up to roughly 4.5 GB at 20 Mbps for the full 30 minutes. It is written to the phone's `/data/local/tmp` first and then copied to the daemon's machine. Free space is not checked on either side. If the copy fails, the recording stays on the phone and another `android_record_stop` tries again.

Recording captures everything on screen, including notifications from other apps. Nothing is captured while the screen is off, and the segment may end then. DRM and secure windows are black. The files stay on the machine that runs the daemon, unencrypted.

None of these tools unlock the phone. Read [Security](./security#developer-tools) before turning them on.

## See the screen after an action: `then`

The tools under *Acting* (except `android_scroll_collect`, which returns its rows anyway) and `android_batch` accept `then`: it waits for the screen to settle and returns it, saving a round trip.

| Parameter | Meaning |
|---|---|
| `then` | `elements` (up to 80) or `screenshot` |
| `then_filter` | Only elements containing this text (or of this type) |
| `then_region` | Only an enlarged `[x, y, width, height]` region of the screenshot |
| `then_settle` | How long to wait for the screen to settle, in seconds (default 1.5, at most 10) |

"Settled" means two element trees in a row match and no progress indicator shows; on screens without a tree it compares screenshots. The result says how long it waited, whether the page is probably still loading, whether a dialog is in the way, and whether the screen changed at all. Even without `then`, it warns when a system dialog covers the screen.

## Auto-unlock and read-only tools

With [auto-unlock](./auto-unlock) on, the action tools and `android_screenshot`, `android_list_elements` and `android_wait_for` unlock a locked phone first. Those three are marked read-only because they don't change what's on screen. `android_status`, `android_list_apps`, `android_list_devices`, `android_select_device`, the developer tools and `android_press_button` with `lock` never unlock it.

## Without a scrcpy session

Taps, swipes and keys go through `adb shell` (0.3 to 1 s each). Non-ASCII typing fails with a message that says why; app display names aren't available, so package names stand in. `android_status` says which path is in use, and `android-control doctor` says why there is no session.

## In an AI task: `android_confirm` {#in-an-ai-task-android-confirm}

When the agent works in an [AI task](./remote#for-agent-platforms-ai-tasks) (one the control page gave it, or one `task run` started), its tool list has one more, `android_confirm`: before paying, deleting, sending a message or changing account settings it asks you with it and waits for your answer, on the control page or with `android-control task approve`/`reject`. When you reject, it must not do the step. A task limited to some apps also stops and asks in any other app. While a task runs, other clients can look but not act on the phone.

All parameters: [docs/tools.md](https://github.com/amites/android-control/blob/main/docs/tools.md) in the repository.
