"""Real-device scenarios for the tools themselves: the device cases that can be repeated by a script, each check a
PASS / FAIL line (tasks.py does the same for AI tasks).

    pip install -r tests/device/requirements.txt
    python tests/device/scenarios.py                  # every scenario except `lock` and `url`
    python tests/device/scenarios.py typing batch     # only these
    python tests/device/scenarios.py --lock lock      # locks the phone and lets it unlock itself: read below first
    python tests/device/scenarios.py --url url        # opens https://example.com in the default browser (leaves a tab there)
    python tests/device/scenarios.py --lock --url     # everything

Scenarios:

  tools      the tools run.py's default steps don't use: tap by coordinates, terminate, list apps and devices,
             selecting the device already selected, an enlarged region, then=screenshot
  typing     typing with no text field in focus is refused and types nothing; text typed into Settings' search field
             is read back, again when typed a second time
  editing    replace and empty the focused text (non-ASCII text only with a scrcpy session, and refused with a clear
             error without one), read element-limit metadata, and wait for a visible Settings row to disappear
  fresh      a tap right after a cold start isn't swallowed; then=elements shows the page after the tap, not the one
             before
  batch      android_batch runs its steps in order and answers for each; a tap that found nothing stops it and the
             rest is not done
  delivery   one Settings row tap reports delivery and opens the row's page; a missing target reports not_sent
  collect    find a Settings row without tapping it, then collect rows from two different viewports
  navigation Back returns from a Settings page to the list; Recents shows the system's screen; Home leaves
  menu       a long press on a home-screen icon takes about as long as it was asked to; Home closes the menu and an
             app started right afterwards stays in front
  url        a link opened right after its browser was terminated opens in a browser; text on the web page can be
             waited for; a link nothing handles is refused
  lock       the lock button locks within seconds, again and again; the next action unlocks first and says so; a tap
             right after unlocking isn't swallowed

A scenario that needs something the phone lacks (a search field in Settings, a launcher icon to press) says SKIP and
goes on. `lock` needs the phone to lock when the power key turns the screen off (the setting "Power button instantly
locks", or a short "Lock after screen timeout"): it waits 10 s for the status to say so.

`lock` types the saved PIN into the phone. If the PIN saved for this device is not this device's
(`android-control devices` says whether one is saved; `android-control passcode set` saves it), the phone counts a
wrong attempt and automatic unlocking is switched off. Make sure of it, then pass --lock.

Everything else is harmless by design: Home, Back, Settings, its search field, scrolling, screenshots. Nothing is
sent, bought, deleted or changed. Environment: MCP_CMD, MCP_URL, SHOTS_DIR as for run.py. Exit code 1 if any check
failed. Paste the output into the pull request (CONTRIBUTING.md, "Required tests").
"""

import argparse
import asyncio
import base64
import json
import os
import shlex
import sys
import time
import traceback

from mcp.client.stdio import StdioServerParameters

import device as dev
from run import Runner, connect

results: list[bool] = []
MISSING = "No such button xyz"
NO_SUCH_APP = "No Such App xyz"
# a text with a character adb's `input text` can't type: it goes through the scrcpy session
NON_ASCII = "café"


def short(text: str, n: int = 170) -> str:
    one = " ".join(text.split())
    return one if len(one) <= n else one[: n - 1] + "…"


def check(case: str, what: str, ok: bool, got: str = "") -> bool:
    results.append(bool(ok))
    print(f"{'PASS' if ok else 'FAIL'} [{case}] {what}" + (f"  ← {short(got)}" if got else ""), flush=True)
    return bool(ok)


def skip(case: str, why: str):
    print(f"SKIP [{case}] {why}", flush=True)


def says(text: str, want) -> bool:
    return any(w in text for w in ([want] if isinstance(want, str) else want))


