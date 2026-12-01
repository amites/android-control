#!/usr/bin/env python3
"""Generates the site's diagrams, a light and a dark variant each, from one layout."""
import sys
from html import escape
from pathlib import Path

OUT = Path(sys.argv[1])

SANS = ("-apple-system, BlinkMacSystemFont, 'Segoe UI', 'PingFang SC', 'Hiragino Sans GB', 'Microsoft YaHei', "
        "'Noto Sans CJK SC', Helvetica, Arial, sans-serif")
MONO = "ui-monospace, SFMono-Regular, 'SF Mono', Menlo, Consolas, 'Liberation Mono', monospace"

THEMES = {
    "light": dict(
        text="#1f2328", sub="#59636e", line="#59636e", border="#d0d7de", card="#f6f8fa", frame="#d0d7de",
        brand="#3f6212", brandFill="#f7fee7", brandBorder="#65a30d", brandLine="#4d7c0f", brandCard="#ffffff",
        brandCardBorder="#bef264", pillBg="#4d7c0f", pillText="#ffffff", mutedBg="#d0d7de", mutedText="#1f2328",
        okFill="#f0fdf4", okBorder="#16a34a", okText="#166534",
        warnFill="#fffbeb", warnBorder="#d97706", warnText="#92400e",
        badFill="#fef2f2", badBorder="#dc2626", badText="#991b1b",
        blueFill="#eff6ff", blueBorder="#2563eb", blueText="#1e40af",
        purpleFill="#f5f3ff", purpleBorder="#7c3aed", purpleText="#5b21b6",
    ),
    "dark": dict(
        text="#e6edf3", sub="#9198a1", line="#9198a1", border="#3d444d", card="#22272e", frame="#3d444d",
        brand="#bef264", brandFill="#132210", brandBorder="#84cc16", brandLine="#a3e635", brandCard="#1a2c14",
        brandCardBorder="#3f6212", pillBg="#a3e635", pillText="#0b1f17", mutedBg="#3d444d", mutedText="#e6edf3",
        okFill="#0f2a1a", okBorder="#22c55e", okText="#86efac",
        warnFill="#2b1d0a", warnBorder="#f59e0b", warnText="#fcd34d",
        badFill="#2d1215", badBorder="#ef4444", badText="#fca5a5",
        blueFill="#0f1d33", blueBorder="#60a5fa", blueText="#93c5fd",
        purpleFill="#1f1533", purpleBorder="#a78bfa", purpleText="#c4b5fd",
    ),
}

# box styles: (fill, border, title color)
STYLES = {
    "plain": ("card", "border", "text"),
    "brand": ("brandFill", "brandBorder", "brand"),
    "brandCard": ("brandCard", "brandCardBorder", "text"),
    "ok": ("okFill", "okBorder", "okText"),
    "warn": ("warnFill", "warnBorder", "warnText"),
    "bad": ("badFill", "badBorder", "badText"),
    "blue": ("blueFill", "blueBorder", "blueText"),
    "purple": ("purpleFill", "purpleBorder", "purpleText"),
}

PROBLEMS = []


def width_of(s, size, mono=False, bold=False):
    """Rough rendered width; errs on the wide side"""
    if mono:
        return len(s) * size * 0.62
    w = 0.0
    for c in s:
        if ord(c) > 0x2E80:
            w += 1.0
        elif c in "il.,:;'|!·()[]/ ":
            w += 0.32
        elif c in "mwMW@":
            w += 0.86
        elif c.isupper() or c.isdigit():
            w += 0.66
        else:
            w += 0.55
    return w * size * (1.03 if bold else 1.0)


