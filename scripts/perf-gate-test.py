#!/usr/bin/env python3
"""The performance gate says no at one unit over each limit, and to a missing reading."""
import hashlib
import json
import os
from pathlib import Path
from runpy import run_path
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest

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

    def test_each_start_of_the_app_runtime_is_counted(self):
        with tempfile.TemporaryDirectory() as folder:
            log = Path(folder) / "home.log"
            log.write_text("Runtime started (pid 7). Log: x\nReusing it\nRuntime started (pid 9). Log: x\n")
            self.assertEqual(GATE["runtime_starts"](log), 2)

    def test_only_named_times_since_the_click_are_taken_from_a_log(self):
        with tempfile.TemporaryDirectory() as folder:
            log = Path(folder) / "home.log"
            log.write_text("PERFSTAGE start 9\n")
            start = log.stat().st_size
            log.write_text(log.read_text() + "secret: abc\nPERFSTAGE worker-check 12.5\nPERFSTAGE Bad name 3\nx PERFSTAGE y 1\n")
            self.assertEqual(GATE["stages"]([log], [start]), [["worker-check", 12.5]])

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
