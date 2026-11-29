# Architecture

This describes the Android code as it is. What changed from the iOS project is in [dev/android-port.md](dev/android-port.md);
the reasons behind the main choices are in [decisions.md](decisions.md).

## 1. Overview

One daemon owns the phone. Everything else is a thin client of the daemon's control socket.

```mermaid
flowchart TB
  subgraph clients [Clients]
    MCP["android-control mcp (per agent session, stdio)"]
    CLI["CLI: status, doctor, select, task, ..."]
    VIEW["android-control viewer (control page, HTTP /mcp)"]
    TASK["task run (external agent in a task)"]
  end
  SOCK(("Unix socket, JSON lines, mode 0600"))
  MCP --> SOCK
  CLI --> SOCK
  VIEW --> SOCK
  TASK --> SOCK
  SOCK --> DAEMON["android-control daemon"]
  DAEMON -- "adb wire protocol" --> ADBS["adb server 127.0.0.1:5037"]
  ADBS -- USB --> PHONE["Android phone"]
  subgraph phone [On the phone]
    SHELL["adb shell: uiautomator, screencap, input, am, dumpsys"]
    SCRCPY["scrcpy-server (app_process, shell user)"]
  end
  PHONE --- SHELL
  PHONE --- SCRCPY
```

The daemon holds the device state machine, the optional scrcpy session, the task state and the device lock. MCP and the
CLI never talk to adb themselves.

## 2. Process model

| Process | Lifetime | Job |
|---|---|---|
| `android-control daemon` | Long-running, a user service (launchd on macOS, systemd user unit on Linux) or started by hand | The only process that talks to the phone. Keeps the device state, the scrcpy session and the tasks; serves the control socket |
| `android-control mcp` | One per agent session | MCP stdio server that turns tool calls into daemon requests. With `--url` it bridges stdio to another machine's viewer `/mcp` |
| `android-control viewer` | Opt-in; can be its own service (`service viewer install`) | The control page, and MCP over HTTP (`/mcp`) on the same port. Requires a login token for every request; runs the built-in AI tasks (Claude Code or Codex) |
| `android-control task run` | One per external agent task | Opens a task, holds its lease (the connection) and runs the command in its own process group. With `--url` it works through another machine's viewer |
| `adb server` | Started by `adb` when needed; shared with other tools | Not owned by android-control. The daemon speaks its wire protocol directly and only spawns the `adb` binary to start it |
| One-shot commands (`setup`, `service`, `doctor`, `passcode`, ...) | Short | Setup guide, service management, diagnostics. Except `completions` they load `~/.config/android-control/env` first (variables already in the environment win) |

### Multiple devices and instances

A daemon controls one device at a time. Which one: `ANDROID_SERIAL` (fixed), else the one chosen with `select` or
`android_select_device` (kept across restarts), else automatic: the controlled device stays until it disconnects, then
the first one adb lists is taken. A chosen device that is not connected is offline; the daemon never switches silently.

To control several phones at once, `instance add <name> --device <serial>` registers a named instance: its own daemon,
data directory, control page port and service. The instances share the data root (passcodes, auto-unlock records,
scrcpy-server jar, device leases). A device belongs to one instance through a lease, an `flock` on
`<data root>/devices/<SERIAL>.lock`.

### Local control interface and network boundary

The control socket is a Unix socket with mode 0600 (`$XDG_RUNTIME_DIR/android-control/ctl.sock`, or `ctl.sock` in the
data directory without that variable; `/run/android-control/ctl.sock` for root), speaking JSON lines. Request and
response types and the client live in `actl-protocol` and are shared by MCP, the CLI and the viewer.