class D:
    def __init__(self, name, w, h, title, label):
        self.name, self.w, self.h, self.title, self.label = name, w, h, title, label
        self.parts = []

    def add(self, s):
        self.parts.append(s)

    def text(self, x, y, s, size=15, color="text", bold=False, mono=False, anchor="start", maxw=None, weight=None):
        tw = width_of(s, size, mono, bold or weight)
        if maxw is not None and tw > maxw:
            PROBLEMS.append(f"{self.name}: '{s}' ~{tw:.0f}px > {maxw:.0f}px")
        fam = "mono" if mono else "sans"
        wt = weight or (700 if bold else None)
        style = f"font-size:{size}px;fill:{{{color}}}" + (f";font-weight:{wt}" if wt else "")
        self.add(f'<text x="{x}" y="{y}" class="{fam}" text-anchor="{anchor}" style="{style}">{escape(s)}</text>')
        return tw

    def rect(self, x, y, w, h, fill, stroke, rx=14, dashed=False, sw=1.5):
        dash = ' stroke-dasharray="7 5"' if dashed else ""
        f = "none" if fill is None else f"{{{fill}}}"
        self.add(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{rx}" fill="{f}" stroke="{{{stroke}}}" '
                 f'stroke-width="{sw}"{dash}/>')

    def pill(self, x_right, y, s, kind="brand"):
        """A pill whose right edge is x_right, vertically centred on y; returns its left edge"""
        bg, fg = {"brand": ("pillBg", "pillText"), "muted": ("mutedBg", "mutedText")}.get(kind, (kind + "Border", "pillText"))
        if kind not in ("brand", "muted"):
            bg, fg = STYLES[kind][1], STYLES[kind][0]
        w = width_of(s, 13, bold=True) + 24
        x = x_right - w
        self.add(f'<rect x="{x:.1f}" y="{y - 13}" width="{w:.1f}" height="26" rx="13" fill="{{{bg}}}"/>')
        self.add(f'<text x="{x + w / 2:.1f}" y="{y + 4.5}" class="sans" text-anchor="middle" '
                 f'style="font-size:13px;font-weight:600;fill:{{{fg}}}">{escape(s)}</text>')
        return x

    def box(self, x, y, w, h, style="plain", title=None, lines=(), tsize=18, lsize=14, dashed=False, mono_lines=(),
            pill=None, pill_kind="brand", pad=22, line_gap=None, title_color=None, rx=14):
        fill, stroke, tcol = STYLES[style]
        self.rect(x, y, w, h, fill, stroke, rx=rx, dashed=dashed)
        inner = w - 2 * pad
        cy = y + pad + tsize * 0.8
        if title:
            avail = inner
            if pill:
                left = self.pill(x + w - pad + 6, cy - tsize * 0.32, pill, pill_kind)
                avail = left - (x + pad) - 10
            self.text(x + pad, cy, title, tsize, title_color or tcol, bold=True, maxw=avail)
            cy += tsize * 0.55
        gap = line_gap or lsize * 1.65
        for i, ln in enumerate(lines):
            cy += gap if (i or title) else 0
            mono = ln in mono_lines
            self.text(x + pad, cy, ln, lsize, "sub", mono=mono, maxw=inner)
        if cy > y + h - 8:
            PROBLEMS.append(f"{self.name}: box '{title}' content overflows its height ({cy:.0f} > {y + h - 8})")

    def arrow(self, pts, color="line", dashed=False, sw=2):
        d = "M" + " L".join(f"{px} {py}" for px, py in pts)
        dash = ' stroke-dasharray="6 5"' if dashed else ""
        mk = {"line": "a-line", "brandLine": "a-brand", "warnBorder": "a-warn", "badBorder": "a-bad",
              "okBorder": "a-ok", "blueBorder": "a-blue", "purpleBorder": "a-purple"}[color]
        self.add(f'<path d="{d}" fill="none" stroke="{{{color}}}" stroke-width="{sw}"{dash} '
                 f'marker-end="url(#{mk})"/>')

    def render(self, theme):
        t = THEMES[theme]
        markers = "".join(
            f'<marker id="{mid}" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="8" markerHeight="8" '
            f'orient="auto-start-reverse"><path d="M0 0 L10 5 L0 10 Z" fill="{t[c]}"/></marker>'
            for mid, c in [("a-line", "line"), ("a-brand", "brandLine"), ("a-warn", "warnBorder"),
                           ("a-bad", "badBorder"), ("a-ok", "okBorder"), ("a-blue", "blueBorder"),
                           ("a-purple", "purpleBorder")])
        body = "\n  ".join(self.parts)
        for k, v in t.items():
            body = body.replace("{" + k + "}", v)
        return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {self.w} {self.h}" width="{self.w}" '
                f'height="{self.h}" role="img" aria-label="{escape(self.label)}">\n'
                f'  <title>{escape(self.title)}</title>\n'
                f'  <defs>{markers}<style>.sans{{font-family:{SANS}}} .mono{{font-family:{MONO}}}</style></defs>\n'
                f'  {body}\n</svg>\n')

    def save(self, path_fmt):
        for theme in THEMES:
            p = OUT / path_fmt.format(theme=theme)
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(self.render(theme))


