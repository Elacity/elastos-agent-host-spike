#!/usr/bin/env python3
"""The box checks refuse each opened box, on every host, without an engine."""
import json
import os
import runpy
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
BOX = runpy.run_path(str(ROOT / "scripts/installed-engine-box.py"))
ENGINE, PROVIDER, BoxError = BOX["ENGINE"], BOX["PROVIDER"], BOX["BoxError"]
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
        self.process(20, 10, "engine", net="net:[2]", user="user:[2]")

    def process(self, pid, parent, binary, net, user):
        folder = self.proc / str(pid)
        for name in ("fd", "ns", "net"):
            (folder / name).mkdir(parents=True)
        fields = ["S", str(parent)] + ["0"] * 17 + ["77"]
        (folder / "stat").write_text(f"{pid} (llama (x) server) " + " ".join(fields))
        (folder / "exe").write_text(binary)
        (folder / "status").write_text(STATUS)
        (folder / "limits").write_text(LIMITS.format(0, 0))
        (folder / "environ").write_bytes(b"LD_LIBRARY_PATH=" + os.fsencode(str(self.libraries)) + b"\0")
        (folder / "net/unix").write_text("Num RefCount Protocol Flags Type St Inode Path\n0: 2 0 0 1 1 555 /s\n")
        (folder / "ns/net").symlink_to(net)
        (folder / "ns/user").symlink_to(user)
        (folder / "cwd").symlink_to("/")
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
        self.assertNotIn(str(self.data), json.dumps(self.facts()))

    def test_each_opened_box_is_refused(self):
        engine = self.proc / "20"
        rows = [
            ("status", STATUS.replace("Seccomp:\t2", "Seccomp:\t0"), "no system-call filter"),
            ("status", STATUS.replace("NoNewPrivs:\t1", "NoNewPrivs:\t0"), "gain privileges"),
            ("status", STATUS.replace("0000000000000000", "0000000000200000"), "capability"),
            ("limits", LIMITS.format(0, "unlimited"), "core dump"),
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
            ("cwd", "/home", "outside the root folder"),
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

    def test_lineage(self):
        rows = {1: {"parent": 0}, 2: {"parent": 1}, 3: {"parent": 2, "command": "llama"}}
        for runtime, message in ((9, "not started by the Runtime's watcher"), (1, "owns a child process")):
            rows[4] = {"parent": 3}
            with self.assertRaisesRegex(BoxError, message):
                BOX["macos_facts"](3, runtime, ENGINE, self.DATA, self.WEIGHT, self.BOUND, rows)

    def test_environment_is_what_follows_the_command(self):
        self.assertEqual(BOX["macos_environment"]("llama --x", "llama --x"), [])
        entries = BOX["macos_environment"]("llama --x HOME=/Users/x", "llama --x")
        with self.assertRaisesRegex(BoxError, "not given"):
            BOX["check_environment"](entries, ENGINE, self.DATA)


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
    """The box counts only when it was read during a prompt with a real reply."""
    DONE = {"status": "completed", "output": {"schema": "elastos.model.output.text/v1", "text": "OK"}}

    def answer(self, states, terminal=None):
        states = iter(states)
        server = mock.Mock(child=mock.Mock(pid=1), data=Path("/x"))
        server.state.side_effect = lambda _: next(states)
        server.finish.return_value = terminal or self.DONE
        with mock.patch.dict(BOX["answer"].__globals__, {"check_box": lambda *_: {"engine": {}}}):
            return BOX["answer"](server, "a", "b")

    def test_a_check_during_the_prompt_counts(self):
        self.assertEqual(self.answer([None])["prompts"], 1)
        self.assertEqual(self.answer([self.DONE, None])["prompts"], 2)

    def test_a_check_after_the_prompt_never_counts(self):
        with self.assertRaisesRegex(BoxError, "while a prompt was going on"):
            self.answer([self.DONE] * BOX["PROMPTS"])

    def test_the_reply_must_have_words(self):
        for output in ({}, {"schema": "elastos.model.output.text/v1", "text": " " * 200},
                       {"schema": "other/v1", "text": "words"}, None):
            with self.subTest(output=output), self.assertRaisesRegex(BoxError, "the reply is empty"):
                self.answer([None], {"status": "completed", "output": output})
        with self.assertRaisesRegex(BoxError, "did not complete"):
            self.answer([None], {"status": "failed"})


class Wiring(unittest.TestCase):
    def test_installed_journeys_require_the_box(self):
        journey = (ROOT / "scripts/ci-installed-journeys.py").read_text()
        self.assertIn('BOX["BoxObserver"](child, data', journey)
        self.assertIn('raise RuntimeError("installed engine box proof is incomplete', journey)
        shell = (ROOT / "scripts/ci-installed-journeys.sh").read_text()
        self.assertEqual(shell.count('"engine_box"'), 2)

    def test_documents_state_the_box(self):
        for name in ("CAPSULE_MODEL", "CAPSULE_AUTHORING", "INSTALL"):
            text = (ROOT / f"docs/{name}.md").read_text()
            self.assertFalse("model provider is partly confined" in text, name)


if __name__ == "__main__":
    unittest.main()