class Phone:
    """The MCP session, with answers as (is_error, text, seconds, picture sizes)"""

    def __init__(self, session, d: dev.Device):
        self.s = session
        self.d = d

    async def result(self, name: str, args: dict | None = None, timeout: float = 90):
        res = await asyncio.wait_for(self.s.call_tool(name, args or {}), timeout)
        text = "\n".join(c.text for c in res.content if c.type == "text")
        if dev.manual_unlock_required(text, bool(res.is_error)):
            raise dev.ManualUnlockRequired(text)
        return res, text

    async def call(self, name: str, args: dict | None = None, timeout: float = 90):
        t = time.time()
        res, text = await self.result(name, args, timeout)
        dt = time.time() - t
        sizes = [dev.jpeg_size(base64.b64decode(c.data)) for c in res.content if c.type == "image"]
        return bool(res.is_error), text, dt, sizes

    async def ok(self, case: str, name: str, args: dict | None = None) -> str:
        """A step the scenario only needs to have worked (getting somewhere); a failure is a failed check"""
        err, text, dt, _ = await self.call(name, args)
        if err:
            check(case, f"{name} {json.dumps(args or {}, ensure_ascii=False)} works", False, text)
        elif took := dev.unlock_seconds(text):
            # worth knowing when reading the times and whatever fails next
            print(f"NOTE [{case}] {name} unlocked the phone first ({took:.1f}s of {dt:.1f}s)", flush=True)
        return text

    async def home(self, case: str):
        await self.ok(case, "android_press_button", {"button": "home"})

    async def front(self) -> str:
        """android_status's answer"""
        return (await self.call("android_status"))[1]

    async def package(self) -> str:
        """The package of the app in front"""
        return dev.foreground(await self.front())

    async def settings(self, case: str, fresh: bool = False) -> list[dev.Element]:
        """Settings in front on its main screen, and its rows (best first; none: the check fails and says so).
        `fresh`: ended first, so that it starts from its main screen"""
        if fresh:
            await self.ok(case, "android_terminate_app", {"app": dev.SETTINGS})
        await self.ok(case, "android_launch_app", {"app": dev.SETTINGS})
        _, text, _, _ = await self.call("android_list_elements", {"limit": 60})
        rows = dev.rows(text, self.d.h)
        if not rows:
            front = await self.package()
            check(case, "Settings shows list rows", False, f"[{front}] {text}")
        return rows

    async def back_to_list(self, case: str, row: dev.Element) -> bool:
        """Back from the row's page: the row is on screen again"""
        await self.ok(case, "android_press_button", {"button": "back"})
        err, text, dt, _ = await self.call("android_wait_for", {"text": row.label, "timeout": 6})
        return check(case, f"Back returns to the list with {row.label!r} ({dt:.2f}s)", not err and says(text, dev.APPEARED), text)

    async def search_entry(self, case: str) -> dev.Element | None:
        """Settings' search entry (Settings in front): its text names it, and the name depends on the phone's language"""
        _, text, _, _ = await self.call("android_list_elements", {"filter": "search", "limit": 5})
        entry = next((e for e in dev.elements(text) if "search" in e.label.lower()), None)
        if entry is None:
            skip(case, "Settings shows no search entry (a phone in another language, or another layout)")
        return entry

    async def open_search(self, case: str) -> bool:
        """Settings' search page with a text field in focus (leaves Settings in front first)"""
        await self.settings(case, fresh=True)
        entry = await self.search_entry(case)
        if entry is None:
            return False
        await self.ok(case, "android_tap", {"x": entry.x, "y": entry.y})
        # the field gets focus a moment after the page opens
        for _ in range(10):
            _, fields, _, _ = await self.call("android_list_elements", {"filter": "TextField"})
            if dev.field_text(fields):
                return True
            _, fields, _, _ = await self.call("android_list_elements", {"filter": "SearchField"})
            if dev.field_text(fields):
                return True
            await asyncio.sleep(0.5)
        skip(case, "tapping the search entry did not put a text field in focus")
        return False

    async def query(self) -> list[str]:
        """What the focused text field holds"""
        _, text, _, _ = await self.call("android_list_elements", {"filter": "Field"})
        return dev.field_text(text)


# ---------------------------------------------------------------- scenarios