# ---------------------------------------------------------------- architecture
def architecture():
    d = D("architecture", 1300, 700, "android-control architecture",
          "android-control architecture: AI clients start android-control mcp over stdio, and the optional control "
          "page serves browsers and remote agents over HTTPS; both talk to the daemon over a Unix socket. The daemon "
          "is the only process that talks to the phone, through the adb server and USB: adb shell commands for the "
          "element tree, screenshots and input, and the optional scrcpy-server for live video and a live finger")
    d.rect(16, 16, 1010, 668, None, "frame", rx=24, dashed=True, sw=2)
    tw = d.text(44, 54, "Linux or macOS host", 15, "text", bold=True)
    d.text(44 + tw + 6, 54, "·  launchd, systemd user service or a terminal", 15, "sub")
    # clients
    d.box(48, 88, 290, 112, title="AI client", tsize=19, lines=["Claude Code · Codex ·", "any MCP client"], lsize=15)
    d.arrow([(193, 202), (193, 258)])
    d.text(209, 236, "MCP · stdio", 14, "sub", mono=True)
    d.box(48, 262, 290, 112, title="android-control mcp", tsize=18,
          lines=["one per agent session,", "a thin client"], lsize=15)
    d.box(48, 420, 290, 160, title="Control page", tsize=19, dashed=True, pill="optional", pill_kind="muted",
          lines=["android-control viewer", "live H.264 · AI tasks", "HTTP MCP at /mcp"],
          mono_lines=["android-control viewer"], lsize=14)
    d.arrow([(193, 652), (193, 584)], dashed=True)
    d.text(209, 622, "browsers, remote agents", 14, "sub")
    d.text(209, 644, "HTTPS, login", 14, "sub")
    for y in (318, 500):
        d.arrow([(340, y), (408, y)])
        d.text(374, y - 14, "Unix", 13, "sub", mono=True, anchor="middle")
        d.text(374, y + 26, "socket", 13, "sub", mono=True, anchor="middle")
    # daemon
    d.rect(412, 88, 584, 432, "brandFill", "brandBorder", rx=20, sw=2.5)
    d.text(440, 132, "android-control daemon", 26, "brand", bold=True, maxw=530)
    d.text(440, 160, "the core: the only process that talks to the phone", 15, "sub", maxw=530)
    cards = [
        ("Device supervision", ["adb wire protocol · plug and unplug from track-devices",
                                "state machine: absent → authorized → ready"]),
        ("Tasks and supervisor", ["pause · take over · confirm before risky steps",
                                  "one operator at a time, every step recorded"]),
        ("Lock screen and alerts", ["auto-unlock (opt-in, one attempt) · Telegram or Bark"]),
    ]
    y = 180
    for title, lines in cards:
        h = 56 + 24 * len(lines)
        d.box(436, y, 536, h, "brandCard", title=title, lines=lines, tsize=17, lsize=14, line_gap=24)
        y += h + 14
    d.arrow([(704, 522), (704, 566)])
    d.text(720, 550, "adb wire protocol", 13, "sub", mono=True)
    d.box(412, 570, 584, 92, title="adb server", tsize=18, lines=["127.0.0.1:5037 · started with adb, shared with other tools"],
          mono_lines=[], lsize=14)
    # phone
    d.arrow([(998, 616), (1062, 616)])
    d.text(1030, 604, "USB", 13, "sub", mono=True, anchor="middle")
    d.rect(1066, 88, 218, 574, "brandFill", "brandBorder", rx=34, sw=2.5)
    d.add('<rect x="1145" y="100" width="60" height="8" rx="4" fill="{brandBorder}"/>')
    d.text(1175, 140, "Android phone", 18, "brand", bold=True, anchor="middle", maxw=190)
    d.box(1080, 160, 190, 150, "brandCard", title="adb shell", tsize=16, lsize=13, pad=16, line_gap=24,
          lines=["uiautomator dump", "screencap · input", "am · dumpsys"])
    d.box(1080, 326, 190, 164, "brandCard", title="scrcpy-server", tsize=16, lsize=13, pad=16, line_gap=24,
          dashed=True, lines=["opt-in, pinned v5.0.1", "H.264 video", "live finger", "clipboard · app names"])
    d.text(1175, 548, "nothing installed:", 13, "sub", anchor="middle", maxw=190)
    d.text(1175, 570, "the jar is pushed to", 13, "sub", anchor="middle", maxw=190)
    d.text(1175, 592, "/data/local/tmp and run", 13, "sub", anchor="middle", maxw=190)
    d.text(1175, 614, "with app_process", 13, "sub", anchor="middle", maxw=190)
    d.save("architecture-{theme}.svg")


