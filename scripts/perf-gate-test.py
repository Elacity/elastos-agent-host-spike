#!/usr/bin/env python3
"""The performance gate says no at one unit over each limit, and to a missing reading."""
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import re
from runpy import run_path
import shutil
import signal
import subprocess
import sys
import tarfile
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

    def test_the_other_measurements_find_what_they_take_from_the_gate(self):
        for name in ("idle-measure.py", "perf-large-home.py"):
            taken = set(re.findall(r"\bgate\.([a-z_]+)\b", Path(__file__).with_name(name).read_text()))
            self.assertIn("find_browser", taken)
            self.assertEqual({item for item in taken if item not in GATE}, set(), name)

    def test_a_missing_or_zero_reading_breaks_the_limit(self):
        for value in ([], [0]):
            self.assertFalse(any(row["holds"] for row in GATE["judge"]({"idle": value}, LIMITS).values()))
        self.assertFalse(GATE["judge"]({"idle": [0, 0, 9, 9, 9]}, LIMITS)["idle"]["holds"])

    def test_every_required_round_needs_a_real_reading(self):
        helper = {"program": "elastos-component-worker", "pid": 42, "bytes": 9}
        rounds = [{"open_ms": 9, "idle": {"total": 9}, "helper_pid": 42,
                   "compiled_during_open": True,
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
        # Unmatched helper PID is refused even if another worker process is present.
        wrong_pid = [dict(row) for row in rounds]
        wrong_pid[0] = {**wrong_pid[0], "helper_pid": 99}
        self.assertEqual(GATE["readings"](wrong_pid, {"documents": 9})["helper"][0], 0)
        self.assertFalse(GATE["whole"](rounds[:1], GATE["readings"](rounds[:1], {"documents": 9})))

    def told(self, *options, every=False, each_round=None, kit_programs=False, **second):
        """What main() says and its exit code, and how many rounds it ran; `second` changes the second round, or every one."""
        ran, found, printed = [], set(), io.StringIO()

        def home_round(*args):
            self.apps.append(args[-1])
            own = {"open": {"value": 9}, "helper": {"value": 1}, "idle": {"value": 1}, "package": {"value": 1.0}}
            row = {"start": "home", "open_ms": 9, "idle": {"total": MIB}, "not_running": [], "faults": [],
                   "app_runtimes": 1, "compiled_during_open": True, "helper_pid": 42, "own_reading": own,
                   "steps": [{"name": "runtime-compiled", "ms": 2.0}],
                   "idle_after_first_app": {"programs": [{"program": GATE["HELPER"], "pid": 42, "bytes": MIB}]},
                   "calm": {"calm": True, "waited_s": 0, "load": 0.1},
                   "load": {"idle": 1, "open": 1, "after_first_app": 1}}
            self.assertTrue(callable(signal.getsignal(signal.SIGTERM)), "ended from outside, the gate would leave Home running")
            change = each_round[len(ran)] if each_round else second if every or len(ran) == 1 else {}
            # Home reads the same opening and the same memory at rest as the gate, unless the round says otherwise.
            own["open"]["value"] = change.get("open_ms", 9)
            own["idle"]["value"] = change.get("idle", row["idle"])["total"] / MIB
            ran.append({**row, **change})
            found.add((os.environ["V3_NODE"], os.environ["ELASTOS_PLAYWRIGHT_MODULE"]))
            return ran[-1].pop("packages", {"documents": MIB}), ran[-1]
        self.apps = []
        self.build_fixture = mock.Mock()
        runner = SimpleNamespace(source=lambda _: "HEAD", digest=GATE["sha256_of"], alone=lambda *_: (None, None),
                                 clear=lambda *_: None, drop=lambda _: None,
                                 node_program=lambda: "/found/node", browser_module=lambda _: "/found/index.js")
        for number in (signal.SIGTERM, signal.SIGHUP):
            self.addCleanup(signal.signal, number, signal.getsignal(number))
        with tempfile.TemporaryDirectory() as folder, contextlib.ExitStack() as stack:
            if kit_programs:
                for variant in ("primary", "glibc"):
                    (Path(folder) / f"elastos-{variant}").write_text(variant)
            elif "--release" not in options:
                (Path(folder) / "elastos").write_bytes(b"local")
            ways = {"V3_BUILT": "1", "V3_BUILD": "shipped", "V3_START": "home", "V3_COMMIT": "HEAD",
                    "V3_BIN": folder, "V3_WORK_ROOT": folder, "RUNNER_TEMP": folder,
                    "V3_NODE": "/other/node", "ELASTOS_PLAYWRIGHT_MODULE": "/other/index.js"}
            for change in (mock.patch.dict(os.environ, ways), mock.patch.object(sys, "path", list(sys.path)),
                           mock.patch.object(sys, "argv", ["perf-gate.py", folder, *options]),
                           mock.patch.dict(sys.modules, run=runner, v3home=SimpleNamespace()),
                           mock.patch.dict(GATE["main"].__globals__, home_round=home_round, build_fixture=self.build_fixture),
                           contextlib.redirect_stdout(printed), contextlib.redirect_stderr(io.StringIO())):
                stack.enter_context(change)
            with self.assertRaises(SystemExit) as end:
                GATE["main"]()
            receipt = Path(folder) / "perf.json"
            self.receipt = json.loads(receipt.read_text()) if receipt.exists() else None
        self.printed = printed.getvalue()
        self.assertLessEqual(found, {("/found/node", "/found/index.js")})  # every round has what was found first
        return end.exception.code, any(line.startswith("NO RESULT") for line in self.printed.splitlines()), len(ran)

    def test_release_programs_are_staged_before_the_gate_reads_the_runtime(self):
        def stage(folder, commit, machine, components, apps, programs, *, system_glibc):
            self.assertEqual((folder, commit, machine), (Path("the release"), "HEAD", "Linux-x86_64"))
            self.assertIn("documents", components)
            self.assertEqual(system_glibc, "2.36")
            (programs / "elastos").write_bytes(b"release")
            self.staged = apps
            return "glibc"

        with mock.patch.dict(GATE["main"].__globals__, stage_release=stage, target_machine=lambda _: "Linux-x86_64",
                             system_glibc=lambda: "2.36"):
            self.assertEqual(self.told("--release", "the release"), (0, False, 5))
        self.assertEqual(self.receipt["runtime_sha256"], "sha256:" + hashlib.sha256(b"release").hexdigest())
        self.assertEqual(self.receipt["runtime"], "glibc")
        self.assertEqual(self.apps, [self.staged] * 5)
        self.build_fixture.assert_called_once()
        self.assertEqual(self.build_fixture.call_args.args[0], self.staged.parent / "opening-app")

    def test_linux_records_the_host_library_and_the_program_it_measured(self):
        with mock.patch.dict(os.environ, V3_RUNTIME="glibc"), mock.patch.object(
                GATE["platform"], "system", return_value="Linux"), mock.patch.object(
                subprocess, "check_output", return_value="glibc 2.36.1\n") as version:
            self.assertEqual(self.told(), (0, False, 5))
            version.assert_called_once_with(["getconf", "GNU_LIBC_VERSION"], text=True, stderr=subprocess.DEVNULL)
        self.assertEqual((self.receipt["runtime"], self.receipt["system_glibc"]), ("glibc", "2.36"))
        workflow = (GATE["ROOT"] / ".github/workflows/performance.yml").read_text()
        self.assertIn("V3_RUNTIME: ${{ runner.os == 'Linux' && 'glibc' || '' }}", workflow)

    def test_only_a_kit_uses_its_packed_release_apps(self):
        with tempfile.TemporaryDirectory() as folder:
            apps = Path(folder) / "release-apps"
            apps.mkdir()
            (Path(folder) / GATE["KIT"]).write_text("{}")
            for kit in ("kit-digest", None):
                with mock.patch.dict(GATE["main"].__globals__, ROOT=Path(folder), limits=lambda: LIMITS, room=lambda: 0,
                                     standard_parts=lambda: ([], ["documents"]), made_from=lambda _: ("HEAD", "tree", kit)):
                    self.assertEqual(self.told(), (0, False, 5))
                    self.assertEqual(self.apps, [apps if kit else None] * 5)
                    self.assertEqual(self.build_fixture.call_count, 0 if kit else 1)

    def test_the_home_server_selects_its_own_release_program(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / GATE["KIT"]).write_text('{"min_glibc":"2.35"}')
            for version, variant in (("", "primary"), ("2.9", "primary"), ("2.35", "glibc"), ("2.39", "glibc")):
                with self.subTest(version=version), mock.patch.dict(
                        GATE["main"].__globals__, ROOT=root, limits=lambda: LIMITS, room=lambda: 0,
                        standard_parts=lambda: ([], ["documents"]), made_from=lambda _: ("HEAD", "tree", "kit"),
                        system_glibc=lambda: version):
                    self.assertEqual(self.told(kit_programs=True), (0, False, 5))
                    self.assertEqual(self.receipt["runtime"], variant)
                    self.assertEqual(self.receipt["runtime_sha256"], "sha256:" + hashlib.sha256(variant.encode()).hexdigest())

    def test_a_run_passes_only_on_all_its_rounds(self):
        told = self.told
        self.assertEqual(told(), (0, False, 5))
        self.assertEqual(told(idle_after_first_app={"programs": []}), (1, True, 5))
        self.assertEqual(told(start="gateway"), (1, True, 5))
        self.assertEqual(told(idle={"total": 251 * MIB}), (1, False, 5))
        self.assertEqual(told(compiled_during_open=False), (1, False, 5))
        self.assertIn("The gate's own app was prepared before opening in round 2", self.printed)
        self.assertEqual(told(steps=[{"name": "runtime-prepared", "ms": 0.1}]), (1, False, 5))
        self.assertIn("The gate's own app was prepared before opening in round 2", self.printed)
        self.assertEqual(told(compiled_during_open=None), (1, False, 5))
        self.assertIn("The gate's own app did not start a fresh worker in round 2", self.printed)
        self.assertEqual(told(own_reading=None), (1, False, 5))
        own = {"open": {"value": 9}, "helper": {"value": 1}, "idle": {"value": 1}, "package": {"value": 1.0}}
        self.assertEqual(told(own_reading={**own, "idle": {"value": None}}), (1, False, 5))
        self.assertEqual(told(own_reading={**own, "package": {"value": 1.5}}), (1, False, 5))
        self.assertEqual(told("--rounds", "1"), (2, False, 0))  # nobody can ask for fewer

    def test_a_fault_when_home_stops_invalidates_the_round(self):
        for state in ("FAIL", "NO RESULT"):
            with self.subTest(state):
                self.assertEqual(self.told(faults=[state]), (1, state == "NO RESULT", 5))
                self.assertEqual(self.receipt["rounds"][1]["faults"], [state])

    def test_every_install_counts_toward_the_package_limit(self):
        large = LIMITS["package"] + 1
        self.assertEqual(self.told(packages={"documents": large}), (1, False, 5))
        self.assertEqual(self.receipt["packages"], {"documents": large})
        self.assertIn("FAIL  package", self.printed)
        self.assertEqual(self.told(packages={}), (1, True, 5))
        self.assertEqual(self.told(packages={"documents": 0}), (1, True, 5))
        # A missing copy cannot erase proof that another copy broke the limit.
        gap = [{"packages": {}}, {}, {}, {}, {"packages": {"documents": large}}]
        self.assertEqual(self.told(each_round=gap), (1, False, 5))
        self.assertEqual(self.receipt["packages"], {"documents": large})

    def test_an_opening_that_a_busy_machine_made_slow_is_no_result(self):
        """Within the limit it counts at any load, because load makes nothing faster. Size and memory have no excuse."""
        calm, busy = {"calm": True, "waited_s": 0, "load": 0.1}, {"calm": False, "waited_s": 1800, "load": 9.0}
        self.assertEqual(self.told(calm=busy), (0, False, 5))
        self.assertEqual(self.told(calm=calm, open_ms=501), (1, False, 5))  # one slow round on a calm machine is Home's own
        slow = {"every": True, "open_ms": 501}
        self.assertEqual(self.told(**slow, calm=calm), (1, False, 5))
        self.assertIn("FAIL  open", self.printed)
        self.assertEqual(self.told(**slow, calm=busy), (1, True, 5))
        self.assertIn("BUSY  open", self.printed)
        self.assertIn("other programs kept this machine busy before round 1, 2, 3, 4, 5", self.printed)
        self.assertTrue(self.receipt["results"]["open"]["disturbed"])
        self.assertFalse(self.receipt["results"]["open"]["holds"])
        self.assertEqual(self.told(every=True, calm=busy, idle={"total": 251 * MIB}), (1, False, 5))
        self.assertEqual(self.told(**slow, calm=busy, idle={"total": 251 * MIB}), (1, False, 5))
        self.assertIn("FAILED: idle", self.printed)
        # Four calm rounds over the limit: Home is slow. One faster busy round does not hide that.
        over = [{"calm": calm, "open_ms": 550}] * 4 + [{"calm": busy, "open_ms": 400}]
        self.assertEqual(self.told(each_round=over), (1, False, 5))
        self.assertIn("FAIL  open", self.printed)
        self.assertFalse(self.receipt["results"]["open"]["disturbed"])
        # Calm rounds within the limit, busy ones over it: nobody can tell who was slow.
        mixed = [{"calm": calm, "open_ms": 400}] * 2 + [{"calm": busy, "open_ms": 900}] * 3
        self.assertEqual(self.told(each_round=mixed), (1, True, 5))
        self.assertIn("BUSY  open", self.printed)
        # One slow round on a calm machine is Home's own, whatever came after it.
        one_calm = [{"calm": calm, "open_ms": 550}] + [{"calm": busy, "open_ms": 900}] * 4
        self.assertEqual(self.told(each_round=one_calm), (1, False, 5))
        self.assertIn("FAIL  open", self.printed)
        two_calm = [{"calm": calm, "open_ms": 400}, {"calm": calm, "open_ms": 602}] + [{"calm": busy, "open_ms": 900}] * 3
        self.assertEqual(self.told(each_round=two_calm), (1, False, 5))
        self.assertIn("FAIL  open", self.printed)
        # Two calm rounds both over the limit already show a slow Home.
        two_slow = [{"calm": calm, "open_ms": 550}] * 2 + [{"calm": busy, "open_ms": 900}] * 3
        self.assertEqual(self.told(each_round=two_slow), (1, False, 5))
        self.assertIn("FAIL  open", self.printed)

        # Every calm round has to hold the limit. A package over budget always fails.
        for slow_ms, disturbed in ((500, True), (501, False)):
            readings = [{"calm": calm, "open_ms": ms} for ms in (400, 400, slow_ms, slow_ms)]
            readings.append({"calm": busy, "open_ms": 900})
            self.assertEqual(self.told(each_round=readings), (1, disturbed, 5))
        one_calm[0].update(packages={"documents": LIMITS["package"] + 1}, open_ms=400)
        self.assertEqual(self.told(each_round=one_calm), (1, False, 5))
        self.assertIn("FAILED: package", self.printed)

    def test_the_gate_waits_for_a_calm_machine_and_not_for_ever(self):
        clock, loads = [0.0], [9.0, 2.0, 1.99]

        def slept(seconds):
            clock[0] += seconds
            if len(loads) > 1:
                loads.pop(0)
        stand_ins = {"time": SimpleNamespace(monotonic=lambda: clock[0], sleep=slept),
                     "os": SimpleNamespace(getloadavg=lambda: (loads[0], 0, 0), cpu_count=lambda: 8)}
        with mock.patch.dict(GATE["wait_until_calm"].__globals__, stand_ins), contextlib.redirect_stdout(io.StringIO()):
            # A quarter of eight processors is not calm, a little less is.
            self.assertEqual(GATE["wait_until_calm"](1800), {"calm": True, "waited_s": 10, "load": 1.99})
            loads[:] = [2.0]
            self.assertEqual(GATE["wait_until_calm"](60), {"calm": False, "waited_s": 60, "load": 2.0})
            self.assertEqual(GATE["wait_until_calm"](0), {"calm": False, "waited_s": 0, "load": 2.0})

    def test_a_limit_with_little_room_is_named_before_it_is_lost(self):
        self.assertEqual(GATE["room"](), 0.2)
        for value, holds, tight in ((400, True, False), (401, True, True), (500, True, True), (501, False, False)):
            row = GATE["judge"]({"open": [value]}, LIMITS, (), 0.2)["open"]
            self.assertEqual((row["holds"], row["tight"]), (holds, tight), value)

    def test_the_parts_of_a_start_are_read_from_home_s_own_log(self):
        log = ("[gateway] other words\n[speed] Home was ready after 900 ms: wallet-provider 300, messages between people 200\n"
               "[speed] The app Runtime was ready after 50 ms: own files 7\n")
        starts = GATE["home_start"](log)
        self.assertEqual(starts["Home"]["ms"], 900)
        rounds = [{"starts": starts}, {"starts": {"Home": {"parts": [{"name": "wallet-provider", "ms": 100}]}}}, {}]
        self.assertEqual(GATE["parts"](rounds, "starts", "Home", "parts"),
                         [("wallet-provider", 200), ("messages between people", 200)])
        lines = GATE["where_it_goes"](rounds)
        self.assertIn("where Home's start spends its time, in ms: wallet-provider 200, messages between people 200", lines)
        self.assertIn("where an opening spends its time, in ms: not said", lines)
        # One slow start among five is told, with what was Home's own part and what was only a taken port.
        slow = {"starts": starts, "ready_ms": 29000.4, "port_wait_ms": 12.3}
        self.assertEqual([line for line in GATE["where_it_goes"]([*rounds, slow]) if line.startswith("round ")],
                         ["round 4: Home answers after 29000 ms, its own start took 900 of them; before the command "
                          "12 ms went by until its port was free"])

    def test_waiting_for_the_port_is_not_the_time_of_a_start(self):
        clock, asked = [0], []

        def until(sign, seconds):
            while not sign():
                clock[0] += 7
        home = SimpleNamespace(until=until, start=lambda: clock.__setitem__(0, clock[0] + 3))
        v3home = SimpleNamespace(PERSON_PORT=8090, LIMIT=600,
                                 port_is_free=lambda port: asked.append(port) or len(asked) == 3)
        with mock.patch.dict(GATE["timed_start"].__globals__, time=SimpleNamespace(monotonic=lambda: clock[0])):
            self.assertEqual(GATE["timed_start"](v3home, home), {"port_wait_ms": 14000, "ready_ms": 3000})
        self.assertEqual(asked, [8090] * 3)

    def test_readings_must_agree_at_every_limit(self):
        own = {key: {"value": n / (1 if key == "open" else MIB)} for key, n in LIMITS.items()}
        row = {"open_ms": 500, "helper_pid": 4, "idle": {"total": LIMITS["idle"]},
               "idle_after_first_app": {"programs": [
                   {"program": GATE["HELPER"], "pid": 4, "bytes": LIMITS["helper"]}]},
               "own_reading": own}
        packages = {"documents": LIMITS["package"]}
        self.assertEqual(GATE["disagreement"](row, packages), [])
        for limit, entry in own.items():
            with self.subTest(limit):
                entry["value"] += 0.01
                self.assertEqual([item.split(":")[0] for item in GATE["disagreement"](row, packages)], [limit])
                entry["value"] -= 0.01
        own["package"] = {"value": 2, "state": "lost"}  # rounded for display
        self.assertTrue(GATE["disagreement"](row, packages))

    def test_home_s_own_reading_is_compared_with_the_gate_s(self):
        row = {"open_ms": 300, "helper_pid": 77,
               "own_reading": {"open": {"value": 280}, "helper": {"value": 3.2},
                               "idle": {"value": 110}, "package": {"value": 1.25}},
               "idle": {"total": 116 * MIB},  # Home names what it needs at rest, not what it holds for an app
               "idle_after_first_app": {"total": 190 * MIB,
                                        "programs": [{"program": GATE["HELPER"], "pid": 77, "bytes": 3 * MIB}]}}
        packages = {"documents": int(1.25 * MIB)}
        self.assertEqual(GATE["disagreement"](row, packages), [])
        self.assertEqual(GATE["disagreement"]({**row, "own_reading": None}, packages), ["own_reading: missing"])
        for name, value in (("open", 900), ("helper", None), ("idle", 20), ("package", 1.9)):
            other = {**row, "own_reading": {**row["own_reading"], name: {"value": value}}}
            self.assertEqual([wrong.split(":")[0] for wrong in GATE["disagreement"](other, packages)], [name])

    @unittest.skipUnless(sys.platform == "darwin", "a Mac has no way to hold a program to a share of its processors")
    def test_a_mac_is_never_called_a_home_server(self):
        with self.assertRaises(SystemExit) as end:
            GATE["small_machine"]()
        self.assertIn("needs Linux", str(end.exception))

    def test_memory_that_moved_to_the_disk_counts(self):
        pages = "00-ff ---p 00 00:00 0 [rollup]\nRss: 900 kB\nPss: 100 kB\nPss_Anon: 90 kB\nSwap: 80 kB\nSwapPss: 40 kB\n"
        hidden = "Name:\tx\nVmRSS:\t 300 kB\nVmSwap:\t 50 kB\n"
        with tempfile.TemporaryDirectory() as folder:
            for pid, file, text in ((1, "smaps_rollup", pages), (2, "status", hidden)):
                (Path(folder) / str(pid)).mkdir()
                (Path(folder) / str(pid) / file).write_text(text)
            place = lambda name: Path(name.replace("/proc", folder, 1))  # noqa: E731
            with mock.patch.dict(GATE["memory"].__globals__, sys=SimpleNamespace(platform="linux"), Path=place):
                self.assertEqual(GATE["memory"](1), 140 * 1024)
                with self.assertRaises(OSError):
                    GATE["memory"](3)
            (Path(folder) / "2/smaps_rollup").write_text(pages)
            (Path(folder) / "2/smaps_rollup").chmod(0)
            if os.getuid():
                with mock.patch.dict(GATE["memory"].__globals__, sys=SimpleNamespace(platform="linux"), Path=place):
                    self.assertEqual(GATE["memory"](2), 350 * 1024)

    def test_only_a_small_real_arm_computer_is_a_home_server(self):
        def kind(model="Example Board 2", compatible="vendor,board", machine="aarch64", cores=4, kib=2_000_000, inside=()):
            with tempfile.TemporaryDirectory() as folder:
                tree = Path(folder) / "device-tree"
                tree.mkdir()
                if model is not None:
                    (tree / "model").write_bytes(model.encode() + b"\0")
                    (tree / "compatible").write_bytes(compatible.encode() + b"\0")
                for name in inside:
                    (tree / name).mkdir()
                (Path(folder) / "meminfo").write_text(f"MemTotal: {kib} kB\nMemFree: 1 kB\n")
                facts = SimpleNamespace(system=lambda: "Linux", machine=lambda: machine)
                with mock.patch.dict(GATE["server"].__globals__, platform=facts, os=SimpleNamespace(cpu_count=lambda: cores)):
                    return GATE["server"](Path(folder))
        self.assertEqual(kind(), {"model": "Example Board 2", "cores": 4, "memory_mib": 1953, "home_server": True})
        for other in (dict(model=None), dict(compatible="linux,dummy-virt"), dict(inside=["hypervisor"]),
                      dict(machine="x86_64"), dict(cores=16), dict(kib=16_000_000)):
            self.assertFalse(kind(**other)["home_server"], other)

    def test_the_own_app_s_opening_selects_the_worker_in_both_samples(self):
        workers = [{"name": GATE["HELPER"], "pid": pid, "bytes": size * MIB}
                   for pid, size in [(33, 17), (44, 9), (55, 14)]]
        report = {"rows": [{"limit": "helper", "value": 17}, {"limit": "cold", "value": 411}],
                  "openings": [{"app": "home-desk", "id": "desk", "worker_pid": 33},
                               {"app": GATE["OWN_APP"], "id": "doc", "worker_pid": 44,
                                "compiled": True, "painted": True, "shown_ms": 411},
                               {"app": GATE["OWN_APP"], "id": "other", "worker_pid": 55}], "programs": workers}
        pid, own = GATE["own_app_reading"](report, "doc")
        self.assertEqual((pid, own["helper"]["value"], own["open"]["value"]), (44, 9, 411))
        self.assertIsNone(GATE["own_app_reading"](report, "desk")[0])
        self.assertIsNone(GATE["own_app_reading"](report, "absent")[0])
        workers.pop(1)
        self.assertIsNone(GATE["own_app_reading"](report, "doc")[0])

    def test_only_the_painted_cold_opening_of_the_own_app_supplies_the_time(self):
        doc = {"app": GATE["OWN_APP"], "id": "chosen", "worker_pid": 44,
               "compiled": True, "painted": True, "shown_ms": 121}
        report = {"rows": [{"limit": "cold", "value": 700, "state": "lost"}],
                  "openings": [dict(doc, id="other", shown_ms=700), doc],
                  "programs": [{"name": GATE["HELPER"], "pid": 44, "bytes": MIB}]}
        read = GATE["own_app_reading"]
        self.assertEqual(read(report, "chosen")[1]["open"]["value"], 121)
        for change in (dict(painted=False), dict(compiled=False), dict(compiled=None), dict(shown_ms=None)):
            report["openings"][1] = dict(doc, **change)
            self.assertIsNone(read(report, "chosen")[1]["open"], change)

    def test_idle_samples_include_exactly_the_desktop_worker(self):
        idle = {"programs": [{"program": GATE["HELPER"], "pid": 33}]}
        report = {"idle_now": True, "desktop_pid": 33}
        self.assertTrue(GATE["idle_matches"](report, [idle, idle]))
        self.assertFalse(GATE["idle_matches"](dict(report, idle_now=False), [idle]))
        self.assertFalse(GATE["idle_matches"](dict(report, desktop_pid=22), [idle]))
        self.assertFalse(GATE["idle_matches"](report, [idle, {"programs": []}]))
        self.assertFalse(GATE["idle_matches"](report, [{"programs": idle["programs"] * 2}]))

    def test_desktop_actions_use_the_installed_journey(self):
        half = (GATE["ROOT"] / "scripts/perf-gate-home.mjs").read_text()
        self.assertIn('import { Person } from "./lib/journey.mjs"', half)
        self.assertIn('assert.equal(shell.parentFrame(), null', half)
        self.assertIn('await first.person.later()', half)
        self.assertEqual(half.count("await person.press("), 1)
        self.assertIn('await person.press(target)', half)
        self.assertIn('section.window[data-target="${target}"] .desk-screen', half)
        self.assertIn('scripts/lib/journey.mjs', GATE["PARTS"])

    def test_the_click_and_the_frame_are_read_on_one_clock(self):
        """Both are in the Desktop's page. A wall clock step between two pages cannot change the duration."""
        half = (GATE["ROOT"] / "scripts/perf-gate-home.mjs").read_text()
        self.assertNotIn("Date.now", half)
        self.assertNotIn("timeOrigin", half)
        before, after = half.split("await person.press(target);")
        page = before[before.index("await shell.evaluate(target => {"):before.index("}, target);")]
        self.assertIn('window.addEventListener("click"', page)
        self.assertIn('event.target.closest(`[data-id="app.${target}"]`)) pressed = event.timeStamp', page)
        self.assertIn("resolve(performance.now() - pressed)", page)
        self.assertIn("shell.evaluate(() => window.perfGate)", after)
        self.assertIn("return call.responseEnd - call.startTime", after)
        self.assertIn("visible_ms: visible, launch_answer_ms: answered", after)
        reads = [line.strip() for line in half.splitlines() if "performance.now()" in line]
        self.assertEqual(reads, ["const asked = performance.now();", "const pageMs = performance.now() - asked;",
                                      "const signing = performance.now();",
                                      "const pages = { first_page_ms: pageMs, desktop_ms: performance.now() - signing, ...files() };",
                                      "requestAnimationFrame(() => requestAnimationFrame(() => resolve(performance.now() - pressed)));"])

    def test_an_opening_ends_with_words_that_a_person_can_read(self):
        half = (GATE["ROOT"] / "scripts/perf-gate-home.mjs").read_text()
        self.assertIn("if (pressed !== undefined && frame?.checkVisibility({ opacityProperty: true, visibilityProperty: true }))", half)
        self.assertIn("""frame.querySelector('[data-frame-part="body"]')""", half)
        self.assertIn("if (body?.innerText.trim() && body.getClientRects().length)", half)
        self.assertNotIn("waitForTimeout", half)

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

    def round_receipts(self, data, *components):
        game = data / "capsules/gba-nonogram"
        game.mkdir(parents=True)
        (game / "capsule.json").write_text('{"role":"content","type":"data"}')
        (game / "nonogram.gba").write_bytes(b"game")
        external = {}
        for app in (*components, game):
            (app / ".elastos-cid").write_text("cid\n")
            (app / ".elastos-artifact-sha256").write_text("archive\n")
            external[app.name] = {"platforms": {"*": {"cid": "cid", "checksum": "sha256:archive"}}}
        (data / "components.json").write_text(json.dumps({"external": external}))

    def test_a_round_starts_the_browser_half_with_what_was_found(self):
        """A real round up to its result, with a stand-in for node that tells how it was started."""
        with tempfile.TemporaryDirectory() as folder, contextlib.ExitStack() as stack:
            node, told = Path(folder) / "node", Path(folder) / "told.json"
            node.write_text(f"#!{sys.executable}\n" + """import json, os, sys
with open(os.environ["TOLD"], "w") as told:
    json.dump([sys.argv, dict(os.environ)], told)
owner = json.loads(sys.stdin.readline())
if owner != {"name": "the owner"}: sys.exit(7)
print('{"step":"idle"}', flush=True)
sys.stdin.readline()
print('{"step":"desktop"}', flush=True)
sys.stdin.readline()
print('{"step":"opened","visible_ms":7,"pages":{},"steps":{},"launch_answer_ms":3}', flush=True)
""")
            node.chmod(0o700)
            data = Path(folder) / "data"
            (data / "bin").mkdir(parents=True)
            (data / "bin" / GATE["HELPER"]).write_bytes(b"worker")
            app = data / "capsules/documents"
            app.mkdir(parents=True)
            (app / "capsule.json").write_text('{"execution":"component"}')
            (app / "app.wasm").write_bytes(b"program")
            files = "".join(f"{f.name} {hashlib.sha256(f.read_bytes()).hexdigest()}\n" for f in sorted(app.iterdir()))
            self.round_receipts(data, app)
            stack.enter_context(mock.patch.object(sys, "path", [str(GATE["ROOT"] / "scripts/v3-acceptance"), *sys.path]))
            home = SimpleNamespace(data=data, origin="http://home", way="home", process=SimpleNamespace(pid=1), faults=[],
                                   start=lambda: None, stop=lambda: None, until=lambda *_: None, log=data / "no-log",
                                   command=lambda *_, **__: (0, '{"rows": []}', ""))
            order = []
            home.start = lambda: order.append("start")
            home.stop = lambda: home.faults.append(("NO RESULT", "private log"))
            samples = iter([["elastos"], ["provider"], ["elastos", "provider"], ["elastos", "provider"]])
            stand_ins = {"install": lambda *_: order.append("install") or home,
                         "wait_until_calm": lambda left: order.append(f"calm {left}") or {"calm": True},
                         "expected_idle_programs": lambda _: {"elastos", "provider"},
                         "wait_until_prepared": lambda _: order.append("prepared"),
                         "set_up": lambda made, _: order.append("own app") or {"name": "the owner"},
                         "home_memory": lambda *_: {"total": 9, "programs": [{"program": p} for p in next(samples)]},
                         "app_runtime": lambda _: 1, "time": SimpleNamespace(sleep=lambda _: None, monotonic=lambda: 0.0)}
            ways = {"V3_REAL_HOME": "/person", "HOME": "/test", "DISPLAY": ":0", "WAYLAND_DISPLAY": "w", "TOLD": str(told)}
            stack.enter_context(mock.patch.dict(os.environ, ways))
            stack.enter_context(mock.patch.dict(GATE["home_round"].__globals__, stand_ins))
            GATE["find_browser"](SimpleNamespace(node_program=lambda: str(node), browser_module=lambda _: "/found/index.js"))
            processes = []
            start = subprocess.Popen

            def launch(*args, **kwargs):
                processes.append(start(*args, **kwargs))
                return processes[-1]

            with mock.patch.object(subprocess, "Popen", launch):
                _, row = GATE["home_round"](SimpleNamespace(LIMIT=1), Path(folder) / "round", ["documents"], ["held", "to"], 60)
            with self.subTest("all idle samples"):
                self.assertEqual(row["not_running"], ["elastos", "provider"])
            with self.subTest("stop result without private log"):
                self.assertEqual(row["faults"], ["NO RESULT"])
            with self.subTest("installed bytes"):
                self.assertEqual(row["worker_sha256"], hashlib.sha256(b"worker").hexdigest())
                self.assertEqual(row["component_sha256"], {"documents": hashlib.sha256(files.encode()).hexdigest()})
                self.assertEqual(set(row["content_sha256"]), {"gba-nonogram"})
            browser, = processes
            self.assertTrue(browser.stdin.closed and browser.stdout.closed)
            self.assertEqual((row["open_ms"], row["launch_answer_ms"], row["calm"]), (7, 3, {"calm": True}))
            # Its apps may have to be compiled first, and that is work of this machine too.
            # The owner has the gate's own app before anything is read, and Home has prepared its apps each time.
            self.assertEqual((order, home.within),
                             (["install", "calm 60", "start", "own app", "prepared", "prepared"], ["held", "to"]))
            started, given = json.loads(told.read_text())
            self.assertEqual(started, [str(node), str(GATE["ROOT"] / "scripts/perf-gate-home.mjs"), "http://home", GATE["OWN_APP"]])
            self.assertEqual((given["ELASTOS_PLAYWRIGHT_MODULE"], given["HOME"]), ("/found/index.js", "/person"))
            self.assertFalse({"DISPLAY", "WAYLAND_DISPLAY"} & set(given))

    def test_a_gate_that_is_ended_ends_its_home_first(self):
        """Home has a session of its own, so nobody else ends it. A second word, while Home stops, changes nothing."""
        for first in (signal.SIGTERM, signal.SIGHUP):
            before = {number: signal.getsignal(number) for number in (signal.SIGTERM, signal.SIGHUP)}
            order = []

            def stop():
                os.kill(os.getpid(), signal.SIGTERM)
                order.append("stopped")
            with tempfile.TemporaryDirectory() as folder, contextlib.ExitStack() as stack:
                data = Path(folder) / "data"
                (data / "bin").mkdir(parents=True)
                self.round_receipts(data)
                stack.enter_context(mock.patch.object(sys, "path", [str(GATE["ROOT"] / "scripts/v3-acceptance"), *sys.path]))
                home = SimpleNamespace(data=data, origin="http://home", until=lambda *_: None,
                                       start=lambda: os.kill(os.getpid(), first), stop=stop)
                stack.enter_context(mock.patch.dict(GATE["home_round"].__globals__, install=lambda *_: home,
                                                    wait_until_calm=lambda _: {"calm": True}))
                try:
                    GATE["stop_with_home"]()
                    with self.assertRaises(SystemExit):
                        GATE["home_round"](SimpleNamespace(LIMIT=1), Path(folder) / "round", [])
                finally:
                    for number, handler in before.items():
                        signal.signal(number, handler)
            self.assertEqual(order, ["stopped"])

    def test_a_gate_that_shall_outlive_its_terminal_does(self):
        before = {number: signal.getsignal(number) for number in (signal.SIGTERM, signal.SIGHUP)}
        try:
            signal.signal(signal.SIGHUP, signal.SIG_IGN)
            GATE["stop_with_home"]()
            self.assertEqual(signal.getsignal(signal.SIGHUP), signal.SIG_IGN)
        finally:
            for number, handler in before.items():
                signal.signal(number, handler)

    def test_every_round_must_meet_each_limit_including_open_time(self):
        rows = GATE["judge"]({"idle": [1, 251 * MIB], "open": [400, 450, 501]}, LIMITS)
        self.assertFalse(rows["idle"]["holds"])
        self.assertFalse(rows["open"]["holds"])
        self.assertEqual(rows["open"]["counted"], 501)
        not_first_open = GATE["judge"]({"open": [200, 210]}, LIMITS, not_first_open=["round 1"])
        self.assertFalse(not_first_open["open"]["holds"])

    def test_compiled_during_open_distinguishes_cold_and_prepared(self):
        self.assertIs(GATE["compiled_during_open"]([{"name": "runtime-compiled", "ms": 12.0}]), True)
        self.assertIs(GATE["compiled_during_open"]([{"name": "runtime-prepared", "ms": 0.1}]), False)
        self.assertIs(GATE["compiled_during_open"]([{"name": "runtime-compiled", "ms": 12.0}, {"name": "runtime-prepared", "ms": 0.1}]), False)
        self.assertIs(GATE["compiled_during_open"]([{"name": "runtime-running", "ms": 2.0}]), None)

    def test_a_compile_flag_needs_a_measured_duration(self):
        for ms in (None, True, -1, "1", float("nan"), float("inf")):
            with self.subTest(ms=ms):
                self.assertIsNone(GATE["compiled_during_open"]([{"name": "runtime-compiled", "ms": ms}]))
        self.assertIs(GATE["compiled_during_open"]([{"name": "runtime-compiled", "ms": 0}]), True)
        self.assertEqual(self.told(steps=[]), (1, False, 5))

    def test_target_machine_separates_simulated_and_reference_home_server(self):
        self.assertEqual(GATE["target_machine"]("", "Darwin", "arm64"), "Darwin-arm64")
        self.assertEqual(GATE["target_machine"]("1", "Linux", "aarch64"), "Linux-aarch64-home-server-simulated")
        self.assertEqual(GATE["target_machine"]("reference", "Linux", "aarch64", True), "Linux-aarch64-home-server")
        self.assertEqual(GATE["target_machine"]("", "Linux", "aarch64", True), "Linux-aarch64-home-server")
        self.assertEqual(GATE["target_machine"]("1", "Linux", "aarch64", True), "Linux-aarch64-home-server-simulated")
        with self.assertRaises(SystemExit):
            GATE["target_machine"]("reference", "Linux", "x86_64")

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
            root = Path(folder)
            (root / "bin").mkdir()
            for name in (*helpers, "kubo", "browser-engine-adapter"):
                (root / "bin" / name).touch()
            expected_base = (helpers - GATE["PAID_CONTENT"]) | {"elastos"}
            self.assertEqual(GATE["expected_idle_programs"](root, "Linux", "x86_64"), expected_base)
            (root / "config").mkdir()
            (root / "config/browser-engine-adapter.json").write_text('{"adapters": [{"id": "vm"}]}')
            self.assertEqual(GATE["expected_idle_programs"](root, "Linux", "x86_64"), expected_base)
            self.assertEqual(GATE["expected_idle_programs"](root, "Darwin", "arm64"),
                             expected_base | {"browser-engine-adapter"})
            self.assertEqual(GATE["expected_idle_programs"](root, "Linux", "aarch64"),
                             expected_base | {"browser-engine-adapter"})
            (root / "ipfs-peering.json").write_text("[]")
            self.assertEqual(GATE["expected_idle_programs"](root, "Linux", "x86_64"), expected_base)
            (root / "ipfs-peering.json").write_text('[{"id": "12D3KooWPeer", "addrs": []}]')
            self.assertEqual(GATE["expected_idle_programs"](root, "Linux", "x86_64"),
                             expected_base | {"kubo"})
            (root / "ipfs-peering.json").unlink()
            (root / "operator-control.json").write_text(
                '{"schema": "elastos.operator-control/v1", "peers": [{"did": "did:key:z1"}]}'
            )
            self.assertEqual(GATE["expected_idle_programs"](root, "Linux", "x86_64"), expected_base)
            (root / "operator-control.json").write_text(
                '{"schema": "elastos.operator-control/v1", "peers": [{"did": "did:key:z1", "ipfs_peer": {"id": "12D3KooWPeer", "addrs": []}}]}'
            )
            self.assertEqual(GATE["expected_idle_programs"](root, "Linux", "x86_64"),
                             expected_base | {"kubo"})

    def test_only_the_shipped_build_and_a_person_s_start_are_measured(self):
        ways = {"V3_BUILT": "1", "V3_BUILD": "shipped", "V3_START": "home"}
        for name, other in (("V3_BUILT", "0"), ("V3_BUILD", "quick"), ("V3_START", "gateway")):
            done = subprocess.run([sys.executable, str(GATE["ROOT"] / GATE["GATE"]), "/nowhere"], capture_output=True,
                                  text=True, env={**os.environ, **ways, name: other})
            self.assertEqual(done.returncode, 1)
            self.assertIn("only a shipped build that is started as a person starts Home counts", done.stderr)

    def test_a_standard_home_has_every_page_and_component_app(self):
        pages, components = GATE["standard_parts"]()
        self.assertLessEqual({"home", "creator", "gba-nonogram"}, set(pages))
        self.assertLessEqual({"gba-emulator", "media-viewer"}, set(components))
        self.assertNotIn("gba-ucity", pages + components)
        # A sealed app that has its old page beside it in the source ships as the sealed app, and that is what is weighed.
        self.assertLessEqual({"documents", "home-cli", "people", "system", "inbox", "library", "wallet", "chat-room"},
                             set(components))
        self.assertFalse(set(pages) & set(components))
        universal = subprocess.check_output(["bash", "-c", "source scripts/publish-release.sh; universal_component_apps"],
                                            cwd=GATE["ROOT"], text=True).split()
        profile = json.loads((GATE["ROOT"] / "components.json").read_text())["profiles"]["home"]["components"]
        self.assertEqual(set(components), {"home-cli"} | (set(universal) & set(profile)))
        old, _ = GATE["standard_parts"](old_pages=True)
        self.assertLessEqual({"wallet", *pages}, set(old))
        # An app whose page left the source has no old page to count.
        self.assertFalse({"library", "assistant", "chat-room"} & set(old))
        sources = GATE["app_sources"](components)
        for name in components:
            self.assertEqual(json.loads((sources[name] / "capsule.json").read_text())["execution"], "component", name)
        with self.assertRaises(RuntimeError):
            GATE["app_sources"](["no-such-app"])
        self.assertFalse(any(name.endswith("-provider") for name in pages + components))

    def test_packed_chat_and_inbox_are_installed_and_weighed_by_app_name(self):
        with tempfile.TemporaryDirectory() as folder:
            kit = Path(folder)
            (kit / GATE["KIT"]).touch()
            apps = {"chat-room": "chat-room/app", "inbox": "inbox/sealed"}
            card = '{"execution": "component", "entrypoint": "app.wasm"}'
            for path in apps.values():
                source = kit / "capsules" / path
                source.mkdir(parents=True)
                (source / "capsule.json").write_text(card)
                (source / "app.wasm").write_bytes(b"wasm")
            (kit / "capsules/chat-room/app/guest").mkdir()
            (kit / "capsules/chat-room/app/guest/index.html").write_bytes(b"guest")
            rows = {name: {"install_path": f"capsules/{name}"} for name in apps}
            (kit / "components.json").write_text(json.dumps({"external": rows}))
            (kit / "home").mkdir()
            (kit / "home/components.json").write_text('{"external": {}}')
            home = SimpleNamespace(data=kit / "home", install=lambda edit: edit(home) or home)
            with mock.patch.dict(os.environ, V3_BIN=folder), mock.patch.dict(
                    GATE["install"].__globals__, ROOT=kit,
                    app_sources=lambda names: {name: kit / "capsules" / path for name, path in names.items()}), mock.patch.object(subprocess, "run") as run:
                run.return_value.stdout = "cid x"
                GATE["install"](SimpleNamespace(Home=lambda _: home), folder, apps)
            self.assertEqual(GATE["packages"](home.data), {"chat-room": len(card) + 9, "inbox": len(card) + 4})

    def test_the_gate_weighs_an_app_as_a_release_packs_it(self):
        """Source files stay in the tree. A person gets the packed files, and those are what the limit counts."""
        with tempfile.TemporaryDirectory() as folder:
            root, programs, home = (Path(folder) / name for name in ("source", "programs", "home"))
            programs.mkdir()
            (programs / "documents").write_bytes(b"p")
            source, app = root / "capsules/documents", home / "capsules/documents"
            for place in (source, app):
                (place / "icons").mkdir(parents=True)
                (place / "src").mkdir()
                (place / "capsule.json").write_text(
                    '{"execution": "component", "entrypoint": "app.wasm", "icon": "icons"}')
                for size in (32, 64, 128, 256):
                    (place / f"icons/icon-{size}.png").write_bytes(b"i" * 10)
                (place / "src/lib.rs").write_bytes(b"s" * 5000)
                (place / "README.md").write_bytes(b"r" * 4000)
            (source / "app.wasm").write_bytes(b"w" * 100)
            (app / "app.wasm").write_bytes(b"old")

            (root / "components.json").write_text('{"external": {"documents": {"install_path": "here"}, "other": {}}}')
            (home / "components.json").write_text('{"external": {"home": {}}}')

            def installed(edit):
                shutil.copytree(source, app, dirs_exist_ok=True)
                edit(made)
                return made
            made = SimpleNamespace(data=home, env={}, install=installed)
            done = SimpleNamespace(returncode=0, stdout="cid x")
            with mock.patch.dict(os.environ, V3_BIN=str(programs)), mock.patch.dict(
                    GATE["install"].__globals__, ROOT=root, app_sources=lambda names: {name: root / "capsules" / name for name in names},
                    subprocess=SimpleNamespace(run=lambda *_, **__: done)):
                GATE["install"](SimpleNamespace(Home=lambda _: made), folder, ["documents"])
            packed = sum(path.stat().st_size for path in (
                app / "capsule.json", app / "app.wasm", *(app / "icons").iterdir()))
            self.assertEqual(GATE["packages"](home), {"documents": packed})
            self.assertFalse((app / "src/lib.rs").exists())
            self.assertFalse((app / "README.md").exists())
            # Home shows and prepares the apps that its list names, and no others.
            self.assertEqual(json.loads((home / "components.json").read_text()),
                             {"external": {"home": {}, "documents": {"install_path": "here"}}})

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
                # Source files that release packaging excludes must not be weighed.
                (root / "capsules" / name / "Cargo.toml").write_bytes(b"s" * 5000)
                (root / "capsules" / name / "src").mkdir()
                (root / "capsules" / name / "src/lib.rs").write_bytes(b"r" * 5000)

            for place in (root, home):
                (place / "components.json").write_text('{"external": {"home-cli": {}, "documents": {}}}')

            def installed(edit):
                edit(made)
                return made
            made = SimpleNamespace(data=home, env={}, install=installed)
            done = SimpleNamespace(returncode=0, stdout="cid x")
            with mock.patch.dict(os.environ, V3_BIN=str(programs)), mock.patch.dict(
                    GATE["install"].__globals__, ROOT=root, app_sources=lambda names: {name: root / "capsules" / name for name in names},
                    subprocess=SimpleNamespace(run=lambda *_, **__: done)):
                GATE["install"](SimpleNamespace(Home=lambda _: made), folder, ["home-cli", "documents"])
                card = (home / "capsules/home-cli/capsule.json").stat().st_size
                # The program counts in Terminal's size; another app gets none, whatever else was built.
                self.assertEqual(GATE["packages"](home), {"home-cli": card + 1100, "documents": card + 100})
                (programs / "home-cli").unlink()
                with self.assertRaises(FileNotFoundError):
                    GATE["install"](SimpleNamespace(Home=lambda _: made), folder, ["home-cli", "documents"])

    def test_the_opening_uses_sharing_even_when_home_has_no_separate_sharing_app(self):
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            source = GATE["ROOT"] / "capsules/services"
            card = json.loads((source / "capsule.json").read_text())

            def compile_app(command, env, **options):
                self.assertEqual(Path(command[-1]), source)
                target = Path(env["COMPONENT_CAPSULE_OUT_DIR"])
                target.mkdir(exist_ok=True)
                (target / card["entrypoint"]).write_bytes(b"program")

            with mock.patch.object(subprocess, "run", compile_app):
                GATE["build_fixture"](work / "opening-app", {})
            for kit in (False, True):
                root = work if kit else GATE["ROOT"]
                if kit:
                    (work / GATE["KIT"]).write_text("{}")
                away = work / "server/round" if kit else work / "round"
                home = SimpleNamespace(data=away / "data", enrol=lambda _: None, install_app=mock.Mock(side_effect=StopIteration))
                with mock.patch.dict(GATE["set_up"].__globals__, ROOT=root), self.assertRaises(StopIteration):
                    GATE["set_up"](home, away)
                app, name = home.install_app.call_args.args
                self.assertEqual(name, GATE["OWN_APP"])
                self.assertEqual(json.loads((app / "capsule.json").read_text())["entrypoint"], card["entrypoint"])
                self.assertTrue((app / card["entrypoint"]).read_bytes().startswith(b"program"))
                self.assertTrue((app / "icons/icon-32.png").is_file())
                self.assertFalse((app / "src").exists())

    def test_the_own_app_is_sharing_under_another_name_with_other_bytes(self):
        """Home finds a prepared program by its bytes. One note more, which nothing runs, and none fits."""
        with tempfile.TemporaryDirectory() as folder:
            sharing, away = Path(folder) / "services", Path(folder) / "round"
            (sharing / "icons").mkdir(parents=True)
            away.mkdir()
            card = {"name": "services", "version": "1.0.0", "role": "app", "entrypoint": "app.wasm", "interfaces": [1]}
            (sharing / "capsule.json").write_text(json.dumps(card))
            (sharing / "icons/icon.png").write_bytes(b"picture")
            (sharing / "app.wasm").write_bytes(b"program")
            app = GATE["own_app"](sharing, away)
            made = json.loads((app / "capsule.json").read_text())
            self.assertEqual((app.name, made.pop("name")), (GATE["OWN_APP"], GATE["OWN_APP"]))
            self.assertEqual((made["version"], made["role"], made["entrypoint"], "interfaces" in made),
                             ("1.0.0", "app", "app.wasm", False))
            note = bytes([len(GATE["OWN_APP"])]) + GATE["OWN_APP"].encode()
            self.assertEqual((app / "app.wasm").read_bytes(), b"program" + bytes([0, len(note)]) + note)
            self.assertEqual((app / "icons/icon.png").read_bytes(), b"picture")
            self.assertEqual((sharing / "app.wasm").read_bytes(), b"program")  # what Home has stays as it is

    def test_a_home_that_refuses_the_own_app_ends_the_round(self):
        added = []
        home = SimpleNamespace(data=Path("/home"), enrol=lambda name: None, install_app=lambda *_: (False, "bundle_unsigned"),
                               add_app=lambda *_: added.append(1))
        with mock.patch.dict(GATE["set_up"].__globals__, own_app=lambda *_: Path("/app")):
            with self.assertRaisesRegex(RuntimeError, "bundle_unsigned"):
                GATE["set_up"](home, Path("/round"))
        self.assertEqual(added, [])

    def test_home_has_prepared_its_apps_when_no_program_comes_or_ends(self):
        def waited(*seen):
            """Seconds until the wait ended. A sleep moves the clock, and each look sees the next programs."""
            clock, looks = [0.0], iter(seen)
            last = [seen[-1]]
            def look(_):
                last[0] = next(looks, last[0])
                return dict.fromkeys(last[0])
            time = SimpleNamespace(monotonic=lambda: clock[0], sleep=lambda s: clock.__setitem__(0, clock[0] + s))
            with mock.patch.dict(GATE["wait_until_prepared"].__globals__, family=look, time=time):
                GATE["wait_until_prepared"](SimpleNamespace(process=SimpleNamespace(pid=1)))
            return clock[0]
        self.assertAlmostEqual(waited([1, 2]), GATE["SETTLE_SECONDS"], delta=0.3)
        # Two apps are prepared one after the other, the second 4 seconds later.
        busy = [[1, 2, 3]] * 5 + [[1, 2]] * 20 + [[1, 2, 4]] * 5
        self.assertAlmostEqual(waited(*busy, [1, 2]), 6 + GATE["SETTLE_SECONDS"], delta=0.3)
        with self.assertRaises(RuntimeError):
            waited(*([1, n] for n in range(2000)))

    def test_the_processor_has_a_name(self):
        self.assertGreater(len(GATE["processor"]()), 4)

    def test_nonogram_comes_from_the_release_or_a_clean_source_copy(self):
        import combine
        import v3home
        with tempfile.TemporaryDirectory() as folder:
            root, game = Path(folder), "gba-nonogram"
            source = root / "capsules" / game
            source.mkdir(parents=True)
            (source / "nonogram.gba").write_bytes(b"release")
            archive = root / "artifacts/gba-nonogram.tar.gz"
            archive.parent.mkdir()
            with tarfile.open(archive, "w:gz") as package:
                package.add(source, game)
            (source / "nonogram.gba").write_bytes(b"checkout")
            (source / ".DS_Store").touch()
            (source / "checkout-only").touch()
            info = {"release_path": archive.name, "extract_path": game, "size": archive.stat().st_size,
                    "checksum": "sha256:" + GATE["sha256_of"](archive)}
            external = {game: {"install_path": "capsules/" + game, "platforms": {"*": info}}}
            (root / "components.json").write_text(json.dumps({"external": external}))
            binary = root / "elastos"
            binary.write_bytes(b"runtime")
            programs = {"primary": (binary, "sha256:" + GATE["sha256_of"](binary))}
            release = (programs, "linux-arm64", external, [game], None)
            with mock.patch.dict(GATE["install"].__globals__, ROOT=root), \
                    mock.patch.multiple(v3home, ROOT=root, PAGES=(game,), PERSON=False, let_macos_check=mock.Mock()), \
                    mock.patch.object(v3home.Home, "sign_release"), \
                    mock.patch.object(combine, "release_files", return_value={"Linux-aarch64": release}):
                for case in ("source", "direct", "kit"):
                    work = root / case
                    apps = None if case == "source" else work / "release-apps"
                    with self.subTest(case), mock.patch.dict(os.environ, V3_BIN=str(work / "bin" if apps else root)):
                        if apps:
                            GATE["stage_release"](root, "HEAD", "Linux-aarch64", [], apps, work / "bin", pack=case == "kit")
                        home = GATE["install"](v3home, work / "home", [], apps)
                        installed = home.data / "capsules" / game
                        self.assertEqual((installed / "nonogram.gba").read_bytes(), b"release" if apps else b"checkout")
                        self.assertEqual((installed / "checkout-only").exists(), apps is None)
                        self.assertFalse((installed / ".DS_Store").exists())

    def test_game_files_match_the_release_and_the_install_receipts_are_checked_separately(self):
        import combine
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            apps = ("documents", "media-viewer", "gba-emulator")
            game = "gba-nonogram"
            external, packed = {}, {}
            for name in (*apps, game):
                path = data / "capsules" / name
                path.mkdir(parents=True)
                if name == game:
                    for file in ("capsule.json", "LICENSE", "ATTRIBUTION.md", "nonogram.gba"):
                        shutil.copyfile(GATE["ROOT"] / "capsules" / name / file, path / file)
                else:
                    (path / "capsule.json").write_text('{"execution":"component"}')
                packed[name] = [(file.name, file.read_bytes(), 0o644) for file in path.iterdir()]
                (path / ".elastos-cid").write_text("cid\n")
                (path / ".elastos-artifact-sha256").write_text("archive\n")
                external[name] = {"install_path": "capsules/" + name,
                                  "platforms": {"*": {"cid": "cid", "checksum": "sha256:archive"}}}
            release = ({"primary": (None, "runtime")}, "linux-arm64", external, list(external), None)
            hashes = GATE["component_hashes"]
            row = dict(worker_sha256="worker", component_sha256=hashes(data, apps, external),
                       content_sha256=hashes(data, [game], external))
            receipt = dict(packages=apps, runtime="primary", runtime_sha256="runtime", rounds=[row])
            with mock.patch.object(combine, "release_asset", return_value=(None, {"checksum": "sha256:worker"})), \
                    mock.patch.object(combine, "component_files", side_effect=lambda _, release, name: packed[name]):
                self.assertTrue(combine.matches_install(receipt, data, release))
                with mock.patch.dict(row, content_sha256={}):
                    self.assertFalse(combine.matches_install(receipt, data, release))
                (path / "LICENSE").write_bytes(b"different")
                row["content_sha256"] = hashes(data, [game], external)
                self.assertFalse(combine.matches_install(receipt, data, release))
            (path / ".elastos-cid").write_text("changed\n")
            with self.assertRaisesRegex(RuntimeError, "setup receipt"):
                hashes(data, [game], external)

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
            self.assertEqual(GATE["packages"](data, ["notes", "missing"]), {"notes": size, "missing": 0})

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

    def test_rss_and_worker_measurement_record_pid_and_use_rss_for_helper(self):
        self.assertGreater(GATE["rss"](os.getpid()), 0)
        called = []
        with mock.patch.dict(GATE["home_memory"].__globals__,
                             family=lambda _: {10: Path("/bin/elastos"), 20: Path("/bin/" + GATE["HELPER"])},
                             memory=lambda pid: called.append(("memory", pid)) or 100,
                             rss=lambda pid: called.append(("rss", pid)) or 200):
            reading = GATE["home_memory"](10)
        self.assertEqual(called, [("memory", 10), ("rss", 20)])
        self.assertEqual(reading["programs"], [
            {"program": GATE["HELPER"], "pid": 20, "bytes": 200},
            {"program": "elastos", "pid": 10, "bytes": 100},
        ])


if __name__ == "__main__":
    unittest.main()
