# Task control: several callers, one phone

A phone has one operator at a time ([decisions.md](decisions.md#d5-one-device-is-controlled-at-a-time-several-devices-mean-several-daemons)),
yet many want it: AI tasks on the control page, external agent platforms, a person watching the page, the command line,
scheduled jobs. The daemon has to guarantee:

1. **Exclusivity**: one party acts on the phone at a time, enforced by the daemon, not by good manners.
2. **Attribution**: every action can be traced to a task and a caller.
3. **Supervision**: pause, take over, confirm and cancel take effect at the point of execution; no client can go around
   them.
4. **Stop on error**: when the caller disconnects, the device changes or the service restarts, the task stops. Nothing
   keeps acting unattended.

## 1. Core design

### 1.1 Supervision and execution in the same place

The daemon is the only process holding the phone and every action queues there. Supervision sits in the same place:
each action passes admission (is there a lease, what state is the task in, is it the right device, is the app in
scope) before it runs. The control page, the CLI and MCP are clients; none of them decides by itself that "now is a good
time to act".

### 1.2 Concepts

| Concept | Meaning |
|---|---|
| Principal | A caller: a person, an external platform, or the built-in runner (Claude Code or Codex) |
| Lease | Who holds the device right now; given to the person on take over, back to the task on hand back |
| Task | One piece of work from start to end; belongs to a principal and is bound to the device serial it was opened on |
| Step | One action (proposed, admitted, executed, result), recorded under its task |
| Approval | A pending decision about a sensitive step or an out-of-scope action |

### 1.3 States

Running, paused, takeover (a person acts), waiting (for an approval), and the end states `completed`, `failed`,
`cancelled`, `rejected`, `abandoned` and `interrupted`. Every change is appended to `tasks/<id>.jsonl`. A task still
unfinished when the daemon restarts is recorded as `interrupted`; it does not disappear.

```mermaid
stateDiagram-v2
  [*] --> running
  running --> paused: pause
  paused --> running: resume
  running --> takeover: takeover
  takeover --> running: handback (the agent looks at the screen again first)
  running --> waiting: confirmation needed
  waiting --> running: approve
  waiting --> rejected: reject
  running --> completed: finish
  running --> failed: finish --failed
  running --> cancelled: stop
  running --> abandoned: opener's connection dropped
  running --> interrupted: daemon restarted or device changed
```

### 1.4 Lease: the connection is the proof of life

The party that opens a task keeps a connection open (a Unix socket on this machine; the HTTP event stream of
`POST /api/agent/tasks/open` across machines). That connection is the lease. When it breaks (process exited, crashed,
killed) the task becomes `abandoned` at once and every later action with its token is refused. There is no heartbeat,
so no heartbeat timeout can misfire.

### 1.5 Token, and separating execution from control

- **Actor**: holds the task token (`ANDROID_CONTROL_TASK_TOKEN`; over HTTP the header `Android-Control-Task-Token`) and
  uses it to act on the phone, report steps, ask for confirmation and finish the task.
- **Controller**: on this machine recognised by the process tree (`SO_PEERCRED` plus `/proc` on Linux or `libproc` on
  macOS, see [3.4](#34-the-actor-cannot-control-its-own-task)); across machines it holds an `operate` login token of
  the control page, so execution and control are separated physically (see [5.6](#56-named-tokens-read-only-and-opening-tasks-across-machines)).
- **Limit**: processes of the same system user can read each other's files and environment. The local checks stop an
  agent from approving or resuming itself with its own shell; they are not an operating system boundary. For a hard
  boundary run the agent under another uid or in a sandbox, or on another machine.

### 1.6 Sensitive actions: scope and active confirmation

Coordinates alone cannot tell what a tap does. A task can be limited to some apps (`--app`). Before an action the daemon
looks up the foreground app; outside the scope the action waits for a person. Inside the scope, high-risk steps
(sending a message, paying) are guarded by `android_confirm`, which the agent is told to call.

### 1.7 Re-observation and sub-steps

- After a person has taken over and acted, or after handing back, the daemon marks "must look again": the agent has to
  succeed in one screenshot, element read or `android_wait_for` before its next action is let through, so it does not
  act on an old picture.
- A batch (`android_batch`) re-checks pause, takeover and task end between every step.

### 1.8 Device binding and compatibility

- A task is bound to the serial it was opened on. Switching device is refused during the task. If the cable is pulled,
  requests are refused because the device is missing; plugging the same phone back lets the task go on; switching to
  another device records `interrupted`.
- The built-in runner, `task run` and external platforms use the same control protocol (the Unix socket here, the
  control page's HTTPS proxy from another machine).
- Without a task, plain MCP and CLI calls behave as usual. While a task runs, other clients can look at the screen,
  but their actions are refused with a message that names the task.

## 2. Control interface requests

JSON lines on the Unix socket; the task token goes in the request key `task`.

| Request | Sender | Effect |
|---|---|---|
| `task_open { title, owner, apps? }` | The task's opener | Binds the current device and creates the task; the first line answers `{id, token}`, then the same connection is the lease and carries events |
| `task_events { id }` | Any client | Replays existing events, then follows new ones until the task ends |
| `task_list` | Any client | Recent tasks, including running ones |
| `task_control { id, action, step?, approve?, for_pid? }` | Person or platform | `pause`, `resume`, `takeover`, `handback`, `stop`, `confirm` |
| `task_agent` | Host process | Declares its own PID before starting an agent (verified by `SO_PEERCRED`), so control requests from its descendants are refused |
| `task_check { token }` | Control page | Checks that a token seen on `/mcp` or `/tasks/finish` belongs to a running task |
| `task_step { tool, args }` | Actor | Announces a tool call; waits unless the task is `running`; registers the step number |
| `task_step_done { step, ok, ms, text }` | Actor | Reports the call's duration and result |
| `task_confirm { action, detail }` | Actor | Waits for a person's confirmation |
| `task_note { text }` | Actor or host | Attaches the agent's remark to the next step |
| `task_finish { ok, summary }` | Actor or host | Ends the task with a summary |

## 3. Daemon side

### 3.1 Two-stage admission (`Daemon::handle`)

With a task running:

1. **Before queueing (`Tasks::admit`)**
   - With the current task's token: anything but `running` waits (a caller that disconnects is cancelled at once). The
     request goes to the task's bound serial; switching device is refused; if "must look again" is set, anything but
     looking is refused.
   - Without a token: looking (screenshots, elements, status, app list) is let through. Actions pass only under
     `takeover`, and set "must look again" (lifting a finger is always allowed). Switching device is refused.
   - With the token of an ended or unknown task: refused with "the task ended, stop".
2. **After taking the lock (`Tasks::still`)**: a person may have paused or handed back while the request queued, so the
   state is checked again. On pause, takeover or a pending approval the device lock is released and the request keeps
   waiting; an action a person made after hand back is refused. "Must look again" clears only after a successful look.

### 3.2 Audit log

Each task writes `tasks/<id>.jsonl`; the last 50 tasks are kept. A task has at most 16,384 events or 16 MiB, including
the first `task` event. Once full, ordinary events stop being written, but the first `task` event and the final `done`
event are always written, so a restart does not mistake a finished task for `interrupted` and a slow follower still
receives `done`. Replay takes a snapshot of the sequence number and file length under the lock, releases it and reads
that exact prefix on a blocking thread, so it never stalls the main loop.

### 3.3 External platforms (`android-control task run`)

`android-control task run --title ... [--app ...] -- <command>` creates a task, keeps the lease connection, and starts the
command in its own process group with `ANDROID_CONTROL_TASK_TOKEN` and `ANDROID_CONTROL_TASK_ID` set. An
`android-control mcp` started inside joins the task. The task ends when the command exits (the result follows the exit
code), or earlier when the command calls `task finish [--failed] <summary>` (then it has 5 seconds to exit). If the task
is stopped elsewhere, the whole process group is killed.

### 3.4 The actor cannot control its own task

`pause`, `resume`, `takeover`, `handback` and `confirm` belong to a person or controller; only `stop` is open to the
agent. The daemon refuses two kinds of control request:

1. Requests that carry a task token: the agent's environment has `ANDROID_CONTROL_TASK_TOKEN`, so running
   `android-control task ...` there is refused.
2. Requests from the agent's process tree: the host (control page, `task run`) sends `task_agent` with its PID before
   starting the agent; from then on a control request from any descendant is refused, and the host's own requests pass.
   For control requests sent to this machine's control page over HTTP, the page finds the source PID (on Linux through
   `/proc/net/tcp` and `/proc/*/fd`, on macOS through `libproc`) and passes it as `for_pid` for the daemon to decide.

Every successful control action is logged as a `control` event `{action, by, step?, approve?}`; `by` is
`viewer:<token name>` (with the IP on the network), `cli` or `owner`.

### 3.5 Task scope

`apps` (names or package names; `--app` is repeatable, the control page has an app picker next to the agent) is resolved
to package names when the task is opened; an unknown name is rejected. For a scoped task each action is checked first
(`tasks/scope.rs`):

| Kind | What is checked |
|---|---|
| Launch an app | The target's package name |
| Open a URL | `http` and `https` count as the browser (`com.android.chrome`; another default browser is asked about when it comes to the front); other schemes (`tel:`, `sms:`, `market:`, an app's own) always ask, and approval covers that one call |
| Tap, tap by text, long press, swipe, type, touch, run JavaScript in a page | The foreground app (for JavaScript: the app that shows the page) |
| Install or uninstall an app | Never covered by the scope: always asks |
| Buttons, force-stop, looking at the screen, switching device | Not checked (they are how the agent gets back after a refusal) |

- The system UI and the launchers of the common makers (`com.android.systemui`, `com.google.android.apps.nexuslauncher`,
  `com.android.launcher3`, `com.android.launcher`, `com.sec.android.app.launcher`, `com.miui.home`,
  `com.huawei.android.launcher`, `com.oppo.launcher`) are always in scope: home, lock screen, notification shade and
  recents.
- Leaving the scope puts the task in `waiting`. Approving adds that app to the task's scope; rejecting refuses only that
  step and does not end the task, so the agent can go back. If the foreground app cannot be found, the action is refused
  rather than done blind. The daemon does not hold the device lock while waiting, so a person can take over at any time.

## 4. Known trade-offs

| Topic | Now | Why |
|---|---|---|
| Local token isolation | Token plus process tree stops the usual self-control; across machines the login token and the task token are fully separate | Same-uid processes are not a kernel boundary; use another uid, a sandbox or another machine for a hard one |
| Fine-grained action policy | App scope is enforced; sensitive steps inside the scope rely on `android_confirm` | Avoids blocking normal interaction while the scope guards the outside |
| Observation version | A simple "must look again" flag, set when a person acted and cleared by a successful look | Covers the important person-and-agent hand-offs without a version number on every call |
| Event resume | A reconnect replays the exact prefix of text events | Events are short JSON lines, so a full replay is cheap |
| Cable pulled | The task is not ended: actions fail for want of the device, and plugging the same phone back lets it go on; another device records `interrupted` | Tolerates a cable that glitches |

## 5. Remote control and LAN access

### 5.1 Goal

`android-control viewer` is the browser page, a cross-machine HTTP control plane and a Streamable HTTP MCP gateway, on
one port (8200 by default) with one authentication and one set of checks. It can run as its own user service
(`android-control service viewer install`).

### 5.2 LAN boundary (`viewer --lan`)

- **Explicit**: by default it listens on `127.0.0.1` only. `--lan` (or `ANDROID_CONTROL_VIEWER_LAN=1`) listens on all
  IPv4 interfaces.
- **Source allow-list**: only loopback, private (`10/8`, `172.16/12`, `192.168/16`), link-local (`169.254/16`) and CGNAT
  (`100.64/10`, as Tailscale uses) sources are served; others are dropped.
- **DNS rebinding and CSRF**: `Host` is limited to loopback names, this machine's name and `.local`, its IPv4 addresses
  at startup and `--lan-host` entries; writes carrying a cookie must have an `Origin` of the page itself; reads check
  `Sec-Fetch-Site`.

### 5.3 HTTPS on the same port

- **Sniffing the first byte**: `0x16` (a TLS ClientHello) goes to `tokio-rustls` (10 s handshake limit), anything else to
  plain HTTP. Plain HTTP on loopback is served as before; plain HTTP from the network is answered with `307` to
  `https://<valid Host>:<port><path>` (not 308, so a later `--tls off` is not cached in browsers).
- **Default**: `--tls auto` turns HTTPS on with `--lan` or a given certificate, which also gives network browsers a
  secure context (WebCodecs for the video) and encrypts the token. `--tls on|off` forces it.
- **Certificates**: your own PEM (`--tls-cert`, `--tls-key`, for example from `mkcert` or `tailscale cert`), or a
  self-signed ECDSA P-256 certificate made here (800 days, in `viewer-tls/`, key 0600) whose names cover loopback, the
  host name, `.local`, this machine's IPs and `--lan-host`. The SHA-256 fingerprint is printed at start and by
  `service status`. It is renewed when an IP is added or fewer than 30 days remain.

### 5.4 MCP over HTTP (`/mcp`)

- Streamable HTTP on the page's port (via `rmcp`), with the same `McpServer` as `android-control mcp`, so there is no
  difference in tools ([decisions.md D4](decisions.md#d4-the-tool-interface-follows-iphone-control)). POST bodies up to
  1 MiB, `Content-Length` or chunked; both at once, or a repeated `Content-Length`, are refused to prevent smuggling.
- **Task per request**: one process serves many clients, so the task is bound per request by the header
  `Android-Control-Task-Token`; with it, `android_confirm` is offered and steps are recorded.
- **Switch**: `--mcp on|off` (`ANDROID_CONTROL_VIEWER_MCP`, on by default).

### 5.5 Login and rate limiting

- **Every request is authenticated, loopback included**: pages, API, video, event streams and `/mcp`. A reverse proxy
  (frp, nginx, cloudflared) on this machine makes remote visitors look like `127.0.0.1`.
- **Forms**: in a browser, the one-time link from `viewer token` (`/?token=...`, then a 303 that removes it from the
  address bar) or the login page (`POST /login`) sets a 30-day `HttpOnly; SameSite=Lax` cookie (`Secure` on HTTPS)
  named `actl_viewer_<port>`, whose value is an HMAC-SHA256 of the token: the token itself is not exposed and a rotated
  token invalidates it. Programs send `Authorization: Bearer <token>` (a 401 on `/mcp` carries
  `WWW-Authenticate: Bearer`). Comparisons are constant time.
- **Brute force without a lockout**: wrong tokens are limited to 20 a minute for the whole viewer; past that only
  **wrong** tokens get `429`, while a right token or a logged-in session always passes.

### 5.6 Named tokens, read-only and opening tasks across machines

- **`viewer-tokens.json` (0600)**: `owner` is the first token (can operate). `viewer token add <name> [--read-only]`,
  `list`, `show <name> [--new]` and `remove <name>` manage the rest; the last token that can operate cannot be removed.
  The file's modification time is checked before each verification, so changes apply without a restart, and streams of a
  revoked token (video, events, `/mcp`, task leases) are cut within 5 seconds.
- **Read-only tokens (`view`)**: only `GET` (not `/mcp`) and `POST /api/video/ack`; everything else is `403`. Reading
  elements does not trigger auto-unlock for them, and the page hides every control from `login.role` in `/api/info`.
- **Opening tasks from another machine**: `POST /api/agent/tasks/open` (needs an `operate` token; `{title, owner?, apps?}`)
  asks the daemon for `task_open`; the first SSE event `opened` carries `{id, token}`, then task events follow (a comment
  every 15 s keeps proxies from cutting the stream). **That HTTP response stream is the lease.** The platform keeps
  its login token for `POST /api/agent/tasks/<id>/<action>` and hands only the task token to the remote agent. The
  page accepts `Android-Control-Task-Token` only on `/mcp` and `POST /api/agent/tasks/finish`; every other control
  endpoint refuses it. That separates execution from control across machines.
- **`task run --url <page> [--ca <PEM>]`** reads the login token from `ANDROID_CONTROL_VIEWER_TOKEN`, removes it from the
  environment before starting the command, and gives the command only `ANDROID_CONTROL_TASK_TOKEN`,
  `ANDROID_CONTROL_TASK_ID`, `ANDROID_CONTROL_URL`, `ANDROID_CONTROL_MCP_URL` (and `ANDROID_CONTROL_CA`).

### 5.7 Remote stdio bridge and `task --url`

- **`android-control mcp --url <page> [--ca <PEM>]`** bridges local stdio to the remote `/mcp` at the JSON-RPC level,
  managing `Mcp-Session-Id` and the protocol version itself. Plain requests are forwarded concurrently, notifications
  and server replies in order; HTTP failures come back as JSON-RPC errors so the client does not hang; a `DELETE`
  cleans up the session when stdin closes. With `ANDROID_CONTROL_TASK_TOKEN` set it sends only the task token,
  otherwise `ANDROID_CONTROL_VIEWER_TOKEN`.
- **`task ... --url`**: `--url` and `--ca` apply to every `task` subcommand (falling back to `ANDROID_CONTROL_URL` and
  `ANDROID_CONTROL_CA`), so remote control and event following work as they do locally.