async def tools(p: Phone):
    c, d = "tools", p.d
    await p.home(c)
    rows = await p.settings(c)
    if rows:
        row = rows[0]
        _, before, _, _ = await p.call("android_list_elements", {"limit": 60})
        err, text, dt, _ = await p.call("android_tap", {"x": row.x, "y": row.y, "then": "elements"})
        check(c, f"android_tap at a row's coordinates opens its page ({dt:.2f}s)",
              not err and says(text, dev.AFTER) and not says(text, dev.UNCHANGED) and bool(dev.labels(dev.after_action(text)) - dev.labels(before)),
              text)
        err, text, dt, sizes = await p.call("android_press_button", {"button": "back", "then": "screenshot"})
        check(c, f"then=screenshot returns the screen's picture ({dt:.2f}s)",
              not err and sizes[:1] == [(round(d.w), round(d.h))], f"{sizes} {text}")
    # a region comes from the full-resolution screenshot: larger than its size in points, and in its shape
    rw, rh = round(d.w / 3), 40
    err, text, dt, sizes = await p.call("android_screenshot", {"x": 7, "y": 55, "width": rw, "height": rh})
    got = sizes[0] if sizes else None
    check(c, f"a region of {rw}x{rh} comes back enlarged and in shape ({dt:.2f}s)",
          not err and dev.enlarged_region(got, rw, rh), f"{got} {text}")
    err, text, _, _ = await p.call("android_screenshot", {"x": 10, "y": 10})
    check(c, "a region without width and height is refused", err, text)
    err, text, dt, _ = await p.call("android_terminate_app", {"app": dev.SETTINGS})
    front = ""
    for _ in range(10):  # the launcher takes a moment to come to the front
        front = await p.package()
        if dev.is_launcher(front):
            break
        await asyncio.sleep(0.5)
    check(c, f"android_terminate_app ends Settings: the home screen is in front ({dt:.2f}s)",
          not err and dev.SETTINGS in text and dev.is_launcher(front), f"{text} / {front}")
    err, text, dt, _ = await p.call("android_list_apps", {"include_system": True})
    check(c, f"android_list_apps with system apps lists Settings ({dt:.2f}s)", not err and dev.SETTINGS in text, text)
    err, text, _, _ = await p.call("android_list_apps")
    check(c, "without them it doesn't list Settings", not err and dev.SETTINGS not in text, text)
    if d.apps.get(dev.SETTINGS, dev.SETTINGS) != dev.SETTINGS:
        err, text, _, _ = await p.call("android_launch_app", {"app": d.name(dev.SETTINGS)})
        check(c, f"an app is launched by the name the phone shows ({d.name(dev.SETTINGS)!r})", not err and dev.SETTINGS in text, text)
    else:
        skip(c, "launching by display name: the phone's app list has names only with a scrcpy session")
    err, text, _, _ = await p.call("android_launch_app", {"app": NO_SUCH_APP})
    check(c, "launching an app that doesn't exist is refused", err, text)
    err, text, _, _ = await p.call("android_list_devices")
    check(c, "android_list_devices names the device being controlled", not err and d.serial in text, text)
    # the device already selected (or the only one): nothing changes hands. Selecting with several connected and
    # none selected would pin one
    if len(dev.device_lines(text)) == 1 or dev.pinned_serial(text) == d.serial:
        err, answer, dt, _ = await p.call("android_select_device", {"device": d.serial})
        now = dev.controlled((await p.call("android_list_devices"))[1])
        check(c, f"selecting the device already controlled keeps it ({dt:.2f}s)", not err and now[2] == d.serial, answer)
    else:
        skip(c, "android_select_device: several devices and none selected (selecting would pin one)")
    err, text, _, _ = await p.call("android_select_device", {"device": "no-such-device-xyz"})
    check(c, "selecting a device that isn't there is refused", err, text)
    await p.home(c)


