# Data and Backups

## What's in the data directory

Location: `~/.local/share/android-control` (mode 0700) on Linux and macOS, or under `$XDG_DATA_HOME` when that is set. Settings are in `~/.config/android-control/env` (mode 0600), which holds notification secrets: don't share it either.

| Path | Contents | If lost |
|---|---|---|
| `secrets/passcodes/<serial>` | Per-device lock screen PIN or password, plain text (only with auto-unlock) | Run `passcode set` again |
| `secrets/unlock-disabled/` | Per-device records of auto-unlock disabled after a failure | **A safeguard is gone**: after a wrong passcode the same one could be typed again. Don't delete it to get going; use `unlock-reset` |
| `viewer-tokens.json` | The control page's login tokens (keep them like passwords) | A new `owner` token is made; browsers and MCP clients that used the old ones need the new one |
| `viewer-tls/` | The self-signed certificate and key for the viewer's HTTPS (the key is secret too) | Made again with a new fingerprint: browsers warn once more, and `--ca` needs the new certificate |
| `scrcpy/` | The scrcpy-server jar, if you allowed the download | Downloaded again with `ACTL_SCRCPY_SERVER=auto`, or not at all |
| `state.json` | The selected device and each device's last known display | Automatic device choice until you `select` again |
| `run-state.json` | The daemon's running marker, watchdog record and restart-alert cooldown | Nothing to back up |
| `tasks/` | Events of the last 50 AI tasks | The page no longer shows earlier tasks; nothing else |
| `logs/` | `daemon.log` (rotates at 5 MB) | Nothing that matters |
| `devices/`, `instances/` | Device leases and the data of named [instances](../guide/instances) | Leases are made again; an instance's own tasks and logs are gone |

USB debugging authorizations aren't in it: the host's adb key is in `~/.android/` (`adbkey`, `adbkey.pub`), and the phone remembers the key it allowed. Without that key, the phone asks "Allow USB debugging?" again.

::: danger These are secrets
With auto-unlock, the data directory contains the phone's PIN or password in plain text, and the viewer's tokens control the phone. `~/.android/adbkey` lets a computer use every phone that allowed it. Never commit or share them, and keep backups encrypted.
:::

## Back up

```bash
android-control service stop
tar czf android-control-data.tar.gz -C ~/.local/share android-control
cp ~/.config/android-control/env android-control-env       # settings
tar czf adb-keys.tar.gz -C ~ .android/adbkey .android/adbkey.pub   # optional: avoids re-allowing USB debugging
android-control service start
```

If the daemon runs in the foreground, stop it with Ctrl-C in its terminal first.

## Move to a new host

[Build and install](./source) on the new host first, but don't run `android-control` yet. Restore the data directory and the settings file to the same locations (and `~/.android/adbkey*` if you backed them up), then run `android-control`. With the adb key restored, the phone doesn't ask to allow USB debugging again; otherwise tap *Allow* once more.

The background service and the MCP registration hold the program's path on the old host; the guide sets them up again on the new one.
