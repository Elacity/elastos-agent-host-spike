#!/usr/bin/env python3
"""The one file for a home server: one command, one file back, nothing left behind, and no name in it."""
import contextlib
import getpass
import hashlib
import io
import json
import os
from pathlib import Path
import pty
from runpy import run_path
import shutil
import signal
import socket
import subprocess
import sys
import tarfile
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
CHECK = run_path(str(ROOT / "scripts/home-server-check.py"))
GATE = run_path(str(ROOT / "scripts/perf-gate.py"))


class HomeServerCheck(unittest.TestCase):
    def setUp(self):
        # The check starts nothing in a place that others may change, and on Linux the usual one for tests is.
        place = Path.home() / ".cache"
        place.mkdir(mode=0o700, exist_ok=True)
        folder = tempfile.TemporaryDirectory(dir=None if sys.platform == "darwin" else place)
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()

    def packed(self, body):
        """The file as it is given away, with a stand-in for what measures."""
        kit = self.root / "kit"
        (kit / "scripts").mkdir(parents=True)
        (kit / "scripts/home-server-check.py").write_text(body)
        (kit / "browser").mkdir()
        (kit / "browser/blob").write_bytes(os.urandom(300_000))
        CHECK["bundle"](kit, self.root / "check.run")
        return self.root / "check.run"

    def places(self, system="Linux aarch64", python=True, free=4_000_000):
        """A folder and a home of its own for the command. The words of uname and the free space are the server's."""
        tools, home, here = (self.root / name for name in ("tools", "home", "here"))
        for place in (tools, home, here):
            place.mkdir(mode=0o755, exist_ok=True)
            place.chmod(0o755)  # whatever this machine gives a new folder
        (tools / "uname").write_text('#!/bin/sh\ncase "$1" in -s) echo "%s";; -m) echo "%s";; *) echo "%s";; esac\n'
                                     % (*system.split(" "), system))
        (tools / "uname").chmod(0o755)
        (tools / "df").write_text(f"#!/bin/sh\necho Filesystem 1024-blocks Used Available\necho disk 9 9 {free}\n")
        (tools / "df").chmod(0o755)
        for name in ("mkdir", "awk", "mktemp", "rm", "tail", "tar", "gzip", "cat", "sh"):
            with contextlib.suppress(FileExistsError):
                (tools / name).symlink_to(shutil.which(name))
        (tools / "python3").unlink(missing_ok=True)
        if python:
            (tools / "python3").write_text(f'#!/bin/sh\nexec "{sys.executable}" "$@"\n')
            (tools / "python3").chmod(0o755)
        return home, here, {"PATH": str(tools), "HOME": str(home)}

    def command(self, file, **options):
        """What a person types."""
        home, here, settings = self.places(**options)
        done = subprocess.run(["/bin/sh", str(file)], cwd=here, capture_output=True, text=True, timeout=120, env=settings)
        self.assertEqual(list(home.iterdir()), [])
        return done, sorted(path.name for path in here.iterdir())

    def test_one_command_gives_one_file_and_leaves_nothing(self):
        file = self.packed("import sys\nfrom pathlib import Path\nblob = Path(__file__).parents[1] / 'browser/blob'\n"
                           "Path(sys.argv[2]).write_text(f'{sys.argv[1]} {blob.stat().st_size}')\n")
        done, files = self.command(file)
        self.assertEqual((done.returncode, files), (0, ["elastos-home-server-result.json"]), done.stderr)
        self.assertEqual((self.root / "here" / files[0]).read_text(), "run 300000")
        # A second try does not take the first result away.
        self.assertEqual(self.command(file)[1], ["elastos-home-server-result-2.json", "elastos-home-server-result.json"])

    def test_a_computer_that_cannot_be_measured_gives_a_file_that_says_why(self):
        whole = self.packed("raise SystemExit('nothing may start here')\n")
        cut = self.root / "cut.run"
        cut.write_bytes(whole.read_bytes()[:-1000])
        for file, options, words in ((whole, {"system": "Linux x86_64"}, "64-bit ARM"),
                                     (whole, {"system": "Darwin arm64"}, "64-bit ARM"),
                                     (whole, {"python": False}, "no Python 3.9"),
                                     (whole, {"free": 3_999_999}, "4 GB of free space"),
                                     (cut, {}, "did not arrive whole")):
            shutil.rmtree(self.root / "here", ignore_errors=True)
            done, files = self.command(file, **options)
            self.assertEqual((done.returncode, files), (1, ["elastos-home-server-result.json"]), done.stderr)
            told = json.loads((self.root / "here" / files[0]).read_text())
            self.assertEqual(told["result"], "NO RESULT")
            self.assertIn(words, told["why"])
            self.assertIn("send this file back", done.stdout)

    def ended(self, number):
        """The real command in a terminal, with a stand-in for the gate that has a Home running. In the middle the terminal
        goes away (SIGHUP) or Ctrl-C is pressed (SIGINT). What the file says, and how the gate found its folder at its end."""
        kit, mark = self.root / "kit", self.root / "mark"
        (kit / "scripts/v3-acceptance").mkdir(parents=True)
        shutil.copy(ROOT / "scripts/home-server-check.py", kit / "scripts")
        (kit / "scripts/v3-acceptance/v3home.py").write_text("PERSON_PORT = 8090\nport_is_free = lambda _: True\n")
        (kit / "list.json").write_text('{"commit": "c"}')
        (kit / "scripts/perf-gate.py").write_text(f"""import json, signal, sys, time
from pathlib import Path
KIT, sha256_of, server = "list.json", lambda _: "x", lambda: {{}}
if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit())
    try:
        print("round 1: a Home runs", flush=True)
        time.sleep(2 if {number == signal.SIGHUP} else 60)
        print("round 2: nobody may be there to read this", flush=True)
        Path(sys.argv[1], "perf.json").write_text(json.dumps({{"rounds": [1]}}))
    finally:  # Home needs a moment to stop, and its programs lie in this folder
        time.sleep(1)
        Path({str(mark)!r}).write_text("whole" if Path(__file__).is_file() and Path(sys.argv[1]).is_dir() else "gone")
""")
        CHECK["bundle"](kit, self.root / "check.run")
        home, here, settings = self.places()
        (home / ".cache").mkdir()
        (home / ".cache").chmod(0o775)  # as a new folder is on Ubuntu; it does not hinder the check
        person, terminal = pty.openpty()
        command = subprocess.Popen(["/bin/sh", str(self.root / "check.run")], cwd=here, env=settings, stdin=terminal,
                                   stdout=terminal, stderr=terminal, start_new_session=True)
        os.close(terminal)
        try:
            seen = b""
            while b"round 1" not in seen:
                seen += os.read(person, 9999)
            if number == signal.SIGHUP:
                os.close(person)
            os.killpg(command.pid, number)  # as the terminal and the shell do: to every program of the command
            with contextlib.suppress(OSError):  # Linux says so that the last program has closed the terminal
                while number != signal.SIGHUP and os.read(person, 9999):
                    pass  # on a Mac no program ends before a terminal has read its words
            command.wait(60)
        finally:
            with contextlib.suppress(OSError):
                os.close(person)
            if command.poll() is None:
                command.kill()
                command.wait()
        for _ in range(100):  # a gate that was left alone ends too, and only then its folder goes away
            if mark.exists():
                break
            time.sleep(.1)
        files = [path.name for path in here.iterdir()]
        self.assertEqual(files, ["elastos-home-server-result.json"])
        self.assertEqual([path.name for path in home.iterdir()], [".cache"])
        return json.loads((here / files[0]).read_text()), mark.read_text()

    def test_the_check_goes_on_when_the_connection_breaks(self):
        self.assertEqual(self.ended(signal.SIGHUP), ({"rounds": [1], "kit": "x"}, "whole"))

    def test_ctrl_c_ends_home_first_and_then_takes_its_folder_away(self):
        told, folder = self.ended(signal.SIGINT)
        self.assertIn("stopped before its end", told["why"])
        self.assertEqual(folder, "whole")

    def test_the_words_for_somebody_else_hold_no_folder_and_no_name(self):
        host, person = socket.gethostname(), getpass.getuser()
        text = CHECK["without_names"](f"OSError: [Errno 28] No space left on device: '{Path.home()}/.cache/x/y' on {host}, "
                                      f"{person} asked\x1b[0m\n  at /srv/data")
        for name in (str(Path.home()), host, person, "/srv", "\x1b"):
            self.assertNotIn(name, text)
        self.assertIn("No space left on device", text)

    def run_here(self, measure):
        with mock.patch.dict(CHECK["run_here"].__globals__, measure=measure), contextlib.redirect_stdout(io.StringIO()):
            code = CHECK["run_here"](self.root / "result.json")
        return code, json.loads((self.root / "result.json").read_text())

    def test_the_file_is_written_whatever_happens(self):
        def broken(_):
            raise RuntimeError(f"Home stopped while starting: {Path.home()}/x")

        def stopped(_):
            raise KeyboardInterrupt
        for measure, words in ((broken, "Home stopped while starting"), (stopped, "stopped before its end")):
            code, told = self.run_here(measure)
            self.assertEqual((code, told["result"]), (1, "NO RESULT"))
            self.assertIn(words, told["why"])
            self.assertNotIn(str(Path.home()), told["why"])
            self.assertIn("home_server", told["server"])
        code, told = self.run_here(lambda told: {"rounds": [], "kit": "x"})
        self.assertEqual((code, told), (0, {"rounds": [], "kit": "x"}))

    def test_a_broken_measurement_is_not_a_pass(self):
        """The gate writes its receipt and then says NO RESULT. The command must not return 0."""
        (self.root / "scripts").mkdir()
        (self.root / "list.json").write_text('{"commit": "c", "runtime": "glibc"}')
        (self.root / "scripts/perf-gate.py").write_text(
            "import json, os, sys\nfrom pathlib import Path\n"
            "Path(sys.argv[1], 'perf.json').write_text(json.dumps({'rounds': [1], 'kit': 'from-gate', "
            "'runtime': os.getenv('V3_RUNTIME')}))\n"
            "print('NO RESULT')\n"
            "raise SystemExit(1)\n")
        v3home = SimpleNamespace(port_is_free=lambda _: True, PERSON_PORT=8090)
        with mock.patch.dict(CHECK["measure"].__globals__, ROOT=self.root, LIST="list.json",
                             open_to_others=lambda _: None), \
                mock.patch.dict(CHECK["run_here"].__globals__, measure=CHECK["measure"]), \
                mock.patch.dict(sys.modules, v3home=v3home), mock.patch.object(sys, "path", list(sys.path)), \
                mock.patch.dict(os.environ, {"HOME": str(self.root)}), contextlib.redirect_stdout(io.StringIO()):
            code = CHECK["run_here"](self.root / "result.json")
        told = json.loads((self.root / "result.json").read_text())
        self.assertEqual(code, 1)
        self.assertEqual(told["rounds"], [1])
        self.assertNotIn("_gate_code", told)
        self.assertEqual(told["runtime"], "glibc")

    def test_the_command_preserves_the_gate_exit_status(self):
        for status in (0, 1, 2):
            with self.subTest(status=status):
                code, told = self.run_here(lambda _: {"rounds": [1], "_gate_code": status})
                self.assertEqual((code, told), (status, {"rounds": [1]}))

    def test_a_home_that_runs_there_is_left_alone(self):
        (self.root / "list.json").write_text("{}")
        v3home = SimpleNamespace(port_is_free=lambda _: False, PERSON_PORT=8090)
        started = mock.Mock()
        with mock.patch.dict(CHECK["measure"].__globals__, ROOT=self.root, LIST="list.json", subprocess=started), \
                mock.patch.dict(sys.modules, v3home=v3home), mock.patch.object(sys, "path", list(sys.path)), \
                mock.patch.dict(os.environ):
            told = CHECK["measure"]({"result": "NO RESULT", "why": ""})
        self.assertIn("Home already runs on this computer", told["why"])
        self.assertFalse(started.mock_calls)

    def test_a_home_folder_that_others_may_change_is_named_before_anything_starts(self):
        open_to_others = CHECK["open_to_others"]
        inside = self.root / "homes/owner/.cache"
        inside.mkdir(parents=True, mode=0o755)
        for place in (self.root / "homes", inside.parent, inside):
            place.chmod(0o755)
        for place in (self.root / "homes", inside):
            for rights in (0o775, 0o757, 0o1777):
                place.chmod(rights)
                self.assertEqual(open_to_others(inside, self.root), place)
            place.chmod(0o755)
        self.assertIsNone(open_to_others(inside, self.root))
        with mock.patch.dict(open_to_others.__globals__, os=SimpleNamespace(getuid=lambda: os.getuid() + 1)):
            self.assertEqual(open_to_others(inside, self.root), self.root / "homes")  # another account's

        (self.root / "list.json").write_text("{}")
        (self.root / "homes").chmod(0o777)
        v3home, started = SimpleNamespace(port_is_free=lambda _: True, PERSON_PORT=8090), mock.Mock()
        inside_kit, printed = inside / "kit", io.StringIO()
        inside_kit.mkdir()
        (inside_kit / "list.json").write_text("{}")
        with mock.patch.dict(CHECK["measure"].__globals__, ROOT=inside_kit, LIST="list.json", subprocess=started,
                             open_to_others=lambda place: open_to_others(place, self.root)), \
                mock.patch.dict(sys.modules, v3home=v3home), mock.patch.object(sys, "path", list(sys.path)), \
                mock.patch.dict(os.environ), contextlib.redirect_stdout(printed):
            told = CHECK["measure"]({"result": "NO RESULT", "why": ""})
        self.assertFalse(started.mock_calls)
        self.assertIn("Other accounts of this computer may change a folder", told["why"])
        self.assertNotIn(str(self.root), told["why"])  # the file goes to somebody else
        self.assertIn(str(self.root / "homes"), printed.getvalue())  # the owner needs to know which

    def test_the_gate_takes_only_the_files_that_were_packed(self):
        (self.root / "program").write_bytes(b"one")
        listed = {"commit": "c" * 40, "tree": "t" * 40, "files": {"program": hashlib.sha256(b"one").hexdigest()}}
        (self.root / GATE["KIT"]).write_text(json.dumps(listed))
        with mock.patch.dict(GATE["made_from"].__globals__, ROOT=self.root):
            commit, tree, kit = GATE["made_from"](None)
            self.assertEqual((commit, tree), ("c" * 40, "t" * 40))
            self.assertEqual(kit, hashlib.sha256((self.root / GATE["KIT"]).read_bytes()).hexdigest())
            for change in (lambda: (self.root / "program").write_bytes(b"two"), (self.root / "program").unlink):
                change()
                with self.assertRaises(SystemExit) as end:
                    GATE["made_from"](None)
                self.assertIn("not the ones that were packed", str(end.exception))
            # In a checkout git says what is measured, and nobody can put a list beside it.
            (self.root / ".git").mkdir()
            runner = SimpleNamespace(source=lambda _: "unknown (not a git checkout)")
            self.assertEqual(GATE["made_from"](runner), ("unknown (not a git checkout)", None, None))

    @unittest.skipUnless(sys.platform.startswith("linux"), "a home server runs Linux, and /proc is there only")
    def test_the_ps_that_comes_along_answers_as_the_system_s_own(self):
        (self.root / "ps.py").write_text(CHECK["PS_PY"])

        def rows(command, *words):
            told = subprocess.run([*command, *words], capture_output=True, text=True, check=True).stdout
            return {line.split(None, 2)[0]: line.split(None, 2)[1:] for line in told.splitlines()}
        sleeper = subprocess.Popen([sys.executable, "-c", "import time\n'''\nnobody 1 is no program\n'''\ntime.sleep(60)"])
        try:
            for words in (("-axo", "pid=,ppid=,args="), ("-axwwo", "pid=,ppid=,command=")):
                mine = rows([sys.executable, str(self.root / "ps.py")], *words)
                own = rows(["ps"], "-axwwo", words[1])
                self.assertEqual([pid for pid in mine if not pid.isdigit()], [])
                for pid in (str(sleeper.pid), str(os.getpid()), "1"):
                    self.assertEqual([word.strip() for word in mine[pid]], [word.strip() for word in own[pid]])
        finally:
            sleeper.kill()
            sleeper.wait()

    def test_pack_release_takes_both_programs_and_apps_from_the_release(self):
        commit, release = "c" * 40, self.root / "the release"
        runner = SimpleNamespace(source=lambda _: commit, node_program=lambda: "node", browser_module=lambda _: "module")

        def build(command, **kwargs):
            if command[:2] == ["git", "archive"]:
                with tarfile.open(command[3], "w"):
                    pass
            else:
                self.assertIn(command[0], ("cargo", "cc", "git"), command)
                if command[0] == "cargo":
                    self.assertEqual(command[-2:], ["--bin", "bundle-cid"])
            return SimpleNamespace(stdout="tree")

        def stage(folder, source, machine, components, apps, programs, *, pack=False):
            self.assertTrue(pack)
            self.assertEqual((folder, source, machine, components), (release, commit, "Linux-aarch64", ["documents"]))
            CHECK["write"](programs / "elastos", "release")
            CHECK["write"](apps / "documents/app.wasm", "app")
            return "2.35"

        def packed(kit, made):
            listing = json.loads((kit / CHECK["LIST"]).read_text())
            self.assertEqual(listing["min_glibc"], "2.35")
            files = listing["files"]
            self.assertEqual(files["opening-app/services.component.wasm"], hashlib.sha256(b"fixture").hexdigest())
            for name, data in (("bin/elastos", b"release"), ("release-apps/documents/app.wasm", b"app")):
                self.assertEqual(files[name], hashlib.sha256(data).hexdigest())
            made.touch()

        with mock.patch.dict(CHECK["pack"].__globals__, platform=SimpleNamespace(system=lambda: "Linux", machine=lambda: "aarch64"),
                             GATE={"standard_parts": lambda: ([], ["documents"]), "stage_release": stage,
                                   "build_fixture": lambda dest, _: CHECK["write"](dest / "services.component.wasm", "fixture")},
                             copy=mock.Mock(), add_browser=mock.Mock(), bundle=packed), \
                mock.patch.dict(sys.modules, run=runner, v3home=SimpleNamespace(KUBO="")), mock.patch.dict(os.environ), \
                mock.patch.object(sys, "path", list(sys.path)), mock.patch.object(subprocess, "run", build), \
                contextlib.redirect_stdout(io.StringIO()):
            CHECK["main"](["pack", str(self.root / "out"), "--release", str(release)])

    @unittest.skipIf(CHECK["platform"].system() == "Linux", "a Linux machine may be able to make the file")
    def test_only_a_linux_arm_machine_makes_the_file(self):
        with self.assertRaises(SystemExit) as end:
            CHECK["pack"](self.root / "out")
        self.assertIn("Linux ARM64", str(end.exception))


if __name__ == "__main__":
    unittest.main()