async def typing(p: Phone):
    c = "typing"
    await p.home(c)
    err, text, dt, _ = await p.call("android_type_text", {"text": "x"})
    check(c, f"typing on the home screen (no text field in focus) is refused ({dt:.2f}s)",
          err and says(text, dev.NO_FOCUS), text)
    try:
        if not await p.open_search(c):
            return
        word = "wifi"
        for nth, expected in (("first", word), ("second", word * 2)):
            err, text, dt, _ = await p.call("android_type_text", {"text": word})
            check(c, f"typing {word!r} into the search field the {nth} time counts as typed ({dt:.2f}s)", not err, text)
            err, text, dt, _ = await p.call("android_wait_for", {"text": expected, "timeout": 5})
            check(c, f"…and the field holds {expected!r} ({dt:.2f}s)", not err and says(text, dev.APPEARED), text)
        err, text, dt, _ = await p.call("android_wait_for", {"text": MISSING, "timeout": 2})
        check(c, f"waiting for text that never comes gives up after its timeout ({dt:.2f}s)",
              1.5 < dt < 6 and not says(text, dev.APPEARED), text)
    finally:
        await p.ok(c, "android_terminate_app", {"app": dev.SETTINGS})
        await p.home(c)


async def editing(p: Phone):
    c, d = "editing", p.d
    try:
        if await p.open_search(c):
            await p.ok(c, "android_type_text", {"text": "wifi"})
            before = await p.query()
            if check(c, "the search field holds wifi before the replacement", before == ["wifi"], str(before)):
                res, answer = await p.result("android_type_text", {"text": "wi", "replace": True})
                data = res.structured_content or {}
                now = await p.query()
                check(c, "replace the focused text with 'wi' and read it back",
                      not res.is_error and data.get("delivery") == "sent" and data.get("readback", {}).get("field") == "verified"
                      and now == ["wi"], f"delivery={data.get('delivery')} readback={data.get('readback')} {answer} {now}")
                # text adb can't type goes through the scrcpy session: refused with its reason when there is none
                res, answer = await p.result("android_type_text", {"text": NON_ASCII, "replace": True})
                now = await p.query()
                if not d.live:
                    check(c, "non-ASCII text without a scrcpy session is refused, and says why",
                          res.is_error and says(answer, dev.NO_SCRCPY) and now == ["wi"], f"{answer} {now}")
                elif res.is_error and says(answer, dev.NO_SCRCPY):
                    skip(c, "the status reported a scrcpy session but the server could not be started "
                            f"(run android-control doctor): {short(answer, 100)}")
                else:
                    check(c, "non-ASCII text is pasted through the scrcpy session and read back",
                          not res.is_error and now == [NON_ASCII], f"{answer} {now}")
                # empty text empties the field; an empty field reads its placeholder as its value
                err, answer, dt, _ = await p.call("android_type_text", {"text": "", "replace": True})
                now = await p.query()
                check(c, f"replace with empty text empties the field ({dt:.2f}s)",
                      not err and says(answer, dev.EMPTIED) and "wi" not in now and NON_ASCII not in now, f"{answer} {now}")
    finally:
        await p.ok(c, "android_terminate_app", {"app": dev.SETTINGS})
        await p.home(c)
    err, answer, _, _ = await p.call("android_type_text", {"text": "wifi", "replace": True, "submit": True})
    check(c, "replacement with no text field in focus is refused", err, answer)

    rows = await p.settings(c)
    if not rows:
        return
    for limit in (1, 500):
        res = await asyncio.wait_for(p.s.call_tool("android_list_elements", {"limit": limit}), 30)
        data = res.structured_content or {}
        count = len(data.get("elements", []))
        matched = data.get("matched_count")
        check(c, f"element limit {limit} reports truncation",
              not res.is_error and isinstance(matched, int) and matched > 1 and count == min(matched, limit)
              and data.get("truncated") is (limit == 1),
              f"returned={count} matched={matched} truncated={data.get('truncated')}")

    target = {"text": rows[0].label, "state": "disappeared", "timeout": 2}
    err, answer, dt, _ = await p.call("android_wait_for", target)
    check(c, f"a Settings row that is still visible times out ({dt:.2f}s)", err and says(answer, dev.NOT_DISAPPEARED), answer)
    await p.home(c)
    err, answer, dt, _ = await p.call("android_wait_for", target)
    check(c, f"the row is gone after leaving Settings ({dt:.2f}s)", not err and says(answer, dev.DISAPPEARED), answer)


