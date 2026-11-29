"""Offline tests of the helpers the device scripts share (device.py); no MCP package and no phone needed.

    python3 -m unittest discover -s tests/device -p 'test_*.py'

The sample texts are what the daemon prints (crates/actl-daemon/src/tools, devices.rs and core.rs), in English and in
Chinese.
"""

import os
import struct
import unittest

import device as dev

STATUS_EN = (
    "Ready: True\n"
    "Locked: unlocked\n"
    "Foreground app: com.android.settings\n"
    "Screen: 411x914 points\n"
    "Input: scrcpy (live)\n"
    "Daemon: ready"
)
STATUS_ZH = (
    "就绪: True\n"
    "锁屏: 已锁屏(操作时会自动解锁)\n"
    "前台 App: com.google.android.apps.nexuslauncher\n"
    "屏幕: 411x914 点\n"
    "输入方式: adb shell(没有 scrcpy-server:不能输入中文等非 ASCII 文字,控制页没有实时画面)\n"
    "守护进程: 就绪"
)
SETTINGS_SCREEN = (
    'Cell "Network & internet" @(205,300) 411x72\n'
    'Cell "Connected devices" @(205,380) 411x72\n'
    'Cell "Bluetooth" unchecked @(205,460) 411x72\n'
    'Cell "Apps" @(205,540) 411x72\n'
    'Cell "Search settings" @(205,100) 380x48\n'
    'Cell "Display" disabled @(205,620) 411x72\n'
    'Cell "Notifications" @(205,880) 411x72\n'
    'Image id="icon" @(30,300) 24x24\n'
    'StaticText "Network & internet" @(120,290) 200x20'
)


