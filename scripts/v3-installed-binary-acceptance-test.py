#!/usr/bin/env python3
"""The installed-program table must never turn a missing, silent, broken or hanging test into a PASS, nor
give a PASS that the installed program did not earn."""
import ast
import base64
import builtins
import contextlib
import fcntl
import hashlib
import http.server
import importlib.util
import io
import itertools
import json
import os
import re
import runpy
import shutil
import socket
import subprocess
import symtable
import sys
import tarfile
import tempfile
import threading
import time
import unittest
from unittest import mock
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCE = HERE / "v3-acceptance"
own_port = runpy.run_path(str(HERE / "fixture_port.py"))["own_port"]
# A test that installs a stand-in program: these tests are about the runner, not about the product.
USE = """import os, shutil, subprocess, sys, time
from pathlib import Path
from v3home import Case, NotConnected
def install(case, program="elastos"):
    home = case.home()
    home.elastos.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(Path(os.environ["V3_BIN"]) / program, home.elastos)
    return home
"""
CHECK = USE + 'with Case("CC-4") as c:\n with c.check("CC-4") as proven:\n  '
RAN = CHECK + 'install(c).run("version")\n  '
# A stand-in for the installed program: a Home that answers, and an update controller that runs it for a person.
# The files "alone" and "beside" in the Home's folder make it do without the controller, or without this Home's port.
# "crashes" makes it write down a crash, "leaves" makes it leave a program behind, and "stubborn" makes it go on when told to stop.
PROGRAM = """#!{python}
import http.server, os, signal, socket, subprocess, sys
from pathlib import Path
words = sys.argv[1:]
if Path("ends").exists(): sys.exit("Error: it does not want to")
if Path("taken").exists():
    port = Path("port").read_text()
    sys.exit(f"Error: Port {port} is in use, perhaps by another Home on this computer." if words[0] == "home"
             else f"Error: Home cannot start because another program is using port {port};")
if words == ["home", "--browser", "--no-open"] and not Path("alone").exists():
    child = subprocess.Popen([sys.executable, __file__, "home", "--browser"], preexec_fn=lambda: os.setpgid(0, 0))
    signal.signal(signal.SIGTERM, lambda *_: child.terminate())
    Path("update-words").write_text("the controller")
    sys.exit(child.wait())
class Server(http.server.HTTPServer):
    address_family = socket.AF_INET
class Answer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.end_headers(); self.wfile.write(b"fine")
    log_message = lambda *_: None
if Path("crashes").exists(): print("thread 'main' panicked at src/main.rs:1:1:\\nit went wrong", flush=True)
if Path("leaves").exists(): subprocess.Popen(["/bin/sleep", "61"], start_new_session=True)
if Path("stubborn").exists(): signal.signal(signal.SIGTERM, signal.SIG_IGN)
port = int(words[2].rsplit(":", 1)[1]) if words[0] == "gateway" else int(Path(os.environ["HOME"], "port").read_text())
Server(("127.0.0.1", port), Answer).serve_forever()
"""
# A stand-in for a Home: what its launcher shows, and what it answers when an app is opened.
LAUNCHER = RAN + """home = c.homes[0]; home.port = 1
  home.opened.add("open-before")
  home.ok = lambda path, *_: dict(targets={shown}) if path.endswith("summary") else {opened}
  home.open_from_launcher("app", "bafy")
  proven("opened")
"""


class PortTest(unittest.TestCase):
    def test_a_machine_without_ipv6_still_answers_whether_the_port_is_free(self):
        place = Path(__file__).resolve().parent / "v3-acceptance/v3home.py"
        spec = importlib.util.spec_from_file_location("v3home_port", place)
        v3home = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(v3home)
        real = socket.socket

        def only_ipv4(family=socket.AF_INET, *rest, **named):
            if family == socket.AF_INET6:
                raise OSError(97, "Address family not supported by protocol")
            return real(family, *rest, **named)

        with real() as held:
            port = own_port()  # also after the end of `held` nobody else is given it
            held.bind(("127.0.0.1", port))
            held.listen()
            with mock.patch.object(socket, "socket", only_ipv4):
                self.assertFalse(v3home.port_is_free(port))
        with mock.patch.object(socket, "socket", only_ipv4):
            self.assertTrue(v3home.port_is_free(port))


class MarketTest(unittest.TestCase):
    """The chain that path 22 buys on. It has to be as strict as a real one, or a wrong payment would pass there."""
    PRICE = 10**16

    def setUp(self):
        spec = importlib.util.spec_from_file_location("local_market", SOURCE / "local_market.py")
        self.of = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.of)

        class Chain:
            def __init__(self):
                self.holders, self.wrong, self.height = set(), [], 1
                self.new_block()

            def new_block(self):
                self.height += 1
                self.block = {"number": hex(self.height), "hash": f"0x{self.height:064x}"}

            def answer(self, query):
                self.wrong.append(query)
                return {"error": {"code": -32601, "message": "not here"}}

        self.chain = self.of.market({"LocalChain": Chain, "GATEWAY": "0x" + "01" * 20, "CONTRACT": "0x" + "ab" * 20}, 7, self.PRICE)
        self.buyer = "0x7e5f4552091a69125d5dfcb7b8c2659029395bdf"  # the address of key number 1

    def signed(self, nonce=0, to="01" * 20, value=PRICE, data=None, chain=8453):
        """What Wallet signs for key number 1."""
        of, once = self.of, 12345
        parts = [nonce, of.GAS_PRICE, of.GAS, bytes.fromhex(to), value, bytes.fromhex((data or self.chain.buy)[2:])]
        digest = int.from_bytes(of.keccak256(of.rlp([*parts, chain, 0, 0])), "big")
        r, y = of.times(of.G, once)
        s = pow(once, -1, of.N) * (digest + r) % of.N
        return "0x" + of.rlp([*parts, 35 + 2 * chain + y % 2, r, s]).hex()

    def ask(self, method, *params):
        return self.chain.answer({"id": 1, "method": method, "params": list(params)})

    def test_it_reads_the_example_of_the_standard(self):
        # The one signed payment that EIP-155 prints in full.
        raw = bytes.fromhex("f86c098504a817c800825208943535353535353535353535353535353535353535880de0b6b3a76400008025"
                            "a028ef61340bd939bc2195fe537567866003e1a15d3c71ff63e1590620aa636276"
                            "a067cbe9d8997f761aecb703304b3800ccf555c9f3dc64214b297fb1966a3b6d83")
        self.assertEqual(self.of.signer(raw), ("0x9d8a62f656a8d1615c1294fd71e9cfb3e4855a4f", 1))
        self.assertNotEqual(self.of.signer(raw[:20] + b"\x36" + raw[21:])[0], "0x9d8a62f656a8d1615c1294fd71e9cfb3e4855a4f")

    def test_a_payment_counts_once_and_only_in_a_block(self):
        chain, fee = self.chain, self.of.FEE
        self.assertIn("insufficient funds", self.ask("eth_sendRawTransaction", self.signed())["error"]["message"])
        self.assertEqual((chain.payments(), chain.wrong), (0, []))
        chain.money[self.buyer] = 3 * self.PRICE
        paid = self.ask("eth_sendRawTransaction", self.signed())["result"]
        self.assertEqual((chain.payments(), chain.holders, chain.money[self.buyer]), (1, set(), 3 * self.PRICE))
        self.assertIsNone(self.ask("eth_getTransactionReceipt", paid)["result"])
        self.assertEqual(self.ask("eth_getTransactionCount", self.buyer, "pending")["result"], "0x1")
        chain.new_block()
        self.assertEqual(self.ask("eth_getTransactionReceipt", paid)["result"]["status"], "0x1")
        self.assertEqual((chain.holders, chain.money[self.buyer]), ({(self.buyer, 7)}, 2 * self.PRICE - fee))
        # The same signed bytes again are refused, and seen by the test.
        self.assertIn("error", self.ask("eth_sendRawTransaction", self.signed()))
        self.assertEqual((chain.payments(), len(chain.wrong)), (1, 1))

    def test_a_wrong_payment_buys_nothing(self):
        for name, wrong in {"another price": {"value": 1}, "another contract": {"to": "02" * 20},
                            "another item": {"data": "0xf7580ad9" + "00" * 160}}.items():
            with self.subTest(name):
                self.setUp()
                self.chain.money[self.buyer] = 3 * self.PRICE
                paid = self.ask("eth_sendRawTransaction", self.signed(**wrong))["result"]
                self.chain.new_block()
                self.assertEqual(self.ask("eth_getTransactionReceipt", paid)["result"]["status"], "0x0")
                self.assertEqual((self.chain.holders, self.chain.money[self.buyer]), (set(), 3 * self.PRICE - self.of.FEE))
        self.assertIn("error", self.ask("eth_sendRawTransaction", self.signed(nonce=1, chain=1)))
        self.assertEqual(len(self.chain.wrong), 1)


class TableTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.tests = self.root / "tests"
        self.tests.mkdir()
        self.private = self.root / "private.txt"
        (self.root / "tree").mkdir()
        (self.root / "tree/rust-toolchain.toml").write_text('channel = "1.95.0"\n')
        self.git("init", "-q")
        self.commit = self.save()
        # The runner from a folder of its own, so that local changes in this checkout do not colour the results.
        self.run_py = self.root / "harness/scripts/v3-acceptance/run.py"
        shutil.copytree(SOURCE, self.run_py.parent, ignore=shutil.ignore_patterns("__pycache__"))
        for name in ("v3-installed-binary-acceptance.sh", "fixture_port.py"):
            shutil.copy2(HERE / name, self.run_py.parent.parent)
        for name in ("elastos", "other"):
            (self.root / name).write_text(f'#!/bin/sh\n# {name}\n[ "$1" = crash ] && kill -SEGV $$\necho "$1"\n')
            (self.root / name).chmod(0o755)

    def git(self, *args, tree=None):
        return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-C",
                               str(tree or self.root / "tree"), *args], check=True, capture_output=True,
                              text=True).stdout.strip()

    def save(self, tree=None):
        self.git("add", ".", tree=tree)
        self.git("commit", "-qm", "saved", tree=tree)
        return self.git("rev-parse", "HEAD", tree=tree)

    def table(self, files, *options, seconds=60, extra=None):
        for name, text in files.items():
            (self.tests / name).write_text(text)
        env = dict(os.environ, V3_BIN=str(self.root), RUNNER_TEMP=str(self.root), V3_TREE=str(self.root / "tree"),
                   V3_BUILT="1", V3_PATH_SECONDS=str(seconds))
        for name in ("GITHUB_STEP_SUMMARY", "CI", "GITHUB_ACTIONS", "V3_COMMIT"):
            env.pop(name, None)
        env.update(extra or {})
        # The script asks this before the build.
        env.setdefault("V3_COMMIT", subprocess.run([sys.executable, str(self.run_py), "--source"], env=env,
                                                   capture_output=True, text=True).stdout.strip())
        # What the runner says goes to a file, so that a test can wait for it while the runner still runs.
        with (self.root / "said").open("w") as said:
            done = subprocess.run([sys.executable, str(self.run_py), "--tests", str(self.tests), "--out",
                                   str(self.root / "out"), "--private", str(self.private), *options], env=env,
                                  stdout=subprocess.PIPE, stderr=said, text=True)
        done.stderr = (self.root / "said").read_text()
        self.assertTrue((self.root / "out/v3-acceptance.json").is_file(), done.stderr)
        result = json.loads((self.root / "out/v3-acceptance.json").read_text())
        self.assertEqual(done.stdout, (self.root / "out/v3-acceptance.txt").read_text())
        return done, {row["check"]: row for row in result["rows"]}, result

    def one(self, text, *options, **settings):
        """Run one test file for path 4: (state, what the private file says, the whole result, the process)."""
        done, rows, result = self.table({"path-04-a.py": text}, "--path", "4", *options, **settings)
        return rows["CC-4"]["state"], self.private.read_text(), result, done

    def test_every_check_has_a_row_and_nothing_passes_without_a_test(self):
        done, rows, result = self.table({})
        self.assertEqual(done.returncode, 0)
        self.assertEqual(len({row["path"] for row in rows.values()}), 24)  # paths 1 to 19, 21 to 24 and PERF-1
        self.assertEqual(rows.pop("PERF-1")["state"], "NO RESULT")
        self.assertEqual({(row["state"], row["ran"], row["test"]) for row in rows.values()},
                         {("NOT CONNECTED", False, "none")})
        self.assertLessEqual({"E2E-1", "E2E-2", "E2E-3", "E2E-4", "E2E-5"}, set(rows))
        self.assertIn("v3 checks without a row: DEMO-RONG", done.stdout)
        self.assertEqual(result["passed"], [])
        self.assertIn("0 of the 0 checks tried", done.stdout)
        self.assertIn("no acceptance test is plugged in", self.private.read_text())
        self.assertEqual(self.table({}, "--require-all")[0].returncode, 1)

    def test_states_come_from_the_test_and_details_stay_private(self):
        done, rows, result = self.table({
            "path-04-a.py": RAN + 'proven("it stopped")\n',
            "path-05-a.py": USE + 'with Case("PAID-1") as c:\n with c.check("PAID-1"): raise NotConnected("no gate")\n',
            "path-06-a.py": USE + 'with Case("ID-1") as c:\n with c.check("ID-1"): assert False, "wrong name"\n'})
        self.assertEqual({check: rows[check]["state"] for check in ("CC-4", "PAID-1", "ID-1")},
                         {"CC-4": "PASS", "PAID-1": "NOT CONNECTED", "ID-1": "FAIL"}, self.private.read_text())
        self.assertEqual((result["passed"], result["commit"]), (["CC-4"], self.commit))
        self.assertIn("1 of the 3 checks tried", done.stdout)
        self.assertRegex(done.stdout, r"CC-4 .* PASS on (Mac|Linux) (ARM64|x86-64) ")  # one system never shows a plain PASS
        # The repository is public: what a test saw stays out of everything but the private file.
        public = done.stdout + done.stderr + "".join(path.read_text() for path in (self.root / "out").iterdir())
        for seen in ("it stopped", "no gate", "wrong name"):
            self.assertNotIn(seen, public)
            self.assertIn(seen, self.private.read_text())
        self.assertEqual(self.private.stat().st_mode & 0o077, 0)

    def test_a_pass_says_what_it_does_not_show(self):
        """"SEC-AUD passes" must not read as "the audit is done", neither on one system nor when all three are put together."""
        spec = importlib.util.spec_from_file_location("run", self.run_py)
        run = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(run)
        limit, review = run.LIMITS["SEC-AUD"], HERE.parent / "docs/security-audit/SEC-AUD-record.sig.json"
        self.assertIn("no audit from outside", limit)
        self.assertIn("on a Mac the test does not try a connection", run.LIMITS["CORE-3"])
        self.assertEqual("no signed review" in limit, not review.exists())
        self.assertLessEqual(set(run.LIMITS), {check for _, checks in run.PATHS.values() for check in checks})
        self.assertNotRegex(" ".join((*run.LIMITS.values(), run.NO_PACKAGE)), r"(?i)internet|network|carrier|\bdid\b")
        # No path is an exception, path 10 neither: v3home.py's install() makes the Homes of all of them.
        self.assertTrue(run.NO_PACKAGE.startswith("Every Home is put together from the built programs"), run.NO_PACKAGE)
        for ending, state in (('proven("fine")', "PASS"), ('assert False, "wrong"', "FAIL"),
                              ('raise NotConnected("no")', "NOT CONNECTED")):
            with self.subTest(state):
                done, rows, _ = self.table({"path-12-a.py": (RAN + ending + "\n").replace("CC-4", "SEC-AUD")}, "--path", "12")
                self.assertEqual(rows["SEC-AUD"]["state"], state, self.private.read_text())
                self.assertEqual(f"; limit: {limit}" in rows["SEC-AUD"]["reason"], state == "PASS")
                self.assertEqual(done.stdout.count("limit: "), int(state == "PASS"))
                self.assertIn(run.NO_PACKAGE, done.stdout.splitlines())
                told = [(system, {"SEC-AUD": state}, {}) for system in ("Darwin-arm64", "Linux-aarch64", "Linux-x86_64")]
                for results in (told, told[:1], [(*told[0][:2], {"build": "quick"})]):
                    done = self.combine(*results)[0]
                    self.assertEqual(f"\nSEC-AUD, limit: {limit}.\n" in done.stdout, state == "PASS", done.stderr)
                    self.assertEqual(done.stdout.count(", limit: "), int(state == "PASS"))
                    self.assertIn(run.NO_PACKAGE, done.stdout.splitlines())
                    row, = [row for row in json.loads((self.root / "both.json").read_text())["rows"] if row["check"] == "SEC-AUD"]
                    self.assertEqual(row["limit"], limit)

    def test_five_checks_promise_the_same_in_every_place(self):
        """One sentence for each, in the table, in the files of the tests and in the documents, and nowhere a longer one."""
        spec = importlib.util.spec_from_file_location("run", self.run_py)
        run = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(run)
        places = {"CORE-2": "path-01-browser-front.py", "BUS-1": "app_interfaces.py", "BUS-2": "path-09-messages-and-web.py",
                  "CC-1": "path-11-developer-tools.py", "CC-3": "path-13-published-apps.py"}
        self.assertEqual(set(run.PROMISES), set(places))
        docs = HERE.parent / "docs"
        matrix, listed = (" ".join((docs / name).read_text().split()) for name in ("V3_TRUTH_IN_LABELING.md", "V3_WIRING_STATUS.md"))
        for check, name in places.items():
            with self.subTest(check):
                sentence = run.PROMISES[check] + "."
                self.assertIn(f"- **{check}:** {sentence} **Later:** ", matrix)
                self.assertIn(f"- {check}: {sentence}", listed)
                self.assertTrue(run.LIMITS[check].startswith(run.PROMISES[check]), run.LIMITS[check])
                title = ast.get_docstring(ast.parse((HERE / "v3-acceptance" / name).read_text()))
                self.assertIn(sentence, " ".join(title.split()))
        # The interfaces that BUS-1 counts are the ones that an app can name.
        packages = {path.name.rsplit("-", 1)[0] for path in (HERE.parent / "elastos/wit/packages").iterdir()}
        self.assertEqual(packages, {"core", "ui", "modules", "messaging"}, "read the sentence of BUS-1 again")

    def test_a_program_that_was_not_built_is_no_result(self):
        """A Home that is to close a check has every program of the release list; it is never left out without a word."""
        lay_out = "import v3home\n" + CHECK + """v3home.PAGES, home = (), c.home()
  (home.data / "bin").mkdir(parents=True)
  home.lay_out(Path(os.environ["V3_BIN"]))
  home.run("version"); proven("every program is there")
"""
        for rows, build, state in (({}, "shipped", "PASS"), ({"a-script": {"source": "a.sh"}}, "shipped", "PASS"),
                                   ({"not-built": {}}, "shipped", "NO RESULT"), ({"not-built": {}}, "quick", "PASS")):
            with self.subTest(rows=rows, build=build):
                (self.root / "tree/components.json").write_text(json.dumps({"external": {
                    name: {"install_path": f"bin/{name}", "platforms": dict.fromkeys(
                        ("darwin-arm64", "linux-arm64", "linux-amd64"), row)} for name, row in {"other": {}, **rows}.items()}}))
                got, private, _, _ = self.one(lay_out, extra={"V3_BUILD": build})
                self.assertEqual(got, state, private)
                self.assertEqual("the build made no not-built" in private, state == "NO RESULT", private)

    def test_a_broken_test_is_no_result(self):
        def printed(line):
            return f"print({line!r}, flush=True)\n"
        broken = {
            "a wait ran out": CHECK + 'raise TimeoutError("slow")\n',
            "silent": USE + 'with Case("CC-4") as c: pass\n',
            "no output at all": "pass\n",
            "proves nothing": RAN + "pass\n",
            "two proofs": RAN + 'proven("one"); proven("two")\n',
            "stops early": USE + 'with Case("CC-4") as c: raise RuntimeError("no program")\n',
            "passes, then crashes": RAN + 'proven("fine")\nraise SystemExit(3)\n',
            "two answers": printed("RESULT\tCC-4\tFAIL\tbad\nRESULT\tCC-4\tPASS\tgood"),
            "unknown word": printed("RESULT\tCC-4\tSKIPPED\tlater"),
            "no reason": printed("RESULT\tCC-4\tPASS\t "),
            "another path's check": printed("RESULT\tCORE-1\tPASS\tfine"),
        }
        for name, text in broken.items():
            with self.subTest(name):
                state, private, result, done = self.one(text, "--require-all")
                self.assertEqual((state, result["passed"], done.returncode), ("NO RESULT", [], 1), private)

    def test_a_pass_needs_the_installed_program(self):
        for name, text in {
                "printed by hand": 'print("RESULT\\tCC-4\\tPASS\\tthe record verifies")\n',
                "never used": CHECK + 'proven("fine")\n',
                "installed, never used": CHECK + 'install(c); proven("fine")\n',
                "used outside the check": USE + 'with Case("CC-4") as c:\n install(c).run("version")\n'
                                                ' with c.check("CC-4") as proven: proven("fine")\n',
                "another program too": RAN + 'install(c, "other").run("version"); proven("fine")\n',
                "another program": RAN.replace("install(c)", 'install(c, "other")') + 'proven("fine")\n'}.items():
            with self.subTest(name):
                state, private, result, _ = self.one(text)
                self.assertEqual((state, result["passed"]), ("NO RESULT", []), private)
        self.assertEqual(self.one(RAN + 'proven("fine")\n')[0], "PASS")

    def test_an_error_after_the_proof_takes_the_pass_away(self):
        for error, state in (('assert False, "late"', "FAIL"), ('raise TimeoutError("late")', "NO RESULT"),
                             ('raise RuntimeError("late")', "NO RESULT"),
                             ('raise NotConnected("late")', "NOT CONNECTED")):
            with self.subTest(error):
                self.assertEqual(self.one(RAN + f'proven("fine")\n  {error}\n')[0], state)
        # The same after the check has ended, for example a last look that the app really stopped.
        self.assertEqual(self.one(RAN + 'proven("fine")\n assert False, "still running"\n')[0], "FAIL")
        self.assertEqual(self.one(RAN + 'proven("fine")\n raise TimeoutError("late")\n')[0], "NO RESULT")

    def test_python_without_assertions_cannot_pass(self):
        text = RAN + 'assert False, "wrong"\n  proven("fine")\n'
        self.assertEqual(self.one(text, extra={"PYTHONOPTIMIZE": "1"})[0], "FAIL")
        done = subprocess.run([sys.executable, "-O", "-c", "import v3home"], capture_output=True, cwd=SOURCE)
        self.assertNotEqual(done.returncode, 0)

    def test_the_tests_get_no_screen(self):
        text = RAN + 'import os\n  seen = [name for name in ("DISPLAY", "WAYLAND_DISPLAY") if name in os.environ]\n' \
            '  assert not seen, f"the test got {seen}"\n  assert os.environ["V3_KEPT"] == "yes"\n  proven("fine")\n'
        extra = {"DISPLAY": ":0", "WAYLAND_DISPLAY": "wayland-0", "V3_KEPT": "yes"}
        state, private, _, _ = self.one(text, extra=extra)
        self.assertEqual(state, "PASS", private)

    def test_a_crash_is_not_a_refusal(self):
        state, private, _, _ = self.one(
            CHECK + 'code, _, _ = install(c).command("crash")\n  assert code\n  proven("refused")\n')
        self.assertEqual(state, "FAIL")
        self.assertIn("crashed", private)

    def test_only_the_named_refusal_counts(self):
        for answer, state in (('False, "Error: bundle_revoked: by its publisher"', "PASS"),
                              ('False, "Error: signing failed before staging"', "FAIL"),
                              ('False, "Error: bundle_store_io: disk full"', "FAIL"), ('True, "bafy"', "FAIL")):
            with self.subTest(answer):
                self.assertEqual(self.one(
                    CHECK + f'home = install(c); home.run("version")\n  home.stage = lambda *_: ({answer})\n'
                    '  home.refused("app", "signature", "bundle_revoked")\n  proven("refused")\n')[0], state)

    def test_given_programs_name_no_commit_and_close_nothing(self):
        state, _, result, done = self.one(RAN + 'proven("fine")\n', "--require-all", extra={"V3_BUILT": "0"})
        self.assertEqual((state, result["passed"], done.returncode), ("PASS", [], 1))
        self.assertTrue(result["commit"].startswith("unknown"))
        self.assertIn("Commit unknown", done.stdout)

    def test_a_program_that_changes_during_the_run_closes_nothing(self):
        state, _, result, _ = self.one(
            RAN + 'Path(os.environ["V3_BIN"], "elastos").write_text("new")\n  proven("fine")\n')
        self.assertEqual((state, result["passed"]), ("NO RESULT", []))

    def test_only_git_can_name_the_commit(self):
        tree, passes = self.root / "tree", RAN + 'proven("fine")\n'
        self.assertEqual(self.one(passes)[2]["commit"], self.commit)
        (tree / "a").write_text("a new file nobody committed")
        _, _, result, _ = self.one(passes)
        self.assertEqual((result["passed"], result["commit"]), ([], self.commit + "-dirty"))
        self.save()
        # Said before the build, but not what git says now; changed while the tests ran; a copy that git does not know.
        shutil.copytree(tree, self.root / "copy", ignore=shutil.ignore_patterns(".git"))
        touch = RAN + 'Path(os.environ["V3_TREE"], "b").touch()\n  proven("fine")\n'
        for text, extra in ((passes, {"V3_COMMIT": self.commit}), (passes, {"V3_COMMIT": ""}),
                            (passes, {"V3_TREE": str(self.root / "copy")}), (touch, {})):
            with self.subTest(extra or "changed while the tests ran"):
                state, _, result, _ = self.one(text, extra=extra)
                self.assertEqual((state, result["passed"], result["commit"][:7]), ("PASS", [], "unknown"))

    def test_shared_tests_that_nobody_committed_close_nothing(self):
        harness = self.root / "harness"
        self.git("init", "-q", tree=harness)
        self.save(harness)
        self.assertEqual(self.one(RAN + 'proven("fine")\n')[2]["passed"], ["CC-4"])
        with (self.run_py.parent / "v3home.py").open("a") as file:
            file.write("# a local change\n")
        _, _, result, _ = self.one(RAN + 'proven("fine")\n')
        self.assertEqual((result["passed"], result["commit"]), ([], self.commit + "-dirty"))

    def test_a_second_block_cannot_hide_the_first(self):
        good, bad = 'proven("first worked")', 'assert False, "second failed"'
        for first, second in ((good, bad), (bad, good), (good, good)):
            with self.subTest(f"{first}, {second}"):
                again = f'\n with c.check("CC-4") as proven:\n  c.homes[0].run("version")\n  {second}\n'
                state, _, result, _ = self.one(RAN + first + again)
                self.assertEqual((state, result["passed"]), ("NO RESULT", []))
        other = '\n with c.check("CORE-1") as proven:\n  assert False, "in a check of another path"\n'
        self.assertEqual(self.one(RAN + good + other)[0], "NO RESULT")

    def test_an_answer_counts_for_the_program_that_runs(self):
        """An update that replaces the file does not make the old program, still running, the new one."""
        text = CHECK + """home = install(c, "other"); home.start = None
  import http.server, threading
  server = http.server.HTTPServer(("127.0.0.1", 0), http.server.SimpleHTTPRequestHandler)
  threading.Thread(target=server.serve_forever, daemon=True).start()
  home.port, home.running = server.server_port, home.installed()
  shutil.copy2(Path(os.environ["V3_BIN"]) / "elastos", home.elastos)
  home.get("/")
  proven("the update works")
"""
        state, private, _, _ = self.one(text)
        self.assertEqual(state, "NO RESULT")
        self.assertIn("a program other than the one that was built", private)

    def test_the_launcher_must_show_and_open_the_app(self):
        app, good = {"target": "app"}, {"capsule_id": "new", "attach_kind": "component", "launch_status": "launched"}
        for shown, opened, state in (
                ([app], good, "PASS"), ([], good, "NOT CONNECTED"), ([{"target": "wallet"}], good, "NOT CONNECTED"),
                ([dict(app, role="shell")], good, "NOT CONNECTED"),  # Home hides these
                ([app, {"target": "x", "id": "bafy"}], good, "FAIL"),
                ([app], dict(good, launch_status="failed"), "FAIL"), ([app], dict(good, attach_kind="iframe"), "FAIL"),
                ([app], dict(good, capsule_id=None), "FAIL"),
                ([app], dict(good, capsule_id="open-before"), "NO RESULT")):
            with self.subTest(f"{shown} {opened}"):
                self.assertEqual(self.one(LAUNCHER.format(shown=shown, opened=opened))[0], state)

    def test_a_person_adds_an_app_with_the_installed_command(self):
        """Without the command a check waits, whatever a page or a file says about it."""
        state, private, _, _ = self.one(RAN + """home = c.homes[0]
  (home.data / "capsules/home").mkdir(parents=True)
  (home.data / "capsules/home/a.js").write_text("// /api/home/apps/install elastos capsule install")
  home.add_app(home.folder, "bafy")
  proven("added")
""")
        self.assertEqual(state, "NOT CONNECTED")
        self.assertIn("has no `elastos capsule install`", private)

    def test_the_owner_approves_the_command_that_adds_an_app(self):
        (self.root / "elastos").write_text("""#!/bin/sh
case "$*" in
  *--help) echo "Usage: elastos capsule install <CID>" ;;
  "capsule install bafy") while [ ! -e "$HOME/approved" ]; do sleep 0.1; done; echo '{"active_cid":"bafy"}' ;;
  "capsule install no") echo "Error: Home declined." >&2; exit 1 ;;
esac
""")
        for sentence, cid, state in (("Install app 0.1.0.", "bafy", "PASS"), ("Install other 9.", "bafy", "FAIL"),
                                     ("Install app 0.1.0.", "no", "FAIL")):
            with self.subTest(f"{sentence} {cid}"):
                self.assertEqual(self.one(CHECK + f"""home = install(c); home.port = 1
  (home.folder / "capsule.json").write_text('{{"name": "app", "version": "0.1.0"}}')
  home.passkey = type("Key", (), dict(sign=lambda self, options, origin: "signed"))()
  def ok(path, body):
      if path.endswith("waiting"): return dict(requests=[dict(request_id="r", summary="{sentence}")])
      if path.endswith("approve"):
          assert body["response"] == "signed" and body["request_id"] == "r"
          (home.folder / "approved").touch()
      return dict(options=dict(publicKey=None))
  home.ok = ok
  home.add_app(home.folder, "{cid}")
  proven("added")
""", seconds=30)[0], state)

    def test_a_branch_cannot_bring_an_older_helper(self):
        own = self.root / "tree/scripts/v3-acceptance"
        own.mkdir(parents=True)
        (own / "v3home.py").write_text("raise SystemExit('the older helper of the branch was used')\n")
        (own / "beside.py").write_text("WORD = 'from beside the test'\n")
        (own / "path-04-mine.py").write_text("import beside\n" + RAN + "proven(beside.WORD)\n")
        self.save()
        _, rows, _ = self.table({}, "--path", "4")
        self.assertEqual(rows["CC-4"]["state"], "PASS", self.private.read_text())
        self.assertIn("from beside the test", self.private.read_text())

    def test_only_the_programs_of_this_build_are_tested(self):
        """Cargo may put its programs in another folder; what an older build left in the usual one is not used."""
        tree, target, tools = self.root / "tree", self.root / "target", self.root / "tools"
        for folder in (tree / "elastos", target / "release", tools):
            folder.mkdir(parents=True)
        (tree / "components.json").write_text('{"external": {}}')
        self.save()
        for name in ("elastos", "bundle-cid", "left-over"):
            (target / "release" / name).write_text("#!/bin/sh\necho older build\n")
            (target / "release" / name).chmod(0o755)
        (tools / "cargo").write_text("""#!/bin/sh
mkdir -p "$CARGO_TARGET_DIR/triple/release"
for name in elastos bundle-cid; do
  file="$CARGO_TARGET_DIR/triple/release/$name"
  printf '#!/bin/sh\\necho this build\\n' > "$file"; chmod 755 "$file"
  echo '{"reason":"compiler-artifact","target":{"name":"'$name'"},"executable":"'$file'"}'
done
echo '{"reason":"compiler-artifact","target":{"name":"a-library"},"executable":null}'
""")
        (tools / "cargo").chmod(0o755)
        for path in self.run_py.parent.glob("path-*.py"):
            path.unlink()
        (self.run_py.parent / "path-04-a.py").write_text(CHECK + """assert "this build" in install(c).run("version")
  names = sorted(path.name for path in Path(os.environ["V3_BIN"]).iterdir())
  assert names == ["bundle-cid", "elastos"], names
  proven("the new program")
""")
        env = dict(os.environ, PATH=f"{tools}:{os.environ['PATH']}", CARGO_TARGET_DIR=str(target),
                   RUNNER_TEMP=str(self.root))
        for name in ("GITHUB_STEP_SUMMARY", "CI", "GITHUB_ACTIONS", "V3_COMMIT", "V3_BUILT", "V3_BIN", "V3_TREE"):
            env.pop(name, None)
        done = subprocess.run([str(self.run_py.parent.parent / "v3-installed-binary-acceptance.sh"), "--tree", str(tree),
                               "--path", "4", "--out", str(self.root / "out"), "--private", str(self.private)],
                              env=env, capture_output=True, text=True)
        self.assertTrue(self.private.is_file(), done.stderr)
        result = json.loads((self.root / "out/v3-acceptance.json").read_text())
        self.assertEqual((result["passed"], result["commit"]), (["CC-4"], self.git("rev-parse", "HEAD")),
                         self.private.read_text())
        self.assertEqual(sorted(path.name for path in target.iterdir()), ["release", "triple"])  # its links are gone

    def test_a_missing_browser_is_said_before_the_build(self):
        home, script = self.root / "person", self.run_py.parent.parent / "v3-installed-binary-acceptance.sh"
        programs = self.root / "programs"
        for folder in (home, programs):
            folder.mkdir()
        (programs / "node").symlink_to("/bin/sh")

        def asked(*paths, **more):
            env = dict({"HOME": str(home), "PATH": f"{programs}:/usr/bin:/bin", "V3_START": "home",
                        "V3_TREE": str(self.root / "tree")}, **more)
            done = subprocess.run([sys.executable, str(self.run_py), "--ready",
                                   *(word for path in paths for word in ("--path", str(path)))],
                                  env=env, capture_output=True, text=True)
            return done.returncode, done.stderr
        code, said = asked(8, 12, 13)
        self.assertEqual(code, 2)
        self.assertIn("a browser library (ELASTOS_PLAYWRIGHT_MODULE), so these paths would give no result: 8, 13", said)
        self.assertEqual(asked()[0], 2)  # without a choice every path runs
        self.assertEqual(asked(12), (0, ""))
        for more in ({"CI": "true"}, {"V3_START": "gateway"}):  # said, and the other checks go on
            code, said = asked(13, **more)
            self.assertEqual((code, "would give no result: 13" in said), (0, True))
        # The script asks this first: nothing is built, and no result is written.
        done = subprocess.run([str(script), "--tree", str(self.root / "tree"), "--path", "13", "--out", str(self.root / "early")],
                              env=dict(HOME=str(home), PATH=f"{programs}:/usr/bin:/bin", V3_START="home"),
                              capture_output=True, text=True)
        self.assertEqual((done.returncode, (self.root / "early").exists()), (2, False), done.stderr)
        # In its usual place it is found without a word, and the test gets it.
        module = home / ".local/pw/node_modules/playwright-core/index.js"
        module.parent.mkdir(parents=True)
        module.touch()
        self.assertEqual(asked(13), (0, ""))
        named = os.environ.pop("ELASTOS_PLAYWRIGHT_MODULE", None)
        try:
            state, private, _, _ = self.one(RAN + f"""assert os.environ["ELASTOS_PLAYWRIGHT_MODULE"] == {str(module)!r}
  proven("fine")
""", extra={"HOME": str(home)})
        finally:
            if named:
                os.environ["ELASTOS_PLAYWRIGHT_MODULE"] = named
        self.assertEqual(state, "PASS", private)

    def runner(self):
        spec = importlib.util.spec_from_file_location("run", self.run_py)
        run = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(run)
        return run

    def test_each_usual_place_of_node_and_of_the_browser_library_is_found(self):
        run, home, tree = self.runner(), self.root / "person", self.root / "tree"
        cache, runner, inputs = home / ".cache/elastos-runtime", self.root / "runner", self.root / "inputs"

        @contextlib.contextmanager
        def machine(node=None, **more):
            """A machine where only the folder `node` has a node, whatever this one has. None is a PATH without any."""
            def which(name, path=None):
                self.assertEqual(name, "node")
                folders = (path or os.environ["PATH"]).split(os.pathsep)
                return f"{node}/node" if str(node) in folders else None
            with mock.patch.dict(os.environ, dict(HOME=str(home), PATH="/usr/bin:/bin", V3_START="home", **more), clear=True), \
                    mock.patch.object(run.shutil, "which", which), contextlib.redirect_stderr(io.StringIO()) as said:
                yield said

        with machine("/usr/bin"):
            self.assertEqual(run.node_program(), "/usr/bin/node")
            self.assertIsNone(run.browser_module(tree))
        # Each place of the library alone. An index.mjs beside it is not what the scripts can load.
        behaviour = "browser/node_modules/playwright/index.js"
        for place, more in ((home / ".local/pw/node_modules/playwright-core/index.js", {}),
                            (cache / "behaviour" / behaviour, {}),
                            (cache / "behaviour" / behaviour, {"BEHAVIOUR_INPUTS": "", "RUNNER_TEMP": ""}),
                            (runner / "behaviour" / behaviour, {"RUNNER_TEMP": str(runner)}),
                            (inputs / behaviour, {"RUNNER_TEMP": str(runner), "BEHAVIOUR_INPUTS": str(inputs)}),
                            (tree / "elastos/tools/browser-playwright-engine/node_modules/playwright/index.js", {}),
                            (self.root / "own/index.js", {"ELASTOS_PLAYWRIGHT_MODULE": str(self.root / "own/index.js")}),
                            (self.root / "own/index.js", {"ELASTOS_PLAYWRIGHT_MODULE": (self.root / "own/index.js").as_uri()})):
            with self.subTest(place=str(place), more=more), machine("/usr/bin", **more) as said:
                place.parent.mkdir(parents=True, exist_ok=True)
                place.with_suffix(".mjs").touch()
                self.assertEqual((run.browser_module(tree), run.ready(tree, [13])), (None, 2))
                self.assertIn("lacks a browser library (ELASTOS_PLAYWRIGHT_MODULE), so", said.getvalue())
                place.touch()
                self.assertEqual((run.browser_module(tree), run.ready(tree, [13])), (str(place), 0))
                # A named one that is not there is not replaced by the one that is.
                with mock.patch.dict(os.environ, ELASTOS_PLAYWRIGHT_MODULE=str(self.root / "gone.js")):
                    self.assertEqual((run.browser_module(tree), run.ready(tree, [13])), (None, 2))
                place.unlink()
        module = self.root / "own/index.js"
        module.touch()
        for folder in (f"{home}/.local/bin", "/opt/homebrew/bin", "/usr/local/bin"):
            with self.subTest(folder=folder), machine(folder, ELASTOS_PLAYWRIGHT_MODULE=str(module)):
                self.assertEqual((run.node_program(), run.ready(tree, [13])), (f"{folder}/node", 0))
        for number in run.BROWSER:
            with machine(ELASTOS_PLAYWRIGHT_MODULE=str(module)) as said:
                self.assertEqual((run.node_program(), run.ready(tree, [number])), (None, 2))
                self.assertIn(f"lacks node, so these paths would give no result: {number}\n", said.getvalue())

    def test_the_browser_steps_get_what_the_runner_found(self):
        home, programs = self.root / "person", self.root / "programs"
        node, module = home / ".local/bin/node", home / ".local/pw/node_modules/playwright-core/index.js"
        for place in (node, module):
            place.parent.mkdir(parents=True)
            place.touch()
        node.chmod(0o755)
        programs.mkdir()  # a PATH with what the runner itself uses, and no node
        for name in ("git", "ps", "lsof"):
            if shutil.which(name):
                (programs / name).symlink_to(shutil.which(name))
        inside = CHECK + """import v3home
  home = install(c); home.run("version")
  proven(" ".join(map(str, (v3home.browser_node(), os.environ.get("ELASTOS_PLAYWRIGHT_MODULE"),
                            shutil.which("node"), home.env["PATH"], [name for name in home.env if name == "V3_NODE"]))))
"""
        with mock.patch.dict(os.environ):
            os.environ.pop("ELASTOS_PLAYWRIGHT_MODULE", None)
            path = str(programs)
            for more, found in (({}, f"{node} {module}"),
                                # What the shell says of these is asked again, never handed on as it is.
                                ({"V3_NODE": "/gone/node"}, f"{node} {module}"),
                                ({"ELASTOS_PLAYWRIGHT_MODULE": "/gone/index.js"}, "None None")):
                state, private, _, _ = self.one(inside, extra=dict(more, HOME=str(home), PATH=path))
                self.assertEqual(state, "PASS", private)
                # The Homes under test see the PATH as it was: a node that only the test has is not theirs.
                self.assertIn(f"{found} None {path} []", private)

    def test_the_last_page_of_sharing_is_no_answer_to_an_opening_or_a_press(self):
        """Path 18 with an app that is slow: what stood there before is still there when somebody looks again."""
        code = ast.parse((SOURCE / "path-18-everyday-apps.py").read_text())
        code.body = [part for part in code.body if isinstance(part, ast.ClassDef) and part.name == "Sharing"]
        said = lambda *words: [{"kind": "button", "action": word, "spans": [{"text": word}]} for word in words]

        class Home:
            origin, revision = "http://localhost", 7
            shown, coming = said("What your contacts share", "Look again"), []  # the page of the own things

            def ok(self, path, _body=None):
                if path.endswith("/launch"):
                    self.coming = [None, said("One moment"), said("What your contacts share", "Bob", "Look again")]
                    return {"attach_kind": "component", "route": "", "capsule_id": "services"}
                if self.coming and (page := self.coming.pop(0)):
                    self.revision, self.shown = self.revision + 1, page
                return {"revision": self.revision, "nodes": self.shown}

            def until(self, sign, _seconds):
                return any(sign() for _ in range(9))

            def press(self, _app, _action, revision):
                assert revision == self.revision and not self.coming, "Home refuses a press on a page from before"
                self.coming = [None, said("One moment"), said("Bob said yes", "Look again")]

        space = {"json": json, "SHARING": "services", "one_line": str, "NoResult": RuntimeError, "v3home": mock.Mock(LIMIT=1)}
        exec(compile(code, "path-18", "exec"), space)  # noqa: S102 - this repository's own file
        app = space["Sharing"](Home(), "people")
        self.assertIn("Bob", app.buttons())
        for _ in range(2):
            self.assertIn("Bob said yes", app.press("Look again", "Look again"))

    def test_a_browser_step_without_node_or_library_is_never_a_pass(self):
        """The function of each path that starts the browser, taken out of its file and run with nothing beside it."""
        steps = {8: ("path-08-lock-and-keys.py", "on_the_page", 1), 9: ("path-09-messages-and-web.py", "in_a_browser", 3),
                 11: ("app_journey.py", "in_browser", 4), 13: ("path-13-published-apps.py", "click_through", 2),
                 15: ("path-15-files-and-images.py", "browser", 2), 16: ("path-16-documents-and-archives.py", "browser", 2),
                 17: ("people_app.py", "in_browser", 4), 18: ("path-18-everyday-apps.py", "in_the_page", 1),
                 19: ("path-19-wallet-browser-games-and-views.py", "browser", 2),
                 **dict.fromkeys((21, 22, 23, 24), ("journey.py", "browser", 2))}  # they share one
        self.assertEqual(tuple(steps), self.runner().BROWSER)
        spec = importlib.util.spec_from_file_location("v3home_steps", SOURCE / "v3home.py")
        v3home = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(v3home)

        class Started(Exception):
            pass

        def start(command, **_):
            if command[0] == "openssl":  # path 9 reads the test's own key
                return mock.Mock(stdout=b"key")
            raise Started(command[0])

        def ends(command, stderr=None, **_):
            words = "BROWSER DID NOT START Error: signal=SIGTRAP"
            if hasattr(stderr, "write"):  # a journey reads this from a file
                print(words, file=stderr, flush=True)
            return mock.MagicMock(stdout=b"key" if command[0] == "openssl" else "", stderr=words, returncode=3)
        for number, (name, step, words) in steps.items():
            code = ast.parse((SOURCE / name).read_text())
            code.body = [part for part in ast.walk(code) if isinstance(part, ast.FunctionDef) and part.name == step]
            self.assertEqual(len(code.body), 1, name)
            space = dict(vars(v3home), v3home=v3home, base64=base64, APP="app", FILES={}, PHRASE=b"words", Preview=mock.MagicMock(),
                         json=mock.Mock(), sys=sys, threading=threading, subprocess=mock.Mock(run=start, Popen=start))
            exec(compile(code, name, "exec"), space)  # noqa: S102 - this repository's own file
            given = [mock.MagicMock(folder=self.root / f"files-{number}", env={}, **{"passkey.count": 0, "passkey.id": b"id"}),
                     *[mock.MagicMock() for _ in range(words - 1)]]
            given[0].folder.mkdir()
            for node, module in ((None, None), ("/the/node", None), (None, "/the/index.js"), ("/the/node", "/the/index.js")):
                more = {key: value for key, value in (("V3_NODE", node), ("ELASTOS_PLAYWRIGHT_MODULE", module)) if value}
                with self.subTest(path=number, **more), mock.patch.dict(
                        os.environ, dict(HOME=str(self.root), V3_WORK=str(self.root), **more), clear=True):
                    # A node on PATH does not count either: only what the runner found does.
                    os.environ["PATH"] = str(self.root)
                    (self.root / "node").touch(0o755)
                    if node and module:
                        with self.assertRaisesRegex(Started, "^/the/node$"):
                            space[step](*given)
                        # A browser that ends while it starts has seen no page, so it says nothing about Home either.
                        given[0].folder = self.root / f"files-{number}-broken"
                        given[0].folder.mkdir()
                        with mock.patch.object(space["subprocess"], "run", ends), \
                                mock.patch.object(space["subprocess"], "Popen", ends):
                            if number == 11:
                                self.assertIs(space[step](*given), False)
                            else:
                                with self.assertRaisesRegex(v3home.NoResult, "did not start|no browser starts"):
                                    space[step](*given)
                    elif number == 11:  # path-11 makes a NO RESULT of it
                        self.assertIs(space[step](*given), False)
                    else:
                        with self.assertRaisesRegex((v3home.NoResult, v3home.Outside), "no(de)? "):
                            space[step](*given)

    def test_the_later_releases_of_path_10_are_built_ahead_and_once(self):
        """Before the program itself, from this commit, with the next version; the one with the planted line from its copy."""
        tree, target, tools = self.root / "tree", self.root / "target", self.root / "tools"
        for folder in (tree / "elastos", tree / "scripts", tools):
            folder.mkdir(parents=True)
        (tree / "components.json").write_text('{"external": {}}')
        (tree / "elastos/Cargo.toml").write_text('[workspace.package]\nversion = "3.0.0"\n')
        (tree / "scripts/update-hop-compare.py").write_text("""import json, os, sys
place, version = sys.argv[2], sys.argv[4]
if sys.argv[1] == "keep-source-release":
    assert version == "--kubo-cache"
    print(json.dumps({"folder": place}))
    os.environ.get("NO_EARLIER") and sys.exit("no crates here")
    sys.exit()
assert sys.argv[1] == "later-source" and version == "3.0.0"
os.makedirs(place + "/never-ready-source/elastos")
print(json.dumps({"version": "3.0.1"}))
""")
        commit = self.save()
        (tools / "cargo").write_text("""#!/bin/sh
echo "$ELASTOS_RELEASE_VERSION $(basename "$(dirname "$PWD")") $*" >> "$BUILDS"
[ ! -e "$BUILDS.fails" ] || [ "$ELASTOS_RELEASE_VERSION" != 3.0.1 ] || exit 1
case "$*" in *elastos-server*) name=elastos ;; *) name=bundle-cid ;; esac
mkdir -p "$CARGO_TARGET_DIR/release"; file="$CARGO_TARGET_DIR/release/$name"; rm -f "$file"
printf '#!/bin/sh\necho %s\n' "$ELASTOS_RELEASE_VERSION $PWD" > "$file"; chmod 755 "$file"
echo '{"reason":"compiler-artifact","target":{"name":"'$name'"},"executable":"'$file'"}'
""")
        (tools / "cargo").chmod(0o755)
        for path in self.run_py.parent.glob("path-*.py"):
            path.unlink()
        (self.run_py.parent / "path-10-a.py").write_text(USE + """with Case("UPG-1") as c:
 with c.check("UPG-1") as proven:
  folder = os.environ.get("V3_LATER")
  c.used(__import__("hashlib").sha256((Path(os.environ["V3_BIN"]) / "elastos").read_bytes()).hexdigest(), "it")
  proven(" / ".join((Path(folder) / name).read_text().split()[2] for name in ("next", "never-ready")) if folder else "none")
 with c.check("UPG-1/RC4") as proven:
  c.used(__import__("hashlib").sha256((Path(os.environ["V3_BIN"]) / "elastos").read_bytes()).hexdigest(), "it")
  assert os.environ["V3_EARLIER"].endswith("/inputs/source-release")
  proven("the earlier release")
""")
        env = dict(os.environ, PATH=f"{tools}:{os.environ['PATH']}", CARGO_TARGET_DIR=str(target), RUNNER_TEMP=str(self.root),
                   BUILDS=str(self.root / "builds"))
        for name in ("GITHUB_STEP_SUMMARY", "CI", "GITHUB_ACTIONS", "V3_COMMIT", "V3_BUILT", "V3_BIN", "V3_TREE", "V3_LATER", "V3_EARLIER"):
            env.pop(name, None)

        def run(*options):
            """(which programs were built for which version, what the test saw)"""
            (self.root / "builds").write_text("")
            self.private.unlink(missing_ok=True)
            done = subprocess.run([str(self.run_py.parent.parent / "v3-installed-binary-acceptance.sh"), "--tree", str(tree), *options],
                                  env=env, capture_output=True, text=True)
            self.assertEqual(done.returncode, 0, done.stderr)
            rows = [line.split() for line in (self.root / "builds").read_text().splitlines()]
            seen = [line for line in self.private.read_text().splitlines() if line.startswith("UPG-1")] if self.private.is_file() else []
            return [(row[0], row[1]) for row in rows if "elastos-server" in row], " ".join(seen)
        test = ("--path", "10", "--out", str(self.root / "out"), "--private", str(self.private))
        own, both = ("3.0.0", "tree"), [("3.0.1", "tree"), ("3.0.1", "never-ready-source")]
        self.assertEqual(run("--build-only", "--path", "4")[0], [own])  # another path needs none
        self.assertEqual(run("--build-only", "--perf")[0], [own])  # nor does a measurement
        self.assertEqual(run("--build-only")[0], [*both, own])
        self.assertEqual((target / "v3-later-quick/commit").read_text().strip(), commit)
        built, seen = run(*test)
        self.assertEqual(built, [own])
        self.assertRegex(seen, "^UPG-1 +PASS +UPG-1 PASS: 3.0.1 / 3.0.1; UPG-1/RC4 PASS: the earlier release$")
        # Without the release that is built from its own source, that half is open and so is the check.
        env["NO_EARLIER"] = "1"
        self.assertRegex(run(*test)[1], "^UPG-1 +NO RESULT +UPG-1 PASS: 3.0.1 / 3.0.1; UPG-1/RC4 NO RESULT: ")
        del env["NO_EARLIER"]
        (tree / "more").write_text("a later commit")
        self.save()
        (self.root / "builds.fails").touch()  # what the last commit left is never used for this one
        built, seen = run(*test)
        self.assertEqual(built, [both[0], own])
        self.assertRegex(seen, "^UPG-1 +PASS +UPG-1 PASS: none; UPG-1/RC4 PASS: the earlier release$")

    def test_path_10_needs_a_program_that_can_be_an_update(self):
        """A program that calls itself the published release, or one without the two later releases, says nothing."""
        text = (SOURCE / "path-10-updates.py").read_text()
        published = json.loads((HERE / "update-hop-stable-release.json").read_text())["version"]
        for version, why in ((published, "still calls itself"), (published + "-dev", "still calls itself"),
                             ("2.1.0-rc.4", "still calls itself"),
                             ("99.0.0", "the build step made no later releases")):
            with self.subTest(version):
                (self.root / "elastos").write_text(f"#!/bin/sh\necho elastos {version}\n")
                done, rows, _ = self.table({"path-10-updates.py": text}, "--path", "10",
                                           extra={"V3_TREE": str(HERE.parent), "V3_COMMIT": "", "V3_LATER": "", "V3_EARLIER": ""})
                self.assertEqual((rows["UPG-1"]["state"], rows["E2E-5"]["state"]), ("NO RESULT", "NO RESULT"), done.stderr)
                self.assertIn(why, self.private.read_text())
                self.assertIn("there was no update to look at", self.private.read_text())

    def test_the_update_as_the_person_sees_it_has_a_row_of_its_own(self):
        """Path 10 judges the looks of its browser part: each at a desk and with a phone, whatever becomes of UPG-1."""
        text, _, _ = (SOURCE / "path-10-updates.py").read_text().partition('\nwith Case("UPG-1", "UPG-1/RC4", "E2E-5")')
        text = text.replace('HOP = script("update-hop-compare")', "")  # the update itself does not run here
        both = {"desk": True, "phone": True}
        looks = {"offer": both, "done": both, "photo": both, "screens": both}

        def row(looks, program="V3_BIN", update="proven('it did')"):
            text_now = text + f"""
with Case("UPG-1", "E2E-5") as case:
    made = {{"new": Path(os.environ["V3_BIN"]) / "elastos"}}
    (RESULTS / "home-system").mkdir(parents=True)
    (RESULTS / "result.json").write_text(json.dumps({{"build": {{"new": {{"sha256": sha(made["new"]) if {program!r} == "V3_BIN" else "0"}}}}}}))
    (RESULTS / "home-system/seen-photo-phone.png").write_bytes(b"a picture")
    if {looks!r} is not None:
        (RESULTS / "home-system/looks.json").write_text(json.dumps({looks!r}))
    with case.check("UPG-1") as proven:
        used(case, made)
        {update}
    with case.check("UPG-1/RC4") as proven:
        used(case, made)
        proven("the other start")
    with case.check("E2E-5") as proven:
        seen(case, made).end(proven, "all of it")
"""
            done, rows, result = self.table({"path-10-updates.py": text_now}, "--path", "10")
            return rows["UPG-1"]["state"], rows["E2E-5"], done.stdout
        update, told, _ = row(looks)
        self.assertEqual((update, told["state"], set(told["steps"].values())), ("PASS", "PASS", {"PASS"}), self.private.read_text())
        self.assertEqual((self.private.parent / "screens-10/seen-photo-phone.png").read_bytes(), b"a picture")
        # A fault elsewhere in the update does not hide what the person saw, nor the other way round.
        update, told, _ = row(looks, update="assert False, 'a crash lost something'")
        self.assertEqual((update, told["state"]), ("FAIL", "PASS"))
        update, told, shown = row(dict(looks, photo={"desk": True, "phone": "the photo has another size"}))
        self.assertEqual((update, told["state"], list(told["steps"].values())), ("PASS", "FAIL", ["PASS", "PASS", "FAIL", "PASS"]))
        self.assertNotIn("another size", shown)
        self.assertIn("another size", self.private.read_text())
        self.assertEqual(row(dict(looks, screens={"desk": True}))[1]["state"], "NO RESULT")
        self.assertEqual(row({name: both for name in ("offer", "done")})[1]["state"], "NO RESULT")
        self.assertEqual(row(None)[1]["state"], "NO RESULT")
        self.assertEqual(row(looks, program="another")[1]["state"], "NO RESULT")
        # What was outside Home for the one was so for the other: a later run may then set both aside.
        for found in (None, {"offer": both}, dict(looks, photo={"desk": True, "phone": "another program's page"})):
            update, told, _ = row(found, update="raise Outside('port', 'another program had it')")
            self.assertEqual((update, told["state"], told.get("outside")), ("NO RESULT", "NO RESULT", ["port"]), found)

    def test_the_table_says_whose_updater_met_a_broken_release(self):
        """From 2.1.0-rc.4 only the old release's updater does: that half passes with one return, and the table claims no more."""
        text = (SOURCE / "path-10-updates.py").read_text().replace('HOP = script("update-hop-compare")', "")
        start = '\nwith Case("UPG-1", "UPG-1/RC4", "E2E-5")'
        self.assertIn(start, text)

        def row(returns):
            stand_in = f"""
programs = lambda: ("3.0.0", {{"new": Path(os.environ["V3_BIN"]) / "elastos"}})
environment = dict
def journey(case, version, made, env, start=published, check="UPG-1"):
    results = PLACES[check] / "package/results"
    (results / "home-system").mkdir(parents=True)
    (results / "home-system/looks.json").write_text(json.dumps({{look: {{"desk": True, "phone": True}} for look in LOOKS}}))
    home = dict({{"never_ready_first": False, "never_ready": False}}, **dict.fromkeys({returns!r}[check], True),
                user_data_zero_loss=dict.fromkeys(("rollback", "cutover", "next", "undo"), True),
                contact_message={{"delivered": True, "answered": True, "document_received": True}})
    (results / "result.json").write_text(json.dumps({{
        "old": {{"version": "the old one"}}, "build": {{"new": {{"sha256": sha(made["new"])}}, "next": {{"version": "3.0.1"}}}},
        "paths": {{"m1-install": {{"checks": {{"initial-home": home}}}}}}}}))
    return used(case, made, results)
"""
            return self.table({"path-10-updates.py": text.replace(start, stand_in + start)}, "--path", "10")[1]["UPG-1"]
        once, twice = ("never_ready_first",), ("never_ready_first", "never_ready")
        told = row({"UPG-1": twice, "UPG-1/RC4": once})
        self.assertEqual(told["state"], "PASS", self.private.read_text())
        says = "UPG-1/RC4 starts from 2.1.0-rc.4, compiled from its own source, and takes the same steps, " \
               "but only the old release's updater meets a broken release"
        self.assertIn(says + " (UPG-1: PASS, UPG-1/RC4: PASS)", told["reason"])
        halves = {name: {"state": "PASS", "start": "home"} for name in ("UPG-1", "UPG-1/RC4")}
        self.assertIn(says + ".\n", self.combine(("Darwin-arm64", {"UPG-1": "PASS"}, {}, {"halves": halves}))[0].stdout)
        # The other half needs both returns, and this one needs its own.
        self.assertEqual(row({"UPG-1": once, "UPG-1/RC4": once})["state"], "FAIL")
        self.assertEqual(row({"UPG-1": twice, "UPG-1/RC4": ()})["state"], "FAIL")

    def test_a_hanging_test_is_no_result_and_leaves_nothing_running(self):
        state, private, _, _ = self.one(RAN + '''proven("fine")
  stubborn = "trap '' TERM; while :; do sleep 0.2; done"
  folder = Path(os.environ["V3_WORK"]) / "home/left-running"
  subprocess.Popen(["/bin/sh", "-c", stubborn, str(folder)], start_new_session=True)
  Path(os.environ["V3_BIN"], "started").touch()
  time.sleep(60)
''', seconds=5)
        self.assertTrue((self.root / "started").exists())
        self.assertEqual(state, "NO RESULT")
        self.assertIn("the runner stopped this test", private)
        table = subprocess.run(["ps", "-axwwo", "command="], capture_output=True, text=True).stdout
        self.assertNotIn("home/left-running", "\n".join(row for row in table.splitlines() if self.root.name in row))

    def test_a_program_whose_command_names_nothing_is_stopped_too(self):
        state, _, _, _ = self.one(RAN + """proven("fine")
  left = subprocess.Popen(["/bin/sleep", "4321"], start_new_session=True)
  (Path(os.environ["V3_WORK"]) / "sessions").write_text(str(left.pid))
  Path(os.environ["V3_BIN"], "left").write_text(str(left.pid))
""")
        self.assertEqual(state, "PASS")
        with self.assertRaises(ProcessLookupError):
            os.kill(int((self.root / "left").read_text()), 0)

    def combine(self, *results, options=()):
        """Each result: (platform, {check: state, or None when it was not tried}, {field: another value}, {row field}, also as
        a function of the check)."""
        spec = importlib.util.spec_from_file_location("run", self.run_py)
        run = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(run)
        numbers = dict({check: number for number, (_, checks) in run.PATHS.items() for check in checks}, **{"PERF-1": 0})
        paths = []
        for number, (platform, states, changes, *row) in enumerate(results):
            rows = [dict({"check": check, "path": numbers[check], "state": states.get(check) or "NOT CONNECTED",
                          "ran": states.get(check) is not None, "test": "branch", "start": changes.get("start") or "home",
                          "test_file": f"scripts/v3-acceptance/path-{numbers[check]:02d}-x.py",
                          "test_sha256": "a", "helpers": {"scripts/v3-acceptance/v3home.py": "b" * 64}},
                         **((row[0](check) if callable(row[0]) else row[0]) if row and check in states else {})) for check in numbers]
            paths.append(self.root / f"result-{number}.json")
            paths[-1].write_text(json.dumps(dict({
                "schema": run.SCHEMA, "harness": run.harness(), "commit": "c" * 40, "platform": platform, "start": "home", "build": "shipped",
                "program_sha256": "e" * 64, "programs_sha256": "f" * 64, "part": None, "rows": rows,
                "passed": sorted(row["check"] for row in rows if row["state"] == "PASS")}, **changes)))
        done = subprocess.run([sys.executable, str(self.run_py.with_name("combine.py")), *map(str, paths), "--out",
                               str(self.root / "both.json"), *options], capture_output=True, text=True)
        rows = {row["check"]: row["state"] for row in json.loads((self.root / "both.json").read_text())["rows"]} \
            if not done.returncode else {}
        return done, rows

    def test_a_run_that_ended_early_names_fewer_helper_files(self):
        home, page = "scripts/v3-acceptance/v3home.py", "scripts/page.mjs"
        full, early = {home: "b" * 64, page: "c" * 64}, {home: "b" * 64}

        def both(first, second, state="NO RESULT", **row):
            return self.combine(("Linux-aarch64", {"CC-4": state}, {}, dict(row, helpers=first)),
                                ("Darwin-arm64", {"CC-4": "PASS"}, {}, {"helpers": second}))
        for used in (early, {}):  # one that found its port taken never started its test
            with self.subTest(used):
                done, rows = both(used, full, outside=["port"])
                self.assertEqual((done.returncode, rows.get("CC-4")), (0, "NO RESULT"), done.stderr)
        self.assertIn("another version of its test or of a helper", both(dict(early, **{page: "d" * 64}), full)[0].stderr)
        self.assertIn("does not say which helper files", both({}, full, state="PASS")[0].stderr)
        # A PASS that says it did not run is refused in words too, also when it says nothing about its files.
        self.assertIn("refused: ", both(None, full, state="PASS", ran=False)[0].stderr)

    def test_a_check_closes_only_when_all_three_systems_pass(self):
        checks = ("CORE-1", "BUS-1", "NS-1", "KIT-2", "CC-1", "CC-2")
        mac = dict(zip(checks, ("PASS", "PASS", "PASS", "PASS", None, None)))
        arm = dict(zip(checks, ("PASS", "PASS", "PASS", "PASS", None, None)))
        intel = dict(zip(checks, ("PASS", "FAIL", "NO RESULT", None, "PASS", None)))
        done, rows = self.combine(("Darwin-arm64", mac, {}), ("Linux-aarch64", arm, {}), ("Linux-x86_64", intel, {}))
        self.assertEqual([rows[check] for check in checks],
                         ["PASS", "FAIL", "NO RESULT", "NO RESULT", "NO RESULT", "NOT CONNECTED"])
        self.assertIn("0 of 32 checks are closed. 1 pass on Mac ARM64, Linux ARM64, Linux x86-64", done.stdout)
        self.assertRegex(done.stdout, r"(?m)^KIT-2 +NO RESULT +PASS +PASS +not run +Linux x86-64: not run$")
        self.assertRegex(done.stdout, r"(?m)^CC-1 .*Mac ARM64: not run; Linux ARM64: not run$")
        self.assertRegex(done.stdout, r"(?m)^CC-2 +NOT CONNECTED +not run +not run +not run$")
        one, systems = {"CC-4": "PASS"}, ("Darwin-arm64", "Linux-aarch64", "Linux-x86_64")
        names = dict(zip(systems, ("Mac ARM64", "Linux ARM64", "Linux x86-64")))
        for missing in systems:
            with self.subTest(f"without {missing}"):
                rest = [(system, one, {}) for system in systems if system != missing]
                # No result file, and one in which this check was not tried.
                for results in (rest, [*rest, (missing, {}, {})], [*rest, rest[0]]):
                    done, rows = self.combine(*results)
                    self.assertEqual(rows["CC-4"], "NO RESULT", done.stderr)
                    self.assertRegex(done.stdout, rf"(?m)^CC-4 +NO RESULT .* {names[missing]}: not run$")
                # A failure stays a failure, also while another system has no result.
                failed = [(system, {"CC-4": "FAIL"}, {}) if system == rest[0][0] else (system, one, {})
                          for system, _, _ in rest]
                self.assertEqual(self.combine(*failed)[1]["CC-4"], "FAIL")
                self.assertEqual(self.combine(*rest, (missing, {"CC-4": "FAIL"}, {}))[1]["CC-4"], "FAIL")
        # Two results from one system: the worse one counts.
        every = [(system, one, {}) for system in systems]
        self.assertEqual(self.combine(*every)[1]["CC-4"], "PASS")
        self.assertEqual(self.combine(*every, ("Linux-aarch64", {"CC-4": "FAIL"}, {}))[1]["CC-4"], "FAIL")
        # Linux ARM64 from the lab and from GitHub: a run that found nothing out for a reason outside Home is set aside and
        # named in the row. It hides no failure and no missing part, whatever the order, and makes no quick pass count.
        lab, github = ("Linux-aarch64", {"CC-4": "NO RESULT"}, {}, {"outside": ["service"]}), ("Linux-aarch64", one, {})
        others = [result for result in every if result[0] != "Linux-aarch64"]
        for both in ((lab, github), (github, lab)):
            done, rows = self.combine(*others, *both)
            self.assertEqual(rows["CC-4"], "PASS", done.stderr)
            self.assertRegex(done.stdout, r"(?m)^CC-4 +passes on all 3 .*Linux ARM64: [^/]+/result-\d\.json set aside, a public "
                             r"service could not be reached$")
            aside, = json.loads((self.root / "both.json").read_text())["rows"][
                [row["check"] for row in json.loads((self.root / "both.json").read_text())["rows"]].index("CC-4")]["set_aside"]
            self.assertEqual((aside["system"], aside["reason"]), ("Linux ARM64", "a public service could not be reached"))
            # Any other NO RESULT is a run that may have failed: a pass beside it closes nothing, however often it is repeated.
            for state in ("FAIL", "NOT CONNECTED", "NO RESULT"):
                found = ("Linux-aarch64", {"CC-4": state}, {})
                for three in ((*both, found), (found, *both), (both[0], found, both[1])):
                    self.assertEqual(self.combine(*others, *three)[1]["CC-4"], state)
        self.assertEqual(self.combine(*others, github, ("Linux-aarch64", {"CC-4": "NO RESULT"}, {}), github)[1]["CC-4"],
                         "NO RESULT")
        for state, kinds in (("NO RESULT", ["slow"]), ("NO RESULT", []), ("NO RESULT", "port"), ("FAIL", ["port"])):
            odd = ("Linux-aarch64", {"CC-4": state}, {}, {"outside": kinds})
            self.assertIn("a reason outside Home", self.combine(*others, github, odd)[0].stderr)
        self.assertEqual(self.combine(*others, lab)[1]["CC-4"], "NO RESULT")
        self.assertEqual(self.combine(*others, lab, ("Linux-aarch64", one, {"build": "quick"}))[1]["CC-4"], "NO RESULT")
        self.assertIn("different commits", self.combine(*others, ("Linux-aarch64", one, {"commit": "d" * 40}))[0].stderr)
        # With the quick start a pass is shown and counts for nothing. A failure counts, and a pass with the person's
        # start beside it counts too.
        quick, system = {"start": "gateway"}, "Linux-aarch64"
        rest = [result for result in every if result[0] != system]
        gateway = (system, one, quick, quick)
        done, rows = self.combine(*rest, gateway)
        self.assertEqual(rows["CC-4"], "NO RESULT", done.stderr)
        self.assertRegex(done.stdout, r"(?m)^CC-4 +NO RESULT +PASS +quick only +PASS +Linux ARM64: not started as a person")
        self.assertEqual(self.combine(*every, gateway)[1]["CC-4"], "PASS")
        self.assertEqual(self.combine(*rest, (system, {"CC-4": "FAIL"}, quick, quick))[1]["CC-4"], "FAIL")
        self.assertEqual(self.combine(*every, (system, {"CC-4": "FAIL"}, quick, quick))[1]["CC-4"], "FAIL")
        # The same for a build that no release ships, and both reasons are named.
        for build in ("quick", "given"):
            done, rows = self.combine(*rest, (system, one, {"build": build}))
            self.assertEqual(rows["CC-4"], "NO RESULT", done.stderr)
            self.assertRegex(done.stdout, r"(?m)^CC-4 .*quick only +PASS +Linux ARM64: not what a release ships$")
        done = self.combine(*rest, (system, one, dict(quick, build="quick"), quick))[0]
        self.assertIn("Linux ARM64: not started as a person does and not what a release ships", done.stdout)
        # A check that needs two Homes at once may have the second one that way, and the table says which. No other may.
        beside = {"start": "home+second"}
        done, rows = self.combine(*rest, (system, one, {}, beside))
        self.assertEqual(rows["CC-4"], "PASS", done.stderr)
        self.assertIn("CC-4: the publisher's Home was started with `elastos gateway`", done.stdout)
        three = {"CORE-3": "PASS"}
        self.assertEqual(self.combine(*((name, three, {}) for name in systems if name != system),
                                      (system, three, {}, beside))[1]["CORE-3"], "NO RESULT")
        # A check that uses no Home at all.
        # Only a check of the developer's commands alone may do that, and never in a run with the quick start.
        done, rows = self.combine(*rest, (system, one, {}, {"start": "none"}))
        self.assertEqual(rows["CC-4"], "NO RESULT")
        self.assertRegex(done.stdout, r"(?m)^CC-4 .*quick only +PASS +Linux ARM64: no Home was started$")
        for whole, wanted in (({}, "PASS"), ({"start": "gateway"}, "NO RESULT")):
            told = [(name, {"CC-2": "PASS"}, whole, {"start": "none"}) for name in systems]
            self.assertEqual(self.combine(*told)[1]["CC-2"], wanted)
        # A check that no result names is not closed.
        self.assertEqual(self.combine(*every, options=["--require-all"])[0].returncode, 1)
        self.assertEqual(self.combine(*((system, {}, {}) for system in systems),
                                      options=["--require-all"])[0].returncode, 1)

    def test_a_check_in_two_halves_needs_both(self):
        def halves(first, second):
            blocks = "".join(f' with c.check("{name}") as proven:\n  home = install(c); home.run("version")\n  {what}\n'
                             for name, what in (("WEB-1", first), ("WEB-1/B", second)) if what)
            _, rows, result = self.table({"path-09-a.py": USE + 'with Case("WEB-1") as c:\n' + blocks}, "--path", "9")
            self.assertEqual("WEB-1" in result["passed"], rows["WEB-1"]["state"] == "PASS")
            return rows["WEB-1"]
        good, bad, slow = 'proven("fine")', 'assert False, "wrong"', 'raise TimeoutError("slow")'
        for first, second, state in ((good, good, "PASS"), (good, bad, "FAIL"), (bad, good, "FAIL"), (good, None, "NO RESULT"),
                                     (None, good, "NO RESULT"), (good, slow, "NO RESULT"), (slow, bad, "FAIL"),
                                     (good, 'raise NotConnected("no")', "NOT CONNECTED")):
            with self.subTest(first=first, second=second):
                row = halves(first, second)
                self.assertEqual(row["state"], state, self.private.read_text())
                self.assertIn("WEB-1/B, with the test's own servers, proves", row["reason"])
                self.assertEqual(set(row["halves"]), {"WEB-1", "WEB-1/B"})
        # A reason outside Home in one half says nothing about the other half, which may have found something out.
        def part(kind):
            return USE.replace("import Case", "import Outside, Case") + 'with Case("WEB-1") as c:\n' + "".join(
                f' with c.check("{name}") as proven:\n  home = install(c); home.run("version")\n  {what}\n'
                for name, what in (("WEB-1", 'raise Outside("service", "down")'), ("WEB-1/B", kind)))
        for what, wanted in ((good, ["service"]), ('raise Outside("tool", "none")', ["service", "tool"]), (bad, None),
                             (slow, None), ('raise NotConnected("no")', None)):
            with self.subTest(what):
                row = self.table({"path-09-a.py": part(what)}, "--path", "9")[1]["WEB-1"]
                self.assertEqual(row.get("outside"), wanted, self.private.read_text())
        # The table of three systems: a half that is missing, or a word that is better than the worse half, is refused.
        systems = ("Darwin-arm64", "Linux-aarch64", "Linux-x86_64")

        def told(state, first="PASS", second="PASS", start="home", **more):
            both = {"WEB-1": {"state": first, "start": start}, "WEB-1/B": {"state": second, "start": "gateway"}}
            row = dict({"start": start, "halves": both}, **more)
            return self.combine(*((name, {"WEB-1": state}, {}, row) for name in systems))
        done, rows = told("PASS")
        self.assertEqual(rows["WEB-1"], "PASS", done.stderr)
        self.assertIn("WEB-1: WEB-1 itself, with the real public addresses, proves", done.stdout)
        self.assertEqual(told("PASS", start="gateway")[1]["WEB-1"], "NO RESULT")
        for name, result in {"no halves": told("PASS", halves=None), "one half": told("PASS", halves={
                "WEB-1": {"state": "PASS", "start": "home"}}), "a better word": told("PASS", second="FAIL"),
                "a hidden failure": told("NO RESULT", second="FAIL"), **{name: told("PASS", halves={
                    "WEB-1": {"state": "PASS", **first}, "WEB-1/B": {"state": "PASS", **second}})
                    for name, first, second in (
                        ("a row that hides how its own half was started", {"start": "gateway"}, {"start": "gateway"}),
                        ("a second half that used no Home", {"start": "home"}, {"start": "none"}),
                        ("a second half without its start", {"start": "home"}, {}),
                        ("a second half with an unknown start", {"start": "home"}, {"start": "somehow"}))}}.items():
            with self.subTest(name):
                self.assertIn("refused", result[0].stderr)
        aside = told("NO RESULT", "NO RESULT", "NOT CONNECTED", outside=["service"])
        self.assertIn("would set WEB-1 aside", aside[0].stderr)
        halved = {"halves": {"CC-4": {"state": "PASS", "start": "home"}}}
        self.assertIn("refused", self.combine((systems[0], {"CC-4": "PASS"}, {}, halved))[0].stderr)

    def test_the_demo_script_says_what_each_journey_cannot_do_yet(self):
        spec = importlib.util.spec_from_file_location("run", self.run_py)
        run = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(run)
        told = " ".join((HERE.parent / "docs/V3_DEMO.md").read_text().split())
        steps = told.partition("## What to say about")[2].partition("## After the call")[0].lower()
        for number, (_, checks) in run.PATHS.items():
            for check in checks:
                if check in run.JOURNEYS:
                    self.assertIn(f"--path {number}", told, "the rehearsal leaves this journey out")
                    self.assertIn(check.lower(), steps)
                    for step, why in run.JOURNEYS[check].items():
                        self.assertIn(why.lower(), steps, step)

    def test_a_journey_is_never_better_than_its_worst_step(self):
        spec = importlib.util.spec_from_file_location("run", self.run_py)
        run = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(run)
        steps = list(run.JOURNEYS["E2E-3"])
        head = USE + 'import journey\nfrom v3home import NotConnected\nwith Case("E2E-3") as c:\n with c.check("E2E-3") as proven:\n'
        start, sized = (head + f'  way = journey.Journey(c, "E2E-3"{more})\n' for more in ("", ', sizes=("desk", "phone")'))
        used, end = '  install(c).run("version")\n', '  way.end(proven, "all of it")\n'

        def row(*words, before=used, after=end):
            """`words`: what happens in each step, in order."""
            text = start + before + "".join(
                f"  with way.step({name!r}):\n   {what}\n" for name, what in zip(steps, words)) + after
            done, rows, result = self.table({"path-23-a.py": text}, "--path", "23")
            self.assertEqual("E2E-3" in result["passed"], rows["E2E-3"]["state"] == "PASS")
            return rows["E2E-3"], done.stdout
        good, missing = "pass", 'raise NotConnected("a secret detail")'
        every = [good] * len(steps)
        told, _ = row(*every)
        self.assertEqual((told["state"], set(told["steps"].values())), ("PASS", {"PASS"}), self.private.read_text())
        # One that is not offered yet: the rest goes on, and the table says which one, and why in words of its own.
        told, shown = row(*every[:1], missing, *every[2:])
        self.assertEqual(told["state"], "NOT CONNECTED")
        self.assertEqual(list(told["steps"].values()).count("PASS"), len(steps) - 1)
        self.assertIn(f"NOT CONNECTED  {steps[1]}", shown)
        self.assertNotIn("a secret detail", shown)
        self.assertIn("a secret detail", self.private.read_text())
        # Every step that the program is known not to offer has its words in the table.
        known = [at for at, step in enumerate(steps) if run.JOURNEYS["E2E-3"][step]]
        self.assertTrue(known)
        for at in known:
            shown = row(*every[:at], missing, *every[at + 1:])[1]
            self.assertIn(f"NOT CONNECTED  {steps[at]}: {run.JOURNEYS['E2E-3'][steps[at]]}", shown)
            self.assertNotIn("a secret detail", shown)
        # One that breaks ends the journey, and what comes after it was not tried.
        told, _ = row(*every[:2], 'assert False, "wrong"', *every[3:])
        self.assertEqual((told["state"], list(told["steps"].values())[2:4]), ("FAIL", ["FAIL", "NO RESULT"]))
        self.assertEqual(row(*every[:2], 'raise TimeoutError("slow")')[0]["state"], "NO RESULT")
        # A step that the test left out, told twice, or proved without the installed program.
        self.assertEqual(row(*every[:-1])[0]["state"], "NO RESULT")
        again = f'  (Path(os.environ["V3_WORK"]) / "steps").open("a").write("E2E-3\\t" + {steps[0]!r} + "\\tPASS\\tagain\\n")\n'
        self.assertEqual(row(*every, after=again + end)[0]["steps"][steps[0]], "NO RESULT")
        self.assertEqual(set(row(*every, before="")[0]["steps"].values()), {"NO RESULT"})
        # At two sizes the worse word counts, and one size alone is not enough.
        for said, state in (((("desk", "PASS"), ("phone", "PASS")), "PASS"), ((("desk", "PASS"), ("phone", "FAIL")), "FAIL"),
                            ((("desk", "PASS"),), "NO RESULT")):
            text = sized + used + "".join(f"  way.tell({steps[0]!r}, {word!r}, 'why', {size!r})\n" for size, word in said)
            rows = self.table({"path-23-a.py": text}, "--path", "23")[1]
            self.assertEqual(rows["E2E-3"]["steps"][steps[0]], state, said)
        # The table of three systems refuses a result that hides a step.
        systems, whole = ("Darwin-arm64", "Linux-aarch64", "Linux-x86_64"), dict.fromkeys(steps, "PASS")

        def three(state, told):
            return self.combine(*((name, {"E2E-3": state}, {}, {"steps": told}) for name in systems))
        self.assertEqual(three("PASS", whole)[1]["E2E-3"], "PASS")
        done, rows = three("NOT CONNECTED", dict(whole, **{steps[1]: "NOT CONNECTED"}))
        self.assertEqual(rows["E2E-3"], "NOT CONNECTED", done.stderr)
        self.assertIn(f"E2E-3, {steps[1]}: NOT CONNECTED on Linux ARM64, NOT CONNECTED on Linux x86-64", done.stdout)
        for told in (None, {}, dict(whole, **{steps[1]: "FAIL"}), dict(whole, **{steps[1]: "FINE"}),
                     {name: "PASS" for name in steps[1:]}):
            self.assertIn("refused", three("PASS", told)[0].stderr, told)
        self.assertIn("refused", self.combine((systems[0], {"CC-4": "PASS"}, {}, {"steps": whole}))[0].stderr)

    def test_only_a_reason_outside_home_is_marked_so(self):
        def row(ending, after=""):
            start = "import v3home\nfrom v3home import NoResult\n"
            return self.table({"path-04-a.py": start + RAN + ending + "\n" + after}, "--path", "4")[1]["CC-4"]
        spec = importlib.util.spec_from_file_location("run", self.run_py)
        run = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(run)
        kinds = subprocess.run([sys.executable, "-c", "import v3home; print(*v3home.Outside.KINDS)"], capture_output=True,
                               text=True, cwd=self.run_py.parent).stdout.split()
        self.assertEqual(sorted(run.OUTSIDE), sorted(kinds))
        for kind, words in run.OUTSIDE.items():
            told = row(f'raise v3home.Outside("{kind}", "not here")')
            self.assertEqual((told["state"], told["outside"]), ("NO RESULT", [kind]))
            # The table says it in plain words, and never what the test itself wrote.
            self.assertEqual(told["reason"], f"the test could not find out: {words}")
        for ending in ('raise NoResult("[port] taken")', 'raise TimeoutError("[tool] none")', 'assert False, "[service] down"',
                       'raise v3home.Outside("slow", "busy")', 'proven("fine")'):
            with self.subTest(ending):
                told = row(ending)
                self.assertNotIn("outside", told)
                if told["state"] == "NO RESULT":  # nobody is told that the machine was at fault, or that it was busy
                    self.assertEqual(told["reason"], run.NEUTRAL["NO RESULT"])
                    self.assertIn("names no reason outside Home", told["reason"])
                    self.assertNotIn("busy", told["reason"])
        # The test goes wrong afterwards as well: then nobody knows what happened to Home.
        self.assertNotIn("outside", row('raise v3home.Outside("tool", "not here")', "import os\nos._exit(3)\n"))

    def test_the_table_says_which_check_has_no_test_yet(self):
        """SEC-CON-2 on a commit whose path 1 asks for CORE-2 only: nobody shall take that for a machine's fault."""
        text = RAN.replace("CC-4", "CORE-2")
        rows = self.table({"path-01-a.py": text + 'proven("fine")\n'}, "--path", "1")[1]
        self.assertEqual((rows["CORE-2"]["state"], rows["SEC-CON-2"]["state"]), ("PASS", "NO RESULT"))
        self.assertEqual(rows["SEC-CON-2"]["reason"], "no test of this commit says anything about this check yet")
        self.assertNotIn("outside", rows["SEC-CON-2"])
        rows = self.table({"path-01-a.py": text + "import os\n  os._exit(3)\n"}, "--path", "1")[1]
        self.assertNotIn("no test", rows["SEC-CON-2"]["reason"])

    def test_a_journey_says_why_a_step_could_not_be_tried(self):
        told = self.table({"path-22-a.py": "import v3home\n" + RAN.replace("CC-4", "E2E-2")
                           + 'raise v3home.Outside("service", "down at 10.0.0.1")\n'}, "--path", "22")[1]["E2E-2"]
        self.assertEqual((told["state"], told["outside"]), ("NO RESULT", ["service"]))
        self.assertTrue(told["reason"].endswith("not all could be tried: a public service could not be reached"), told["reason"])

    def test_a_machine_without_kvm_or_without_the_builder_says_so(self):
        """CORE-1's last question, and the pinned builder of KIT-1 and CC-2: the reasons of GitHub's ARM machines."""
        home, bare = self.helper("v3home"), self.root / "no-programs"
        code = ast.parse((SOURCE / "path-02-app-install.py").read_text())
        raised = [ast.unparse(node.exc) for node in ast.walk(code) if isinstance(node, ast.Raise) and "KVM" in ast.unparse(node)]
        self.assertEqual([words.split(",")[0] for words in raised], ["Outside('kvm'", "Outside('tool'"])
        bare.mkdir()
        sealed = self.helper("sealed_builder")
        with mock.patch.dict(os.environ, {"PATH": str(bare)}), self.assertRaisesRegex(Exception, r"^\[builder\] this machine needs"):
            sealed.ask({"builder_image": "example/none"}, self.root)
        self.assertIn("builder", home.Outside.KINDS)

    def test_path_10_hands_on_every_program_that_the_harness_would_build(self):
        """A machine that only tries programs has no crates, and `cargo build --offline` ends there. So the package step is
        given bundle-cid as well, and the harness then starts no Cargo."""
        text = (SOURCE / "path-10-updates.py").read_text().replace('HOP = script("update-hop-compare")', "")
        text, _, _ = text.partition('\nwith Case("UPG-1", "UPG-1/RC4", "E2E-5")')
        text += """
HOP = type("Harness", (), {"CLI_PIN_ENV": "PIN"})
support = lambda case, env: WORK / "support"
outside = lambda *_: None
asked = []
def answer(command, **_):
    asked.append(command)
    return subprocess.CompletedProcess(command, 0 if "build-ci-hop" in command else 1, "{}", "the end of this test")
subprocess.run = answer
with Case("UPG-1", "E2E-5") as case:
    with case.check("UPG-1") as proven:
        try:
            journey(case, "3.0.0", dict.fromkeys(("new", "next", "never-ready"), WORK / "program"), {},
                    lambda env: (WORK / "previous", WORK / "pin.json"))
        except NoResult:
            step, = [words for words in asked if "generate-ci-hop" in words]
            given = step[step.index("--bundle-cid") + 1]
            assert given == str(Path(os.environ["V3_BIN"]) / "bundle-cid"), given
            raise NoResult("bundle-cid was handed on")
"""
        self.table({"path-10-updates.py": text}, "--path", "10", extra={"V3_COMMIT": "a" * 40})
        self.assertIn("bundle-cid was handed on", self.private.read_text())

    def test_each_path_is_in_one_part(self):
        run = self.runner()
        self.assertEqual(sorted(path for paths in run.PARTS.values() for path in paths), sorted(run.PATHS))
        self.assertEqual(list(run.PARTS), list(range(1, len(run.PARTS) + 1)))

    def test_a_divided_run_needs_all_its_parts_with_the_same_programs(self):
        run = self.runner()
        every = {check: "PASS" for _, checks in run.PATHS.values() for check in checks if check not in {*run.HALVES, *run.JOURNEYS}}
        whole = [("Darwin-arm64", every, {}), ("Linux-aarch64", every, {})]

        def part(number, **changes):
            own = {check: "PASS" for path in run.PARTS[number] for check in run.PATHS[path][1] if check in every}
            return "Linux-x86_64", own, dict({"part": {"number": number, "of": len(run.PARTS)}}, **changes)
        parts = [part(number) for number in run.PARTS]
        done, rows = self.combine(*whole, *parts)
        self.assertEqual({check for check, state in rows.items() if state == "PASS"}, set(every), done.stderr)
        self.assertNotIn("has no result", done.stdout)
        other = {"programs_sha256": "a" * 64}
        for number in run.PARTS:
            with self.subTest(number):
                rest = [one for one in parts if one[2]["part"]["number"] != number]
                done, rows = self.combine(*whole, *rest)
                gone = part(number)[1]
                self.assertEqual({check for check, state in rows.items() if state == "PASS"}, set(every) - set(gone), done.stderr)
                for check in gone:
                    self.assertRegex(done.stdout, rf"(?m)^{check} +NO RESULT +PASS +PASS +not run +Linux x86-64: not run$")
                self.assertIn(f"Linux x86-64: part {number} of 3 has no result (paths {', '.join(map(str, run.PARTS[number]))}).",
                              done.stdout)
                self.assertEqual(json.loads((self.root / "both.json").read_text())["parts_without_result"], {"Linux x86-64": [number]})
                # A part of another run fills no gap, whatever differs: the program, one beside it, the build or the start.
                for changes in (other, {"program_sha256": "a" * 64}, {"build": "quick"}, {"start": "gateway"}):
                    self.assertIn("Linux x86-64 are not one run", self.combine(*whole, *rest, part(number, **changes))[0].stderr)
                    # Nor does it help to have the other parts of both.
                    self.assertIn("Linux x86-64 are not one run", self.combine(*whole, *parts, part(number, **changes))[0].stderr)
                self.assertIn("different commits", self.combine(*whole, *rest, part(number, commit="d" * 40))[0].stderr)
        # Two whole runs may stand beside each other, and the worse one counts.
        self.assertEqual(self.combine(*whole, *parts, *(part(number, **other) for number in run.PARTS))[1]["CC-4"], "PASS")
        system, states, changes = part(1, **other)
        worse = (system, dict(states, **{"CC-4": "FAIL"}), changes)
        self.assertEqual(self.combine(*whole, *parts, worse, part(2, **other), part(3, **other))[1]["CC-4"], "FAIL")
        # Another system has programs of its own, in parts or not.
        self.assertEqual(self.combine(whole[0], *((("Linux-aarch64", *part(number, **other)[1:])) for number in run.PARTS),
                                      *parts)[1]["CC-4"], "PASS")

    def test_a_missing_part_is_named_only_for_paths_that_nobody_tried(self):
        run = self.runner()

        def tried(system, *paths, **changes):
            def whole(check):
                half = {"state": "PASS", "start": changes.get("start") or "home"}
                return {"steps": dict.fromkeys(run.JOURNEYS[check], "PASS")} if check in run.JOURNEYS else \
                    {"halves": {check: half, run.HALVES[check][0]: half}} if check in run.HALVES else {}
            return system, {check: "PASS" for path in paths or run.PATHS for check in run.PATHS[path][1]}, changes, whole
        arm, lost = "Linux-aarch64", run.PARTS[3]
        quick, gateway = {"build": "quick"}, {"start": "gateway"}
        for name, others, left, changes in (
                ("nothing else", [], lost, {}),
                ("a whole result", [tried(arm)], (), {}),
                ("only path 10", [tried(arm, 10)], [path for path in lost if path != 10], {}),
                ("the paths one by one", [tried(arm, path) for path in lost], (), {}),
                # What closes nothing does not stand in for a part that would.
                ("a whole quick result", [tried(arm, **quick)], lost, {}),
                ("a whole result with the gateway", [tried(arm, **gateway)], lost, {}),
                ("quick parts and a whole quick result", [tried(arm, **quick)], (), quick),
                ("quick parts and a whole result", [tried(arm)], (), quick)):
            with self.subTest(name):
                parts = [tried(arm, *run.PARTS[number], part={"number": number, "of": 3}, **changes) for number in (1, 2)]
                done, rows = self.combine(tried("Darwin-arm64"), tried("Linux-x86_64"), *parts, *others)
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertEqual([line for line in done.stdout.splitlines() if "has no result" in line], [
                    f"Linux ARM64: part 3 of 3 has no result (paths {', '.join(map(str, left))})."] if left else [])
                self.assertEqual(json.loads((self.root / "both.json").read_text())["parts_without_result"],
                                 {"Linux ARM64": [3]} if left else {})
                if not left and not changes:
                    self.assertEqual({rows[check] for path in lost for check in run.PATHS[path][1]}, {"PASS"})

    def test_programs_are_handed_on_with_their_hashes(self):
        """One machine builds, others try their part with the very same programs, and nobody takes anything else."""
        tree, tools, file = self.root / "tree", self.root / "tools", self.root / "handed/programs.tar"
        for folder in (tree / "elastos", tree / "scripts", tools):
            folder.mkdir(parents=True)
        (tree / "components.json").write_text('{"external": {}}')
        (tree / "elastos/Cargo.toml").write_text('[workspace.package]\nversion = "3.0.0"\n')
        (tree / "scripts/update-hop-compare.py").write_text("""import json, os, sys
if sys.argv[1] == "keep-source-release":
    os.makedirs(sys.argv[2])
    open(sys.argv[2] + "/release.tar", "w").write("rc.4")
    os.chmod(sys.argv[2] + "/release.tar", 0o700)
    sys.exit(print(json.dumps({"folder": sys.argv[2]})))
os.makedirs(sys.argv[2] + "/never-ready-source/elastos")
print(json.dumps({"version": "3.0.1"}))
""")
        commit = self.save()
        (tools / "cargo").write_text("""#!/bin/sh
echo built >> "$BUILDS"
case "$*" in *elastos-server*) name=elastos ;; *) name=bundle-cid ;; esac
mkdir -p "$CARGO_TARGET_DIR/release"; file="$CARGO_TARGET_DIR/release/$name"; rm -f "$file"
printf '#!/bin/sh\necho %s\n' "$name $ELASTOS_RELEASE_VERSION" > "$file"; chmod 755 "$file"
echo '{"reason":"compiler-artifact","target":{"name":"'$name'"},"executable":"'$file'"}'
""")
        (tools / "cargo").chmod(0o755)
        for path in self.run_py.parent.glob("path-*.py"):
            path.unlink()
        (self.run_py.parent / "path-04-a.py").write_text(CHECK + """assert "elastos 3.0.0" in install(c).run("version")
  names = sorted(path.name for path in Path(os.environ["V3_BIN"]).iterdir())
  assert names == ["bundle-cid", "elastos"], names
  proven("the handed program")
""")
        (self.run_py.parent / "path-10-a.py").write_text(USE + """with Case("UPG-1") as c:
 with c.check("UPG-1") as proven:
  assert "elastos 3.0.0" in install(c).run("version")
  assert "elastos 3.0.1" in (Path(os.environ["V3_LATER"]) / "next").read_text()
  assert os.access(Path(os.environ["V3_LATER"]) / "never-ready", os.X_OK)
  proven("the later releases came along")
 with c.check("UPG-1/RC4") as proven:
  assert "elastos 3.0.0" in install(c).run("version")
  assert (Path(os.environ["V3_EARLIER"]) / "release.tar").read_text() == "rc.4"
  proven("the earlier release came along")
""")
        clean = {name: value for name, value in os.environ.items() if name not in (
            "GITHUB_STEP_SUMMARY", "CI", "GITHUB_ACTIONS", "V3_COMMIT", "V3_BUILT", "V3_BIN", "V3_TREE", "V3_LATER", "V3_EARLIER", "V3_BUILD", "V3_START")}

        def script(target, *options, where=tree, **more):
            return subprocess.run(
                [str(self.run_py.parent.parent / "v3-installed-binary-acceptance.sh"), "--tree", str(where), *map(str, options)],
                env=dict(clean, PATH=f"{tools}:{os.environ['PATH']}", CARGO_TARGET_DIR=str(self.root / target),
                         RUNNER_TEMP=str(self.root), BUILDS=str(self.root / "builds"), **more), capture_output=True, text=True)
        made = script("target", "--build-only", "--hand-on", file)
        self.assertEqual(made.returncode, 0, made.stderr)
        sha256 = hashlib.sha256(file.read_bytes()).hexdigest()
        self.assertEqual(made.stdout.split(), [sha256])
        self.assertEqual(sorted(path.name for path in (self.root / "target").iterdir()), ["release", "v3-later-quick"])
        builds = (self.root / "builds").read_text()

        def tried(part, *handed, **more):
            shutil.rmtree(self.root / "out", ignore_errors=True)
            done = script("elsewhere", "--part", part, "--handed", *(handed or (file, sha256)), "--out", self.root / "out",
                          "--private", self.private, **more)
            result = self.root / "out/v3-acceptance.json"
            return done, json.loads(result.read_text()) if result.is_file() else None
        results = []
        for part, check in ((1, "CC-4"), (3, "UPG-1")):
            done, result = tried(part)
            self.assertEqual(result and result["passed"], [check], done.stderr + (self.private.read_text() if result else ""))
            self.assertEqual((result["commit"], result["build"], result["part"]), (commit, "quick", {"number": part, "of": 3}))
            self.assertIn(f"This is part {part} of 3 of a divided run", done.stdout)
            self.assertEqual({row["path"] for row in result["rows"] if row["ran"]} - set(self.runner().PARTS[part]), set())
            results.append(result)
        self.assertEqual(len({(result["program_sha256"], result["programs_sha256"]) for result in results}), 1)
        self.assertRegex(done.stdout, r"(?m)^CC-4 .*in part 1 of this divided run$")
        self.assertEqual((self.root / "builds").read_text(), builds)  # nothing was built again
        self.assertEqual(sorted(path.name for path in (self.root / "elsewhere").iterdir()), ["v3-earlier", "v3-later-quick"])

        def packed(name, change):
            """The same file with one thing changed, and its own true SHA-256."""
            folder, other = self.root / f"opened-{name}", self.root / f"{name}.tar"
            with tarfile.open(file) as archive:
                for member in archive.getmembers():
                    (folder / member.name).parent.mkdir(parents=True, exist_ok=True)
                    (folder / member.name).write_bytes(archive.extractfile(member).read())
            change(folder)
            with tarfile.open(other, "w") as archive:
                for path in sorted(path for path in folder.rglob("*") if not path.is_dir()):
                    archive.add(path, str(path.relative_to(folder)))
            return other, hashlib.sha256(other.read_bytes()).hexdigest()

        def told(**changes):
            def change(folder):
                place = folder / "programs.json"
                place.write_text(json.dumps(dict(json.loads(place.read_text()), **changes)))
            return change
        same = packed("same", lambda folder: None)
        self.assertEqual(tried(1, *same)[1]["passed"], ["CC-4"])
        changed = self.root / "changed.tar"
        changed.write_bytes(file.read_bytes() + b"x")
        for name, handed, why, more in (
                ("another file", (changed, sha256), "is not the file that the building machine handed on", {}),
                ("no SHA-256", (file, ""), "is not the file that the building machine handed on", {}),
                ("no file", (self.root / "nowhere", sha256), "is not the file that the building machine handed on", {}),
                ("another build", (file, sha256), "build quick instead of shipped", {"V3_BUILD": "shipped"}),
                ("another commit", packed("commit", told(commit="d" * 40)), f"commit {'d' * 40} instead of {commit}", {}),
                ("another system", packed("system", told(platform="Windows-x86_64")), "platform Windows-x86_64 instead of", {}),
                ("no list", packed("list", lambda folder: (folder / "programs.json").unlink()), "does not fit", {}),
                ("a changed program", packed("program", lambda folder: (folder / "programs/bundle-cid").write_text("x")),
                 "holds another programs/bundle-cid than it lists", {}),
                ("a changed later release", packed("later", lambda folder: (folder / "later/next").write_text("x")),
                 "holds another later/next than it lists", {}),
                ("a changed earlier release", packed("earlier", lambda folder: (folder / "earlier/release.tar").write_text("x")),
                 "holds another earlier/release.tar than it lists", {}),
                ("one more program", packed("more", lambda folder: (folder / "programs/more").write_text("x")),
                 "does not hold exactly the programs that it lists", {}),
                ("one program less", packed("less", lambda folder: (folder / "programs/bundle-cid").unlink()),
                 "does not hold exactly the programs that it lists", {}),
                ("a link", packed("link", lambda folder: ((folder / "programs/elastos").unlink(),
                                                          (folder / "programs/elastos").symlink_to("/bin/sh"))),
                 "does not hold exactly the programs that it lists", {})):
            with self.subTest(name):
                done, result = tried(1, *handed, **more)
                self.assertEqual((done.returncode, result), (2, None), done.stderr)
                self.assertIn(why, done.stderr)
                self.assertEqual(list((self.root / "elsewhere").iterdir()), [])
        # A tree with a change of its own is not that commit, and neither is a later one. Such a build hands nothing on.
        (tree / "more").write_text("mine")
        self.assertIn(f"commit {commit} instead of {commit}-dirty", tried(1)[0].stderr)
        done = script("target", "--build-only", "--hand-on", self.root / "dirty.tar")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("nobody can tell which commit these programs are", done.stderr)
        self.assertFalse((self.root / "dirty.tar").exists())
        later = self.save()
        self.assertIn(f"commit {commit} instead of {later}", tried(1)[0].stderr)
        # What goes together, and that programs of somebody's own folder are never deleted or handed on.
        own = self.root / "own"
        own.mkdir()
        (own / "elastos").write_text("mine")
        for wrong in (("--part", "1", "--path", "4"), ("--part", "4"), ("--hand-on", file), ("--handed", file, sha256, "--build-only"),
                      ("--handed", file, sha256, "--bin", own), ("--bin", own, "--build-only", "--hand-on", file)):
            with self.subTest(wrong):
                self.assertEqual(script("target", *wrong).returncode, 2)
        script("target", "--bin", own, "--build-only", "--out", self.root / "out")
        self.assertTrue((own / "elastos").is_file())

    def test_a_result_that_contradicts_itself_is_refused(self):
        one, row = {"CC-4": "PASS"}, {"check": "CC-4", "path": 4, "state": "PASS", "ran": True}
        for name, result in {
                "no program": ("Linux-x86_64", one, {"program_sha256": None}),
                "no word about the other programs": ("Linux-x86_64", one, {"programs_sha256": None}),
                "a part that is not there": ("Linux-x86_64", one, {"part": {"number": 4, "of": 3}}),
                "a part of another division": ("Linux-x86_64", one, {"part": {"number": 1, "of": 2}}),
                "a path of another part": ("Linux-x86_64", one, {"part": {"number": 2, "of": 3}}),
                "not counted by its runner": ("Linux-x86_64", one, {"passed": []}),
                "counted without a PASS": ("Linux-x86_64", {}, {"passed": ["CC-4"]}),
                "passed without a run": ("Linux-x86_64", one, {}, {"ran": False}),
                "a word nobody knows": ("Linux-x86_64", one, {}, {"state": "FINE"}),
                "in another path": ("Linux-x86_64", one, {}, {"path": 5}),
                "another path's test": ("Linux-x86_64", one, {}, {
                    "test_file": "scripts/v3-acceptance/path-02-app-install.py"}),
                "no test": ("Linux-x86_64", one, {}, {"test_file": None}),
                "a word for true": ("Linux-x86_64", one, {}, {"ran": "false"}),
                "rows missing": ("Linux-x86_64", one, {"rows": [row]}),
                "another system": ("Windows-x86_64", one, {}),
                "no word about the build": ("Linux-x86_64", one, {"build": None}),
                "a build nobody knows": ("Linux-x86_64", one, {"build": "mine"}),
                "no word about the start": ("Linux-x86_64", one, {"start": None}),
                "no word about one start": ("Linux-x86_64", one, {}, {"start": None}),
                "a person's start in a quick run": ("Linux-x86_64", one, {"start": "gateway"}, {"start": "home"}),
                "another kind of Mac": ("Darwin-x86_64", one, {})}.items():
            with self.subTest(name):
                self.assertIn("refused", self.combine(("Darwin-arm64", one, {}), result)[0].stderr)

    def test_path_5_compares_what_wallet_shows_with_what_the_chain_gets(self):
        """A stand-in for Home shows a payment, drawn by Wallet's own page, and sends that one or another one."""
        helpers = (SOURCE / "path-05-paid-content.py").read_text().split("\nwith Case(")[0]
        for name, change, state in (
                ("the one that was shown", "", "PASS"), ("another amount", "signed[4] = 1", "FAIL"),
                ("another address", "signed[3] += 1", "FAIL"), ("a higher price", "signed[1] *= 2", "FAIL"),
                ("more units", "signed[2] += 1", "FAIL"), ("another number", "signed[0] += 1", "FAIL"),
                ("an instruction", "signed[5] = 1", "FAIL"), ("twice", "times = 2", "FAIL"),
                ("before the person confirmed", "early = True", "FAIL"),
                ("another account shown", "account['address'] = '0x' + '7' * 40", "FAIL"),
                ("another amount shown", "shown['value'] = '0x1'", "FAIL")):
            with self.subTest(name):
                found, private, _, _ = self.one(helpers + RAN + f"""home, chain, early, times = c.homes[0], PaymentChain(), False, 1
  shutil.copytree({str(HERE.parent / 'capsules/wallet/browser')!r}, home.data / "capsules/wallet/browser")
  account = dict(account_id="a", chain_namespace="eip155:8453", address="0x" + "6" * 40)
  signed = [7, 1_234_567_890, 21_000, int("5e" * 20, 16), 12345678901234567, 0, 37, 1 << 255, 1 << 255]
  shown = dict(zip(("nonce", "gas_price", "gas_limit", "to", "value"), map(hex, signed)), chain_id=8453, data="0x")
  def raw(numbers):
      parts = [number.to_bytes((number.bit_length() + 7) // 8, "big") for number in numbers]
      body = b"".join(part if len(part) == 1 and part[0] < 128 else bytes([128 + len(part)]) + part for part in parts)
      return bytes([247 + 1, len(body)]) + body
  def app(path, body, token):
      send = lambda: [chain.answer(dict(id=1, method="eth_sendRawTransaction", params=["0x" + raw(signed).hex()]))["result"]
                      for _ in range(times)][0]
      if path.endswith("/review"):
          if early: send()
          told = dict(address=account["address"], review=dict(kind="payment", transaction=shown), review_hash="0x" + "ab" * 32)
          if account["address"][2] == "7": told["address"] = "0x" + "6" * 40
      else:
          told = dict(accounts=[account]) if path.endswith("/managed") else dict(completion_status="complete", transaction_hash=send())
      return type("Reply", (), dict(status=200, json=told))()
  home.app, home.step_up = app, lambda *_: "yes"
  {change}
  pay(home, chain, "page")
  proven("the chain got what Wallet showed")
""")
                self.assertEqual(found, state, private)

    def test_path_8_does_not_pass_without_the_ai_engine(self):
        """The end of the SEC-NSU test, with nothing in place of its journeys. Without the engine or its model nobody saw the
        lock end an answer. What went wrong elsewhere is still said first."""
        text = (SOURCE / "path-08-lock-and-keys.py").read_text()
        helpers, end = text.split("\nwith Case(")[0], text.split("        try:  # what was seen on disk counts")[1]
        end = "\n".join(line[6:] for line in f"        try:  # {end}".splitlines())
        tools = {"V3_ENGINE_ARCHIVE": self.root / "engine", "V3_ENGINE_MODEL": self.root / "model"}
        for file in tools.values():
            file.write_text("it")
        journeys = ("nothing_readable", "journey", "updated", "terminal", "answering", "unfinished", "nobody_and_agents", "setup_key")

        def ends(missing=None, bad=()):
            given = {name: str(self.root / "gone" if name == missing else file) for name, file in tools.items()}
            _, rows, _ = self.table({"path-04-a.py": helpers + RAN + f"""case, home, good, bad, unsure = c, c.homes[0], ["it locks"], {list(bad)}, []
  Case.home = lambda *_: type("Home", (), dict(install=lambda self, *_: self, start=lambda *_: None, folder=None))()
  disk, temporary, after_the_others, library_home = None, None, case.home, lambda home: home
  Disk = lambda *_: type("Disk", (), dict(older=lambda *_: None))()
  expect = lambda name, truth, *_: (good if truth else bad).append(name)
  on_the_page = lambda _: (True, "")
  {' = '.join(journeys)} = lambda *_: good.append("a journey")
{end}
"""}, "--path", "4", extra=given)
            return rows["CC-4"]["state"], rows["CC-4"].get("outside")
        self.assertEqual(ends(), ("PASS", None), self.private.read_text())
        for name in tools:
            with self.subTest(name):
                self.assertEqual(ends(name), ("NO RESULT", ["tool"]), self.private.read_text())
                self.assertEqual(ends(name, ["a note is readable"]), ("FAIL", None), self.private.read_text())

    def test_path_2_needs_the_owners_no_and_the_app_itself(self):
        """The helpers of the CORE-1 test, with a stand-in for the command and for Home."""
        helpers = (SOURCE / "path-02-app-install.py").read_text().split("\nwith Case(")[0]
        (self.root / "elastos").write_text("""#!/bin/sh
case "$1$V3_KIND" in
  version*) ;;
  *silent) echo bafy ;;
  *) while [ ! -e "$HOME/no" ]; do sleep 0.1; done; [ "$V3_KIND" = stubborn ] || { echo "Error: declined" >&2; exit 1; } ;;
esac
""")
        for kind, shown, state in (("asks", [], "PASS"), ("silent", [], "FAIL"), ("stubborn", [], "FAIL"),
                                   ("asks", [{"target": "app"}], "FAIL")):
            with self.subTest(f"{kind} {shown}"):
                self.assertEqual(self.one(helpers + CHECK + f"""home = install(c); home.port = 1
  type(home).env = property(lambda self: dict(os.environ, HOME=str(self.folder), V3_KIND="{kind}"))
  def ok(path, body=None):
      if path.endswith("cancel"): (home.folder / "no").touch()
      if path.endswith("summary"): return dict(targets={shown})
      return dict(requests=[dict(request_id="r")] if "{kind}" != "silent" else [])
  home.ok, home.post = ok, lambda *_: type("Reply", (), dict(status=404))
  declined(home, "app", "bafy")
  proven("no means no")
""", seconds=30)[0], state)
        for title, after, status, state in (
                ("The app", 1, 204, "PASS"), ("Could not start The app", 1, 204, "FAIL"),
                ("The app", 0, 204, "NO RESULT"), ("The app", 10, 204, "NO RESULT"), ("The app", 1, 503, "FAIL")):
            with self.subTest(f"{title} {after} {status}"):
                self.assertEqual(self.one(helpers + RAN + f"""home, count = c.homes[0], [0]
  def frame(app, want):
      text = f"Presses: {{count[0]}}. Note: The app"
      if want not in text: raise NoResult("it never showed " + want)
      return dict(revision=1, nodes=[dict(kind="heading", spans=[dict(text="{title}")]),
                                     dict(kind="paragraph", spans=[dict(text=text)])])
  def post(path, body):  # only the request of Home's page counts
      if path == "/api/apps/home/press": count[0] = {after}
      return type("Reply", (), dict(status={status} if path == "/api/apps/home/press" else 200))()
  home.frame, home.post, home.press = frame, post, lambda *_: count.__setitem__(0, {after})
  works(home, "app-1", "The app")
  proven("it works")
""")[0], state)
        for signs, state in ((1, "PASS"), (0, "FAIL"), (2, "FAIL")):
            with self.subTest(f"signs {signs}"):
                self.assertEqual(self.one(helpers + RAN + f"""home = c.homes[0]
  home.passkey = type("Key", (), dict(count=3))()
  home.add_app = lambda *_: setattr(home.passkey, "count", 3 + {signs})
  add(home, home.folder, "bafy")
  proven("one yes for one app")
""")[0], state)

    def test_path_2_takes_only_homes_own_refusal_of_a_changed_file(self):
        """A program that crashes, ends early, cannot read a file or cannot start has not refused anything."""
        helpers = (SOURCE / "path-02-app-install.py").read_text().split("\nwith Case(")[0]
        differs = "installed folder differs from the signed capsule record bundle CID for"
        kubo = {"bin/kubo": "Error: kubo was refused: provider executable differs from verified release checksum",
                "capsules/kubo/ipfs": f"Error: kubo was refused: bundle_cid_mismatch: {differs} kubo: record a",
                "bin/ipfs-provider": "installed component 'ipfs-provider' at /h failed checksum verification against /c"}
        # What the command answers for a changed file: (how it ended, what it said). None is Home's own refusal.
        for name, answer, state in (
                ("refused", None, "PASS"), ("crash", (-11, ""), "FAIL"), ("early exit", (0, ""), "FAIL"),
                ("parse error", (1, "Error: expected value at line 1"), "FAIL"),
                ("spawn error", (1, "Error: Failed to spawn ipfs-provider: killed"), "FAIL"),
                ("panic with the right words", (1, "panicked at {words}"), "FAIL"),
                ("right words, but no refusal", (0, "{words}"), "FAIL")):
            for broken in kubo:  # one file at a time; the others are refused as they should be
                with self.subTest(f"kubo: {name}, {broken}"):
                    self.assertEqual(self.one(helpers + RAN + f"""home, kubo = c.homes[0], {kubo!r}
  for file in kubo:
      (home.data / file).parent.mkdir(parents=True, exist_ok=True); (home.data / file).write_text("the file")
  def kubo_that_ran(home):
      for file, words in kubo.items():
          if (home.data / file).read_text() != "the file":
              ended, said = {answer!r} if file == {broken!r} and {answer!r} else (1, words)
              return "", ended, said.replace("{{words}}", words)
      return "signed kubo daemon", None, ""
  programs_of_providers(home)
  proven("refused")
""")[0], state)
        checksum = "installed component '{name}' at /h failed checksum verification against /c"
        record = "bundle_cid_mismatch: " + differs + " {name}: record a"
        for name, says, state in (
                ("refused", None, "PASS"), ("crash", "Skipping {name}: Failed to spawn {name}: signal 9", "FAIL"),
                ("ends early", "Skipping {name}: exited before it was ready", "FAIL"),
                ("parse error", "Skipping {name}: cannot admit '{name}': capsule.json: expected value", "FAIL"),
                ("panic", "Skipping {name}: {words}\npanicked at x", "FAIL"),
                ("started all the same", "{start} /h\nSkipping {name}: {words}", "FAIL"),
                ("another file's refusal", "Skipping {name}: {other}", "FAIL")):
            # One file at a time; the others are refused as they should be.
            for broken, opens in ((file, opens) for opens in (True, False) for file in (
                    "bin/did-provider", "capsules/did-provider/capsule.json", "bin/wallet-provider",
                    "capsules/wallet-provider/capsule.json")):
                with self.subTest(f"provider: {name}, {broken}, app opens: {opens}"):
                    self.assertEqual(self.one(helpers + RAN + f"""home, says = c.homes[0], {says!r}
  for name in SECOND:
      for file, text in ((f"bin/{{name}}", "the file"), (f"capsules/{{name}}/capsule.json", '{{"description": "it"}}')):
          (home.data / file).parent.mkdir(parents=True, exist_ok=True); (home.data / file).write_text(text)
  home.log = home.folder / "home.log"; home.log.write_text("could not start the installed app: an older start")
  (home.data / "logs").mkdir()
  def launch(*_):  # the file has changed by now, and it had not when Home started
      runtime = own = ""
      home.opens = True
      for name, line in SECOND.items():
          files = {{f"bin/{{name}}": {checksum!r}, f"capsules/{{name}}/capsule.json": {record!r}}}
          changed = [file for file in files if (home.data / file).read_text() not in ("the file", '{{"description": "it"}}')]
          if not changed: runtime += line + " /h\\n"; continue
          words, other = files.pop(changed[0]), files.popitem()[1]
          here = changed[0] == {broken!r}
          told = here and says or "Skipping {{name}}: {{words}}"
          for mark, text in (("words", words), ("other", other), ("start", line), ("name", name)):
              told = told.replace("{{" + mark + "}}", text)
          home.opens = {opens} if here else changed[0] != "bin/did-provider"
          if home.opens: runtime += told + "\\n"
          else:
              runtime = line + " /h\\n" if line in told else ""
              own = "Runtime could not start the installed app error=" + told.split(": ", 1)[1] + "\\n"
              break
      (home.data / "logs/runtime.log").write_text(runtime)
      home.log.open("a").write(own)
      return type("Reply", (), dict(status=200, json=dict(capsule_id="a" if home.opens else None)))
  def start():
      for name in SECOND:
          assert (home.data / f"bin/{{name}}").read_text() == "the file", "a person's start repairs a changed file"
  home.stop, home.start, home.post = (lambda: None), start, launch
  providers_of_the_second_process(home, "app")
  proven("refused")
""", seconds=20)[0], state)

    def test_path_2_notices_one_changed_program_that_home_does_not_refuse(self):
        """The step for every native program, with a stand-in for Home. One program does not do what it should."""
        helpers = (SOURCE / "path-02-app-install.py").read_text().split("\nwith Case(")[0]
        for wrong, state in (
                ("nothing", "PASS"), ("starts before", "FAIL"), ("silent before", "FAIL"), ("crashes before", "FAIL"),
                ("takes a changed ffprobe", "FAIL"), ("a stranger runs", "FAIL"), ("starts for apps", "FAIL"), ("silent for apps", "FAIL"), ("crashes for apps", "FAIL"),
                ("a new one that nobody starts", "FAIL"), ("stays away afterwards", "FAIL")):
            with self.subTest(wrong):
                self.assertEqual(self.one(helpers + RAN + f"""home, wrong, runs, starts = c.homes[0], {wrong!r}, [], []
  first = {{"did-provider", "media-provider", "net-provider"}}
  apps = {{"did-provider", "elastos-component-worker", "net-provider"}}
  every = first | apps | {{"shell"}} | ({{"new-provider"}} if wrong.startswith("a new one") else set())
  for name in every:
      (home.data / "bin" / name).parent.mkdir(parents=True, exist_ok=True)
      (home.data / "bin" / name).write_text("the file")
  (home.data / "logs").mkdir()
  def begin(names, when, log):
      for name in sorted(names):
          here = wrong.endswith(when) and name == "net-provider"
          same = (home.data / "bin" / name).read_text() == "the file"
          tools = [file for file in native_programs.MEDIA_TOOLS if name == "media-provider" and
                   (home.data / "protected-content/media-provider/tools" / file).read_text()[-1] != "\\n"]
          if tools and wrong != "takes a changed " + tools[0]:
              log.open("a").write(f"Could not prepare media-provider: {{tools[0]}} was refused: {{EXECUTABLE}}\\n")
              continue
          if same or here and wrong.startswith("starts"):  # it says that it refused the program and starts it all the same
              if not (wrong.startswith("stays") and starts[2:] and name == "net-provider"):
                  runs.append((name, 1, when == "for apps"))
          if not same and not (here and wrong.startswith("silent")):
              with log.open("a") as file:
                  file.write(refusal(name, "bin/").replace(".*", "/h") + "\\n")
                  file.write("panicked at x\\n" if here and wrong.startswith("crashes") else "")
  def start():
      if (home.data / "bin/net-provider").read_text() == "the file": starts.append(1)
      begin(first, "before", home.folder / "home.log")
      if wrong == "a stranger runs": runs.append(("/tmp/a-program", 1, False))
  def open_app(*_):
      begin(apps, "for apps", home.data / "logs/runtime.log")
      return type("Reply", (), dict(status=200, json=dict(capsule_id="a")))
  home.start, home.stop, home.enrol, home.post, home.port = start, runs.clear, lambda: None, open_app, 1
  home.until, home.frame = (lambda sign, seconds=0: sign()), (lambda *_: None)
  native_programs.listed = lambda home: dict.fromkeys(every)
  native_programs.running, native_programs.left_out = (lambda *_: runs), (lambda *_: [])
  native_programs.prove(home, open_app, changed_file, None, lambda name: refusal(name, "bin/"),
                        EXECUTABLE)
  proven("refused")
""", seconds=20)[0], state)

    def test_path_2_tries_every_local_name_of_the_product(self):
        """A new name for something local fails here at once, and not only in the next installed run."""
        code = ("import local_names as names\n"
                "print(sorted(names.local_names() ^ {*names.SERVICES, *names.SYSTEM_ONLY}))")
        said = subprocess.run([sys.executable, "-c", code], check=True, text=True, capture_output=True,
                              env=dict(os.environ, PYTHONPATH=str(SOURCE), PYTHONDONTWRITEBYTECODE="1")).stdout
        self.assertEqual(said.strip(), "[]")

    def test_the_refusals_of_path_2_are_the_words_of_the_product(self):
        """When somebody rewords one, this fails at once, and not only the next installed run."""
        text = (SOURCE / "path-02-app-install.py").read_text().split("\nwith Case(")[0]
        words = subprocess.run([sys.executable, "-c", text + "\nprint(json.dumps(SAID_IN))"], check=True, text=True,
                               capture_output=True, env=dict(os.environ, PYTHONPATH=str(SOURCE))).stdout
        for sentence, file in json.loads(words).items():
            with self.subTest(sentence):
                self.assertIn(sentence, (HERE.parent / file).read_text(), f"{file} no longer says this")

    def test_path_5_does_not_take_silent_servers_for_the_real_contract(self):
        """Home says the same when the servers are silent, so then the step with the unknown item has no result."""
        helpers = (SOURCE / "path-05-paid-content.py").read_text().split("\nwith Case(")[0]
        reverted = '{"error":{"code":3,"message":"execution reverted"}}'
        busy = '{"error":{"code":-32005,"message":"too many requests"}}'
        # What each server answers this test about the unknown item before and after Home asks, and what Home then says.
        for name, before, after, status, state in (
                ("the contract", [reverted] * 2, [reverted] * 2, 503, "PASS"),
                ("silent", ["", ""], ["", ""], 503, "NO RESULT"),
                ("one server", [reverted, ""], [reverted, ""], 503, "NO RESULT"),
                ("too busy", [busy] * 2, [busy] * 2, 503, "NO RESULT"),
                ("silent until then", ["", ""], [reverted] * 2, 503, "NO RESULT"),
                ("silent from then on", [reverted] * 2, ["", ""], 503, "NO RESULT"),
                ("Home takes it for a no", [reverted] * 2, [reverted] * 2, 403, "FAIL")):
            with self.subTest(name):
                got, private, result, _ = self.one(helpers + RAN + f"""home, said_yet = c.homes[0], []
  ROOT = Path({str(HERE.parent)!r})
  wallet, urls = "0x" + "12" * 20, ["https://a.example", "https://b.example"]
  class Person:
      def __init__(self, *_): self.wallet = wallet
      def __enter__(self): return self
      def __exit__(self, *_): pass
  class Watch:
      def __init__(self, _): self.seen = set()
      def __enter__(self): return self
      def __exit__(self, *_): pass
  open_free = allow_chain = settled = lambda *_: None
  workers = lambda _: []
  staged = lambda _home, name, *_, **__: name
  home.install, home.start, home.stop, home.run = lambda: home, lambda: None, lambda: None, lambda *_: None
  (home.data / "protected-content").mkdir(parents=True)
  (home.data / "protected-content/chain-provider.json").write_text(json.dumps(dict(protected_content_network=dict(
      chain_id=8453, rpc_url=urls[0], protected_content_market=dict(evidence_rpc_urls=urls,
                                                                    authority_gateway_contract=GATEWAY)))))
  real = [(503, "this Home has no rights check for chain base-mainnet"), (503, "the rights check is unavailable"),
          (403, DENIED), (403, DENIED)]
  def launch(app):
      if app == "paid-real": status, text = real.pop(0)
      else: status, text = {status}, "the chain could not confirm ownership"; said_yet.append(app)
      return type("Reply", (), dict(status=status, text=text))()
  home.launch = launch
  def curl(command, **_):
      call = json.loads(command[command.index("--data") + 1])["params"][0]
      if call["data"] == LocalChain.call(wallet, 7): text = ({after!r} if said_yet else {before!r})[urls.index(command[-1])]
      else: text = json.dumps(dict(result="0x" + "0" * 64))
      return type("Done", (), dict(stdout=text))
  subprocess = type("Programs", (), dict(run=staticmethod(curl)))
  real_chain(home, b"")
  assert said_yet, "Home was never asked"
  proven("the contract")
""")
                self.assertEqual(got, state, private)
                row = next(row for row in result["rows"] if row["check"] == "CC-4")
                self.assertEqual(row.get("outside"), ["service"] if state == "NO RESULT" else None, private)

    def test_path_11_tells_the_machine_from_the_program(self):
        """A stand-in for the container engine. A machine that cannot run the builder is NO RESULT. It is asked once;
        whatever goes wrong afterwards is the program's fault."""
        helpers = (SOURCE / "path-11-developer-tools.py").read_text().split("\nwith Case(")[0]
        tools = self.root / "tools"
        (tools / "rust/toolchains/1.2.3-here/lib/rustlib/wasm32-unknown-unknown").mkdir(parents=True)
        engine = tools / "docker"
        engine.write_text("""#!/bin/sh
echo "$*" >> "$0.calls"
case "$1 $V3_KIND" in
  "image missing") exit 1 ;;
  "run crashes") echo "qemu: uncaught target signal 11" >&2; exit 139 ;;
  "run silent") exit 0 ;;
  "run other") echo "host: aarch64-unknown-linux-gnu" ;;
  "run denied") echo "Error: Mounts denied" >&2; exit 125 ;;
  "run "*) echo "host: x86_64-unknown-linux-gnu"
           for word in "$@"; do case "$word" in *:/target:rw) shared=${word%:/target:rw} ;; esac; done
           [ "$V3_KIND" = apart ] || cat "$shared/question" > "$shared/answer" ;;
esac
""")
        engine.chmod(0o700)
        calls = tools / "docker.calls"

        def state(code, kind="works", channel="1.2.3", room=0):
            calls.write_text("")
            return self.one(helpers + RAN + f"""ROOM = {room}
  os.environ.update(PATH="{tools}" + os.pathsep + os.environ["PATH"], RUSTUP_HOME="{tools}/rust", V3_KIND="{kind}")
  pin = dict(builder_image="the-image", rust_channel="{channel}")
  builder(pin, c.homes[0].folder)
  {code}
  proven("it works")
""")[0]
        for kind, wanted in (("works", "PASS"), ("missing", "NO RESULT"), ("crashes", "NO RESULT"),
                             ("silent", "NO RESULT"), ("other", "NO RESULT"),
                             ("denied", "NO RESULT"), ("apart", "NO RESULT")):  # no folder of this machine in it
            with self.subTest(kind):
                self.assertEqual(state("", kind), wanted, self.private.read_text())
                lines = calls.read_text().splitlines()
                run = [line.split() for line in lines if line.startswith("run ")]
                self.assertEqual(len(run), kind != "missing")
                for words in run:  # nothing is fetched, and the container is removed by its own name
                    self.assertIn("--pull=never", words)
                    self.assertIn(f"rm --force {words[words.index('--name') + 1]}", lines)
        self.assertEqual(state("", channel="9.9.9"), "NO RESULT")  # no wasm32 library of that Rust here
        self.assertEqual(state("", room=1 << 80), "NO RESULT")  # no room on the disk
        for code, wanted in (
                ("pass", "PASS"),
                ("subprocess.run(['/bin/sh', '-c', 'echo CC-2: a command failed >&2; exit 1'], check=True, "
                 "capture_output=True, text=True)", "CC-2: a command failed"),
                ("subprocess.run(['sleep', '9'], timeout=0.1)", "timed out"),
                ("[].get('bundle_cid')", "has no attribute 'get'"),
                ("assert 1 == 2, 'bundle_cid differs'", "bundle_cid differs"),
                ("raise NoResult('the engine has gone')", "the engine has gone")):
            with self.subTest(code):
                got, private = state(f"with ours(): {code}"), self.private.read_text()
                self.assertEqual(got, "PASS" if wanted == "PASS" else "FAIL", private)
                if wanted != "PASS":
                    self.assertIn(wanted, private)
                    self.assertIn("if this computer lost its builder in the middle, repeat the run", private)

    def start(self, code, start="home"):
        """One path test with Homes of the stand-in program: (state, how they were started, the private file, table)."""
        (self.root / "elastos").write_text(PROGRAM.replace("{python}", sys.executable))
        port = own_port()
        source = self.root / "tree/elastos/crates/elastos-server/src/update_controller.rs"
        if not source.exists():
            source.parent.mkdir(parents=True)
            source.write_text('const LAUNCH_ENVIRONMENT: &[&str] = &[\n    "HOME",\n    "KNOWN",\n];\n')
            self.commit = self.save()
        done, rows, result = self.table({"path-04-a.py": CHECK + f"""import socket, v3home
  v3home.PERSON_PORT, v3home.LIMIT = {port}, 5
  def home(name):
      home = case_home(name)
      home.elastos.parent.mkdir(parents=True)
      shutil.copy2(Path(os.environ["V3_BIN"]) / "elastos", home.elastos)
      (home.folder / "port").write_text("{port}")
      return home
  case_home = c.home
  one = home("one")
  {code}
  proven("it answers")
"""}, "--path", "4", extra={"V3_START": start})
        self.assertEqual(result["start"], start)
        return rows["CC-4"]["state"], rows["CC-4"]["start"], self.private.read_text(), done.stdout

    def test_home_is_started_as_a_person_does_and_the_result_says_so(self):
        for name, code, start, wanted in (
                ("as a person", "one.start(); assert one.port == v3home.PERSON_PORT and one.host != one.process.pid",
                 "home", ("PASS", "home")),
                ("the quick way", "one.start(); assert one.port != v3home.PERSON_PORT and one.host == one.process.pid",
                 "gateway", ("PASS", "gateway")),
                ("again after a stop", "one.start(); one.stop(); one.start()", "home", ("PASS", "home")),
                ("a setting that a person's Home gets", "one.start(env=dict(KNOWN='1'))", "home", ("PASS", "home")),
                ("a setting that it never gets", "one.start(env=dict(OTHER='1'))", "home", ("PASS", "gateway")),
                ("a second Home beside it", "two = home('two'); one.start(); two.start(); "
                 "assert two.port != one.port", "home", ("PASS", "home+second")),
                ("one Home after the other", "two = home('two'); one.start(); one.stop(); two.start()", "home",
                 ("PASS", "home")),
                ("a start of the test's own", "one.port = v3home.PERSON_PORT; one.running = one.installed(); "
                 "one.process = subprocess.Popen([str(one.elastos), 'home', '--browser'], cwd=one.folder, env=one.env); "
                 "one.until(lambda: not v3home.port_is_free(one.port)); time.sleep(1); one.get('/healthz')", "home",
                 ("PASS", "gateway")),
                ("without the update controller", "(one.folder / 'alone').touch(); one.start()", "home",
                 ("NO RESULT", "home")),
                # Without the turn-taking of these tests: the program itself finds its port taken. No word about the program.
                ("a port that somebody took meanwhile", "(one.folder / 'taken').touch(); one.start()", "home",
                 ("NO RESULT", "home")),
                # The same while the other program takes every call and never answers one.
                ("a port with somebody silent", "v3home.port_is_free = lambda _: True; (one.folder / 'taken').touch(); "
                 "held = socket.create_server(('127.0.0.1', v3home.PERSON_PORT)); one.start()", "home",
                 ("NO RESULT", "home")),
                ("a program that ends", "(one.folder / 'ends').touch(); one.start()", "home", ("FAIL", "home")),
                ("a port that somebody has", "held = socket.create_server(('127.0.0.1', v3home.PERSON_PORT)); one.start()",
                 "home", ("NO RESULT", "none"))):
            with self.subTest(name):
                state, way, private, table = self.start(code, start)
                self.assertEqual((state, way), wanted, private)
                self.assertIn(f"Home was started with `elastos {'home --browser' if start == 'home' else 'gateway'}`", table)
                self.assertEqual("the quick way. That closes no check" in table, start == "gateway")
                self.assertIn("The programs are given from outside. That closes no check.", table)
                self.assertEqual("Not every Home of these checks was started so: CC-4" in table,
                                 start == "home" and way not in ("home", "none"))
        self.assertIn("V3_START", subprocess.run(
            [sys.executable, str(self.run_py), "--out", str(self.root / "out")], capture_output=True, text=True,
            env=dict(os.environ, V3_BIN=str(self.root), V3_START="door")).stderr)

    def test_only_another_program_on_the_port_is_a_reason_outside_home(self):
        """A Home that an earlier test left on the port is Home's own fault, and so is a port that nobody can explain."""
        holds = ("other = subprocess.Popen([sys.executable, '-c', 'import socket, sys, time; "
                 "held = socket.create_server((\\'127.0.0.1\\', int(sys.argv[1]))); time.sleep(60)', "
                 "str(v3home.PERSON_PORT){more}], cwd='/'); one.until(lambda: not v3home.port_is_free(v3home.PERSON_PORT), 30)"
                 "{then}\n  try: one.start()\n  finally: other.kill(); other.wait()")
        for name, more, then, wanted in (
                ("another program", "", "", ["port"]),
                ("a Home", ", 'home --browser'", "", None),
                ("an update controller", ", '__update-controller'", "", None),
                ("a Home of these tests", ", '/x/elastos-v3-acceptance/p2-x/home'", "", None),
                ("nobody says who", "", "; v3home.listeners = lambda _: set()", None)):
            with self.subTest(name):
                state, _, private, _ = self.start(holds.format(more=more, then=then), "home")
                self.assertEqual(state, "NO RESULT", private)
                row, = [row for row in json.loads((self.root / "out/v3-acceptance.json").read_text())["rows"] if row["ran"]]
                self.assertEqual(row.get("outside"), wanted, private)

    def test_the_start_is_told_for_each_check(self):
        """A second Home that one check needs says nothing about the others of its path."""
        text = USE + """with Case("CORE-2", "SEC-CON-2") as c:
  c.home("one").started_as("home")
  with c.check("CORE-2"): raise NotConnected("no")
  with c.check("SEC-CON-2"):
      c.home("two").started_as("second")
      raise NotConnected("no")
"""
        rows = self.table({"path-01-a.py": text}, "--path", "1", extra={"V3_START": "home"})[1]
        self.assertEqual((rows["CORE-2"]["start"], rows["SEC-CON-2"]["start"]), ("home", "home+second"))

    def test_a_home_that_another_check_started_is_told_too(self):
        """The first check stops the shared Home and starts it again in the quick way. The second one only uses it."""
        self.start("one.start()")  # the stand-in program and its settings
        text = (self.tests / "path-04-a.py").read_text().split("\n  one = home(")[0]
        text = text.replace('with Case("CC-4") as c:', 'with Case("CORE-2", "SEC-CON-2") as c:')
        text = text.replace('with c.check("CC-4") as proven:', 'if True:') + """
  one = home("one")
  one.start()
  with c.check("CORE-2"):
      one.stop()
      one.start(env=dict(OTHER="1"))
      raise NotConnected("no")
  with c.check("SEC-CON-2"):
      USE
      raise NotConnected("no")
"""
        (self.tests / "path-04-a.py").unlink()
        for use, wanted in (("one.get('/')", "gateway"), ("one.command('version')", "gateway"),
                            ("one.children()", "gateway"), ("one.host", "gateway"), ("pass", "home")):
            with self.subTest(use):
                rows = self.table({"path-01-a.py": text.replace("USE", use)}, "--path", "1",
                                  extra={"V3_START": "home"})[1]
                self.assertEqual((rows["CORE-2"]["start"], rows["SEC-CON-2"]["start"]), ("gateway", wanted),
                                 self.private.read_text())

    def test_carrier_1_tells_only_of_its_own_homes(self):
        """Path 9 as it is, with stand-ins for what its checks do: the checks before CARRIER-1 leave two Homes running,
        one in the quick way and one that has the port of a person's start."""
        self.start("one.start()")  # the stand-in program and its settings
        port = (self.tests / "path-04-a.py").read_text().split("v3home.LIMIT = ")[1].split(",")[0]
        helpers, checks = next(SOURCE.glob("path-09-*.py")).read_text().split("\nwith Case(")
        text = helpers + f"""
v3home.PERSON_PORT, v3home.LIMIT = {port}, 5
def home(case, name, edit=None):
    made = case.home(name)
    made.elastos.parent.mkdir(parents=True)
    shutil.copy2(Path(os.environ["V3_BIN"]) / "elastos", made.elastos)
    (made.folder / "port").write_text("{port}")
    return made
def start(*homes, **env):
    for one in homes:
        one.start(env=env)
    raise v3home.NotConnected("no")
messages_to_people = lambda case: start(home(case, "quick"), OTHER="1")
web_access = lambda case: start()
own_servers = lambda case: start(home(case, "person"), KNOWN="1")
connection_modules.two_homes.fixed_home, connection_modules.two_homes.join_homes = home, start
connection_modules.people_app.record = lambda home: None  # these Homes have no apps
with Case(""" + checks
        rows = self.table({"path-09-a.py": text}, "--path", "9", extra={"V3_START": "home"})[1]
        self.assertEqual([(rows[check]["state"], rows[check]["start"]) for check in ("BUS-2", "CARRIER-1")],
                         [("NOT CONNECTED", "gateway"), ("NOT CONNECTED", "home+second")], self.private.read_text())

    def test_only_what_home_started_counts_as_its_child(self):
        """Neither the update controller nor Home itself, and nothing is left after a stop."""
        state, _, private, _ = self.start("""one.start()
  assert one.children() == [], one.children()
  host = one.host
  one.stop()
  assert v3home.port_is_free(one.port) and host not in v3home.table_of_processes()""")
        self.assertEqual(state, "PASS", private)

    def test_a_home_that_does_not_end_in_order_takes_the_pass_back(self):
        for start in ("gateway", "home"):
            for name, state, words in (("stubborn", "NO RESULT", "did not stop within"), ("leaves", "NO RESULT", "/bin/sleep 61"),
                                       ("crashes", "FAIL", "panicked at src/main.rs:1:1: it went wrong")):
                with self.subTest(name, start=start):
                    prepared = f"(one.folder / '{name}').touch(); v3home.STOP_LIMIT = 3; one.start()"
                    # While the check still runs, at the end of the file, and when a reason outside Home is given too.
                    for code in (f"{prepared}; mine = {{pid for pid, _ in one.children()}}; one.stop()\n  assert one.until("
                                 "lambda: not mine & set(v3home.table_of_processes()), 20), 'a program was not ended'",
                                 prepared, f"{prepared}\n  raise v3home.Outside('tool', 'not here')"):
                        found, _, private, _ = self.start(code, start)
                        self.assertEqual(found, state, private)
                        self.assertIn(words, private)
                        self.assertNotIn("[tool]", private)

    def test_a_worker_that_starts_during_the_last_look_is_seen(self):
        """The list of processes is as old as its beginning. Here the app's worker starts after it was made and before
        Home answers, so only a look that begins after the answer sees it. A look that breaks is no answer."""
        state, _, private, _ = self.start("""import threading, app_workers
  one.start()
  worker = one.data / "bin" / app_workers.WORKER
  worker.parent.mkdir(parents=True, exist_ok=True)
  worker.write_text("the worker")
  asked, answered, now = threading.Event(), threading.Event(), {}
  def children():
    made = list(now.items())
    if threading.current_thread() is not threading.main_thread() and not answered.is_set():
      asked.set()
      answered.wait(20)
    return made
  one.children = children
  with app_workers.Watch(one) as watch:
    assert asked.wait(20), "nobody looks"
    now[4711] = str(worker)
    watch.over.set()  # as the end does, while the look goes on
    answered.set()
  assert watch.split() == (set(), {4711}), watch.split()
  del one.children
  def broken():
    if threading.current_thread() is threading.main_thread():
      return []
    raise OSError("no list")
  one.children = broken
  try:
    with app_workers.Watch(one):
      pass
  except v3home.NoResult as why:
    assert "no list" in str(why), why
  else:
    raise AssertionError("a broken look counts as nothing seen")""")
        self.assertEqual(state, "PASS", private)

    def test_every_name_in_the_tests_exists(self):
        """A test may run on one system only, or only after many steps. A name that a join lost is found here at once,
        the function that another file of these tests had as well as one of its own."""
        files = {path.stem: path for path in SOURCE.glob("*.py")}
        trees = {name: ast.parse(path.read_text()) for name, path in files.items()}
        every, known = {}, {}

        def scopes(table):
            return [table, *(one for child in table.get_children() for one in scopes(child))]

        for name, path in files.items():
            every[name] = scopes(symtable.symtable(path.read_text(), path.name, "exec"))
            known[name] = {one.get_name() for table in every[name] for one in table.get_symbols()
                           if (table is every[name][0] or one.is_declared_global())
                           and (one.is_assigned() or one.is_imported())}
        lost = []
        for name, tree in trees.items():
            own = known[name] | set(dir(builtins)) | {"__file__"}
            lost += [f"{name}: {one.get_name()}" for table in every[name] for one in table.get_symbols()
                     if one.is_referenced() and (one.is_global() or table is every[name][0]) and one.get_name() not in own]
            nodes = list(ast.walk(tree))
            bound = {node.id for node in nodes if isinstance(node, ast.Name) and not isinstance(node.ctx, ast.Load)}
            brought = {one.asname or one.name: one.name for node in nodes if isinstance(node, ast.Import)
                       for one in node.names if one.name in files}
            lost += [f"{name}: {node.module}.{one.name}" for node in nodes
                     if isinstance(node, ast.ImportFrom) and node.module in files
                     for one in node.names if one.name not in known[node.module]]
            lost += [f"{name}: {node.value.id}.{node.attr}" for node in nodes
                     if isinstance(node, ast.Attribute) and isinstance(node.value, ast.Name)
                     and node.value.id in brought.keys() - bound and node.attr not in known[brought[node.value.id]]]
        self.assertGreater(len(files), 30)
        self.assertEqual(lost, [])

    def test_two_people_may_part_while_one_of_them_looks(self):
        """Bob's Home hears that Alice took him out while he has her page open: then it has no Remove any more. That is
        no fault, but a contact who is still there afterwards is one."""
        modules = self.helper("connection_modules")
        no_result = modules.NoResult("People never showed ('Alice', 'Remove')")
        row, home = {"display_name": "Alice"}, mock.Mock()
        home.until = lambda look, *_: look()
        for left, ending, wanted in (([], None, None), ([], no_result, None), ([], AssertionError("not listed"), None),
                                     ([row], no_result, "never showed"), ([row], AssertionError("no Remove"), "no Remove"),
                                     ([row], None, "is still there")):
            with self.subTest(left=left, ending=ending), \
                    mock.patch.object(modules.people_app, "People") as people, \
                    mock.patch.object(modules.people_app, "connected", side_effect=[[row], *[left] * 3, *[left] * 3]), \
                    contextlib.nullcontext() if wanted is None else self.assertRaisesRegex(type(ending or AssertionError()), wanted):
                people.return_value.remove.side_effect = ending
                modules.part(home, home)

    def test_a_helper_that_outlives_home_is_seen(self):
        """Home has ended. Its helper has another parent now and does not name Home's folder in its command."""
        state, _, private, _ = self.start("""one.start()
  one.stop()
  ended = v3home.subprocess.Popen(["/bin/sh", "-c", "sleep 47 & exit 1"], start_new_session=True)
  ended.wait()
  one.process, one.way = ended, "home"
  told = lambda: [command.split() for _, command in one.children()]
  assert one.until(lambda: told() == [["sleep", "47"]], 20), one.children()  # the shell may still be becoming it
  helper = one.children()[0][0]
  one.stop()
  assert one.until(lambda: helper not in v3home.table_of_processes(), 20), "the helper is still there" """)
        self.assertEqual(state, "PASS", private)

    def test_one_path_at_a_time_has_the_persons_port(self):
        turn = (self.root / "elastos-v3-acceptance/port-8090.lock")
        turn.parent.mkdir(mode=0o700, exist_ok=True)
        code = RAN + 'proven("fine")\n'
        for start, waits in (("home", True), ("gateway", False)):
            with self.subTest(start), turn.open("a") as held:
                fcntl.flock(held, fcntl.LOCK_EX)
                (self.root / "said").write_text("")
                freed, over = threading.Event(), threading.Event()

                def free_when_the_runner_waits():
                    # Not after a fixed time: a busy machine may need longer than that to reach the port.
                    ends = time.monotonic() + 60
                    while time.monotonic() < ends and "waiting: another run" not in (self.root / "said").read_text():
                        if over.wait(0.1):
                            return
                    if over.wait(2):
                        return
                    freed.set()
                    fcntl.flock(held, fcntl.LOCK_UN)

                other = threading.Thread(target=free_when_the_runner_waits)
                if waits:
                    other.start()
                try:
                    state, _, _, done = self.one(code, seconds=60, extra={"V3_START": start})
                finally:
                    over.set()  # also when the runner failed early: the thread ends before its lock file is closed
                    if waits:
                        other.join()
                self.assertEqual((state, "waiting: another run" in done.stderr), ("PASS", waits), done.stderr)
                # The quick way passes while the other run still holds the port; the person's start only after it.
                self.assertEqual(freed.is_set(), waits)
        # Somebody who never lets go holds nobody up for ever.
        with turn.open("a") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            state, private, _, _ = self.one(code, extra={"V3_START": "home", "V3_TURN_SECONDS": "1"})
        self.assertEqual(state, "NO RESULT")
        self.assertIn("another run kept Home's port 8090 for more than 1 seconds", private)

    def test_results_that_prove_nothing_together_are_refused(self):
        one = {"CC-4": "PASS"}
        for change in ({"commit": "d" * 40}, {"schema": "elastos.v3-acceptance/v1"}, {"harness": "b" * 64}):
            with self.subTest(change):
                self.assertIn("refused", self.combine(("Darwin-arm64", one, change), ("Linux-x86_64", one, {}))[0].stderr)
        for commit in ("unknown (programs given with --bin)", "c" * 40 + "-dirty", "", "c" * 12):
            both = {"commit": commit}
            with self.subTest(both):
                self.assertIn("refused", self.combine(("Darwin-arm64", one, both), ("Linux-x86_64", one, both))[0].stderr)
        # Another version of the path's own test: on one system only, or a shared one that is no longer the file here.
        shared = {"test": "shared", "test_sha256": "b"}
        for rows in ([{"test_sha256": "a"}, {"test_sha256": "b"}], [shared, shared]):
            with self.subTest(rows):
                self.assertIn("another version", self.combine(
                    ("Darwin-arm64", one, {}, rows[0]), ("Linux-x86_64", one, {}, rows[1]))[0].stderr)

    def test_only_main_with_its_own_test_closes_a_check(self):
        """One repository with the runner and the path test in it, as this one."""
        tree, name = self.root / "harness", next(SOURCE.glob("path-04-*.py")).name
        test = self.run_py.parent / name
        (tree / "rust-toolchain.toml").write_text('channel = "1.95.0"\n')
        used = RAN + 'c.homes[0].started_as("home")\n  '
        test.write_text(used + 'proven("fine")\n')
        self.git("init", "-q", "-b", "main", tree=tree)
        self.save(tree)

        def every(main="main", again=True, systems=3, early=None, **changes):
            if again:
                self.table({}, "--path", "4", extra={"V3_TREE": str(tree), "V3_START": "home", "V3_BUILD": "shipped"})
            result = json.loads((self.root / "out/v3-acceptance.json").read_text())
            paths = []
            if early:  # one more run on the first system, which ended before its test could say anything
                paths.append(self.root / "early.json")
                rows = [dict(row, state="NO RESULT", outside=["port"], start="none", helpers=early) if row["ran"] else row
                        for row in result["rows"]]
                paths[-1].write_text(json.dumps(dict(result, platform="Darwin-arm64", rows=rows, passed=[])))
            for system in ("Darwin-arm64", "Linux-aarch64", "Linux-x86_64")[:systems]:
                paths.append(self.root / f"{system}.json")
                rows = [dict(row, **changes) if row["ran"] else row for row in result["rows"]]
                paths[-1].write_text(json.dumps(dict(result, platform=system, rows=rows)))
            return subprocess.run([sys.executable, str(self.run_py.with_name("combine.py")), "--main", main,
                                   *map(str, paths)], capture_output=True, text=True)
        done = every()
        self.assertRegex(done.stdout, r"CC-4 +closed +PASS +PASS +PASS", done.stderr)
        self.assertIn("1 of 32 checks are closed", done.stdout)
        # The same, on main and with its own test, but without the third machine.
        done = every(systems=2)
        self.assertRegex(done.stdout, r"CC-4 +NO RESULT +PASS +PASS +not run +Linux x86-64: not run", done.stderr)
        self.assertIn("0 of 32 checks are closed. 0 pass", done.stdout)
        # A test that is not the one in the commit, and a main that nobody can find, close nothing.
        for changed in (every(test_sha256="a" * 64), every(test_file="scripts/v3-acceptance/path-04-other.py"),
                        every(main="no-such-branch")):
            self.assertRegex(changed.stdout, r"CC-4 +passes on all 3 +PASS +PASS +PASS", changed.stderr)
            self.assertIn("0 of 32 checks are closed. 1 pass on Mac ARM64, Linux ARM64, Linux x86-64", changed.stdout)
        # Neither does a helper file: one that is imported, also by another helper, or one that is started. The runner notes
        # them while the test runs, and the result names them.
        for name, text in (("named_words.py", 'from deeper_words import WORDS\n'), ("deeper_words.py", 'WORDS = "fine"\n')):
            (test.parent / name).write_text(text)
        (test.parent.parent / "a-page.mjs").write_text("// a page\n")
        test.write_text("import subprocess, v3home\nfrom named_words import WORDS\n"
                        "subprocess.run(['/bin/cat', str(v3home.ROOT / 'scripts/a-page.mjs')], stdout=subprocess.DEVNULL)\n"
                        + used + 'proven(WORDS)\n')
        self.save(tree)
        done = every()
        self.assertRegex(done.stdout, r"CC-4 +closed", done.stderr)
        row, = [row for row in json.loads((self.root / "out/v3-acceptance.json").read_text())["rows"] if row["ran"]]
        parts = {name: hashlib.sha256((tree / name).read_bytes()).hexdigest() for name in (
            "scripts/a-page.mjs", "scripts/v3-acceptance/deeper_words.py", "scripts/v3-acceptance/named_words.py")}
        self.assertEqual({name: row["helpers"].get(name) for name in parts}, parts)
        for name in parts:
            with self.subTest(name):
                other = every(again=False, helpers=dict(row["helpers"], **{name: "a" * 64}))
                self.assertRegex(other.stdout, r"CC-4 +passes on all 3", other.stderr)
                self.assertIn("or a helper file of it, is not the one in this commit", other.stdout)
        # Every run of a check counts for this, also one that was set aside and names a file that the others do not.
        own = {"scripts/v3-acceptance/v3home.py": row["helpers"]["scripts/v3-acceptance/v3home.py"]}
        self.assertRegex(every(again=False, early=own).stdout, r"CC-4 +closed")
        other = every(again=False, early=dict(own, **{"scripts/not-in-the-commit.mjs": "a" * 64}))
        self.assertRegex(other.stdout, r"CC-4 +passes on all 3", other.stderr)
        self.assertIn("or a helper file of it, is not the one in this commit", other.stdout)
        # Every test uses v3home.py, so a list without it, and an empty one, is no list.
        for wrong in (None, {"scripts/a-page.mjs": None}, {"../a-page.mjs": "a" * 64}, {}, parts):
            self.assertIn("does not say which helper files", every(again=False, helpers=wrong).stderr)
        # A branch closes nothing, and its commit does not count either after main has merged it.
        self.git("checkout", "-qb", "work", tree=tree)
        test.write_text(used + 'proven("better")\n')
        self.save(tree)
        self.assertRegex(every().stdout, r"CC-4 +passes on all 3")
        self.git("checkout", "-q", "main", tree=tree)
        self.git("merge", "-q", "--no-ff", "-m", "merge", "work", tree=tree)
        self.git("checkout", "-q", "work", tree=tree)
        self.assertRegex(every().stdout, r"CC-4 +passes on all 3")
        self.git("checkout", "-q", "main", tree=tree)
        self.assertRegex(every().stdout, r"CC-4 +closed")
        # Main has moved on, whatever changed: this result closes nothing any more, a new one does.
        (tree / "later").write_text("")
        self.save(tree)
        self.assertIn("this is not main's newest commit", every(again=False).stdout)
        self.assertRegex(every().stdout, r"CC-4 +closed")
        # A runner that main does not have can show something, but closes nothing.
        for part in ("v3home.py", "combine.py"):
            with self.subTest(part):
                other = self.root / f"checkout-with-another-{part}"
                subprocess.run(["git", "clone", "-q", str(tree), str(other)], check=True)
                self.run_py = other / "scripts/v3-acceptance/run.py"
                with (self.run_py.parent / part).open("a") as file:
                    file.write("# not the one on main\n")
                self.save(other)
                self.assertIn("this runner is not the one on main", every("origin/main").stdout)

    def test_perf_1_needs_its_measurement_on_three_systems(self):
        tree, mib = self.root / "harness", 1024 * 1024
        (tree / "elastos").mkdir()
        (tree / "elastos/perf-budgets.json").write_text(json.dumps({
            "standard_app_package_mib": 2, "first_app_open_ms": 500, "app_helper_memory_mib": 24,
            "home_idle_memory_mib": 250}))
        gate = tree / "scripts/perf-gate.py"
        gate.write_text("# the gate\n")
        (tree / "scripts/perf-gate-home.mjs").write_text("// the browser half\n")
        self.git("init", "-q", "-b", "main", tree=tree)
        commit = self.save(tree)
        source = {"commit": commit, "clean": True, "tree": self.git("rev-parse", "HEAD^{tree}", tree=tree)}
        browser = tree / "scripts/perf-gate-home.mjs"
        parts = {path.relative_to(tree).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
                 for path in (gate, browser, tree / "elastos/perf-budgets.json")}
        measured_by = parts.pop("scripts/perf-gate.py")
        systems = ("Darwin arm64", "Linux x86_64", "Linux aarch64")

        def state(change=None, on="Linux aarch64", machines=systems):
            paths = []
            for machine in machines:
                receipt = {"source": dict(source), "machine": f"{machine}, 8 cores, Some Processor", "gate_sha256": measured_by,
                           "gate_parts_sha256": dict(parts),
                           "runtime_sha256": "sha256:" + "e" * 64, "build": "shipped", "start": "home",
                           "helper_basis": "started by Home, running Documents", "packages": {"documents": 9},
                           "rounds": [{"start": "home", "open_ms": 9, "idle": {"total": 9}, "not_running": [],
                                       "idle_after_first_app": {"programs": [
                                           {"program": "elastos-component-worker", "bytes": 9}]}} for _ in range(5)],
                           "results": {name: {"values": [9], "counted": 9, "holds": True}
                                       for name in ("package", "open", "helper", "idle")}}  # its own verdict
                if change and machine == on:
                    change(receipt)
                paths += ["--perf", str(self.root / f"{machine}.json")]
                Path(paths[-1]).write_text(json.dumps(receipt))
            done, rows = self.combine(("Darwin-arm64", {}, {"commit": commit}), ("Linux-aarch64", {}, {"commit": commit}),
                                      options=["--main", "main", *paths])
            self.assertEqual(done.returncode, 0, done.stderr)
            told = [line for line in done.stdout.splitlines() if line.startswith("PERF-1 on ")]
            self.assertTrue(all("(8 cores, Some Processor): " in line for line in told), told)
            self.notes = "\n".join(told)
            return rows["PERF-1"], "PERF-1     closed" in done.stdout

        def each(*path):
            """Give every round its own value at this place; None leaves it out."""
            def put(values):
                def change(receipt):
                    for row, value in zip(receipt["rounds"], values):
                        for name in path[:-1]:
                            row = row[name]
                        row[path[-1]] = value
                return change
            return put
        opened, idle = each("open_ms"), each("idle", "total")
        helpers = each("idle_after_first_app", "programs")

        def helper(size):
            return [{"program": "elastos-component-worker", "bytes": size}]
        self.assertEqual(state(), ("PASS", True))
        self.assertEqual(state(lambda r: r.pop("results")), ("PASS", True))  # nobody reads the gate's own verdict
        self.assertEqual(self.notes.count("opening an app 9 of 500 ms, Home at rest"), 3, self.notes)
        self.assertEqual(state(machines=()), ("NO RESULT", False))
        for missing in systems:
            self.assertEqual(state(machines=[name for name in systems if name != missing]), ("NO RESULT", False))
        for name, change, wanted in (
                ("too slow, though its summary says 9", opened([9, 9, 501, 501, 501]), "FAIL"),
                ("too large once", idle([9, 9, 9, 9, 251 * mib]), "FAIL"),
                ("a helper too large once", helpers([helper(9)] * 4 + [helper(25 * mib)]), "FAIL"),
                ("an app too large", lambda r: r["packages"].update(big=3 * mib), "FAIL"),
                ("one opening value", opened([9, None, None, None, None]), "NO RESULT"),
                ("one idle value", idle([9, None, None, None, None]), "NO RESULT"),
                ("a reading of nothing", opened([0, 0, 9, 9, 9]), "NO RESULT"),
                ("a helper in one round of five", helpers([helper(9), [], [], [], []]), "NO RESULT"),
                ("no app measured", lambda r: r.update(packages={}), "NO RESULT"),
                ("one round", lambda r: r.update(rounds=r["rounds"][:1]), "NO RESULT"),
                ("another tree", lambda r: r["source"].update(tree="d" * 40), "NO RESULT"),
                ("no program", lambda r: r.update(runtime_sha256=None), "NO RESULT"),
                ("a quick build", lambda r: r.update(build="quick"), "NO RESULT"),
                ("a build that nobody names", lambda r: r.pop("build"), "NO RESULT"),
                ("not a person's start", lambda r: r.update(start="gateway"), "NO RESULT"),
                ("one round started otherwise", each("start")(["home", "second"]), "NO RESULT"),
                ("another gate", lambda r: r.update(gate_sha256="d" * 64), "NO RESULT"),
                ("a gate that does not say", lambda r: r.pop("gate_sha256"), "NO RESULT"),
                ("another browser script", lambda r: r["gate_parts_sha256"].update(
                    {"scripts/perf-gate-home.mjs": "d" * 64}), "NO RESULT"),
                ("a browser script nobody names", lambda r: r["gate_parts_sha256"].pop(
                    "scripts/perf-gate-home.mjs"), "NO RESULT"),
                ("no parts", lambda r: r.pop("gate_parts_sha256"), "NO RESULT"),
                ("Home not whole", each("not_running")([[], ["shell"]]), "FAIL"),
                ("apps run without the helper", lambda r: r.update(
                    helper_basis="installed, but Home ran Documents without it"), "FAIL"),
                ("helper alone", lambda r: r.update(helper_basis="the program alone"), "NOT CONNECTED"),
                ("other commit", lambda r: r["source"].update(commit="d" * 40), "NO RESULT"),
                ("local changes", lambda r: r["source"].update(clean=False), "NO RESULT")):
            for machine in systems:
                with self.subTest(f"{name} on {machine}"):
                    self.assertEqual(state(change, machine), (wanted, False))
        gate.write_text("# a gate that asks more\n")
        self.save(tree)
        self.assertEqual(state(), ("PASS", False))

    def test_a_result_of_an_older_shared_test_is_refused(self):
        name = next(SOURCE.glob("path-04-*.py")).name
        (self.run_py.parent / name).write_text(RAN + 'proven("fine")\n')
        self.tests = self.run_py.parent
        self.table({}, "--path", "4")
        combine = [sys.executable, str(self.run_py.with_name("combine.py")), str(self.root / "out/v3-acceptance.json")]
        self.assertEqual(subprocess.run(combine, capture_output=True).returncode, 0)
        # The test asks more today: yesterday's result does not count any more.
        with (self.run_py.parent / name).open("a") as file:
            file.write("# asks more\n")
        self.assertIn("run it again", subprocess.run(combine, capture_output=True, text=True).stderr)

    def test_the_private_file_is_refused_in_ci(self):
        done = subprocess.run([sys.executable, str(SOURCE / "run.py"), "--out", str(self.root / "out"), "--private", "x"],
                              env=dict(os.environ, CI="true", V3_BIN="/"), capture_output=True, text=True)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("refused in CI", done.stderr)

    def test_a_branch_brings_its_own_path_test(self):
        own = self.root / "tree/scripts/v3-acceptance"
        own.mkdir(parents=True)
        (own / "path-04-mine.py").write_text(RAN + 'proven("from the branch")\n')
        self.save()
        _, rows, _ = self.table({"path-04-a.py": RAN + 'proven("shared")\n'}, "--path", "4")
        self.assertEqual((rows["CC-4"]["state"], rows["CC-4"]["test"]), ("PASS", "branch"))
        self.assertIn("from the branch", self.private.read_text())

    def test_only_its_own_test_folders_are_ever_deleted(self):
        spec = importlib.util.spec_from_file_location("run", SOURCE / "run.py")
        run = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(run)
        base = self.root / "elastos-v3-acceptance"
        (base / "p1-x/deep").mkdir(parents=True)
        (self.root / "precious").mkdir()
        (base / "p2-link").symlink_to(self.root / "precious")
        for wrong in (base, self.root, Path("/"), self.root / "precious", base / "p1-x/deep", base / "p2-link",
                      base / "p1-x/.."):
            with self.subTest(wrong), self.assertRaises(SystemExit):
                run.clear(wrong, base)
        with self.assertRaises(SystemExit):
            run.clear(self.root / "precious", self.root)
        self.assertTrue((self.root / "precious").is_dir() and (base / "p1-x/deep").is_dir())
        engine = base / "p1-x/home/libexec/engine"
        engine.mkdir(parents=True)
        (engine / "program").write_text("installed")
        for folder in (engine, engine.parent):
            folder.chmod(0o500)  # as Home leaves the folders of its AI engine
        run.clear(base / "p1-x", base)
        self.assertFalse((base / "p1-x").exists())
        # A folder that went meanwhile, or belongs to another user, does not end the run and its results.
        (base / "p3-x/deep").mkdir(parents=True)
        with mock.patch.object(run.os, "chmod", side_effect=PermissionError):
            run.clear(base / "p3-x", base)
        self.assertFalse((base / "p3-x").exists())

    def test_a_machine_without_root_is_a_reason_outside_home(self):
        """Path 3 looks into an app's worker as root, and path 10 gives a right away with it."""
        spec = importlib.util.spec_from_file_location("v3home_root", SOURCE / "v3home.py")
        v3home = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(v3home)
        code = ast.parse((SOURCE / "path-03-app-launch.py").read_text())
        # Path 3 looks at a worker with this function only. By name it takes nothing else that looks into one: `Starts`
        # sees the command of a new process, on a Mac only, and `refusals` reads there what it saw.
        self.assertEqual({node.slice.value for node in ast.walk(code) if isinstance(node, ast.Subscript)
                          and isinstance(node.value, ast.Name) and node.value.id == "facts"
                          and isinstance(node.slice, ast.Constant)}, {"NotSeen", "Starts", "report"})
        code.body = [node for node in code.body if isinstance(node, ast.FunctionDef) and node.name == "look"]
        hidden = type("NotSeen", (Exception,), {})
        facts = {"NotSeen": hidden, "look": lambda pid: f"seen {pid}", "refusals": mock.Mock(side_effect=hidden("busy"))}
        updates = ast.parse((SOURCE / "path-10-updates.py").read_text())
        code.body += [node for node in updates.body if isinstance(node, ast.FunctionDef) and node.name == "without_machines"]
        space = dict(vars(v3home), facts=facts)
        exec(compile(code, "paths 3 and 10", "exec"), space)  # noqa: S102 - this repository's own files
        for system, user, sudo, answer, lacks in (("linux", 501, None, 0, True), ("linux", 501, "/sudo", 1, True),
                                                  ("linux", 501, "/sudo", 0, False), ("linux", 0, None, 1, False),
                                                  ("darwin", 501, None, 1, False)):
            with self.subTest(system=system, user=user, sudo=sudo, answer=answer), \
                    mock.patch.object(v3home.sys, "platform", system), \
                    mock.patch.object(v3home.os, "getuid", return_value=user), \
                    mock.patch.object(v3home.shutil, "which", return_value=sudo), \
                    mock.patch.object(v3home.os, "access", return_value=True), \
                    mock.patch.object(v3home.subprocess, "run", return_value=mock.Mock(returncode=answer),
                                      side_effect=None if sudo else FileNotFoundError("sudo")):
                self.assertIs(v3home.no_root(), lacks)
                if lacks:
                    with self.assertRaisesRegex(v3home.Outside, r"^\[tool\] only root"):
                        space["look"]("look", 7)
                    with self.assertRaisesRegex(v3home.Outside, r"^\[tool\] this user may start"):
                        space["without_machines"]()
                else:
                    self.assertEqual(space["look"]("look", 7), "seen 7")
                    with self.assertRaisesRegex(v3home.NoResult, "^not seen: busy"):
                        space["look"]("refusals", 7)

    def test_paths_that_were_not_run_say_so(self):
        _, rows, _ = self.table({"path-04-a.py": RAN + 'proven("ok")\n'}, "--path", "4")
        self.assertEqual(rows["CORE-1"]["state"], "NOT CONNECTED")
        self.assertFalse(rows["CORE-1"]["ran"])

    def test_the_box_checks_want_browsers_helper_where_home_has_browser(self):
        """Both checks of the helpers' boxes name the systems with Browser, and Home does: the same ones."""
        config = (HERE.parent / "elastos/crates/elastos-server/src/setup/browser_config.rs").read_text()
        named = re.search(r"fn browser_available\(platform: &str\) -> bool \{\s*matches!\(platform, ([^)]+)\)", config)[1]
        boxes, v3home = self.helper("helper_boxes"), self.helper("v3home")
        for system, own in (("linux", "aarch64"), ("darwin", "arm64"), ("linux", "x86_64"), ("darwin", "x86_64")):
            key = f"{system}-{'amd64' if own == 'x86_64' else 'arm64'}"
            home = mock.Mock(**{"platform_key.return_value": key})
            with self.subTest(key), mock.patch.object(sys, "platform", system), \
                    mock.patch("platform.machine", return_value=own):
                required = v3home.script("helper-box-acceptance").REQUIRED
                self.assertEqual([boxes.BROWSER in names for names in (required, boxes.always(home))],
                                 [f'"{key}"' in named] * 2)

    def helper(self, name):
        """A shared helper of the path files, loaded as they load it."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            return importlib.import_module(name)

    def rust(self):
        """A folder with a stand-in for Rust, and the settings that lead to it."""
        programs = self.root.resolve() / "rust/bin"
        (programs.parent / "toolchains").mkdir(parents=True)
        (programs / "cargo").parent.mkdir()
        (programs / "cargo").write_text("#!/bin/sh\nexit 0\n")
        (programs / "cargo").chmod(0o755)
        return dict(os.environ, PATH=f"{programs}{os.pathsep}{os.environ['PATH']}", RUSTUP_HOME=str(programs.parent / "toolchains"))

    def test_a_clean_machine_has_only_its_own_folder_and_rust(self):
        """Every place that a developer's computer would not have is out of reach, and a box that shows one is no box."""
        clean, v3home = self.helper("clean_machine"), self.helper("v3home")
        with tempfile.TemporaryDirectory(prefix="clean-", dir=Path.home()) as near:
            folder, ours = Path(near).resolve() / "developer", Path(near).resolve() / "checkout"
            for place in (folder, ours):
                place.mkdir()
            (ours / "secret").write_text("ours")
            with mock.patch.dict(os.environ, self.rust(), clear=True):
                try:
                    machine = clean.CleanMachine(folder, [ours, ours / "gone", SOURCE])
                except v3home.Outside as why:  # some Linux machines forbid it; then nothing may count as clean
                    self.assertTrue(str(why).startswith("[tool] ") and sys.platform != "darwin", why)
                    return
                with self.assertRaisesRegex(v3home.NoResult, "is still there"):
                    clean.CleanMachine(folder, ["/usr/bin"])
                (folder / "link").symlink_to(ours / "secret")
                # On a Mac the names beside the folder can be seen, and no more than the names (CleanMachine.rules).
                names = "checkout\ndeveloper\n" if sys.platform == "darwin" else "developer\n"
                for command, wanted in ((f"cat '{ours}/secret'", ""), (f"cat '/..{ours}/secret'", ""), ("cat link", ""),
                                        (f"ls '{near}'", names), (f"ls '{ours}'", ""), (f"ls -d '{ours}'", ""),
                                        (f"echo x > '{ours}/new'", ""), ("echo x > mine; cat mine", "x\n"), ("pwd", f"{folder}\n"),
                                        ("id -u", f"{os.getuid()}\n"), ("cargo && echo rust", "rust\n")):
                    with self.subTest(command):
                        done = subprocess.run([*machine.before(), "/bin/sh", "-c", command], cwd=folder, capture_output=True,
                                              text=True, env=machine.environment("1.2.3"))
                        self.assertEqual(done.stdout, wanted, done.stderr)
                if sys.platform != "darwin":  # Home refuses a system in whose folders others may write
                    done = subprocess.run([*machine.before(), "/bin/sh", "-c", "umask; stat -c '%a %n' / /home /usr/local"],
                                          cwd=folder, capture_output=True, text=True, env=machine.environment("1.2.3"), umask=0o002)
                    self.assertEqual(done.stdout.split(), "0002 755 / 755 /home 755 /usr/local".split(), done.stderr)
                self.assertEqual([path.name for path in ours.iterdir()], ["secret"])
                self.assertEqual((folder / "mine").read_text(), "x\n")
                self.assertNotIn("CARGO_NET_OFFLINE", machine.environment("1.2.3"))

    def test_a_preview_on_a_mac_is_judged_by_every_file_it_looks_at(self):
        clean, v3home = self.helper("clean_machine"), self.helper("v3home")
        machine = clean.CleanMachine.__new__(clean.CleanMachine)
        machine.folder, machine.mac, machine.seen = Path("/Users/new/app"), True, self.root / "looked-at"
        own = ["/Users/new/app/dist/capsule.json", "/usr/lib/x", "/Users/new", "/private/var/db/x"]
        account = mock.patch.object(clean.pwd, "getpwuid", return_value=mock.Mock(pw_dir="/Users/me"))
        account.start()
        self.addCleanup(account.stop)
        own.append("/Users/me/.CFUserTextEncoding")  # macOS itself reads this one file of the account, and no other
        for more, wanted in (([], None), (["/Users/somebody/checkout/file"], AssertionError),
                             (["/Users/me/.cargo/config.toml"], AssertionError),
                             (["/Users/somebody/.CFUserTextEncoding"], AssertionError), (["/tmp/other"], AssertionError),
                             (["/usr/local/lib/x"], AssertionError), (["/Users/new/application"], AssertionError)):
            with self.subTest(more):
                machine.seen.write_text("\n".join(own + more))
                with contextlib.nullcontext() if wanted is None else self.assertRaisesRegex(wanted, "a clean machine does not have"):
                    machine.judge(own[0])
        for words in ("", "/usr/lib/x\n"):  # a list that was not kept says nothing
            machine.seen.write_text(words)
            with self.assertRaisesRegex(v3home.NoResult, "proves nothing"):
                machine.judge(own[0])
        if sys.platform == "darwin":  # the list itself, kept by a program that opens one file and asks for another
            (self.root / "developer").mkdir()
            with mock.patch.dict(os.environ, self.rust(), clear=True):
                machine = clean.CleanMachine(self.root / "developer", [])
            program = machine.folder / "looks"
            subprocess.run(["cc", "-w", "-o", str(program), "-x", "c", "-"], check=True, text=True, input="""
#include <fcntl.h>
#include <sys/stat.h>
int main(int n, char **words) { struct stat s; open(words[1], O_RDONLY); stat(words[2], &s); return 0; }""")
            opened = machine.folder / "opened"
            opened.touch()
            for asked, wrong in (("/usr/lib/none", False), ("/Users/somebody/none", True)):
                machine.seen.unlink(missing_ok=True)
                subprocess.run([str(program), "opened", asked], check=True, cwd=machine.folder, env=dict(os.environ, **machine.notes()))
                with self.assertRaises(AssertionError) if wrong else contextlib.nullcontext():
                    machine.judge(opened)

    def test_a_new_developer_brings_no_crates(self):
        """The journey on a clean machine starts without crates, and ends with those that it fetched itself."""
        journey = self.helper("app_journey")
        machine = mock.Mock()

        class Installed:  # what the tests of v3home look at is not asked again here
            def __init__(self, folder):
                self.folder = self.data = folder
                self.elastos = folder / "elastos"

            def install(self):
                (self.folder / "bin").mkdir(parents=True)
                (self.folder / "bin/elastos-component-worker").touch()

        def fetch(_, folder, __):
            (folder / "cargo/registry/cache/index").mkdir(parents=True)
            (folder / "cargo/registry/cache/index/one.crate").touch()

        def before(folder):
            (folder / "cargo").mkdir()
            return machine, {}
        for clean, steps, wanted in ((lambda folder: (machine, {}), fetch, None),
                                     (lambda folder: (machine, {}), lambda *_: None, "no crate was fetched"),
                                     (before, fetch, "has crates"),
                                     (lambda folder: (machine, {"CARGO_NET_OFFLINE": "true"}), fetch, "may not fetch any")):
            with self.subTest(wanted), mock.patch.object(journey, "Home", Installed), \
                    contextlib.nullcontext() if wanted is None else self.assertRaisesRegex(AssertionError, wanted):
                journey.with_new_developer(steps, place=self.root, clean=clean)
            self.assertEqual(list(self.root.glob("elastos-app-journey-*")), [])
        machine.judge.assert_called_once()

    def test_an_app_of_the_kit_must_be_the_one_on_record(self):
        """The pinned builder's answer counts only with the pinned image and library, and only when it is the recorded app."""
        sealed = self.helper("sealed_builder")
        pin = json.loads(sealed.PIN.read_text())
        good = dict(bundle_cid="bafy", component_sha256="c0", builder_image=pin["builder_image"],
                    wasm_std_tree_sha256=pin["wasm_std_tree_sha256"])
        project, elastos = self.root / "an-app", self.root / "elastos"
        (project / "lib").mkdir(parents=True)
        (project / "lib.rs").write_text("the app")
        (self.root / "record.json").write_text(json.dumps({"an-app": {
            "bundle_cid": "bafy", "component_sha256": "c0", "source_sha256": sealed.source_of(project)}}))
        (project / "lib/VERSION").write_text("the elastos that wrote it")  # not a part of the app
        (project / "target").mkdir()
        (project / "target/left").touch()
        home = mock.Mock(env=self.rust(), elastos=elastos, folder=self.root)
        for change, wanted in (({}, None), ({"bundle_cid": "bafz"}, "the record of every system.*something else from the recorded source"),
                               ({"component_sha256": "c1"}, "the record of every system"),
                               ({"builder_image": "another"}, "with builder_image"), ({"wasm_std_tree_sha256": "0"}, "with wasm_std"),
                               ("no words", "Expecting value"), (None, "it will not")):
            answer = json.dumps(dict(good, **change)) if isinstance(change, dict) else change
            elastos.write_text(f"#!/bin/sh\necho '{answer}'\n" if answer else "#!/bin/sh\necho 'Error: it will not' >&2\nexit 1\n")
            elastos.chmod(0o755)
            with self.subTest(change), mock.patch.object(sealed, "RECORD", self.root / "record.json"), \
                    mock.patch.dict(os.environ, home.env, clear=True), \
                    contextlib.nullcontext() if wanted is None else self.assertRaisesRegex(AssertionError, wanted):
                sealed.build(home, project)
        # Another source: what it makes must still be the recorded app, and a failure says that the record is old.
        (project / "lib.rs").write_text("the app of tomorrow")
        for name, wanted in (("bafy", None), ("bafz", "the record of every system.*changed after the record was made")):
            elastos.write_text(f"#!/bin/sh\necho '{json.dumps(dict(good, bundle_cid=name))}'\n")
            with self.subTest(name), mock.patch.object(sealed, "RECORD", self.root / "record.json"), \
                    mock.patch.dict(os.environ, home.env, clear=True), \
                    contextlib.nullcontext() if wanted is None else self.assertRaisesRegex(AssertionError, wanted):
                sealed.build(home, project)

    def test_a_worker_that_comes_at_the_last_moment_is_seen(self):
        """A look takes time. A worker that starts after a look passed it, and before the watch ends, is running."""
        found = self.helper("app_workers")
        home = mock.Mock(data=self.root / "home")
        worker = home.data / "bin" / found.WORKER
        worker.parent.mkdir(parents=True)
        worker.write_bytes(b"the worker")
        looking, ended, running = threading.Event(), threading.Event(), []

        def children():
            rows = list(running)
            if threading.current_thread() is not threading.main_thread():
                looking.set()
                ended.wait(60)
            return rows
        home.children = children
        with found.Watch(home) as watch:
            self.assertTrue(looking.wait(60))
            running.append((4711, str(worker)))
            watch.over.set()
            ended.set()
        self.assertEqual(watch.split(), (set(), {4711}))

    def home_with_a_worker(self, *, installed=True):
        """(the shared helper, a stand-in for a Home, the command of a worker of it)."""
        found = self.helper("app_workers")
        home = mock.Mock(data=self.root / "home")
        worker = home.data / "bin" / found.WORKER
        worker.parent.mkdir(parents=True)
        if installed:
            worker.write_bytes(b"the worker")
        home.children.return_value = []
        return found, home, str(worker)

    def test_a_look_that_broke_is_no_missing_worker_while_it_is_asked(self):
        """Path 3 asks an open watch again and again. The list of processes failed once: it must not say that none came."""
        found, home, _ = self.home_with_a_worker()

        def children():
            if threading.current_thread() is not threading.main_thread():
                raise OSError("no list")
            return []
        home.children = children
        with self.assertRaisesRegex(self.helper("v3home").NoResult, "no list"), found.Watch(home) as watch:
            watch.thread.join(60)
            self.assertTrue(watch.split()[0], "no app was prepared after sign-in")

    def test_a_worker_that_is_not_installed_is_no_broken_look(self):
        """Path 3 says NOT CONNECTED then, after its watch."""
        found, home, _ = self.home_with_a_worker(installed=False)
        with found.Watch(home) as watch:
            pass
        self.assertEqual(watch.split(), (set(), set()))

    def test_path_24_does_not_take_a_late_part_of_home_for_the_agent(self):
        """Home's page does not wait for the Runtime that runs the apps. Here it comes after the first question of the
        browser, with a helper of its own, and both go on running when the agent is killed."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            path = self.helper("path_parts").of_path(24)
        _, home, worker = self.home_with_a_worker()
        running, parents, home.host = {}, {}, 100
        home.children = lambda: list(running.items())
        home.process.poll.return_value = None

        class Fine(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.end_headers()
            log_message = lambda *_: None
        server = http.server.HTTPServer(("127.0.0.1", 0), Fine)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()

        def the_rest_of_home():
            running.update({50: "elastos serve", 51: "a helper"})
            (home.data / "home-runtime-coords.json").write_text(json.dumps(
                {"pid": 50, "api_url": f"http://127.0.0.1:{server.server_port}"}))

        def until(sign, seconds=0):
            for _ in range(3):
                if sign():
                    return True
                the_rest_of_home()
            return False
        home.until = until
        # No app is open. The table names who started each process: 100 is Home, 50 the Runtime for apps.
        rows = lambda: {pid: (parents.get(pid, 100), command) for pid, command in running.items()}
        counts = sys.modules[path["settled"].__module__]
        for patch in (mock.patch.object(counts, "apps", lambda _: []), mock.patch.object(counts, "table_of_processes", rows),
                      mock.patch.object(counts, "time", mock.Mock(monotonic=time.monotonic)),
                      mock.patch.dict(path["Computer"].came.__globals__, {"table_of_processes": rows})):
            patch.start()
            self.addCleanup(patch.stop)
        computer = path["Computer"](home, {})
        computer.before("the agent")
        the_rest_of_home()
        running[60] = worker
        with mock.patch.object(path["os"], "kill", lambda pid, _: running.pop(pid)):
            computer.kill()
        self.assertEqual(set(running), {50, 51})
        running[61], running[62] = worker, "something of the agent"
        parents[62] = 61
        with mock.patch.object(path["os"], "kill", lambda pid, _: running.pop(pid)), \
                self.assertRaisesRegex(AssertionError, "something of the agent"):
            computer.kill()

    def two_runtimes(self):
        """A stand-in Home with its worker program, and that of the Runtime beside it which runs the apps."""
        home = mock.Mock(data=self.root / "home", host=100, running={}, parents={})
        places = [home.data / "bin/elastos-component-worker", home.data / "managed-runtimes/home/bin/elastos-component-worker"]
        for place in places:
            place.parent.mkdir(parents=True)
            place.write_bytes(b"the worker")
        home.children = lambda: list(home.running.items())
        return home, *map(str, places)

    def test_a_worker_that_only_compiles_is_not_counted_as_an_app(self):
        """Home gives one compile 30 seconds, so nothing may come or go for long and the worker still only compiles."""
        found = self.helper("app_workers")
        home, own, worker = self.two_runtimes()
        app, half = {"name": "people", "status": "running"}, {"name": "archive", "status": "running"}
        ended, shut = {"name": "wallet", "status": "failed"}, OSError("nobody listens")
        waits = []

        def wait(_seconds=None):
            waits.append(1)
            if len(waits) == 9:
                home.running.pop(202, None)
        home.until = lambda sign, _seconds: any(sign() or wait() for _ in range(20))
        clock = mock.Mock(monotonic=time.monotonic, sleep=wait)
        parents = lambda: {pid: (home.parents[pid], home.running[pid]) for pid in home.running}
        for what, listed, still in (("an app", [app, ended], {201}), ("no app", [], set()), ("two apps", [app, half], {201, 203}),
                                    ("an app and an agent", [app], {201, 204})):
            for count in (found.lasting, lambda home: found.settled(home) or found.workers(home)):
                with self.subTest(what), mock.patch.object(found, "time", clock), \
                        mock.patch.object(found, "table_of_processes", parents), \
                        mock.patch.object(found, "apps", side_effect=itertools.chain([shut], itertools.repeat(listed))):
                    waits.clear()
                    home.running = {pid: own if pid == 204 else worker for pid in {202, *still}}
                    home.parents = {pid: home.host if pid == 204 else 200 for pid in home.running}
                    self.assertEqual(set(count(home)), still)
        # An app that starts: the one worker below Home only compiles it (202), and ends before the app's own (201) comes.
        starting, waits[:] = {"name": "people", "status": "starting"}, []
        home.running, home.parents = {202: worker}, {202: 200, 201: 200}

        def opens(_seconds=None):
            waits.append(1)
            if len(waits) in (3, 5):  # first nobody, then the app's own
                home.running = {} if len(waits) == 3 else {201: worker}
        home.until = lambda sign, _seconds: any(sign() or opens() for _ in range(20))
        with mock.patch.object(found, "table_of_processes", parents), \
                mock.patch.object(found, "apps", lambda _: [app if 201 in home.running else starting]):
            self.assertEqual(set(found.lasting(home)), {201})
        home.until = lambda sign, _seconds: any(sign() or wait() for _ in range(20))
        # An app without a worker, a worker without an app, and a list that nobody can read are no count.
        for what, listed, pids, wanted in (("no worker", [app], (), "0 workers for the apps ..people"),
                                           ("one too many", [app], (201, 203), "2 workers for the apps ..people"),
                                           ("no list", shut, (201,), "cannot be read: nobody listens")):
            with self.subTest(what), mock.patch.object(found, "table_of_processes", parents), \
                    mock.patch.object(found, "apps", side_effect=itertools.repeat(listed) if listed is shut else lambda _: listed), \
                    self.assertRaisesRegex(AssertionError, wanted):
                home.running, home.parents = dict.fromkeys(pids, worker), dict.fromkeys(pids, 200)
                found.lasting(home)
        # Right after an app opened, a path counts with lasting(). These may look at once: 3 and 5 watch the compiling
        # itself, 8 also waits for an end, 14 looks for another program, and 24 asks who started the process.
        at_once = {path.name[:7] for path in SOURCE.glob("path-*.py") if "workers(" in path.read_text()}
        self.assertEqual(at_once, {"path-03", "path-05", "path-08", "path-14", "path-24"})
        self.assertEqual(next(SOURCE.glob("path-08-*.py")).read_text().count("lasting(home)"), 3)

    def test_the_running_apps_are_those_of_the_runtime_that_runs_now(self):
        """Its file can be missing, or be left from a Runtime that has ended. Then no app runs, and nobody is asked."""
        found = self.helper("app_workers")
        home, _, _ = self.two_runtimes()
        asked = []

        class Runtime(http.server.BaseHTTPRequestHandler):
            def answer(self):
                told = self.rfile.read(int(self.headers.get("Content-Length", 0))).decode()
                asked.append((self.command, self.path, self.headers.get("Authorization"), told))
                body = json.dumps({"token": "t"} if self.command == "POST" else {"capsules": [{"id": "a"}]}).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            do_GET = do_POST = answer
            log_message = lambda *_: None
        server = http.server.HTTPServer(("127.0.0.1", 0), Runtime)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.assertEqual(found.apps(home), [])
        (home.data / "home-runtime-coords.json").write_text(json.dumps({
            "pid": 200, "api_url": f"http://127.0.0.1:{server.server_port}/", "attach_secret": "s"}))
        self.assertEqual((found.apps(home), asked), ([], []))
        home.running[200] = "elastos serve --addr 127.0.0.1:1"
        self.assertEqual(found.apps(home), [{"id": "a"}])
        self.assertEqual(asked, [("POST", "/api/auth/attach", None, '{"secret": "s", "scope": "shell"}'),
                                 ("GET", "/api/capsules", "Bearer t", "")])

    def test_the_agent_is_told_from_a_runtime_that_starts_late(self):
        """Path 24 waits for the Runtime that runs the apps before it counts. What that Runtime compiles may come while the
        agent runs, and ends. Anything that stays after the end of the agent is told, whoever started it."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            path = importlib.import_module("path_parts").of_path(24)
        home, own, worker = self.two_runtimes()
        look = lambda sign, _seconds: any(sign() or home.running.pop(203, None) and False for _ in range(3))
        home.until, home.healthy = look, lambda: True
        path["table_of_processes"] = lambda: {pid: (home.parents[pid], home.running[pid]) for pid in home.running}

        def comes(pid, parent, command):
            home.running[pid], home.parents[pid] = command, parent

        def the_runtime_for_apps(_home):
            comes(200, home.host, "elastos serve --addr 127.0.0.1:1")
            comes(201, 200, "did-provider")
        path["runtime_for_apps"], path["settled"] = the_runtime_for_apps, lambda _home: None
        six = {"live_grants": lambda _: []}
        for left, ends in ((None, True), (own, False), (worker, False)):
            for how in ("kill", "stopped"):
                with self.subTest(how, left=left):
                    home.running.clear()
                    computer = path["Computer"](home, six)
                    computer.before("agent-1")
                    comes(203, 200, worker)  # compiles an app, and ends
                    comes(204, home.host, own)
                    self.assertEqual(computer.agent(), 204)
                    if how == "stopped":
                        del home.running[204]
                    if left:  # something of the agent goes on
                        comes(205, 200, left)
                    with mock.patch.object(os, "kill", lambda pid, _: home.running.pop(pid)), \
                            contextlib.nullcontext() if ends else self.assertRaisesRegex(AssertionError, "still runs"):
                        getattr(computer, how)()
        comes(204, home.host, own)
        comes(206, home.host, own)
        with self.assertRaisesRegex(AssertionError, "2 processes"):
            computer.agent()

    def test_the_path_files_are_all_there(self):
        """The owners of paths 1, 8, 9 and 13 to 15 bring those files with their own change. No other file may be missing."""
        numbers = [path.name[:7] for path in SOURCE.glob("path-*.py")]
        self.assertEqual(len(numbers), len(set(numbers)), "a path file is there twice")
        self.assertEqual(set(numbers) | {"path-01", "path-08", "path-09", "path-13", "path-14", "path-15"},
                          {f"path-{number:02d}" for number in (*range(1, 20), *range(21, 25))})