async def delivery(p: Phone):
    c = "delivery"
    rows = await p.settings(c)
    if not rows:
        return
    row = rows[0]
    try:
        _, before, _, _ = await p.call("android_list_elements", {"limit": 60})
        res, text = await p.result("android_tap", {"x": row.x, "y": row.y, "then": "elements"})
        data = res.structured_content or {}
        shown = dev.labels(dev.after_action(text))
        check(c, "one tap reports sent, reads the screen and opens the row's page",
              not res.is_error and data.get("delivery") == "sent" and data.get("readback", {}).get("screen") == "ok"
              and bool(data.get("elements")) and bool(shown - dev.labels(before)),
              f"delivery={data.get('delivery')} readback={data.get('readback')} {text}")
        await p.back_to_list(c, row)

        res, text = await p.result("android_tap_element", {"text": MISSING})
        data = res.structured_content or {}
        _, now, _, _ = await p.call("android_list_elements", {"limit": 60})
        check(c, "a missing tap target reports not_sent and leaves the screen as it was",
              not res.is_error and says(text, dev.NOT_FOUND) and data.get("delivery") == "not_sent"
              and row.label in dev.labels(now), f"delivery={data.get('delivery')} {text}")
    finally:
        await p.home(c)


def list_rows(items: list[dict]) -> set[tuple[str, str]]:
    # A Settings row can be a cell, a button or its text child, depending on the phone
    return {(e["type"], e["label"]) for e in items
            if e.get("type") in ("Button", "Cell", "StaticText") and e.get("label")}


async def collect(p: Phone):
    c = "collect"
    try:
        rows = await p.settings(c)
        if not rows:
            return
        target = rows[0]
        res, text = await p.result("android_scroll_collect", {"until": target.label})
        data = res.structured_content or {}
        check(c, "a visible Settings row is found on the first screen",
              not res.is_error and data.get("stop_reason") == "found" and data.get("scrolls") == 0
              and (data.get("matched") or {}).get("label") == target.label, text)
        _, now, _, _ = await p.call("android_list_elements", {"limit": 60})
        check(c, "finding the row leaves the screen as it was (nothing was tapped)", target.label in dev.labels(now))

        for direction in ("down", "up"):
            before, _ = await p.result("android_list_elements", {"limit": 500})
            res, text = await p.result("android_scroll_collect", {"scroll": direction, "until": MISSING, "max_scrolls": 1})
            after, _ = await p.result("android_list_elements", {"limit": 500})
            data = res.structured_content or {}
            if not check(c, f"one scroll {direction} stops at the bound or the list end with no match",
                         not res.is_error and data.get("stop_reason") in ("max_scrolls", "end")
                         and data.get("scrolls") in (0, 1) and data.get("matched") is None, text.splitlines()[0] if text else ""):
                return
            start = before.structured_content or {}
            end = after.structured_content or {}
            if not check(c, "both independent viewport reads are complete",
                         not before.is_error and not after.is_error and start.get("truncated") is False
                         and end.get("truncated") is False):
                return
            first, last = list_rows(start["elements"]), list_rows(end["elements"])
            collected = list_rows(data["rows"])
            old, new = (first - last) & collected, (last - first) & collected
            if first - last and last - first:
                check(c, "the collection includes rows unique to each independently observed viewport",
                      bool(old and new), f"{len(old)} first-screen-only, {len(new)} final-screen-only")
                return
            # Settings may reopen at the bottom, or all of it fits on one screen. Try the opposite direction once.
        skip(c, "the rows of the two viewports didn't differ (the whole list fits on one screen)")
    finally:
        await p.home(c)


async def fresh(p: Phone):
    c = "fresh"
    await p.home(c)
    for n in range(3):
        rows = await p.settings(c, fresh=True)
        if not rows:
            return
        # a different row each time, whichever Settings opens on after a cold start
        row = rows[n % len(rows)]
        _, before, _, _ = await p.call("android_list_elements", {"limit": 60})
        err, text, dt, _ = await p.call("android_tap_element", {"text": row.label, "then": "elements"})
        after = dev.after_action(text)
        new = dev.labels(after) - dev.labels(before)
        check(c, f"a tap right after a cold start takes effect, {n + 1} of 3 ({dt:.2f}s)",
              not err and says(text, dev.AFTER) and not says(text, dev.UNCHANGED) and not says(text, dev.NOT_FOUND), text)
        check(c, "then=elements shows the new page, not the one before the tap", bool(new),
              f"before {sorted(dev.labels(before))[:4]}, after {sorted(dev.labels(after))[:4]}")
    await p.home(c)


