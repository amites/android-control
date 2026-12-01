# Connect an AI Client

The client starts the MCP server on demand with `android-control --socket <path> mcp --local`. The last step of the first-run guide registers it with Claude Code and Codex for you; configure other clients by hand as below. When in doubt, run `android-control mcp-config`: it prints the right command for this machine.

## Claude Code and Codex

When the guide finds `claude` or `codex` on `PATH`, it asks whether to register with it. That amounts to:

```bash
claude mcp add android -s user -e ANDROID_CONTROL_LANG=en -- /path/to/android-control --socket <path> mcp --local
codex mcp add android --env ANDROID_CONTROL_LANG=en -- /path/to/android-control --socket <path> mcp --local
```

Open a new session afterwards and the tools are there. `-s user` makes it available in every Claude Code project. The language (and `ANDROID_CONTROL_DEV_TOOLS=1`, when the developer tools are on) go into the command, because MCP clients don't carry your shell's environment. `--local` keeps the server on that socket, whatever `ANDROID_CONTROL_URL` or instance name the settings file has.

If you install Claude Code or Codex later, or want to register again, run `android-control setup --reconfigure` and pick MCP registration, or run the command `android-control mcp-config` prints.

The MCP server connects to the daemon anew for every call, so restarting the daemon (`service restart`) doesn't drop it: a call made during those seconds waits for it to come back. After rebuilding, an MCP process already running is still the old version with the old tools; to get the new ones, run `/mcp` in Claude Code to reconnect (or start a new session).

## Claude Desktop, Cursor and others

Add this to the client's MCP configuration, with the program path and socket that `mcp-config` prints, for example:

```json
{
  "mcpServers": {
    "android": {
      "command": "/home/you/.cargo/bin/android-control",
      "args": ["--socket", "/run/user/1000/android-control/ctl.sock", "mcp", "--local"],
      "env": { "ANDROID_CONTROL_LANG": "en" }
    }
  }
}
```

To turn on the [developer tools](./tools#developer-tools-opt-in), add `"ANDROID_CONTROL_DEV_TOOLS": "1"` to `env`.

macOS has no `XDG_RUNTIME_DIR`, so the socket is `~/.local/share/android-control/ctl.sock`; again, use what `mcp-config` prints. Claude Desktop's configuration file is `~/Library/Application Support/Claude/claude_desktop_config.json`.

::: warning Client and daemon on the same machine
The MCP server reaches the daemon through a local Unix socket. If the client runs on another computer, connect [by URL](#connect-by-url-http) as below. For a client that only starts a command, build android-control on that computer too and use `android-control mcp --url https://<address>:8200` (the login token in `ANDROID_CONTROL_VIEWER_TOKEN`, `--ca cert.pem` for a self-signed certificate), which bridges stdio to HTTP. Or start it over SSH: `"command": "ssh", "args": ["host", "/home/you/.cargo/bin/android-control", "--socket", "/run/user/1000/android-control/ctl.sock", "mcp", "--local"]`, with the path and socket `mcp-config` prints on that host.
:::

## Connect by URL (HTTP) {#connect-by-url-http}

The viewer (`android-control viewer`, or the service from `service viewer install`) also serves MCP over HTTP (Streamable HTTP) on its port, at `/mcp`, with the same tools as stdio. For clients that only take a URL, and agents on another computer.

- **Login**: like the page, it needs a token, as `Authorization: Bearer <token>`. `android-control viewer token` shows it and how to connect.
- **This machine**: `http://127.0.0.1:8200/mcp` (the viewer's port). Claude Code: `claude mcp add --transport http android http://127.0.0.1:8200/mcp --header "Authorization: Bearer <token>"`; in a configuration file `{"type": "http", "url": "http://127.0.0.1:8200/mcp", "headers": {"Authorization": "Bearer <token>"}}`.
- **Another computer on the local network**: the viewer needs `--lan` (`ANDROID_CONTROL_VIEWER_LAN=1`); the address is `https://<this machine's address>:8200/mcp`. With the self-signed certificate made there, the client has to trust it: copy `~/.local/share/android-control/viewer-tls/cert.pem` from that machine and start Node-based clients (Claude Code and others) with `NODE_EXTRA_CA_CERTS=cert.pem`; or give the viewer a certificate of your own (`--tls-cert`/`--tls-key`). If the client uses a proxy, add the machine's address to `NO_PROXY`.
- **In a task**: when an agent platform opens a task with `task run`, the agent's MCP requests carry the header `Android-Control-Task-Token: <the value of ANDROID_CONTROL_TASK_TOKEN>`. That header alone, without a login, is enough: the agent can act on the phone for that task only, with no way to pause or confirm it. See [AI tasks](./remote#for-agent-platforms-ai-tasks).
- **Off**: `viewer --mcp off` (`ANDROID_CONTROL_VIEWER_MCP=off`).

::: warning The token is the key
Whoever has it can control the phone: keep it out of configuration that gets shared, and replace it with `android-control viewer token --new` if it leaks. Only local-network addresses may connect and `Host` is checked; other web pages in a browser can't use it.
:::

## A skill for the agent

The repository has an agent skill, [skills/android-control](https://github.com/amites/android-control/tree/main/skills/android-control), with the habits that make the tools work well: read the element tree before acting, tap by text or resource id, leave screens with Back, name apps by package name, use `then` and `android_wait_for` instead of polling. Copy it into your client's skills directory (for Claude Code, `~/.claude/skills/android-control`) if your client supports skills.

## Tips for the agent

The server already explains the tools to the agent, so usually nothing else is needed. You may want to remind it to:

- Ask you before paying, deleting, sending messages, or changing account or privacy settings.
- Prefer `android_tap_element` over coordinates; games, maps and video only work from screenshots.
- Press `back` to leave a screen rather than swiping from the edge.