- No TCP port is opened by default. The control page is opt-in and binds `127.0.0.1`; `--lan` adds private networks over
  HTTPS (loopback, private, link-local and `100.64.0.0/10` sources only). Details: [task-control.md](task-control.md#5-remote-control-and-lan-access).
- The scrcpy session reaches the phone through adb's `localabstract:` service, so no `adb forward` or host port exists.

## 3. Device state machine

States are in `crates/actl-daemon/src/machine.rs` (`DeviceState`); `supervise.rs` moves them on.

```mermaid
stateDiagram-v2
  [*] --> Absent
  Absent --> NeedsTrust: adb lists it as unauthorized
  Absent --> Offline: adb lists offline or another unusable state
  Absent --> Preparing: adb lists it as device
  NeedsTrust --> Preparing: Allow USB debugging accepted
  Offline --> Preparing: state becomes device
  Preparing --> Ready: display read, scrcpy-server at hand
  Preparing --> Preparing: failed, retried (15 s doubling to 300 s)
  Ready --> Preparing: display unreadable twice in a row
  Ready --> Absent: unplugged (after 3 failed list rounds, or adb says it is gone)
  Absent --> ClaimedElsewhere: another instance holds the lease
  ClaimedElsewhere --> Absent: lease released
  Absent --> NeedsSelection: named instances exist, default instance has no device pinned
```

- Supervision runs every 10 s and at once when `host:track-devices-l` reports a change. A round that finds the device
  lock busy skips instead of queueing.
- "Allow USB debugging?" is the `unauthorized` state. Developer options being off cannot be read from the host: such a
  phone is simply absent from adb's list.
- Preparing reads the display (size, density, rotation) and looks for scrcpy-server in the background: a jar fetched
  before (checksum verified), a local jar named by `ACTL_SCRCPY_SERVER`, or, only when the user allowed it
  (`ACTL_SCRCPY_SERVER=auto`, the setup guide's download choice), the pinned release downloaded and verified. Unset,
  nothing is downloaded. The pinned jar is verified again on the bytes pushed to the phone. It does not need
  scrcpy-server to become Ready: without it, actions use `adb shell`.
- A scrcpy session is opened when something needs it and closed after 60 s without use (and no page watching).
  Opening it again takes about half a second.
- A stuck daemon is restarted by a watchdog thread (about 600 s without any request or round finishing, checked every
  30 s); the service manager starts a new one, which notices the abnormal exit from `run-state.json` and sends a
  `daemon` notification (at most one per 30 minutes).
- Notifications (Telegram, Bark): needs USB debugging allowed, auto-unlock disabled, device offline and back online
  (after `OFFLINE_ALERT_MIN` minutes), daemon restarted unexpectedly. Device notifications carry the device name.

## 4. Two ways to act

- **adb shell**: the baseline. `input tap/swipe/keyevent/text`, `screencap`, `uiautomator dump`, `am`, `dumpsys`. Works
  on every device, 0.3 to 1 s per command.
- **scrcpy session**: H.264 video and a control socket. Used for the live picture, the live finger (down, move and up
  events), non-ASCII text (clipboard paste), app labels, and for taps and swipes while it is open.

If scrcpy-server cannot be had (no download, `ACTL_SCRCPY_SERVER=off`, an unsupported phone), everything except live
video, the live finger, non-ASCII typing and app display names still works. `android_status` and `doctor` say which
path is in use.

## 5. Coordinates

One unit above the device crate: points (dp), `pixels x 160 / density`. A 1080 x 2400 phone at 420 dpi is 411 x 914
points. A full-screen screenshot is scaled to the point size, so its pixels are tap coordinates, and the element tree
reports bounds in the same unit.

`actl-device` works in physical pixels of the current orientation. The daemon multiplies by the display's scale on the
way down and `actl_ui::Source::from_uiautomator(xml, scale)` divides on the way up. Android takes coordinates in the
current orientation, so no conversion for rotation is needed; rotation is only reported.

Region zoom crops from the full-resolution capture and enlarges small regions; the result states the zoom factor and
the formula to convert back (`x + pixel / factor`). After a rotation the same spot has different coordinates: take a
new screenshot.

## 6. Video pipeline (control page)

```mermaid
flowchart LR
  PH["phone: scrcpy-server H.264 encoder"] -- "video socket" --> DM["daemon: ScreenStream"]
  DM -- "Annex-B frames" --> VP["viewer: /video (passthrough, no re-encode)"]
  VP -- "WebCodecs" --> BR[Browser]
  SC["daemon: screenshot loop (adb screencap)"] -- "JPEG, ~3 per second, duplicates dropped" --> HUB["viewer: MjpegHub, one stream per phone"]
  HUB -- "/stream multipart" --> BR
  BR -. "POST /api/video/ack every 100 ms" .-> VP
```

- **H.264 passthrough** (`/video`): the phone's encoder output goes to the page unchanged: a key frame carries its SPS
  and PPS, other frames are plain Annex-B, and the page decodes with WebCodecs. When the phone rotates, the encoder
  restarts and the next key frame brings the new size; the page reconfigures. Bit rate is 6 Mbit/s, or 2 Mbit/s in the
  page's low-bandwidth mode (one encoder per phone, so every page watching it gets the lower rate).
- **MJPEG fallback** (`/stream`): used when there is no scrcpy-server for the phone, or the browser cannot decode the
  stream (no WebCodecs, for example an `http://` page opened at a network address, or a codec the browser refuses).
  The daemon takes screenshots and sends them as `multipart/x-mixed-replace`; identical frames are not repeated. One
  such loop per phone is shared by all pages.
- **Flow control**: the page reports how many bytes it has read every 100 ms. When it falls behind (its confirmation of
  the oldest frame is later than the usual round trip plus slack and jitter, or more is in flight than the link
  delivers), frames wait briefly (up to 400 ms or 1 MiB) and are then dropped until the next key frame, which is asked
  for (at most every 500 ms).
- The page decides the route: it tries H.264, and goes to MJPEG when the server says it cannot stream video or the
  decoder is unsupported.

## 7. Concurrency

The main loop runs on a single-threaded `tokio::task::LocalSet`. Everything about the device is behind one lock, so the
scrcpy session has one owner and the supervisor can tell a long request from a dead device. Requests take different
lanes (`crates/actl-daemon/src/core/dispatch.rs`):

| Lane | Requests | Lock |
|---|---|---|
| Snapshot | `status` snapshot | none (reads the published `watch` snapshot) |
| Device | screenshots, element reads, taps, swipes, typing, keys, apps, waits, device list, logs | the device lock; state-changing requests that queue longer than 30 s are dropped |
| Screen streams | `/video`, `/stream` feeds, task event streams | none |
| Web | `android_web_targets`, `android_web_eval` | their own lock (slow page scripts do not block taps) |
| Install | `android_install_app` | none; installs queue among themselves; a device switch is refused while one runs |
| Apart | crash reports, uninstall | none for the adb stream itself |
| Doctor | `doctor` | this machine's checks without the lock, the phone's with it |
| Select / Setup | device switch, setup steps | the selection latch, then the device lock in steps |
| Task | task open, events, control | handled by the connection |
| Supervision round | every 10 s | `try_lock`: skipped when busy |

Before a request gets the lock it passes admission: caller cancelled, request too old, expected device and view still
the same, task state and scope ([task-control.md](task-control.md)). Looking for scrcpy-server (and downloading it, when allowed) runs in the
background and writes its result under the lock.

## 8. Crates

```mermaid
flowchart BT
  L10N[actl-l10n]
  UI[actl-ui] --> L10N
  PROTO[actl-protocol] --> L10N
  DEV[actl-device] --> UI
  UNL[actl-unlock] --> UI
  MCPC[actl-mcp] --> PROTO
  DAE[actl-daemon] --> DEV
  DAE --> UNL
  DAE --> PROTO
  APP[apps/android-control] --> DAE
  APP --> MCPC
```

| Crate | Job |
|---|---|
| `actl-l10n` | Bilingual text: `tr!` / `trf!` and the log variants. Every string is written as a Chinese and English pair in place; English is the default |
| `actl-ui` | The element tree: `uiautomator dump` XML parsed into elements with the shared kind vocabulary, text search, occlusion, system dialog and keyboard detection, screen geometry |
| `actl-protocol` | The control interface: `Request`, `Response`, `Data`, the socket client, default paths, and the table of environment variables (`env.rs`, checked by tests against the code, `docs/configuration.md` and `packaging/env.example`) |
| `actl-device` | The adb wire client (device list and tracking, shell, exec, sync, `localabstract:`), display and screenshots, `input`, apps and install, logcat and dropbox, Chrome DevTools sockets, and the scrcpy session |
| `actl-unlock` | Auto-unlock rules over a `Screen` trait, and the durable per-device "disabled" records |
| `actl-daemon` | Device state machine and supervision, request dispatch, tools (observe, input, launch, scroll), tasks, notifications, doctor, watchdog, instances and leases |
| `actl-mcp` | The MCP server: tool definitions (`schema.rs`), argument handling, `then` read-back, `android_batch`, stdio and Streamable HTTP transports; it does not depend on the device or daemon crates |
| `apps/android-control` | The binary: CLI, setup guide, service management, `viewer/` (hyper server, login, TLS, streaming), `video/`, task runner (`agent.rs`, `task.rs`), `update/`, `web/` (the page, assembled by `build.rs`) |

## 9. Element tree

`uiautomator dump` runs on the phone and waits for the screen to go idle; on a busy screen it gives up after about
10 s with "could not get idle state", and the daemon then reports that there is no readable tree and tells the caller
to use screenshots. Android classes are mapped onto the kind vocabulary (`Button`, `StaticText`, `Cell`, `TextField`,
`Switch`, `NavigationBar`, `Keyboard`, `Alert`, ...). Bars, the status bar, dialogs and the keyboard are recognised by
conventional resource ids and packages. A label is the node's text, else its content description; a clickable
container without text of its own becomes a `Cell` labelled with its first text. The same tree feeds element search,
occlusion checks (a tap lands on an uncovered part of a covered element), settling (two equal trees in a row and no
progress indicator) and system dialog detection.

## 10. Data directory

Everything is under one root (`$XDG_DATA_HOME/android-control` or `~/.local/share/android-control`; root:
`/var/lib/android-control`), mode 0700.

| Path | Content | Mode |
|---|---|---|
| `state.json` | Selected device, last known display per serial and other persisted daemon state | default |
| `run-state.json` | Running marker, watchdog record and the restart-alert cooldown | default |
| `scrcpy/` | The pinned scrcpy-server jar (`scrcpy-server-v<version>`), shared by all instances | default |
| `secrets/passcodes/<serial>` | Lock screen PIN or password, plain text, only after `passcode set` | 0600 (directory 0700) |
| `secrets/unlock-disabled/` | Per-device records of auto-unlock disabled after a failure | files 0600 |
| `logs/daemon.log` | Event log (rotated), `logs/UNLOCK-DISABLED`: a shadow flag kept for older versions | default |
| `tasks/<id>.jsonl` | Events of the last 50 AI tasks (at most 16,384 events or 16 MiB each) | default |
| `viewer-tokens.json` | Login tokens of the control page (name, role `operate` or `view`, token) | 0600 |
| `viewer-tls/` | Self-signed certificate and key for `--lan` HTTPS | key 0600 |
| `devices/<SERIAL>.lock` | Device leases between instances | default |
| `instances/` | Data directories of named instances | default |

Settings are in `~/.config/android-control/env` (mode 0600), written by the setup guide and read by the service and
the CLI; the registry of named instances is next to it. All variables are listed in
[configuration.md](configuration.md).
