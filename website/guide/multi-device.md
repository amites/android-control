# Several Devices

A host can have several Android phones and tablets connected, but one daemon controls one at a time: every tool and command acts on that one. With a single device you can skip this page. For two agents to control a device each at the same time, see [Several Devices at Once](./instances).

## List and switch

```bash
android-control devices                    # every device adb sees; marks the controlled one
android-control select <serial or name>    # control this one
android-control select auto                # back to automatic choice
```

Agents use `android_list_devices` and `android_select_device`, which do the same.

- A device is named by its adb serial (as `adb devices` shows it), its name, or a part of the name that matches exactly one device. If a name matches several, use the serial.
- After switching, the daemon reads the new device's display and gets a scrcpy session ready when it can, a few seconds. Check with `status` (or `android_status`).
- A device that hasn't allowed this computer yet shows as needing authorization: unlock it and tap *Allow* on "Allow USB debugging?". `devices` and `android_list_devices` say so.
- The control page can switch too; see below.

## Switching on the control page {#control-page}

The device picker at the top of the `android-control viewer` page switches the controlled device.

- **The page follows the daemon.** When the device is switched elsewhere (another tab, `android-control select`, the `android_select_device` tool, or automatically after an unplug), the page notices, says so, and moves its picture and panels to the new device.
- **Actions only go to the device the page shows.** Every action the page sends carries that device's serial; if the daemon no longer controls it, the action is refused, never sent to another phone.
- **When the new device isn't ready**, the picture area says why: not connected, USB debugging not allowed yet, offline, being prepared, or controlled by another instance.
- Only one device is shown at a time; you can't watch two phones side by side in one page.
- Switching is refused while an AI task runs, and while `ANDROID_SERIAL` pins a device.

## Which device is controlled

| Priority | Source | Behaviour |
|---|---|---|
| 1 | The `ANDROID_SERIAL` environment variable | Pins this device; `select` can't switch away |
| 2 | Selected with `select` or `android_select_device` | Saved in `state.json`, so it survives a restart |
| 3 | Automatic (nothing selected, or `select auto`) | The controlled device is kept until it disconnects, then the first one adb lists takes over |

**When the selected device isn't connected**, the state is *Phone not connected*. The daemon doesn't switch to another device by itself, so actions and auto-unlock can't land on the wrong one. After `OFFLINE_ALERT_MIN` minutes you also get an offline notification. `select auto` goes back to automatic choice.

**With automatic choice**, if the controlled device changes during an `android_batch` (it was unplugged and another took over), the batch stops with an error.

## Set up a new device

```bash
android-control select <new device>
android-control setup --reconfigure     # pick Phone: USB debugging and authorization
```

Setup acts on the controlled device, so `select` first. There is nothing else to install per device: the scrcpy-server jar on the host is shared and pushed to each phone when needed.

## Auto-unlock

Passcodes are kept per device:

```bash
android-control passcode set --device <serial or name>
```

Disabling is per device too: if auto-unlock fails on one device, it stops on that one only, until you run `unlock-reset` for it (`--device <serial>` for another one). See [Auto-unlock](./auto-unlock).

## Notifications

A notification's title names the device, so it tells you which one it is about; `status` and `devices` show the same name.

## Tablets

- Coordinates follow the current orientation; take a new screenshot after rotating. Go by the screenshot and `android_status` for the screen size.
- On a two-pane layout (Settings on a tablet, say), give `android_scroll_collect` an `x` inside the pane you want to scroll.
