#!/usr/bin/env python3
"""scripts/lasting-check.py on small copies of this repository, each with one change that a developer might make."""
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("lasting-check.py")
ROOT = SCRIPT.parent.parent
spec = importlib.util.spec_from_file_location("lasting_check", SCRIPT)
tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tool)

UI = "elastos/wit/packages-earlier/ui-0.2/package.wit"
RELEASE = "elastos/goods/3.0"


class Folder(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        for name in ("elastos/goods", "elastos/wit/packages", "elastos/wit/packages-earlier"):
            shutil.copytree(ROOT / name, self.root / name)
        for name in {tool.PINS, tool.WORKER, *tool.LIMITS}:
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, self.root / name)

    def run_tool(self, *words):
        done = subprocess.run([sys.executable, "-I", SCRIPT, "--root", self.root, *words], capture_output=True, text=True)
        return done.returncode, done.stdout + done.stderr

    def change(self, name, old, new):
        file = self.root / name
        text = file.read_text(encoding="utf-8")
        self.assertEqual(text.count(old), 1, f"{name}: {old}")
        file.write_text(text.replace(old, new), encoding="utf-8")

    def broken(self, *words):
        """The one fault that the tool finds, which has to hold these words."""
        code, said = self.run_tool()
        self.assertEqual(code, 1, said)
        for word in words:
            self.assertIn(word, said)
        return said