class SecretTest(unittest.TestCase):
    """What paths 7 and 8 use to look for a secret on the disk and in memory. A form that it does not know would let a
    copy pass."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            self.look = importlib.import_module("on_disk")
            self.memory = importlib.import_module("locked_memory")

    def test_a_secret_is_found_in_each_form_and_under_any_name(self):
        key = bytes(range(100, 132))
        plain, hexed, listed = base64.b64encode(key), key.hex().encode(), json.dumps(list(key)).encode()
        copies = {"itself": b"before" + key + b"after", "hex": b"key=" + hexed, "upper": hexed.upper(),
                  "after an odd letter": b"a" + hexed, "base64": plain, "inside base64": base64.b64encode(b"x" + key + b"yy"),
                  "address": b"token_" + base64.urlsafe_b64encode(key).rstrip(b"="),
                  "in lines": base64.encodebytes(bytes(40) + key + bytes(40)), "numbers": listed,
                  "numbers in lines": json.dumps({"a": list(key)}, indent=2).encode(),
                  "numbers in base64": base64.b64encode(listed), "hex in base64": base64.b64encode(hexed)}
        known = self.look.windows(self.look.made_of([hashlib.sha256(key).hexdigest()]))
        for what, content in copies.items():
            with self.subTest(what):
                (self.root / "any-name").write_bytes(content)
                disk = self.look.Disk(self.root)
                self.assertEqual(disk.find("key", self.look.holds(key)), ["any-name"])
                self.assertEqual(disk.find("fingerprint", known), ["any-name"])
        (self.root / "any-name").write_bytes(b"something else" * 100)
        disk = self.look.Disk(self.root)
        self.assertEqual(disk.find("key", self.look.holds(key)) + disk.find("fingerprint", known), [])
        (self.root / hexed.decode()).mkdir()
        self.assertEqual(disk.find("key", self.look.holds(key)), [hexed.decode()])

    def test_a_file_that_changed_is_read_again(self):
        file = self.root / "file"
        file.write_text("old")
        disk = self.look.Disk(self.root)
        disk.older()
        question = self.look.holds(b"secret")
        self.assertEqual(disk.find("words", question), [])
        kept = file.stat()
        file.write_text("secret")
        os.utime(file, ns=(kept.st_atime_ns, kept.st_mtime_ns))
        self.assertEqual(disk.find("words", question), ["file"])
        self.assertEqual(disk.find("words", question), ["file"])  # a file that was found once is no clean file

    def test_a_part_that_cannot_be_read_is_no_result(self):
        closed = self.root / "closed"
        closed.mkdir(mode=0)
        self.addCleanup(closed.chmod, 0o700)
        if os.access(closed, os.R_OK):
            self.skipTest("this user may read everything")
        with self.assertRaises(sys.modules["v3home"].NoResult):
            self.look.Disk(self.root).find("words", self.look.holds(b"secret"))

    def test_the_key_of_a_stored_file_is_known_when_it_is_seen(self):
        aes = self.memory.aes(bytes(range(32)), bytes.fromhex("00112233445566778899aabbccddeeff"))
        self.assertEqual(aes.hex(), "8ea2b7ca516745bfeafc49904b496089")  # FIPS 197, C.3
        key, nonce, text = os.urandom(32), os.urandom(12), b"sixteen or more letters"
        stream = self.memory.aes(key, nonce + bytes((0, 0, 0, 2)))
        stored = b"ELENCF01\x01" + nonce + bytes(a ^ b for a, b in zip(stream, text)) + b"the rest"
        right = self.memory.opens(stored, text)
        self.assertTrue(right(key))
        self.assertFalse(right(os.urandom(32)))

    def test_only_locked_memory_is_named(self):
        program = """import ctypes, mmap, sys