async def batch(p: Phone):
    c = "batch"
    await p.home(c)
    rows = await p.settings(c)
    await p.home(c)
    if not rows:
        return
    steps = [
        {"tool": "android_launch_app", "app": dev.SETTINGS},
        {"tool": "wait", "seconds": 0.5},
        {"tool": "android_wait_for", "text": rows[0].label, "timeout": 5},
        {"tool": "android_press_button", "button": "home"},
    ]
    err, text, dt, _ = await p.call("android_batch", {"steps": steps, "then": "elements"})
    lines = [ln for ln in text.splitlines() if ln[:2] in ("1.", "2.", "3.", "4.")]
    check(c, f"a batch of 4 steps answers for each of them, in order ({dt:.2f}s)",
          not err and len(lines) == 4 and dev.SETTINGS in lines[0], text)
    check(c, "its then=elements shows the screen after the last step", says(text, dev.AFTER), text)
    # the home screen has none of Settings' rows
    check(c, "the home screen is in front", dev.is_launcher(await p.package()))
    # a tap that found nothing stops the batch: Settings is started, but Home (the step after) is not pressed
    steps = [
        {"tool": "android_launch_app", "app": dev.SETTINGS},
        {"tool": "android_tap_element", "text": MISSING},
        {"tool": "android_press_button", "button": "home"},
    ]
    err, text, dt, _ = await p.call("android_batch", {"steps": steps})
    front = await p.package()
    check(c, f"a tap that found nothing stops the batch with an error ({dt:.2f}s)", err and says(text, dev.NOT_FOUND) and "3." not in text, text)
    check(c, "…and the step after it was not done (Settings is still in front)", front == dev.SETTINGS, front)
    for bad, why in (([{"tool": "android_screenshot"}], "a tool that isn't an action"), ([{"tool": "android_tap", "x": 1}], "a step missing an argument")):
        err, text, _, _ = await p.call("android_batch", {"steps": [{"tool": "android_press_button", "button": "home"}, *bad]})
        front = await p.package()
        check(c, f"a batch with {why} is refused before anything runs (Settings still in front)", err and front == dev.SETTINGS, f"{text} / {front}")
    await p.home(c)


async def navigation(p: Phone):
    c = "navigation"
    try:
        rows = await p.settings(c, fresh=True)
        if not rows:
            return
        row = rows[0]
        err, text, _, _ = await p.call("android_tap_element", {"text": row.label})
        if not check(c, f"tapping {row.label!r} by its text works", not err and not says(text, dev.NOT_FOUND), text):
            return
        await p.back_to_list(c, row)
        err, text, dt, _ = await p.call("android_press_button", {"button": "recents"})
        await asyncio.sleep(1)
        front = await p.package()
        check(c, f"Recents shows a system screen: the launcher or the system UI ({dt:.2f}s)",
              not err and dev.is_system_screen(front), f"{text} / {front}")
        # Home leaves the recents screen as well
        err, text, dt, _ = await p.call("android_press_button", {"button": "home"})
        front = await p.package()
        check(c, f"Home shows the home screen ({dt:.2f}s)", not err and dev.is_launcher(front), f"{text} / {front}")
        err, text, _, _ = await p.call("android_press_button", {"button": "no-such-button"})
        check(c, "a button that doesn't exist is refused", err, text)
    finally:
        await p.ok(c, "android_terminate_app", {"app": dev.SETTINGS})
        await p.home(c)


