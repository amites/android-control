# Design decisions

The decisions that still apply, in the form context, decision, reason, cost. The first group was carried over from
iphone-control; the second group is specific to the Android port. The detailed design of the port is in
[dev/android-port.md](dev/android-port.md).

## Carried over from iphone-control

### D1: The daemon owns the device, MCP is a thin client

- **Decision**: `android-control daemon` is the only process that talks to the phone. `mcp`, the CLI and the control
  page call it over a Unix socket.
- **Reason**: MCP processes are one per agent session, short-lived and may run at the same time. The daemon holds the
  device state, the optional scrcpy session and the task state, and is the single place where requests queue.
- **Cost**: one more protocol layer.

### D2: Auto-unlock is off by default and submits the passcode once

- **Decision**: it needs `passcode set`. Before the passcode is typed, a durable per-device "disabled" record is
  written; it is removed only when the phone is confirmed unlocked. Any failure leaves it disabled until
  `unlock-reset`. Pattern locks are not supported.
- **Reason**: storing a passcode means anyone who can read the data directory can unlock the phone, and repeated wrong
  attempts can lock the phone out or wipe it. The rules are at the top of `crates/actl-unlock/src/lib.rs`.
- **Cost**: one failure needs a person.

### D3: Dependencies are pinned to exact versions

- **Decision**: `Cargo.toml` uses `=x.y.z`, `Cargo.lock` is committed, CI and releases use a pinned toolchain.
- **Reason**: version drift has broken the upstream project before.

### D4: The tool interface follows iphone-control

- **Decision**: the same 18 tools, renamed with the `android_` prefix. Changes are additive: new optional parameters,
  new enum values (`android_press_button` gains `back`, `recents`, `enter`), never a changed meaning.
- **Reason**: an agent that knows one project can use the other, and the regression scripts carry over. Fewer round
  trips matter more than tool speed (a model round trip takes seconds, a tool call well under one), so action tools
  take an optional `then` to return the settled screen, and `android_wait_for` and `android_batch` exist.

### D5: One device is controlled at a time; several devices mean several daemons

- **Decision**: a daemon controls one device. Priority: `ANDROID_SERIAL` (fixed), then the device chosen with `select`
  (kept across restarts), then automatic (the controlled device stays until it disconnects). A chosen device that is not
  connected is offline; the daemon does not switch silently. To drive several phones at once, `instance add` creates one
  daemon per device. Lock screen passcodes and auto-unlock disabled records are per device.
- **Reason**: an action or a passcode landing on the wrong phone is expensive; driving several devices from one process
  would need a device argument on every tool and every lock, session and task route split per device.
- **Cost**: the registry, device leases and a switch protocol to maintain; named instances and the default instance
  must not share a pinned device.

### D6: Text is bilingual in place, English by default

- **Decision**: `ANDROID_CONTROL_LANG=en|zh` picks the language of tool descriptions, results, CLI output, logs and
  notifications. Every string is written as a pair next to its use (`tr!("中文", "English")`), with no separate
  translation catalogue. The default is English. Text read from the phone is not translated.
- **Reason**: both versions sit next to each other when a text changes, and a review can compare them. Clients that
  must act on a result use structured fields (`outcome`, `data`), not wording.
- **Cost**: every new string is written twice.

### D7: Developer tools are opt-in, and the switch is not a security boundary

- **Decision**: nine tools (logcat, crash reports, APK install, uninstall, Chrome DevTools targets and evaluation, screen
  recording start and stop, permission grant and revoke) are
  listed only with `ANDROID_CONTROL_DEV_TOOLS=1`. The daemon accepts the requests regardless. Logs are recorded from the
  first call on and stop after 15 minutes without a call. Uninstall accepts only a package name or the exact display
  name.
- **Reason**: a default tool list that stays short, and fewer ways to do damage by accident. Anyone who can reach the
  control socket (mode 0600) can already control the phone, so a second switch in the daemon would isolate nothing.
- **Cost**: the switch does not stop a local process with access to the socket.

### D8: Tasks and leases live in the daemon

- **Decision**: AI tasks (pause, take over, confirm, step log) are kept by the daemon and enforced at admission. While
  a task runs, only requests with its token act on the phone, or a person who has taken over. A task is bound to the
  device it was opened on. The connection that opened it is its lease: when it drops, the task is abandoned. Events go
  to `tasks/<id>.jsonl`; tasks unfinished at a restart become `interrupted`. Details: [task-control.md](task-control.md).
