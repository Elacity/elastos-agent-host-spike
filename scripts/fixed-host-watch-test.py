#!/usr/bin/env python3
"""Tests of fixed-host-watch.py on lines that strace writes. They need no Linux."""
import contextlib
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

spec = importlib.util.spec_from_file_location("watch", Path(__file__).with_name("fixed-host-watch.py"))
watch = importlib.util.module_from_spec(spec)
spec.loader.exec_module(watch)

HOME = "/home/a/.local/share/elastos"
LINES = f"""\
10 execve("{HOME}/bin/elastos", [...], 0xff /* 9 vars */) = 0
10 openat(AT_FDCWD</home/a>, "/etc/resolv.conf", O_RDONLY|O_CLOEXEC) = 3</etc/resolv.conf>
10 openat(5<{HOME}/Users>, "x.json", O_WRONLY|O_CREAT|O_EXCL, 0600) = 6<{HOME}/Users/x.json>
10 clone(child_stack=NULL, flags=CLONE_CHILD_SETTID|SIGCHLD, child_tidptr=0xe0) = 11
10 clone3({{flags=CLONE_VM, exit_signal=0}}, 88 <unfinished ...>
11 execve("{HOME}/bin/did-provider", [...], 0xff /* 2 vars */) = 0
11 openat(AT_FDCWD</>, "/proc/11/status", O_RDONLY) = 3</proc/11/status>
11 socket(AF_UNIX, SOCK_STREAM|SOCK_CLOEXEC, 0) = 4<socket:[1]>
10 <... clone3 resumed>, 88)              = 12
12 renameat2(7<{HOME}/a>, "one", 7<{HOME}/a>, "two", 0) = 0
11 execve("/usr/bin/none", [...], 0xff /* 2 vars */) = -1 ENOENT (No such file or directory)
11 openat(AT_FDCWD</>, "/var/seen", O_RDONLY|O_PATH) = 5</var/seen>
11 openat(AT_FDCWD</>, "/var/own/part", O_WRONLY|O_CREAT, 0600) = 5</var/own/part>
11 execve("/usr/bin/refused", [...], 0xff /* 2 vars */) = -1 EACCES (Permission denied)
10 openat(AT_FDCWD</>, "{HOME}/bin/wallet-provider", O_RDONLY|O_CLOEXEC) = 64<{HOME}/bin/wallet-provider>
10 openat(AT_FDCWD</>, "{HOME}/bin/kubo", O_RDONLY|O_CLOEXEC) = 70<{HOME}/bin/kubo>
12 socket(AF_UNIX, SOCK_STREAM, 0)        = 64<socket:[3]>
14 getppid()                              = 10
10 clone(child_stack=NULL, flags=CLONE_CHILD_SETTID|SIGCHLD, child_tidptr=0xe0) = 14
14 execve("/proc/self/fd/64", [...], 0xff /* 2 vars */) = 0
14 listen(3<socket:[2]>, 9)               = 0
10 clone(child_stack=NULL, flags=CLONE_CHILD_SETTID|SIGCHLD, child_tidptr=0xe0) = 15
15 execveat(65<{HOME}/bin/chain-provider>, "", [...], 0xff /* 0 vars */, AT_EMPTY_PATH) = 0
15 execve("/proc/self/exe", [...], 0xff /* 2 vars */) = 0
15 bind(3<socket:[2]>, {{sa_family=AF_UNIX}}, 9) = 0
10 openat(AT_FDCWD</>, "/", O_RDONLY|O_CLOEXEC) = 3</>
10 openat(3</>, "home", O_RDONLY|O_NOFOLLOW|O_CLOEXEC|O_DIRECTORY) = 5</home>
11 openat(4<{HOME}/bin>, "", O_RDONLY|O_EMPTY) = -1 ENOENT (No such file or directory)
11 +++ exited with 0 +++
10 clone(child_stack=0xe0, flags=CLONE_VM|CLONE_VFORK|SIGCHLD <unfinished ...>
16 execve("/proc/self/fd/70", [...], 0xff /* 2 vars */) = 0
16 epoll_create1(0)                       = 5<anon_inode:[eventpoll]>
10 <... clone resumed>)                   = 16
12 exit_group(0)                          = ?
11 sysinfo(0xe0)                          = -1 EACCES (Permission denied)
11 ppoll([{{fd=3, events=POLLIN}}], 1, NULL, NULL, 8 <unfinished ...>
"""