# ---------------------------------------------------------------- setup flow
def setup_flow():
    d = D("setup-flow", 1200, 660, "First-run setup",
          "First-run setup: build and install the binary, turn on USB debugging on the phone, run android-control. "
          "The guide then goes through language, proxy, background service, the phone (connect, allow USB debugging, "
          "get ready), scrcpy-server (not now by default, download, a local jar or off), optional auto-unlock and "
          "notifications, and MCP registration with Claude Code or Codex. Done steps are skipped")
    top = [
        ("1. Build", ["cargo install --path", "apps/android-control --locked"], "plain"),
        ("2. On the phone", ["Developer options → USB debugging", "connect a data cable"], "plain"),
        ("3. Run android-control", ["in a terminal, as your user,", "not with sudo"], "brand"),
    ]
    xs = [40, 430, 820]
    for (title, lines, st), x in zip(top, xs):
        d.box(x, 32, 340, 112, st, title=title, lines=lines, tsize=18, lsize=14,
              mono_lines=lines if title == "1. Build" else ())
    d.arrow([(382, 88), (426, 88)])
    d.arrow([(772, 88), (816, 88)])
    d.arrow([(990, 146), (990, 186)], color="brandLine")
    d.rect(40, 190, 1120, 344, "brandFill", "brandBorder", rx=20, sw=2)
    d.text(64, 228, "The first-run guide", 20, "brand", bold=True)
    d.text(64, 254, "done steps are skipped · Esc stops it · running android-control again picks up where you left",
           14, "sub", maxw=1070)
    w, gap = 253, 20
    cx = [64 + i * (w + gap) for i in range(4)]
    row1 = [
        ("Language", ["中文 or English", "English by default"], None),
        ("Proxy", ["optional: for the download", "and for notifications"], None),
        ("Background service", ["launchd on macOS,", "systemd user unit on Linux"], None),
        ("Phone", ["connect · Allow USB", "debugging · get ready"], "on the phone"),
    ]
    row2 = [  # right to left
        ("scrcpy-server", ["Not now (default) · Download", "· a local jar · Don't use it"], None),
        ("Auto-unlock", ["PIN or password,", "kept per device"], "optional"),
        ("Notifications", ["Bark or Telegram,", "a test is sent"], "optional"),
        ("MCP registration", ["Claude Code · Codex,", "when found on PATH"], None),
    ]
    for i, (title, lines, pill) in enumerate(row1):
        d.box(cx[i], 276, w, 110, "brandCard", title=title, lines=lines, tsize=16, lsize=14, pad=18,
              pill=pill, pill_kind="brand" if pill == "on the phone" else "muted")
        if i < 3:
            d.arrow([(cx[i] + w + 2, 331), (cx[i + 1] - 3, 331)], color="brandLine")
    for i, (title, lines, pill) in enumerate(row2):
        x = cx[3 - i]
        d.box(x, 406, w, 110, "brandCard", title=title, lines=lines, tsize=16, lsize=14, pad=18,
              pill=pill, pill_kind="muted")
        if i < 3:
            d.arrow([(x - 2, 461), (cx[2 - i] + w + 3, 461)], color="brandLine")
    d.arrow([(cx[3] + w / 2, 388), (cx[3] + w / 2, 403)], color="brandLine")
    d.arrow([(cx[0] + w / 2, 518), (cx[0] + w / 2, 572)], color="brandLine")
    d.box(40, 576, 1120, 64, "ok", title=None, lines=[])
    tw = d.text(64, 614, "All set", 18, "okText", bold=True)
    d.text(64 + tw + 16, 614, "settings in ~/.config/android-control/env · android-control setup --reconfigure "
           "changes them", 14, "sub", mono=True, maxw=1080 - tw - 16)
    d.save("diagrams/setup-flow-en-{theme}.svg")


