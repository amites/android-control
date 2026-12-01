# CLI

Every command is `android-control <command>`. `--help` shows help (also for each subcommand), `--version` the version. Output is in English by default; `ANDROID_CONTROL_LANG=zh` switches it to Chinese.

`android-control` with no command runs the [first-run guide](./getting-started#first-run) the first time; once set up, it shows the status (and starts the daemon first if it isn't running).

## Global options

These go before the command, for example `android-control --socket /path/ctl.sock mcp`.

| Option | Environment variable | Meaning |
|---|---|---|
| `--data-dir <dir>` | `ACTL_DATA_DIR` | Data directory; defaults in [Configuration](./configuration#directories-and-control-socket) |
| `--socket <path>` | `ACTL_SOCKET` | The daemon's control socket; defaults in the same place |
| `--instance <name>` | `ANDROID_CONTROL_INSTANCE` | Run for this named instance, see [Instances](./instances). A `--socket` on the command line wins over an instance named in the environment or the settings file |

## Running

| Command | What it does |
|---|---|
| `daemon` | The long-running daemon. Usually started by the background service; you can also run it in a terminal |
| `mcp [--url <viewer> [--ca <PEM>]]` | MCP stdio server, started by the AI client. With `--url` (or `ANDROID_CONTROL_URL`), a bridge to another machine's viewer `/mcp`, for a phone on that machine and a client that only starts a command. With a task's token (`ANDROID_CONTROL_TASK_TOKEN`) only that is sent, otherwise the login from `ANDROID_CONTROL_VIEWER_TOKEN` |
| `mcp --local` | Only `--socket`: `ANDROID_CONTROL_URL`, `ANDROID_CONTROL_CA` and `ANDROID_CONTROL_INSTANCE` in the settings file or the environment are ignored |
| `mcp-config` | Prints the command that registers the MCP server with Claude Code: `claude mcp add android -s user … -- <program> --socket <absolute path> mcp --local`. A named instance's server is `android-<name>` |

## Background service

| Command | What it does |
|---|---|
| `service install` | Set up the service that starts at login and start it: a launchd agent on macOS (`~/Library/LaunchAgents/io.github.android-control.plist`), a systemd user service on Linux (`~/.config/systemd/user/android-control.service`) |
| `service uninstall` | Stop and remove the service (data is kept) |
| `service start` / `stop` / `restart` | Start, stop, restart; restart after editing `~/.config/android-control/env` |
| `service status` | Which service is set up, whether the daemon runs, and the viewer's HTTPS fingerprint |
| `service viewer install` / `uninstall` / `start` / `stop` / `restart` | The viewer's own service. It keeps this shell's `PATH` (to find `claude` and `codex`), so install it again if that changes |

On Linux, `sudo loginctl enable-linger "$USER"` lets the user service start at boot without logging in.

## Setup {#setup}

| Command | What it does |
|---|---|
| `setup` | The guided setup: language, proxy, background service, USB debugging and authorization, scrcpy-server, auto-unlock, notifications, MCP registration. Done steps are skipped |
| `setup --reconfigure` | Set up again: all of it, or pick one part (Language, Proxy, Background service, Phone, scrcpy-server, Auto-unlock, Notifications, MCP registration) |

## Checking state

| Command | What it does |
|---|---|
| `status` | Daemon and device state, whether actions go through adb shell or a scrcpy session, recent log |
| `status --all` | Every instance, one line each |
| `doctor` | Layer-by-layer checks (adb, the USB connection, the device, scrcpy-server, instances and the rest) with a fix for each failure |

## Several devices

| Command | What it does |
|---|---|
| `devices` | Every device adb sees; marks the one being controlled |
| `select <serial \| name \| auto>` | Control another device, remembered across restarts; `auto` goes back to automatic choice. See [Several Devices](./multi-device) |
| `instance add <name> --device <serial> [--port <port>]` | One more daemon for another device; also `instance list`, `instance remove <name> [--purge]`. See [Instances](./instances) |

## Auto-unlock

| Command | What it does |
|---|---|
| `passcode set [--device <serial or name>]` | Save the lock screen PIN or password for the controlled device (or another). Asks in the terminal |
| `passcode clear [--device <serial or name>] [--all]` | Delete it, for one device or all |
| `unlock-reset [--device <serial>]` | Re-enable auto-unlock for a device after it was disabled. Doesn't check the passcode: make sure the saved one is right first |

See [Auto-unlock](./auto-unlock).

## Control page and tasks

| Command | What it does |
|---|---|
| `viewer [--port <port>] [--lan] [--lan-host <host>] [--tls auto\|on\|off] [--tls-cert <PEM> --tls-key <PEM>] [--mcp on\|off]` | The control page. Listens on `127.0.0.1:8200` by default; see [Viewer and Remote Use](./remote) |
| `viewer token [--new]` | Show the `owner` login token, links that log in and how to connect to its HTTP MCP; `--new` replaces it |
| `viewer token add <name> [--read-only]`, `list`, `show <name> [--new]`, `remove <name>` | Named tokens, one per person or device; read-only ones can watch but not act |
| `task run [--title <title>] [--owner <name>] [--app <app>…] -- <command>` | Open an AI task and run a command in it; an `android-control mcp` the command starts takes part. The task ends when the command does |
| `task list [--json]` / `task events <id>` | Recent tasks; follow a task's events, one JSON per line |
| `task pause\|resume\|takeover\|handback\|stop <id>` | Control a task, like the buttons on the control page |
| `task approve\|reject <id> [--step <n>]` | Answer the confirmation a task waits on |
| `task finish [--failed] [summary…]` | From inside a task: end it with a summary |

Every `task` subcommand takes `--url <viewer> [--ca <PEM>]` (or `ANDROID_CONTROL_URL`) to work on another machine's phone through its viewer, with the login token in `ANDROID_CONTROL_VIEWER_TOKEN`. Control commands are refused from inside the task itself (the agent's environment or a process it started), except `stop` and `finish`.

## Other

| Command | What it does |
|---|---|
| `notify-test [trust\|unlock\|offline\|online\|daemon]` | Send test notifications, one per event type or only the given one; see [Notifications](./notifications) |
| `completions bash\|zsh\|fish` | Shell completions on stdout |
| `update` | Self-update; see [below](#updates) |

## Shell completion

`android-control completions <bash|zsh|fish>` writes a completion script to stdout. It doesn't read the settings file or connect to the daemon. Descriptions follow `ANDROID_CONTROL_LANG`.

```bash
# Bash: load in the current session (put the source line in ~/.bashrc to keep it)
mkdir -p ~/.config/android-control
android-control completions bash > ~/.config/android-control/completion.bash
source ~/.config/android-control/completion.bash

# Zsh: a directory in fpath, before compinit in ~/.zshrc: fpath=(~/.zsh/completions $fpath)
mkdir -p ~/.zsh/completions
android-control completions zsh > ~/.zsh/completions/_android-control

# Fish: its automatically loaded completion directory
mkdir -p ~/.config/fish/completions
android-control completions fish > ~/.config/fish/completions/android-control.fish
```

Regenerate the file after rebuilding.

## Updates {#updates}

`android-control update` (with `check`, `policy`, `apply`, `unpin` and `recover`) installs signed releases, but only in a build that was given a release repository and a signing key when it was compiled (`ANDROID_CONTROL_RELEASE_REPO`, `ANDROID_CONTROL_RELEASE_PUBKEY`). No published release exists yet, so a build from source has no release channel: `update` reports that and never contacts anything. Update a source build by pulling and rebuilding; see [Build from Source](../deploy/source#upgrade).

## Notes

- **Need the daemon running:** the phone part of `setup`, `status`, `doctor`, `devices`, `select`, `unlock-reset`, `viewer`, `task`, and MCP tool calls.
- **Need an interactive terminal:** `android-control` with no command (the first time), `setup`, `passcode set`.
- **Settings:** every command except `completions` reads `~/.config/android-control/env` when it starts; a variable already in the environment wins. See [Configuration](./configuration#settings-file).
- `cargo build -p android-control --features debug-cmds` adds hidden `debug` diagnostics for development; see [CONTRIBUTING.md](https://github.com/amites/android-control/blob/main/CONTRIBUTING.md).