class Watch(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.out = self.folder / "notes.json"
        notes = watch.Notes()
        with mock.patch.dict("os.environ", TMPDIR="/var/own/"):
            for line in LINES.splitlines():
                notes.line(line)
        notes.save(self.out, [])
        self.notes = json.loads(self.out.read_text())

    def compare(self, calls, files, spare=False):
        (self.folder / "calls.txt").write_text("# name arm intel who\n" + "".join(f"{name} 1 1 x\n" for name in calls))
        (self.folder / "files.txt").write_text(files)
        said = io.StringIO()
        with mock.patch.object(watch, "LISTS", self.folder), contextlib.redirect_stdout(said):
            code = watch.compare([str(self.out)], spare)
        return code, said.getvalue()

    def test_every_call_has_the_program_that_made_it(self):
        calls = {name: row["programs"] for name, row in self.notes["calls"].items()}
        self.assertEqual(calls["socket"], ["did-provider", "elastos"])
        self.assertEqual(calls["renameat2"], ["elastos"], "a child of Home that started no other program")
        self.assertEqual(calls["execve"], ["chain-provider", "did-provider", "elastos", "kubo", "wallet-provider"])
        self.assertEqual(calls["epoll_create1"], ["kubo"], "its starter's word came after its own")
        self.assertEqual(calls["execveat"], ["chain-provider"])
        self.assertEqual(calls["getppid"], ["elastos"], "its first call came before its starter knew its number")
        self.assertEqual(calls["listen"], ["wallet-provider"], "started as an open file")
        self.assertEqual(calls["bind"], ["chain-provider"], "it started itself again")
        self.assertEqual(sorted(calls), ["bind", "clone", "clone3", "epoll_create1", "execve", "execveat", "exit_group", "getppid", "listen",
                                         "openat", "ppoll", "renameat2", "socket"],
                         "sysinfo is not here: the helper's own list refused it")

    def test_every_place_is_written_the_same_way_for_everybody(self):
        self.assertEqual(self.notes["files"], {
            "names": {"/": ["elastos"], "/home": ["elastos"]},
            "read": {"/etc/resolv.conf": ["elastos"], "/proc/<number>/status": ["did-provider"],
                     "{data}/bin/kubo": ["elastos"], "{data}/bin/wallet-provider": ["elastos"]},
            "run": {"/usr/bin/refused": ["did-provider"], "{data}/bin/chain-provider": ["chain-provider"],
                    "{data}/bin/did-provider": ["did-provider"], "{data}/bin/elastos": ["elastos"],
                    "{data}/bin/kubo": ["kubo"],
                    "{data}/bin/wallet-provider": ["wallet-provider"]},
            "write": {"{data}/Users/x.json": ["elastos"], "{data}/a/one": ["elastos"],
                      "{tmp}/part": ["did-provider"]},
        })
        self.assertEqual(self.notes["kinds"], {"socket": ["AF_UNIX"]})

    PLACES = "names /\nown {data}\nwrite {tmp}\nread /etc/resolv.conf\nread /proc\nrun /usr/bin\n"

    def test_home_may_run_and_read_its_own_program_wherever_it_lies(self):
        installed, notes = "/home/a/.local/bin/elastos", watch.Notes()
        for line in (f'10 execve("{installed}", [...], 0xff /* 9 vars */) = 0',
                     f'10 openat(AT_FDCWD</>, "{installed}", O_RDONLY|O_CLOEXEC) = 3<{installed}>',
                     '10 execve("/proc/self/exe", [...], 0xff /* 2 vars */) = 0'):
            notes.line(line)
        self.out.unlink()
        notes.save(self.out, [])
        self.assertEqual(self.compare(["execve", "openat"], self.PLACES + "run {program}\n")[0], 0)
        code, said = self.compare(["execve", "openat"], self.PLACES)
        self.assertEqual(code, 1)
        self.assertIn("{program}: Home may not run this place", said)
        # Another program in the same folder is not Home's.
        notes.line('10 openat(AT_FDCWD</>, "/home/a/.local/bin/other", O_RDONLY) = 3</home/a/.local/bin/other>')
        self.out.unlink()
        notes.save(self.out, [])
        self.assertIn("/home/a/.local/bin/other: Home may not read this place",
                      self.compare(["execve", "openat"], self.PLACES + "run {program}\n")[1])

    def test_a_place_that_is_not_there_or_only_named_needs_no_row(self):
        self.assertNotIn("/usr/bin/none", json.dumps(self.notes), "Linux gives the same answer with and without limits")
        self.assertNotIn("/var/seen", json.dumps(self.notes), "a name without a right")

    def test_a_place_that_home_does_without_is_no_surprise(self):
        places = self.PLACES.replace("run /usr/bin\n", "without /usr/bin\n")
        self.assertEqual(self.compare(self.notes["calls"], places)[0], 0)

    def test_what_a_program_needs_that_never_runs_is_no_need_of_home(self):
        self.notes["calls"]["swapon"] = {"times": 1, "programs": ["hostname"]}
        self.notes["files"]["run"]["/usr/bin/hostname"] = ["hostname"]
        self.notes["files"]["read"]["/usr/lib/libc.so"] = ["hostname"]
        self.out.write_text(json.dumps(self.notes))
        calls = [name for name in self.notes["calls"] if name != "swapon"]
        places = self.PLACES + "without /usr/bin/hostname\n"
        self.assertEqual(self.compare(calls, places)[0], 1, "it may run by another row")
        places = places.replace("run /usr/bin\n", "without /usr/bin/refused\n")
        self.assertEqual(self.compare(calls, places)[0], 0)
        self.notes["calls"]["swapon"]["programs"].append("elastos")
        self.out.write_text(json.dumps(self.notes))
        self.assertIn("swapon: a system call that is not on the list", self.compare(calls, places)[1])

    def test_what_is_on_the_list_is_fine(self):
        self.assertEqual(self.compare(self.notes["calls"], self.PLACES, spare=True)[0], 0)

    def test_a_new_call_is_red_and_named(self):
        calls = [name for name in self.notes["calls"] if name != "socket"]
        code, said = self.compare(calls, self.PLACES)
        self.assertEqual(code, 1)
        self.assertIn("socket: a system call that is not on the list (did-provider", said)

    def test_a_new_place_is_red_and_named(self):
        code, said = self.compare(self.notes["calls"], self.PLACES.replace("run /usr/bin\n", ""))
        self.assertEqual(code, 1)
        self.assertIn("/usr/bin/refused: Home may not run this place", said)
        code, said = self.compare(self.notes["calls"], self.PLACES.replace("own", "read"))
        self.assertEqual(code, 1)
        self.assertIn("{data}/Users/x.json: Home may not write this place", said)

    def test_names_open_no_file(self):
        code, said = self.compare(self.notes["calls"], self.PLACES.replace("read /etc/resolv.conf\n", ""))
        self.assertEqual(code, 1)
        self.assertIn("/etc/resolv.conf: Home may not read this place", said)
        self.assertNotIn("/home:", said)
        said = self.compare(self.notes["calls"], self.PLACES.replace("names /\n", ""))[1]
        self.assertIn("/home: Home may not see the names in this place", said)

    def test_a_folder_does_not_open_its_neighbour(self):
        code, said = self.compare(self.notes["calls"], self.PLACES.replace("/etc/resolv.conf", "/etc/resolv"))
        self.assertEqual(code, 1)
        self.assertIn("/etc/resolv.conf: Home may not read", said)

    def test_a_call_that_nobody_needs_is_named_and_red_on_request(self):
        calls = [*self.notes["calls"], "swapon"]
        self.assertEqual(self.compare(calls, self.PLACES)[0], 0)
        code, said = self.compare(calls, self.PLACES, spare=True)
        self.assertEqual(code, 1)
        self.assertIn("not seen in these notes: swapon", said)
        self.out.write_text(json.dumps(dict(self.notes, passed=["swapon"])))
        with self.assertRaises(SystemExit):  # nobody looked for it, so nobody can say that it is not needed
            self.compare(calls, self.PLACES, spare=True)

    def test_the_quick_way_passes_over_calls_on_the_list_and_nothing_else(self):
        with mock.patch.object(watch, "read_calls", lambda: {"read", "openat", "clone", "execve", "bind"}), \
                mock.patch.object(watch.os, "execvp") as strace:
            watch.main(["watch", str(self.folder / "new"), "--", "elastos", "gateway"])
            words = strace.call_args.args[1]
            self.assertIn("trace=!?bind,?read", words, "files, starts and all that is not on the list are looked at")
            self.assertIn("--seccomp-bpf", words)
            self.assertEqual(words[-3:], ["--", "elastos", "gateway"])
            watch.main(["watch", "--every", str(self.folder / "new"), "--", "elastos"])
            self.assertFalse([word for word in strace.call_args.args[1] if "trace=" in word])

    def test_a_check_without_notes_is_no_answer(self):
        with mock.patch.object(watch.subprocess, "run", return_value=mock.Mock(returncode=0)), \
                contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(watch.main(["check"]), 2, "a Home that nobody watched proves nothing")
            with mock.patch.dict("os.environ", ELASTOS_FIXED_HOST="1"):
                self.assertEqual(watch.main(["check"]), 2, "and a bound Home hides what it lacks")
            self.assertEqual(watch.main(["check", "--tree", "/other"]), 2, "and another tree has another list")


if __name__ == "__main__":
    unittest.main()