system, size = ctypes.CDLL(None, use_errno=True), mmap.PAGESIZE
page = mmap.mmap(-1, size, flags=mmap.MAP_PRIVATE | mmap.MAP_ANON)
place = ctypes.c_void_p(ctypes.addressof(ctypes.c_char.from_buffer(page)))
for call in (lambda: 0, lambda: system.mlock(place, ctypes.c_size_t(size)),
             lambda: system.minherit(place, ctypes.c_size_t(size), 2) if sys.platform == "darwin" else
             system.madvise(place, ctypes.c_size_t(size), 10) or system.madvise(place, ctypes.c_size_t(size), 16),
             lambda: system.munlock(place, ctypes.c_size_t(size))):
    print(call(), place.value, flush=True)
    sys.stdin.readline()
"""
        child = subprocess.Popen([sys.executable, "-c", program], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(child.communicate)
        seen = []
        for _ in range(4):
            code, place = map(int, child.stdout.readline().split())
            self.assertEqual(code, 0)
            seen.append(self.memory.locked(child.pid))
            child.stdin.write("\n")
            child.stdin.flush()
        crash = None if self.memory.MAC else True
        self.assertEqual(seen, [[], [(place, self.memory.PAGE, True, crash)],
                                [(place, self.memory.PAGE, False, crash and False)], []])

    @unittest.skipUnless(sys.platform.startswith("linux"), "only Linux has processes that let nobody look")
    def test_a_process_that_lets_nobody_look_still_tells_how_much_it_locked(self):
        program = """import ctypes, mmap, sys
system, page = ctypes.CDLL(None), mmap.mmap(-1, mmap.PAGESIZE, flags=mmap.MAP_PRIVATE | mmap.MAP_ANON)
place = ctypes.c_void_p(ctypes.addressof(ctypes.c_char.from_buffer(page)))
for call in (lambda: system.prctl(4, 0, 0, 0, 0), lambda: system.mlock(place, ctypes.c_size_t(mmap.PAGESIZE))):
    print(call(), flush=True)
    sys.stdin.readline()
"""
        child = subprocess.Popen([sys.executable, "-c", program], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(child.communicate)
        self.assertEqual(child.stdout.readline(), "0\n")
        if os.access(f"/proc/{child.pid}/smaps", os.R_OK) and self.memory.regions_on_linux(child.pid) is not None:
            self.skipTest("this user may look at every process")
        self.assertEqual(self.memory.locked(child.pid), [])
        child.stdin.write("\n")
        child.stdin.flush()
        self.assertEqual(child.stdout.readline(), "0\n")
        with self.assertRaises(sys.modules["v3home"].NoResult):
            self.memory.locked(child.pid)


if __name__ == "__main__":
    unittest.main()
