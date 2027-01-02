#!/usr/bin/env python3
"""The installed-program table must never turn a missing, silent, broken or hanging test into a PASS, nor
give a PASS that the installed program did not earn."""
import ast
import base64
import builtins
import contextlib
import errno
import fcntl
import hashlib
import http.client
import http.server
import importlib.util
import io
import itertools
import json
import os
import re
import runpy
import shutil
import signal
import socket
import subprocess
import symtable
import sys
import tarfile
import tempfile
import threading
import time
import types
import unittest
import urllib.error
from unittest import mock
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCE = HERE / "v3-acceptance"
# The update tool itself does not run in these tests; path 10 asks it which apps are sealed.
THREE_SEALED = 'HOP = type("HOP", (), {"CLI_SEALED_CAPSULES": ("people", "system", "helper")})'
own_port = runpy.run_path(str(HERE / "fixture_port.py"))["own_port"]


def in_english(source):
    """The source with its English sentences in it, which stand in words/ (docs/WORDS.md)."""
    words = {key: text for file in (HERE.parent / "words/en").glob("*.json") for key, text in json.loads(file.read_text()).items()}
    return re.sub(r'\b(?:say|told|tell|tell_error)!\(\s*"([a-z][a-z0-9-]*\.[a-z0-9_]+)"', lambda said: str(words[said[1]]), source)


