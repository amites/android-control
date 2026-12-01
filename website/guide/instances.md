# Several Devices at Once (Instances)

One daemon controls one device at a time (see [Several Devices](./multi-device)). For two agents to control a device each without getting in each other's way, give every device an **instance**: a daemon, control socket, control page port and data directory of its own. What you had before is the **default instance**; it keeps running as it is.

## Adding an instance

Have the default instance control the device it keeps first, then give the other one to the new instance:

```bash
android-control devices                                       # the two devices' serials
android-control select <the default instance's device>
android-control instance add tablet --device <the other one's serial>
```

`instance add`:

- shows which device the default instance controls and which the new one gets, and asks (`--yes` doesn't);
- **pins** the default instance to the device it controls: beside named instances the default one no longer chooses a device by itself;
- writes the registration `~/.config/android-control/instances/tablet.env`, with the first free control page port from 8201 (`--port` gives one);
- sets up and starts the services `android-control@tablet` and `android-control-viewer@tablet` (systemd), or `io.github.android-control.instance.tablet` and its `.viewer` (launchd on macOS), and waits for them.

To register a device that isn't connected now, add `--force`. If it is interrupted, `instance list` says so; `instance add tablet --resume` continues, `instance remove tablet` clears it.

Before adding, the default instance's daemon must be running, and the settings and data directories must be the defaults (`~/.config/android-control` and `~/.local/share/android-control`): a changed `XDG_CONFIG_HOME`, `XDG_DATA_HOME` or `ACTL_DATA_DIR` isn't supported with named instances.

## Use

```bash
android-control instance list                     # one line per instance: device, state, control page port
android-control status --all                      # the same
android-control --instance tablet status          # any command for the tablet instance
android-control --instance tablet mcp-config      # the MCP registration, server name android-tablet
```

- Every command takes `--instance <name>`, or the environment variable `ANDROID_CONTROL_INSTANCE`. A `--socket` on the command line wins over an instance named in the environment or the settings file.
- `mcp-config` prints `android-control --socket <absolute path> mcp --local`: `--local` keeps it on that socket, whatever the settings file says. Register one server per agent and each controls its own device; the MCP tools are the same, with no device parameter.
- Control page `http://127.0.0.1:<port>/`: every instance accepts the same login tokens and certificate.
- An instance's own settings (this device's notifications, say) can go in `instances/<name>.env` after the part `instance add` wrote; an empty value clears the shared one. Don't change the part `instance add` wrote.

## Shared and separate

| Shared (in the data root) | Separate (per instance) |
|---|---|
| Passcodes and auto-unlock disabled records (per device) | The daemon, control socket, control page port |
| The scrcpy-server jar | `state.json`, `run-state.json`, tasks, logs |
| The control page's login tokens and certificate | |
| Device leases (`devices/<serial>.lock`) | |

**A device belongs to one instance at a time.** Each instance takes the device's lease before controlling it; while another holds it, the state says "This device is controlled by the instance X", and it isn't touched.

## Removing

```bash
android-control instance remove tablet            # stop its services, then remove them and the registration
android-control instance remove tablet --purge    # its data directory too
```

If its services don't stop, the registration stays and it says so. The default instance stays pinned to its device; with no named instance left, `select auto` goes back to automatic choice.

## Limits

- One daemon doesn't control several devices, and no page shows them all.
- Mutual exclusion holds within one user and one installation; a root daemon beside user daemons isn't supported (`doctor` reports one it can see).
- A named instance has no `service` commands or first-run guide: its services are managed by `instance add` and `instance remove`.