class DeviceTests(unittest.TestCase):
    def test_a_run_stops_on_another_device_than_expected(self):
        d = dev.Device()
        d.serial = "R5CT1234567"
        saved = os.environ.pop("EXPECT_SERIAL", None)
        try:
            self.assertTrue(dev.is_expected(d), "nothing expected")
            os.environ["EXPECT_SERIAL"] = "r5ct1234567"
            self.assertTrue(dev.is_expected(d), "the same in either case")
            os.environ["EXPECT_SERIAL"] = "emulator-5554"
            self.assertFalse(dev.is_expected(d))
        finally:
            os.environ.pop("EXPECT_SERIAL", None)
            if saved is not None:
                os.environ["EXPECT_SERIAL"] = saved

    def test_controlled_device_is_found_in_both_languages(self):
        serial = "R5CT1234567"
        english = (
            "2 connected, automatic (switches only when the controlled one disconnects):\n"
            "  Galaxy (SM-S911B, Android 14, 192.168.1.20:5555) auto-unlock passcode not set\n"
            f"→ controlled Pixel 8 (Pixel 8, Android 15, {serial}) auto-unlock passcode set"
        )
        chinese = (
            "接着 2 台,自动选(正在控制的那台断开才换):\n"
            "  Galaxy(SM-S911B Android 14,192.168.1.20:5555) 自动解锁密码没设\n"
            f"→ 正在控制 Pixel 8(Pixel 8 Android 15,{serial}) 自动解锁密码已设"
        )
        self.assertEqual(dev.controlled(english), ("Pixel 8", "15", serial))
        self.assertEqual(dev.controlled(chinese), ("Pixel 8", "15", serial))

    def test_the_only_device_needs_no_arrow(self):
        text = "1 connected, automatic (switches only when the controlled one disconnects):\n" \
               "  Pixel (Pixel 8, Android 15, R5CT1234567) auto-unlock passcode set"
        self.assertEqual(dev.controlled(text), ("Pixel 8", "15", "R5CT1234567"))
        self.assertEqual(dev.controlled("No device listed by adb"), ("?", "?", ""))

    def test_a_device_adb_knows_only_by_serial_is_listed_by_it(self):
        text = "1 connected, automatic (switches only when the controlled one disconnects):\n" \
               "→ controlled 0123456789ABCDEF auto-unlock passcode not set"
        self.assertEqual(dev.controlled(text), ("?", "?", "0123456789ABCDEF"))
        self.assertEqual(len(dev.device_lines(text)), 1)

    def test_the_selected_device_is_read_from_the_first_line(self):
        pinned = ("2 connected, R5CT1234567 selected:\n"
                  "→ controlled A (M, Android 15, R5CT1234567) auto-unlock passcode set")
        self.assertEqual(dev.pinned_serial(pinned), "R5CT1234567")
        self.assertEqual(dev.pinned_serial("2 connected, 选定了 R5CT1234567:\n"), "R5CT1234567")
        automatic = "2 connected, automatic (switches only when the controlled one disconnects):\n"
        self.assertIsNone(dev.pinned_serial(automatic))
        self.assertIsNone(dev.pinned_serial(
            "2 connected, none selected (beside named instances the default instance doesn't choose one by itself):"))
        self.assertEqual(len(dev.device_lines(pinned)), 1)

    def test_status_is_read_in_both_languages(self):
        en = dev.read_status(dev.Device(), STATUS_EN)
        self.assertEqual((en.w, en.h, en.live, en.locked), (411, 914, True, False))
        self.assertEqual(dev.foreground(STATUS_EN), "com.android.settings")
        zh = dev.read_status(dev.Device(), STATUS_ZH)
        self.assertEqual((zh.w, zh.h, zh.live, zh.locked), (411, 914, False, True))
        self.assertEqual(dev.foreground(STATUS_ZH), "com.google.android.apps.nexuslauncher")
        self.assertEqual(dev.foreground("Daemon: waiting for the phone"), "")

    def test_the_device_line_names_how_it_is_driven(self):
        d = dev.Device(model="Pixel 8", android="15", serial="R5CT", w=411, h=914, live=True)
        self.assertEqual(d.line(), "Pixel 8, Android 15, 411x914 pt, scrcpy, R5CT")
        d.live = False
        self.assertTrue(d.line().endswith("adb shell, R5CT"))

    def test_locked_does_not_match_unlocked(self):
        for text in ("锁屏: 已锁屏(操作时会自动解锁)", "Locked: locked (actions unlock automatically)",
                     "Locked: locked (no auto-unlock configured; unlock by hand)"):
            self.assertTrue(dev.is_locked(text), text)
        for text in ("锁屏: 未锁屏", "Locked: unlocked", "Locked: unlocked; the screen is off", "Locked: unknown", "",
                     "Locked: lock state unknown (this phone's dumpsys format isn't recognised); auto-unlock won't run, unlock by hand when locked",
                     "锁屏: 锁屏状态未知(这台手机的 dumpsys 格式不认识);不会自动解锁,锁着时请手动解锁"):
            self.assertFalse(dev.is_locked(text), text)

    def test_ready_needs_the_screen_size(self):
        self.assertTrue(dev.ready(STATUS_EN))
        self.assertTrue(dev.ready(STATUS_ZH))
        self.assertFalse(dev.ready("Daemon: the phone is not connected"))
        self.assertFalse(dev.ready(""))

    def test_apps_are_read_as_package_to_name(self):
        d = dev.read_apps(dev.Device(), "Settings\tcom.android.settings\nClock\tcom.google.android.deskclock\n\nnoise")
        self.assertEqual(d.name(dev.SETTINGS), "Settings")
        self.assertEqual(d.name("com.example.missing"), "com.example.missing")
        self.assertEqual(d.clock, "com.google.android.deskclock")
        self.assertIsNone(d.find(dev.CHROME))
        self.assertIsNone(dev.Device().clock)

    def test_launchers_and_system_screens(self):
        for package in ("com.google.android.apps.nexuslauncher", "com.android.launcher3", "com.miui.home",
                        "net.example.launcher"):
            self.assertTrue(dev.is_launcher(package), package)
        for package in ("com.android.settings", "com.android.systemui", ""):
            self.assertFalse(dev.is_launcher(package), package)
        self.assertTrue(dev.is_system_screen("com.android.systemui"))
        self.assertTrue(dev.is_system_screen("com.android.launcher3"))
        self.assertFalse(dev.is_system_screen("com.android.chrome"))

    def test_element_lines_are_parsed(self):
        text = (
            'Cell "Display" @(205,620) 411x72\n'
            'Switch "Wi-Fi" desc="Wi-Fi on" checked @(380,100) 52x32\n'
            'TextField "wifi" value="wifi" focused @(200,60) 300x48\n'
            'Image id="icon" @(30,300) 24x24'
        )
        els = dev.elements(text)
        self.assertEqual([(e.kind, e.label) for e in els],
                         [("Cell", "Display"), ("Switch", "Wi-Fi"), ("TextField", "wifi")])
        self.assertEqual((els[0].x, els[0].y, els[0].w, els[0].h), (205, 620, 411, 72))
        self.assertEqual(els[1].flags, {"checked"})
        self.assertEqual(els[2].value, "wifi")
        self.assertEqual(els[2].flags, {"focused"})
        self.assertIsNone(els[0].value)
        self.assertEqual(dev.labels(text), {"Display", "Wi-Fi", "wifi"})

    def test_rows_skip_toggles_search_disabled_and_the_screen_edges(self):
        labels = [e.label for e in dev.rows(SETTINGS_SCREEN, 914)]
        # known names first, then the others in the order they appear; Bluetooth (a toggle), the search entry,
        # the disabled Display, and Notifications (below 90 % of the height) are left out
        self.assertEqual(labels, ["Network & internet", "Connected devices", "Apps"])
        self.assertEqual(dev.rows("", 914), [])

    def test_field_text_reads_the_focused_field(self):
        text = 'TextField "Search settings" @(200,60) 300x48\nSearchField "wi" value="wi" focused @(200,160) 300x48'
        self.assertEqual(dev.field_text(text), ["wi"])
        self.assertEqual(dev.field_text(text, focused_only=False), ["Search settings", "wi"])
        self.assertEqual(dev.field_text('TextField "wifi" focused @(200,60) 300x48'), ["wifi"])
        self.assertEqual(dev.field_text(SETTINGS_SCREEN), [])

    def test_the_screen_after_the_action_is_cut_out(self):
        for marker in ("--- Screen after the action ---", "--- 操作后的界面 ---"):
            text = f"Tapped (205, 300)\n{marker}\nCell \"Apps\" @(1,2) 3x4"
            self.assertEqual(dev.labels(dev.after_action(text)), {"Apps"})
            self.assertNotIn("Tapped", dev.after_action(text))
        self.assertEqual(dev.after_action("Pressed back"), "Pressed back")

    def test_url_answer_names_the_app_in_front(self):
        self.assertEqual(dev.opened_in("Opened https://example.com (foreground com.android.chrome)"),
                         "com.android.chrome")
        self.assertEqual(dev.opened_in("已打开 https://example.com(前台 org.mozilla.firefox)"), "org.mozilla.firefox")
        self.assertEqual(dev.opened_in("Opened https://example.com, but a system dialog is on screen"), "")

    def test_region_requires_enlargement_and_correct_shape(self):
        # a 137x40 point region comes back larger than that, in its shape
        self.assertTrue(dev.enlarged_region((600, 175), 137, 40))
        for size in (None, (137, 40), (600, 40), (600, 0)):
            with self.subTest(size=size):
                self.assertFalse(dev.enlarged_region(size, 137, 40))
        self.assertFalse(dev.enlarged_region((600, 175), 0, 40))

    def test_jpeg_and_png_picture_sizes(self):
        # only the format header is read: the helper doesn't decode the picture
        png = b"\x89PNG\r\n\x1a\n" + b"\x00\x00\x00\x0dIHDR" + struct.pack(">II", 1080, 2400)
        jpeg = b"\xff\xd8\xff\xc0\x00\x11\x08" + struct.pack(">HH", 914, 411) + b"\x03\x00"
        self.assertEqual(dev.jpeg_size(png), (1080, 2400))
        self.assertEqual(dev.jpeg_size(jpeg), (411, 914))
        self.assertIsNone(dev.jpeg_size(b"not an image"))

    def test_expected_error_and_bilingual_text_are_checked(self):
        expect = {"error": True, "has": [dev.NO_FOCUS]}
        for text in dev.NO_FOCUS:
            self.assertEqual(dev.judge(expect, text, True, 0.2, []), [])
        self.assertTrue(dev.judge(expect, "Phone not connected", True, 0.2, []))
        self.assertTrue(dev.judge(expect, dev.NO_FOCUS[0], False, 0.2, []))

    def test_the_daemons_own_words_match_the_expected_texts(self):
        # as printed by crates/actl-daemon (tools/input/text.rs, tools/observe.rs, tools/input/search.rs)
        said = {
            "No text field has focus (and no keyboard is up), nothing typed; tap a text field first": dev.NO_FOCUS,
            "没有输入框获得焦点(屏幕上也没有键盘),什么都没输;先点一下输入框再输入": dev.NO_FOCUS,
            "This text has characters adb's input can't type (non-ASCII, emoji…); they are pasted through the scrcpy "
            "session, and there is no scrcpy-server now. Run android-control doctor to see why": dev.NO_SCRCPY,
            "这段文字里有 adb 的 input 输不了的字符(中文、表情等),要经 scrcpy 会话粘贴,但现在没有 scrcpy-server": dev.NO_SCRCPY,
            "Not found: no element contains \"Foo\"; look at the screen with android_list_elements": dev.NOT_FOUND,
            "没找到包含 \"Foo\" 的元素,先用 android_list_elements 或截图看看屏幕": dev.NOT_FOUND,
            "Appeared: Cell \"Apps\" @(205,540) 411x72 (0.4 s)": dev.APPEARED,
            "Disappeared: \"Apps\" (0.3 s)": dev.DISAPPEARED,
            "\"Apps\" did not disappear within 2.0 s; take a screenshot": dev.NOT_DISAPPEARED,
            "; but the screen is the same as before the action: it may not have taken effect": dev.UNCHANGED,
            "; the screen changed since before the action": dev.CHANGED,
            "Emptied the field": dev.EMPTIED,
        }
        for text, want in said.items():
            self.assertTrue(dev._says(text, want), text)

    def test_screenshot_expectation_rejects_missing_or_wrong_picture(self):
        expect = {"image": [411, 914]}
        self.assertEqual(dev.judge(expect, "", False, 0.2, [(411, 914)]), [])
        self.assertEqual(dev.judge(expect, "", False, 0.2, [(412, 913)]), [])
        self.assertTrue(dev.judge(expect, "", False, 0.2, []))
        self.assertTrue(dev.judge(expect, "", False, 0.2, [(914, 411)]))

    def test_unlock_time_is_deducted_in_both_languages(self):
        for text in (
            "已按 home(手机锁着,先自动解锁了,用时 8.5 秒)",
            "Pressed home (the phone was locked and was unlocked first, which took 8.5 s)",
        ):
            self.assertEqual(dev.unlock_seconds(text), 8.5)
            self.assertEqual(dev.judge({"max_s": 1}, text, False, 9.2, []), [])
            self.assertTrue(dev.judge({"max_s": 1}, text, False, 10, []))

    def test_manual_unlock_stops_only_on_an_explicit_error(self):
        for text in (
            "The phone is locked and no passcode is configured; unlock it by hand",
            "The lock screen didn't go away when dismissed (no passcode was entered); unlock it by hand",
            "The phone is locked; auto-unlock was disabled after an earlier failure. Unlock it by hand, check the passcode",
            "Check the passcode, unlock by hand, then run android-control unlock-reset",
            "手机已锁屏，且没有配置锁屏密码，需要人工解锁",
        ):
            self.assertTrue(dev.manual_unlock_required(text, True), text)
            self.assertFalse(dev.manual_unlock_required(text, False), text)
        for text in ("", "Phone not connected", "Not found", "调用方已取消,请求没有执行"):
            self.assertFalse(dev.manual_unlock_required(text, True), text)


if __name__ == "__main__":
    unittest.main()
