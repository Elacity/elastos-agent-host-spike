#!/usr/bin/env python3
"""The performance gate says no at one unit over each limit, and to a missing reading."""
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
from runpy import run_path
import shutil
import signal
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

GATE = run_path(str(Path(__file__).with_name("perf-gate.py")))
MIB = 1024 * 1024
LIMITS = {"package": 2 * MIB, "open": 500, "helper": 24 * MIB, "idle": 250 * MIB}


class Gate(unittest.TestCase):
    def test_the_four_limits_are_the_plan_s(self):
        self.assertEqual(GATE["limits"](), LIMITS)

    def test_each_limit_holds_exactly_and_breaks_one_over(self):
        at = {name: [limit] for name, limit in LIMITS.items()}
        self.assertTrue(all(row["holds"] for row in GATE["judge"](at, LIMITS).values()))
        for name in LIMITS:
            rows = GATE["judge"]({**at, name: [LIMITS[name] + 1]}, LIMITS)
            self.assertEqual([key for key, row in rows.items() if not row["holds"]], [name])

    def test_a_missing_or_zero_reading_breaks_the_limit(self):
        for value in ([], [0]):
            self.assertFalse(any(row["holds"] for row in GATE["judge"]({"idle": value}, LIMITS).values()))
        self.assertFalse(GATE["judge"]({"idle": [0, 0, 9, 9, 9]}, LIMITS)["idle"]["holds"])

    def test_every_required_round_needs_a_real_reading(self):
        helper = {"program": "elastos-component-worker", "bytes": 9}
        rounds = [{"open_ms": 9, "idle": {"total": 9},
                   "idle_after_first_app": {"programs": [helper]}} for _ in range(5)]
        measured = GATE["readings"](rounds, {"documents": 9})
        self.assertTrue(GATE["whole"](rounds, measured))
        self.assertTrue(all(row["holds"] for row in GATE["judge"](measured, LIMITS).values()))
        missing = [dict(row) for row in rounds]
        missing[1] = {**missing[1], "idle_after_first_app": {"programs": []}}
        unread = GATE["readings"](missing, {"documents": 9})
        self.assertEqual(unread["helper"], [9, 0, 9, 9, 9])
        self.assertFalse(GATE["whole"](missing, unread))
        self.assertFalse(GATE["judge"](unread, LIMITS)["helper"]["holds"])
        self.assertFalse(GATE["whole"](rounds[:1], GATE["readings"](rounds[:1], {"documents": 9})))

    def test_a_run_passes_only_on_all_its_rounds(self):
        def told(*options, **second):
            """What main() prints and its exit code, and how many rounds it ran; `second` changes the second round."""
            ran, printed = [], io.StringIO()

            def home_round(*_):
                row = {"start": "home", "open_ms": 9, "idle": {"total": 9}, "not_running": [], "app_runtimes": 1,
                       "idle_after_first_app": {"programs": [{"program": GATE["HELPER"], "bytes": 9}]},
                       "load": {"idle": 1, "open": 1, "after_first_app": 1}}
                ran.append({**row, **second} if len(ran) == 1 else row)
                return {"documents": 9}, ran[-1]
            runner = SimpleNamespace(source=lambda _: "HEAD", digest=lambda _: "0" * 64, alone=lambda *_: (None, None),
                                     clear=lambda *_: None, drop=lambda _: None)
            with tempfile.TemporaryDirectory() as folder, contextlib.ExitStack() as stack:
                ways = {"V3_BUILT": "1", "V3_BUILD": "shipped", "V3_START": "home", "V3_COMMIT": "HEAD",
                        "V3_BIN": folder, "V3_WORK_ROOT": folder, "RUNNER_TEMP": folder}
                for change in (mock.patch.dict(os.environ, ways), mock.patch.object(sys, "path", list(sys.path)),
                               mock.patch.object(sys, "argv", ["perf-gate.py", folder, *options]),
                               mock.patch.dict(sys.modules, run=runner, v3home=SimpleNamespace()),
                               mock.patch.dict(GATE["main"].__globals__, home_round=home_round),
                               contextlib.redirect_stdout(printed), contextlib.redirect_stderr(io.StringIO())):
                    stack.enter_context(change)
                with self.assertRaises(SystemExit) as end:
                    GATE["main"]()
            return end.exception.code, "NO RESULT" in printed.getvalue().splitlines(), len(ran)
        self.assertEqual(told(), (0, False, 5))
        self.assertEqual(told(idle_after_first_app={"programs": []}), (1, True, 5))
        self.assertEqual(told(start="gateway"), (1, True, 5))
        self.assertEqual(told(idle={"total": 251 * MIB}), (1, False, 5))
        self.assertEqual(told("--rounds", "1"), (2, False, 0))  # nobody can ask for fewer

    def test_memory_counts_its_worst_round_and_time_its_median(self):
        rows = GATE["judge"]({"idle": [1, 251 * MIB], "open": [400, 450, 900]}, LIMITS)
        self.assertFalse(rows["idle"]["holds"])
        self.assertTrue(rows["open"]["holds"])

    def test_a_changed_script_or_limit_is_another_gate(self):
        with tempfile.TemporaryDirectory() as folder:
            copy = Path(folder)
            names = (GATE["GATE"], *GATE["PARTS"])
            for name in names:
                (copy / name).parent.mkdir(exist_ok=True)
                shutil.copy(GATE["ROOT"] / name, copy / name)
            self.assertEqual(GATE["version"](copy), GATE["version"]())
            script = (GATE["ROOT"] / "scripts/perf-gate.py").read_bytes()
            self.assertEqual(GATE["version"]()["gate_sha256"], hashlib.sha256(script).hexdigest())
            for name in names:
                before = (copy / name).read_bytes()
                (copy / name).write_bytes(before + b" ")
                self.assertNotEqual(GATE["version"](copy), GATE["version"](), name)
                (copy / name).write_bytes(before)

    def test_idle_memory_of_a_home_that_is_not_whole_never_holds(self):
        at = {name: [1] for name in LIMITS}
        rows = GATE["judge"](at, LIMITS, ["round 4: localhost-provider"])
        self.assertEqual([name for name, row in rows.items() if not row["holds"]], ["idle"])

    def test_only_the_shipped_build_and_a_person_s_start_are_measured(self):
        ways = {"V3_BUILT": "1", "V3_BUILD": "shipped", "V3_START": "home"}
        for name, other in (("V3_BUILT", "0"), ("V3_BUILD", "quick"), ("V3_START", "gateway")):
            done = subprocess.run([sys.executable, str(GATE["ROOT"] / GATE["GATE"]), "/nowhere"], capture_output=True,
                                  text=True, env={**os.environ, **ways, name: other})
            self.assertEqual(done.returncode, 1)
            self.assertIn("only a shipped build that is started as a person starts Home counts", done.stderr)

    def test_a_standard_home_has_every_page_and_component_app(self):
        pages, components = GATE["standard_parts"]()
        self.assertLessEqual({"home", "home-gui", "system", "inbox", "library", "wallet"}, set(pages))
        self.assertIn("documents", components)
        self.assertFalse(any(name.endswith("-provider") for name in pages + components))

    def test_the_processor_has_a_name(self):
        self.assertGreater(len(GATE["processor"]()), 4)

    def test_only_component_apps_are_weighed_with_every_file(self):
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            for name, execution in (("notes", "component"), ("old", "web-projection")):
                app = data / "capsules" / name
                (app / "icons").mkdir(parents=True)
                (app / "capsule.json").write_text(json.dumps({"execution": execution}))
                (app / "icons/icon.png").write_bytes(b"x" * 100)
            size = (data / "capsules/notes/capsule.json").stat().st_size + 100
            self.assertEqual(GATE["packages"](data), {"notes": size})

    def test_home_memory_includes_the_programs_it_started(self):
        held = "import sys, time; held = b'x' * (64 * 2**20); print(flush=True); time.sleep(60)"
        parent = f"import subprocess, sys; subprocess.run([sys.executable, '-c', {held!r}])"
        home = subprocess.Popen([sys.executable, "-c", parent], stdout=subprocess.PIPE, start_new_session=True)
        try:
            home.stdout.readline()
            self.assertGreater(GATE["home_memory"](home.pid)["total"], GATE["memory"](home.pid) + 60 * MIB)
        finally:
            os.killpg(home.pid, signal.SIGKILL)
            home.wait()
            home.stdout.close()

    def test_a_program_is_named_by_its_bytes_not_its_command(self):
        with tempfile.TemporaryDirectory() as folder:
            source = Path(shutil.which("sleep")).resolve()
            copy = Path(folder) / "66"
            shutil.copyfile(source, copy)
            copy.chmod(0o700)
            names = {hashlib.sha256(copy.read_bytes()).hexdigest(): "exit-provider"}
            child = subprocess.Popen([str(copy), "60"])
            try:
                self.assertEqual(GATE["installed_name"](child.pid, copy, names), "exit-provider")
                self.assertEqual(GATE["installed_name"](child.pid, copy, {}), "66")
            finally:
                child.kill()
                child.wait()

    def test_an_unreadable_program_is_an_error_not_zero(self):
        gone = subprocess.Popen([sys.executable, "-c", ""])
        gone.wait()
        with self.assertRaises((RuntimeError, OSError)):
            GATE["memory"](gone.pid)


if __name__ == "__main__":
    unittest.main()