class LastingCheck(Folder):
    def test_this_repository_keeps_what_was_frozen(self):
        code, said = self.run_tool()
        self.assertEqual(code, 0, said)
        self.assertIn("ElastOS 3.0.0: 6 packages, 31 limits and 6 apps are as they were.", said)

    def test_each_file_and_call_package_is_frozen(self):
        for name in ("webspace", "carrier"):
            with self.subTest(package=name):
                path = self.root / f"elastos/wit/packages/{name}-0.1/package.wit"
                original = path.read_bytes()
                try:
                    path.write_bytes(original + b"\n")
                    self.broken(f"elastos:{name}@0.1 was frozen with ElastOS 3.0.0")
                finally:
                    path.write_bytes(original)

    def test_an_addition_to_a_frozen_package_is_named_and_moves_beside_it(self):
        frozen = (self.root / UI).read_bytes()
        self.change(UI, "  present: async func", "  hide: async func();\n  present: async func")
        said = self.broken("elastos:ui@0.2 was frozen with ElastOS 3.0.0, and this folder changes it",
                           "new:     ui.hide  (hide: async func())", "Perpetual calendar", "Postcard",
                           "--beside elastos:ui@0.2")
        self.assertNotIn("gone:", said)
        before = {folder.name for folder in (self.root / "elastos/wit/packages").iterdir()}
        code, said = self.run_tool("--beside", "elastos:ui@0.2")
        self.assertEqual(code, 0, said)
        (new,) = {folder.name for folder in (self.root / "elastos/wit/packages").iterdir()} - before
        text = (self.root / "elastos/wit/packages" / new / "package.wit").read_text(encoding="utf-8")
        self.assertIn(f"package elastos:ui@{new.removeprefix('ui-')}.0;", text)
        self.assertIn("hide: async func();", text)
        self.assertEqual((self.root / UI).read_bytes(), frozen)
        self.assertEqual(self.run_tool()[0], 0)
        # There is nothing more to move, and nothing is written over.
        code, said = self.run_tool("--beside", "elastos:ui@0.2")
        self.assertEqual(code, 2, said)
        self.assertIn("is unchanged", said)

    def test_a_changed_and_a_lost_word_are_named_with_the_apps_that_call_them(self):
        self.change(UI, "present: async func", "show: async func")
        self.broken("gone:    ui.present", "new:     ui.show",
                    "    present is called by Documents, Every door, Perpetual calendar, Postcard, Shared file, Word counter\n")

    def test_a_comment_counts_because_an_app_names_the_file_by_its_digest(self):
        file = self.root / UI
        file.write_bytes(b"// A better sentence.\n" + file.read_bytes())
        self.broken("only words that no program reads", "+// A better sentence.")

    def test_the_one_file_for_everything_gets_no_new_version(self):
        self.assertEqual(self.run_tool("--beside", "elastos:bus@2.0.0")[0], 2)

    def test_a_package_or_an_interface_that_is_no_longer_offered(self):
        text = (self.root / tool.PINS).read_text(encoding="utf-8")
        self.assertIn('pin_id: "elastos:messaging@0.1"', text)
        self.change(tool.PINS, 'pin_id: "elastos:messaging@0.1"', 'pin_id: "elastos:messaging@0.9"')
        self.broken("elastos:messaging@0.1 was frozen with ElastOS 3.0.0, and this folder no longer offers it", "Postcard")
        (self.root / tool.PINS).write_text(text, encoding="utf-8")
        self.change(tool.WORKER, '"elastos:modules/modules@0.1.0",', "")
        self.broken("Word counter calls elastos:modules/modules@0.1.0#", "LINKED_INTERFACES")

    def test_a_limit_may_rise_and_not_fall(self):
        name = "const MAX_ROWS: usize = 32;"
        self.change(tool.FRAME, name, "const MAX_ROWS: usize = 2 * 32;")
        self.assertEqual(self.run_tool()[0], 0)
        self.change(tool.FRAME, "const MAX_ROWS: usize = 2 * 32;", "const MAX_ROWS: usize = 31;")
        self.broken("MAX_ROWS in", "fell from 32 to 31")

    def test_every_limit_of_the_shelf_is_read_from_the_sources(self):
        limits = json.loads((ROOT / RELEASE / "shelf.json").read_text(encoding="utf-8"))["limits"]
        self.assertEqual(limits.keys(), tool.LIMIT_FILES.keys())
        for name, least in limits.items():
            self.assertGreaterEqual(tool.limit(ROOT, name), least, name)

    def test_what_the_tool_cannot_read_is_no_pass(self):
        self.change(tool.FRAME, "const MAX_ROWS: usize = 32;", "const MAX_ROWS: usize = rows();")
        code, said = self.run_tool()
        self.assertEqual((code, "cannot tell" in said), (2, True), said)
        self.change(tool.FRAME, "const MAX_ROWS: usize = rows();", "")
        self.assertEqual(self.run_tool()[0], 2)
        shutil.rmtree(self.root / "elastos/goods")
        code, said = self.run_tool()
        self.assertEqual(code, 2, said)
        self.assertIn("no shelf", said)

    def test_the_shelf_itself_is_not_changed_to_fit(self):
        tape = self.root / RELEASE / "postcard/tape.jsonl"
        text = tape.read_bytes()
        tape.write_bytes(text + b"\n")
        self.broken("postcard/tape.jsonl is not the tape that was made with ElastOS 3.0.0")
        tape.write_bytes(text)
        # The package and the copy on the shelf, changed in the same way.
        for file in (UI, RELEASE + "/wit/ui-0.2.wit"):
            with open(self.root / file, "ab") as out:
                out.write(b"\n")
        self.broken("wit/ui-0.2.wit is not the file that shelf.json names")


class Words(unittest.TestCase):
    def test_every_word_of_every_frozen_file_is_read(self):
        for file in sorted((ROOT / RELEASE / "wit").iterdir()):
            text = file.read_text(encoding="utf-8")
            said = tool.words_of(text)
            for name in ("func", "variant", "record", "enum"):
                written = sum(line.split("//")[0].count(f"{name} ") + line.split("//")[0].count(f"{name}(")
                              for line in text.splitlines())
                read = sum(value.count(f"{name}(") if name == "func" else value == name for value in said.values())
                self.assertEqual(read, written, f"{file.name}: {name}")

    def test_brackets_and_escaped_names(self):
        said = tool.words_of("interface a { variant b { c(list<tuple<string, u32>>), %use, } d: func(x: e, y: f) -> result<_, g>; }")
        self.assertEqual(said, {"a.b": "variant", "a.b.c": "c(list<tuple<string, u32>>)", "a.b.use": "%use",
                                "a.d": "d: func(x: e, y: f) -> result<_, g>"})


if __name__ == "__main__":
    unittest.main()
