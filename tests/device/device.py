"""What run.py and scenarios.py share: reading the device out of the tools' answers, checking an answer against
what is expected of it, and a few texts in both languages.

The tools answer in Chinese or English (ANDROID_CONTROL_LANG of the daemon and the MCP server), and the phone has
its own language, so nothing here depends on either: an expected text is given in both languages (`T`), and app
names are read from the phone (`android_list_apps`). Phones differ in which apps and which launcher they have, so
apps are looked up by package name among the installed ones and a step that needs one the phone lacks is skipped."""

import os
import re
import struct
from dataclasses import dataclass, field

SETTINGS = "com.android.settings"
CHROME = "com.android.chrome"
# The Clock app has a different package name on Google's phones and on AOSP ones; a maker's own isn't known
CLOCKS = ("com.google.android.deskclock", "com.android.deskclock")
# Packages that show the home screen and the system's own screens (the list of the task scope in
# crates/actl-daemon/src/tasks/scope.rs): the system UI, and the launchers of the common makers
SYSTEMUI = "com.android.systemui"
LAUNCHERS = (
    "com.google.android.apps.nexuslauncher",
    "com.android.launcher3",
    "com.android.launcher",
    "com.sec.android.app.launcher",
    "com.miui.home",
    "com.huawei.android.launcher",
    "com.oppo.launcher",
)


def T(zh: str, en: str) -> list[str]:
    """A text the tools say, in both languages: either one counts"""
    return [zh, en]


NOT_FOUND = T("没找到", "Not found")
CHANGED = T("界面有变化", "the screen changed")
UNCHANGED = T("界面和操作前一样", "the screen is the same")
APPEARED = T("已出现", "Appeared")
DISAPPEARED = T("已消失", "Disappeared")
NOT_DISAPPEARED = T("没消失", "did not disappear")
NO_FOCUS = T("没有输入框获得焦点", "No text field has focus")
NO_SCRCPY = T("没有 scrcpy-server", "no scrcpy-server")
AFTER = T("操作后的界面", "after the action")
EMPTIED = T("已清空", "Emptied")
AUTO_UNLOCK = T("操作时会自动解锁", "actions unlock automatically")
# What the daemon says when it can't unlock the phone itself (crates/actl-unlock); matched in lower case
MANUAL_UNLOCK = ["人工解锁", "unlock it by hand", "unlock by hand"]


class ManualUnlockRequired(RuntimeError):
    """The call ended and asks for the phone to be unlocked by hand: the failure is recorded and nothing else is sent"""


def manual_unlock_required(text: str, is_error: bool) -> bool:
    low = text.lower()
    return is_error and any(s in low for s in MANUAL_UNLOCK)


def ready(status_text: str) -> bool:
    """Does android_status say the phone can be controlled? It then knows the screen's size; a phone that isn't
    connected, authorized or prepared gets only the daemon's own line"""
    return bool(_SCREEN.search(status_text))


_UNLOCKED = re.compile(r"先自动解锁了,用时 ([\d.]+) 秒|unlocked first, which took ([\d.]+) s")
# `Name (Model, Android 15, SERIAL)`, in Chinese `Name(Model Android 15,SERIAL)` (core::device_label); the model may
# hold spaces, the serial doesn't (an adb serial, or host:port over Wi-Fi)
_DEVICE = re.compile(r"\(([^()]*?), Android ([\w.]+), ([^\s(),]+)\)|\(([^()]*?) Android ([\w.]+),([^\s(),]+)\)")
# a phone adb says nothing more about is listed by its serial alone
_DEVICE_BARE = re.compile(r"(?:→ (?:正在控制|controlled) |^ {2})(\S+) (?:自动解锁密码|auto-unlock passcode)")
_DEVICE_LINE = re.compile(r"自动解锁密码|auto-unlock passcode")
_PINNED = re.compile(r", (\S+) selected:|选定了 (\S+):")
_SCREEN = re.compile(r"(?:屏幕|Screen): (\d+(?:\.\d+)?)x(\d+(?:\.\d+)?)")
_FOREGROUND = re.compile(r"^(?:前台 App|Foreground app): (\S+)", re.M)
_OPENED_IN = re.compile(r"(?:前台|foreground) ([\w.]+)")
_ELEMENT = re.compile(r'^(\w+) "((?:[^"\\]|\\.)*)"(.*?) @\((-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?)\) (\d+(?:\.\d+)?)x(\d+(?:\.\d+)?)')
_QUOTED = re.compile(r'\w+="[^"]*"')
FIELDS = ("TextField", "SearchField")


def unlock_seconds(text: str) -> float:
    """How long the answer says the phone took to unlock first (0: it didn't have to)"""
    m = _UNLOCKED.search(text)
    return float(m.group(1) or m.group(2)) if m else 0.0


