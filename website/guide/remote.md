# Viewer and Remote Use

`android-control viewer` is the control page in a browser: watch the live picture, tap, swipe and type on it, see the device's state, hand tasks to a local Claude Code or Codex, and pause, take over or confirm each step. This page covers opening it, using it from the local network and other machines, and how other agent platforms connect. Every command and option is listed in [CLI](./cli).

[![Viewer and remote access: an operator browser, a read-only viewer, a remote AI client and an external agent platform connect to android-control viewer with an operate token, a read-only token, a Bearer token and a task token; the viewer checks every request and passes it to the daemon over the Unix socket](/diagrams/remote-topology-en-light.svg){.light-only}](../diagrams/remote-topology-en-light.svg){.light-only target="_blank"}
[![Viewer and remote access: an operator browser, a read-only viewer, a remote AI client and an external agent platform connect to android-control viewer with an operate token, a read-only token, a Bearer token and a task token; the viewer checks every request and passes it to the daemon over the Unix socket](/diagrams/remote-topology-en-dark.svg){.dark-only}](../diagrams/remote-topology-en-dark.svg){.dark-only target="_blank"}

## Opening the viewer

```bash
android-control viewer          # in this terminal; Ctrl-C stops it
android-control viewer token    # in another one: the login token and a link that logs in
```

By default the viewer listens on `127.0.0.1:8200` only (change the port with `--port` or `ANDROID_CONTROL_VIEWER_PORT`). **Every HTTP visit needs a login, from this machine too**: the viewer can't tell your own browser from a visit forwarded by a reverse proxy such as frp, nginx or cloudflared, since both come from `127.0.0.1`.

- **Browsers**: open the link `viewer token` prints (`http://127.0.0.1:8200/?token=…`), or paste the token on the login page. A browser stays logged in for 30 days, and the token leaves the address bar.
- **Programs**: send `Authorization: Bearer <token>`.
- The CLI, `android-control mcp` over stdio and `task run` use the local Unix socket and need no login.

Tokens are kept in `viewer-tokens.json` in the data directory (0600). A token is a key: don't paste it into chats or configuration that gets shared.

## The picture {#picture}

[![Control page video: scrcpy-server encodes H.264 on the phone, the daemon passes the frames through unchanged and the browser decodes them with WebCodecs; without scrcpy-server or WebCodecs the daemon sends deduplicated JPEG screenshots, about 3 per second](/diagrams/viewer-video-en-light.svg){.light-only}](../diagrams/viewer-video-en-light.svg){.light-only target="_blank"}
[![Control page video: scrcpy-server encodes H.264 on the phone, the daemon passes the frames through unchanged and the browser decodes them with WebCodecs; without scrcpy-server or WebCodecs the daemon sends deduplicated JPEG screenshots, about 3 per second](/diagrams/viewer-video-en-dark.svg){.dark-only}](../diagrams/viewer-video-en-dark.svg){.dark-only target="_blank"}

| Path | When | What you get |
|---|---|---|
| **H.264 from the phone** (`/video`) | scrcpy-server is available and the browser can decode H.264 with WebCodecs | The phone's own encoder output, passed through without re-encoding; nothing is encoded on the host. 6 Mbit/s, or 2 Mbit/s in the page's low-bandwidth mode. About half a second to the first picture |
| **Screenshots** (`/stream`) | No scrcpy-server for this phone, or no WebCodecs: for example an `http://` page opened at a network address | JPEG screenshots, about 3 per second; identical frames aren't sent again |

- The page tries H.264 first and falls back by itself. Browsers offer WebCodecs only on HTTPS or `localhost`, which is one more reason to use `--lan` (HTTPS) rather than plain HTTP on the network.
- On a slow link the page reports what it has received every 100 ms; when it falls behind, frames are dropped until the next key frame instead of piling up.
- When the phone rotates, the encoder restarts and the page follows with the new size.
- One encoder per phone: low-bandwidth mode applies to every page watching it.

## Tokens: named and read-only

The first token, `owner`, may do everything. Add named tokens, one per person or device, say:

```bash
android-control viewer token add living-room-tv --read-only   # read-only; shows it and links that log in
android-control viewer token add alex                         # may operate, like owner
android-control viewer token list                             # names and roles (not the tokens)
android-control viewer token show alex --new                  # replace it
android-control viewer token remove living-room-tv            # browsers that used it are out at once
```

- A **read-only token** can watch the picture, the device's state and tasks; taps, typing, starting, pausing or confirming tasks and `/mcp` are refused, and a locked phone isn't unlocked for it. The page hides the controls.
- The task log records which token controlled a task, e.g. `viewer:alex`.
- Adding, replacing and removing tokens **takes effect at once**, without restarting the viewer; streams opened with a removed token (video, task events, `/mcp`, task leases) end within 5 seconds.
- The last token that may operate can't be removed; replace it with `show <name> --new`.

### Credentials at a glance

| Credential | Watch picture, state, task events | Tap, type, switch device | Open, pause or approve tasks | `/mcp` | Triggers auto-unlock |
|---|---|---|---|---|---|
| **Operating token** (`owner` or named) | Yes | Yes | Yes | Yes | Yes |
| **Read-only token** (`--read-only`) | Yes | No (403) | No (403) | No (403) | No |
| **Task token** (`Android-Control-Task-Token`) | No | Only through `/mcp`, for its task | No (only `/api/agent/tasks/finish`) | Yes, for its task | Yes, for its task's actions |

## The local network and HTTPS {#lan}

```bash
android-control viewer --lan    # or ANDROID_CONTROL_VIEWER_LAN=1 in the settings file
```