# ---------------------------------------------------------------- viewer video
def viewer_video():
    d = D("viewer-video", 1240, 560, "Control page video",
          "Control page video: scrcpy-server encodes H.264 on the phone; the daemon passes the frames through "
          "unchanged and the browser decodes them with WebCodecs. Without scrcpy-server, or without WebCodecs, the "
          "daemon takes screenshots over adb and sends deduplicated JPEG frames, about 3 per second")
    w, gap = 242, 64
    xs = [40 + i * (w + gap) for i in range(4)]
    # lane 1
    tw = d.text(40, 46, "Live video", 19, "brand", bold=True)
    d.text(40 + tw + 12, 46, "· preferred: the phone's own encoder, nothing re-encoded on the host", 14, "sub")
    lane1 = [
        ("Phone", ["scrcpy-server", "H.264 encoder"], "brand"),
        ("Daemon", ["ScreenStream", "one encoder per phone"], "brandCard"),
        ("Viewer /video", ["passthrough,", "no re-encode"], "brandCard"),
        ("Browser", ["WebCodecs decode", "HTTPS or localhost"], "brandCard"),
    ]
    for (title, lines, st), x in zip(lane1, xs):
        d.box(x, 66, w, 112, st, title=title, lines=lines, tsize=17, lsize=14)
    labels1 = [("video", "socket"), ("Annex-B", "frames"), ("6 or 2", "Mbit/s")]
    for i in range(3):
        d.arrow([(xs[i] + w + 2, 122), (xs[i + 1] - 3, 122)], color="brandLine")
        d.text(xs[i] + w + gap / 2, 112, labels1[i][0], 12, "sub", mono=True, anchor="middle")
        d.text(xs[i] + w + gap / 2, 142, labels1[i][1], 12, "sub", mono=True, anchor="middle")
    d.text(40, 206, "Flow control: the page acknowledges what it read every 100 ms; when it falls behind, frames are "
           "dropped until the next key frame.", 13, "sub", maxw=1160)
    # lane 2
    tw = d.text(40, 262, "Screenshots", 19, "warnText", bold=True)
    d.text(40 + tw + 12, 262, "· fallback, also without scrcpy-server", 14, "sub")
    lane2 = [
        ("Phone", ["screencap", "over adb shell"]),
        ("Daemon", ["screenshot loop,", "duplicates dropped"]),
        ("Viewer /stream", ["MJPEG, one loop", "per phone"]),
        ("Browser", ["any browser,", "plain HTTP too"]),
    ]
    for (title, lines), x in zip(lane2, xs):
        d.box(x, 282, w, 112, "warn" if x == xs[0] else "plain", title=title, lines=lines, tsize=17, lsize=14)
    labels2 = ["adb shell", "JPEG frames", "3 per second"]
    for i in range(3):
        d.arrow([(xs[i] + w + 2, 338), (xs[i + 1] - 3, 338)], color="warnBorder")
        a, b = labels2[i].split(" ", 1) if i < 2 else ("~3 per", "second")
        d.text(xs[i] + w + gap / 2, 328, a, 12, "sub", mono=True, anchor="middle")
        d.text(xs[i] + w + gap / 2, 358, b, 12, "sub", mono=True, anchor="middle")
    d.box(40, 424, 1160, 108, "warn", title="When the page falls back to screenshots", tsize=16, lsize=14,
          lines=["· no scrcpy-server for this phone (not allowed, declined, or it doesn't start on this phone)",
                 "· no WebCodecs: an http:// page opened at a network address, or a codec the browser refuses"],
          line_gap=24)
    d.save("diagrams/viewer-video-en-{theme}.svg")