@dataclass
class Element:
    kind: str
    label: str
    rest: str
    x: float  # the center, as the lines of android_list_elements give it
    y: float
    w: float
    h: float

    @property
    def value(self) -> str | None:
        m = re.search(r'value="([^"]*)"', self.rest)
        return m.group(1) if m else None

    @property
    def flags(self) -> set[str]:
        """The state words after the text: checked, unchecked, disabled, focused, selected"""
        return set(_QUOTED.sub("", self.rest).split())


def elements(text: str) -> list[Element]:
    """The elements in an answer of android_list_elements (or after `--- Screen after the action ---`). The line of
    an element without text (`Image id="…"`) has no quoted label and is left out"""
    out = []
    for line in text.splitlines():
        if m := _ELEMENT.match(line.strip()):
            out.append(Element(m[1], m[2], m[3], *(float(m[i]) for i in range(4, 8))))
    return out


def labels(text: str) -> set[str]:
    return {e.label for e in elements(text)}


def after_action(text: str) -> str:
    """The part of an answer that follows the screen after the action (everything when there is none)"""
    for marker in ("--- 操作后的界面 ---", "--- Screen after the action ---"):
        if marker in text:
            return text.split(marker, 1)[1]
    return text


# Rows of the main Settings screen that lead to a page of their own on the phones I know; others are taken in the
# order they appear. The names are English: a phone in another language falls back to that order
_ROW_NAMES = ("network & internet", "connected devices", "apps", "display", "battery", "storage", "about phone", "sound & vibration")


def rows(text: str, screen_h: float) -> list[Element]:
    """List rows that open a page when tapped, best first: not toggles, not disabled, not the search bar, not at the
    very top or bottom of the screen; the rows with a known name come first"""
    out = []
    for e in elements(text):
        if e.kind not in ("Cell", "Button") or not 0 < len(e.label) <= 40:
            continue
        if e.flags & {"checked", "unchecked", "disabled"} or "search" in e.label.lower():
            continue
        if not screen_h * 0.15 < e.y < screen_h * 0.9:
            continue
        out.append(e)
    known = [e for n in _ROW_NAMES for e in out if e.label.lower() == n]
    return known + [e for e in out if e not in known]


def field_text(text: str, focused_only: bool = True) -> list[str]:
    """What the text fields in an answer hold: their value, else their label (an empty field reads its placeholder)"""
    return [e.value if e.value is not None else e.label for e in elements(text)
            if e.kind in FIELDS and (not focused_only or "focused" in e.flags)]


@dataclass
class Device:
    model: str = "?"
    android: str = "?"
    serial: str = ""
    w: float = 0
    h: float = 0
    live: bool = False  # android_status reports a scrcpy session (live finger, non-ASCII text)
    locked: bool = False
    apps: dict[str, str] = field(default_factory=dict)  # package name → the name the phone shows

    def line(self) -> str:
        how = "scrcpy" if self.live else "adb shell"
        return f"{self.model}, Android {self.android}, {self.w:g}x{self.h:g} pt, {how}, {self.serial}"

    def name(self, package: str) -> str:
        """The app's name on this phone (to launch it the way an agent would), or its package name"""
        return self.apps.get(package, package)

    def find(self, *packages: str) -> str | None:
        """The first of these packages the phone has (None: none of them)"""
        return next((p for p in packages if p in self.apps), None)

    @property
    def clock(self) -> str | None:
        return self.find(*CLOCKS)


def controlled(devices_text: str, status_text: str = "") -> tuple[str, str, str]:
    """(model, Android version, serial) of the device being controlled, from android_list_devices: the line with the
    arrow when several are connected, else the only one"""
    lines = [ln for ln in devices_text.splitlines() if "→" in ln] or devices_text.splitlines() + status_text.splitlines()
    for ln in lines:
        if m := _DEVICE.search(ln):
            g = [x for x in m.groups() if x is not None]
            return g[0], g[1], g[2]
    for ln in lines:
        if m := _DEVICE_BARE.search(ln):
            return "?", "?", m[1]
    return "?", "?", ""


def device_lines(devices_text: str) -> list[str]:
    """The lines of android_list_devices that are devices (one each)"""
    return [ln for ln in devices_text.splitlines() if _DEVICE_LINE.search(ln)]


def pinned_serial(devices_text: str) -> str | None:
    """The device the list says is selected, if it does (its first line: `2 connected, SERIAL selected:`)"""
    m = _PINNED.search(devices_text.splitlines()[0] if devices_text else "")
    return (m[1] or m[2]) if m else None


def is_expected(d: Device) -> bool:
    """With EXPECT_SERIAL set, whether `d` is that device (in either case); says so when it isn't. Two instances
    tested side by side must each be on its own device before doing anything (instances.py)"""
    want = os.environ.get("EXPECT_SERIAL", "").strip()
    if want and want.upper() != (d.serial or "").upper():
        print(f"--- controlling {d.serial or 'no device'}, not EXPECT_SERIAL={want}: stopped before any step", flush=True)
        return False
    return True


