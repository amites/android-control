# Text input and visual / coordinate work

## Typing and replacing text (`android_type_text`)

- Focus a text field first: tap it and check that the keyboard is up. With no focused field the tool types nothing and
  says so.
- **ASCII** letters, digits and symbols are typed as key input and work on every device.
- **Anything else** (Chinese, accented letters, emoji) is pasted through the clipboard of a scrcpy session. Without
  scrcpy-server the tool fails with a message that points to `android-control doctor`; `android_status` shows whether a
  scrcpy session is available. Do not retry the same text in a loop: either get scrcpy-server working or type only
  ASCII.
- `replace: true` replaces the contents of a readable focused field (not a password field); `text: ""` with `replace:
  true` empties it. The tool reads the field back and retypes dropped trailing characters. If it still does not match it
  reports an error and presses nothing.
- `submit: true` presses Enter at the end (search, send). Enter may send a message: ask the user first.
- Fields that ignore `android_type_text` (some WebViews and custom keyboards): tap the soft-keyboard keys with
  `android_batch` and `one_gesture: true`.
- A password field's value is whatever uiautomator shows (dots); do not expect to read it back.

## Screenshots, zoom and geometry

- A full-screen `android_screenshot` is scaled to points: pixel `(u, v)` of the returned JPEG is screen point `(u, v)`.
- For tiny icons, dense text or game boards, pass `x`, `y`, `width`, `height` (points, all four) to crop from the
  full-resolution capture and enlarge it.
- The result has a caption and structured geometry (`width`, `height`, `point_width`, `point_height`, `region`,
  `coordinate_scale`). Convert a pixel `(u, v)` in a zoomed image back to points with
  `(region.x + u / coordinate_scale, region.y + v / coordinate_scale)`.
- For `android_screenshot` those fields are at the top level of `structuredContent`; with `then: "screenshot"` on an action
  tool they are nested under `structuredContent.screenshot`, next to `delivery` and `readback`.
- Coordinates follow the current orientation. After a rotation take a new screenshot or element read before tapping.
  A tap built from an older picture is refused when the screen was rotated meanwhile.

## Games, video, maps and canvases

These draw their own pixels, so there is no element tree (and uiautomator never reports an idle screen while something
moves). Work from screenshots: look, tap a point with `android_tap`, look again with `then: "screenshot"`. Use
`then_region` to return only the region that matters (a game board).

## Drags and long presses

- `android_long_press` (default 1 s): context menus, launcher icon shortcuts, text selection.
- `android_swipe` with `hold` of about 0.6 to 1 s: drag items that must be picked up by a long press first (launcher
  icons, reorderable rows). `seconds` plus `hold` is at most 10.
- To scroll down, swipe up: `from_y` large, `to_y` small. A short `seconds` makes a fast flick that keeps scrolling; use
  about 1 s for sliders.
- `android_tap` with `count` above 1 (up to 10) is a double tap or a rapid multi-tap, such as the build number in About
  phone.