async def menu(p: Phone):
    c = "menu"
    await p.home(c)
    _, text, _, _ = await p.call("android_list_elements", {"limit": 150})
    # an app icon: a small labelled element of the launcher's grid, not in its top bar or its dock
    icons = [e for e in dev.elements(text) if e.kind in ("Cell", "Button", "StaticText", "Icon")
             and e.w < 140 and e.h < 160 and p.d.h * 0.2 < e.y < p.d.h * 0.8]
    if not icons:
        skip(c, "no app icon found among the home screen's elements")
        return
    icon = icons[0]
    for n in range(3):
        err, text, dt, _ = await p.call("android_long_press", {"x": icon.x, "y": icon.y, "seconds": 1.2, "then": "elements"})
        check(c, f"a 1.2 s long press on an icon takes seconds, not ten ({dt:.2f}s incl. settling)", not err and dt < 6, text.splitlines()[0])
        if n == 0:
            check(c, "…and its menu is up (the screen changed)", not says(text, dev.UNCHANGED), short(text, 300))
        await p.home(c)
        err, text, dt, _ = await p.call("android_launch_app", {"app": dev.SETTINGS})
        await asyncio.sleep(1.5)  # a closing animation of the menu could send the app back about now
        front = await p.package()
        check(c, f"Settings started right after Home closed the menu stays in front, {n + 1} of 3", not err and front == dev.SETTINGS, f"{text} / {front}")
        await p.home(c)


async def url(p: Phone):
    c = "url"
    await p.home(c)
    if p.d.has(dev.CHROME):
        await p.ok(c, "android_terminate_app", {"app": dev.CHROME})
    err, text, dt, _ = await p.call("android_open_url", {"url": "https://example.com"})
    front = await p.package()
    # the link opens in the default browser, which may not be Chrome: the app the answer names, in front and not the
    # home screen, is as good
    opened = dev.opened_in(text)
    in_browser = bool(front) and not dev.is_launcher(front) and (not opened or opened == front)
    check(c, f"a link opened right after the browser was terminated opens in a browser ({opened or '?'}, {dt:.2f}s)",
          not err and "https://example.com" in text and in_browser, f"{text} / {front}")
    err, text, dt, _ = await p.call("android_wait_for", {"text": "Example Domain", "timeout": 20})
    check(c, f"text on the web page can be waited for ({dt:.2f}s)", not err and says(text, dev.APPEARED), text)
    names = {t.name for t in (await p.s.list_tools()).tools}
    if "android_web_targets" in names:
        times = []
        for _ in range(4):
            err, text, dt, _ = await p.call("android_web_targets")
            times.append(dt)
        check(c, f"android_web_targets finds the page, and fast after the first time ({', '.join(f'{t:.2f}' for t in times)} s)",
              not err and "example" in text.lower() and max(times[1:]) < 3, text)
    else:
        skip(c, "android_web_targets: the developer tools are off (ANDROID_CONTROL_DEV_TOOLS=1)")
    err, text, _, _ = await p.call("android_open_url", {"url": "actl-device-test://nothing"})
    check(c, "a link nothing on the phone handles is refused", err, text)
    err, text, _, _ = await p.call("android_open_url", {"url": ""})
    check(c, "an empty link is refused", err, text)
    if front and not dev.is_launcher(front):
        await p.ok(c, "android_terminate_app", {"app": front})
    await p.home(c)


async def lock(p: Phone):
    c = "lock"
    await p.home(c)
    rows = await p.settings(c, fresh=True)
    if not rows:
        return
    times = []
    for n in range(3):
        row = rows[n % len(rows)]
        err, text, dt, _ = await p.call("android_press_button", {"button": "lock"})
        # the status may still say unlocked for a moment after the button's answer; a keyguard that comes seconds
        # after the screen went off (the phone's "Lock after screen timeout") is waited for too
        t0, locked, status = time.time(), False, ""
        while not locked and time.time() - t0 < 10:
            status = await p.front()
            locked = dev.is_locked(status)
            if not locked:
                await asyncio.sleep(0.2)
        seen = time.time() - t0
        times.append(dt + seen)
        if not check(c, f"the lock button locks the phone, {n + 1} of 3 ({dt:.2f}s, the status says so {seen:.2f}s later)",
                     not err and locked, f"{text} / {status}"):
            return
        if not check(c, "the status says the next action unlocks it", says(status, dev.AUTO_UNLOCK), status):
            print(f"STOP [{c}] automatic unlocking is not available: unlock the phone by hand", flush=True)
            return
        # right after it locked, the daemon doesn't unlock (2 s): not what is measured here
        await asyncio.sleep(4)
        err, text, dt, _ = await p.call("android_tap_element", {"text": row.label, "then": "elements"}, timeout=120)
        took = dev.unlock_seconds(text)
        check(c, f"the next action unlocks first and says how long it took ({took:.1f}s of {dt:.1f}s)", not err and 0 < took < 30, text.splitlines()[0])
        check(c, "the tap right after unlocking takes effect (the row's page opens)",
              not err and says(text, dev.AFTER) and not says(text, dev.UNCHANGED) and not says(text, dev.NOT_FOUND), text)
        if err or not took:
            print(f"STOP [{c}] it did not unlock: not locking again", flush=True)
            return
        await p.ok(c, "android_press_button", {"button": "back"})
    check(c, f"locking takes seconds each time ({', '.join(f'{t:.1f}' for t in times)} s)", max(times[1:]) < 5, "")
    await p.home(c)