- Same port, listening on the local network too. Only connections from loopback, private ranges (10/8, 172.16/12, 192.168/16), link-local and 100.64/10 (Tailscale) are accepted; `Host` must be one of this machine's names or addresses, and `--lan-host` adds another name.
- **HTTPS on the network**: `http://` from the network is redirected to `https://`; `http://127.0.0.1` on this machine keeps working. The token and the picture are encrypted, and the browser can use WebCodecs for the video.
- **The certificate** is a self-signed one made on this machine (in `viewer-tls/` in the data directory, kept, made again when a new address shows up). The first time, the browser warns that it isn't trusted: check that the SHA-256 fingerprint in the warning's certificate details matches the one printed at startup or by `android-control service status`, then go on.
- **No warning**: use a certificate of your own with `--tls-cert`/`--tls-key` (or `ANDROID_CONTROL_VIEWER_TLS_CERT`/`_KEY`), such as one from mkcert or `tailscale cert`.
- `--tls off` turns HTTPS off; see [Configuration](./configuration#viewer).

Without `--lan`, an SSH tunnel works too: `ssh -L 8200:127.0.0.1:8200 <user>@<host>`, then open `http://127.0.0.1:8200/`.

## As a background service

```bash
android-control service viewer install   # starts at login; reads ANDROID_CONTROL_VIEWER_* from the settings file
android-control service status           # whether it runs, and the HTTPS certificate's fingerprint
```

Installing keeps this shell's `PATH`, so the viewer finds `claude` and `codex`; install again if `PATH` changes. After changing `ANDROID_CONTROL_VIEWER_*` settings, run `service viewer restart`.

## From another machine

The phone is connected to one machine (a small server, say) and you use it from another:

| To | Do |
|---|---|
| Watch and act in a browser | Open `https://<that machine>:8200/?token=…` (the viewer runs with `--lan`) |
| Use an MCP client that takes a URL | `https://<that machine>:8200/mcp` with `Authorization: Bearer <token>`; see [Connect an AI Client](./mcp-clients#connect-by-url-http) |
| Use an MCP client that only starts a command | Build android-control on this machine too and use `android-control mcp --url https://<that machine>:8200` (plus `--ca cert.pem`), with the login token in `ANDROID_CONTROL_VIEWER_TOKEN`. It bridges stdio to that machine's `/mcp` |
| Start AI tasks on that phone | `android-control task run --url https://<that machine>:8200 -- <command>`; see the next section |
| Follow and control tasks there | `android-control task list`, `events <id>`, `pause`, `approve <id>` and the rest, all with `--url` (or `ANDROID_CONTROL_URL`) |

With a self-signed certificate, this machine has to trust it: copy `~/.local/share/android-control/viewer-tls/cert.pem` from the machine with the phone, give android-control commands `--ca cert.pem` (or `ANDROID_CONTROL_CA`), and start Node-based clients with `NODE_EXTRA_CA_CERTS=cert.pem`. If this computer uses a proxy, add the other machine's address to `NO_PROXY`.

## For agent platforms: AI tasks {#for-agent-platforms-ai-tasks}

An AI task lets the control page show each step of an agent and pause, take over or stop it, and the agent waits for you before risky steps; while a task runs, other clients can look but not act on the phone.

**On the same machine**:

```bash
android-control task run --title "Tidy the home screen" --app com.android.settings -- <command that starts the agent>
```

`task run` opens the task, holds its lease and runs the command with the task's token (`ANDROID_CONTROL_TASK_TOKEN`); an `android-control mcp` the command starts takes part in the task. The task ends when the command does; when the task is stopped elsewhere, so is the command. `--app` (repeatable, a name or package name) limits the task to those apps: in any other app each step waits for you first. Without `--app` there is no limit.

**On another machine**: add `--url`, with the login token in `ANDROID_CONTROL_VIEWER_TOKEN`:

```bash
export ANDROID_CONTROL_VIEWER_TOKEN=<token>
android-control task run --url https://<that machine>:8200 --ca cert.pem -- <command that starts the agent>
```

The command gets the task's token, `ANDROID_CONTROL_URL` and `ANDROID_CONTROL_MCP_URL`, and **not the login**. Its agent can keep a plain `android-control mcp`: seeing `ANDROID_CONTROL_URL`, it bridges to that machine with the task's token only. It can also use `$ANDROID_CONTROL_MCP_URL` with the header `Android-Control-Task-Token` over HTTP directly.

**Acting and controlling apart**: the agent has only the task's token, so it acts on the phone for that task but can't pause, resume, take over or approve its own confirmations; a person does that on the control page, or the platform with its login. On the same machine, control requests from the agent's processes (and those they start) are refused as well, over both the Unix socket and the viewer's HTTP API. This isn't an operating system boundary: for real isolation, run the agent as another user, in a sandbox or on another machine.

**A platform without android-control** calls the viewer's API (all with the login token, except the last two):

| Endpoint | What |
|---|---|
| `POST /api/agent/tasks/open`, `{title, owner?, apps?}` | Opens a task. Answers with an event stream: `opened` with `{id, token}` first, then the task's events. **The open connection is the lease**: when it closes, the task is abandoned; a comment every 15 s keeps proxies from closing it |
| `GET /api/agent/tasks` | Recent tasks |
| `GET /api/agent/tasks/<id>/events` | A task's events (replayed, then followed) |
| `POST /api/agent/tasks/<id>/pause` (`resume`, `takeover`, `handback`, `stop`) | Controls the task |
| `POST /api/agent/tasks/<id>/confirm`, `{"approve": true}` | Answers a confirmation |
| `/mcp` with the header `Android-Control-Task-Token` | For the agent: its task's token alone, no login |
| `POST /api/agent/tasks/finish`, `{ok, summary}`, the same header | For the agent: ends the task with a summary |

## Through a reverse proxy or tunnel

When frp, nginx or cloudflared forwards the viewer to the internet:

- The login still applies. After 20 wrong tokens in a minute, wrong ones get `429` for the rest of it; a right token still gets in, so someone guessing tokens can't lock you out.
- Use HTTPS (a real certificate on the proxy), or the token and cookie cross the internet in the clear.
- Something like Tailscale, which only lets your own devices in, is much safer than exposing the port to the internet.

## Security

- A token that may operate can watch the screen, control the phone and run tasks with this machine's Claude Code or Codex login: give it only to people you trust, and if it leaks, `viewer token show <name> --new` or `remove` it at once. Give a read-only token to people who only need to watch.
- See also [Security and Privacy](./security).
