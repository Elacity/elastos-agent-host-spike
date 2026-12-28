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
            ran, found, printed = [], set(), io.StringIO()

            def home_round(*_):
                row = {"start": "home", "open_ms": 9, "idle": {"total": 9}, "not_running": [], "app_runtimes": 1,
                       "idle_after_first_app": {"programs": [{"program": GATE["HELPER"], "bytes": 9}]},
                       "load": {"idle": 1, "open": 1, "after_first_app": 1}}
                ran.append({**row, **second} if len(ran) == 1 else row)
                found.add((os.environ["V3_NODE"], os.environ["ELASTOS_PLAYWRIGHT_MODULE"]))
                return {"documents": 9}, ran[-1]
            runner = SimpleNamespace(source=lambda _: "HEAD", digest=lambda _: "0" * 64, alone=lambda *_: (None, None),
                                     clear=lambda *_: None, drop=lambda _: None,
                                     node_program=lambda: "/found/node", browser_module=lambda _: "/found/index.js")
            with tempfile.TemporaryDirectory() as folder, contextlib.ExitStack() as stack:
                ways = {"V3_BUILT": "1", "V3_BUILD": "shipped", "V3_START": "home", "V3_COMMIT": "HEAD",
                        "V3_BIN": folder, "V3_WORK_ROOT": folder, "RUNNER_TEMP": folder,
                        "V3_NODE": "/other/node", "ELASTOS_PLAYWRIGHT_MODULE": "/other/index.js"}
                for change in (mock.patch.dict(os.environ, ways), mock.patch.object(sys, "path", list(sys.path)),
                               mock.patch.object(sys, "argv", ["perf-gate.py", folder, *options]),
                               mock.patch.dict(sys.modules, run=runner, v3home=SimpleNamespace()),
                               mock.patch.dict(GATE["main"].__globals__, home_round=home_round),
                               contextlib.redirect_stdout(printed), contextlib.redirect_stderr(io.StringIO())):
                    stack.enter_context(change)
                with self.assertRaises(SystemExit) as end:
                    GATE["main"]()
            self.assertLessEqual(found, {("/found/node", "/found/index.js")})  # every round has what was found first
            return end.exception.code, "NO RESULT" in printed.getvalue().splitlines(), len(ran)
        self.assertEqual(told(), (0, False, 5))
        self.assertEqual(told(idle_after_first_app={"programs": []}), (1, True, 5))
        self.assertEqual(told(start="gateway"), (1, True, 5))
        self.assertEqual(told(idle={"total": 251 * MIB}), (1, False, 5))
        self.assertEqual(told("--rounds", "1"), (2, False, 0))  # nobody can ask for fewer

    def test_the_click_and_the_frame_are_read_on_one_clock(self):
        """performance.now() of Home's page only: a time of day that is set back in between must not count as waiting."""
        half = (GATE["ROOT"] / "scripts/perf-gate-home.mjs").read_text()
        self.assertNotIn("timeOrigin", half)
        self.assertNotIn("Date.now", half)
        reads = [line.strip() for line in half.splitlines() if "performance.now()" in line]
        self.assertEqual(reads, ["const started = performance.now();", "if (button) resolve(performance.now());"])

    def test_nothing_of_the_measuring_script_counts_as_waiting(self):
        """The clock is read and the click is sent in one step of the page, with no way back to the script between."""
        half = (GATE["ROOT"] / "scripts/perf-gate-home.mjs").read_text()
        steps = [line.strip() for line in half.splitlines()]
        read = steps.index("const started = performance.now();")
        self.assertEqual(steps[read - 1:read + 3], [
            "const started = await page.evaluate(click => {", "const started = performance.now();",
            'document.querySelector("#active-shell-frame").contentWindow.postMessage(click, "*");', "return started;"])

    def test_the_browser_half_gets_what_was_found_before_the_build(self):
        def runner(node, library):
            return SimpleNamespace(node_program=lambda: node, browser_module=lambda _: library)
        ways = {"V3_REAL_HOME": "/person", "HOME": "/test", "DISPLAY": ":0", "WAYLAND_DISPLAY": "w", "KEPT": "yes"}
        with mock.patch.dict(os.environ, ways):
            os.environ.pop("ELASTOS_PLAYWRIGHT_MODULE", None)
            GATE["find_browser"](runner("/found/node", "/found/index.js"))
            given = GATE["browser_settings"]()
            self.assertEqual((os.environ["V3_NODE"], given["ELASTOS_PLAYWRIGHT_MODULE"], given["HOME"], given["KEPT"]),
                             ("/found/node", "/found/index.js", "/person", "yes"))
            self.assertFalse({"DISPLAY", "WAYLAND_DISPLAY"} & set(given))
            for lacking in (runner(None, "/found/index.js"), runner("/found/node", None)):
                with self.assertRaises(SystemExit):
                    GATE["find_browser"](lacking)

    def test_a_round_starts_the_browser_half_with_what_was_found(self):
        """A real round up to its result, with a stand-in for node that tells how it was started."""
        with tempfile.TemporaryDirectory() as folder, contextlib.ExitStack() as stack:
            node, told = Path(folder) / "node", Path(folder) / "told.json"
            node.write_text(f"#!{sys.executable}\n" + """import json, os, sys
with open(os.environ["TOLD"], "w") as told:
    json.dump([sys.argv, dict(os.environ)], told)
print('{"step":"idle"}', flush=True)
sys.stdin.readline()
print('{"step":"opened","visible_ms":7,"launch_answer_ms":3}', flush=True)
""")
            node.chmod(0o700)
            data = Path(folder) / "data"
            (data / "bin").mkdir(parents=True)
            home = SimpleNamespace(data=data, origin="http://home", way="home", process=SimpleNamespace(pid=1),
                                   start=lambda: None, stop=lambda: None)
            stand_ins = {"install": lambda *_: home, "home_memory": lambda *_: {"total": 9, "programs": []},
                         "app_runtime": lambda _: 1, "time": SimpleNamespace(sleep=lambda _: None)}
            ways = {"V3_REAL_HOME": "/person", "HOME": "/test", "DISPLAY": ":0", "WAYLAND_DISPLAY": "w", "TOLD": str(told)}
            stack.enter_context(mock.patch.dict(os.environ, ways))
            stack.enter_context(mock.patch.dict(GATE["home_round"].__globals__, stand_ins))
            GATE["find_browser"](SimpleNamespace(node_program=lambda: str(node), browser_module=lambda _: "/found/index.js"))
            _, row = GATE["home_round"](None, Path(folder) / "round", [])
            self.assertEqual((row["open_ms"], row["launch_answer_ms"]), (7, 3))
            started, given = json.loads(told.read_text())
            self.assertEqual(started, [str(node), str(GATE["ROOT"] / "scripts/perf-gate-home.mjs"), "http://home"])
            self.assertEqual((given["ELASTOS_PLAYWRIGHT_MODULE"], given["HOME"]), ("/found/index.js", "/person"))
            self.assertFalse({"DISPLAY", "WAYLAND_DISPLAY"} & set(given))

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

    def test_a_new_home_runs_every_helper_but_those_for_paid_content(self):
        profile = json.loads((GATE["ROOT"] / "components.json").read_text())["profiles"]["home"]["components"]
        helpers = {name for name in profile if name.endswith("-provider")}
        self.assertLess(GATE["PAID_CONTENT"], helpers)
        with tempfile.TemporaryDirectory() as folder:
            (Path(folder) / "bin").mkdir()
            for name in helpers:
                (Path(folder) / "bin" / name).touch()
            self.assertEqual(GATE["installed_providers"](Path(folder)), helpers - GATE["PAID_CONTENT"])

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
        self.assertLessEqual({"documents", "home-cli"}, set(components))
        self.assertFalse(any(name.endswith("-provider") for name in pages + components))

    def test_terminal_is_installed_with_its_program_as_a_release_packs_it(self):
        with tempfile.TemporaryDirectory() as folder:
            root, programs, home = (Path(folder) / name for name in ("source", "programs", "home"))
            programs.mkdir()
            for name in ("home-cli", "documents"):
                (programs / name).write_bytes(b"p" * 1000)
                for place in (root / "capsules" / name, home / "capsules" / name):
                    place.mkdir(parents=True)
                    (place / "capsule.json").write_text('{"execution": "component", "entrypoint": "app.wasm"}')
                (root / "capsules" / name / "app.wasm").write_bytes(b"w" * 100)

            def installed(edit):
                edit(made)
                return made
            made = SimpleNamespace(data=home, env={}, install=installed)
            done = SimpleNamespace(returncode=0, stdout="cid x")
            with mock.patch.dict(os.environ, V3_BIN=str(programs)), mock.patch.dict(
                    GATE["install"].__globals__, ROOT=root, subprocess=SimpleNamespace(run=lambda *_, **__: done)):
                GATE["install"](SimpleNamespace(Home=lambda _: made), folder, ["home-cli", "documents"])
                card = (home / "capsules/home-cli/capsule.json").stat().st_size
                # The program counts in Terminal's size; another app gets none, whatever else was built.
                self.assertEqual(GATE["packages"](home), {"home-cli": card + 1100, "documents": card + 100})
                (programs / "home-cli").unlink()
                with self.assertRaises(FileNotFoundError):
                    GATE["install"](SimpleNamespace(Home=lambda _: made), folder, ["home-cli", "documents"])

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