SCENARIOS = {
    "tools": tools, "typing": typing, "editing": editing, "fresh": fresh, "batch": batch, "delivery": delivery,
    "collect": collect, "navigation": navigation, "menu": menu, "url": url, "lock": lock,
}
OPT_IN = {"lock": "--lock", "url": "--url"}


async def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("only", nargs="*", help=f"scenarios ({', '.join(SCENARIOS)}); all but lock and url if none")
    ap.add_argument("--lock", action="store_true", help="allow `lock`: the saved PIN is this device's")
    ap.add_argument("--url", action="store_true", help="allow `url`: opens https://example.com in the default browser")
    a = ap.parse_args()
    names = a.only or [n for n in SCENARIOS if n not in OPT_IN or getattr(a, OPT_IN[n][2:])]
    if unknown := [n for n in names if n not in SCENARIOS]:
        ap.error(f"unknown {unknown}")
    for n, flag in OPT_IN.items():
        if n in names and not getattr(a, flag[2:]):
            ap.error(f"`{n}` needs {flag}: see --help")
    cmd = shlex.split(os.environ.get("MCP_CMD", "android-control mcp"))
    params = StdioServerParameters(command=cmd[0], args=cmd[1:], env=dict(os.environ))
    t0 = time.time()
    async with connect(params) as session:
        await session.initialize()
        d = await Runner(session, os.environ.get("SHOTS_DIR", "shots")).look()
        print(f"### {d.line()}", flush=True)
        if not dev.is_expected(d):
            return 1
        if not (d.serial and d.w and d.h):
            print("--- no device ready to test (`android-control status`)", flush=True)
            return 1
        if dev.SETTINGS not in d.apps:
            print(f"--- {dev.SETTINGS} is not among the phone's apps: nothing to test with", flush=True)
            return 1
        p = Phone(session, d)
        for name in names:
            print(f"--- {name}", flush=True)
            # the phone may be reconnecting (a USB hiccup, adb restarting) and answers with no screen size for a
            # while: wait for it instead of failing a whole scenario over it
            t = time.time()
            while not dev.ready(await p.front()) and time.time() - t < 180:
                await asyncio.sleep(3)
            if time.time() - t > 3:
                print(f"NOTE [{name}] waited {time.time() - t:.0f}s for the phone to be ready", flush=True)
            if not dev.ready(await p.front()):
                check(name, "the phone is ready", False, await p.front())
                break
            t = time.time()
            try:
                await SCENARIOS[name](p)
            except dev.ManualUnlockRequired as e:
                check(name, "manual unlock required", False, str(e))
                print("ABORT: manual unlock required; the remaining scenarios were not run, unlock the phone by hand", flush=True)
                break
            except Exception as e:  # noqa: BLE001 - a scenario that blew up is a failure, the next one still runs
                traceback.print_exc()
                check(name, f"scenario raised {type(e).__name__}", False, str(e))
            now = dev.controlled((await p.call("android_list_devices"))[1])[2]
            if now != d.serial:
                check(name, "the same device is still controlled", False, f"it was {d.serial}, now {now or 'none'}")
                break
            print(f"    ({time.time() - t:.1f}s)", flush=True)
    failed = results.count(False)
    print(f"--- {len(results)} checks, {failed} failed, {time.time() - t0:.1f}s in all", flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
