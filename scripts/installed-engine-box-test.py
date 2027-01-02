#!/usr/bin/env python3
"""The box checks refuse each opened box, on every host, without an engine."""
import contextlib
import ctypes
import fcntl
import json
import os
import runpy
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
BOX = runpy.run_path(str(ROOT / "scripts/installed-engine-box.py"))
ENGINE, PROVIDER, BoxError, Unsure = BOX["ENGINE"], BOX["PROVIDER"], BOX["BoxError"], BOX["Unsure"]
BOX["look"].__globals__["PATIENCE"] = .3
STATUS = "Name:\tllama-server\nCapEff:\t0000000000000000\nNoNewPrivs:\t1\nSeccomp:\t2\n"
LIMITS = "Limit                     Soft Limit           Hard Limit           Units     \n" \
         "Max core file size        {}                    {}                    bytes     \n"


class LinuxFacts(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        base = Path(os.path.realpath(self.temporary.name))
        self.proc, self.data = base / "proc", base / "data"
        self.weight = self.data / "models/weights.gguf"
        self.libraries = self.data / "provider-copies/engine-1/lib"
        for folder in (self.weight.parent, self.libraries, self.data / "providers/model-provider/secrets",
                       self.data / "providers/model-provider/journal"):
            folder.mkdir(parents=True)
        self.weight.write_text("model")
        (self.data / "providers/model-provider/secrets/key").write_text("secret")
        self.process(10, 1, "runtime", net="net:[1]", user="user:[1]")
        (self.proc / "10/environ").write_text("HOME=/home/x\0")
        (self.proc / "10/limits").write_text(LIMITS.format(0, "unlimited"))
        self.process(20, 10, "engine", net="net:[2]", user="user:[2]")

    def process(self, pid, parent, binary, net, user):
        folder = self.proc / str(pid)
        for name in ("fd", "ns", "net"):
            (folder / name).mkdir(parents=True)
        fields = ["S", str(parent)] + ["0"] * 17 + ["77"]
        (folder / "stat").write_text(f"{pid} (llama (x) server) " + " ".join(fields))
        (folder / "exe").write_text(binary)
        (folder / "status").write_text(STATUS)
        (folder / "limits").write_text(LIMITS.format(1, 1))
        (folder / "environ").write_bytes(b"LD_LIBRARY_PATH=" + os.fsencode(str(self.libraries)) + b"\0")
        (folder / "net/unix").write_text("Num RefCount Protocol Flags Type St Inode Path\n0: 2 0 0 1 1 555 /s\n")
        (folder / "ns/net").symlink_to(net)
        (folder / "ns/user").symlink_to(user)
        (folder / "cwd").symlink_to(self.libraries)
        for number, target in enumerate(("pipe:[4]", str(self.weight), "socket:[555]", "anon_inode:[eventpoll]")):
            (folder / "fd" / str(number)).symlink_to(target)
        return folder

    def facts(self, role=ENGINE):
        digest = BOX["sha256"](self.proc / "20/exe")
        return BOX["linux_facts"](20, 10, role, self.data, self.weight, digest, self.proc)

    def refuses(self, message, role=ENGINE):
        with self.assertRaisesRegex(BoxError, message):
            self.facts(role)

    def test_closed_box_passes_and_names_no_path(self):
        facts, count = self.facts()
        self.assertNotIn(str(self.data), json.dumps(facts))
        self.assertEqual((set(facts), count), (BOX["LINUX_FACTS"] | {"own net namespace", "own user namespace"}, 4))

    def test_what_cannot_be_read_is_not_an_answer(self):
        engine = self.proc / "20"
        for name, text in (("status", "Name:\tx\n"), ("limits", "x\n"), ("stat", "20 (x) S\n")):
            with self.subTest(name=name):
                kept = (engine / name).read_bytes()
                (engine / name).write_text(text)
                with self.assertRaises(BOX["NOT_SEEN"]):
                    self.facts()
                (engine / name).write_bytes(kept)
        for descriptor in (engine / "fd").iterdir():
            descriptor.unlink()
        with self.assertRaisesRegex(Unsure, "descriptors are not readable"):
            self.facts()

    def test_a_machine_that_allows_no_core_file_leaves_the_limit_at_0(self):
        (self.proc / "10/limits").write_text(LIMITS.format(0, 0))
        self.refuses("core dump")
        (self.proc / "20/limits").write_text(LIMITS.format(0, 0))
        self.facts()

    def test_each_opened_box_is_refused(self):
        engine = self.proc / "20"
        rows = [
            ("status", STATUS.replace("Seccomp:\t2", "Seccomp:\t0"), "no system-call filter"),
            ("status", STATUS.replace("NoNewPrivs:\t1", "NoNewPrivs:\t0"), "gain privileges"),
            ("status", STATUS.replace("0000000000000000", "0000000000200000"), "capability"),
            ("limits", LIMITS.format(0, "unlimited"), "core dump"),
            ("limits", LIMITS.format(1, "unlimited"), "core dump"),
            ("limits", LIMITS.format(0, 0), "core dump"),
            ("environ", "OPENAI_API_KEY=x\0", "variable it was not given"),
            ("environ", "HOME=/home/x\0", "variable it was not given"),
            ("environ", "LD_LIBRARY_PATH=/tmp/evil\0", "variable it was not given"),
            ("environ", f"LD_LIBRARY_PATH={self.libraries}:/tmp/evil\0", "variable it was not given"),
            ("environ", "ELASTOS_MODEL_TIMING_DIAGNOSTICS=1\0", "variable it was not given"),
        ]
        for name, text, message in rows:
            with self.subTest(message=message, text=text[:40]):
                kept = (engine / name).read_bytes()
                (engine / name).write_text(text)
                self.refuses(message)
                (engine / name).write_bytes(kept)
        links = [
            ("ns/net", "net:[1]", "shares the Runtime's net namespace"),
            ("ns/user", "user:[1]", "shares the Runtime's user namespace"),
            ("cwd", "/home", "runs in another folder"),
            ("cwd", "/", "runs in another folder"),
            ("cwd", str(self.data / "provider-copies"), "runs in another folder"),
            ("fd/1", str(self.data / "providers/model-provider/secrets/key"), "open file outside its box"),
            ("fd/1", str(self.data / "providers/model-provider/journal"), "open file outside its box"),
            ("fd/1", "/etc/passwd", "open file outside its box"),
            ("fd/2", "socket:[999]", "not a Unix socket"),
            ("fd/2", "/memfd:x (deleted)", "open file outside its box"),
        ]
        for name, target, message in links:
            with self.subTest(message=message, target=target):
                kept = os.readlink(engine / name)
                (engine / name).unlink()
                (engine / name).symlink_to(target)
                self.refuses(message)
                (engine / name).unlink()
                (engine / name).symlink_to(kept)
        self.facts()

    def test_a_connection_from_the_runtime_is_a_unix_socket(self):
        # Its inode is only in the Runtime's table; one in neither is refused above.
        (self.proc / "20/fd/9").symlink_to("socket:[777]")
        self.refuses("not a Unix socket")
        (self.proc / "10/net/unix").write_text("header\n0: 3 0 0 1 3 777 /s\n")
        self.facts()

    def test_lineage_and_binary(self):
        self.process(30, 20, "child", net="net:[2]", user="user:[2]")
        self.refuses("owns a child process")
        with self.assertRaisesRegex(BoxError, "not the installed binary"):
            BOX["linux_facts"](30, 20, ENGINE, self.data, self.weight, "0" * 64, self.proc)
        with self.assertRaisesRegex(BoxError, "not a direct child"):
            BOX["linux_facts"](30, 10, ENGINE, self.data, self.weight, "0" * 64, self.proc)

    def test_provider_may_hold_its_journal_and_timing_flag_only(self):
        engine = self.proc / "20"
        (engine / "environ").write_text("ELASTOS_MODEL_TIMING_DIAGNOSTICS=1\0")
        self.refuses("variable it was not given", PROVIDER)  # its Runtime was not asked for timings
        (self.proc / "10/environ").write_text("HOME=/home/x\0ELASTOS_MODEL_TIMING_DIAGNOSTICS=1\0")
        self.refuses("variable it was not given", ENGINE)
        self.refuses("runs in another folder", PROVIDER)
        (engine / "cwd").unlink()
        (engine / "cwd").symlink_to("/")
        self.refuses("open file outside its box", PROVIDER)  # it holds the model file
        (engine / "fd/1").unlink()
        (engine / "fd/1").symlink_to(self.data / "providers/model-provider/journal")
        self.facts(PROVIDER)


class MacFacts(unittest.TestCase):
    DATA, WEIGHT = Path("/home-x"), Path("/home-x/models/weights.gguf")
    BOUND = "/private/tmp/engine-bind-abc123/s/engine.sock"

    def descriptors(self, text, role=ENGINE):
        return BOX["macos_descriptors"](BOX["macos_lsof"](text), role, self.DATA, self.WEIGHT, self.BOUND)

    def test_descriptors(self):
        closed = f"p9\nfcwd\ntDIR\nn/\nf0\ntPIPE\nn0x1\nf5\ntunix\nn{self.BOUND}\nf6\ntREG\nn{self.WEIGHT}\n"
        self.assertEqual(self.descriptors(closed), 4)
        for extra, message in (
                ("f7\ntIPv4\nn127.0.0.1:80\n", "not a Unix socket"),
                ("f7\ntIPv6\nn*:80\n", "not a Unix socket"),
                ("f7\ntREG\nn/home-x/providers/model-provider/secrets/key\n", "outside its box"),
                ("f7\ntunix\nn/tmp/other.sock\n", "not its own"),
                ("f7\ntVMNET\nnx\n", "unexpected descriptor")):
            with self.subTest(message=message), self.assertRaisesRegex(BoxError, message):
                self.descriptors(closed + extra)
        with self.assertRaisesRegex(BoxError, "root folder"):
            self.descriptors(closed.replace("nDIR\nn/\n", "").replace("tDIR\nn/\n", "tDIR\nn/Users/x\n"))
        with self.assertRaisesRegex(BoxError, "not readable"):
            self.descriptors("p9\n")

    @unittest.skipUnless(sys.platform == "darwin", "lsof is the macOS reader")
    def test_a_short_list_of_open_files_is_not_an_answer(self):
        run, listed = subprocess.run, "p9\nfcwd\ntDIR\nn/\n"
        with mock.patch.object(subprocess, "run", return_value=mock.Mock(stdout=listed)), \
                self.assertRaisesRegex(Unsure, "list of open files is incomplete"):
            BOX["macos_open_files"](os.getpid())
        with mock.patch.dict(BOX["macos_open_files"].__globals__, {
                "macos_descriptor_numbers": mock.Mock(side_effect=[{4}, {5}]), "macos_listed": lambda _: [{"fd": "cwd"}]}), \
                self.assertRaisesRegex(Unsure, "incomplete"):
            BOX["macos_open_files"](1)
        failed = lambda *a, **k: run(["/bin/sh", "-c", f"printf '{listed}'; exit 1"], **k)
        with mock.patch.object(subprocess, "run", side_effect=failed), self.assertRaises(subprocess.CalledProcessError):
            BOX["macos_open_files"](os.getpid())
        # Another process: this one's own pipe to lsof comes and goes meanwhile.
        child = subprocess.Popen(["/bin/sleep", "60"], stdin=subprocess.PIPE)
        try:
            rows = BOX["look"](lambda: BOX["macos_open_files"](child.pid))  # it may still be starting
            self.assertEqual([row["fd"] for row in rows][:2], ["cwd", "txt"])
        finally:
            child.kill()
            child.communicate()

    def test_lineage(self):
        parents = {2: 1, 3: 2}
        for runtime, images, children, message in ((9, {}, [], "not started by the Runtime's watcher"),
                                                   (1, {1: "runtime", 2: "other"}, [], "not the Runtime"),
                                                   (1, {1: "runtime", 2: "runtime"}, [4], "owns a child process"),
                                                   (1, {1: "runtime", 2: "runtime", 3: "x"}, [], "not the installed binary")):
            with mock.patch.dict(BOX["macos_facts"].__globals__, {
                    "image_digest": images.get, "macos_stat": lambda pid: {"parent": parents[pid]},
                    "macos_children": lambda _: children}), self.assertRaisesRegex(BoxError, message):
                BOX["macos_facts"](3, runtime, ENGINE, self.DATA, self.WEIGHT, self.BOUND, "engine")

    @unittest.skipUnless(sys.platform == "darwin", "the macOS kernel is asked")
    def test_the_kernel_names_children_and_births(self):
        child = subprocess.Popen(["/bin/sleep", "60"])
        try:
            stat = BOX["macos_stat"](child.pid)
            self.assertEqual((stat["parent"], stat["ended"]), (os.getpid(), False))
            self.assertLess(abs(stat["start"][0] - time.time()), 30)
            self.assertIn(child.pid, BOX["macos_children"](os.getpid()))
            self.assertEqual(BOX["macos_children"](child.pid), [])
            child.kill()
            # Wait for its end and leave it there: P_PID, WEXITED | WNOWAIT. Python's own waitid is new on macOS.
            self.assertEqual(ctypes.CDLL(None).waitid(1, child.pid, ctypes.create_string_buffer(256), 0x4 | 0x20), 0)
            with self.assertRaises(ProcessLookupError):  # it has ended, though nobody has collected it yet
                BOX["identity"](child.pid)
        finally:
            child.kill()
            child.wait()
        with self.assertRaises(ProcessLookupError):
            BOX["macos_stat"](child.pid)

    def rows(self, *rows):
        """As lsof prints them. The working folder comes first in every list."""
        return BOX["macos_lsof"]("".join(f"f{fd}\nt{kind}\nD{device}\ni{inode}\nn{name}\n" for fd, kind, device, inode, name in
                                         (("cwd", "DIR", "0x1", "2", "/"), *rows)))

    def test_two_unknown_files_are_not_the_same_file(self):
        file = {"type": "REG", "device": "0x1", "inode": "77", "name": "/log"}
        self.assertEqual(BOX["regular_file"](file), ("0x1", "77", "/log"))
        for field in file:
            self.assertIsNone(BOX["regular_file"]({**file, field: ""}), field)

    def test_only_the_runtimes_own_setting_opens_its_log_to_the_provider(self):
        flag, log = "ELASTOS_MODEL_TIMING_DIAGNOSTICS=1", "/private/tmp/h/home.log"
        def facts(runtime_env, given, runtime_type="REG", role=PROVIDER, held=("REG", "0x1", "77", log), number="2"):
            with mock.patch.dict(BOX["macos_facts"].__globals__, {
                    "image_digest": {1: "r", 2: "r", 3: "x"}.get, "macos_stat": lambda pid: {"parent": pid - 1},
                    "macos_children": lambda _: [], "macos_ps_environment": {1: ["HOME=/h", *runtime_env], 3: given}.get,
                    "macos_listed": lambda _: self.rows(("2", runtime_type, "0x1", "77", log)),
                    "macos_open_files": lambda _: self.rows((number, *held))}):
                return BOX["macos_facts"](3, 1, role, self.DATA, self.WEIGHT, self.BOUND, "x")
        self.assertEqual(facts([flag], [flag])[1], 2)
        # A product that always hands both over, though nobody asked.
        with self.assertRaisesRegex(BoxError, "variable it was not given"):
            facts([], [flag])
        for arguments in (dict(runtime_env=[], given=[]), dict(runtime_env=[flag], given=[], role=ENGINE),
                          dict(runtime_env=[flag], given=[flag], runtime_type="CHR"),
                          dict(runtime_env=[flag], given=[flag], number="7"),
                          dict(runtime_env=[flag], given=[flag], held=("REG", "0x1", "77", "/private/tmp/h/other")),
                          dict(runtime_env=[flag], given=[flag], held=("REG", "0x1", "78", log)),  # the same name, another file
                          dict(runtime_env=[flag], given=[flag], held=("REG", "0x2", "77", log)),
                          dict(runtime_env=[flag], given=[flag], held=("REG", "", "", log))):
            with self.subTest(**arguments), self.assertRaisesRegex(BoxError, "outside its box"):
                facts(**arguments)
        with self.assertRaisesRegex(BoxError, "not a Unix socket"):
            facts([flag], [flag], held=("IPv4", "0x1", "77", log))

    def test_environment_is_what_follows_the_command(self):
        self.assertEqual(BOX["macos_environment"]("llama --x", "llama --x"), [])
        entries = BOX["macos_environment"]("llama --x HOME=/Users/x", "llama --x")
        with self.assertRaisesRegex(BoxError, "not given"):
            BOX["check_environment"](entries, ENGINE, self.DATA, entries)


@unittest.skipIf(sys.platform == "linux", "only a Mac engine has this folder")
class GraphicsFolder(unittest.TestCase):
    """One entry, one folder, and only for the engine."""
    ENTRY, DATA = "DIRHELPER_USER_DIR_SUFFIX=elastos-engine-aB3dE6", Path("/h")

    def test_exactly_this_one_entry(self):
        BOX["check_environment"]([self.ENTRY], ENGINE, self.DATA, [])
        for entries, role in (([self.ENTRY], PROVIDER), ([self.ENTRY, self.ENTRY], ENGINE), ([self.ENTRY, "A=b"], ENGINE),
                              ([self.ENTRY + "7"], ENGINE), (["DIRHELPER_USER_DIR_SUFFIX="], ENGINE),
                              (["DIRHELPER_USER_DIR_SUFFIX=../elastos-engine-aB3dE6"], ENGINE)):
            with self.subTest(entries=entries, role=role), self.assertRaises(BoxError):
                BOX["check_environment"](entries, role, self.DATA, [])

    def folder(self, spoil=lambda own, code: None):
        """A folder as Runtime makes it, in a cache folder of this test, then spoiled."""
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        cache = Path(os.path.realpath(temporary.name))
        patched = mock.patch.dict(BOX["graphics_folder"].__globals__, {"mac_cache": lambda: cache})
        patched.start()
        self.addCleanup(patched.stop)
        code = BOX["graphics_folder"]([self.ENTRY])
        code.parent.mkdir(mode=0o700)
        code.mkdir(mode=0o700)
        spoil(code.parent, code)
        return code

    def test_a_real_folder_of_the_owner_passes(self):
        BOX["check_graphics_folder"](self.folder())

    def test_a_linked_folder_is_refused(self):
        def link(folder):
            moved = folder.with_name("moved")
            folder.rename(moved)
            folder.symlink_to(moved)
        for spoil in (lambda own, code: link(own), lambda own, code: link(code)):
            with self.assertRaisesRegex(BoxError, "not a real folder"):
                BOX["check_graphics_folder"](self.folder(spoil))

    def test_another_persons_folder_is_refused(self):
        code = self.folder()
        with mock.patch.object(os, "geteuid", return_value=os.geteuid() + 1), \
                self.assertRaisesRegex(BoxError, "another person's"):
            BOX["check_graphics_folder"](code)

    def test_a_folder_open_to_others_is_refused(self):
        for mode in (0o750, 0o701, 0o1700):
            for spoil in (lambda own, code: own.chmod(mode), lambda own, code: code.chmod(mode)):
                with self.subTest(mode=mode), self.assertRaisesRegex(BoxError, "open to others"):
                    BOX["check_graphics_folder"](self.folder(spoil))

    HOME, WEIGHT = Path("/private/h"), Path("/private/h/m/w.gguf")
    ENGINE_FILE, SOCKET_FILE = HOME / "provider-copies/elastos-provider-aB3dE6/provider", Path(
        "/private/tmp/engine-bind-aB3dE6/s/engine.sock")

    def rules(self, code=None):
        """What Runtime renders, line by line, written out here and not taken from the check."""
        engine, unix = self.ENGINE_FILE, self.SOCKET_FILE
        own = f"""(allow mach-lookup (global-name "com.apple.system.opendirectoryd.membership"))
(allow file-read-metadata (literal "/var") (literal "{code.parent}"))
(allow file-read* file-write-create file-write-data file-write-unlink (subpath "{code}"))
(deny file-write-create file-write-unlink (literal "{code}"))
(deny file-link file-clone)
""" if code else ""
        return f"""(version 1)
(deny default)
(deny network*)
(allow process-exec (literal "{engine}"))
(allow file-read* (subpath "{engine.parent}"))
(allow file-read* (literal "{self.WEIGHT}"))
(allow file-read* file-write* (literal "{unix}"))
(allow network-bind (literal "{unix}"))
(allow network-inbound (literal "{unix}"))
{own}(allow file-read* (regex "^/System/Library/Extensions/AGXMetal[A-Za-z0-9_]+\\\\.bundle(/.*)?$"))
(allow file-read* (subpath "/System/Library/Extensions/AppleParavirtGPUMetalIOGPUFamily.bundle"))
(allow iokit-open-user-client (iokit-user-client-class "AGXDeviceUserClient") (iokit-user-client-class "IOSurfaceRootUserClient") (iokit-user-client-class "IOGPUDeviceUserClient"))
(allow mach-lookup (global-name "com.apple.MTLCompilerService"))
(allow file-read* (subpath "/usr/lib") (subpath "/System/Library"))
(allow file-read-data (literal "/"))
(allow file-read* file-write-data (literal "/dev/null"))
(allow file-read* (literal "/dev/urandom"))
(allow sysctl-read)
(allow file-read-metadata (literal "/"))
(allow file-read-metadata (literal "/private"))
(allow file-read-metadata (literal "/private/h"))
(allow file-read-metadata (literal "/private/h/m"))
(allow file-read-metadata (literal "/private/h/provider-copies"))
(allow file-read-metadata (literal "/private/h/provider-copies/elastos-provider-aB3dE6"))
(allow file-read-metadata (literal "/private/tmp"))
(allow file-read-metadata (literal "/private/tmp/engine-bind-aB3dE6"))
(allow file-read-metadata (literal "/private/tmp/engine-bind-aB3dE6/s"))
"""

    def test_an_engine_that_does_not_use_its_folder_is_no_proof(self):
        code, weight = self.folder(), Path("/h/m/w")
        def facts(name, kind="REG", number="6"):
            row = {"fd": number, "type": kind, "device": "0x1", "inode": "7", "name": str(name)}
            with mock.patch.dict(BOX["macos_facts"].__globals__, {
                    "image_digest": {1: "r", 2: "r", 3: "x"}.get, "macos_stat": lambda pid: {"parent": pid - 1},
                    "macos_children": lambda _: [], "macos_open_files": lambda _: [row],
                    "macos_ps_environment": {1: ["HOME=/h"], 3: [self.ENTRY]}.get}):
                return BOX["macos_facts"](3, 1, ENGINE, self.DATA, weight, Path("/s"), "x")[0]
        self.assertIn(BOX["USED_GRAPHICS"], facts(code / "32024/libraries.data"))
        for wrong in (dict(name=weight), dict(name=code / "32024/libraries.list"), dict(name=code, kind="DIR"),
                      dict(name=code / "32024/libraries.data", number="txt")):
            with self.subTest(**wrong), self.assertRaisesRegex(BoxError, "does not use its graphics folder"):
                facts(**wrong)

    def check_rules(self, rules, code):
        BOX["check_engine_rules"](rules, self.HOME, self.WEIGHT, code)

    def test_only_the_exact_rules_pass(self):
        code = self.folder()
        self.check_rules(self.rules(), None)
        self.check_rules(self.rules(code), code)
        second, shared = code.with_name("second"), code.parents[1] / code.name
        more = [f'(allow file* (subpath "{second}"))', f'(allow file-read* (subpath "{second}"))',
                f'(allow file-read* file-write-create (subpath "{shared}"))', f'(allow file-write* (subpath "{code.parent}"))',
                '(allow file-read-metadata)', '(allow default)', '(allow file-write* (regex #"^/private/var/"))',
                '(allow file-map-executable)', f'(allow file-ioctl (literal "{code}"))',
                '(allow mach-lookup (global-name-prefix "com.apple.MTLCompilerService"))',
                '(allow mach-lookup (global-name-regex #"^com.apple"))', '(allow mach-lookup)', '(allow mach*)',
                '(allow mach-lookup (global-name "com.apple.bsd.dirhelper"))',
                '(allow mach-lookup (global-name "com.apple.SecurityServer"))', '(allow process-fork)', '(import "system.sb")',
                f'  (allow file-write* (literal "{second}"))', self.rules(code).splitlines()[11]]
        for given in (None, code):
            for rule in more:
                with self.subTest(warm=bool(given), rule=rule), self.assertRaises(BoxError):
                    self.check_rules(self.rules(given) + rule + "\n", given)
        # One rule that opens two things at once instead of one.
        for old, new in ((f'(subpath "{code}"))', f'(subpath "{code}") (subpath "{second}"))'),
                         ("(allow file-read* file-write-create", "(allow file-read* file-write-mode file-write-create"),
                         ("(allow sysctl-read)", "(allow sysctl-read) (allow file*)")):
            self.assertIn(old, self.rules(code))
            with self.subTest(new=new), self.assertRaises(BoxError):
                self.check_rules(self.rules(code).replace(old, new), code)

    def test_no_rule_may_be_missing_or_belong_to_another_start(self):
        code = self.folder()
        lines = self.rules(code).splitlines()
        for missing in range(len(lines)):
            with self.subTest(line=lines[missing]), self.assertRaises(BoxError):
                self.check_rules("\n".join(lines[:missing] + lines[missing + 1:]), code)
        with self.assertRaisesRegex(BoxError, "not exactly"):  # the rules open another folder than the named one
            self.check_rules(self.rules(code.parents[1] / "elastos-engine-other1/com.apple.metal"), code)
        with self.assertRaisesRegex(BoxError, "not exactly"):  # a folder in the rules, but no name for it
            self.check_rules(self.rules(code), None)
        with self.assertRaisesRegex(BoxError, "not exactly"):  # and a name, but no folder in the rules
            self.check_rules(self.rules(), code)
        for given in (None, code):  # each line one place later
            lines = self.rules(given).splitlines()
            for at in range(len(lines) - 1):
                moved = lines[:at] + [lines[at + 1], lines[at]] + lines[at + 2:]
                with self.subTest(moved=lines[at]), self.assertRaisesRegex(BoxError, "in their order"):
                    self.check_rules("\n".join(moved), given)
        for old, new, why in ((str(self.ENGINE_FILE), "/private/h/bin/provider", "private copy"),
                              (str(self.SOCKET_FILE), "/private/tmp/other/engine.sock", "private folder")):
            with self.subTest(new=new), self.assertRaisesRegex(BoxError, why):
                self.check_rules(self.rules(code).replace(old, new), code)

    def test_a_look_at_the_provider_alone_knows_the_engines_folder(self):
        graphics = {BOX["OWN_GRAPHICS"], BOX["USED_GRAPHICS"]}
        with mock.patch.dict(BOX["needed_facts"].__globals__, {"LINUX": False}):
            self.assertLessEqual(graphics, set(BOX["needed_facts"](ENGINE, False, (), True)))
            self.assertFalse(graphics & set(BOX["needed_facts"](ENGINE, False, (), False)))

    def test_only_files_in_that_folder(self):
        folder = BOX["graphics_folder"]([self.ENTRY])
        self.assertEqual(folder.parts[-2:], ("elastos-engine-aB3dE6", "com.apple.metal"))
        self.assertIsNone(BOX["graphics_folder"]([]))
        weight = Path("/h/m/w")
        BOX["check_files"]([str(folder / "32024/libraries.data")], ENGINE, self.DATA, weight, graphics=folder)
        for name, role, own in ((folder / "x", ENGINE, None), (folder / "x", PROVIDER, folder),
                                (folder.parent / ".copy-live.lock", ENGINE, folder),
                                (folder.parents[1] / "com.apple.metal/x", ENGINE, folder)):
            with self.subTest(name=name, role=role), self.assertRaisesRegex(BoxError, "outside its box"):
                BOX["check_files"]([str(name)], role, self.DATA, weight, graphics=own)


class RefusedPaths(unittest.TestCase):
    """A file that is not there is named, never counted as refused."""
    def test_absent_files(self):
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            for name in ("identity/device.key", "ElastOS/System/Auth/auth-state.json", "components.json", "m/weights.gguf"):
                (data / name).parent.mkdir(parents=True, exist_ok=True)
                (data / name).write_text("x")
            weight = data / "m/weights.gguf"
            refused, absent = BOX["refused_paths"](data, weight, PROVIDER, False)
            self.assertEqual(set(absent), BOX["OPTIONAL"])
            self.assertFalse(set(absent) & set(refused))
            with self.assertRaisesRegex(BoxError, "cannot open the model provider's settings"):
                BOX["refused_paths"](data, weight, PROVIDER, True)
            for name, path in (("the Home's device key", "identity/device.key"), ("the model file", "m/weights.gguf")):
                (data / path).unlink()
                with self.assertRaisesRegex(BoxError, "cannot open " + name):
                    BOX["refused_paths"](data, weight, PROVIDER, False)
                (data / path).write_text("x")

    def test_a_file_that_cannot_be_read_is_not_absent(self):
        for error in (PermissionError(13, "no"), OSError(5, "I/O"), NotADirectoryError(20, "no")):
            with self.subTest(error=type(error).__name__), tempfile.TemporaryDirectory() as folder, \
                    mock.patch.object(os, "open", side_effect=error), self.assertRaisesRegex(Unsure, "cannot open"):
                BOX["refused_paths"](Path(folder), Path(folder) / "w", ENGINE, False)


class OneRule(unittest.TestCase):
    """Right, wrong, not seen: only the first counts, and only the last is tried again."""
    def globals(self, **names):
        patch = mock.patch.dict(BOX["check_box"].__globals__, names)
        patch.start()
        self.addCleanup(patch.stop)

    def test_look(self):
        read = mock.Mock(side_effect=[Unsure("x"), PermissionError(), KeyError(1), "answer"])
        self.assertEqual(BOX["look"](read), "answer")
        with self.assertRaisesRegex(Unsure, "the system did not answer: PermissionError"):
            BOX["look"](mock.Mock(side_effect=PermissionError("/private/path")))
        wrong = mock.Mock(side_effect=BoxError("open box"))
        with self.assertRaisesRegex(BoxError, "open box"):
            BOX["look"](wrong)
        self.assertEqual(wrong.call_count, 1)

    ANSWER = {BOX["RUNNING"]: "right", BOX["UNDER_RULES"]: BOX["REFUSED_RULES"], BOX["ABSENT"]: BOX["GONE"]}

    def test_every_fact_on_the_list_must_be_seen(self):
        running = BOX["RUNNING"]
        self.assertEqual(BOX["tally"]({"a": "right"}, {"a": running})["counts"][running], [1, 1])
        for facts, needed in (({}, "a"), ({"a": "right"}, "ab"), ({"a": "right", "b": "right"}, "a"),
                              ({"a": "not seen"}, "a"), ({"a": True}, "a")):
            with self.assertRaises(Unsure):
                BOX["tally"](facts, dict.fromkeys(needed, running))

    def test_an_answer_counts_only_as_the_kind_on_the_list(self):
        for listed in BOX["KINDS"]:
            for given, answer in self.ANSWER.items():
                with self.subTest(listed=listed, given=given):
                    if listed == given:
                        counts = BOX["tally"]({"a": answer}, {"a": listed})["counts"]
                        self.assertEqual({kind: count[0] for kind, count in counts.items() if count[0]}, {given: 1})
                    else:
                        with self.assertRaisesRegex(Unsure, "not of the listed kind"):
                            BOX["tally"]({"a": answer}, {"a": listed})

    def test_each_list_is_of_the_right_kind(self):
        # A refusal and a stop without an engine say nothing about a running one.
        for name in ("REFUSAL_FACTS", "STOP_FACTS", "RECOVERY_FACTS"):
            self.assertEqual(set(BOX[name].values()), {BOX["ABSENT"]}, name)
        self.assertEqual(sorted(name for name, kind in BOX["LOADED_STOP_FACTS"].items() if kind != BOX["ABSENT"]),
                         ["a private copy was in use", "engine and provider were loaded"])
        self.globals(NOT_VISIBLE={"no core dump": "not visible"})
        stages = [BOX["tally"](dict.fromkeys(BOX[name], BOX["GONE"]), BOX[name]) for name in ("REFUSAL_FACTS", "STOP_FACTS")]
        self.assertEqual(BOX["summary"](BOX["total"](stages)), f"8 of 8 facts {BOX['ABSENT']}")

    def test_the_result_has_one_number_for_each_kind(self):
        running, tried, absent = BOX["KINDS"]
        stage = {"counts": {running: [5, 5], tried: [2, 2], absent: [1, 1]}}
        self.globals(NOT_VISIBLE={"no core dump": "not visible"})
        self.assertEqual(BOX["summary"](BOX["total"]([stage, stage])),
                         f"10 of 10 facts {running}; 4 of 4 facts {tried}; 2 of 2 facts {absent}; no core dump: not visible")
        for kind in BOX["KINDS"]:
            short = {"counts": {**stage["counts"], kind: [0, 1]}}
            with self.assertRaises(Unsure):
                BOX["summary"](BOX["total"]([stage, short]))
        with self.assertRaisesRegex(Unsure, "nothing was seen"):
            BOX["summary"](BOX["total"]([]))
        self.assertIn("no core dump", BOX["LINUX_FACTS"])

    def box(self, linux, identities, facts=None, wrong=None):
        """check_box with every reader replaced, so that only its own judgement is left."""
        names = {role: {name: self.ANSWER[kind] for name, kind in needed.items()}
                 for role, needed in self.needed(linux).items()}
        if facts:
            facts(names)
        read = mock.Mock(side_effect=wrong or (lambda pid, runtime, role, *_: (names[role], 3)))
        answers = iter(identities)
        self.globals(LINUX=linux, find_boxed=lambda *_: ({ENGINE: 7, PROVIDER: 8}, Path("/w"), Path("/s")),
                     identity=lambda pid: next(answers), refused_paths=lambda *_: ({}, []),
                     linux_facts=read, macos_facts=read, linux_probe=lambda *_: {}, macos_probe=lambda *_: {})
        return BOX["check_box"](1, "/x", "a", "b")

    def needed(self, linux):
        with mock.patch.dict(BOX["check_box"].__globals__, {"LINUX": linux}):
            return {role: BOX["needed_facts"](role, True) for role in (ENGINE, PROVIDER)}

    def test_the_numbers_are_the_whole_list(self):
        for linux in (True, False):
            receipt = self.box(linux, [1] * 4)
            tries, needed = 0 if linux else 8, sum(map(len, self.needed(linux).values()))  # four for each process
            self.assertEqual(receipt["counts"], {BOX["RUNNING"]: [needed - tries] * 2, BOX["UNDER_RULES"]: [tries] * 2,
                                                 BOX["ABSENT"]: [0, 0]})

    def test_one_missing_fact_is_no_answer(self):
        for linux in (True, False):
            for role, needed in self.needed(linux).items():
                for name in needed:
                    with self.subTest(linux=linux, role=role, name=name), self.assertRaisesRegex(Unsure, "not seen: "):
                        self.box(linux, [1] * 4, facts=lambda names: names[role].pop(name))

    def test_a_process_that_changed_gives_no_answer_good_or_bad(self):
        for wrong in (None, BoxError("engine owns a child process")):
            with self.assertRaisesRegex(Unsure, "changed while it was read"):
                self.box(True, [1, 2], wrong=wrong)
        with self.assertRaisesRegex(BoxError, "owns a child process") as raised:
            self.box(True, [1, 1], wrong=BoxError("engine owns a child process"))
        self.assertNotIsInstance(raised.exception, Unsure)

    def test_an_unknown_process_is_not_skipped(self):
        for linux, broken in ((True, "sha256"), (False, "image_digest")):
            self.globals(LINUX=linux, linux_children=lambda _: [7], macos_children=lambda pid: [pid + 1],
                         is_key_keeper=lambda _: False, **{broken: mock.Mock(side_effect=PermissionError())})
            with self.assertRaises(PermissionError):
                BOX["find_boxed"](1, "a", "b")

    def test_a_home_has_one_key_keeper_that_nobody_reads(self):
        digests = {7: "a", 8: "b"}

        def sha256(path):
            pid = int(path.split("/")[2])
            if pid not in digests:
                raise PermissionError()
            return digests[pid]
        with tempfile.TemporaryDirectory() as folder:
            socket = Path(folder, "engine-bind-x/s/engine.sock")
            socket.parent.mkdir(parents=True)
            socket.touch()
            commands = {7: f"llama -m w --host {socket} ".encode(), 8: b""}
            for unread, names, seen in (([9], {9}, True), ([9, 10], {9, 10}, False), ([9], set(), False)):
                self.globals(LINUX=True, linux_children=lambda _: [9, 7, 8, *unread[1:]], sha256=sha256,
                             is_key_keeper=lambda pid: pid in names)
                read = Path.read_bytes
                with self.subTest(unread=unread, names=names), mock.patch.object(
                        Path, "read_bytes", lambda path: commands[int(path.parts[2])] if path.parts[1] == "proc" else read(path)):
                    if seen:
                        self.assertEqual(BOX["find_boxed"](1, "a", "b")[0], {ENGINE: 7, PROVIDER: 8})
                    else:
                        with self.assertRaises(PermissionError):
                            BOX["find_boxed"](1, "a", "b")

    def test_the_key_keeper_is_known_by_its_command(self):
        for command, keeper in ((b"/proc/self/exe\0__key-keeper\0", True), (b"llama\0-m\0__key-keeper\0", False),
                                (b"__key-keeper\0", False), (b"", False)):
            with mock.patch.object(Path, "read_bytes", return_value=command):
                self.assertEqual(BOX["is_key_keeper"](7), keeper)

    @unittest.skipUnless(sys.platform == "darwin", "the macOS kernel is asked")
    def test_the_kernels_reason_is_kept(self):
        child = subprocess.Popen(["/bin/sleep", "0"])
        child.wait()
        with self.assertRaises(ProcessLookupError):
            BOX["macos_executable"](child.pid)
        for number, error in ((1, PermissionError), (0, Unsure)):
            def refuses(*_):
                ctypes.set_errno(number)
                return 0
            with mock.patch.object(ctypes, "CDLL", return_value=mock.Mock(proc_pidpath=refuses)), \
                    self.assertRaises(error):
                BOX["image_digest"](7)

    def test_watchers_must_be_seen_and_must_end(self):
        parents = {7: 6, 8: 5}
        self.globals(LINUX=False, find_boxed=lambda *_: ({ENGINE: 7, PROVIDER: 8}, None, None),
                     macos_stat=lambda pid: {"parent": parents[pid]}, identity=lambda pid: {"start": pid},
                     socket_folders=lambda _: set(), macos_ps_environment=lambda _: [])
        server = mock.Mock(child=mock.Mock(pid=1))
        self.assertEqual(set(BOX["loaded"](server, "a", "b")[0]), {5, 6, 7, 8})
        self.globals(macos_ps_environment=lambda _: ["DIRHELPER_USER_DIR_SUFFIX=elastos-engine-aB3dE6"],
                     mac_cache=lambda: Path("/cache"))
        self.assertEqual({path.name for path in BOX["loaded"](server, "a", "b")[1]}, {"elastos-engine-aB3dE6"})
        parents[8] = 6
        with self.assertRaisesRegex(Unsure, "watchers were not seen"):
            BOX["loaded"](server, "a", "b")

    def test_a_watcher_that_stays_fails_the_stop(self):
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            (data / "provider-copies/one").mkdir(parents=True)
            server = mock.Mock(data=data)
            left = {7, 6}
            self.globals(loaded=lambda *_: ({7: 1, 6: 1}, set()), engine_processes=lambda _: ["x"] if 7 in left else [],
                         alive=lambda pid, _: pid in left)
            def end(*_):
                left.discard(7)
                (data / "provider-copies/one").rmdir()
            server.child.terminate.side_effect = end
            with self.assertRaisesRegex(BoxError, "a watcher outlived Home"):
                BOX["stop_clean"](server, "a", "b")

    def test_gone_is_what_the_system_says_not_a_failed_look(self):
        self.globals(identity=mock.Mock(side_effect=ProcessLookupError()))
        self.assertFalse(BOX["alive"](7, 1))
        self.globals(identity=mock.Mock(side_effect=PermissionError()))
        with self.assertRaises(PermissionError):
            BOX["alive"](7, 1)
        with self.assertRaises(Unsure):  # and waiting for it to go does not take that for gone, or for wrong
            BOX["wait_until"](lambda: not BOX["alive"](7, 1), "it stayed")
        with self.assertRaisesRegex(BoxError, "it stayed") as raised:
            BOX["wait_until"](lambda: False, "it stayed")
        self.assertNotIsInstance(raised.exception, Unsure)

    def test_a_missing_folder_never_passes_and_names_another_home_only_when_it_shows(self):
        for others, message in ((("own", "dead"), "another Home cleaned up first, repeat"),
                                (("own",), "the killed Runtime left no folder")):
            with self.subTest(message=message), tempfile.TemporaryDirectory() as folder:
                paths = {name: Path(folder) / name for name in ("own", "live", "dead")}
                for path in paths.values():
                    path.mkdir()
                self.globals(loaded=lambda *_: ({}, {paths["own"]}), time=mock.Mock(wraps=time, sleep=lambda _: None),
                             other_home_folder=lambda live: contextlib.nullcontext(paths["live" if live else "dead"]))
                server = mock.Mock()
                server.child.kill.side_effect = lambda: [paths[name].rmdir() for name in others]
                with self.assertRaisesRegex(Unsure, message):
                    BOX["kill_and_recover"](server, "a", "b")
                server.start.assert_not_called()

    def test_a_stop_without_a_loaded_engine_proves_nothing(self):
        server = mock.Mock(data=Path("/nonexistent"))
        self.globals(loaded=mock.Mock(side_effect=Unsure("engine and provider were not seen running together")))
        with self.assertRaisesRegex(Unsure, "not seen running"):
            BOX["stop_clean"](server, "a", "b")
        server.child.terminate.assert_not_called()

    def refuse(self, processes, watch=BOX["EngineWatch"], while_home_answers=lambda: None):
        server = mock.Mock(data=Path("/x"))
        server.call.return_value = (200, None)
        def finish(_):
            while_home_answers()
            return {"status": "failed", "error": "AppArmor refuses user namespaces"}
        server.finish.side_effect = finish
        self.globals(engine_processes=processes, EngineWatch=watch)
        return BOX["refuse_without_namespaces"](server)

    def test_a_refusal_counts_only_when_the_process_list_was_read(self):
        # The looks wait for each other here. How busy the machine is decides nothing.
        looks, go_on = threading.Semaphore(0), threading.Event()
        class Watch(BOX["EngineWatch"]):
            prompted = False
            def saw(self, after, before=float("inf")):
                if before != float("inf"):
                    return super().saw(after, before)
                go_on.set()
                deadline = time.monotonic() + 20
                while not super().saw(after):
                    if time.monotonic() > deadline:
                        return False
                    time.sleep(.001)
                if not self.prompted:
                    self.prompted = True  # the prompt comes next
                    go_on.clear()
                return True
        def seen(_):
            looks.release()
            time.sleep(.002)
            return []
        def until_one_whole_look():
            # The first look may have begun before the prompt. The second did not, and it has ended when the third is there.
            while looks.acquire(blocking=False):
                pass
            for _ in range(3):
                self.assertTrue(looks.acquire(timeout=20))
        receipt = self.refuse(seen, Watch, until_one_whole_look)
        self.assertEqual((receipt["counts"][BOX["ABSENT"]], receipt["names_apparmor"]), ([6, 6], True))
        with self.assertRaisesRegex(Unsure, "PermissionError|was not read"):
            self.refuse(mock.Mock(side_effect=PermissionError()))
        def held(_):
            go_on.wait(20)  # a look that began while Home answered ends only after the answer
            return []
        with self.assertRaisesRegex(Unsure, "not seen: no engine while Home answered"):
            self.refuse(held, Watch)
        with self.assertRaisesRegex(BoxError, "an engine ran without"):
            self.refuse(mock.Mock(side_effect=[[], [], ["llama"]] + [[]] * 9999), Watch)


@unittest.skipUnless(sys.platform == "darwin", "Seatbelt rules are the macOS question")
class LiveRules(unittest.TestCase):
    """Rules that open a little are caught by trying, where asking macOS misses them."""
    CLOSED = "(version 1)(deny default)(deny network*)(allow file-read*)(allow sysctl-read)"

    def test_each_opening_is_caught(self):
        self.assertEqual(set(BOX["macos_try_rules"](self.CLOSED, ENGINE).values()), {BOX["REFUSED_RULES"]})
        for rule, message in (("(allow network-outbound (remote ip))", "connect to an address"),
                              ("(allow network-outbound (remote unix-socket))", "Unix socket"),
                              ("(allow signal)", "signal another process"),
                              ("(allow signal (target pgrp))", "signal another process"),
                              ("(allow process-fork)", "start another process")):
            with self.subTest(rule=rule), self.assertRaisesRegex(BoxError, "engine can .*" + message):
                BOX["macos_try_rules"](self.CLOSED + rule, ENGINE)

    def test_rules_that_name_a_path_need_it(self):
        named = self.CLOSED + '(allow process-exec (literal (param "PROGRAM")))'
        self.assertEqual(set(BOX["macos_try_rules"](named, ENGINE, ["PROGRAM", "/bin/cat"]).values()), {BOX["REFUSED_RULES"]})
        with self.assertRaisesRegex(Unsure, "could not be tried"):
            BOX["macos_try_rules"](named, ENGINE)

    def test_the_rules_come_from_the_watchers_start_data(self):
        data = json.dumps([5, 6, 7, [list(b"-p"), list(self.CLOSED.encode()), list(b"/engine")], "(watcher rules)"])
        with mock.patch.object(subprocess, "check_output", return_value=f"/copy/provider ELASTOS_CHILD_WATCH={data} A=b\n"):
            self.assertEqual(BOX["macos_live_rules"](2), self.CLOSED)
        with mock.patch.object(subprocess, "check_output", return_value="/copy/provider\n"), \
                self.assertRaisesRegex(BoxError, "not readable"):
            BOX["macos_live_rules"](2)


class LiveAnswers(unittest.TestCase):
    """The live question must say "open" for a process that has no box."""
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.folder = Path(os.path.realpath(self.temporary.name))
        self.file = self.folder / "file"
        self.file.write_text("x")
        self.child = subprocess.Popen([sys.executable, "-c", "import time; print(1, flush=True); time.sleep(60)"],
                                      stdout=subprocess.PIPE)
        self.addCleanup(self.child.stdout.close)
        self.addCleanup(self.child.wait)
        self.addCleanup(self.child.kill)
        self.child.stdout.readline()

    def test_unboxed_process_fails_the_probe(self):
        if BOX["LINUX"]:
            probe = BOX["linux_probe"]
        elif sys.platform == "darwin":
            probe = BOX["macos_probe"]
        else:
            self.skipTest("no live question on this system")
        with self.assertRaisesRegex(BoxError, "can open the file"):
            probe(self.child.pid, ENGINE, {"its model file": self.file}, {"the file": self.file}, self.folder)
        with self.assertRaisesRegex(BoxError, "can write in the Home folder"):
            probe(self.child.pid, ENGINE, {"its model file": self.file},
                  {}, self.folder)
        self.assertIsNone(self.child.poll())

    @unittest.skipUnless(BOX["LINUX"], "ptrace is the Linux question")
    def test_calls_answer_and_leave_the_process_as_it_was(self):
        with BOX["LiveCalls"](self.child.pid) as live:
            self.assertEqual(live.opens(self.folder / "absent"), -2)
            self.assertGreaterEqual(live.opens(self.file), 0)
            made = live.call("socket", socket.AF_INET, socket.SOCK_STREAM, 0)
            self.assertGreaterEqual(made, 0)
            self.assertEqual(live.call("close", made), 0)
            self.file.chmod(0o700)
            self.assertEqual(live.call("execve", bytes(self.file), 0, 0), -8)  # ENOEXEC: not refused
            self.assertEqual(live.call("clone", 0x800, 0, 0, 0, 0), -22)
            self.assertEqual(live.call("kill", os.getpid(), 0), 0)
        time.sleep(.2)
        self.assertIsNone(self.child.poll())


class Answer(unittest.TestCase):
    """The box counts only when it was read while an answer grew, with a real reply in the end."""
    DONE = {"status": "completed", "output": {"schema": "elastos.model.output.text/v1", "text": "OK"}}

    def test_only_the_prompt_that_was_sent_counts(self):
        # Run B grows, run A has no words yet.
        journal = {"A": (True, 0), "B": (True, 1)}
        with mock.patch.dict(BOX["during_an_answer"].__globals__, {"answers": lambda _: dict(journal)}):
            looks = iter([False] * 3 + [True])
            read = mock.Mock()
            with self.assertRaisesRegex(Unsure, "no answer was growing"):
                BOX["during_an_answer"](Path("/x"), read, "A", lambda: next(looks))
            read.assert_not_called()

    def during(self, *journal):
        """`journal` is what each look at it finds; None stands for the reading of the box."""
        states, reads = iter(journal), []
        def found(_):
            state = next(states)
            self.assertIsNotNone(state, "the box was not read yet")
            return state
        def read():
            reads.append(1)
            self.assertIsNone(next(states), "the box was read too early")
            return "receipt"
        with mock.patch.dict(BOX["during_an_answer"].__globals__, {"answers": found}):
            return BOX["during_an_answer"](Path("/x"), read)

    def test_the_answer_must_have_begun_and_go_on(self):
        loading, one, two = {"r": (True, 0)}, {"r": (True, 1)}, {"r": (True, 2)}
        ended, more = {"r": (False, 1)}, {"r": (False, 2)}
        # A warm engine and a prompt that only counts as running. Its box is not read yet.
        self.assertEqual(self.during(loading, loading, one, one, None, one, one, two), "receipt")
        self.assertEqual(self.during(one, one, None, one, more), "receipt")  # the last words came after the reading
        for journal, message in (((ended,), "no answer was growing"),
                                 ((loading, {"r": (False, 0)}), "no answer was growing"),
                                 ((one, one, None, more), "ended before the box was read"),
                                 ((one, one, None, one, ended), "did not grow"),
                                 ((one, one, None, {"r": (False, 1), "s": (True, 3)}), "ended before the box was read")):
            with self.subTest(message=message), self.assertRaisesRegex(Unsure, message):
                self.during(*journal)

    def answer(self, readings, terminal=None, first=None):
        """`first` is what the first look at each prompt finds: None while it runs."""
        readings, states = iter(readings), []
        server = mock.Mock(child=mock.Mock(pid=1), data=Path("/x"))
        server.send.side_effect = lambda _: states.append(iter([first, self.DONE, self.DONE])) or f"run-{len(states)}"
        server.state.side_effect = lambda _: next(states[-1])
        server.finish.return_value = terminal or self.DONE
        def during(data, read, run, given_up):
            self.assertEqual(run, f"run-{len(states)}")
            reading = next(readings)
            if isinstance(reading, Exception):
                raise reading
            return read()
        check = mock.Mock(side_effect=lambda *_, **__: {"counts": dict.fromkeys(BOX["KINDS"], [3, 3])})
        with mock.patch.dict(BOX["answer"].__globals__, {"check_box": check, "during_an_answer": during}):
            try:
                return BOX["answer"](server, "a", "b")
            finally:
                # This Home is staged here, so no question may be left out.
                self.assertTrue(all(call.kwargs == {"complete": True} for call in check.call_args_list))

    def test_a_prompt_without_a_reading_is_followed_by_another(self):
        seen = self.answer(["read"])
        self.assertEqual((seen["prompts"], seen["counts"][BOX["RUNNING"]]), (1, [6, 6]))
        self.assertEqual(self.answer([Unsure("early"), "read"])["prompts"], 2)
        with self.assertRaisesRegex(Unsure, "while an answer grew: PermissionError|did not answer: PermissionError"):
            self.answer([PermissionError()] * BOX["PROMPTS"])
        with self.assertRaisesRegex(BoxError, "open box"):
            self.answer([BoxError("open box")])

    def test_a_check_after_the_prompt_never_counts(self):
        # Every prompt has ended before the first look at it, though a reading could be had.
        with self.assertRaisesRegex(Unsure, "while an answer grew: no answer was growing"):
            self.answer(["read"] * BOX["PROMPTS"], first=self.DONE)

    def test_a_home_that_stops_or_stalls_mid_answer_ends_the_wait(self):
        # Its journal says "running" for ever.
        for stopped, states, seconds, error in ((1, [None, ConnectionRefusedError()], 60, ConnectionRefusedError),
                                                (None, [None] * 99, .05, Unsure)):
            server = mock.Mock(data=Path("/x"))
            server.send.return_value, server.state.side_effect = "A", states
            server.child.poll.return_value = stopped
            server.finish.side_effect = Unsure("the reply did not finish")
            began = time.monotonic()
            with self.subTest(stopped=stopped), mock.patch.dict(BOX["answer"].__globals__, {
                    "answers": lambda _: {"A": (True, 1)}, "REPLY_SECONDS": seconds, "check_box": mock.Mock()}), \
                    self.assertRaises(error):
                BOX["answer"](server, "a", "b")
            self.assertLess(time.monotonic() - began, 10)

    def test_the_reply_must_have_words(self):
        for output in ({}, {"schema": "elastos.model.output.text/v1", "text": " " * 200},
                       {"schema": "other/v1", "text": "words"}, None):
            with self.subTest(output=output), self.assertRaisesRegex(BoxError, "the reply is empty"):
                self.answer(["read"], {"status": "completed", "output": output})
        with self.assertRaisesRegex(BoxError, "did not complete"):
            self.answer(["read"], {"status": "failed"})


@unittest.skipUnless(BOX["LINUX"], "ptrace is the Linux question")
class BlockedCalls(unittest.TestCase):
    """A process waiting in the kernel goes on with the same wait after it was asked."""
    WAITS = {
        "read": "data = os.read(0, 9)",
        "accept": "c, _ = s.accept(); data = c.recv(9)",
        "poll": "p = select.poll(); p.register(0, select.POLLIN); assert p.poll() == [(0, select.POLLIN)]; data = os.read(0, 9)",
        "epoll": "e = select.epoll(); e.register(0, select.EPOLLIN); assert e.poll() == [(0, select.EPOLLIN)]; data = os.read(0, 9)",
    }

    def test_each_wait_ends_with_its_own_answer(self):
        for name, wait in self.WAITS.items():
            with self.subTest(wait=name), tempfile.TemporaryDirectory() as folder:
                path = folder + "/s"
                program = ("import os, select, socket, sys\ns = socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); s.listen(1)\n"
                           f"print('ready', flush=True)\n{wait}\nprint('got', data.decode(), flush=True)\n")
                child = subprocess.Popen([sys.executable, "-c", program, path], stdin=subprocess.PIPE,
                                         stdout=subprocess.PIPE, text=True)
                try:
                    self.assertEqual(child.stdout.readline(), "ready\n")
                    time.sleep(.2)
                    for _ in range(3):
                        with BOX["LiveCalls"](child.pid) as live:
                            # The last call leaves -1 and 0x4206 as the kernel's most recent first arguments.
                            self.assertEqual(live.call("ptrace", 0x4206, 2 ** 30, 0, 0), -3)
                            self.assertEqual(live.call("connect", -1, 0, 0), -9)
                        time.sleep(.05)
                    self.assertIsNone(child.poll())
                    if name == "accept":
                        with socket.socket(socket.AF_UNIX) as client:
                            client.connect(path)
                            client.sendall(b"hello")
                            self.assertEqual(child.stdout.readline(), "got hello\n")
                    else:
                        child.stdin.write("hello")
                        child.stdin.flush()
                        self.assertEqual(child.stdout.readline(), "got hello\n")
                    self.assertEqual(child.wait(10), 0)
                finally:
                    child.kill()
                    child.wait()
                    child.stdin.close()
                    child.stdout.close()


class Observer(unittest.TestCase):
    """The journey's observer keeps looking until there is an answer, good or bad."""
    def watch(self, readings):
        base = self.temporary()
        held = {base / "engine-bind-abc123", base / "em-abc123"}
        for folder in held:
            folder.mkdir()
        observer = BOX["BoxObserver"](mock.Mock(pid=1), base, "a", "b", done=base / "done")
        observer.stop = mock.Mock()
        observer.stop.wait.side_effect = [False] * len(readings) + [True]
        readings = iter(readings)
        def during(_data, read, given_up):
            reading = next(readings)
            if isinstance(reading, Exception):
                raise reading
            return read()
        with mock.patch.dict(BOX["BoxObserver"].watch.__globals__, {
                "during_an_answer": during, "check_box": lambda *_: {"engine": {}}, "socket_folders": lambda _: held}):
            observer.watch()
        return observer, held

    def temporary(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        return Path(folder.name)

    def test_only_a_reading_passes_and_only_an_answer_ends_the_looking(self):
        early, gone = Unsure("the answer ended before the box was read"), ProcessLookupError("gone")
        idle = Unsure("no answer was growing")
        for readings, status, why, done in (
                (["read"], "passed", None, True),
                ([early, gone, KeyError(7), StopIteration(), "read"], "passed", None, True),
                ([Unsure("engine changed while it was read"), "read"], "passed", None, True),
                ([BoxError("open box"), "read"], "failed", "open box", True),
                ([early, idle], "failed", str(early), False),
                ([gone], "failed", "the system did not answer: ProcessLookupError", False),
                ([], "failed", str(idle), False)):
            with self.subTest(readings=readings):
                observer = self.watch(readings)[0]
                result = observer.result()
                self.assertEqual((result["status"], result.get("reason"), observer.done.exists()), (status, why, done))

    def test_a_folder_left_after_stop_is_not_clean(self):
        observer, held = self.watch(["read"])
        engine, broker = sorted(held, key=lambda folder: folder.name, reverse=True)
        self.assertFalse(observer.cleared())
        engine.rmdir()
        self.assertFalse(observer.cleared(), "a broker folder alone still counts")
        broker.rmdir()
        self.assertTrue(observer.cleared())
        copies = observer.data / "provider-copies"
        copies.mkdir()
        self.assertTrue(observer.cleared())
        (copies / "left").write_text("x")
        self.assertFalse(observer.cleared(), "a file left behind counts too")

    def test_without_folders_nothing_is_known_to_be_gone(self):
        self.assertFalse(self.watch([])[0].cleared())
        names = [f"/private/tmp/{name}-abc123/.copy-live.lock" for name in ("engine-bind", "em")]
        for held, good in ((names, True), (names[:1], False), ([], False)):
            with mock.patch.dict(BOX["socket_folders"].__globals__, {"LINUX": False, "macos_listed": lambda _: [
                    {"name": name} for name in held]}):
                if good:
                    self.assertEqual(len(BOX["socket_folders"](1)), 2)
                else:
                    with self.assertRaisesRegex(Unsure, "not readable"):
                        BOX["socket_folders"](1)

    def test_the_journal_says_how_far_each_answer_is(self):
        data = self.temporary()
        runs = data / "providers/model-provider/journal/runs"
        runs.mkdir(parents=True)
        words = [{"kind": "dispatched"}, {"kind": "text_delta"}, {"kind": "text_delta"}]
        for name, status, events in (("sha256-1.json", "running", words), ("sha256-2.json", "completed", words[:1]),
                                     (".tmp", "running", words)):
            (runs / name).write_text(json.dumps({"run_id": name[7:8], "status": status, "events": events}))
        self.assertEqual(BOX["answers"](data), {"1": (True, 2), "2": (False, 0)})
        (runs / "sha256-3.json").write_text("{")
        with self.assertRaises(ValueError):
            BOX["answers"](data)

    def test_another_homes_folder_has_the_shape_recovery_looks_for(self):
        # checked_executable.rs `recover_directories`: six ASCII letters or digits, 0700, a 0600 lock.
        source = (ROOT / "elastos/crates/elastos-runtime/src/provider/checked_executable.rs").read_text()
        self.assertIn("suffix.len() != 6 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric())", source)
        for live in (True, False):
            with BOX["other_home_folder"](live) as folder:
                self.assertRegex(folder.name, r"\Aengine-bind-[A-Za-z0-9]{6}\Z")
                self.assertEqual(folder.stat().st_mode & 0o7777, 0o700)
                self.assertEqual((folder / ".copy-live.lock").stat().st_mode & 0o7777, 0o600)
                with open(folder / ".copy-live.lock", "rb") as lock:
                    if live:
                        with self.assertRaises(BlockingIOError):
                            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    else:
                        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.assertFalse(folder.exists())


class Record(unittest.TestCase):
    def test_a_folder_that_cannot_be_deleted_takes_no_result_with_it(self):
        with tempfile.TemporaryDirectory(dir="/tmp") as folder:
            out = Path(folder, "record.json")
            words = ["box", "--binaries", folder, "--engine", folder, "--model", folder, "--home", f"{folder}/h",
                     "--remove-home", "--out", str(out)]
            before = os.umask(0o022)
            self.addCleanup(os.umask, before)
            with mock.patch.object(sys, "argv", words), mock.patch.object(os, "chmod", side_effect=PermissionError), \
                    mock.patch.dict(BOX["main"].__globals__, stage=mock.Mock(side_effect=BoxError("no program"))), \
                    self.assertRaises(PermissionError):
                BOX["main"]()
            self.assertEqual(json.loads(out.read_text())["status"], "failed")


class Wiring(unittest.TestCase):
    def test_installed_journeys_require_the_box(self):
        journey = (ROOT / "scripts/ci-installed-journeys.py").read_text()
        self.assertIn('BOX["BoxObserver"](child, data', journey)
        self.assertIn('raise RuntimeError("installed engine box proof is incomplete', journey)
        shell = (ROOT / "scripts/ci-installed-journeys.sh").read_text()
        self.assertEqual(shell.count('"engine_box"'), 2)

    def test_the_macos_core_limit_row_runs(self):
        darwin = (ROOT / "scripts/helper-fence-rows.sh").read_text().split("  Darwin)\n", 1)[1].split("  Linux)\n", 1)[0]
        self.assertIn("provider::engine_owner::tests::confined_engine_runs_with_root_cwd_and_zero_core_limit\n", darwin)

    def test_documents_state_the_box(self):
        for name in ("CAPSULE_MODEL", "CAPSULE_AUTHORING", "INSTALL"):
            text = (ROOT / f"docs/{name}.md").read_text()
            self.assertFalse("model provider is partly confined" in text, name)


class ReleaseApps(unittest.TestCase):
    """Paths 8 and 14 lay out Assistant and Library as a release packs them."""

    def setUp(self):
        self.paths = ROOT / "scripts/v3-acceptance"
        sys.path.insert(0, str(self.paths))
        self.addCleanup(sys.path.remove, str(self.paths))
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.data = Path(temporary.name)
        (self.data / "components.json").write_text('{"external": {}}')
        (self.data / "capsules").mkdir()
        self.home = mock.Mock(data=self.data)
        self.packed = []
        import people_app
        import release_apps
        for module, name, stand_in in ((release_apps, "install", self.pack), (people_app, "lay_out", lambda home: None)):
            patched = mock.patch.object(module, name, stand_in)
            patched.start()
            self.addCleanup(patched.stop)
        self.engine = mock.Mock(add_engine=self.add_engine)

    def pack(self, home, names):
        place = home.data / "components.json"
        installed = json.loads(place.read_text())
        for name in names:
            self.packed.append(name)
            installed["external"][name] = {"install_path": f"capsules/{name}"}
        place.write_text(json.dumps(installed))

    def add_engine(self, data, archive, model):
        config = data / "providers/model-provider/config.json"
        config.parent.mkdir(parents=True)
        config.write_text(json.dumps({"offers": [{"adapter": {"settings": {}}}]}))
        return {"install_path": "bin/llama-server"}, {}

    def helpers(self, number):
        source = next(self.paths.glob(f"path-{number:02}-*.py"))
        found = {"__name__": source.stem, "__file__": str(source)}
        exec(compile(source.read_text().split("\nwith Case(")[0], str(source), "exec"), found)
        return found

    def rows(self):
        return set(json.loads((self.data / "components.json").read_text())["external"])

    def test_path_14_packs_assistant(self):
        fourteen = self.helpers(14)
        fourteen.update(box=self.engine, given=lambda *asked: self.data, pinned_engine=lambda: "")
        fourteen["add_engine"](self.home, {})
        self.assertEqual(self.packed, ["assistant"])
        self.assertEqual(self.rows(), {"llama-server", "assistant"})

    def test_path_8_packs_library_and_assistant(self):
        eight = self.helpers(8)
        eight.update(script=lambda name: self.engine, engine_inputs=lambda: [self.data, self.data])
        eight["with_library"](self.home)
        eight["with_model"](self.home)
        self.assertEqual(self.packed, ["library", "assistant"])
        self.assertEqual(self.rows(), {"library", "llama-server", "assistant"})

    def test_the_admin_half_of_path_8_packs_library(self):
        import admin_limits
        admin_limits.with_library(self.home)
        self.assertEqual(self.packed, ["library"])


if __name__ == "__main__":
    unittest.main()
