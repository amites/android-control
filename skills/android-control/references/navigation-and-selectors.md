# Navigation, selectors, scrolling and batching

## Disambiguating duplicate labels (`id`, `kind`, `match`)

Android screens often repeat the same word in a title, a search field and a button (for example "Search"). Do not guess
an `index`; narrow the match instead:

- **Resource id.** `android_list_elements` prints each element's `id`. Pass it as `id` (the full
  `package:id/name`, or just `name`). When `id` or `kind` is unique, `text` may be `""`:
  ```json
  {"text": "", "id": "com.android.settings:id/search_action_bar"}
  ```
  Apps that obfuscate or omit resource ids have none; use text and `kind` then.
- **Kind.** Case-insensitive: `Button`, `TextField`, `SearchField`, `Cell`, `Switch`, `CheckBox`, `StaticText`,
  `Image`, `Tab`. Android classes are mapped onto these. A clickable layout around a title and summary (a typical list
  row) is a `Cell` labelled with its first text.
  ```json
  {"text": "Search", "kind": "Button"}
  ```
- **Match.** `"auto"` (default): exact label or id first, then case-insensitive substring. `"exact"`: exact only (so
  `"Network"` does not match `"Network & internet"`). `"contains"`: substring without preferring exact.

`kind`, `id` and `match` work the same on `android_wait_for`, for `appeared` and `disappeared`.

An element's label is its text, else its content description. A switch row reports `value` `1` or `0` for on and off.

## Covered targets

`android_tap_element` moves the tap to an uncovered part of an element when a floating bar or the keyboard covers its
center, and refuses to tap if it is completely covered. If the screen changed since the tree was read (the app or the
orientation changed), nothing is tapped and the result says so (`tapped_nothing`): read the screen again.

## Long lists

- **Tap an item that is off screen:** pass `scroll: "down"` (or `"up"`) and `max_scrolls` (default 8, at most 15) to
  `android_tap_element`. It scrolls slowly, a third of the screen at a time, and looks again.
- **Read a list without tapping:** `android_scroll_collect` with optional `filter`, `until`, `max_scrolls` and `limit`.
  It reports why it stopped: `found`, `end`, `max_scrolls` or the row limit.
- **Two panes (tablets, settings with a side list):** swiping at screen center scrolls only the pane in the middle.
  Give `android_scroll_collect` an `x` inside the pane you want.
- Android lists often recycle rows, so rows off screen are not in the tree at all until scrolled into view.

## Going back and leaving apps

- `back` leaves the current screen or closes a dialog, menu or keyboard. After several levels deep, repeat `back` and
  check, or use `home`.
- `home` leaves the app but keeps it in the background; `android_terminate_app` force-stops it (the next
  `android_launch_app` then starts it on its first screen).
- `recents` shows the recent apps; what is on it depends on the phone's launcher.

## Batching (`android_batch`)

- Up to 20 steps; use it when every step is predictable (opening a menu tree, a keypad code, a known form).
- A step that taps nothing, or any error, stops the batch and says which step it was.
- `reuse_elements: true` only when consecutive `android_tap_element` steps do not change the layout (pressing keys on one
  numeric keypad).
- `one_gesture: true` when every step is `android_tap` on one keyboard or keypad: faster, and for fields that ignore
  `android_type_text`. Nothing is checked between the taps.
- Put `then: "elements"` or `then: "screenshot"` on the batch itself rather than on individual steps.
