#!/usr/bin/env python3
"""Which app folders an installation from source writes down, and with what."""
import json
from pathlib import Path
import runpy
import stat
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
RECORD = runpy.run_path(str(HERE / "record-installed-apps.py"))
NAME = "bafybei" + "a" * 51 + "{}"


class RecordInstalledApps(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.data = Path(folder.name).resolve() / "data"
        self.capsules = self.data / "capsules"
        self.capsules.mkdir(parents=True)
        # It names a folder by the number in its manifest, and refuses one that says so.
        self.program = Path(folder.name) / "bundle-cid"
        self.program.write_text('#!/bin/sh\nset -- "$1/capsule.json"\ngrep -q refuse "$1" && { echo "too large" >&2; exit 2; }\n'
                                'echo "bafybei' + "a" * 51 + '$(sed -n \'s/.*"version": "\\([a-z]\\)".*/\\1/p\' "$1")"\n')
        self.program.chmod(0o755)

    def app(self, name, version="b", abi="elastos.component/v1", **more):
        folder = self.capsules / name
        folder.mkdir(exist_ok=True)
        (folder / "capsule.json").write_text(json.dumps({"name": name, "version": version, "runtime_abi": abi, **more}))
        return str(folder)

    def rows(self):
        return json.loads((self.capsules / "install-cids.json").read_text())

    def record(self):
        return RECORD["record"](self.data, self.program)

    def test_each_program_is_written_down_and_a_page_is_not(self):
        chat, desk = self.app("chat-room"), self.app("home-desk", "c")
        self.app("home", abi="elastos.runtime-projection/v1")
        self.app("gba-ucity", abi="", type="data")
        (self.capsules / "kubo").mkdir()
        (self.capsules / "by-cid").mkdir()
        self.assertEqual(self.record(), ["chat-room", "home-desk"])
        self.assertEqual(self.rows(), {chat: NAME.format("b"), desk: NAME.format("c")})
        self.assertEqual(stat.S_IMODE((self.capsules / "install-cids.json").stat().st_mode), 0o600)

    def test_a_second_run_follows_the_folders_and_keeps_the_rows_of_others(self):
        chat, large = self.app("chat-room"), self.app("large")
        (self.capsules / "install-cids.json").write_text(json.dumps({"/another/home/chat-room": NAME.format("d"), chat: "old"}))
        self.record()
        self.app("chat-room", "e")
        self.app("large", refuse=True)
        self.assertEqual(self.record(), ["chat-room"])
        self.assertEqual(self.rows(), {"/another/home/chat-room": NAME.format("d"), chat: NAME.format("e")})
        self.assertNotIn(large, self.rows())

    def test_a_link_is_no_installed_app_and_a_linked_record_is_replaced(self):
        chat, outside = self.app("chat-room"), self.data / "outside.json"
        outside.write_text("{}")
        (self.capsules / "linked").symlink_to(chat)
        (self.capsules / "install-cids.json").symlink_to(outside)
        self.assertEqual(self.record(), ["chat-room"])
        self.assertFalse((self.capsules / "install-cids.json").is_symlink())
        self.assertEqual(outside.read_text(), "{}")
        self.assertEqual(self.rows(), {chat: NAME.format("b")})

    def test_the_installation_from_source_ends_with_it(self):
        steps = (HERE / "setup-source-home.sh").read_text()
        record = steps.index('record-installed-apps.py"')
        for before in ("\ninstall_app_capsules\n", "stage-walletconnect-release.mjs", "\nprepare_source_home_setup\n", "install-source-home-runtime.py"):
            self.assertLess(steps.index(before), record, before)


if __name__ == "__main__":
    unittest.main()