REAL_SLEEP = time.sleep  # some tests take the waiting out of the program that they test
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
  home.ok = lambda path, *_: dict(targets={shown})
  said = [(403, dict(code=code)) for code in {before}] + [(200, {opened})]
  def post(path, *_):
      status, words = said.pop(0)
      return __import__("v3home").Reply(status, __import__("json").dumps(words).encode(), {{}})
  home.post = post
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
    """The chain that path 22 sells and buys on. It has to be as strict as a real one, or a wrong payment would pass there."""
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

        self.chain = self.of.market({"LocalChain": Chain, "GATEWAY": "0x" + "01" * 20, "CONTRACT": "0x" + "ab" * 20}, 7)
        self.buyer = "0x7e5f4552091a69125d5dfcb7b8c2659029395bdf"  # the address of key number 1
        self.seller = "0x" + "5e" * 20
        self.chain.sale = types.SimpleNamespace(seller=self.seller, price=self.PRICE, copies=3, name="n")
        self.chain.copies = 3

    def passes(self, copies=3, price=PRICE, kind=1, token=0, maker=None, name="elastos-app:did:key:z/notes/metadata.json"):
        """The instruction that makes passes and puts them up for sale, as Home writes it."""
        of, maker = self.of, (maker or self.buyer)[2:]
        how = "".join([of.word("0x" + "11" * 16), *map(of.word, (160, 224, 320, 416)), of.padded(b""), of.word(2),
                       of.word(maker), of.word(maker), of.word(2), of.word(1), of.word(2), of.word(2), of.word(copies), of.word(1000)])
        parts = [of.padded(name.encode()), of.padded(bytes.fromhex(how)), of.padded(bytes.fromhex(of.word(copies) + of.word(price) + of.word(token)))]
        places = [128, 128 + len(parts[0]) // 2, 128 + (len(parts[0]) + len(parts[1])) // 2]
        return "0x47cbeeb4" + of.word(places[0]) + of.word(kind) + of.word(places[1]) + of.word(places[2]) + "".join(parts)

    def put_up(self, **wrong):
        """Key number 1 sends that instruction, and the next block has it. What the chain says about it."""
        self.chain.sale, self.chain.copies = None, 0
        self.chain.money[self.buyer] = 10**18
        raw = self.signed(to=wrong.pop("to", "ab" * 20), value=wrong.pop("value", 0), data=self.passes(**wrong))
        sent = self.ask("eth_sendRawTransaction", raw)["result"]
        self.chain.new_block()
        return self.ask("eth_getTransactionReceipt", sent)["result"]

    def test_passes_are_made_only_by_who_may_publish_there(self):
        refused = self.put_up()
        self.assertEqual((refused["status"], refused["logs"], self.chain.sale), ("0x0", [], None))
        estimate = {"from": self.buyer, "to": "0x" + "ab" * 20, "value": "0x0", "data": self.passes()}
        self.assertIn("reverted", self.ask("eth_estimateGas", estimate)["error"]["message"])
        self.setUp()
        self.chain.makers.add(self.buyer)
        self.assertEqual(self.ask("eth_estimateGas", estimate)["result"], hex(self.of.GAS))
        made = self.put_up()
        sale = self.chain.sale
        self.assertEqual((made["status"], sale.seller, sale.price, sale.copies, self.chain.copies), ("0x1", self.buyer, self.PRICE, 3, 3))
        self.assertEqual(sale.name, "elastos-app:did:key:z/notes/metadata.json")
        named, terms = made["logs"]
        self.assertEqual(named["data"][:66], "0x" + self.of.word(7))
        self.assertEqual(terms["data"], "0x" + self.of.word(3) + self.of.word(self.PRICE) + self.of.word(0))
        # There is one pass for an app. A second instruction makes none.
        again = self.ask("eth_sendRawTransaction", self.signed(nonce=1, to="ab" * 20, value=0, data=self.passes(price=5)))["result"]
        self.chain.new_block()
        self.assertEqual((self.ask("eth_getTransactionReceipt", again)["result"]["status"], self.chain.sale.price), ("0x0", self.PRICE))

    def test_passes_that_are_not_made_as_home_makes_them_stop_the_test(self):
        for name, wrong in {"free": {"kind": 0}, "to sell on": {"kind": 2}, "in a token": {"token": 9}, "none": {"copies": 0},
                            "for somebody else": {"maker": "0x" + "77" * 20}}.items():
            with self.subTest(name):
                self.setUp()
                self.chain.makers.add(self.buyer)
                with self.assertRaises(AssertionError):
                    self.put_up(**wrong)
        self.setUp()
        self.chain.makers.add(self.buyer)
        self.assertEqual(self.put_up(value=1)["status"], "0x0")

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

    def test_a_block_that_comes_between_two_questions_of_one_look_is_no_wrong_question(self):
        """Home asks for the newest block and then about that one. The sale can be in the next, which has come meanwhile."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]), mock.patch("v3home.PAGES", (), create=True):
            five = importlib.import_module("path_parts").of_path(5)
        gateway, ledger = five["GATEWAY"], five["CONTRACT"]
        self.chain = self.of.market({"LocalChain": five["LocalChain"], "GATEWAY": gateway, "CONTRACT": ledger}, 7)
        for server in self.chain.servers:
            self.addCleanup(server.server_close)
            self.addCleanup(server.shutdown)
        self.chain.sale, self.chain.copies = types.SimpleNamespace(seller=self.seller, price=self.PRICE, copies=3, name="n"), 3
        self.chain.wallets, self.chain.money[self.buyer] = [self.buyer], 10**18

        def has_a_pass(block, wallet=self.buyer, item=7):
            asked = {"to": gateway, "data": five["LocalChain"].call(wallet, item)}
            return self.ask("eth_call", asked, {"blockHash": block, "requireCanonical": True}).get("result")
        before = self.ask("eth_getBlockByNumber", "latest", False)["result"]["hash"]
        sent = self.ask("eth_sendRawTransaction", self.signed(to=gateway[2:]))["result"]
        self.chain.new_block()
        after = self.chain.block["hash"]
        self.assertEqual(self.ask("eth_getTransactionReceipt", sent)["result"]["status"], "0x1")
        self.assertEqual([has_a_pass(block) for block in (before, after)], ["0x" + "0" * 64, "0x" + "1".zfill(64)])
        self.chain.new_block()  # nothing is sold in this one, and both know what they knew
        self.assertEqual([has_a_pass(block) for block in (before, after)], ["0x" + "0" * 64, "0x" + "1".zfill(64)])
        self.assertEqual(self.chain.wrong, [])
        # What a test changes belongs to the next block. The one before goes on saying what it said.
        own, lent = self.chain.block["hash"], ("0x" + "66" * 20, 7)
        self.chain.wallets.append(lent[0])
        self.chain.new_block(lambda: self.chain.holders.add(lent))
        during = self.chain.block["hash"]
        self.chain.new_block(lambda: self.chain.holders.discard(lent))
        self.assertEqual([int(has_a_pass(block, wallet=lent[0]), 16) for block in (own, during, self.chain.block["hash"])], [0, 1, 0])
        self.chain.gives(lent)
        self.chain.gives()
        self.assertEqual([int(has_a_pass(block, wallet=lent[0]), 16) for block in (*list(self.chain.past)[-2:], self.chain.block["hash"])], [0, 1, 0])
        for name in ("path-05-paid-content.py", "path-22-paid-app.py", "module_pass.py"):
            text = (SOURCE / name).read_text()
            loose = [line for line in text.splitlines() if re.search(r"\b(?!self)\w+\.holders(\.(add|discard)|, .* = | = )", line) and "new_block(" not in line]
            self.assertEqual(loose, [], f"{name} changes who has access outside a new block")
        self.assertIn("chain.new_block(lambda: chain.holders.discard(lent))", (SOURCE / "path-22-paid-app.py").read_text())
        # A block that was never there, and somebody whom nobody asks about, are wrong as before.
        self.assertIsNone(has_a_pass("0x" + "77" * 32))
        self.assertIsNone(has_a_pass(after, wallet="0x" + "77" * 20))
        self.assertEqual(len(self.chain.wrong), 2)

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


class FilmMarketTest(unittest.TestCase):
    """The chain of the buyer's journey sells several films and counts each payment once."""
    PRICE, LEDGER = 10**16, "0x" + "ab" * 20
    signed, ask = MarketTest.signed, MarketTest.ask

    def setUp(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            self.of, films = importlib.import_module("local_market"), importlib.import_module("film_market")

        class Chain:
            def __init__(self):
                self.holders, self.wrong, self.height = set(), [], 43
                self.new_block()

            def new_block(self):
                self.height += 1
                self.block = {"number": hex(self.height), "timestamp": hex(int(time.time())), "hash": f"0x{self.height:064x}"}

        self.chain = films.film_market({"LocalChain": Chain, "GATEWAY": "0x" + "01" * 20, "CONTRACT": self.LEDGER})
        self.one = "0x7e5f4552091a69125d5dfcb7b8c2659029395bdf"  # the address of key number 1
        self.chain.money[self.one] = 10**18
        self.chain.makers.add(self.one)

    def film(self, kid, folder="ipfs://folder"):
        of = self.of
        how = kid * 16 + "00" * 16 + of.word(64) + of.padded(folder.encode())
        parts = [of.padded((folder + "/metadata.json").encode()), of.padded(bytes.fromhex(how)),
                 of.padded(bytes.fromhex(of.word(3) + of.word(self.PRICE) + of.word(0)))]
        places = [128, 128 + len(parts[0]) // 2, 128 + (len(parts[0]) + len(parts[1])) // 2]
        return "0x47cbeeb4" + of.word(places[0]) + of.word(1) + of.word(places[1]) + of.word(places[2]) + "".join(parts)

    def send(self, **what):
        raw = self.signed(nonce=self.chain.payments(self.one), **what)
        sent = self.ask("eth_sendRawTransaction", raw)["result"]
        return self.ask("eth_getTransactionReceipt", sent)["result"]["status"]

    def buy(self, item):
        return "0xf7580ad9" + "".join(map(self.of.word, (self.one, self.LEDGER, item, 1, self.PRICE)))

    def rights(self, kid, where="latest"):
        data = "0x54d42821" + self.of.word(self.one) + kid * 16 + "00" * 16
        return self.ask("eth_call", {"to": "0x" + "01" * 20, "data": data}, where)

    def test_each_film_is_sold_for_one_payment(self):
        chain = self.chain
        self.assertEqual([self.send(to="ab" * 20, value=0, data=self.film(kid)) for kid in ("11", "22")], ["0x1", "0x1"])
        self.assertEqual(sorted(chain.films), [1, 2])
        before = chain.block["number"]
        self.assertEqual(self.send(data=self.buy(2)), "0x1")
        self.assertEqual((chain.payments(self.one), chain.holders, chain.wrong), (3, {(self.one, 2)}, []))
        self.assertEqual([int(self.rights(kid)["result"], 16) for kid in ("11", "22")], [0, 1])
        self.assertEqual(int(self.rights("22", before)["result"], 16), 0)
        self.assertEqual(self.rights("33")["error"]["code"], 3)
        self.assertEqual(self.send(data=self.buy(1), value=1), "0x0")
        self.assertEqual((chain.holders, len(chain.wrong)), ({(self.one, 2)}, 1))


class SellerUpdateTest(unittest.TestCase):
    """What the journey reads of a seller who listed a film and bought none."""

    def test_a_seller_without_purchases_and_without_a_setting(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            journey = importlib.import_module("buyer_update")
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            (data / "config.toml").write_text("public_metadata = false\n")
            (data / "protected-content/runtime-listings").mkdir(parents=True)
            (data / "protected-content/runtime-listings/a.json").write_text("{}")
            self.assertEqual((journey.purchases(data), journey.unset(data)), ([], True))
            (data / "protected-content/market-purchases/one").mkdir(parents=True)
            (data / "protected-content/market-purchases/one/b.json").write_text("{}")
            (data / "config.toml").write_text("protected_content = true\npublic_metadata = false\n")
            self.assertEqual((journey.purchases(data), journey.unset(data)), (["market-purchases/one/b.json"], False))
        ledger = "0x" + "ab" * 20
        film = types.SimpleNamespace(title="A", item=1, mint="m1")
        row = {"ledger": ledger, "token_id": "0x1", "mint_id": "m1", "access_state": "creator", "purchase_in_flight": False}
        catalog = {"policy": {"protected_content": True}, "capsules": [{"name": "creator"}, {"name": "elacity-player"}]}
        seller = types.SimpleNamespace(name="seller", journey=types.SimpleNamespace(five={"CONTRACT": ledger}),
                                       object=lambda *_: {"listings": [row]}, home=types.SimpleNamespace(ok=lambda _: catalog))
        self.assertIs(journey.listed(seller, film), row)
        self.assertEqual(journey.surface(seller), (True, ["creator", "elacity-player"]))
        row["access_state"] = "purchased"
        with self.assertRaisesRegex(ValueError, "film A is shown"):
            journey.listed(seller, film)

    def test_an_app_that_home_draws_and_one_with_a_tab(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            journey, v3home = importlib.import_module("buyer_update"), importlib.import_module("v3home")
        launches = {"wallet": {"attach_kind": "screen", "route": "", "app": "wallet", "run": "r", "app_token": "drawn"},
                    "earlier": {"route": "/apps/earlier/#home_token=page"}, "nothing": {"route": ""},
                    "elacity-player": {"destination": "tab", "target": "elacity-player", "route": "", "opening": "tab-1"}}
        asked, state = [], {"start": {"status": "pending", "visit": "v"}, "ready": {"status": "ready"}}

        def answer(value):
            return types.SimpleNamespace(status=200, json=value, text=json.dumps(value))

        def of_tab(path, body, token):
            asked.append((path, body, token))
            return answer(state[body["action"]])
        place = object.__new__(journey.Place)
        place.name, place.apps, place.journey = "buyer", {}, types.SimpleNamespace(v3home=v3home)
        place.home = types.SimpleNamespace(origin="http://localhost:1", app=of_tab,
                                           post=lambda _path, body: answer(launches[body["target"]]))
        self.assertEqual((place.app("wallet"), place.app("earlier"), asked), ("drawn", "page", []))
        self.assertEqual(place.app("elacity-player", mint_id="m"), "tab-1")
        tab = "/api/apps/home/tab"
        self.assertEqual(asked, [(tab, {"opening": "tab-1", "action": "start"}, "tab-1"),
                                 (tab, {"opening": "tab-1", "action": "ready", "visit": "v"}, "tab-1")])
        with self.assertRaisesRegex(ValueError, "nothing opens without a token"):
            place.app("nothing")
        state["ready"] = {"status": "ended"}
        with self.assertRaisesRegex(ValueError, "the tab of elacity-player is not ready"):
            place.app("elacity-player", mint_id="other")


class RealBrowserTest(unittest.TestCase):
    def test_without_an_image_of_browser_there_is_no_result(self):
        """real_browser.py opens a website in the real Browser. A release without its image proves nothing about it."""
        signed = {"vm_image": {"size": 28}}  # the size of the stand-in that a test release has
        for rows in ({}, {"browser-vm-image": {"platforms": {}}},
                     {"browser-vm-image": {"platforms": {name: signed for name in ("darwin-arm64", "linux-arm64", "linux-amd64")}}}):
            with tempfile.TemporaryDirectory() as folder:
                (Path(folder) / "components.json").write_text(json.dumps({"external": rows}))
                done = subprocess.run([sys.executable, str(SOURCE / "real_browser.py"), folder, "--bundle-cid", sys.executable],
                                      env=dict(os.environ, RUNNER_TEMP=folder), capture_output=True, text=True, timeout=60)
            self.assertEqual((done.returncode, done.stdout[:20]), (3, "NO RESULT: no image:"), done)

    def test_the_publisher_gives_a_release_out_of_its_own_store_and_the_person_finds_nothing_ready(self):
        module, home, root, _ = self.on_linux()
        store = root / "work/data/bin/ipfs-provider"
        store.parent.mkdir()
        store.write_text(f"""#!{sys.executable}
import json, os, sys
for line in sys.stdin:
    asked = json.loads(line)
    path = asked.get("path", "")
    assert os.environ["ELASTOS_DATA_DIR"] == {str(home.data)!r} and (not path or asked["pin"])
    print(json.dumps({{"status": "error"}} if "refused" in path else {{"status": "ok", "data": {{"cid": "of " + path}}}}), flush=True)
""")
        store.chmod(0o755)
        files = [root / name for name in ("image", "list")]
        self.assertEqual(module.stored(home, files), {file: f"of {file}" for file in files})
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            with self.assertRaisesRegex(Exception, "store did not take the release"):
                module.stored(home, [root / "refused", *files])
            person = mock.Mock(folder=root / "work/person", data=root / "work/person/data",
                               env=dict(os.environ, DATA=str(root / "work/person/data")))
            script = b'[ ! -e "$DATA" ] && [ "$WHERE" = here ] && mkdir "$DATA"\n'
            with mock.patch.object(module.urllib.request, "urlopen", lambda *_, **__: io.BytesIO(script)):
                source = {"ELASTOS_PUBLISHER_GATEWAY": "http://127.0.0.1:1", "WHERE": "here"}
                module.install(person, root / "work", source)
                self.assertTrue(person.data.is_dir())
                with self.assertRaisesRegex(module.NoResult, "was there before the installer"):
                    module.install(person, root / "work", source)

    # The helper that `elastos setup --browser` leaves for root, as far as the test meets it.
    HELPER = """import os, pwd, sys
from pathlib import Path
here, states = Path(__file__), Path(STATES)
mine = states / f"{os.getuid()}.json"
if sys.argv[1] == "check":
    sys.exit(not (states / "ready").exists())
assert sys.argv[1:] == ["remove", "--user", pwd.getpwuid(os.getuid()).pw_name], sys.argv
print("Continue? [y/N] ")
if input() != "y" or (states / "busy").exists():
    sys.exit("Close Browser sessions first")
mine.unlink()
if not list(states.glob("*.json")):
    here.unlink()
"""

    def on_linux(self, setup=None):
        """real_browser.py with a small Linux computer around it: (the module, a Home, what lies on the computer)."""
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        root = Path(folder.name).resolve()
        for name in ("states", "root", "bin", "work/person", "work/data/scripts"):
            (root / name).mkdir(parents=True)
        spec = importlib.util.spec_from_file_location("real_browser", SOURCE / "real_browser.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        helper, new = root / "root/helper.py", self.HELPER.replace("STATES", repr(str(root / "states")))
        (root / "work/data/scripts/helper.py").write_text(new)
        (root / "kvm").touch()
        for name, text in {"sudo": '[ "$1" != -n ] || shift\nexec "$@"\n', "elastos": setup or (
                'printf "Continue? [y/N] "; read -r yes; [ "$yes" = y ] || exit 1\n'
                f'cp "{root}/work/data/scripts/helper.py" "{helper}"\n'
                f'[ -e "{root}/states/ready" ] || echo {{}} > "{root}/states/{os.getuid()}.json"\n')}.items():
            (root / "bin" / name).write_text("#!/bin/bash\n" + text)
            (root / "bin" / name).chmod(0o755)
        changes = {"HELPER": helper, "STATE": root / "states", "KVM": root / "kvm"}
        for one in (mock.patch.multiple(module, **changes), mock.patch.object(module.sys, "platform", "linux"),
                    mock.patch.object(module.time, "sleep"), mock.patch.object(module.signal, "signal"),
                    mock.patch.dict(os.environ, {"PATH": f"{root}/bin:{os.environ['PATH']}", "USER": "somebody-else"})):
            one.start()
            self.addCleanup(one.stop)
        home = mock.Mock(folder=root / "work/person", data=root / "work/data", elastos=root / "bin/elastos", env=dict(os.environ))

        def lies_there():
            return {path.name: (path.read_text(), path.stat().st_mode & 0o777)
                    for path in (*(root / "states").iterdir(), *(root / "root").iterdir())}
        return module, home, root, lies_there

    def test_the_computer_is_as_before_after_a_test_on_linux(self):
        mine = f"{os.getuid()}.json"
        for before in ({}, {"root/helper.py": "of another release", "states/7.json": "of another person"},
                       {"root/helper.py": "of another release", f"states/{mine}": "of this person", "states/ready": ""}):
            with self.subTest(before):
                module, home, root, lies_there = self.on_linux()
                for name, text in before.items():
                    (root / name).write_text(text)
                    (root / name).chmod(0o640)
                was, left = lies_there(), []
                with module.host_access(home, left):
                    self.assertIn("states/" + mine if "states/ready" not in before else "root/helper.py",
                                  {f"{path.parent.name}/{path.name}" for path in root.glob("*/*")})
                    self.assertNotEqual(lies_there(), was)
                self.assertEqual((lies_there(), left), (was, []))
                # Browser fails: the computer is put back too, and the failure is what counts.
                with self.assertRaisesRegex(AssertionError, "no website"), module.host_access(home, left):
                    raise AssertionError("no website")
                self.assertEqual((lies_there(), left), (was, []))

    def test_what_lies_beside_the_helper_stays_as_it_was(self):
        for text, mode in (("of another release", 0o755), (None, 0o755)):  # another helper, and the same one with another mode
            with self.subTest(text):
                module, home, root, lies_there = self.on_linux()
                helper = root / "root/helper.py"
                helper.write_text(text or (root / "work/data/scripts/helper.py").read_text())
                helper.chmod(mode)
                helper.with_suffix(".before").write_text("somebody's own copy")
                (root / "states/7.json").write_text("of another person")  # so the helper stays when the connection goes
                was, left = lies_there(), []
                with module.host_access(home, left):
                    helper.chmod(0o644)  # as the setup leaves it
                self.assertEqual((lies_there(), left), (was, []))
        # The disk is full: nothing half written stays, and it is said.
        (root / "bin/cp").write_text('#!/bin/bash\ncase "$1" in *helper-before.py) echo half > "$2"; echo no space >&2; exit 1; esac\nexec /bin/cp "$@"\n')
        (root / "bin/cp").chmod(0o755)
        helper.write_text("of another release")
        with module.host_access(home, left):
            pass
        self.assertEqual(set(lies_there()), set(was))
        self.assertRegex(left[0], "another one than before .no space.")

    def test_who_ends_the_test_in_the_middle_of_the_setup_finds_the_computer_as_it_was(self):
        """The setup and what it runs as root have ended before the computer is put back, and the end is told."""
        for how in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
            with self.subTest(how), tempfile.TemporaryDirectory() as folder:
                # The part of root goes on for a moment after its terminal has gone, and writes then.
                *_, root, _ = self.on_linux(
                    'printf "Continue? [y/N] "; read -r yes; here=$(dirname "$0")/..\n'
                    f'state="$here/states/{os.getuid()}.json"\n'
                    'cp "$here/work/data/scripts/helper.py" "$here/root/helper.py"\n'
                    '/bin/bash -c \'trap "" HUP INT; echo $$ > "$1/root-part"; for i in 1 2 3; do sleep 1; echo {} > "$2"; done\' - "$here" "$state" &\n'
                    'wait\n')
                one = root / "one.py"
                one.write_text(f"""import importlib.util, sys
from pathlib import Path
from unittest import mock
sys.path.insert(0, {str(SOURCE)!r})
spec = importlib.util.spec_from_file_location("real_browser", {str(SOURCE / "real_browser.py")!r})
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
import v3home
root = Path({str(root)!r})
module.HELPER, module.STATE, module.KVM = root / "root/helper.py", root / "states", root / "kvm"
module.image_of = lambda *_: {{}}
module.publish = module.seed = module.install = mock.Mock()
module.new_home = lambda work: mock.Mock(folder=root / "work/person", data=root / "work/data", elastos=root / "bin/elastos", env=dict(module.os.environ))
sys.platform = "linux"
v3home.Home = mock.Mock()
sys.argv = ["real_browser.py", {folder!r}, "--bundle-cid", sys.executable, "--work", {folder!r} + "/work"]
module.main()
""")
                (Path(folder) / "artifacts").mkdir()
                (Path(folder) / "artifacts/elastos-aarch64-linux").touch()
                test = subprocess.Popen([sys.executable, str(one)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                                        env=dict(os.environ, RUNNER_TEMP=folder))
                self.addCleanup(test.stdout.close)
                self.addCleanup(lambda test=test: test.poll() is None and test.kill())
                deadline = time.monotonic() + 30
                while not (root / "root-part").exists():
                    self.assertTrue(test.poll() is None and time.monotonic() < deadline, "the setup did not start")
                    REAL_SLEEP(0.05)
                test.send_signal(how)
                REAL_SLEEP(0.3)
                test.send_signal(how)  # an impatient person
                said, _ = test.communicate(timeout=60)
                REAL_SLEEP(1.5)
                self.assertEqual((list((root / "states").iterdir()), list((root / "root").iterdir())), ([], []), said)
                self.assertRegex(said, "^NO RESULT: the test was ended by a signal")
                self.assertEqual(test.returncode, 3)

    def test_a_setup_that_still_runs_is_told(self):
        module, home, root, _ = self.on_linux("trap '' HUP; (exec /bin/sleep 20) & echo $! > \"$(dirname \"$0\")/../part\"; wait")
        left = []
        with mock.patch.object(module, "ROOT_PART_ENDS", 1):
            module.run_setup(home, 1, left)
        os.kill(int((root / "part").read_text()), signal.SIGKILL)
        self.assertRegex(left[0], "`elastos setup --browser` still runs")

    def test_a_computer_that_could_not_be_put_back_is_left_alone(self):
        module, home, root, lies_there = self.on_linux()
        (root / "states" / f"{os.getuid()}.json").write_text("for the Browser of another release")
        was = lies_there()
        with self.assertRaisesRegex(module.NoResult, "another release"), module.host_access(home, []):
            self.fail("nothing may be set up here")
        self.assertEqual(lies_there(), was)

    def test_what_stays_on_the_computer_is_said_and_is_no_pass(self):
        module, home, root, _ = self.on_linux()
        left = []
        with module.host_access(home, left):
            (root / "states/busy").touch()
        self.assertEqual(len(left), 1)
        self.assertRegex(left[0], "Browser's private connection is still there .Close Browser sessions first.. Take it away with: sudo ")
        home.stop.assert_called()

        def one(work, name, *_):
            (work / name).mkdir(parents=True)
            return work / name
        for state, look in (("NO RESULT", mock.Mock()), ("FAIL", mock.Mock(side_effect=AssertionError("no website")))):
            with tempfile.TemporaryDirectory() as folder:
                artifacts = one(Path(folder), "artifacts")
                (artifacts / "elastos-aarch64-linux").touch()

                @contextlib.contextmanager
                def access(_home, left):
                    try:
                        yield
                    finally:
                        left.append("the connection stays")
                said = io.StringIO()
                parts = dict.fromkeys(("publish", "seed", "install"), mock.Mock())
                with mock.patch.multiple(module, image_of=mock.Mock(return_value={}), host_access=access, look=look,
                                         new_home=mock.Mock(), **parts), contextlib.redirect_stdout(said), \
                        mock.patch.object(sys, "path", [str(SOURCE), *sys.path]), mock.patch.object(module.signal, "signal"), \
                        mock.patch.object(sys, "argv", ["real_browser.py", folder, "--bundle-cid", sys.executable,
                                                        "--work", str(one(Path(folder), "work"))]), \
                        mock.patch("v3home.HOMES", [], create=True), mock.patch("v3home.Home", create=True), \
                        self.assertRaises(SystemExit) as ended:
                    module.main()
            self.assertTrue(said.getvalue().startswith(f"{state}: This computer is not as it was before the test: the connection stays"),
                            said.getvalue())
            self.assertEqual(ended.exception.code, 3 if state == "NO RESULT" else 1)

    def test_a_setup_that_does_not_end_is_ended(self):
        module, home, *_ = self.on_linux("echo waits; exec /bin/sleep 60")
        started = time.monotonic()
        left = []
        ended, told = module.run_setup(home, 1, left)
        self.assertEqual(left, [])
        self.assertLess(time.monotonic() - started, 30)
        self.assertEqual((ended, "did not end within 1 seconds" in told, "waits" in told), (-9, True, True), told)


class SharingTest(unittest.TestCase):
    def test_path_18_waits_for_the_named_model_after_a_late_or_failed_request(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]), mock.patch("v3home.PAGES", ()):
            sharing = importlib.import_module("path_parts").of_path(18)["Sharing"]
        see, again, ask = "See the AI models", "Look again", "Ask for: Engine box"
        for message, retry in (("Bob's Home has not answered yet, or names no model for you.", again),
                               ("The request did not reach this person's Home. Try again when it is on.", see),
                               ("Home could not do this. Try again.", see)):
            with self.subTest(message=message):
                app, pressed = object.__new__(sharing), []
                app.home = types.SimpleNamespace(until=lambda sign, seconds: any(sign() for _ in range(6)))
                app.did = lambda event: pressed.append(event["pressed"])
                expected = [see, retry, again] if retry == again else [see, retry]

                def screen(text):
                    buttons = [see, again] + ([ask] if pressed == expected else [])
                    elements = {name: {"body": {"button": {"label": name, "enabled": "One moment" not in text}}}
                                for name in buttons}
                    app.windows = {0: {"title": text, "elements": elements, "rows": {}}}

                # The first refresh clears the message even if the list is still empty.
                screens = iter(["One moment… " + message, message])
                screen("")
                app.look = lambda: screen(next(screens, ""))
                self.assertEqual(app.request_button("AI model"), ask)
                self.assertEqual(pressed, expected)


class LibraryRowsTest(unittest.TestCase):
    def test_a_list_that_changes_while_its_rows_are_asked_for_is_read_in_its_new_version(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            library_app = importlib.import_module("library_app")
        app, asked = object.__new__(library_app.Library), []
        app.home = types.SimpleNamespace(until=lambda sign, seconds: any(sign() for _ in range(6)))
        app.after, app.questions, app.notices, app.run, app.token = 0, [], [], "run", "token"
        rows = {"files": {"version": 63, "total": 1}}
        app.windows = {}

        def ask(part, body=None, **query):
            if part == "say":
                version = body[0]["did"]["what"]["rows_wanted"][1]
                asked.append(version)
                rows["files"]["version"] = 64  # a file came at this moment
                if version != 64:
                    return types.SimpleNamespace(status=200, json=[{"refused": {"why": "conflict"}}])
                rows["came"] = {"files": {"version": 64, "rows": [[0, {"cells": [[{"text": "new.txt"}]]}]]}}
                return types.SimpleNamespace(status=200, json=[{"ok": None}])
            kept = rows.get("came", {})
            return types.SimpleNamespace(status=200, json={"revision": 1, "windows": [{"id": 0, "order": ["files"], "elements": [
                {"id": "files", "body": {"rows": {"version": rows["files"]["version"], "total": 1}}}], "rows": kept}]})

        app.ask = ask
        self.assertEqual(app.names(), ["new.txt"])
        self.assertEqual(asked, [63, 64])

    def test_a_list_that_comes_after_the_words_is_waited_for(self):
        """Library says "Made" in one drawing and has the new list in the next. A press on a row of a list that came meanwhile
        waits in Home until the page has asked for the new rows."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            library_app = importlib.import_module("library_app")

        def person(comes, files=("a.txt", "Inside")):
            app, state = object.__new__(library_app.Library), {"looks": 0, "given": {1}, "held": None, "did": []}
            app.home = types.SimpleNamespace(until=lambda sign, seconds=600: any(sign() for _ in range(12)))
            app.after, app.questions, app.notices, app.run, app.token, app.windows = 0, [], [], "run", "token", {}

            def ask(part, body=None, **query):
                version = 2 if state["looks"] >= comes else 1
                if part == "say":
                    (how, what), = body[0]["did"]["what"].items()
                    if how == "rows_wanted":
                        state["given"].add(what[1])
                        if state["held"]:
                            state["did"].append(state["held"])
                    elif version in state["given"]:
                        state["did"].append(what)
                    else:
                        state["held"] = what
                    return types.SimpleNamespace(status=200, json=[{"ok": {}}])
                state["looks"] += 1
                names = files if version == 2 else files[:1]
                rows = {"files": {"version": version, "rows": [[at, {"key": name, "cells": [[{"text": name}]]}] for at, name in
                                                               enumerate(names)]}} if version in state["given"] else {}
                return types.SimpleNamespace(status=200, json={"revision": 1, "windows": [{"id": 0, "order": ["files"], "elements": [
                    {"id": "files", "body": {"rows": {"version": version, "total": len(names)}}}], "rows": rows}]})
            app.ask = ask
            app.look()
            return app, state

        self.assertEqual(person(5)[0].row("Inside"), "Inside")
        with self.assertRaisesRegex(AssertionError, "never.txt is not among"):
            person(5)[0].row("never.txt")
        app, state = person(1)  # the new list is there, and its rows were not asked for yet
        app.did({"row_pressed": ["files", "a.txt", "i-share"]})
        self.assertEqual(state["did"], [["files", "a.txt", "i-share"]], "the press waits in Home for ever")

    def test_a_folder_that_did_not_come_is_no_empty_one(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            library_app = importlib.import_module("library_app")

        def person(files, trouble=None):
            app = object.__new__(library_app.Library)
            app.home = types.SimpleNamespace(until=lambda sign, seconds=600: any(sign() for _ in range(3)))
            app.after, app.questions, app.notices, app.run, app.token, app.windows = 0, [], [], "run", "token", {}
            elements = [{"id": "files", "body": {"rows": {"version": 1, "total": len(files), "empty": "Nothing to show."}}}]
            if trouble:
                elements.append({"id": "trouble", "body": {"status": {"text": trouble}}})
            rows = [[at, {"key": name, "cells": [[{"text": name}]]}] for at, name in enumerate(files)]
            view = {"revision": 1, "windows": [{"id": 0, "order": [it["id"] for it in elements], "elements": elements,
                                                "rows": {"files": {"version": 1, "rows": rows}}}]}
            app.ask = lambda part, body=None, **query: types.SimpleNamespace(status=200, json=view)
            return app

        self.assertEqual(person(["Mine", "notes.md"]).holds("Mine"), ["Mine", "notes.md"])
        person([]).shows()
        gone = "This folder is no longer there."
        with self.assertRaisesRegex(AssertionError, gone):
            person([], gone).holds("Mine")
        with self.assertRaisesRegex(AssertionError, gone):
            person(["Mine"], gone).holds("Mine")
        with self.assertRaisesRegex(AssertionError, "only .'other'."):
            person(["other"]).holds("Mine")
        with self.assertRaisesRegex(library_app.NoResult, gone):
            person([], gone).shows()


class ChatRowsTest(unittest.TestCase):
    def test_a_message_that_arrives_under_the_hand_is_pressed_again_and_no_other_refusal_is_forgiven(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            chat_app = importlib.import_module("chat_app")
        changed = {"why": "conflict", "said": "this has changed since you saw it"}
        gone = {"why": "conflict", "said": "this is no longer on the screen"}

        def person(refusals):
            app, pressed = object.__new__(chat_app.Chat), []
            app.home = types.SimpleNamespace(until=lambda sign, seconds: any(sign() for _ in range(3)))
            app.window, app.elements, app.rows, app.after, app.last, state = 0, {}, {}, 0, "", {"revision": 1}

            def ask(part, body=None, query=""):
                if part == "say":
                    did = body[0]["did"]
                    pressed.append((did["seen"], did["what"]))
                    if len(pressed) <= len(refusals):
                        state["revision"] += 1  # the mark of the message changes at this moment
                        return types.SimpleNamespace(status=200, json=[{"refused": refusals[len(pressed) - 1]}])
                    return types.SimpleNamespace(status=200, json=[{"ok": None}])
                row = {"key": "k", "cells": [[{"text": "Bread"}]]}
                lists = {name: {"version": 1, "rows": [[0, row]]} for name in ("messages-4", "chats")}
                elements = [{"id": name, "body": {"rows": {"version": 1, "total": 1}}} for name in lists]
                elements.append({"id": "text", "body": "text"})
                return types.SimpleNamespace(status=200, json={"revision": state["revision"], "windows": [
                    {"id": 0, "order": [it["id"] for it in elements], "elements": elements, "rows": lists}]})

            app.ask = ask
            return app, pressed

        for act, what in ((lambda app: app.row("messages", "Bread", "arrival"), {"row_pressed": ["messages-4", "k", "arrival"]}),
                          (lambda app: app.open("Bread"), {"row_opened": ["chats", "k"]})):
            app, pressed = person([changed])
            act(app)
            self.assertEqual(pressed, [(1, what), (2, what)])
            app, pressed = person([gone])
            with self.assertRaisesRegex(AssertionError, "no longer on the screen"):
                act(app)
            self.assertEqual(len(pressed), 1)
            with self.assertRaisesRegex(chat_app.NoResult, "never stood still"):
                act(person([changed] * 100)[0])


class TableTest(unittest.TestCase):
    TESTED = {"bundle_cid": "bafybei" + "a" * 52, "component_sha256": "a" * 64}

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

    def trying(self, files, *options, seconds=60, extra=None):
        """The command that tries these test files, and its settings."""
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
        return [sys.executable, str(self.run_py), "--tests", str(self.tests), "--out", str(self.root / "out"),
                "--private", str(self.private), *options], env

    def table(self, files, *options, seconds=60, extra=None):
        command, env = self.trying(files, *options, seconds=seconds, extra=extra)
        # What the runner says goes to a file, so that a test can wait for it while the runner still runs.
        with (self.root / "said").open("w") as said:
            done = subprocess.run(command, env=env, stdout=subprocess.PIPE, stderr=said, text=True)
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
        self.assertEqual(len({row["path"] for row in rows.values()}), 35)  # paths 1 to 34 and PERF-1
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

    def test_what_a_path_saw_can_be_read_while_the_run_goes_on(self):
        """A whole run takes hours, and a fault of an early path is looked at when it is known."""
        _, rows, _ = self.table({
            "path-04-a.py": USE + 'with Case("CC-4") as c:\n with c.check("CC-4"): assert False, "wrong name"\n',
            "path-05-a.py": USE + 'with Case("PAID-1") as c:\n with c.check("PAID-1"):\n'
                                  f'  said = open({str(self.private)!r}).read()\n'
                                  '  raise NotConnected("wrong name" in said and "the run goes on" in said and "seen early")\n'})
        self.assertEqual(rows["CC-4"]["state"], "FAIL")
        said = self.private.read_text()
        self.assertIn("seen early", said)
        self.assertNotIn("the run goes on", said)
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

    def test_bus2_reports_the_answer_and_the_open_app_limit(self):
        path = ast.parse((SOURCE / "path-09-messages-and-web.py").read_text())
        journey = next(f for f in path.body if isinstance(f, ast.FunctionDef) and f.name == "messages_to_people")
        result = journey.body[-1]
        self.assertIsInstance(result, ast.Return)
        report = "".join(part.value for part in result.value.values if isinstance(part, ast.Constant))
        self.assertIn("asks a contact's open app a question and gets its answer", report)
        self.assertIn("a closed app cannot answer", report)
        self.assertNotIn("does not exist in this version", report)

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
                self.assertIn(f"- **{check}:** {sentence} **Missing for v3:** ", matrix)
                self.assertIn(f"- {check}: {sentence}", listed)
                self.assertTrue(run.LIMITS[check].startswith(run.PROMISES[check]), run.LIMITS[check])
                title = ast.get_docstring(ast.parse((HERE / "v3-acceptance" / name).read_text()))
                self.assertIn(sentence, " ".join(title.split()))
        # The interfaces that BUS-1 counts are the ones that an app can name.
        packages = {path.name.rsplit("-", 1)[0] for path in (HERE.parent / "elastos/wit/packages").iterdir()}
        # home-view is the desktop's, between Home and its own program: no app can name it.
        self.assertEqual(packages - {"home-view"}, {"core", "ui", "modules", "messaging", "webspace", "carrier", "commands", "access"},
                         "read the sentence of BUS-1 again")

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

    def test_every_home_has_the_apps_of_a_release_whatever_lies_in_the_tree(self):
        """A program that an earlier walk built beside its source was in some test Homes and not in others, by the order of
        the walks, and nobody knew from which source it was."""
        homes, tree = self.helper("v3home"), self.root / "apps"
        for name, card in {"home": {"execution": "web-projection", "entrypoint": "browser/index.html"},
                           "system": {"execution": "component", "entrypoint": "system.component.wasm"}}.items():
            (tree / "capsules" / name).mkdir(parents=True)
            (tree / "capsules" / name / "capsule.json").write_text(json.dumps(card))
        (tree / "components.json").write_text(json.dumps({"external": dict.fromkeys(("home", "system", "inbox"), {})}))
        (tree / "rust-toolchain.toml").write_text("")
        program = "system.component.wasm"
        packs = []

        def pack(home, names):
            packs.append(tuple(names))
            for name in names:
                self.assertFalse((home.data / "capsules" / name).exists(), name)
                (home.data / "capsules" / name).mkdir()
                (home.data / "capsules" / name / program).write_text("of the release")

        def own(home):
            (home.data / "capsules/system" / program).write_text("of this test")
        with mock.patch.dict(os.environ, V3_BIN=str(self.root)), mock.patch.object(homes, "ROOT", tree), \
                mock.patch.object(homes, "PAGES", ("home", "system", "inbox")), mock.patch.object(homes, "PERSON", False), \
                mock.patch.object(homes.Home, "platform_key", return_value="linux-arm64"), \
                mock.patch.object(homes.Home, "sign_release"), \
                mock.patch.dict(sys.modules, release_apps=mock.Mock(install=pack), terminal_view=mock.Mock()):
            for left in (False, True):
                if left:
                    (tree / "capsules/system" / program).write_text("left by another walk")
                for edit, packed, text in ((None, ("system", "inbox"), "of the release"), (own, ("inbox",), "of this test")):
                    with self.subTest(left=left, edit=bool(edit)):
                        home = homes.Home(self.root / f"home-{left}-{bool(edit)}").install(edit)
                        self.assertEqual(packs.pop(), packed)
                        self.assertEqual((home.data / "capsules/system" / program).read_text(), text)
                        self.assertTrue((home.data / "capsules/home/capsule.json").is_file())

    def test_a_red_row_keeps_what_its_homes_warned_of_and_a_green_one_needs_none(self):
        logs = """
  import v3home
  home = c.homes[0]
  for place, words in {"home.log": "INFO all is well\\n2026 \x1b[33m WARN\x1b[0m the System app did not start\\n",
                       str(home.data / "logs/runtime.log"): "ERROR the box is shut\\n"}.items():
      file = home.folder / place
      file.parent.mkdir(parents=True, exist_ok=True); file.write_text(words)
"""
        for ending, state, kept in (('assert False, "wrong"', "FAIL", True), ('raise TimeoutError("slow")', "NO RESULT", True),
                                    ('proven("fine")', "PASS", False)):
            with self.subTest(state):
                got, private, _, done = self.one(RAN + logs + f"  {ending}\n")
                self.assertEqual(got, state, private)
                for words in ("WARN the System app did not start", "ERROR the box is shut"):
                    self.assertEqual(words in private, kept, private)
                    self.assertNotIn(words, done.stdout + done.stderr)
                self.assertNotIn("all is well", private)

    def test_a_tree_without_a_record_in_git_is_said_before_the_build(self):
        """Path 21 ran for minutes and then had no result, because only git knows which files Browser's image is made of."""
        run, bare = self.helper("run"), self.root / "bare"
        tree = self.root / "tree"
        (tree / "components.json").write_text("{}")
        self.save()
        shutil.copytree(tree, bare, ignore=shutil.ignore_patterns(".git"))
        module = self.root / "playwright.js"
        module.touch()
        with mock.patch.dict(os.environ, V3_START="home", ELASTOS_PLAYWRIGHT_MODULE=str(module)), \
                mock.patch.object(run, "node_program", return_value="node"):
            for name in ("CI", "GIT_DIR", "GIT_WORK_TREE"):
                os.environ.pop(name, None)
            self.assertEqual([run.ready(place, [number]) for place in (tree, bare) for number in (13, 21, 32, 34)],
                             [0, 0, 0, 0, 0, 2, 2, 2])
            with mock.patch.dict(os.environ, GIT_DIR=str(tree / ".git")):  # the lab's copy has its record beside it
                self.assertEqual(run.ready(bare, [21]), 0)
        # The list itself says it in words, and with the record beside it it is the same list.
        recipe = "browser-vm-image-inputs.py"
        guest = runpy.run_path(str(HERE / recipe))
        copy = self.root / "copy"
        for name in guest["REQUIRED_FILES"]:
            (copy / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(HERE.parent / name, copy / name)
        with mock.patch.dict(os.environ, GIT_CEILING_DIRECTORIES=str(self.root)):
            with self.assertRaisesRegex(ValueError, "no record of this source here"):
                guest["identity"](copy)
            self.git("init", "-q", tree=copy)
            self.save(copy)
            listed = guest["identity"](copy)
            record = (copy / ".git").rename(self.root / "record")
            homes = self.helper("v3home")
            with mock.patch.dict(os.environ, V3_GIT_DIR=str(record)), mock.patch.object(homes, "ROOT", copy):
                os.environ.update(homes.with_git({}))
                self.assertEqual(guest["identity"](copy), listed)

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

    def test_a_record_without_contents_still_knows_every_link(self):
        tree, passes, sent = self.root / "tree", RAN + 'proven("fine")\n', self.root / "sent"
        (tree / "real").mkdir()
        (tree / "real/a").write_text("a")
        (tree / "link").symlink_to("real")
        commit = self.save()
        # A local run uses git's record of the one commit, without the contents of any file.
        pack = subprocess.run(["git", "-C", str(tree), "pack-objects", "--revs", "--filter=blob:none", "--shallow", "--stdout", "-q"],
                              input=f"--shallow {commit}\n{commit}\n".encode(), check=True, capture_output=True).stdout
        shutil.copytree(tree, sent, symlinks=True, ignore=shutil.ignore_patterns(".git"))
        self.git("init", "-q", tree=sent)
        (sent / ".git/shallow").write_text(commit + "\n")
        subprocess.run(["git", "-C", str(sent), "index-pack", "--stdin"], input=pack, check=True, capture_output=True)
        self.git("update-ref", "--no-deref", "HEAD", commit, tree=sent)
        self.git("read-tree", "HEAD", tree=sent)
        self.assertEqual(self.git("status", "--porcelain", tree=sent), "M link")  # what git itself says
        said = lambda: self.one(passes, extra={"V3_TREE": str(sent)})[2]
        self.assertEqual((said()["commit"], said()["passed"]), (commit, ["CC-4"]))
        # Another target, a folder in the place of the link, and a changed file beside a good link are still seen.
        for change in (lambda: (sent / "link").symlink_to("real/a"), lambda: shutil.copytree(sent / "real", sent / "link"),
                       lambda: ((sent / "link").symlink_to("real"), (sent / "real/a").write_text("b"))):
            (sent / "link").unlink()
            change()
            self.assertEqual((said()["commit"], said()["passed"]), (commit + "-dirty", []))
            if (sent / "link").is_dir() and not (sent / "link").is_symlink():
                shutil.rmtree(sent / "link")
                (sent / "link").symlink_to("real")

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
                self.assertEqual(self.one(LAUNCHER.format(shown=shown, opened=opened, before=[]))[0], state)
        # Home may still start the app's service, and says "Try again". Any other refusal is one.
        for before, state in ((["service_not_running"] * 2, "PASS"), (["service_not_running", "service_missing"], "FAIL"),
                              (["capability_denied"], "FAIL")):
            with self.subTest(before):
                self.assertEqual(self.one(LAUNCHER.format(shown=[app], opened=good, before=before))[0], state)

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

    def test_a_run_that_built_ahead_makes_nothing_again(self):
        """Cargo makes the program again when the worker that it carries has another name or a newer file. So both stay
        the same for each run, and only another worker, or none, changes what the program gets."""
        tree, target, tools = self.root / "tree", self.root / "target", self.root / "tools"
        for folder in (tree / "elastos", tools):
            folder.mkdir(parents=True)
        (tree / "components.json").write_text('{"external": {}}')
        self.save()
        worker, seen = self.root / "worker", self.root / "seen"
        (tools / "cargo").write_text("""#!/bin/sh
case "$*" in *elastos-server*) name=elastos ;; *component-worker*) name=elastos-component-worker ;; *) name=bundle-cid ;; esac
mkdir -p "$CARGO_TARGET_DIR/release"; file="$CARGO_TARGET_DIR/release/$name"; rm -f "$file"
if [ $name = elastos ]; then
  python3 -c 'import os, sys; p = sys.argv[1]; s = os.path.isfile(p) and os.stat(p); print(p, *((s.st_ino, s.st_mtime_ns, open(p).read()) if s else ()))' "$ELASTOS_PREVIEW_WORKER" >> "$SEEN"
elif [ $name = elastos-component-worker ]; then [ -f "$WORKER" ] || exit 0; fi
if [ $name = elastos-component-worker ]; then cp "$WORKER" "$file"; else echo program > "$file"; fi
echo '{"reason":"compiler-artifact","target":{"name":"'$name'"},"executable":"'$file'"}'
""")
        (tools / "cargo").chmod(0o755)
        env = dict(os.environ, PATH=f"{tools}:{os.environ['PATH']}", CARGO_TARGET_DIR=str(target), RUNNER_TEMP=str(self.root),
                   WORKER=str(worker), SEEN=str(seen))
        for name in ("GITHUB_STEP_SUMMARY", "CI", "GITHUB_ACTIONS", "V3_COMMIT", "V3_BUILT", "V3_BIN", "V3_TREE"):
            env.pop(name, None)

        def got():
            """What the program would carry: the worker's place, file, time and words."""
            seen.write_text("")
            done = subprocess.run([str(self.run_py.parent.parent / "v3-installed-binary-acceptance.sh"), "--tree", str(tree),
                                   "--build-only", "--path", "4"], env=env, capture_output=True, text=True)
            self.assertEqual(done.returncode, 0, done.stderr)
            line, = seen.read_text().splitlines()
            return line.split()
        worker.write_text("first")
        ahead = got()
        self.assertEqual(ahead[3], "first")
        self.assertEqual(got(), ahead)
        worker.write_text("second")
        later = got()
        self.assertEqual((later[0], later[3]), (ahead[0], "second"))
        worker.unlink()
        self.assertEqual(got(), [ahead[0]])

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

    def test_a_browser_step_without_node_or_library_is_never_a_pass(self):
        """The function of each path that starts the browser, taken out of its file and run with nothing beside it."""
        steps = {2: ("page_clicks.py", "click_through", 3),
                 8: ("path-08-lock-and-keys.py", "on_the_page", 1), 9: ("path-09-messages-and-web.py", "in_a_browser", 3),
                 11: ("app_journey.py", "in_browser", 4), 13: ("path-13-published-apps.py", "click_through", 2),
                 15: ("path-15-files-and-images.py", "browser", 2), 16: ("path-16-documents-and-archives.py", "browser", 2),
                 17: ("people_app.py", "in_browser", 4), 18: ("page_clicks.py", "click_through", 3),
                 19: ("path-19-wallet-browser-games-and-views.py", "browser", 2),
                 20: ("page_clicks.py", "click_through", 3),
                 **dict.fromkeys((21, 22, 23, 24), ("journey.py", "browser", 2)),  # they share one
                 25: ("path-25-sealed-marketplace.py", "clicks", 3), 26: ("large_screen.py", "in_a_browser", 4),
                 28: ("path-28-sealed-assistant.py", "in_browser", 3), 30: ("page_clicks.py", "click_through", 3),
                 **dict.fromkeys((32, 33), ("large_screen.py", "in_a_browser", 4)),
                 34: ("path-34-developer-pages.py", "public_pages", 1)}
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
            home = mock.MagicMock(folder=self.root / f"files-{number}", env={}, **{"passkey.count": 0, "passkey.id": b"id"})
            given = [home, *[mock.MagicMock(home=home) for _ in range(words - 1)]]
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

    def test_path_16_keeps_the_records_of_the_apps_that_were_laid_out_before(self):
        """Library and Inbox are sealed apps now. Home opens them only with their record, which Documents joins. Installing
        writes it (terminal_view.record), and path 16 writes none of its own over it."""
        self.assertNotIn("install-cids", (SOURCE / "path-16-documents-and-archives.py").read_text())
        name = "terminal_view.py"
        code = ast.parse((SOURCE / name).read_text())
        code.body = [part for part in code.body if isinstance(part, ast.FunctionDef) and part.name == "record"]
        space = dict(VIEW="terminal", json=json, os=os, Path=Path,
                     subprocess=mock.Mock(run=lambda *_, **__: mock.Mock(stdout="documents-record\n")))
        exec(compile(code, name, "exec"), space)
        home = mock.Mock(data=self.root / "data")
        capsules = home.data / "capsules"
        (capsules / "documents").mkdir(parents=True)
        library = str((capsules / "library").resolve())
        (capsules / "install-cids.json").write_text(json.dumps({library: "library-record"}))
        with mock.patch.dict(os.environ, V3_BIN=str(self.root)):
            space["record"](home, "documents")
        self.assertEqual(json.loads((capsules / "install-cids.json").read_text()),
                         {library: "library-record", str((capsules / "documents").resolve()): "documents-record"})

    def test_path_13_clicks_through_the_sealed_marketplace(self):
        """Marketplace is a sealed app now. The walk opens the screen that Home draws and reads its words."""
        walk = (HERE / "marketplace-installed-home-browser.mjs").read_text()
        source = HERE.parent / "capsules/marketplace/sealed/src"
        view = "".join(file.read_text() for file in (source / "view.rs", *sorted((source / "view").glob("*.rs"))))
        self.assertTrue('openScreen(shell, "marketplace"' in walk, "the walk does not open the screen that Home draws")
        for former in ("/apps/marketplace/", "store-row", "#found-apps", "#detail-content", "#services-here"):
            self.assertFalse(former in walk, f"the walk still looks for {former}")
        for words in ("Published by other people", "Installed", "Services for your apps", "Services it uses",
                      "These apps are removed with it", "Remove this app", "Remove this service"):
            self.assertTrue(words in view, f"Marketplace does not say {words}")
            self.assertTrue(words in walk, f"the walk does not look for {words}")
        self.assertTrue(".s-home-sheet" in walk, "the walk does not answer Home's own question")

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

    def test_path_10_requires_the_engine_input_only_for_linux_amd64_from_202(self):
        env = dict(V3_WORK=str(self.root), V3_SAFE=str(self.root))
        with mock.patch.dict(os.environ, env), mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            path = self.helper("path_parts").of_path(10)
        path["outside"] = mock.Mock()
        hop = path["HOP"]
        for platform in ("aarch64-darwin", "aarch64-linux"):
            with mock.patch.object(hop, "cli_host_platform", return_value=platform):
                path["published"](env)
        with mock.patch.object(hop, "cli_host_platform", return_value="x86_64-linux"):
            with self.assertRaisesRegex(path["Outside"], r"\[service\].*V3_ENGINE_ARCHIVE"):
                path["published"](env)
            archive = self.root / "inputs/llama-server.tar.gz"
            archive.parent.mkdir()
            archive.touch()
            path["published"](env)
            given = archive.rename(self.root / "given.tar.gz")
            path["published"](dict(env, V3_ENGINE_ARCHIVE=str(given)))
        self.assertEqual(path["outside"].call_count, 4)

    def test_path_10_builds_all_sealed_apps_over_the_initial_pages(self):
        tree = self.root / "tree"
        shutil.copy2(HERE.parent / "components.json", tree)
        settings = dict(V3_BIN=str(self.root), V3_WORK=str(self.root), V3_SAFE=str(self.root), V3_BUILD="quick")

        def build(command, *, env, **options):
            name = json.loads((Path(command[-1]) / "capsule.json").read_text())["name"]
            (Path(env["COMPONENT_CAPSULE_OUT_DIR"]) / f"{name}.component.wasm").write_bytes(name.encode())
            return subprocess.CompletedProcess(command, 0)

        with mock.patch.dict(os.environ, settings), mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            path = self.helper("path_parts").of_path(10)
            path.update(ROOT=tree, outside=lambda *args: None)
            names = path["HOP"].CLI_SEALED_CAPSULES
            # Each from the folder that a release takes it from.
            resolve = 'source scripts/publish-release.sh; for name in "$@"; do resolve_capsule_dir "$name"; done'
            places = subprocess.run(["bash", "-c", resolve, "resolve", *names], cwd=HERE.parent, check=True, capture_output=True,
                                    text=True, env=dict(os.environ, ELASTOS_CHAT="app")).stdout.split()
            for place in places:
                for part in ("capsule.json", "icons", "guest", "engine/MPL-2.0.txt", "engine/UPSTREAM.md"):
                    there, here = HERE.parent / place / part, tree / place / part
                    here.parent.mkdir(parents=True, exist_ok=True)
                    if there.is_dir():
                        shutil.copytree(there, here)
                    elif there.is_file():
                        shutil.copy2(there, here)
            game = "capsules/gba-nonogram"
            shutil.copytree(HERE.parent / game, tree / game)
            with mock.patch.object(path["HOP"], "CLI_WEB_CAPSULES", (*names, "gba-nonogram")), mock.patch.object(subprocess, "run", build):
                data = path["support"](path["Case"]("UPG-1"), {})
        stamped = json.loads((data / "components.json").read_text())["capsules"]
        self.assertEqual(len(places), len(names))
        self.assertEqual(stamped["gba-nonogram"]["viewer"], "gba-emulator")
        for part in ("nonogram.gba", "LICENSE", "ATTRIBUTION.md"):
            self.assertEqual((data / game / part).read_bytes(), (tree / game / part).read_bytes())
        for notice in ("MPL-2.0.txt", "UPSTREAM.md"):
            self.assertEqual((data / "capsules/gba-emulator" / notice).read_bytes(),
                             (tree / "capsules/gba-emulator/engine" / notice).read_bytes())
        self.assertTrue((data / "capsules/chat-room/guest").is_dir(), "a guest who comes by the link gets no page")
        for name in names:
            program = f"capsules/{name}/{name}.component.wasm"
            self.assertEqual((data / program).read_bytes(), name.encode())
            self.assertEqual(stamped[name]["entrypoint_sha256"], "sha256:" + hashlib.sha256(name.encode()).hexdigest())
        self.assertEqual((data / "capsules/chat-room/guest/index.html").read_bytes(),
                         (tree / "capsules/chat-room/app/guest/index.html").read_bytes())

    def test_path_10_needs_the_stable_update_and_each_sealed_program(self):
        settings = dict(V3_WORK=str(self.root), V3_SAFE=str(self.root))
        with mock.patch.dict(os.environ, settings), mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            path = self.helper("path_parts").of_path(10)
            folder = path["RESULTS"]
            (folder / "home-system").mkdir(parents=True)
            looks = {look: {"desk": True, "phone": True} for look in path["LOOKS"]}
            (folder / "home-system/looks.json").write_text(json.dumps(looks))
            made = {"new": self.root / "elastos"}
            build = {"new": {"sha256": path["sha"](made["new"])}}
            apps = path["HOP"].CLI_SEALED_CAPSULES
            self.assertLessEqual({"library", "chat-room", "wallet", "assistant", "media-viewer", "gba-emulator"}, set(apps))
            for state, version, missing, verdict in [
                ("PASS", "2.0.2", None, "PASS"), ("FAIL", "2.0.2", None, "FAIL"),
                ("NO RESULT", "2.0.2", None, "NO RESULT"), ("PASS", "2.1.0-rc.4", None, "FAIL"),
                *(("PASS", "2.0.2", name, "FAIL") for name in (*apps, "gba-nonogram")),
            ]:
                support = [f"capsules/{name}/{name}.component.wasm" for name in apps if name != missing]
                if missing != "gba-nonogram":
                    support.extend("capsules/gba-nonogram/" + part for part in ("nonogram.gba", "LICENSE", "ATTRIBUTION.md"))
                result = dict(old={"version": version}, build=build, candidate_support=support)
                (folder / "result.json").write_text(json.dumps(result))
                case = path["Case"]("UPG-1", "E2E-5")
                case.say("UPG-1", state, "upgrade and recovery")
                with case.check("E2E-5") as proven:
                    path["seen"](case, made).end(proven, "seen")
                self.assertEqual(case.rows["E2E-5"][0], verdict, (state, version, missing, case.rows))

    def test_the_update_as_the_person_sees_it_has_a_row_of_its_own(self):
        """The looks have their own results, but the journey needs the update from 2.0.2 to pass."""
        text, _, _ = (SOURCE / "path-10-updates.py").read_text().partition('\nwith Case("UPG-1", "UPG-1/RC4", "E2E-5")')
        text = text.replace('HOP = script("update-hop-compare")', THREE_SEALED)  # the update itself does not run here
        both = {"desk": True, "phone": True}
        looks = {"offer": both, "done": both, "photo": both, "screens": both}

        def row(looks, program="V3_BIN", update="proven('it did')"):
            text_now = text + f"""
with Case("UPG-1", "E2E-5") as case:
    made = {{"new": Path(os.environ["V3_BIN"]) / "elastos"}}
    (RESULTS / "home-system").mkdir(parents=True)
    support = [f"capsules/{{name}}/{{name}}.component.wasm" for name in ("people", "system", "helper")]
    support.extend("capsules/gba-nonogram/" + part for part in ("nonogram.gba", "LICENSE", "ATTRIBUTION.md"))
    build = {{"new": {{"sha256": sha(made["new"]) if {program!r} == "V3_BIN" else "0"}}}}
    (RESULTS / "result.json").write_text(json.dumps(dict(old={{"version": "2.0.2"}}, build=build, candidate_support=support)))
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
        # Keep the pictures and steps even when crash recovery fails.
        update, told, _ = row(looks, update="assert False, 'a crash lost something'")
        self.assertEqual((update, told["state"], set(told["steps"].values())), ("FAIL", "FAIL", {"PASS"}))
        self.assertEqual(row(looks, update="raise NoResult('unfinished')")[1]["state"], "NO RESULT")
        update, told, shown = row(dict(looks, photo={"desk": True, "phone": "the photo has another size"}))
        self.assertEqual((update, told["state"], list(told["steps"].values())), ("PASS", "FAIL", ["PASS", "PASS", "FAIL", "PASS"]))
        self.assertNotIn("another size", shown)
        self.assertIn("another size", self.private.read_text())
        self.assertEqual(row(dict(looks, screens={"desk": True}))[1]["state"], "NO RESULT")
        self.assertEqual(row({name: both for name in ("offer", "done")})[1]["state"], "NO RESULT")
        self.assertEqual(row(None)[1]["state"], "NO RESULT")
        self.assertEqual(row(looks, program="another")[1]["state"], "NO RESULT")
        # What was outside Home for the one was so for the other: a later run may then set both aside.
        for found in (None, looks, {"offer": both}, dict(looks, photo={"desk": True, "phone": "another program's page"})):
            update, told, _ = row(found, update="raise Outside('port', 'another program had it')")
            self.assertEqual((update, told["state"], told.get("outside")), ("NO RESULT", "NO RESULT", ["port"]), found)

    def test_the_table_says_whose_updater_met_a_broken_release(self):
        """From 2.1.0-rc.4 only the old release's updater does: that half passes with one return, and the table claims no more."""
        text = (SOURCE / "path-10-updates.py").read_text().replace('HOP = script("update-hop-compare")', THREE_SEALED)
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
        "old": {{"version": "2.0.2" if check == "UPG-1" else "2.1.0-rc.4"}},
        "candidate_support": [f"capsules/{{name}}/{{name}}.component.wasm" for name in ("people", "system", "helper")]
            + ["capsules/gba-nonogram/" + part for part in ("nonogram.gba", "LICENSE", "ATTRIBUTION.md")],
        "build": {{"new": {{"sha256": sha(made["new"])}}, "next": {{"version": "3.0.1"}}}},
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

    def test_the_second_linux_runtime_is_built_and_named_only_when_it_is_asked_for(self):
        tree, tools = self.root / "tree", self.root / "tools"
        for folder in (tree / "elastos", tree / "scripts", tree / "helper", tools):
            folder.mkdir(parents=True)
        (tree / "components.json").write_text('{"external": {}}')
        (tree / "elastos/Cargo.toml").write_text('[workspace.package]\nversion = "9.9.9"\n')
        real = (Path(__file__).with_name("publish-release.sh")).read_text()
        settings = "\n".join(real.split(name + "() {", 1)[1].split("\n}\n", 1)[0].join((name + "() {", "\n}"))
                             for name in ("release_build_settings", "release_glibc_settings"))
        (tree / "scripts/publish-release.sh").write_text(
            settings + "\nrelease_programs() { echo helper; }\nresolve_capsule_dir() { echo helper; }\n")
        self.save()
        (tools / "uname").write_text('#!/bin/sh\ncase "$1" in -s) echo "${SYSTEM:-Linux}";; -m) echo aarch64;; esac\n')
        (tools / "cargo").write_text("""#!/bin/sh
echo "$*" >> "$CARGO_CALLS"
case "$*" in *bundle-cid*) name=bundle-cid;; *elastos-server*) name=elastos;; *) name=helper;; esac
mkdir -p "$CARGO_TARGET_DIR/made"; file="$CARGO_TARGET_DIR/made/$name"
printf '#!/bin/sh\\necho this build\\n' > "$file"; chmod 755 "$file"
echo '{"reason":"compiler-artifact","target":{"name":"'$name'"},"executable":"'$file'"}'
""")
        for tool in tools.iterdir():
            tool.chmod(0o755)
        for path in self.run_py.parent.glob("path-*.py"):
            path.unlink()
        (self.run_py.parent / "path-04-a.py").write_text(CHECK + "install(c).run('version')\n  proven('it ran')\n")

        def built(*options, **extra):
            calls = self.root / "calls"
            calls.write_text("")
            env = dict(os.environ, PATH=f"{tools}:{os.environ['PATH']}", CARGO_TARGET_DIR=str(self.root / "target"),
                       CARGO_HOME=str(self.root / "cargo-home"), RUNNER_TEMP=str(self.root), CARGO_CALLS=str(calls),
                       **{"V3_BUILD": "shipped", **extra})
            for name in ("GITHUB_STEP_SUMMARY", "CI", "GITHUB_ACTIONS", "V3_COMMIT", "V3_BUILT", "V3_BIN", "V3_TREE"):
                env.pop(name, None)
            out = self.root / "out"
            shutil.rmtree(out, ignore_errors=True)
            done = subprocess.run([str(self.run_py.parent.parent / "v3-installed-binary-acceptance.sh"), "--tree", str(tree),
                                   "--path", "4", "--out", str(out), *options], env=env, capture_output=True, text=True)
            targets = {("elastos" if "elastos-server" in call else "helper"): call.split("--target ")[1].split()[0]
                       for call in calls.read_text().splitlines() if "--target" in call}
            result = json.loads((out / "v3-acceptance.json").read_text()) if out.is_dir() else None
            return done, targets, result

        static, system = "aarch64-unknown-linux-musl", "aarch64-unknown-linux-gnu"
        done, targets, result = built()
        self.assertEqual((targets, result["build"]), ({"elastos": static, "helper": static}, "shipped"), done.stderr)
        self.assertNotIn("runtime", result)
        done, targets, result = built(V3_RUNTIME="glibc")
        self.assertEqual((targets, result["runtime"]), ({"elastos": system, "helper": static}, "glibc"), done.stderr)
        self.assertIn("the second one of a Linux release", (self.root / "out/v3-acceptance.txt").read_text())
        for options, extra in (((), {"V3_BUILD": "quick"}), ((), {"SYSTEM": "Darwin"}), ((), {"V3_RUNTIME": "musl"}),
                               (("--bin", str(tools)), {})):
            with self.subTest(options=options, extra=extra):
                done, targets, result = built(*options, **{"V3_RUNTIME": "glibc", **extra})
                self.assertEqual((done.returncode, targets, result), (2, {}, None), done.stderr)
                self.assertIn("V3_RUNTIME can only be glibc", done.stderr)

    def test_perf_release_builds_only_the_measurement_helper(self):
        tree, release = self.root / "tree", str(self.root / "the release")
        (tree / "elastos").mkdir()
        (tree / "scripts").mkdir()
        (tree / "scripts/publish-release.sh").write_text("release_build_settings() { :; }\n")
        (tree / "scripts/perf-gate.py").write_text(
            "import json, os, sys\n"
            "print(json.dumps([sys.argv[2:], sorted(os.listdir(os.environ['V3_BIN']))]))\n")
        self.save()
        cargo = self.root / "cargo"
        cargo.write_text("""#!/bin/sh
case "$*" in *bundle-cid*) ;; *) echo "unexpected build: $*" >&2; exit 1;; esac
file="$CARGO_TARGET_DIR/bundle-cid"
touch "$file"; chmod 755 "$file"
echo '{"reason":"compiler-artifact","target":{"name":"bundle-cid"},"executable":"'$file'"}'
""")
        cargo.chmod(0o755)
        env = dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}", CARGO_TARGET_DIR=str(self.root / "target"),
                   V3_BUILD="shipped", V3_START="home", CARGO_HOME=str(self.root),
                   ELASTOS_PLAYWRIGHT_MODULE=str(self.root / "other"))
        env.pop("V3_RUNTIME", None)

        def measure(*flags, **extra):
            return subprocess.run([self.run_py.parent.parent / "v3-installed-binary-acceptance.sh", "--tree", tree,
                                   "--release", release, *flags], env=dict(env, **extra), capture_output=True, text=True)
        for flags in ((), ("--perf", "--build-only")):
            done = measure(*flags)
            self.assertEqual(done.returncode, 2)
            self.assertIn("--release needs a --perf run", done.stderr)
        for flags, extra in ((("--bin", self.root), {}), ((), {"V3_RUNTIME": "glibc"})):
            with self.subTest(flags=flags, extra=extra):
                done = measure("--perf", *flags, **extra)
                self.assertEqual(done.returncode, 2)
                self.assertIn("--release supplies its own programs and Runtime", done.stderr)
        done = measure("--perf")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(json.loads(done.stdout), [["--release", release], ["bundle-cid"]])

    def test_another_program_with_half_a_letter_in_its_words_ends_no_run(self):
        """Every program of the machine is in the list that the runner reads, also one that it cannot spell. This list ends
        with one: macOS shows such a letter as it is, and some systems as a question mark."""
        tools, asked = self.root / "tools", self.root / "asked"
        tools.mkdir()
        (tools / "ps").write_text(f"""#!/bin/sh
echo "$2" >> '{asked}'
'{shutil.which("ps")}' "$@" && printf '999999 0 half a letter: \\342 and on\\n'
""")
        (tools / "ps").chmod(0o755)
        state, private, _, done = self.one(RAN + 'import v3home\n  v3home.table_of_processes()\n  proven("fine")\n',
                                           extra={"PATH": f"{tools}:{os.environ['PATH']}"})
        self.assertEqual((state, done.returncode), ("PASS", 0), private + done.stderr)
        self.assertLessEqual({"pid=,uid=,command=", "pid=,ppid=,command="}, set(asked.read_text().split()))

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

    def test_a_runner_that_is_killed_leaves_nothing_running(self):
        """A run that is cut off, by a time limit of its caller or by a person, ends its test and what that started."""
        for how in (signal.SIGKILL, signal.SIGTERM, signal.SIGINT):
            with self.subTest(how.name):
                self.cut_off(how)

    def cut_off(self, how):
        for name in ("started", "unnamed"):
            (self.root / name).unlink(missing_ok=True)
        command, env = self.trying({"path-04-a.py": RAN + '''folder = Path(os.environ["V3_WORK"]) / "home/left-running"
  subprocess.Popen(["/bin/sh", "-c", "trap '' TERM; while :; do sleep 0.2; done", str(folder)], start_new_session=True)
  unnamed = subprocess.Popen(["/bin/sleep", "300"], start_new_session=True)
  (Path(os.environ["V3_WORK"]) / "sessions").write_text(str(unnamed.pid))
  Path(os.environ["V3_BIN"], "unnamed").write_text(str(unnamed.pid))
  Path(os.environ["V3_BIN"], "started").touch()
  time.sleep(300)
'''}, "--path", "4", seconds=300)

        def wait(sign, seconds):
            deadline = time.monotonic() + seconds
            while not sign() and time.monotonic() < deadline:
                time.sleep(0.2)
            return sign()

        def left():
            table = subprocess.run(["ps", "-axwwo", "pid=,command="], capture_output=True, text=True).stdout
            unnamed = (self.root / "unnamed").read_text() + " "
            return [row for row in table.splitlines() if "elastos-v3-acceptance/" in row and self.root.name in row
                    or row.lstrip().startswith(unnamed)]
        runner = subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        try:
            self.assertTrue(wait((self.root / "started").exists, 60))
            self.assertGreaterEqual(len(left()), 3)
            os.killpg(runner.pid, how)
            runner.wait()
            self.assertTrue(wait(lambda: not left(), 60), "\n".join(left()))
        finally:
            for row in left():
                with contextlib.suppress(ProcessLookupError):
                    os.kill(int(row.split()[0]), signal.SIGKILL)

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
            for item in rows:
                if item["check"] == "CC-2-SITE" and item["state"] == "PASS":
                    item.setdefault("tested", self.TESTED)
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

    def test_path_34_requires_the_tested_build_for_a_pass(self):
        start = RAN.replace("CC-4", "CC-2-SITE")
        for data, ending, state in ((json.dumps(self.TESTED), 'proven("ok")', "PASS"),
                                    (None, 'proven("ok")', "NO RESULT"),
                                    ("{", 'proven("ok")', "NO RESULT"),
                                    (json.dumps(dict(self.TESTED, bundle_cid="bad")), 'proven("ok")', "NO RESULT"),
                                    (None, 'assert False, "wrong"', "FAIL")):
            with self.subTest(data=data, state=state):
                write = f'Path(os.environ["V3_WORK"], "tested.json").write_text({data!r})\n  ' if data is not None else ""
                _, rows, _ = self.table({"path-34-a.py": start + write + ending + "\n"}, "--path", "34")
                row = rows["CC-2-SITE"]
                self.assertEqual(row["state"], state, self.private.read_text())
                if state == "PASS":
                    self.assertEqual(row["tested"], self.TESTED)
                else:
                    self.assertNotIn("tested", row)

    def test_cc2_compares_both_tested_fingerprints_between_systems(self):
        systems = ("Darwin-arm64", "Linux-aarch64", "Linux-x86_64")
        builds = [(name, {"CC-2": "PASS"}, {}, {"start": "none"}) for name in systems]
        pages = [(name, {"CC-2-SITE": "PASS"}, {}) for name in systems]
        for field in self.TESTED:
            other = dict(self.TESTED)
            other[field] = other[field][:-2] + "ba"
            done, rows = self.combine(*builds, *pages[:2], (*pages[2], {"tested": other}))
            self.assertEqual(rows["CC-2"], "FAIL", done.stderr)
            self.assertEqual(rows["CC-2-SITE"], "FAIL")
            self.assertIn(field, done.stdout)
            del other[field]
            self.assertIn("refused", self.combine(*builds, *pages[:2], (*pages[2], {"tested": other}))[0].stderr)

    def test_cc2_needs_the_builder_and_the_pages_on_every_system(self):
        systems = ("Darwin-arm64", "Linux-aarch64", "Linux-x86_64")
        builds = [(name, {"CC-2": "PASS"}, {}, {"start": "none"}) for name in systems]
        pages = [(name, {"CC-2-SITE": "PASS"}, {}) for name in systems]
        self.assertEqual(self.combine(*builds, *pages)[1]["CC-2"], "PASS")
        for state, verdict in ((None, "NO RESULT"), ("NO RESULT", "NO RESULT"), ("FAIL", "FAIL")):
            done, rows = self.combine(*builds, *pages[1:], (systems[0], {"CC-2-SITE": state}, {}))
            self.assertEqual(rows["CC-2"], verdict, done.stdout[:1000])
        self.assertEqual(self.combine(*pages)[1]["CC-2"], "NO RESULT")
        self.assertEqual(self.combine(*builds, *pages[1:], (systems[0], {"CC-2-SITE": "PASS"}, {"build": "quick"}))
                         [1]["CC-2"], "NO RESULT")

    def test_a_check_closes_only_when_all_three_systems_pass(self):
        checks = ("CORE-1", "BUS-1", "NS-1", "KIT-2", "CC-1", "CC-2")
        mac = dict(zip(checks, ("PASS", "PASS", "PASS", "PASS", None, None)))
        arm = dict(zip(checks, ("PASS", "PASS", "PASS", "PASS", None, None)))
        intel = dict(zip(checks, ("PASS", "FAIL", "NO RESULT", None, "PASS", None)))
        done, rows = self.combine(("Darwin-arm64", mac, {}), ("Linux-aarch64", arm, {}), ("Linux-x86_64", intel, {}))
        self.assertEqual([rows[check] for check in checks],
                         ["PASS", "FAIL", "NO RESULT", "NO RESULT", "NO RESULT", "NOT CONNECTED"])
        self.assertIn("0 of 44 checks are closed. 1 pass on Mac ARM64, Linux ARM64, Linux x86-64", done.stdout)
        self.assertIn("origin/main", done.stdout)
        self.assertIn("Linux ARM64 home server", done.stdout.splitlines()[0])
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
        # The person's own Home of E2E-1 is one that a person started. Beside it runs the Home that publishes the release.
        walked = {"steps": dict.fromkeys(self.runner().JOURNEYS["E2E-1"], "PASS")}
        told = [(name, {"E2E-1": "PASS"}, {}, dict(beside, **walked) if name == system else walked) for name in systems]
        self.assertEqual(self.combine(*told)[1]["E2E-1"], "PASS")
        three = {"CORE-3": "PASS"}
        self.assertEqual(self.combine(*((name, three, {}) for name in systems if name != system),
                                      (system, three, {}, beside))[1]["CORE-3"], "NO RESULT")
        # Writing to a friend is walked on one computer and then between two. The friend's Home of the first part counts so
        # only together with the step in which each person starts Home on a computer of their own.
        run = self.runner()
        apart, steps = "each person starts Home on a separate computer", dict.fromkeys(run.JOURNEYS["E2E-3"], "PASS")
        for state, wanted in (("PASS", "PASS"), ("NOT CONNECTED", "NOT CONNECTED")):
            told = dict(beside, steps=dict(steps, **{apart: state}))
            done, rows = self.combine(*((name, {"E2E-3": state}, {}, told) for name in systems))
            self.assertEqual(rows["E2E-3"], wanted, done.stderr)
        self.assertIn("does not say truly how the steps of E2E-3 ended", self.combine(
            (system, {"E2E-3": "PASS"}, {}, dict(beside, steps=dict(steps, **{apart: "NOT CONNECTED"}))))[0].stderr)
        # A check that uses no Home at all.
        # Only a check of the developer's commands alone may do that, and never in a run with the quick start.
        done, rows = self.combine(*rest, (system, one, {}, {"start": "none"}))
        self.assertEqual(rows["CC-4"], "NO RESULT")
        self.assertRegex(done.stdout, r"(?m)^CC-4 .*quick only +PASS +Linux ARM64: no Home was started$")
        for whole, wanted in (({}, "PASS"), ({"start": "gateway"}, "NO RESULT")):
            told = [(name, {"CC-2": "PASS"}, whole, {"start": "none"}) for name in systems]
            told += [(name, {"CC-2-SITE": "PASS"}, {}) for name in systems]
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
        # The table gives the public reason for each step Home does not offer yet.
        self.assertFalse(any(run.JOURNEYS["E2E-3"].values()))
        deferred = run.JOURNEYS["E2E-4"]
        text = head.replace("E2E-3", "E2E-4") + '  way = journey.Journey(c, "E2E-4")\n' + used
        for name, why in deferred.items():
            text += f"  with way.step({name!r}):\n   {missing if why else good}\n"
        shown = self.table({"path-24-a.py": text + end}, "--path", "24")[0].stdout
        for name, why in deferred.items():
            if why:
                self.assertIn(f"NOT CONNECTED  {name}: {why}", shown)
        if not any(deferred.values()):
            self.assertNotIn("NOT CONNECTED  the plan reads two reports of the owner", shown)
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

    def path_10_over_a_stand_in(self, size, **extra):
        """Path 10's own journey with a program of this size, over a stand-in for the harness. The state and what was seen."""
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
            (WORK / "program").touch()
            os.truncate(WORK / "program", int(os.environ["PROGRAM_BYTES"]))
            journey(case, "3.0.0", dict.fromkeys(("new", "next", "never-ready"), WORK / "program"), {},
                    lambda env: (WORK / "previous", WORK / "pin.json"))
        except NoResult:
            if not asked:
                raise
            step, = [words for words in asked if "generate-ci-hop" in words]
            given = step[step.index("--bundle-cid") + 1]
            assert given == str(Path(os.environ["V3_BIN"]) / "bundle-cid"), given
            raise NoResult("bundle-cid was handed on")
"""
        _, rows, _ = self.table({"path-10-updates.py": text}, "--path", "10",
                                extra={"V3_COMMIT": "a" * 40, "PROGRAM_BYTES": str(size), **extra})
        return rows["UPG-1"]["state"], self.private.read_text()

    def test_path_10_hands_on_every_program_that_the_harness_would_build(self):
        """A machine that only tries programs has no crates, and `cargo build --offline` ends there. So the package step is
        given bundle-cid as well, and the harness then starts no Cargo."""
        self.assertIn("bundle-cid was handed on", self.path_10_over_a_stand_in(200 * 1024 * 1024)[1])

    def test_path_10_says_that_no_published_home_can_fetch_the_program(self):
        """A quick build may be larger than what ships. A shipped one over the limit is a fault of the release."""
        for build, state in (("quick", "NO RESULT"), ("shipped", "FAIL")):
            with self.subTest(build):
                told = self.path_10_over_a_stand_in(200 * 1024 * 1024 + 1, V3_BUILD=build)
                self.assertEqual(told[0], state)
                self.assertIn("the updaters that people have refuse a file of more than 209715200", told[1])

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
                gone = set(part(number)[1])
                if "CC-2-SITE" in gone:
                    gone.add("CC-2")
                self.assertEqual({check for check, state in rows.items() if state == "PASS"}, set(every) - gone, done.stderr)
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
case "$*" in *elastos-server*) name=elastos ;; *component-worker*) name=elastos-component-worker ;; *) name=bundle-cid ;; esac
mkdir -p "$CARGO_TARGET_DIR/release"; file="$CARGO_TARGET_DIR/release/$name"; rm -f "$file"
printf '#!/bin/sh\necho %s\n' "$name $ELASTOS_RELEASE_VERSION" > "$file"; chmod 755 "$file"
echo '{"reason":"compiler-artifact","target":{"name":"'$name'"},"executable":"'$file'"}'
""")
        (tools / "cargo").chmod(0o755)
        for path in self.run_py.parent.glob("path-*.py"):
            path.unlink()
        (self.run_py.parent / "path-04-a.py").write_text(CHECK + """assert "elastos 3.0.0" in install(c).run("version")
  names = sorted(path.name for path in Path(os.environ["V3_BIN"]).iterdir())
  assert names == ["bundle-cid", "elastos", "elastos-component-worker"], names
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
        self.assertEqual(sorted(path.name for path in (self.root / "target").iterdir()), ["release", "v3-later-quick", "v3-preview-worker"])
        builds = (self.root / "builds").read_text()

        def tried(part, *handed, **more):
            shutil.rmtree(self.root / "out", ignore_errors=True)
            files = [word for at in range(0, len(handed), 2) for word in ("--handed", *handed[at:at + 2])]
            done = script("elsewhere", "--part", part, *(files or ("--handed", file, sha256)), "--out", self.root / "out",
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

        # Four machines can build a share each, side by side. Together they hand on the same, and nothing twice.
        shares, wanted = {}, {"runtime": ["programs/elastos", "programs/elastos-component-worker"], "helpers": ["programs/bundle-cid"],
                              "earlier": ["earlier/release.tar"], "later": ["later/never-ready", "later/next"]}
        for name, programs in wanted.items():
            # A machine of its own: what another one kept of the earlier release is not there.
            shutil.rmtree(self.root / "elastos-v3-acceptance", ignore_errors=True)
            place = self.root / f"handed/{name}.tar"
            done = script(f"target-{name}", "--build-only", "--hand-on", place, "--share", name)
            self.assertEqual(done.returncode, 0, done.stderr)
            with tarfile.open(place) as archive:
                self.assertEqual(sorted(archive.getnames()), sorted(["programs.json", *programs]))
            shares[name] = (place, hashlib.sha256(place.read_bytes()).hexdigest())
        whole = [word for pair in shares.values() for word in pair]
        self.assertEqual([tried(part, *whole)[1]["passed"] for part in (1, 3)], [["CC-4"], ["UPG-1"]])
        self.assertEqual(tried(3, *shares["runtime"], *shares["helpers"])[1]["passed"], [])
        done, result = tried(1, *whole, *shares["helpers"])
        self.assertEqual((done.returncode, result), (2, None), done.stderr)
        self.assertIn("brings programs/bundle-cid, and another file brought it already", done.stderr)
        both = self.root / "handed/both.tar"
        self.assertEqual(script("target-both", "--build-only", "--hand-on", both, "--share", "runtime", "--share", "helpers").returncode, 0)
        with tarfile.open(both) as archive:
            self.assertEqual(sorted(archive.getnames()), sorted(["programs.json", *wanted["runtime"], *wanted["helpers"]]))
        shutil.rmtree(self.root / "elsewhere")
        (self.root / "elsewhere").mkdir()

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
        for wrong in (("--build-only", "--share", "elastos"), ("--share", "runtime"),
                      ("--part", "1", "--path", "4"), ("--part", "4"), ("--hand-on", file), ("--handed", file, sha256, "--build-only"),
                      ("--handed", file, sha256, "--perf", "--release", own),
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
        """A stand-in for Wallet's screen shows a payment, and the stand-in for Home sends that one or another one."""
        helpers = (SOURCE / "path-05-paid-content.py").read_text().split("\nwith Case(")[0]
        for name, change, state in (
                ("the one that was shown", "", "PASS"), ("another amount", "signed[4] = 1", "FAIL"),
                ("another address", "signed[3] += 1", "FAIL"), ("a higher price", "signed[1] *= 2", "FAIL"),
                ("more units", "signed[2] += 1", "FAIL"), ("another number", "signed[0] += 1", "FAIL"),
                ("an instruction", "signed[5] = 1", "FAIL"), ("twice", "times = 2", "FAIL"),
                ("before the person confirmed", "early = True", "FAIL"),
                ("another account shown", "account['address'] = '0x' + '7' * 40", "FAIL"),
                ("another address shown", "shown['To'] = '0x' + '7' * 40", "FAIL"),
                ("another amount shown", "shown['Amount'] = '1 ETH'", "FAIL"),
                ("another amount asked", "asks = '1 ETH'", "FAIL"),
                ("without Home's question", "asks = None", "NO RESULT"),
                ("another payment named", "names = '0x' + 'ab' * 32", "FAIL")):
            with self.subTest(name):
                found, private, _, _ = self.one(helpers + RAN + f"""home, chain, early, times = c.homes[0], PaymentChain(), False, 1
  account, to, names = dict(label="Main", address="0x" + "6" * 40), "0x" + "5e" * 20, None
  asks = "0.012345678901234567 ETH"
  signed = [7, 1_234_567_890, 21_000, int(to, 16), 12345678901234567, 0, 37, 1 << 255, 1 << 255]
  shown = {{"From": account["address"], "To": to, "Amount": asks, "Payment number": "7 (counted by Home for this address)",
           "Highest fee, without Base's extra charge": "0.00002592592569 ETH (21000 units at 1234567890 wei)"}}
  def raw(numbers):
      parts = [number.to_bytes((number.bit_length() + 7) // 8, "big") for number in numbers]
      body = b"".join(part if len(part) == 1 and part[0] < 128 else bytes([128 + len(part)]) + part for part in parts)
      return bytes([247 + 1, len(body)]) + body
  def send():
      for _ in range(times):
          name = chain.answer(dict(id=1, method="eth_sendRawTransaction", params=["0x" + raw(signed).hex()]))["result"]
      screen.words = "Transaction sent " + (names or name)
  class Screen:
      token, words, questions = "token", "", []
      def look(self): pass
      def text(self, _window=0): return self.words
      def say(self, *_): pass
      def rows(self, _): return [dict(key=1)]
      def line(self, _): return "Main | an address"
      def body(self, _): return None, None
      def ask(self, *_): return type("Reply", (), dict(status=200))()
      def see(self, first, *others):
          if first == "Transaction sent" and first not in self.words: raise NoResult("it never showed " + first)
          assert first != "Transaction sent" or all(word in self.words for word in others), self.words
      def does(self, what, *_):
          if what == {{"pressed": "pay"}} and asks: self.questions = [dict(number=1, passkey=dict(wallet_question=9))]
          if early and what == {{"pressed": "pay"}}: send()
      @property
      def windows(self):
          rows = {{f"review.0.{{at}}": dict(body=dict(text=dict(spans=[dict(text=label + ": "), dict(text=value)])))
                  for at, (label, value) in enumerate(shown.items())}}
          return {{0: dict(elements=rows)}}
  def ok(path, body):
      if path.endswith("/answer"): send()
      return dict(parts=[asks, to], app_token="t", passkey=dict(operation="wallet.send", request=dict()))
  screen = Screen()
  screen.home, home.ok, home.step_up = home, ok, lambda *_: "yes"
  home.until = lambda sign, *_: sign()
  home.app = lambda *_, **__: type("Reply", (), dict(status=200, json=dict(wallet_accounts=dict(accounts=[account]))))()
  {change}
  pay(home, chain, screen)
  proven("the chain got what Wallet showed")
""")
                self.assertEqual(found, state, private)

    def test_path_8_says_when_its_folder_is_too_long_for_the_ai_helper(self):
        """Home refuses its AI helper there, and later only says that it has none. The longest folder that fits goes on, and so
        does a computer that names none, as many a Linux: Home takes /tmp there."""
        helpers = (SOURCE / "path-08-lock-and-keys.py").read_text().split("\nwith Case(")[0]
        for length, state, why in ((85, "FAIL", "it goes on"), (86, "NO RESULT", "1 bytes too long for the sockets of Home's AI helper"),
                                   (None, "FAIL", "it goes on")):
            names = f'os.environ["TMPDIR"] = "/" + "t" * {length - 1}' if length else 'os.environ.pop("TMPDIR", None)'
            with self.subTest(length):
                _, rows, _ = self.table({"path-04-a.py": helpers + RAN + names + """
  def script(name):
      raise AssertionError("it goes on")
  with_model(c)
"""}, "--path", "4")
                self.assertEqual((rows["CC-4"]["state"], rows["CC-4"].get("outside")), (state, None), self.private.read_text())
                self.assertIn(why, self.private.read_text())

    def test_path_8_does_not_pass_without_the_ai_engine(self):
        """The end of the SEC-NSU test, with nothing in place of its journeys. Without the engine or its model nobody saw the
        lock end an answer. What went wrong elsewhere is still said first."""
        text = (SOURCE / "path-08-lock-and-keys.py").read_text()
        helpers, end = text.split("\nwith Case(")[0], text.split("        try:  # what was seen on disk counts")[1]
        end = end.split("\n    with case.check(")[0]  # the second half has a Home of its own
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
  recorded = []
  system_app.record = recorded.append
  on_the_page = lambda page: (recorded == [page], "System was not recorded for this Home")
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

    def test_path_2_lets_root_read_each_program_that_is_closed_to_its_own_user(self):
        """The part of Home that keeps the keys and the helper that opens protected content close themselves. What stands in
        their command proves nothing: a stranger can write the name of a program of Home there. Root reads which program it
        is: one of the list has its name, and any other, or one that root cannot read either, is a stranger."""
        code = """import native_programs as n
import types
n.sys.platform = "linux"
def look(file):
    if "/7/" in str(file): raise FileNotFoundError
    raise PermissionError
def run(command, **_):
    asked.append(command)
    pid = int(command[-1].split("/")[2])
    return types.SimpleNamespace(returncode=pid == 4, stdout={2: "listed", 5: "home"}.get(pid, "other") + "  /proc/x/exe")
asked = []
n.os.readlink, n.subprocess.run, n.no_root, n.table_of_processes, n.os.getuid = look, run, lambda: False, dict, lambda: 501
n.sha = lambda file: "home" if str(file) == "home" else "listed"
rows = [(2, "/proc/self/fd/132"), (3, "/proc/self/fd/133"), (4, "/proc/self/fd/134"), (5, "/proc/self/exe __key-keeper"),
        (6, "/h/bin/decrypt x"), (7, "it has ended"), (8, "/proc/self/exe __key-keeper of a stranger"), (9, "elastos"), (10, "decrypt")]
home = types.SimpleNamespace(installed=lambda: "home", data=n.Path("/h"), children=lambda: rows)
print([name for name, _, _ in n.running(home, {"decrypt": "listed"})], asked[0])
n.no_root = lambda: True
try: n.running(home, {"decrypt": "listed"})
except n.Outside as why: print("Outside", str(why)[:6])
n.no_root, n.os.getuid = lambda: False, lambda: 0  # root itself needs no sudo, and may have none
n.as_root_sees(2); print(asked[-1])
"""
        said = subprocess.run([sys.executable, "-c", code], check=True, text=True, capture_output=True,
                              env=dict(os.environ, PYTHONPATH=str(SOURCE), PYTHONDONTWRITEBYTECODE="1")).stdout
        self.assertEqual(said.splitlines(), [
            "['decrypt', 'a stranger: /proc/self/fd/133', 'a stranger: /proc/self/fd/134', 'elastos', 'a stranger: /h/bin/decrypt x', "
            "'a stranger: /proc/self/exe __key-keeper of a stranger', 'a stranger: elastos', 'a stranger: decrypt'] "
            "['sudo', '-n', 'sha256sum', '/proc/2/exe']", "Outside [tool]", "['sha256sum', '/proc/2/exe']"])

    def test_a_test_may_name_a_file_that_it_cannot_read(self):
        """The runner notes the files that a test names. Linux lets nobody but root follow the program of another user's process,
        and that ended the command of the test in place of the note. On a Mac there is no such file to name."""
        rows = self.table({"path-04-a.py": CHECK + """assert subprocess.run(["echo", "/proc/1/exe"], capture_output=True).returncode == 0
  home = install(c); home.run("version")
  proven("it ran")
"""}, "--path", "4")[1]
        self.assertEqual(rows["CC-4"]["state"], "PASS", self.private.read_text())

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
                self.assertIn(sentence, in_english((HERE.parent / file).read_text()), f"{file} no longer says this")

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
                ("both again, the second one first", "two = home('two'); one.start(); two.start(); one.stop(); two.stop(); "
                 "two.start(port=two.port); one.start(port=one.port); assert one.port == v3home.PERSON_PORT != two.port", "home",
                 ("PASS", "home+second")),
                ("a second Home with a fuller log", "two = home('two'); one.start(); two.start(env=dict(RUST_LOG='debug'))", "home",
                 ("PASS", "home+second")),
                ("a second Home with a setting that it never gets", "two = home('two'); one.start(); two.start(env=dict(OTHER='1'))",
                 "home", ("PASS", "gateway")),
                ("the same beside a fuller log, and first again", "two = home('two'); one.start(); two.start(); one.stop(); two.stop(); "
                 "two.start(port=two.port, env=dict(OTHER='1', RUST_LOG='debug')); one.start(port=one.port)", "home", ("PASS", "gateway")),
                ("the person's own Home with a fuller log", "one.start(env=dict(RUST_LOG='debug'))", "home", ("PASS", "gateway")),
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
same_computer.prove = lambda case: start()
module_pass.prove = lambda case: start()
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
                                 prepared, f"{prepared}\n  raise v3home.Outside('tool', 'not here')",
                                 f"{prepared}\n  raise NotConnected('later')"):
                        found, _, private, _ = self.start(code, start)
                        self.assertEqual(found, state, private)
                        self.assertIn(words, private)
                        self.assertNotIn("[tool]", private)
        # A journey that is not offered yet still ends as it should when Home stops in order.
        self.assertEqual(self.start("one.start()\n  raise NotConnected('later')")[0], "NOT CONNECTED")

    def test_not_connected_is_no_result_when_the_test_does_not_end(self):
        text = USE + ('with Case("CC-4") as c:\n with c.check("CC-4"):\n  raise NotConnected("later")\n'
                      "import time\ntime.sleep(30)\n")
        done, rows, _ = self.table({"path-04-a.py": text}, "--path", "4", seconds=2)
        self.assertEqual(rows["CC-4"]["state"], "NO RESULT", self.private.read_text())
        self.assertIn("did not end within", self.private.read_text())

    def walked(self, check, port, fault=""):
        """A path file that walks this journey as far as this version can, with a stand-in Home."""
        return f"""import os, shutil
from pathlib import Path
import journey, journey_gate, v3home
from v3home import Case, NotConnected
v3home.PERSON_PORT, v3home.LIMIT, v3home.STOP_LIMIT = {port}, 5, 3
with Case({check!r}) as case:
 with case.check({check!r}) as proven:
  home = case.home()
  home.elastos.parent.mkdir(parents=True, exist_ok=True)
  shutil.copy2(Path(os.environ["V3_BIN"]) / "elastos", home.elastos)
  (home.folder / "port").write_text({str(port)!r})
  {fault}
  home.start()
  walk = journey.Journey(case, {check!r})
  for step, why in journey_gate.excuses({check!r}).items():
   with walk.step(step):
    if why:
     raise NotConnected(why)
  walk.end(proven, "as far as this version can")
"""

    def test_the_gate_is_red_when_home_crashes_or_does_not_stop_after_a_journey(self):
        """A crash or a forced stop after the steps must still be red, also when journey 4 walked every step."""
        (self.root / "elastos").write_text(PROGRAM.replace("{python}", sys.executable))
        port = own_port()
        source = self.root / "tree/elastos/crates/elastos-server/src/update_controller.rs"
        if not source.exists():
            source.parent.mkdir(parents=True)
            source.write_text('const LAUNCH_ENVIRONMENT: &[&str] = &[\n    "HOME",\n    "KNOWN",\n];\n')
            self.commit = self.save()
        clean = {f"path-{number}-a.py": self.walked(check, port)
                 for number, check in ((21, "E2E-1"), (22, "E2E-2"), (23, "E2E-3"), (24, "E2E-4"))}
        settings = {"V3_START": "home", "V3_BUILD": "shipped"}
        paths = ("--path", "21", "--path", "22", "--path", "23", "--path", "24")
        done, rows, result = self.table(clean, *paths, extra=settings)
        self.assertEqual({check: rows[check]["state"] for check in ("E2E-1", "E2E-2", "E2E-3", "E2E-4")},
                         {"E2E-1": "NOT CONNECTED", "E2E-2": "PASS", "E2E-3": "NOT CONNECTED", "E2E-4": "PASS"},
                         self.private.read_text())
        gate = subprocess.run([sys.executable, "-I", str(self.run_py.parent / "journey_gate.py"),
                               result["commit"], str(self.root / "out/v3-acceptance.json")],
                              capture_output=True, text=True)
        self.assertEqual(gate.returncode, 0, gate.stdout + gate.stderr)
        for name, state, words in (("crashes", "FAIL", "panicked at"), ("stubborn", "NO RESULT", "did not stop within")):
            with self.subTest(name):
                files = dict(clean, **{"path-24-a.py": self.walked("E2E-4", port, f"(home.folder / {name!r}).touch()")})
                done, rows, result = self.table(files, *paths, extra=settings)
                self.assertEqual(rows["E2E-4"]["state"], state, self.private.read_text())
                self.assertIn(words, self.private.read_text())
                gate = subprocess.run([sys.executable, "-I", str(self.run_py.parent / "journey_gate.py"),
                                       result["commit"], str(self.root / "out/v3-acceptance.json")],
                                      capture_output=True, text=True)
                self.assertEqual(gate.returncode, 1, gate.stdout + gate.stderr)
                self.assertIn("E2E-4", gate.stdout)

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
        # Path 10 starts every Home as a person does, also in a quick run. Its turn comes before its time begins.
        update = 'from v3home import PERSON\n' + code.replace('"CC-4"', '"UPG-1/RC4"') + """with Case("UPG-1") as c:
 with c.check("UPG-1") as proven:
  c.used(__import__("hashlib").sha256((Path(os.environ["V3_BIN"]) / "elastos").read_bytes()).hexdigest(), "it")
  proven("a quick run" if not PERSON else "a person's start")
"""

        def tried(number, **settings):
            if number == 4:
                return self.one(code, **settings)
            done, rows, _ = self.table({"path-10-a.py": update}, "--path", "10", **settings)
            self.assertIn("a quick run", self.private.read_text())
            return rows["UPG-1"]["state"], None, None, done
        for start, number, waits in (("home", 4, True), ("gateway", 4, False), ("gateway", 10, True)):
            with self.subTest(start, path=number), turn.open("a") as held:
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
                    state, _, _, done = tried(number, seconds=60, extra={"V3_START": start})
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
        self.assertIn("1 of 44 checks are closed", done.stdout)
        # The same, on main and with its own test, but without the third machine.
        done = every(systems=2)
        self.assertRegex(done.stdout, r"CC-4 +NO RESULT +PASS +PASS +not run +Linux x86-64: not run", done.stderr)
        self.assertIn("0 of 44 checks are closed. 0 pass", done.stdout)
        # A test that is not the one in the commit, and a main that nobody can find, close nothing.
        for changed in (every(test_sha256="a" * 64), every(test_file="scripts/v3-acceptance/path-04-other.py"),
                        every(main="no-such-branch")):
            self.assertRegex(changed.stdout, r"CC-4 +passes on all 3 +PASS +PASS +PASS", changed.stderr)
            self.assertIn("0 of 44 checks are closed. 1 pass on Mac ARM64, Linux ARM64, Linux x86-64", changed.stdout)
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

    def test_perf_1_refuses_an_unreadable_or_unrelated_release(self):
        receipt = self.root / "perf.json"
        receipt.write_text("{}")
        manifest = self.root / "release.json"
        payload = {"channel": "stable", "source": {"commit": self.commit}, "platforms": {}}
        for text in (None, "{", "{}", json.dumps({"payload": None}),
                     json.dumps({"payload": dict(payload, source={"commit": "0" * 40})}),
                     json.dumps({"payload": dict(payload, channel="canary")})):
            with self.subTest(text=text):
                if text is not None:
                    manifest.write_text(text)
                done, _ = self.combine(("Darwin-arm64", {}, {"commit": self.commit}),
                                       options=["--perf", str(receipt), "--release", str(self.root)])
                self.assertNotEqual(done.returncode, 0)
                self.assertIn("refused:", done.stderr)
                self.assertIn("release.json", done.stderr)
                self.assertNotIn("Traceback", done.stderr)

    def test_component_archives_require_distinct_regular_files_inside_the_app(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            import combine
        archive = self.root / "artifacts/app.tar.gz"
        archive.parent.mkdir()
        for names in (["../a"], ["./a"], ["dir//a"], ["link"], ["a", "a"], []):
            with self.subTest(names=names):
                with tarfile.open(archive, "w:gz") as package:
                    for name in names:
                        member = tarfile.TarInfo("documents/" + name)
                        if name == "link":
                            member.type, member.linkname = tarfile.SYMTYPE, "a"
                        package.addfile(member)
                info = {"release_path": archive.name, "extract_path": "documents", "size": archive.stat().st_size,
                        "checksum": "sha256:" + hashlib.sha256(archive.read_bytes()).hexdigest()}
                release = ("digest", "linux-arm64", {"documents": {"platforms": {"*": info}}}, self.root / "elastos")
                with self.assertRaisesRegex(ValueError, "invalid component file" if names else "empty component archive"):
                    list(combine.component_files(self.root, release, "documents"))

    def test_perf_1_needs_its_measurement_on_three_systems(self):
        tree, mib = self.root / "harness", 1024 * 1024
        (tree / "elastos").mkdir()
        (tree / "elastos/perf-budgets.json").write_text(json.dumps({
            "standard_app_package_mib": 2, "first_app_open_ms": 500, "app_helper_memory_mib": 24,
            "home_idle_memory_mib": 250}))
        gate = tree / "scripts/perf-gate.py"
        gate.write_text("# the gate\n")
        (tree / "scripts/perf-gate-home.mjs").write_text("// the browser half\n")
        journey = tree / "scripts/lib/journey.mjs"
        journey.parent.mkdir()
        journey.write_text("// the desktop actions\n")
        self.git("init", "-q", "-b", "main", tree=tree)
        commit = self.save(tree)
        source = {"commit": commit, "clean": True, "tree": self.git("rev-parse", "HEAD^{tree}", tree=tree)}
        browser = tree / "scripts/perf-gate-home.mjs"
        parts = {path.relative_to(tree).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
                 for path in (gate, browser, journey, tree / "elastos/perf-budgets.json",
                              tree / "scripts/v3-acceptance/perf_rules.py")}
        measured_by = parts.pop("scripts/perf-gate.py")
        systems = ("Darwin-arm64", "Linux-x86_64", "Linux-aarch64", "Linux-aarch64-home-server")

        release = self.root / "release"
        (release / "artifacts").mkdir(parents=True)
        platforms = {"Darwin-arm64": "aarch64-darwin", "Linux-x86_64": "x86_64-linux",
                     "Linux-aarch64": "aarch64-linux", "Linux-aarch64-home-server": "aarch64-linux"}
        binaries, workers = {}, {}
        artifacts = release / "artifacts"
        worker = "elastos-component-worker"
        program = b"the component"
        card = b'{"execution":"component"}'

        def add_card(package, name):
            member = tarfile.TarInfo(f"{name}/capsule.json")
            member.size = len(card)
            package.addfile(member, io.BytesIO(card))

        archive = artifacts / "documents.tar.gz"
        with tarfile.open(archive, "w:gz") as package:
            add_card(package, "documents")
            member = tarfile.TarInfo("documents/app.wasm")
            member.size = len(program)
            package.addfile(member, io.BytesIO(program))

        def bundle(path, data):
            files = f"{path} {hashlib.sha256(data).hexdigest()}\ncapsule.json {hashlib.sha256(card).hexdigest()}\n"
            return hashlib.sha256(files.encode()).hexdigest()

        terminal = artifacts / "home-cli.tar.gz"
        with tarfile.open(terminal, "w:gz") as package:
            add_card(package, "home-cli")
            member = tarfile.TarInfo("home-cli/bin/home-cli")
            member.mode, member.size = 0o755, 3
            package.addfile(member, io.BytesIO(b"cli"))

        def descriptor(path):
            return {"sha256": hashlib.sha256(path.read_bytes()).hexdigest(), "size": path.stat().st_size}

        def asset(path):
            return {"release_path": path.name, "checksum": "sha256:" + descriptor(path)["sha256"],
                    "size": path.stat().st_size}

        for platform, setup in (("aarch64-darwin", "darwin-arm64"), ("x86_64-linux", "linux-amd64"),
                                ("aarch64-linux", "linux-arm64")):
            binary = artifacts / f"elastos-{platform}"
            binary.write_bytes(platform.encode())
            helper = artifacts / f"{worker}-{setup}"
            helper.write_bytes(setup.encode())
            provider = artifacts / f"localhost-provider-{setup}"
            provider.write_bytes(provider.name.encode())
            workers[platform] = descriptor(helper)["sha256"]
            manifest = artifacts / f"components-{platform}.json"
            external = {
                worker: {"platforms": {setup: asset(helper)}},
                "localhost-provider": {"platforms": {setup: asset(provider)}},
                "home-cli": {"install_path": "capsules/home-cli",
                             "platforms": {setup: dict(asset(terminal), extract_path="home-cli")}},
                "documents": {"install_path": "capsules/documents",
                              "platforms": {"*": dict(asset(archive), extract_path="documents")}}}
            manifest.write_text(json.dumps({"profiles": {"home": {"components": [worker, "home-cli", "documents"]}},
                                            "external": external}))
            binaries[platform] = {"binary": descriptor(binary), "components": descriptor(manifest)}
            if setup.startswith("linux-"):
                second = artifacts / f"elastos-{platform}-glibc"
                second.write_bytes(second.name.encode())
                binaries[platform]["glibc"] = {"min_version": "2.35", "binary": descriptor(second)}
        (release / "release.json").write_text(json.dumps({"payload": {
            "channel": "stable", "source": {"commit": commit}, "platforms": binaries}}))

        # Measure the files the gate actually installs, including in the home server kit.
        perf = runpy.run_path(str(HERE / "perf-gate.py"))
        installed, runtimes, helpers_staged = {}, {}, {}
        template = json.loads((HERE.parent / "components.json").read_text())["external"]
        (self.root / "components.json").write_text(json.dumps({"external": {
            name: template[name] for name in (worker, "localhost-provider", "home-cli", "documents")}}))
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]), mock.patch.dict(os.environ), \
                mock.patch.dict(perf["install"].__globals__, ROOT=self.root):
            for machine in systems:
                data = self.root / machine
                apps, programs = data / "release-apps", data / "bin"
                os.environ["V3_BIN"] = str(programs)
                perf["stage_release"](release, commit, machine, ["documents", "home-cli"], apps, programs)
                self.assertEqual((apps / "home-cli/bin/home-cli").stat().st_mode & 0o777, 0o755)
                self.assertEqual((apps / "documents/app.wasm").stat().st_mode & 0o777, 0o644)
                for name in ("elastos", worker, "localhost-provider"):
                    self.assertEqual((programs / name).stat().st_mode & 0o777, 0o755)
                self.assertEqual((programs / "localhost-provider").read_bytes(),
                                 b"localhost-provider-" + (programs / worker).read_bytes())
                runtimes[machine] = "sha256:" + perf["sha256_of"](programs / "elastos")
                helpers_staged[machine] = perf["sha256_of"](programs / worker)
                self.assertEqual(runtimes[machine], "sha256:" + binaries[platforms[machine]]["binary"]["sha256"])
                self.assertEqual(helpers_staged[machine], workers[platforms[machine]])
                (data / "components.json").write_text('{"external": {}}')
                home = types.SimpleNamespace(data=data, install=lambda edit: edit(home) or home)
                with mock.patch.object(subprocess, "run", return_value=types.SimpleNamespace(stdout="cid x")) as called:
                    perf["install"](types.SimpleNamespace(Home=lambda _: home), data, ["documents", "home-cli"], apps)
                self.assertEqual([Path(call.args[0][0]).name for call in called.call_args_list], ["bundle-cid"] * 2)
                installed[machine] = perf["component_hashes"](data, ["documents", "home-cli"])
                self.assertEqual(installed[machine], {"documents": bundle("app.wasm", program),
                                                      "home-cli": bundle("bin/home-cli", b"cli")})
                self.assertEqual(set(json.loads((data / "components.json").read_text())["external"]), {"documents", "home-cli"})
            kit, direct = self.root / "kit", self.root / "direct"
            self.assertEqual(perf["stage_release"](release, commit, "Linux-aarch64", [], apps, kit, pack=True), "2.35")
            self.assertEqual(perf["stage_release"](release, commit, "Linux-aarch64", [], apps, direct,
                                                   system_glibc="2.36"), "glibc")
            self.assertEqual((kit / "elastos-primary").read_bytes(), b"aarch64-linux")
            self.assertEqual((kit / "elastos-glibc").read_bytes(), b"elastos-aarch64-linux-glibc")
            self.assertEqual((direct / "elastos").read_bytes(), (kit / "elastos-glibc").read_bytes())
            for file, error in (("elastos-aarch64-linux", SystemExit), (f"{worker}-linux-arm64", ValueError),
                                ("localhost-provider-linux-arm64", ValueError)):
                changed = artifacts / file
                saved = changed.read_bytes()
                changed.write_bytes(b"x" * len(saved))
                with self.subTest(file=file), self.assertRaises(error):
                    perf["stage_release"](release, commit, "Linux-aarch64", [], apps, self.root / file)
                changed.write_bytes(saved)

        def state(change=None, on="Linux-aarch64", machines=systems, model="Example Board", artifacts=release):
            paths = []
            for machine in machines:
                label = "Linux aarch64" if machine == "Linux-aarch64-home-server" else machine.replace("-", " ")
                own = {"open": {"value": 9}, "helper": {"value": 1.0}, "idle": {"value": 1.0},
                       "package": {"value": 1.0}}
                receipt = {"source": dict(source), "target_machine": machine,
                           "runtime": "primary", "system_glibc": "2.9" if machine.startswith("Linux") else "",
                           "machine": f"{label}, 8 cores, Some Processor", "gate_sha256": measured_by,
                           "gate_parts_sha256": dict(parts),
                           "runtime_sha256": runtimes[machine],
                           "build": "shipped", "start": "home",
                           "helper_basis": "started by Home, running Documents", "packages": {"documents": mib, "home-cli": mib},
                           "rounds": [{"start": "home", "open_ms": 9, "idle": {"total": mib}, "not_running": [],
                                       "faults": [], "worker_sha256": helpers_staged[machine],
                                       "component_sha256": dict(installed[machine]),
                                       "steps": [{"name": "runtime-compiled", "ms": 2.0}],
                                       "compiled_during_open": True, "helper_pid": 42, "own_reading": dict(own),
                                       "idle_after_first_app": {"programs": [
                                           {"program": "elastos-component-worker", "pid": 42, "bytes": mib}]}}
                                      for _ in range(5)],
                           "results": {name: {"values": [9], "counted": 9, "holds": True}
                                       for name in ("package", "open", "helper", "idle")},  # its own verdict
                           "server": {"model": "Example Board", "cores": 4, "memory_mib": 1953,
                                      "home_server": machine == "Linux-aarch64-home-server"}}
                if change and machine == on:
                    change(receipt)
                paths += ["--perf", str(self.root / f"{machine}.json")]
                Path(paths[-1]).write_text(json.dumps(receipt))
            done, rows = self.combine(("Darwin-arm64", {}, {"commit": commit}), ("Linux-aarch64", {}, {"commit": commit}),
                                      options=["--main", "main", *paths,
                                               *(["--home-server-model", model] if model else []),
                                               *(["--release", str(artifacts)] if artifacts else [])])
            self.assertEqual(done.returncode, 0, done.stderr)
            told = [line for line in done.stdout.splitlines() if line.startswith("PERF-1 on ")]
            self.assertTrue(all("(8 cores, Some Processor): " in line for line in told), told)
            self.notes, self.told = "\n".join(told), done.stdout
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
        idle = each("idle", "total")

        def opened(values):
            """The gate and Home itself read the same openings."""
            def change(receipt):
                each("open_ms")(values)(receipt)
                for row, value in zip(receipt["rounds"], values):
                    row["own_reading"] = {**row["own_reading"], "open": {"value": value}}
            return change
        helpers = each("idle_after_first_app", "programs")

        def helper(size, pid=42):
            return [{"program": "elastos-component-worker", "pid": pid, "bytes": size}]
        self.assertEqual(state(), ("PASS", True))
        self.assertRegex(self.told, r"(?m)^PERF-1 +closed +PASS +PASS +PASS +PASS *$")
        rules = self.run_py.with_name("perf_rules.py")
        with rules.open("a") as file:
            file.write("# not the one on main\n")
        self.assertEqual(state(), ("PASS", False))
        self.assertIn("this runner is not the one on main", self.told)
        shutil.copy2(SOURCE / "perf_rules.py", rules)

        def only_documents(receipt):
            receipt["packages"].pop("home-cli")
            for row in receipt["rounds"]:
                row["component_sha256"].pop("home-cli")

        def glibc(receipt, version="2.35"):
            program = binaries[platforms[receipt["target_machine"]]]["glibc"]["binary"]
            receipt.update(runtime="glibc", system_glibc=version, runtime_sha256="sha256:" + program["sha256"])

        for label, change, wanted in (
                ("incomplete app list and hashes", only_documents, "NO RESULT"),
                ("missing build", lambda r: r.pop("runtime"), "NO RESULT"),
                ("missing host version", lambda r: r.pop("system_glibc"), "NO RESULT"),
                ("host uses second program", lambda r: r.update(system_glibc="2.36"), "NO RESULT"),
                ("old host", lambda r: glibc(r, "2.9"), "NO RESULT"),
                ("missing compile", each("steps")([[]]), "NO RESULT"),
                ("no duration", each("steps")([[{"name": "runtime-compiled"}]]), "NO RESULT"),
                ("invalid duration", each("steps")([[{"name": "runtime-compiled", "ms": True}]]), "NO RESULT"),
                ("prepared too", each("steps")([[{"name": "runtime-compiled", "ms": 0},
                                                 {"name": "runtime-prepared", "ms": 1}]]), "FAIL")):
            with self.subTest(label):
                self.assertEqual(state(change), (wanted, False))
        for machine in systems[1:]:
            with self.subTest(machine):
                self.assertEqual(state(glibc, machine), ("PASS", True))
        second = artifacts / "elastos-aarch64-linux-glibc"
        saved = second.read_bytes()
        second.write_bytes(b"x" * len(saved))
        self.assertEqual(state(glibc), ("NO RESULT", False))
        second.write_bytes(saved)
        for field, value, verdict in (("worker_sha256", "a" * 64, "NO RESULT"),
                                      ("faults", ["FAIL"], "FAIL"), ("faults", ["NO RESULT"], "NO RESULT"),
                                      ("component_sha256", dict(installed["Linux-aarch64"], documents="a" * 64), "NO RESULT"),
                                      ("component_sha256", {}, "NO RESULT")):
            with self.subTest(field=field, value=value):
                self.assertEqual(state(each(field)([value])), (verdict, False))
        for file in (archive, artifacts / f"{worker}-linux-arm64", artifacts / "components-x86_64-linux.json"):
            with self.subTest(artifact=file.name):
                saved = file.read_bytes()
                file.write_bytes(saved[:-1] + bytes([saved[-1] ^ 1]))
                self.assertEqual(state(), ("NO RESULT", False))
            file.write_bytes(saved)
        self.assertEqual(state(model=None), ("NO RESULT", False))
        self.assertEqual(state(model="Another board"), ("NO RESULT", False))
        self.assertEqual(state(artifacts=None), ("NO RESULT", False))
        mac = release / "artifacts/elastos-aarch64-darwin"
        mac.write_bytes(b"another build")
        self.assertEqual(state(), ("NO RESULT", False))
        mac.write_bytes(b"aarch64-darwin")
        self.assertEqual(state(lambda r: r.pop("results")), ("PASS", True))  # nobody reads the gate's own verdict
        self.assertEqual(self.notes.count("opening an app 9 of 500 ms, Home at rest"), 4, self.notes)
        # The promise names a small home server. A large ARM machine shows a fault, but never stands in for one.
        for large in (lambda r: r["server"].update(home_server=False), lambda r: r.pop("server")):
            self.assertEqual(state(large, on="Linux-aarch64-home-server"), ("NO RESULT", False))
            self.assertIn("no small ARM home server was measured", self.told)
            self.assertEqual(state(lambda r: (large(r), opened([501] * 5)(r)), on="Linux-aarch64-home-server"), ("FAIL", False))
        self.assertEqual(state(), ("PASS", True))
        self.assertNotIn("no small ARM home server was measured", self.told)
        # What a home server sends back when it could not measure is no reading, and the table says why.
        why = {"kit": "f" * 64, "result": "NO RESULT", "why": "Home already runs on this computer.",
               "server": {"model": "Example Board", "home_server": True}}
        self.assertEqual(state(lambda r: (r.clear(), r.update(why)), on="Linux-aarch64-home-server"), ("NO RESULT", False))
        self.assertIn("PERF-1: a home server gave no reading: Home already runs on this computer.", self.told)
        # Other programs kept the machine busy: a slow opening is nobody's fault, a large Home still is one.
        busy = each("calm")([{"calm": False, "load": 9.0}])
        # One busy round, and every opening over the limit: the calm rounds already show a slow Home.
        self.assertEqual(state(lambda r: (busy(r), opened([501] * 5)(r))), ("FAIL", False))
        self.assertEqual(state(busy), ("PASS", True))
        self.assertEqual(state(lambda r: (busy(r), idle([251 * mib])(r))), ("FAIL", False))
        # Calm rounds within the limit, and the median over it because of busy rounds: no result.
        mixed_calm = each("calm")([{"calm": True}, {"calm": True}, {"calm": False}, {"calm": False}, {"calm": False}])
        self.assertEqual(state(lambda r: (mixed_calm(r), opened([400, 400, 900, 900, 900])(r))), ("NO RESULT", False))
        four_calm = each("calm")([{"calm": True}, {"calm": True}, {"calm": True}, {"calm": True}, {"calm": False}])
        self.assertEqual(state(lambda r: (four_calm(r), opened([550, 550, 550, 550, 400])(r))), ("FAIL", False))
        # One slow round on a calm machine is Home's own, whatever came after it.
        one_calm = each("calm")([{"calm": True}, {"calm": False}, {"calm": False}, {"calm": False}, {"calm": False}])
        self.assertEqual(state(lambda r: (one_calm(r), opened([550, 900, 900, 900, 900])(r))), ("FAIL", False))
        two_calm = each("calm")([{"calm": True}, {"calm": True}, {"calm": False}, {"calm": False}, {"calm": False}])
        self.assertEqual(state(lambda r: (two_calm(r), opened([400, 602, 900, 900, 900])(r))), ("FAIL", False))
        self.assertEqual(state(lambda r: (two_calm(r), opened([550, 550, 900, 900, 900])(r))), ("FAIL", False))
        # Exactly 500 ms still holds.
        self.assertEqual(state(lambda r: (four_calm(r), opened([400, 400, 500, 500, 900])(r))), ("NO RESULT", False))
        self.assertEqual(state(lambda r: (four_calm(r), opened([400, 400, 400, 501, 900])(r))), ("FAIL", False))
        self.assertEqual(state(lambda r: (one_calm(r), opened([400, 900, 900, 900, 900])(r),
                                          r["packages"].update(documents=2 * mib + 1))), ("FAIL", False))
        self.assertEqual(state(machines=()), ("NO RESULT", False))
        # Ordinary ARM alone cannot stand in for the reference home server; a simulated home server cannot either.
        self.assertEqual(state(machines=("Darwin-arm64", "Linux-x86_64", "Linux-aarch64")), ("NO RESULT", False))
        self.assertEqual(state(lambda r: r.update(target_machine="Linux-aarch64-home-server-simulated"),
                               on="Linux-aarch64-home-server"), ("NO RESULT", False))
        for missing in systems:
            self.assertEqual(state(machines=[name for name in systems if name != missing]), ("NO RESULT", False))
        for name, change, wanted in (
                ("too slow once, though median is 9", opened([9, 9, 9, 9, 501]), "FAIL"),
                ("too large once", idle([mib, mib, mib, mib, 251 * mib]), "FAIL"),
                ("a helper too large once", helpers([helper(mib)] * 4 + [helper(25 * mib)]), "FAIL"),
                ("an app too large", lambda r: r["packages"].update(big=3 * mib), "FAIL"),
                ("prepared start instead of cold compile", each("compiled_during_open")([True, True, False, True, True]), "FAIL"),
                ("missing compile status", each("compiled_during_open")([True, None, True, True, True]), "NO RESULT"),
                ("unmatched helper pid", helpers([helper(mib, pid=99)] + [helper(mib)] * 4), "NO RESULT"),
                ("missing own_reading", each("own_reading")([None, {}, {}, {}, {}]), "NO RESULT"),
                ("own_reading disagrees on package",
                 lambda r: r["rounds"][0]["own_reading"].update(package={"value": 1.9}), "FAIL"),
                ("own_reading disagrees on open",
                 lambda r: r["rounds"][0]["own_reading"].update(open={"value": 450}), "FAIL"),
                ("one opening value", opened([9, None, None, None, None]), "NO RESULT"),
                ("one idle value", idle([mib, None, None, None, None]), "NO RESULT"),
                ("a reading of nothing", opened([0, 0, 9, 9, 9]), "NO RESULT"),
                ("a helper in one round of five", helpers([helper(mib), [], [], [], []]), "NO RESULT"),
                ("no app measured", lambda r: r.update(packages={}), "NO RESULT"),
                ("one round", lambda r: r.update(rounds=r["rounds"][:1]), "NO RESULT"),
                ("another tree", lambda r: r["source"].update(tree="d" * 40), "NO RESULT"),
                ("no program", lambda r: r.update(runtime_sha256=None), "NO RESULT"),
                ("another program", lambda r: r.update(runtime_sha256="sha256:" + "a" * 64), "NO RESULT"),
                ("near but over", lambda r: (opened([450] * 5)(r),
                                            r["rounds"][0]["own_reading"]["open"].update(value=600)), "FAIL"),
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
                ("missing journey", lambda r: r["gate_parts_sha256"].pop("scripts/lib/journey.mjs"), "NO RESULT"),
                ("missing compile rules", lambda r: r["gate_parts_sha256"].pop("scripts/v3-acceptance/perf_rules.py"), "NO RESULT"),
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

    def test_a_browser_that_ended_by_itself_is_named_with_its_end(self):
        """Playwright writes the browser's whole command before that. What a test saw before it stays."""
        one_line, switches = self.helper("v3home").one_line, " ".join(f"--switch-{n}=of-the-browser" for n in range(40))
        end = "[pid=71] <process did exit: exitCode=null, signal=SIGTRAP>"
        for after in (f"\n  - <launched> pid=71\n  - {end}", f"\n  - {end}"):
            told = one_line(f"browserContext.close: the browser has been closed\nBrowser logs:\n\n<launching> /a/chrome {switches}{after}")
            self.assertTrue(told.startswith("browserContext.close: the browser has been closed Browser logs: "), told)
            self.assertTrue(told.endswith(end), told)
            self.assertNotIn("--switch", told)
        self.assertEqual(one_line("a <b> [pid=1] - c"), "a <b> [pid=1] - c")
        for ending in ("\nsignal=SIGTRAP", "\r\nexitCode=9", ""):
            with self.subTest(ending):
                text = "closed\n<launching> /private/path --arg=one\u2028two [pid=42] --private=three"
                self.assertEqual(one_line(text + ending), ("closed " + ending.strip()).strip())
        self.assertEqual(one_line("closed\n<launching> /private/path --arg=x\nsignal=SIGTRAP"), "closed signal=SIGTRAP")

    def test_paths_that_were_not_run_say_so(self):
        _, rows, _ = self.table({"path-04-a.py": RAN + 'proven("ok")\n'}, "--path", "4")
        self.assertEqual(rows["CORE-1"]["state"], "NOT CONNECTED")
        self.assertFalse(rows["CORE-1"]["ran"])

    def test_path_28_hears_only_an_app_that_is_there(self):
        """An app that was not installed asked for nothing, so nothing is known about who gets the conversations."""
        asks = (SOURCE / "path-28-sealed-assistant.py").read_text().split("\nwith Case(")[0]
        asks = "def another_app_gets_nothing(" + asks.split("\ndef another_app_gets_nothing(")[1]
        beside = """import re, notes_app
from v3home import NoResult, one_line
RECORD, STRANGER = "record", "stranger"
whole_interface = edit_manifest = lambda *_, **__: None
"""
        for there, said, state in ((True, "reader refused: denied", "PASS"), (True, "reader get: all of it", "FAIL"),
                                   (False, "reader refused: denied", "NO RESULT")):
            with self.subTest(f"installed: {there}, {said}"):
                self.assertEqual(self.one(beside + asks + RAN + f"""home = c.homes[0]
  reply = lambda **more: type("Reply", (), dict(status=200, **more))()
  (home.folder / "stranger/src").mkdir(parents=True)
  home.run = home.build_app = lambda *_: None
  home.install_app = lambda *_: ({there}, "bafy")
  home.launch, home.open_app = lambda *_: reply(json=dict(id="app-1")), lambda *_: "token"
  home.get, home.app = lambda *_: reply(text="{said}"), lambda *_, **__: reply(text="")
  proven(another_app_gets_nothing(home))
""", seconds=30)[0], state)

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

    def test_a_helper_that_runs_twice_is_inside_only_when_both_are(self):
        """Home starts did-provider in its own process and in the one for apps. The second look hid the first one."""
        boxes = self.helper("helper_boxes")
        (self.root / "bin").mkdir()
        (self.root / "bin/did-provider").write_bytes(b"did")
        copies = [self.root / f"provider-copies/{place}/did-provider" for place in "ab"]
        for copy in copies:
            copy.parent.mkdir(parents=True)
            copy.write_bytes(b"did")
        home = mock.Mock(data=self.root, **{"children.return_value": [(101, str(copies[0])), (202, str(copies[1]))]})
        with mock.patch.object(boxes, "program", lambda _, command: Path(command)):
            self.assertEqual(boxes.helpers(home), {"did-provider": [101, 202]})
        for before, now, loose, inside in (
                ({101: True, 202: True}, {101: True, 202: True}, False, True),
                ({101: False, 202: True}, {101: False, 202: True}, True, False),
                ({101: True, 202: False}, {101: True, 202: False}, True, False),
                ({101: True}, {101: True, 202: False}, False, False),  # it may just be starting
                ({101: False}, {202: True}, False, False),
                ({101: True, 202: True}, {101: True, 303: True}, False, True),
                ({}, {101: True}, False, False)):
            with self.subTest(before=before, now=now):
                self.assertEqual(boxes.loose_and_inside({"did-provider": before}, {"did-provider": now}),
                                 (["did-provider"] * loose, ["did-provider"] * inside))
        shut = "stand-in did-provider: read=denied list=denied write=denied link=denied reached= absent= end\n"
        loose = "stand-in did-provider: read=OPEN list=denied write=denied link=denied reached=wallet:read, absent=chain, end\n"
        self.assertEqual(boxes.reports(shut * 2), {"did-provider": (boxes.SHUT, set(), set())})
        for text in (loose + shut, shut + loose):
            with self.subTest(text=text):
                told = boxes.reports(text)["did-provider"]
                self.assertEqual(told, ("read=OPEN list=denied write=denied link=denied", {"wallet:read"}, {"chain"}))
                self.assertEqual(boxes.too_much("did-provider", told), ["the device key", "wallet:read"])

    def helper(self, name):
        """A shared helper of the path files, loaded as they load it."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            return importlib.import_module(name)

    def of_path(self, number):
        """What a path file defines before its first check."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]), mock.patch("v3home.PAGES", ()):
            return importlib.import_module("path_parts").of_path(number)

    def test_path_5_measures_the_launch_and_not_the_test_s_own_wait(self):
        """The wait for quiet before a refusal takes 3 s or 10 s, whatever the chain does. It must not count as the chain's."""
        refused, clock = self.of_path(5)["refused"], [0.0]

        def passes(seconds, answer=None):
            clock[0] += seconds
            return answer
        watch = mock.MagicMock(return_value=mock.MagicMock(seen=[]))
        watch.return_value.__enter__.return_value = watch.return_value
        home = types.SimpleNamespace(launch=lambda cid: passes(2, types.SimpleNamespace(status=403, text="no pass")))
        for quiet in (3.4, 10.2):
            with mock.patch.dict(refused.__globals__, settled=lambda home: passes(quiet), workers=lambda home: [], Watch=watch,
                                 time=types.SimpleNamespace(monotonic=lambda: clock[0])):
                self.assertAlmostEqual(refused(home, "cid", 403, "no pass", "what"), 2)

    def test_a_pipe_of_another_home_of_this_account_is_not_taken_for_one_s_own(self):
        same, folder = self.helper("same_computer"), Path(tempfile.mkdtemp(prefix="pipes-", dir="/tmp"))
        self.addCleanup(shutil.rmtree, folder)
        listens = ("import socket, sys, time\nhere = [socket.socket(socket.AF_UNIX) for _ in sys.argv[1:]]\n"
                   "for one, name in zip(here, sys.argv[1:]): one.bind(name); one.listen()\nprint(1, flush=True); time.sleep(60)")
        homes = []
        for names in (("one", "two"), ("foreign",)):
            homes.append(subprocess.Popen([sys.executable, "-c", listens, *(str(folder / name) for name in names)],
                                          stdout=subprocess.PIPE))
            self.addCleanup(homes[-1].stdout.close)
            self.addCleanup(homes[-1].wait)
            self.addCleanup(homes[-1].kill)
            homes[-1].stdout.readline()
        with socket.socket(socket.AF_UNIX) as gone:  # its program has ended, and its name stays
            gone.bind(str(folder / "left behind"))
        mine, _ = homes
        # The second pipe belongs to a process that Home started.
        home = types.SimpleNamespace(process=mock.Mock(pid=1), host=2, children=lambda: [(mine.pid, "apps")])
        with mock.patch.object(same, "FOLDER", folder):
            self.assertEqual(same.pipes(), {folder / name for name in ("one", "two", "foreign", "left behind")})
            self.assertEqual(same.own(home, set()), {folder / "one", folder / "two"})
            self.assertEqual(same.own(home, {folder / "one"}), {folder / "two"})
            home.start = home.enrol = lambda *_, **__: None
            home.until = lambda sign, seconds: sign()
            folder.chmod(0o711)
            with mock.patch.object(same, "pipes", side_effect=[set()] + [same.pipes()] * 9), \
                    mock.patch.object(same.people_app, "People"):
                self.assertEqual(same.begin(home, "Bob"), {folder / "one", folder / "two"})

    def test_a_line_that_goes_away_is_watched_in_one_open_window(self):
        places, order = self.helper("two_places"), []
        home = types.SimpleNamespace(open_app=lambda name: order.append(name) or "the window", until=lambda sign, seconds: any(
            sign() for _ in range(9)))
        states = iter(["connected", "connected", "connected", "away"])

        def app(path, question, token):
            order.append(token)
            return types.SimpleNamespace(status=200, json={"lines": [{"name": "Bob", "state": next(states)}]})
        home.app = app
        places.away_is_shown(places.Place(home), types.SimpleNamespace(stop=lambda: order.append("Bob ends")))
        self.assertEqual(order, ["system", "the window", "Bob ends", "the window", "the window", "the window"])

    def test_the_app_of_every_block_is_pressed_on_the_screen_that_stays(self):
        """It draws a second time when it hears that it was opened. A press on the first screen is answered with 409."""
        kit = self.helper("kit_journey")

        class Pressed(Exception):
            pass

        def frame(*wanted, **_):
            for number, words in ((1, "Every block"), (2, "Every block, Last: Opened")):
                if all(one in words for one in wanted):
                    return {"revision": number, "said": words, "nodes": [
                        {"kind": kind, "alerts": 0} for kind in sorted(kit.KINDS)]}
            raise AssertionError(wanted)

        def press(_, asked, *more, **named):
            raise Pressed(asked["revision"] if isinstance(asked, dict) else more[0])
        shown = mock.MagicMock(screen=frame, send=lambda kind, app, revision, *_, **__: press(kind, app, revision))
        shown.__enter__.return_value = shown
        with mock.patch.multiple(kit, sign_and_open=lambda *_: shown, make_every_block=mock.Mock(), changed=lambda frame: False,
                                 session=lambda shown: ("app", "token")):
            for walk in (lambda: kit.every_block("program", "folder"),
                         lambda: kit.in_home([(types.SimpleNamespace(frame=lambda app, want: frame(want), post=press), "app")])):
                with self.assertRaises(Pressed) as pressed:
                    walk()
                self.assertEqual(pressed.exception.args, (2,))

    def test_what_a_person_sets_waits_while_home_saves_what_they_set_before(self):
        system = self.helper("system_app")
        for grey, ends in ((3, "ok"), (10 ** 6, "never showed accent ready")):
            app, state = object.__new__(system.System), {"looks": 0, "tries": 0}
            app.home = types.SimpleNamespace(until=lambda sign, seconds: any(sign() for _ in range(9)))
            app.after, app.windows, app.questions, app.notices, app.run, app.token = 0, {}, [], [], "run", "token"

            def ask(part, body=None, **query):
                free = state["looks"] > grey
                if part == "say":
                    state["tries"] += 1
                    return types.SimpleNamespace(status=200, json=[{"ok": {}} if free else {"refused": {"why": "unavailable"}}])
                state["looks"] += 1
                body = {"choice": {"chosen": ["blue"], "enabled": state["looks"] > grey}}
                return types.SimpleNamespace(status=200, json={"revision": 1, "windows": [
                    {"id": 0, "order": ["accent"], "elements": [{"id": "accent", "body": body}], "rows": {}}]})
            app.ask = ask
            with self.subTest(grey), contextlib.nullcontext() if ends == "ok" else self.assertRaisesRegex(system.NoResult, ends):
                app.choose("accent", "green")
            self.assertLessEqual(state["tries"], 2, "it pressed a grey control again and again")

    def test_a_finger_stays_on_the_key_until_the_game_has_drawn(self):
        games, order = self.helper("games_app"), []
        screen = object.__new__(games.Screen)
        screen.did = lambda what: order.append(what["key"][1]["down"])
        pressed = self.of_path(31)["pressed"]
        with mock.patch.dict(pressed.__globals__, after=lambda seen, pictures: order.append((seen, pictures))):
            pressed(screen, "seen", "KeyX")
        self.assertEqual(order, [True, ("seen", 6), False, ("seen", 6)])

    def test_a_program_of_somebody_else_whose_words_are_no_text_spoils_no_result(self):
        """The list of processes has everybody's. A cut letter or a strange line end in one of them ended a whole walk."""
        odd = subprocess.Popen([sys.executable, "-I", "-S", "-c", "import time; time.sleep(60)",
                                b"cut \xe2", "two\u2028lines \x85".encode(), os.fsencode(self.root / "own")])
        self.addCleanup(odd.wait)
        self.addCleanup(odd.kill)
        rows = self.helper("v3home").table_of_processes()
        self.assertIn("own", rows[odd.pid][1])
        self.assertFalse(any(parent == odd.pid for parent, _ in rows.values()), "the fixture started a child")
        self.assertIn(odd.pid, [row[0] if isinstance(row, tuple) else row for row in self.helper("run").processes(self.root)])

    def test_only_lf_ends_a_process_row(self):
        home, runner = self.helper("v3home"), self.helper("run")
        pid, parent = os.getpid() + 1, os.getuid()
        command = b"/cut\xe2" + "two\u2028lines\u0085more ".encode() + os.fsencode(self.root / "own")
        raw = f"{pid} {parent} ".encode() + command + b"\n"
        whole = command.decode(errors="replace")

        def ps(args, **options):
            self.assertEqual(args[0], "ps")
            return subprocess.CompletedProcess(args, 0, raw.decode(errors=options["errors"]))

        with mock.patch.object(sys, "path", sys.path.copy()), mock.patch.object(subprocess, "run", ps):
            self.assertEqual(home.table_of_processes(), {pid: (parent, whole)})
            self.assertEqual(runner.processes(self.root), [pid])
            with self.subTest("worker"):
                self.assertEqual(home.script("app-worker-acceptance").processes(), [(pid, parent, whole)])
            with self.subTest("performance"):
                name = whole if sys.platform == "darwin" else whole.split(" ", 1)[0]
                self.assertEqual(home.script("perf-gate").family(pid), {pid: Path(name)})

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
        # Even if the build gives the same bytes, the record must cover this source.
        (project / "lib.rs").write_text("the app of tomorrow")
        for name in ("bafy", "bafz"):
            elastos.write_text(f"#!/bin/sh\necho '{json.dumps(dict(good, bundle_cid=name))}'\n")
            with self.subTest(name), mock.patch.object(sealed, "RECORD", self.root / "record.json"), \
                    mock.patch.dict(os.environ, home.env, clear=True), \
                    self.assertRaisesRegex(AssertionError, "the record of every system.*changed after the record was made"):
                sealed.build(home, project)

    def test_a_worker_that_comes_at_the_last_moment_is_seen(self):
        """A look takes time. A worker that starts after a look passed it, and before the watch ends, is running."""
        found, home, worker = self.home_with_a_worker()
        looking, ended, running, looks = threading.Event(), threading.Event(), [], []

        def children():
            rows = list(running)
            if threading.current_thread() is not threading.main_thread():
                looks.append(1)
                if len(looks) > 1:  # whoever opens the watch waits for the first look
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
        home.process = None  # there is no process below which the quick look could look
        return found, home, str(worker)

    def test_a_watch_is_awake_before_the_test_goes_on(self):
        """The first look reads the programs that run already. A worker that came meanwhile, and went, was missed."""
        found, home, _ = self.home_with_a_worker()
        looked = []

        def children():
            if threading.current_thread() is not threading.main_thread() and not looked:
                time.sleep(0.5)
                looked.append(1)
            return []
        home.children = children
        with found.Watch(home):
            self.assertTrue(looked, "the test went on before anybody looked")

    def test_a_worker_that_lives_for_a_moment_is_seen(self):
        """One that only tries an app which is compiled already is gone sooner than a list of all processes is there."""
        found, home, _ = self.home_with_a_worker()
        program = home.data / "bin" / found.WORKER
        shutil.copy("/bin/sleep", program)
        runs = "/bin/sleep" if sys.platform == "darwin" else str(program)  # a Mac stops a copy, and knows it by its bytes
        shell = subprocess.Popen(["/bin/sh", "-c", 'read line; "$0" 0.04; read line', runs], stdin=subprocess.PIPE)
        self.addCleanup(shell.wait)
        self.addCleanup(shell.stdin.close)
        home.process, slow = mock.Mock(pid=shell.pid), threading.Event()

        def children():  # as `ps` on a busy computer
            if threading.current_thread() is not threading.main_thread():
                slow.wait(0.3)
            return []
        home.children = children
        with found.Watch(home) as watch:
            shell.stdin.write(b"go\n")
            shell.stdin.flush()
            time.sleep(0.5)
        self.assertEqual(len(watch.split()[0]), 1, "a worker of 40 ms was not seen")

    def test_a_look_that_broke_is_no_missing_worker_while_it_is_asked(self):
        """Path 3 asks an open watch again and again. The list of processes failed once: it must not say that none came."""
        found, home, _ = self.home_with_a_worker()
        no_result, looks = self.helper("v3home").NoResult, []

        def children():
            if threading.current_thread() is not threading.main_thread():
                looks.append(1)
                if len(looks) > 1:
                    raise OSError("no list")
            return []
        home.children = children
        with self.assertRaisesRegex(no_result, "no list"), found.Watch(home) as watch:
            watch.threads[0].join(60)
            self.assertTrue(watch.split()[0], "no app was prepared after sign-in")
        looks.append(1)  # and one that breaks at once does not even begin
        with self.assertRaisesRegex(no_result, "did not begin: no list"), found.Watch(home):
            self.fail("the test went on without a look")

    def test_a_worker_that_is_not_installed_is_no_broken_look(self):
        """Path 3 says NOT CONNECTED then, after its watch."""
        found, home, _ = self.home_with_a_worker(installed=False)
        with found.Watch(home) as watch:
            pass
        self.assertEqual(watch.split(), (set(), set()))

    def test_homes_page_of_the_tests_says_which_desktop_it_knows(self):
        """Home gives the desktop its former name when nobody says so (path 19 found no home-desk). An app's page has no say."""
        heard = []

        class Hears(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                heard.append(self.headers.get("x-elastos-home-desktop"))
                self.send_response(200)
                self.end_headers()
            log_message = lambda *_: None
        server = http.server.HTTPServer(("127.0.0.1", 0), Hears)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        found = self.helper("v3home")
        home = mock.Mock(origin=f"http://127.0.0.1:{server.server_port}", token="", jar=None, process=None, running=None)
        for page in ("/home/", "/apps/library/"):
            self.assertEqual(found.Home.send(home, "/api/apps/home/summary", page=page).status, 200)
        self.assertEqual(heard, ["home-desk", None])

    def test_path_24_does_not_take_a_late_part_of_home_for_the_agent(self):
        """Home's page does not wait for the Runtime that runs the apps. Here it comes after the first question of the
        browser, with a helper of its own, and both go on running when the agent is killed."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            path = self.helper("path_parts").of_path(24)
        _, home, worker = self.home_with_a_worker()
        running, parents, home.host = {}, {}, 100
        home.children = lambda: list(running.items())
        home.process = mock.Mock(pid=2**30)  # no process has this number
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

    def test_path_24_gives_each_home_the_program_of_system(self):
        """The owner turns agents on in System. Its source alone opens Home's own page, and a program that another walk left
        in the tree is not the one of this source: the row was green only after a walk that had built it there."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            path = self.helper("path_parts").of_path(24)
        box = mock.Mock(**{"add_engine.return_value": ({}, None)})
        path["of_path"] = lambda number: {6: {"install": install}, 14: {
            "given": mock.Mock(), "pinned_engine": mock.Mock(), "MODEL": "", "box": box}}[number]

        def install(home, more):
            more(home, {"external": {}})
            return home

        def run(command, **options):
            out = options.get("env", {}).get("COMPONENT_CAPSULE_OUT_DIR")
            if out:
                name = Path(command[-1]).name
                Path(out, f"{name}.component.wasm").write_text("built from this source")
            return mock.Mock(returncode=0, stdout="bafyone\n", stderr="")
        for way in ("with_agent", "with_files_agent"):
            for left in (None, "left by another walk"):
                with self.subTest(way, left=left):
                    data = self.root / f"{way}-{bool(left)}/data"
                    system = data / "capsules/system"
                    (data / "capsules/helper").mkdir(parents=True)
                    system.mkdir()
                    (data / "components.json").write_text('{"external": {}}')
                    if left:
                        (system / "system.component.wasm").write_text(left)
                    home = mock.Mock(data=data, folder=data.parent, env={})
                    with mock.patch.object(subprocess, "run", run), mock.patch.dict(os.environ, V3_BIN=str(self.root)):
                        path[way](mock.Mock(**{"home.return_value": home}), "desk")
                    self.assertTrue((system / "system.component.wasm").is_file(), "System has no program")
                    self.assertEqual((system / "system.component.wasm").read_text(), "built from this source")
                    self.assertIn(str(system.resolve()), json.loads((data / "capsules/install-cids.json").read_text()))

    def test_path_24_counts_a_file_that_home_is_writing_once_it_is_whole(self):
        """Home writes a file under another name and then gives it its own. A look in between saw a second file that nobody
        had allowed (ARM, the eighth of twenty walks)."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            path = self.helper("path_parts").of_path(24)
        home = mock.Mock(data=self.root / "home")
        folder = home.data / "UsersAI/an-agent/Documents"
        folder.mkdir(parents=True)
        (folder / "task.txt").write_text("the task")
        draft, writing = folder / path["DRAFT"], folder / f".{path['DRAFT']}.831004780e81e308.tmp"
        moments = []  # what Home does while the test waits

        def until(sign, seconds=0):
            for _ in range(4):
                if sign():
                    return True
                if moments:
                    moments.pop(0)()
            return False
        home.until = until
        computer = path["Computer"](home, {})
        computer.had = computer.files()
        moments += [lambda: writing.write_text("half"), lambda: writing.rename(draft)]
        computer.draft_written()
        self.assertEqual(computer.files() - computer.had, {str(draft.relative_to(home.data))})
        # A half file that stays was left behind, and another file beside the draft is one too many.
        for left in (writing, folder / "second.md", folder / ".hidden.tmp"):
            left.write_text("more")
            with self.assertRaisesRegex(AssertionError, re.escape(left.name)):
                computer.draft_written()
            with self.assertRaisesRegex(AssertionError, "files came before"), mock.patch.object(computer, "agent", lambda: 1):
                computer.nothing_written()
            left.unlink()

    def test_only_the_first_day_publisher_uses_the_second_port(self):
        runner, real, homes = map(self.helper, ("run", "real_browser", "v3home"))
        work = self.root / "day"
        work.mkdir()

        def install(home, edit):
            (home.data / "ElastOS/SystemServices/Publisher").mkdir(parents=True)
            return home

        reply = io.BytesIO(b'{"ticket":"ticket","node_id":"publisher"}')
        with mock.patch.dict(os.environ, V3_WORK=str(work)), mock.patch.object(homes, "HOMES", []), \
                mock.patch.object(homes, "PERSON", True), mock.patch.object(homes, "CURRENT", ["E2E-1"]), \
                mock.patch.object(homes, "own_port", return_value=23001), mock.patch.object(homes.Home, "install", install), \
                mock.patch.object(homes.Home, "installed", return_value="built"), mock.patch.object(homes.Home, "watched", return_value=[]), \
                mock.patch.object(homes.Home, "healthy", return_value=True), mock.patch.object(homes, "port_is_free", return_value=True), \
                mock.patch.object(homes.Home, "stranger", return_value=""), mock.patch.object(subprocess, "Popen") as process, \
                mock.patch.object(real.urllib.request, "urlopen", return_value=reply), \
                mock.patch.object(real, "publish", return_value="did:key:publisher"):
            process.return_value.poll.return_value = None
            process.return_value.pid = 123
            source = real.seed(work, self.root, {}, "linux-arm64", self.root)
            self.assertEqual((source["ELASTOS_PUBLISHER_GATEWAY"], source["ELASTOS_MAINTAINER_DID"]),
                             ("http://127.0.0.1:23001", "did:key:publisher"))
            person = homes.Home(work / "home-desk")
            person.folder.mkdir()
            person.start(env=real.DIRECT)
            self.assertEqual(person.way, "home")
        start = runner.start_of(work, "E2E-1")
        self.assertEqual(start, "home+second")
        row = dict(start=start, steps=dict.fromkeys(runner.JOURNEYS["E2E-1"], "PASS"))
        done, rows = self.combine(*((system, {"E2E-1": "PASS"}, {}, row)
                                    for system in ("Darwin-arm64", "Linux-aarch64", "Linux-x86_64")))
        self.assertEqual(rows["E2E-1"], "PASS", done.stderr)
        self.assertIn("E2E-1: the publisher's Home was started with", done.stdout)
        starts = work / "starts"
        good = starts.read_text()
        for wrong in (good.replace("publisher", "home-phone"), good.replace("home-desk", "extras-desk"),
                      good.replace("second", "gateway")):
            starts.write_text(wrong)
            self.assertEqual(runner.start_of(work, "E2E-1"), "gateway")

    def test_a_downloaded_home_is_from_the_prepared_release_of_this_commit(self):
        """Only the journey that downloads a Home may run the program of that release, and only that of this very commit."""
        runner, folder = self.helper("run"), self.root / "prepared"
        (folder / "artifacts").mkdir(parents=True)
        for name in ("elastos-aarch64-linux", "elastos-component-worker-linux-arm64"):
            (folder / "artifacts" / name).write_text(name)
        released, built = hashlib.sha256(b"elastos-aarch64-linux").hexdigest(), "b" * 64
        (folder / "platform-input.json").write_text(json.dumps({
            "source": {"commit": self.commit}, "platform": "aarch64-linux",
            "files": {"artifacts/elastos-aarch64-linux": {"sha256": released}}}))
        work = self.root / "download"
        work.mkdir()
        (work / "program-used").write_text("".join(
            f"{check}\t{built}\tstart\n{check}\t{released}\tdownloaded start\n" for check in ("E2E-1", "E2E-2")))
        alone = self.root / "alone"
        alone.mkdir()
        (alone / "program-used").write_text(f"E2E-1\t{released}\tdownloaded start\n")
        download = self.helper("downloaded_home")
        given = {"V3_RELEASE_INPUT": str(folder), "V3_COMMIT": self.commit}
        for env, own, says in ((given, True, None), (dict(given, V3_COMMIT="d" * 40), False, "prepared release is from commit"),
                               ({"V3_COMMIT": self.commit}, False, "installs the release files directly")):
            with self.subTest(env), mock.patch.dict(os.environ, env):
                for name in given.keys() - env.keys():
                    os.environ.pop(name, None)
                self.assertEqual(runner.release_program(), {released} if own else set())
                self.assertEqual(runner.program_was_used("E2E-1", work, built) is None, own)
                self.assertIn("other than the one that was built", runner.program_was_used("E2E-2", work, built))
                if own:
                    self.assertEqual(download.release_input(), folder)
                    # The program of the release alone says nothing about the one that was built, and no third one counts.
                    self.assertIsNotNone(runner.program_was_used("E2E-1", alone, built))
                    self.assertIsNotNone(runner.program_was_used("E2E-1", work, "c" * 64))
                    # The right two programs in the wrong Homes prove nothing.
                    (alone / "program-used").write_text(f"E2E-1\t{released}\tstart\nE2E-1\t{built}\tdownloaded start\n")
                    self.assertIsNotNone(runner.program_was_used("E2E-1", alone, built))
                else:
                    with self.assertRaisesRegex(Exception, says) as refused:
                        download.release_input()
                    self.assertEqual(type(refused.exception).__name__, "NotConnected" if "directly" in says else "NoResult")

    def test_identical_programs_still_need_both_starts_and_the_download(self):
        runner, download, homes = map(self.helper, ("run", "downloaded_home", "v3home"))
        prepared, work = self.root / "prepared", self.root / "day"
        work.mkdir()
        binary = prepared / "artifacts/elastos-aarch64-linux"
        binary.parent.mkdir(parents=True)
        binary.write_bytes(b"same")
        built = runner.digest(binary)
        receipt = {"source": {"commit": self.commit}, "platform": "aarch64-linux",
                   "files": {"artifacts/elastos-aarch64-linux": {"sha256": built}}}
        (prepared / "platform-input.json").write_text(json.dumps(receipt))
        (prepared / "components.json").write_text('{"external":{}}')
        real = download.real_browser

        def seed(place, *_):
            published = homes.Home(place / "publisher").data / "ElastOS/SystemServices/Publisher/release.json"
            published.parent.mkdir(parents=True)
            published.write_text("this release")

        def install(home, place, source):
            (home.data / "installation").mkdir(parents=True)
            (home.data / "installation/release.json").write_text(
                "this release" if home.folder.name == "home-desk" else "another release")

        with mock.patch.dict(os.environ, V3_RELEASE_INPUT=str(prepared), V3_WORK=str(work), V3_BIN=str(work),
                             V3_COMMIT=self.commit), mock.patch.object(homes, "HOMES", []), \
                mock.patch.object(real, "seed", seed), mock.patch.object(real, "install", install), \
                mock.patch.object(homes.Home, "platform_key", return_value="linux-arm64"), mock.patch.object(signal, "signal"):
            case = homes.Case("E2E-1")
            case.current = "E2E-1"
            case.home("extras-desk").record(built, "start")
            home = download.install(case, "home-desk")
            home.record(built, "start")
            home.record(built, "request /")
            trace = work / "program-used"
            good = trace.read_text()
            self.assertIsNone(runner.program_was_used("E2E-1", work, built))
            with self.assertRaisesRegex(homes.NoResult, "different release"):
                download.install(case, "other")
            (work / "steps").write_text("".join(f"E2E-1\t{step}\tPASS\tok\n" for step in runner.JOURNEYS["E2E-1"]))
            self.assertEqual(runner.with_steps("E2E-1", "PASS", "done", work, built)[0], "PASS")
            for bad in (good.replace("downloaded ", ""), good.split("\n", 1)[1], good.replace("downloaded start", "downloaded request"),
                        good + f"E2E-1\t{'c' * 64}\tstart\n", good + f"E2E-1\t{'c' * 64}\tdownloaded start\n"):
                trace.write_text(bad)
                self.assertIsNotNone(runner.program_was_used("E2E-1", work, built), bad)
                self.assertEqual(runner.with_steps("E2E-1", "PASS", "done", work, built)[0], "NO RESULT")
            trace.write_text(good)
            with mock.patch.dict(os.environ, V3_COMMIT="d" * 40):
                self.assertIsNotNone(runner.program_was_used("E2E-1", work, built))
            with mock.patch.dict(os.environ, V3_RELEASE_INPUT=""):
                trace.write_text(f"E2E-1\t{built}\tstart\n")
                self.assertEqual(runner.with_steps("E2E-1", "PASS", "done", work, built)[0], "NO RESULT")
                trace.write_text(good)
            binary.write_bytes(b"different")
            self.assertIsNotNone(runner.program_was_used("E2E-1", work, built))
            binary.unlink()
            self.assertIsNotNone(runner.program_was_used("E2E-1", work, built))

    def test_the_walks_install_and_look_for_games_that_there_are(self):
        """A game that leaves the tree leaves the walks too. Else a walk ends before its first step, or misses its icon."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            parts, home = self.helper("path_parts"), self.helper("v3home")
            desktop, first_day = parts.of_path(19), parts.of_path(21)
        with mock.patch.object(desktop["release_apps"], "install") as install:
            desktop["build"](mock.Mock())
        names = install.call_args.args[1]
        self.assertLessEqual({home.SECOND, "gba-nonogram"}, set(names))
        self.assertLessEqual(set(names), set(home.components_for(names)["external"]))
        walked = set(re.findall(r'"(gba-[a-z]+)"', (HERE / "journey-first-day.mjs").read_text()))
        self.assertIn(home.SECOND, walked)
        self.assertLessEqual(walked, {*first_day["DEFAULT"], *first_day["EXTRA"]})

    def test_path_21_finds_the_setup_key_and_does_not_stumble_over_a_file_that_goes(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            look = self.helper("path_parts").of_path(21)["not_on_disk"]
        home, key = mock.Mock(data=self.root / "home"), "a1" * 32
        home.data.mkdir()
        (home.data / "a.json").write_text("nothing")
        for form in (key, base64.b64encode(bytes.fromhex(key)).decode()):
            (home.data / "b.json").write_text(f"it is {form}")
            with self.assertRaisesRegex(AssertionError, "b.json"):
                look(home, key)
            (home.data / "b.json").write_text("gone")
        look(home, key)
        real, half = Path.read_bytes, home.data / ".c.json.0123456789abcdef.tmp"

        def read(path):
            """The file gets its own name between the list of names and the look into it."""
            if path.name == half.name and half.exists():
                half.rename(home.data / "a.json")
            return real(path)
        half.write_text("fine")
        with mock.patch.object(Path, "read_bytes", read):
            look(home, key)
        half.write_text(f"it is {key}")
        with mock.patch.object(Path, "read_bytes", read), self.assertRaisesRegex(AssertionError, "a.json"):
            look(home, key)

    def two_runtimes(self):
        """A stand-in Home with its worker program, and that of the Runtime beside it which runs the apps."""
        home = mock.Mock(data=self.root / "home", host=100, running={}, parents={}, process=None)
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
        # itself, 8 and 32 also wait for an end, 9 and 14 look for another program, and 24 asks who started the process.
        at_once = {path.name[:7] for path in SOURCE.glob("path-*.py") if "workers(" in path.read_text()}
        self.assertEqual(at_once, {"path-03", "path-05", "path-08", "path-09", "path-14", "path-24", "path-32"})
        self.assertEqual(next(SOURCE.glob("path-08-*.py")).read_text().count("lasting(home)"), 4)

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
        parents = lambda: {pid: (home.parents[pid], home.running[pid]) for pid in home.running}
        looks = mock.patch.dict(path["agents"].__globals__, table_of_processes=parents)
        looks.start()
        self.addCleanup(looks.stop)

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
                            contextlib.nullcontext() if ends else self.assertRaisesRegex(AssertionError, r"still runs|1 workers for the apps \[\]"):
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
                          {f"path-{number:02d}" for number in (*range(1, 35),)})


class LargeScreenTest(unittest.TestCase):
    def test_page_keeps_accepted_typing_until_home_changes_the_field(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            Page = importlib.import_module("large_screen").Page
        page = Page(mock.Mock(), "browser", dict(attach_kind="screen", app="browser", run=1, app_token="test"))

        def view(revision, value=None):
            elements = [] if value is None else [{"id": "address", "body": {"field": {"value": value}}}]
            window = {"id": 1, "order": ["address"], "elements": elements, "rows": {}}
            return types.SimpleNamespace(status=200, json={"revision": revision, "windows": [window], "notices": []})

        page.ask = mock.Mock(side_effect=[
            view(1, ""), types.SimpleNamespace(status=200, json=[{"refused": {"why": "conflict"}}]),
            types.SimpleNamespace(status=200, json=[{"ok": None}]), view(2), view(3, "")])
        page.look()
        page.say({"typed": ["address", "refused.example"]}, window=1)
        self.assertEqual(page.body("address", 1)[1]["value"], "")
        page.does({"typed": ["address", "unsent.example"]}, window=1)
        page.look()
        self.assertEqual(page.body("address", 1)[1]["value"], "unsent.example")
        page.look()
        self.assertEqual(page.body("address", 1)[1]["value"], "")

    def test_page_keeps_what_was_sent_with_a_form_until_home_changes_it(self):
        """Browser's address goes with a form. Home follows each value of it and does not send it again."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            Page = importlib.import_module("large_screen").Page
        page = Page(mock.Mock(), "browser", dict(attach_kind="screen", app="browser", run=1, app_token="test"))
        first = {"address": {"field": {"value": "https://first.example/"}}, "on": {"toggle": {"on": False}},
                 "one": {"choice": {"chosen": []}}, "size": {"slider": {"value": 1}}, "send": {"button": {"label": "Open"}}}

        def view(revision, bodies):
            elements = [{"id": id, "body": body} for id, body in bodies.items()]
            window = {"id": 0, "order": list(first), "elements": elements, "rows": {}}
            return types.SimpleNamespace(status=200, json={"revision": revision, "windows": [window], "notices": []})

        def held():
            return [page.body("address")[1]["value"], page.body("on")[1]["on"], page.body("one")[1]["chosen"],
                    page.body("size")[1]["value"]]
        yes, no = (types.SimpleNamespace(status=200, json=[answer]) for answer in ({"ok": {}}, {"refused": {"why": "conflict"}}))
        page.ask = mock.Mock(side_effect=[
            view(1, first), no, yes, view(2, {}), yes, view(3, {"address": {"field": {"value": "other"}}})])
        form = ["form", [{"id": "address", "value": {"text": "sent.example"}}, {"id": "on", "value": {"on": True}},
                         {"id": "one", "value": {"chosen": ["a"]}}, {"id": "size", "value": {"number": 3}},
                         {"id": "gone", "value": {"text": "x"}}, {"id": "send", "value": {"text": "x"}}]]
        page.look()
        page.say({"form_sent": form})
        self.assertEqual(held(), ["https://first.example/", False, [], 1])
        page.say({"form_sent": form})
        page.look()
        self.assertEqual(held(), ["sent.example", True, ["a"], 3])
        self.assertEqual(page.body("send")[1], {"label": "Open"})
        page.say({"toggled": ["on", False]})
        page.look()
        self.assertEqual(held(), ["other", False, ["a"], 3])


class WalletWalkTest(unittest.TestCase):
    def test_path_33_reads_a_request_once_wallet_has_opened_it(self):
        """Home takes the press on a waiting row before Wallet does it, and that row says the title of the request already.
        Here Wallet opens each request one look later, as on a busy machine."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            v3home = importlib.import_module("v3home")
            with mock.patch.object(v3home, "PAGES", v3home.PAGES):
                path = importlib.import_module("path_parts").of_path(33)
            Page = importlib.import_module("large_screen").Page
        address, to = "0x" + "11" * 20, path["TO"]
        titles = {"r1": "Share your wallet address with this site", "r2": "Sign a message", "r3": "Sign typed data"}
        message = "I buy one book⟦U+202E⟧ for 5"
        reviews = {"r1": {"review.1.0": ["The site can see: ", "Your wallet address"], "review.1.1": ["Address: ", address]},
                   "r2": {"review.0": ["Message"], "review.1.0": [message]},
                   "r3": {"review.0": ["This could take your money."], "review.1": [to], "review.2": ["Don’t sign"]}}

        def cell(*texts):
            return [{"text": text} for text in texts]

        class Wallet:
            def __init__(self, hides=None, more="", status=""):
                self.hides, self.asked, self.done, self.waiting = hides, [], {}, []
                self.more, self.status = more, status
                self.said, self.look, self.later, self.revision = "", None, None, 0
                self.limits = []

            def until(self, sign, seconds=v3home.LIMIT):
                self.limits.append(seconds)
                return any(sign() for _ in range(5))

            def open_app(self, _name):
                return "browser"

            def app(self, where, body=None, token=None):
                if "/browser/wallet/approvals/" in where:
                    id = where.split("/approvals/")[1].split("?")[0]
                    told = {"r1": {"address": address, "account_id": "a1"}, "r2": {"signature": "0x" + "ab" * 65},
                            "r3": {"status": "rejected"}}[id] if id in self.done else {"status": "pending"}
                    return v3home.Reply(200, json.dumps(told).encode(), {})
                id = f"r{len(self.asked) + 1}"
                self.asked.append(id)
                return v3home.Reply(202, json.dumps({"approval_request": {"request_id": id}}).encode(), {})

            def ends(self, id, said):
                self.done[id], self.waiting, self.look, self.said = True, [], None, said

            def did(self, what):
                (kind, value), = what.items()
                if kind == "row_opened":
                    self.later = value[1]
                elif kind == "pressed" and value == "approve":
                    if not self.look:
                        return {"refused": {"why": "conflict"}}
                    self.asking = self.look
                elif kind == "pressed" and value == "reject.here":
                    self.ends(self.look, "Request rejected.")
                return {"ok": {}}

            def ask(self, part, body=None, **_query):
                if part == "say":
                    if "changed" in body[0]:
                        self.waiting = [id for id in self.asked if id not in self.done]
                        return v3home.Reply(200, b'[{"ok": {}}]', {})
                    return v3home.Reply(200, json.dumps([self.did(body[0]["did"]["what"])]).encode(), {})
                self.revision += 1
                elements, rows = [], {}
                if self.said:
                    elements.append({"id": "said", "body": {"status": {"text": self.said}}})
                if self.look:
                    title = "Review request" if titles[self.look] == self.hides else titles[self.look]
                    elements.append({"id": "asked.title", "body": {"text": {"spans": cell(title)}}})
                    if self.status:
                        elements.append({"id": "status", "body": {"status": {"text": self.status}}})
                    for id, words in reviews[self.look].items():
                        if words[-1] != self.hides:
                            spans = cell(*words[:-1], words[-1] + (self.more if words[-1] == message else ""))
                            elements.append({"id": id, "body": {"text": {"spans": spans}}})
                else:
                    elements.append({"id": "card.address", "body": {"text": {"spans": cell(address)}}})
                    if self.waiting:
                        elements.append({"id": "waiting.title", "body": {"text": {"spans": cell("Waiting for you")}}})
                        elements.append({"id": "waiting", "body": {"rows": {"version": self.revision, "total": 1}}})
                        id = self.waiting[0]
                        rows["waiting"] = {"version": self.revision, "rows": [
                            [0, {"key": id, "cells": [cell(titles[id]), cell("shop.example in Browser")]}]]}
                    story = ["Rejected", "Approved", "Approved"]
                    elements.append({"id": "activity.rows", "body": {"rows": {"version": self.revision, "total": 3}}})
                    rows["activity.rows"] = {"version": self.revision, "rows": [
                        [at, {"key": str(at), "cells": [cell(word), cell("shop.example in Browser")]}] for at, word in enumerate(story)]}
                if self.later and self.hides != "asked.title":
                    self.look, self.said, self.later = self.later, "", None
                view = {"revision": self.revision, "notices": [], "windows": [
                    {"id": 0, "order": [one["id"] for one in elements], "elements": elements, "rows": rows}]}
                return v3home.Reply(200, json.dumps(view).encode(), {})

        def walk(wallet):
            page = Page.__new__(Page)
            page.home, page.app, page.revision, page.windows, page.questions, page.notices = wallet, "wallet", 0, {}, [], []
            page.ask = wallet.ask

            def answer(_page, *_words, yes=True, **_more):
                if yes:
                    wallet.ends(wallet.asking, "Address shared." if wallet.asking == "r1" else "Request signed.")
                else:
                    wallet.said = "You said no."
            with mock.patch.dict(path, answer=answer):
                path["shares_and_signs"](types.SimpleNamespace(home=wallet), page, address)
            return wallet

        wallet = walk(Wallet())
        self.assertEqual(list(wallet.done), ["r1", "r2", "r3"])
        self.assertEqual(set(wallet.limits), {v3home.LIMIT})
        # A word that stands only in a row of before, or on the page of before, is not in the request.
        shared = f"Address: {address}"
        for hidden, expected in ((address, shared), (titles["r2"], titles["r2"]), (message, message), (to, to)):
            with self.subTest(hidden=hidden), self.assertRaisesRegex(AssertionError, re.escape(repr(expected))):
                walk(Wallet(hides=hidden))
        # Each field of the request says all of its words and nothing more, and a status beside it says none of them.
        with self.subTest(wrong="for 50"), self.assertRaisesRegex(AssertionError, re.escape(repr(message))):
            walk(Wallet(more="0"))
        # What stood there instead is in the message too.
        unread = re.escape(f"does not show {shared!r}: review.1.1 says ''; the screen ends: ") + ".*" + re.escape(shared)
        with self.subTest(wrong="status"), self.assertRaisesRegex(AssertionError, unread):
            walk(Wallet(hides=address, status=shared))
        with self.assertRaisesRegex(v3home.NoResult, "never opened the request"):
            walk(Wallet(hides="asked.title"))


class LargerScreenBrowserTest(unittest.TestCase):
    def test_the_browser_that_the_runner_names_is_the_one_that_looks(self):
        """Playwright's own Chromium on Linux has no H.264, which Browser's picture needs. BRAVE_BIN names another browser,
        and the step that looks at Home's page hands that name on. Without it the step names none."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            screen = importlib.import_module("large_screen")
        home = mock.Mock(env={"PATH": "/bin"}, origin="http://localhost:8090")
        person = mock.Mock(home=mock.Mock(**{"passkey.count": 0, "passkey.id": b"id"}))
        person.name = "Owner"
        given = []

        def run(command, env=None, **_):
            if command[0] == "openssl":
                return mock.Mock(stdout=b"key")
            given.append(env)
            return mock.Mock(stdout="PASS desktop\nPASS phone\n", stderr="", returncode=0)
        found = {"HOME": "/home/test", "V3_NODE": "/the/node", "ELASTOS_PLAYWRIGHT_MODULE": "/the/index.js"}
        for named in ({"BRAVE_BIN": "/the/browser"}, {}):
            with self.subTest(named=named), mock.patch.dict(os.environ, dict(found, **named), clear=True), \
                    mock.patch.object(screen.subprocess, "run", run):
                screen.in_a_browser(home, person, "browser-large-screen-browser.mjs", passes=2)
                self.assertEqual(given[-1], dict(home.env, HOME="/home/test", ELASTOS_PLAYWRIGHT_MODULE="/the/index.js", **named))


    def test_websites_that_answer_nobody_are_not_browsers_fault(self):
        """Path 32 needs websites of strangers. Only when they answer this computer neither does it say so; else it stays red."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            screen, v3home = importlib.import_module("large_screen"), importlib.import_module("v3home")
        home = mock.Mock(env={"PATH": "/bin"}, origin="http://localhost:8090")
        person = mock.Mock(home=mock.Mock(**{"passkey.count": 0, "passkey.id": b"id"}))
        person.name = "Owner"
        asked, answers = [], []

        def run(command, **_):
            if command[0] == "openssl":
                return mock.Mock(stdout=b"key")
            return mock.Mock(stdout="", stderr="x\nError: NO WEBSITE OPENED: one.test/up two.test/up\n    at it\n", returncode=1)

        def ask(address, timeout):
            asked.append(address)
            answer = answers.pop(0)
            if isinstance(answer, Exception):
                raise answer
            return io.BytesIO(answer)
        gone, refused = urllib.error.URLError(socket.gaierror(socket.EAI_NONAME, "unknown")), urllib.error.HTTPError("https://one.test", 503, "busy", {}, None)
        late, here = socket.timeout("timed out"), OSError(errno.EMFILE, "too many open files")
        hangs_up, memory = http.client.RemoteDisconnected("no word"), urllib.error.URLError(socket.gaierror(socket.EAI_MEMORY, "memory"))
        found = {"HOME": "/home/test", "V3_NODE": "/the/node", "ELASTOS_PLAYWRIGHT_MODULE": "/the/index.js"}
        with mock.patch.dict(os.environ, found, clear=True), mock.patch.object(screen.subprocess, "run", run), \
                mock.patch.object(screen.urllib.request, "build_opener", return_value=mock.Mock(open=ask)):
            for says, error, count in (([gone, late], v3home.Outside, 2), ([gone, b"here"], AssertionError, 2),
                                       ([refused], AssertionError, 1), ([here], AssertionError, 1), ([memory], AssertionError, 1),
                                       ([hangs_up, gone], v3home.Outside, 2)):
                with self.subTest(says=says):
                    answers[:], asked[:] = says, []
                    with self.assertRaises(error):
                        screen.in_a_browser(home, person, "browser-large-screen-browser.mjs", passes=2)
                    self.assertEqual(asked, ["https://one.test/up", "https://two.test/up"][:count])
            for says, kind in ((gone, v3home.Outside), (b"here", v3home.NoResult)):
                answers[:] = [says]
                self.assertIs(type(screen.never_came("https://example.com/", "the Engine opened nothing")), kind)

    def test_a_website_that_sends_somebody_elsewhere_has_answered(self):
        """Where it sends them may be silent. That is no silence of its own."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            screen = importlib.import_module("large_screen")

        class Elsewhere(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(302)
                self.send_header("Location", "http://127.0.0.1:9/")
                self.end_headers()

            def log_message(self, *_):
                pass
        with http.server.HTTPServer(("127.0.0.1", 0), Elsewhere) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            self.addCleanup(server.shutdown)
            address = f"http://127.0.0.1:{server.server_port}/"
            self.assertFalse(screen.silent(address))
            server.shutdown()
        self.assertTrue(screen.silent(address))  # nobody is there any more

    def test_path_32_asks_the_website_itself_when_browser_never_showed_it(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            v3home, path = importlib.import_module("v3home"), importlib.import_module("path_parts").of_path(32)
        page = mock.Mock(**{"text.return_value": "Opening", "see.return_value": None})
        owner = mock.Mock(home=mock.Mock(**{"until.return_value": False}))
        owner.open.return_value.see.return_value = page
        for silent, kind in ((True, v3home.Outside), (False, v3home.NoResult)):
            for step, given in (("opens_websites", (owner,)), ("downloads", (owner, page))):
                with self.subTest(step, silent=silent), mock.patch("large_screen.silent", return_value=silent) as asked, \
                        mock.patch.dict(path, go=mock.Mock(), answers=mock.Mock(), press=mock.Mock()):
                    with self.assertRaises(v3home.NoResult) as told:
                        path[step](*given)
                    self.assertIs(type(told.exception), kind)
                    asked.assert_called_once_with(path["SITE" if step == "opens_websites" else "FILE"])

    def test_a_visitors_browser_that_ended_says_why_before_the_test_beside_it(self):
        """The test waits for a guest who cannot come any more. A browser that never started is no fault of Home."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            clicks, v3home = importlib.import_module("page_clicks"), importlib.import_module("v3home")
        home = mock.Mock(env={}, origin="http://localhost:8090")
        node = Path(tempfile.mkdtemp()) / "node"
        self.addCleanup(shutil.rmtree, node.parent)
        for script, error, words in (
                ("echo 'BROWSER DID NOT START Error' >&2; exit 3", v3home.Outside, "did not start"),
                ("echo 'BROWSER DID NOT START  Error' >&2; exit 3", AssertionError, "^Chat answers 500: Unable to load Gina"),
                ("echo 'the page for guests broke' >&2; exit 1", AssertionError, "the page for guests broke.*no Gina in waiting"),
                ("echo 'PASS all of it'", AssertionError, "^no Gina in waiting"),
                ("exec sleep 30", AssertionError, "^no Gina in waiting")):
            node.write_text(f"#!/bin/sh\n{script}\n")
            node.chmod(0o755)
            began = time.monotonic()
            with self.subTest(script), mock.patch.dict(os.environ, V3_NODE=str(node), ELASTOS_PLAYWRIGHT_MODULE="/the/index.js"), \
                    self.assertRaisesRegex(error, words):
                with clicks.visitor(home, "chat-guest-installed-home-browser.mjs", "Hugo", "Gina"):
                    if "sleep" not in script:  # it has ended when the test beside it gives up
                        while not self.ended(node):
                            REAL_SLEEP(0.05)
                    # A failure that has nothing to do with this visitor is told as it is.
                    raise AssertionError("Chat answers 500: Unable to load Gina" if words.startswith("^Chat") else "no Gina in waiting")
            self.assertLess(time.monotonic() - began, 20)

    @staticmethod
    def ended(program):
        """Whether nobody runs this program any more."""
        rows = subprocess.run(["ps", "-A", "-ww", "-o", "stat=,command="], capture_output=True, text=True).stdout.splitlines()
        return not any(str(program) in row and not row.startswith("Z") for row in rows)

    def test_a_public_service_that_was_busy_is_not_homes_fault(self):
        """It told Home to slow down, and answered again when the test asked once at the end: that was a FAIL for good. One
        that answers the test beside two of Home's tries in a row makes it Home's fault, whatever else it says."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]), mock.patch("v3home.PAGES", ()):
            path = importlib.import_module("path_parts").of_path(9)
        nothing = types.SimpleNamespace(status=200, json={"items": []}, text="")
        something = types.SimpleNamespace(status=200, json={"items": ["one"]}, text="")
        busy = b'{"jsonrpc": "2.0", "id": 1, "error": {"code": -32016, "message": "over rate limit"}}'
        good, odd, away = b'{"jsonrpc": "2.0", "id": 1, "result": "0x5"}', b'{"result": "none"}', TimeoutError("away")
        full = OSError(errno.EMFILE, "too many open files")  # here, and not at the service
        for homes, services, error in (
                ([nothing] * 5, [good] * 5, AssertionError), ([nothing] * 5, [busy, *[good] * 4], AssertionError),
                ([nothing] * 5, [*[busy] * 4, good], path["Outside"]), ([nothing] * 5, [*[good] * 4, away], AssertionError),
                ([nothing] * 5, [*[good] * 3, busy, good], AssertionError), ([nothing] * 5, [good, away, busy, away, good], path["Outside"]),
                ([nothing] * 5, [busy, good, busy, odd, busy], path["NoResult"]), ([nothing] * 5, [busy, good, full, good, away], path["NoResult"]),
                ([nothing, something], [busy], None), ([something], [], None)):
            answers, told, given, tries = iter(homes), iter(services), [], []

            def ask(*_, **__):
                now = next(told)
                given.append(now)
                if isinstance(now, Exception):
                    raise now
                return io.BytesIO(now)

            def each_has_its_answer(_):  # the test's questions run beside Home's tries, and here in their order
                tries.append(1)
                until = time.monotonic() + 20
                while len(given) < len(tries) and time.monotonic() < until:
                    REAL_SLEEP(0.005)
            with self.subTest(services=services), mock.patch.object(path["time"], "sleep", each_has_its_answer), \
                    mock.patch.object(path["urllib"].request, "urlopen", ask):
                look = lambda: path["real_answer"](lambda: next(answers), lambda reply: reply["items"], path["public_base"])
                if error:
                    with self.assertRaises(error) as said:
                        look()
                    self.assertIs(type(said.exception), error)
                else:
                    self.assertEqual(look(), something.json)

    def test_a_slow_public_service_gives_home_no_more_time(self):
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]), mock.patch("v3home.PAGES", ()):
            path = importlib.import_module("path_parts").of_path(9)
        tries, all_made = [], threading.Event()

        def home():
            tries.append(1)
            if len(tries) == 5:
                all_made.set()
            return types.SimpleNamespace(status=200, json={"items": []}, text="")

        def service():
            if not all_made.wait(5):
                raise RuntimeError("Home's next try waited for the service")
        with mock.patch.object(path["time"], "sleep") as sleep, self.assertRaisesRegex(AssertionError, "Home shows nothing"):
            path["real_answer"](home, lambda reply: reply["items"], service)
        self.assertEqual([one.args for one in sleep.call_args_list], [(5,)] * 5)

    def test_an_app_that_is_looked_at_stays_so_while_the_answer_takes_its_time(self):
        """Home believes one look for 6 seconds. On a busy machine the typed command came later than that."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]), mock.patch("v3home.PAGES", ()):
            messenger = importlib.import_module("path_parts").of_path(9)["Messenger"]
        lasts, seen, told = 0.3, [], []  # one look, in this small Home

        class Home:
            def ok(self, path):
                if "in_front=true" in path:
                    seen.append(time.monotonic())
                return {"revision": 1, "nodes": []}

            def post(self, *_):
                if not seen:
                    raise AssertionError("the command goes out before anybody looks")
                REAL_SLEEP(3 * lasts)  # it is on its way for longer than one look lasts
                told.append("told" if time.monotonic() - seen[-1] < lasts else "refused|nobody looks at this app now")
                return mock.Mock(status=200)

            def settle(self, *_):
                return f"#1 {told[-1]} Command"
        one = messenger.__new__(messenger)
        one.home, one.app, one.count, one.LOOKS_AGAIN = Home(), "app", 0, lasts / 10
        self.assertEqual(one.types_in_front("shown|id"), "told")
        looks = len(seen)
        REAL_SLEEP(lasts)
        self.assertEqual(len(seen), looks, "somebody looks although nobody is there any more")
        self.assertLess(messenger.LOOKS_AGAIN, 6 / 2, "two looks in a row have to fit into the time that one lasts")
        # A look that Home never answers is no success of the app.
        stuck, first = threading.Event(), one.home.ok
        self.addCleanup(stuck.set)
        one.home.ok = lambda path: stuck.wait(30) if len(seen) > looks + 1 and "in_front=true" in path else first(path)
        one.count, one.LOOK_ENDS = 0, 0.1
        with self.assertRaisesRegex(Exception, "did not answer the last look"):
            one.types_in_front("shown|id")
        self.assertIn('receiver.types_in_front(f"shown|{early_id}") == "told"', (SOURCE / "path-09-messages-and-web.py").read_text())


class PersonStartTest(unittest.TestCase):
    """A person's start has one port. A row whose own Home starts beside one of an earlier step is "not started as a person
    does", however well it went, and closes nothing. So each step here first ends the Homes before it."""

    def ways(self, number, *steps, **parts):
        """{check: how each Home that it used was started}, after these steps of a path: (check, step). A step gets the names
        of the path's file and the case. Homes are stand-ins, and `parts` stands in for names of that file."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            v3home = importlib.import_module("v3home")
            with mock.patch.object(v3home, "PAGES", v3home.PAGES):
                path = importlib.import_module("path_parts").of_path(number)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        work = Path(folder.name)

        def start(home, env=None, port=None):
            busy = any(other.process and other.way == "home" for other in v3home.HOMES if other is not home)
            home.started_as("second" if busy else "home")
            home.process, home.port = mock.Mock(), 8090
            return home

        def stop(home):
            if home.process:
                home.children()
            home.process = home.way = None
        with mock.patch.dict(os.environ, V3_WORK=str(work)), mock.patch.object(v3home, "HOMES", []), \
                mock.patch.object(v3home, "CURRENT", ["-"]), mock.patch.object(v3home.signal, "signal"), \
                mock.patch.multiple(v3home.Home, install=lambda home, edit=None: home, start=start, stop=stop,
                                    children=lambda home: home.tell() or [], enrol=lambda home, *_: home.tell()), \
                mock.patch.dict(path, parts):
            if not steps:  # the journey at the end of the file, as it is
                journey, = SOURCE.glob(f"path-{number:02d}-*.py")
                with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                    exec(compile("with Case(" + journey.read_text().split("\nwith Case(")[1], str(journey), "exec"), path)
            case = v3home.Case(*(check for check, _ in steps))
            for check, step in steps:
                v3home.CURRENT[0] = check
                with contextlib.suppress(self.Enough):
                    step(path, case)
        told = {}
        for line in (work / "starts").read_text().splitlines():
            check, way, name = line.split("\t")[:3]
            told.setdefault(check, []).append((name, way))
        return told

    class Enough(Exception):
        """The step came as far as this test looks."""

    def enough(self, *_, **__):
        raise self.Enough

    def test_path_32(self):
        """And the end of the first Home says nothing about BROWSER-2."""
        self.assertEqual(self.ways(32, ("BROWSER-1", lambda path, case: path["installed"](case, "home", None)),
                                   ("BROWSER-2", lambda path, case: path["installed"](case, "engine", None)),
                                   release_apps=mock.Mock(), Person=mock.Mock()),
                         {"BROWSER-1": [("home", "home")], "BROWSER-2": [("engine", "home")]})

    def test_path_17(self):
        """Ann's Home is started as a person does, and Ben's beside it, as TWO_HOMES says of this row."""
        def join(first_named, *others, first=None):
            for home in filter(None, (first, first_named, *others)):
                home.start()
        self.assertEqual(self.ways(17, ("APP-2/PEOPLE", lambda path, case: path["people"](case)),
                                   ("APP-2", lambda path, case: path["all_three"](case)),
                                   people_home=lambda case, name: case.home(name), join_homes=join, the_page_is_gone=self.enough,
                                   in_a_worker_of_its_own=self.enough),
                         {"APP-2/PEOPLE": [("bob", "home"), ("alice", "second")], "APP-2": [("ann", "home"), ("ben", "second")]})

    def test_path_27(self):
        """The Home of another owner comes last. Until then the first one keeps the port, for its guest and the sign-out."""
        def another_person(home):
            self.assertEqual(home.way, "home")
            return mock.Mock(**{"ask.return_value.status": 404})

        def earlier_versions(home):
            (home.data / "Local/Shared/System/Notifications").mkdir(parents=True)
            (home.data / "Local/Shared/System/Notifications/notifications.json").write_text("{}")
        project = Path(tempfile.gettempdir()) / "no such project of this test"
        with mock.patch.object(importlib.import_module("shutil"), "rmtree", self.enough), \
                mock.patch.object(self.v3home().Home, "post", return_value=mock.Mock(status=200)):
            told = self.ways(27, ("APP-2/INBOX", lambda path, case: path["inbox_path"](case)), inbox_app=mock.Mock(),
                             thousands=mock.Mock(), at_one_request=mock.Mock(), an_empty_home=mock.Mock(), browser=mock.Mock(),
                             an_app_asks=lambda home, inbox: project, another_person=another_person,
                             earlier_versions=earlier_versions)
        self.assertEqual(told, {"APP-2/INBOX": [("home", "home"), ("home", "home"), ("lasting", "home")]})

    def test_path_2(self):
        """NS-1 has a Home with old records in the middle. The one before ends for it, and goes on afterwards."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            names = importlib.import_module("local_names")

        def ns_1(_, case):
            home = case.home("names")
            home.start()
            names.prove(case, home, None)
        with mock.patch.multiple(names, build=mock.Mock(), variant=mock.Mock(), install=mock.Mock(), start=mock.Mock(),
                                 answers=mock.Mock(return_value=([], [1])), served=mock.Mock(), local_offers=mock.Mock(),
                                 browser_providers=mock.Mock(), every_name=mock.Mock(), new_records=mock.Mock(),
                                 home_identity=mock.Mock(return_value="one"), refused=self.enough), \
                mock.patch.multiple(self.v3home().Home, has_command=mock.Mock(return_value=False), get=mock.Mock(
                    return_value=mock.Mock(status=200)), platform_key=mock.Mock(return_value="linux-arm64")):
            told = self.ways(2, ("NS-1", ns_1))
        self.assertEqual(told, {"NS-1": [("names", "home"), ("older", "home"), ("older", "home"), ("names", "home")]})

    def test_path_2_after_a_check_that_ended_early(self):
        """A red CORE-1 leaves a Home running, and a red NS-1 leaves its second one. The next checks end them first, so that
        one red does not take the others away: what they prove still counts."""
        def leaves(name):
            def step(*_, **__):
                for home in case[0].homes:  # so that the one it leaves has the port
                    home.stop()
                case[0].home(name).start()
                raise AssertionError("red")
            return step
        case, first = [], self.v3home().Case
        made = lambda *checks: case.append(first(*checks)) or case[-1]
        off = mock.Mock(prove=mock.Mock(side_effect=self.v3home().NotConnected("no")))
        with mock.patch.multiple(self.v3home().Home, create=True, new_app=lambda *_, **__: (None, None),
                                 sign=lambda *_: ({}, None), platform_key=lambda _: "linux-amd64"):
            told = self.ways(2, Case=made, nobody_approved=leaves("native"), app_interfaces=off, app_parts=mock.Mock(
                prove=lambda home, _: home.tell()), local_names=mock.Mock(prove=lambda case, home, _: (home.stop(), leaves("older")(case))))
        self.assertEqual(told["CORE-1"][-1], ("native", "home"), told)
        for check, homes in (("BUS-1", {"interfaces"}), ("NS-1", {"names", "older"}), ("KIT-2", {"names"})):
            self.assertEqual({name for name, way in told[check] if way == "home"}, homes, told)
            self.assertEqual({way for _, way in told[check]}, {"home"}, told)

    def types_while_it_starts(self, *screens, refused=0, silent=False):
        """That step of path 32 on these screens: (what the address field says or nothing, what the progress says, the
        address of the open page, its title)."""
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            Page = importlib.import_module("large_screen").Page
            path = importlib.import_module("path_parts").of_path(32)
        home, clock, left, said = mock.Mock(), iter(range(10_000)), list(screens), []
        home.until = lambda there, *_: any(there() for _ in range(60))

        def ask(part, body=None, **_):
            if part == "say":
                said.append(body[0]["did"]["what"])
                changed = "form_sent" in said[-1] and sum("form_sent" in what for what in said) <= refused
                return types.SimpleNamespace(status=200, json=[{"refused": {"why": "conflict"}} if changed else {"ok": {}}])
            field, opening, address, title = left.pop(0) if len(left) > 1 else left[0]
            bodies = {"word": {"text": {"text": "No page is open"}}}
            if opening is not None:
                bodies["start-progress"] = {"progress": {"label": opening}}
            if address is not None:
                bodies["picture"] = {"surface": {}}
                bodies["menu"] = {"menu": {"items": [{"id": "menu-copy", "copies": address}]}}
            if field is not None:
                bodies["address"] = {"field": {"value": field}}
            window = {"id": 0, "title": title, "order": [*{"address": 0, **bodies}], "rows": {},
                      "elements": [{"id": id, "body": body} for id, body in bodies.items()]}
            return types.SimpleNamespace(status=200, json={"revision": 1, "windows": [window], "notices": []})
        page = Page(home, "browser", dict(attach_kind="screen", app="browser", run=1, app_token="test"))
        page.ask = ask
        with mock.patch.dict(path, time=mock.Mock(monotonic=lambda: next(clock))), \
                mock.patch("large_screen.silent", return_value=silent):  # nobody asks a website in this test
            path["types_while_it_starts"](mock.Mock(home=home, **{"open.return_value": page}))
        return said

    def test_path_32_takes_only_browsers_own_word_for_the_address_it_opens(self):
        site, first = "https://example.com/", "https://ela.city/"
        words = "Opening \u2068{}\u2069\u2026".format
        empty, starts = ("", None, None, "Browser"), (first, words("ela.city"), None, "Browser")
        opens, there = (None, words("example.com"), None, "Browser"), (None, None, site, "Example Domain")
        self.assertEqual(self.types_while_it_starts(empty, starts, opens, there)[-1]["form_sent"][0], "address-form")
        # A moment until Browser has the press.
        self.types_while_it_starts(empty, starts, (None, *starts[1:]), opens, there)
        self.assertEqual(len(self.types_while_it_starts(empty, starts, starts, opens, there, refused=1)), 3)
        for wrong in ((None, words("ela.city"), None, "Browser"), (None, words("notexample.com"), None, "Browser"), starts,
                      (first, None, first, "ela.city")):
            for before in ((), (opens,)):
                with self.subTest(wrong=wrong, before=before), self.assertRaisesRegex(AssertionError, "the person asked for"):
                    self.types_while_it_starts(empty, starts, *before, wrong)
        with self.assertRaisesRegex(AssertionError, "the person asked for"):  # it comes back at once, and was seen
            self.types_while_it_starts(empty, starts, starts, (site, *opens[1:]), there)
        with self.assertRaisesRegex(AssertionError, "the person asked for"):  # Browser had it, and opens another again
            self.types_while_it_starts(empty, starts, opens, (None, words("ela.city"), None, "Browser"), opens, there)
        other = (None, None, "https://example.org/", "Example Domain")
        for silent in (False, True):
            # A page that nobody asked for is Browser's own doing, also when the right one comes after it, or none.
            for story in ((opens, other), (opens, other, there), (opens, other, opens)):
                with self.subTest(story=story, silent=silent), self.assertRaisesRegex(AssertionError, "https://example.org/ is open"):
                    self.types_while_it_starts(empty, starts, *story, silent=silent)
            with self.subTest(silent=silent), self.assertRaises(self.v3home().NoResult) as told:
                self.types_while_it_starts(empty, starts, opens, (None, None, site, "Another"), silent=silent)
            self.assertIs(type(told.exception), self.v3home().NoResult)
        with self.assertRaises(self.v3home().Outside):  # none came, and the website answers nobody here
            self.types_while_it_starts(empty, starts, opens, silent=True)
        with self.assertRaisesRegex(self.v3home().NoResult, "before anyone could type"):
            self.types_while_it_starts(empty, starts, (first, None, first, "ela.city"), there, refused=1)

    def test_a_home_that_is_killed_tidies_nothing_up_and_starts_nothing_again(self):
        """The system wakes a program that stands still when its parent ends, and tells it to end in order: Home then takes
        its pipe away. A part of Home that still runs starts another one again that has ended. Neither is a crash, and a
        busy machine has time enough for both between two kills."""
        v3home = self.v3home()
        app = ("import os, signal, sys, time; pipe = sys.argv[1]; open(pipe, 'w').close(); "
               "signal.signal(signal.SIGHUP, lambda *_: (os.unlink(pipe), os._exit(0))); print(os.getpid(), flush=True); time.sleep(120)")
        starter = """import os, subprocess, sys, time
folder, *others = sys.argv[1:]
print(os.getpid(), flush=True)
command = [sys.executable, "-c", others[0], *([folder, *others[1:]] if others[1:] else [folder + "/pipe"])]
it = subprocess.Popen(command, preexec_fn=os.setpgrp)
for _ in range(6000):
    if it.poll() is not None:
        open(folder + "/again", "w").close()
    time.sleep(0.02)
"""
        real = os.kill

        def slowly(pid, action):
            real(pid, action)
            REAL_SLEEP(0.1)

        def runs(pid, folder):
            command = subprocess.run(["ps", "-ww", "-o", "command=", "-p", str(pid)], stdout=subprocess.PIPE, text=True).stdout
            return folder in command  # a program that has ended has no command, and another one with its number not this folder

        def end(started, folder, *others):
            for pid in others:
                with contextlib.suppress(ProcessLookupError):
                    if runs(pid, folder):
                        real(pid, signal.SIGKILL)
            if started.poll() is None:
                started.kill()
            started.wait(30)
            started.stdout.close()
        for still, story in ((False, "all at once"), (True, "all at once"), (False, "one comes late"), (False, "a look fails")):
            with self.subTest(still=still, story=story), tempfile.TemporaryDirectory() as folder:
                started = subprocess.Popen([sys.executable, "-c", starter, folder, starter, app], stdout=subprocess.PIPE,
                                           text=True, start_new_session=True)
                self.addCleanup(end, started, folder)
                controller, host, last = (int(started.stdout.readline()) for _ in range(3))
                self.addCleanup(end, started, folder, last, host)
                self.assertEqual(controller, started.pid)
                app_of_it = [(last, "the process that runs apps")]
                looks = {"all at once": [app_of_it] * 2, "one comes late": [[], app_of_it], "a look fails": [app_of_it]}[story]

                found = [host]

                class Home:
                    process = started
                    host = property(lambda self: found.pop())  # a Home that has ended is not found a second time

                    def children(self):
                        if not looks:
                            raise v3home.NoResult("the list of programs did not come")
                        return looks.pop(0)
                for pid in (host, last) if still else ():
                    real(pid, signal.SIGSTOP)
                fails = contextlib.nullcontext()
                if story == "a look fails":
                    fails = self.assertRaisesRegex(v3home.NoResult, "did not come")
                with mock.patch.object(v3home.os, "kill", slowly), fails:
                    v3home.Home.kill_everything(Home())
                started.wait(30)
                deadline = time.monotonic() + 10
                while (left := [pid for pid in (controller, host, last) if runs(pid, folder)]) and time.monotonic() < deadline:
                    REAL_SLEEP(0.05)
                self.assertEqual(left, [], "a part of the killed Home is still there")
                self.assertTrue(Path(folder, "pipe").exists(), "a part of the killed Home tidied up")
                self.assertFalse(Path(folder, "again").exists(), "a part of Home started another one again")
                self.assertEqual(started.returncode, -signal.SIGKILL)

    def test_whoever_started_another_program_of_home_stands_before_it(self):
        """Numbers of programs begin again at some time, so that a newer one can have the smaller number."""
        v3home = self.v3home()
        rows = {600: (700, "a helper"), 700: (800, "elastos managed-runtime"), 800: (900, "elastos home --browser"),
                900: (1, "elastos")}
        home = types.SimpleNamespace(tell=lambda: None, process=types.SimpleNamespace(pid=900), way="home",
                                     data=Path("/no/such/home"))
        with mock.patch.object(v3home, "table_of_processes", lambda: rows):
            self.assertEqual([pid for pid, _ in v3home.Home.children(home)], [700, 600])

    @staticmethod
    def v3home():
        with mock.patch.object(sys, "path", [str(SOURCE), *sys.path]):
            return importlib.import_module("v3home")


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

    def test_a_folder_that_goes_away_while_the_test_looks_ends_nothing(self):
        """Home wipes the folder of an app that ended while a walk looks for what is kept."""
        for name in "ab":
            (self.root / "enclaves" / name).mkdir(parents=True)
            (self.root / "enclaves" / name / "kept").write_text(name)
        seen = []
        for path in self.look.below(self.root):
            seen.append(path.relative_to(self.root).as_posix())
            if path.name in "ab":  # the other one goes, when nobody has looked into it yet
                shutil.rmtree(self.root / "enclaves" / ("b" if path.name == "a" else "a"), ignore_errors=True)
        self.assertEqual(seen[0], "enclaves")
        self.assertEqual(sorted(seen[1:3]), ["enclaves/a", "enclaves/b"])
        (self.root / ".hidden").write_text("")
        self.assertEqual(sorted(self.look.below(self.root)), sorted(self.root.rglob("*")))
        shut = self.root / "shut"
        shut.mkdir(mode=0)
        self.addCleanup(shut.chmod, 0o700)
        if os.geteuid():  # nothing is shut for the system's own account
            with self.assertRaisesRegex(Exception, "part of the disk could not be searched"):
                list(self.look.below(self.root))

    def test_a_text_with_many_empty_lines_is_searched_at_once(self):
        (self.root / "file").write_bytes(b"the end" + b"\n" * 80 + b".")
        ask = "import on_disk, sys; print(on_disk.Disk(sys.argv[1]).find('words', on_disk.holds(b'secret')))"
        done = subprocess.run([sys.executable, "-B", "-c", ask, str(self.root)], cwd=SOURCE, capture_output=True, text=True, timeout=60)
        self.assertEqual((done.stdout, done.stderr), ("[]\n", ""))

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