- **Reason**: supervision only holds if it is applied where the action runs, and the daemon is already the single
  queue. One interface serves the built-in runner and external platforms alike.
- **Cost**: a plain MCP or CLI action is refused while a task runs (take over first). The task token separates callers;
  it is not a permission boundary for processes of the same user.

### D9: The control page requires a login token, also on localhost

- **Decision**: every HTTP request to the viewer needs a token (cookie or bearer). It binds `127.0.0.1` by default;
  `--lan` opens the local network over HTTPS and accepts only local-network sources. Tokens are named and may be
  read-only. Actions are checked for `Host`, `Origin`, JSON content type and the serial of the device the page follows.
- **Reason**: a reverse proxy on the same machine makes remote visitors look like `127.0.0.1`.

### D10: Native installation only, no containers

- **Decision**: a regular user, a per-user service (launchd or systemd user unit), settings in
  `~/.config/android-control/env`, data in `~/.local/share/android-control`.
- **Reason**: the AI tasks of the control page start the user's local agent, whose login and configuration live in the
  user's home directory, out of reach of a container.

## Decisions of the Android port

### D11: Speak the adb server's wire protocol directly

- **Decision**: `actl-device` talks to the adb server on `127.0.0.1:5037` (`host:track-devices-l`, `shell,v2`, `exec:`,
  `sync:`, `localabstract:`). The `adb` binary is only started to bring the server up.
- **Reason**: no process start per action, device tracking from one stream, no `adb forward` ports, and one
  dependency on the user's machine that is easy to install and stays the user's own.
- **Cost**: the protocol subset is ours to maintain. The adb server on the loopback port is reachable by every local
  user (see [SECURITY.md](../SECURITY.md)).

### D12: Points (dp) are the unit above the device crate

- **Decision**: `pixels x 160 / density`; the device crate works in physical pixels of the current orientation.
- **Reason**: a screenshot's pixels are tap coordinates, the element tree uses the same unit, and the imaging code and
  agents see sizes near what an iPhone reports (a 1080 x 2400 phone at 420 dpi is 411 x 914).

### D13: The element tree comes from `uiautomator`, screenshots cover the rest

- **Decision**: `uiautomator dump` XML is mapped onto the kind vocabulary the iOS code already used, so occlusion, bars,
  dialogs and scrolling heuristics are shared. A screen that never goes idle has no tree, and tools say so.
- **Reason**: no on-device component to install, and the same tree on every phone. Games, video and animations have
  no useful tree on any platform; screenshots and coordinates remain for them.
- **Cost**: a dump needs an idle screen and takes up to a few seconds; some manufacturers restrict it (for example
  Xiaomi's "USB debugging (Security settings)").

### D14: scrcpy-server is optional, pinned and verified

- **Decision**: the scrcpy server (v5.0.1) is fetched once into `<data root>/scrcpy/`, checked against a pinned SHA-256,
  pushed to `/data/local/tmp` and run with `app_process`. `ACTL_SCRCPY_SERVER` is `auto` (the user allowed the download), a local jar (not verified) or `off`; unset, nothing
  is downloaded.
  The wire protocol is implemented in `actl-device`; scrcpy's protocol is internal and changes between versions, so the
  version is fixed.
- **Reason**: live H.264 video, a live finger, Unicode typing through the clipboard and app labels, without installing
  anything on the phone. Everything else works through `adb shell` without it.
- **Cost**: a download once the user allows it; a scrcpy release bump means a protocol review and a new hash.

### D15: The control page passes the phone's own video through

- **Decision**: H.264 from scrcpy-server goes to the browser unchanged (WebCodecs); the fallback is MJPEG from
  screenshots (about 3 frames per second, duplicates dropped, one loop per phone). No transcoding, no ffmpeg.
- **Reason**: nothing to encode on the host, low latency, and a fallback that needs nothing from the phone.

### D16: Device identity is the adb serial, app identity is the package name

- **Decision**: `ANDROID_SERIAL` (the variable adb itself reads) fixes the device; tools take a display name or a
  package name for apps; device names in `select` match by serial or by name.
- **Reason**: no new vocabulary for people who already use adb.

### D17: Lock state is read from `dumpsys`, not from the element tree

- **Decision**: `Device::lock_state` asks `dumpsys` (power and window policy); auto-unlock wakes the phone, runs
  `wm dismiss-keyguard`, and types the PIN or password with `input`.
- **Reason**: the keyguard hides parts of the tree, and a dark screen has none. The rules of D2 are unchanged.