# ---------------------------------------------------------------- remote topology
def remote_topology():
    d = D("remote-topology", 1300, 720, "Control page and remote access",
          "Control page and remote access: an operator browser with an operating token, a read-only viewer with a "
          "read-only token, a remote AI client with a Bearer token on /mcp, and an agent platform that keeps the "
          "login while its agent gets only the task token. The viewer checks every request and passes it to the "
          "daemon over the Unix socket; the daemon enforces tasks and drives the phone through adb")
    d.text(40, 48, "Control page and remote access: four roles, four credentials", 24, "text", bold=True)
    d.text(40, 76, "Binds 127.0.0.1 by default; --lan adds the local network over HTTPS (Tailscale's 100.64/10 too). "
           "Every HTTP request needs a token.", 14, "sub", maxw=1220)
    roles = [
        ("1. Operator browser (local or LAN)", "operate", "ok",
         ["Holds an operating token (a 30-day login cookie)", "Watch · tap and type · start and approve tasks"],
         "HTTPS"),
        ("2. Read-only viewer", "view", "blue",
         ["Holds a --read-only token: reads and video only", "Watch the screen and tasks; no actions, no unlock, no /mcp"],
         "HTTPS"),
        ("3. Remote AI client (another machine)", "Bearer", "plain",
         ["HTTPS /mcp with Authorization: Bearer <token>", "or android-control mcp --url for stdio-only clients"],
         "/mcp"),
        ("4. Agent platform (task run --url)", "split", "purple",
         ["The platform keeps the login: open, pause, approve", "The agent gets the task token only: /mcp and finish"],
         "2 tokens"),
    ]
    arrow_col = {"ok": "okBorder", "blue": "blueBorder", "plain": "line", "purple": "purpleBorder"}
    for i, (title, pill, st, lines, lab) in enumerate(roles):
        y = 110 + i * 140
        d.box(40, y, 600, 120, st, title=title, pill=pill, pill_kind=st if st != "plain" else "muted",
              lines=lines, tsize=17, lsize=14, line_gap=26)
        d.arrow([(642, y + 60), (716, y + 60)], color=arrow_col[st])
        d.text(679, y + 48, lab, 12, "sub", mono=True, anchor="middle")
    # viewer
    d.rect(720, 110, 330, 540, "brandFill", "brandBorder", rx=20, sw=2.5)
    d.text(744, 148, "android-control viewer", 20, "brand", bold=True, maxw=290)
    d.text(744, 174, "127.0.0.1:8200 · --lan HTTPS", 13, "sub", mono=True, maxw=290)
    vc = [
        ("Checks on every request", ["· loopback, LAN, Tailscale only", "· Host, Origin, Sec-Fetch-Site",
                                     "· 20 wrong tokens a minute, then 429", "· self-signed or your own cert"]),
        ("Tokens", ["· viewer-tokens.json (0600)", "· changes apply at once",
                    "· revoked streams end within 5 s"]),
        ("Tasks", ["· the open stream is the lease", "· a task token acts for its task",
                   "· it can't pause or approve itself"]),
    ]
    y = 192
    for title, lines in vc:
        h = 50 + 22 * len(lines)
        d.box(736, y, 298, h, "brandCard", title=title, lines=lines, tsize=15, lsize=13, pad=16, line_gap=22)
        y += h + 12
    # daemon and phone
    d.arrow([(1052, 300), (1102, 300)], color="brandLine")
    d.text(1077, 288, "Unix", 12, "sub", mono=True, anchor="middle")
    d.text(1077, 320, "socket", 12, "sub", mono=True, anchor="middle")
    d.box(1106, 230, 168, 140, "brand", title="daemon", tsize=18, lsize=13, pad=16, line_gap=21,
          lines=["enforces tasks,", "scopes and", "confirmations"])
    d.arrow([(1190, 372), (1190, 446)], color="brandLine")
    d.text(1202, 414, "adb", 12, "sub", mono=True)
    d.box(1106, 450, 168, 110, "brandCard", title="Android", tsize=18, lsize=13, pad=16, line_gap=21,
          lines=["phone on USB"])
    d.text(40, 690, "For use over the internet, prefer Tailscale; behind a reverse proxy (frp, nginx, cloudflared), "
           "use HTTPS on the proxy.", 14, "sub", maxw=1220)
    d.save("diagrams/remote-topology-en-{theme}.svg")