def read_status(d: Device, text: str) -> Device:
    if m := _SCREEN.search(text):
        d.w, d.h = float(m[1]), float(m[2])
    d.live = input_is_live(text)
    d.locked = is_locked(text)
    return d


def foreground(status_text: str) -> str:
    """The package of the app in front, from android_status (empty when it doesn't say)"""
    m = _FOREGROUND.search(status_text)
    return m[1] if m else ""


def opened_in(answer: str) -> str:
    """The app an android_open_url answer says is in front: `Opened https://… (foreground com.android.chrome)`"""
    m = _OPENED_IN.search(answer)
    return m[1] if m else ""


def is_launcher(package: str) -> bool:
    """Is this package the home screen? A launcher of the makers I know, or any package that says it is one"""
    return package in LAUNCHERS or "launcher" in package.lower()


def is_system_screen(package: str) -> bool:
    """The home screen or the system UI (the recent apps screen is drawn by one or the other)"""
    return is_launcher(package) or package == SYSTEMUI


def is_locked(status_text: str) -> bool:
    """Does android_status say the phone is locked? Its line reads `锁屏: 已锁屏(…)` / `Locked: locked (…)`"""
    line = next((ln for ln in status_text.splitlines() if ln.startswith(("锁屏:", "Locked:"))), "")
    return line.partition(":")[2].strip().startswith(("已锁屏", "locked"))


def input_is_live(status_text: str) -> bool:
    """Does android_status say there is a scrcpy session? Its line reads `输入方式: scrcpy(实时)` /
    `Input: scrcpy (live)`, else `adb shell(…)`"""
    line = next((ln for ln in status_text.splitlines() if ln.startswith(("输入方式:", "Input:"))), "")
    return line.partition(":")[2].strip().startswith("scrcpy")


def read_apps(d: Device, text: str) -> Device:
    """Takes the `name<TAB>package` lines of android_list_apps"""
    for ln in text.splitlines():
        name, tab, package = ln.partition("\t")
        if tab and package.strip():
            d.apps.setdefault(package.strip(), name.strip())
    return d


def jpeg_size(data: bytes) -> tuple[int, int] | None:
    """(width, height) of a JPEG, from its frame header; PNG too. None when it is neither"""
    if data[:8] == b"\x89PNG\r\n\x1a\n":
        return struct.unpack(">II", data[16:24])
    if data[:2] != b"\xff\xd8":
        return None
    i = 2
    while i + 9 < len(data):
        if data[i] != 0xFF:
            i += 1
            continue
        marker = data[i + 1]
        if marker in (0xC0, 0xC1, 0xC2):
            h, w = struct.unpack(">HH", data[i + 5 : i + 9])
            return w, h
        if marker in (0xD8, 0x01) or 0xD0 <= marker <= 0xD7:
            i += 2
            continue
        i += 2 + struct.unpack(">H", data[i + 2 : i + 4])[0]
    return None


def enlarged_region(size: tuple[int, int] | None, width: float, height: float) -> bool:
    """A region's picture is cut from the full-resolution screenshot: larger than the region in points, and in the
    region's shape (within 2 %)"""
    if size is None or width <= 0 or height <= 0 or size[1] <= 0:
        return False
    ratio = width / height
    return size[0] > width and abs(size[0] / size[1] - ratio) < 0.02 * ratio


def _says(text: str, want) -> bool:
    """`want`: a text, or the same text in several languages (any one of them)"""
    return any(w in text for w in ([want] if isinstance(want, str) else want))


def judge(expect: dict, text: str, is_error: bool, seconds: float, images: list[tuple[int, int] | None]) -> list[str]:
    """What is wrong with an answer, given what the step expects of it (nothing expected: only that it isn't an
    error). `expect`:

      error   true: the tool must refuse (an error result); default false
      has     texts the answer must contain; each a text, or a list of alternatives (the two languages)
      lacks   texts it must not contain, likewise
      max_s   seconds it may take, not counting an automatic unlock the answer reports
      image   [width, height] the returned picture must have, in pixels (±1)
    """
    wrong = []
    if bool(expect.get("error", False)) != is_error:
        wrong.append("was refused" if is_error else "should have been refused")
    for w in expect.get("has", []):
        if not _says(text, w):
            wrong.append(f"doesn't say {w!r}")
    for w in expect.get("lacks", []):
        if _says(text, w):
            wrong.append(f"says {w!r}")
    if "max_s" in expect and seconds - unlock_seconds(text) > expect["max_s"]:
        wrong.append(f"took {seconds - unlock_seconds(text):.2f}s, over {expect['max_s']:g}s")
    if "image" in expect:
        want = tuple(expect["image"])
        got = images[0] if images else None
        if not got or any(abs(g - w) > 1 for g, w in zip(got, want)):
            wrong.append(f"picture is {got}, not {want}")
    return wrong
