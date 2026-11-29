# Control page design rules

On a desktop the page has three columns from left to right: the AI assistant, the device picture and the device
panel. A narrow window switches between them with a drawer or tabs. New controls follow this structure and leave as
much room as possible for the device picture. [Page source](apps/android-control/web/)

## Input and type

The input area is ordered as write the task, pick the runner, send. Standard sizes are in the table below. Sizes are
written in `rem`; the table gives CSS pixels at the browser's default 16 px root size.

| Use | Size | Style |
| --- | --- | --- |
| Section title | 18-20 px | Semibold. The AI assistant's welcome title is 19 px. |
| Task input, task text | 14 px | Regular weight, line height about 1.5. Inputs on touch phones are at least 16 px. |
| Dropdown buttons and menu items | 13 px | The current name and the arrow are vertically centered. A long name may be cut short inside the button and may wrap once the menu is open. |
| Keyboard hints, secondary metadata | 12 px | Regular weight. The send shortcut goes in the button hint and in the input's screen reader description. |

The page uses the system sans-serif font; Chinese text is drawn with the system's Chinese font. The model name,
serial number and code use a monospace font. In the appearance settings, the large and extra large sizes change the
page's text only; the device picture follows the zoom of the screen toolbar. Primer defines headings, body text,
captions and code as separate text styles; the values in the table are this project's choice for the control page.
[Primer Typography](https://primer.style/product/primitives/typography/)

## Bottom of the left column

The task input takes the first row. The second row holds only the runner button and the round send button, aligned to
the right. The runner button grows with the current name, with 4 px between the name and its 12 px arrow and 6 px
between the button and the send button. The input area has a thin border and a light shadow so that its edge stays
clear against the sidebar's glass background. The arrangement follows the two-row input with a selector and a send
button at the right end that appears in public Codex screens.
[OpenAI input area example](https://learn.chatgpt.com/images/codex/video-posters/proactive-teammate-v2.webp)

The runner, the controlled device, the interface language, light or dark and the interface font size all use the same
selector. The name and the arrow are 4 px apart, the menu is aligned to the right edge of the button and 6 px away
from it. The runner menu opens upward when it can, the others downward, and each flips when there is not enough room.
Menus have 4 px padding and options have 8 px horizontal padding; a check mark on the right shows the current value.
The arrow keys move the highlight, Enter confirms and Esc returns to the button. When a menu inside the settings
closes, the settings window stays open.

The global settings sit under the input area as a gear and a label, and a click anywhere between the two opens them.
While the task history scrolls, language, theme and font size stay in the same place. This follows the official
desktop sidebar's habit of putting global actions at the bottom; the contents are this project's existing settings.
[OpenAI desktop sidebar example](https://learn.chatgpt.com/docs/use-chatgpt)

"About & updates" sits in the same row as the settings, at the right. When a new version is found, the information
icon gets a red dot. A click opens a non-modal popover next to the button; its first screen shows the version and an
excerpt of the release notes in the current language. When the backend has a command for the way the program was
installed, it can be copied directly. The full release notes open through a link; the running version, the install
channel and the update policy are collected under "Details".

## Icons and hit areas

Ordinary actions such as send, refresh and zoom use 16 px glyphs. The dropdown arrow is 12 px and shares the selector
with the text. 20 px is kept for stand-alone glyphs that need emphasis. Carbon uses 16 px icons for ordinary buttons
and 20 px for emphasized ones; Primer's 12 px icons include the expand and collapse arrows.
[Carbon Button](https://www.carbondesignsystem.com/building-blocks/core/components/button/specifications) ·
[Primer Octicons](https://primer.style/octicons/usage-guidelines/)

The send arrow is 16 px, centered in a 32 x 32 px button on desktop. On coarse pointers the button grows to
44 x 44 CSS px, and the runner selector is at least 44 px high. Icon buttons have an accessible name and a visible
keyboard focus. 44 px is this page's touch target; WCAG 2.2 AA sets 24 x 24 CSS px as the usual minimum for pointer
targets, with exceptions such as spacing.
[WCAG 2.5.8](https://www.w3.org/WAI/WCAG22/Understanding/target-size-minimum.html) ·
[Primer IconButton](https://primer.style/product/components/icon-button/)

## Glass material

The shells of both side panels, the floating toolbar over the screen and dialogs share one neutral frosted material.
Each surface blurs its background only at the outer layer; the controls inside are told apart with a base color, thin
borders and spacing. Text, icons and the device video stay sharp. Panels with a lot of text use a higher opacity, and
the dark theme has its own surface colors. Fluent Acrylic recommends transparency for floating layers and notes that
adjacent blurred layers show seams; using a high-opacity shell for the permanent sidebars is this project's choice.
[Fluent Acrylic](https://learn.microsoft.com/en-us/windows/apps/design/style/acrylic)

The default style uses solid surfaces, and glass is enabled in browsers that support `backdrop-filter`. When the system
asks for reduced transparency, higher contrast or forced colors, the page goes back to solid surfaces. Contrast is
computed from the foreground against the final composited background: 4.5:1 at least for normal text and 3:1 at least
for graphics that identify a control.
[WCAG text contrast](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html) ·
[WCAG non-text contrast](https://www.w3.org/WAI/WCAG22/Understanding/non-text-contrast.html)

## What to check in a review

1. Switch the runner with the mouse and with the keyboard, type two lines and send. Check the empty draft, the
   sendable draft and the running state. The send arrow lines up with the selector text, and the input grows with its
   content.
2. Switch between Chinese and English and use the extra large font size at 320 px width. Check a long runner name, the
   line-wrapped hint and the space of the send button; touch targets must not cover each other.
3. Compare light, dark, reduced transparency and forced colors. Check the video edges and the overlay marks with a real
   picture or a recorded frame. After changing the font size the device picture is still complete, and a click lands
   on the point of the picture it shows.