# ---------------------------------------------------------------- auto-unlock
def auto_unlock():
    d = D("auto-unlock", 1180, 1220, "Auto-unlock decision flow",
          "Auto-unlock decision flow: read the lock state from dumpsys; an unreadable state means nothing is woken or "
          "typed. A dark screen is woken; an unlocked phone needs nothing. A SIM PIN screen gets nothing. A "
          "swipe-only keyguard is dismissed. A device disabled by an earlier failure, or without a usable PIN or "
          "password, is left alone. Otherwise the keyguard is dismissed, this device's disabled record is written "
          "to disk first, the passcode is typed once, and the record is removed only when the phone is positively "
          "unlocked; anything else leaves auto-unlock disabled until unlock-reset")
    d.text(40, 48, "Auto-unlock: one attempt, disabled unless proven unlocked", 24, "text", bold=True)
    d.text(40, 76, "Off until a PIN or password is saved for the device (passcode set). Runs before an action on "
           "a locked phone.", 14, "sub", maxw=1100)
    mx, mw, rx, rw = 40, 540, 680, 460
    steps = [
        ("Read the lock state", ["dumpsys power and dumpsys window policy"], "plain",
         ("Unreadable: lock state unknown", ["nothing is woken, dismissed or typed"], "warn", "unreadable")),
        ("Wake a dark screen, read again", ["is the keyguard showing?"], "plain",
         ("Not locked", ["nothing to do, the action goes on"], "ok", "no")),
        ("SIM PIN or PUK screen?", ["mSimSecure"], "plain",
         ("Refused, nothing typed", ["unlock the SIM by hand"], "bad", "yes")),
        ("Swipe-only keyguard?", ["not secure"], "plain",
         ("Dismissed", ["no passcode needed"], "ok", "yes")),
        ("Disabled for this device, or no usable passcode?", ["PIN or password of 4+ printable ASCII characters"],
         "plain",
         ("Refused, nothing typed", ["unlock by hand · pattern locks unsupported"], "bad", "yes")),
    ]
    y = 104
    h, gap = 96, 34
    for title, lines, st, (rt, rl, rst, lab) in steps:
        d.box(mx, y, mw, h, st, title=title, lines=lines, tsize=17, lsize=14)
        d.box(rx, y, rw, h, rst, title=rt, lines=rl, tsize=17, lsize=14)
        col = {"warn": "warnBorder", "ok": "okBorder", "bad": "badBorder"}[rst]
        d.arrow([(mx + mw + 2, y + h / 2), (rx - 3, y + h / 2)], color=col)
        d.text((mx + mw + rx) / 2, y + h / 2 - 10, lab, 12, "sub", mono=True, anchor="middle")
        d.arrow([(mx + mw / 2, y + h + 2), (mx + mw / 2, y + h + gap - 3)])
        y += h + gap
    d.box(mx, y, mw, 96, "brand", title="Dismiss the keyguard, write the record", tsize=17, lsize=14,
          lines=["this device's disabled record goes to disk first"])
    d.arrow([(mx + mw / 2, y + 98), (mx + mw / 2, y + 96 + gap - 3)], color="brandLine")
    y += 96 + gap
    d.box(mx, y, mw, 96, "brand", title="Type the passcode once", tsize=17, lsize=14,
          lines=["then watch the lock screen for the result"])
    d.arrow([(mx + mw / 2, y + 98), (mx + mw / 2, y + 96 + gap - 3)], color="brandLine")
    y += 96 + gap
    d.box(mx, y, mw, 96, "plain", title="Positively unlocked?", tsize=17, lsize=14,
          lines=["a read that says \"not locked\"; nothing else counts"])
    d.box(rx, y - 64, rw, 96, "ok", title="Yes: remove the record", tsize=17, lsize=14,
          lines=["auto-unlock stays on, the action goes on"])
    d.box(rx, y + 52, rw, 128, "bad", title="No: the record stays", tsize=17, lsize=14, line_gap=23,
          lines=["still locked, an error, unreadable, a crash or a", "power cut · notification unlock · never retried",
                 "until android-control unlock-reset"])
    d.arrow([(mx + mw + 2, y + 34), (rx - 3, y - 16)], color="okBorder")
    d.text(620, y + 2, "yes", 12, "sub", mono=True, anchor="middle")
    d.arrow([(mx + mw + 2, y + 62), (rx - 3, y + 110)], color="badBorder")
    d.text(620, y + 104, "no", 12, "sub", mono=True, anchor="middle")
    if y + 180 > d.h - 10:
        PROBLEMS.append(f"auto-unlock: height {y + 170} > {d.h}")
    d.save("diagrams/auto-unlock-en-{theme}.svg")


architecture()
setup_flow()
viewer_video()
remote_topology()
auto_unlock()
print("\n".join(PROBLEMS) or "no fit problems")
