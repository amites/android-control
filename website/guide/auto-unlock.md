# Auto-unlock

Off by default. When enabled, MCP actions unlock the phone with your saved PIN or password if it is locked, and so do the read-only screenshot, element-list and `android_wait_for` tools. Auto-unlock hasn't been exercised on a real phone yet; see [Status and limitations](./what-is-android-control#status).

::: danger Understand the risk first
The PIN or password is stored **in plain text** in the data directory. Anyone who can log in to the host as you or as root, read backups of the data directory, or call this MCP server can unlock your phone, and the same code protects the phone's data and accounts. Only enable it on a host you fully control, preferably with a phone dedicated to automation.
:::

## Enable

The first-run guide of `android-control` offers it as an optional step; later, run `android-control setup --reconfigure` and pick Auto-unlock. Or use the command directly:

```bash
android-control passcode set
```

The passcode is saved for the device the daemon is controlling; for another one add `--device <serial or name>`. A PIN or password of 4 or more printable ASCII characters only: **pattern locks aren't supported**. To disable:

```bash
android-control passcode clear           # the controlled device; --device for another
android-control passcode clear --all     # all devices
```

## How it unlocks

[![Auto-unlock decision flow: read the lock state from dumpsys; an unreadable state means nothing is woken or typed; wake a dark screen; nothing to do when unlocked; a SIM PIN screen gets nothing; a swipe-only keyguard is dismissed; a device disabled by an earlier failure, or without a usable PIN or password, is left alone; otherwise the disabled record is written first, the passcode is typed once, and the record is removed only when the phone is positively unlocked](/diagrams/auto-unlock-en-light.svg){.light-only}](../diagrams/auto-unlock-en-light.svg){.light-only target="_blank"}
[![Auto-unlock decision flow: read the lock state from dumpsys; an unreadable state means nothing is woken or typed; wake a dark screen; nothing to do when unlocked; a SIM PIN screen gets nothing; a swipe-only keyguard is dismissed; a device disabled by an earlier failure, or without a usable PIN or password, is left alone; otherwise the disabled record is written first, the passcode is typed once, and the record is removed only when the phone is positively unlocked](/diagrams/auto-unlock-en-dark.svg){.dark-only}](../diagrams/auto-unlock-en-dark.svg){.dark-only target="_blank"}

1. **Read the lock state** from `dumpsys` (`power` and `window policy`). It must positively say whether the screen is on and whether the keyguard is showing. If it doesn't (a ROM with a format that isn't recognised, a failed `dumpsys`), the state is **unknown**: nothing is dismissed or typed, whether a passcode is saved or not. (If the first read was fine and showed a dark screen, the screen is woken before the second read; an unreadable second read stops there.)
2. A dark screen is woken first. Not locked: nothing to do.
3. **A SIM card asking for its PIN or PUK** gets nothing: the phone's passcode would count as a wrong SIM PIN there. Unlock the SIM by hand.
4. A keyguard that isn't secure (swipe only) is dismissed; no passcode is needed.
5. A secure keyguard needs a usable passcode, and auto-unlock must not have been disabled for this device by an earlier failure. Otherwise it stops here and the action reports why.
6. The keyguard is dismissed to bring up the PIN or password entry. **Before the passcode is typed, a "disabled" record for this device is written to disk** (`secrets/unlock-disabled/` in the data directory).
7. The passcode is typed **once**, then the result is watched. Only a read that positively says "unlocked" removes the record.

## Safeguards

- **One attempt.** If the phone is still locked afterwards, or the lock screen's message changes ("Wrong PIN", "Try again in 30 seconds"), auto-unlock is disabled for that device and you are [notified](./notifications). It never tries a second time, so wrong attempts can't pile up towards a lockout or a wipe.
- **Disabled unless proven unlocked.** Because the record is written first, an error while typing, a result that can't be read, the process being killed or the host losing power all leave auto-unlock disabled.
- **Per device.** Passcodes (`secrets/passcodes/<serial>`) and disabled records are kept per device: one device's passcode is never typed into another, and a failure on one device disables that one only.
- **Never in a message.** The passcode never appears in an error, a log line, a notification or the disabled record; typing it reports only which step failed.
- **Not for other screens.** Factory reset protection (the setup wizard asking for the previous Google account) and the "enter password to start Android" screen of full-disk encryption (Android 9 and older) aren't a keyguard: nothing is typed there. Unlock those by hand.

## When the lock state is unknown

On a phone whose `dumpsys` output isn't recognised, android-control keeps working but treats anything that could feed a lock screen with care: typing, Enter, and taps and swipes are refused unless the element tree positively shows the app in front (taps and swipes are allowed when there is no tree at all, as in games and video). Screenshots, reading elements, launching apps, Home, Back and Recents work. `status` says "lock state unknown", and `doctor` explains it. Unlock such a phone by hand. The table is in the [FAQ](../troubleshoot/faq#lock-state-unknown).

## Re-enable after it was disabled

Unlock the phone by hand first. If the passcode was wrong (you changed it, say), save the new one and reset:

```bash
android-control passcode set
android-control unlock-reset
```

If it stopped because of an error during entry or a killed process, the passcode may be fine; once you've checked, `unlock-reset` alone is enough. `unlock-reset` doesn't check the passcode, and `passcode set` and `passcode clear` don't lift the stop. Don't delete files in the data directory to get going again: that removes this safeguard.

`unlock-reset` re-enables the device the daemon controls; for another one add `--device <serial>` (a serial only, not a name, since names change: see `android-control devices`).

::: tip Don't need auto-unlock?
Keep the phone from locking by itself instead: a long *Screen timeout*, or *Stay awake* in Developer options while charging. Leaving the phone without a screen lock at all is simpler still, on a phone dedicated to automation.
:::
