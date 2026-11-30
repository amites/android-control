# Notifications

The daemon notifies you when the phone needs attention, through whichever channels are configured: [Bark](https://bark.day.app) (an iPhone app) or Telegram. Each event is sent once until it clears, and recovery is announced once.

## When

| Event (`notify-test` name) | When | Repeats | What to do |
|---|---|---|---|
| **Allow USB debugging** (`trust`) | The phone shows "Allow USB debugging?" for this computer (adb lists it as `unauthorized`) | Once, until it is authorized | Unlock the phone, tick *Always allow from this computer*, tap *Allow* |
| **Auto-unlock disabled** (`unlock`) | Auto-unlock failed on a device and won't try there again | Once per device | Unlock by hand, check the passcode, `unlock-reset`; see [Auto-unlock](./auto-unlock) |
| **Phone offline** (`offline`) | The device has been gone for `OFFLINE_ALERT_MIN` minutes (default 10; `0` never) | Once, until it is back | Check the cable, the phone and the host |
| **Back online** (`online`) | The device is back after an offline notification | Once | Nothing |
| **Daemon restarted** (`daemon`) | The previous daemon crashed, was killed, or was restarted by the watchdog after about 600 s stuck | At most once per 30 minutes | Look at `status` and `logs/daemon.log`. Clean stops and `service restart` never send it |

Notification titles name the device, so with several phones you can tell which one it is about.

## Setting up

The easiest way is the guide: the first run of `android-control` asks, and later `android-control setup --reconfigure` with Notifications. Pick Bark or Telegram and enter the key or token; it sends a test message and restarts the daemon so the settings apply.

You can also put them in the [settings file](./configuration#settings-file), `~/.config/android-control/env`, and run `android-control service restart`. If Telegram or your Bark server is slow to reach, set `HTTPS_PROXY` there too.

## Bark

```ini
BARK_SERVER=https://api.day.app   # or your own Bark server
BARK_KEY=your-key
```

## Telegram

```ini
TG_BOT_TOKEN=123456:ABC...
TG_CHAT_ID=your-chat-id
```

## Test

```bash
android-control notify-test           # one per event type, titled "[test]"
android-control notify-test offline   # one type: trust / unlock / offline / online / daemon
```

::: info No notification when the host is down
Notifications come from the daemon. When the background service restarts it after a crash or a watchdog exit, the new process sends the `daemon` notification; if nothing restarts it, or the host itself goes down, nothing is sent. Watching the host needs monitoring of its own.
:::
