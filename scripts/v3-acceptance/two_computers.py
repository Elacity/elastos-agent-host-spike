"""E2E-3 between two computers, and with Homes that are off for a while. A part of path 23.

Without a setting both Homes run here, which shows what waits and what is still allowed after a new start. When the person who
runs path 23 says how to reach another computer, Sam's Home runs there. Each setting is a command. It starts this file there,
reads one line of JSON for each step on its standard input and answers on its standard output:

    V3_SECOND_COMPUTER   Sam's computer stands in the same house: the two Homes have to find each other by themselves
    V3_OTHER_PLACE       Sam's computer stands somewhere else: the two Homes meet through a meeting point
    V3_MEETING_POINT     with V3_OTHER_PLACE: a third computer that both can reach. Its command also has --address

    ssh other.example.org 'cd /place && V3_START=home V3_BIN=/programs python3 scripts/v3-acceptance/two_computers.py --serve /new/folder'
    ... --serve /new/folder --address 203.0.113.7:7443        for the meeting point: where both computers reach it

V3_TREE and V3_BIN there have to be of the same release as here. Nothing but those lines passes between the computers outside
the connection that is tested. Everything a person does goes through the screens of People, Inbox, Chat and System, as Home's
page brings them; the browser itself is tried in the first part of path 23.
"""
import argparse
import contextlib
import hashlib
import json
import os
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import two_places  # first: with --serve it says where this Home lies
import app_workers
import chat_app
import inbox_app
import people_app
import two_homes
import v3home
from v3home import NoResult, NotConnected, own_port

HERE, HOUSE, FAR, MEETING = "", "V3_SECOND_COMPUTER", "V3_OTHER_PLACE", "V3_MEETING_POINT"
APART = "each person starts Home on a separate computer"
WAITS = "what was written to a Home that was off arrives once, and both conversations are still there"
KEPT = "what a Home confirmed before its Chat was opened is there once after that Home stops or is killed"
RIGHTS = "after a new start no app keeps a permission that was given for one use"
RELAY = "the two Homes use a relay between separate sites for the Chat exchange"
MDNS = "mDNS supplies the direct LAN route for the Chat exchange"
SOCKETS = "only Runtime handles raw sockets and IP addresses during the {} Chat exchange"
QUIET = 30  # seconds in which nothing may arrive. The same words arrive within a few seconds when there is a way
ALWAYS, ONCE = "Always, for this folder", "Only this time"
# Home, and the Runtime of its apps, which Home starts beside itself. No helper of Home has this name.
RUNTIME = re.compile(r"/bin/elastos( serve --addr 127\.0\.0\.1:\d+)?$")
ADDRESS = re.compile(r"(?<![\d.])(?:\d{1,3}\.){3}\d{1,3}(?![\d.])|\[[0-9a-f:]{3,}\]", re.I)


def computer():
    """What tells this computer from every other one, as a digest: the number itself says too much."""
    if sys.platform == "darwin":
        told = subprocess.run(["ioreg", "-rd1", "-c", "IOPlatformExpertDevice"], capture_output=True, text=True).stdout
        found = re.search(r'"IOPlatformUUID" = "([^"]+)"', told)
        number = found and found[1]
    else:
        number = Path("/etc/machine-id").read_text().strip()
    if not number:
        raise NoResult("this computer does not say which one it is")
    return hashlib.sha256(number.encode()).hexdigest()


def is_own(address):
    """Whether this address is on the computer itself."""
    host = address.rsplit(":", 1)[0].strip("[]")
    return host.startswith("127.") or host in ("::1", "localhost") or host.startswith("::ffff:127.")


def written(raw):
    """An address of Linux's own table, as a person writes it."""
    host, port = raw.split(":")
    words = b"".join(bytes.fromhex(host[at:at + 8])[::-1] for at in range(0, len(host), 8))
    text = socket.inet_ntop(socket.AF_INET if len(words) == 4 else socket.AF_INET6, words)
    return f"{text if len(words) == 4 else f'[{text}]'}:{int(port, 16)}"


def sockets_of(pids):
    """{process: [kind, own address, other address]} of every internet socket that these processes hold."""
    found = {}
    if sys.platform == "darwin":
        done = subprocess.run(["lsof", "-nP", "-a", "-i", "-p", ",".join(map(str, pids)), "-FpPn"], capture_output=True, text=True)
        if done.returncode not in (0, 1) or done.stderr.strip():
            raise NoResult(f"nobody can say which sockets are open: {done.stderr[-300:]}")
        pid = kind = None
        for line in done.stdout.splitlines():
            if line[0] == "p":
                pid = int(line[1:])
            elif line[0] == "P":
                kind = line[1:].lower()
            elif line[0] == "n":
                own, _, other = line[1:].partition("->")
                found.setdefault(pid, []).append([kind, own, other])
        return found
    closed = []
    for pid in pids:
        try:
            held = {os.readlink(file) for file in Path(f"/proc/{pid}/fd").iterdir()}
            rows = table_of_sockets(pid)
        except FileNotFoundError:
            continue  # it has ended
        except PermissionError:
            closed.append(pid)
            continue
        mine = [row[:3] for row in rows if f"socket:[{row[3]}]" in held]
        if mine:
            found[pid] = mine
    if closed:
        # The helper with the keys lets nobody look into it. A socket of it would stand in the table without a holder that
        # can be read, and then nobody knows whose it is.
        own = {row[3]: row for row in table_of_sockets("self") if row[4] == str(os.getuid()) and row[3] != "0" and not is_own(row[1])}
        for file in Path("/proc").glob("[0-9]*/fd/*"):
            with contextlib.suppress(OSError):
                own.pop(os.readlink(file)[len("socket:["):-1], None)
        if own:
            raise NoResult(f"nobody can say which program has these sockets: {[row[:3] for row in own.values()]}")
    return found


def table_of_sockets(pid):
    """Linux's own list for the network that this process sees: [kind, own address, other address, number, user]."""
    rows = []
    for kind in ("tcp", "tcp6", "udp", "udp6", "raw", "raw6", "icmp", "icmp6"):
        for row in map(str.split, Path(f"/proc/{pid}/net/{kind}").read_text().splitlines()[1:]):
            rows.append([kind, written(row[1]), written(row[2]), row[9], row[7]])
    return rows


class Friend(two_places.Place):
    """One person with one Home, who uses its screens. Every step takes and gives plain values."""

    def __init__(self, home, address=""):
        super().__init__(home)
        self.address, self.network, self.chat, self.app = address, {}, None, None

    # -- the computer and its Home ------------------------------------------------------------------
    def tells(self):
        """Which computer this is, how Home was started there, and what it runs."""
        return {"computer": computer(), "way": self.home.way, "tests": two_computers_digest(),
                "release": self.home.run("--version").strip()}

    def moves(self):
        """Home listens for other Homes at another port than before, in the whole house: an address that somebody
        kept leads nowhere."""
        (self.home.data / "config.toml").write_text(f'carrier_bind_addr = "0.0.0.0:{own_port(socket.SOCK_DGRAM)}"\n')

    def stays_here(self):
        """Home listens on this computer only, as if the other Home of this computer were on another one."""
        two_homes.fixed_address(self.home)

    def begins(self, name, network):
        """The first start: the person comes, and gives themself a passkey and a passphrase."""
        self.network = network
        self.home.start(env=network)
        self.home.enrol(name)

    def ends(self):
        """Home and every program of it are gone from this computer."""
        before = len(self.home.faults)
        self.home.stop()
        self.chat = None
        assert not self.home.faults[before:], f"Home did not end wholly: {self.home.faults[before:]}"

    def is_killed(self):
        """Every program of this Home is ended at once, and none of them tidies up."""
        host = self.home.host
        self.home.kill_everything()
        if not self.home.until(lambda: not self.home.children() and host not in v3home.table_of_processes(), 30):
            raise NoResult("part of Home survived being killed, so this is no crash")
        self.ends()

    def comes_back(self, network=None):
        """Home starts again, and its person types the passphrase."""
        self.network = self.network if network is None else network
        # A person's Home has one address. The quick start gets the one that it had, for which the passkey was made.
        self.home.start(env=self.network, port=self.home.port)

    def makes_community(self, network):
        """The settings of a community that starts at this Home."""
        self.network = network
        self.home.start(env=network)
        work = self.home.folder / "community"
        work.mkdir(mode=0o700)
        for words in (("create-authority-key", "--key", work / "authority.key"),
                      ("export-local-bootstrap-receipt", "--data-root", self.home.data, "--runtime-kind", "gateway",
                       "--output", work / "peer.json"),
                      ("generate-initial", "--authority-key", work / "authority.key", "--network-id", "test.computers",
                       "--conversation-id", "community", "--bootstrap-peer", work / "peer.json",
                       "--output", work / "community.json")):
            self.home.run("collaboration-config", *words)
        self.home.stop()
        return self.community((work / "community.json").read_text())

    def meeting_point(self):
        """This Home is where the others meet. What they have to know of it: its settings, as Home reads them."""
        place, (host, port) = self.home.folder / "meeting", self.address.rsplit(":", 1)
        place.mkdir(mode=0o700)
        name = f"IP:{host}" if re.fullmatch(r"[\d.]+", host) else f"DNS:{host}"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
                        "-pkeyopt", "ec_param_enc:named_curve", "-nodes", "-keyout", str(place / "key.pem"), "-out", str(place / "cert.pem"), "-days", "1", "-subj", "/CN=meeting-point", "-addext", f"subjectAltName={name}"],
                       check=True, capture_output=True, timeout=60)
        (place / "key.pem").chmod(0o600)
        key = subprocess.run(["openssl", "x509", "-in", str(place / "cert.pem"), "-noout", "-pubkey"], check=True,
                             capture_output=True).stdout
        key = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "DER"], input=key, check=True, capture_output=True).stdout
        with (self.home.data / "config.toml").open("a") as settings:
            settings.write(f'gateway_public_publisher_bootstrap = true\ncarrier_relay_bind_addr = "0.0.0.0:{port}"\n'
                           f'carrier_relay_tls_cert = "{place / "cert.pem"}"\ncarrier_relay_tls_key = "{place / "key.pem"}"\n')
        self.network = {"ELASTOS_CARRIER_NETWORK": "relay", "ELASTOS_RELAY_URL": f"https://{self.address}/",
                        "ELASTOS_RELAY_SPKI_SHA256": hashlib.sha256(key).hexdigest(), "ELASTOS_CARRIER_MDNS": "0"}
        return self.network

    # -- Chat -----------------------------------------------------------------------------------------
    def opens_chat(self, friend):
        self.chat = chat_app.Chat(self.home).into(friend)

    def chat_is_closed(self):
        """Nobody has Chat open on this Home, and Home runs none."""
        def running():
            try:
                return [row["name"] for row in app_workers.apps(self.home) if row["status"] in ("running", "starting")]
            except (OSError, ValueError, KeyError):
                return None  # the Runtime for apps starts or ends: nobody knows yet what runs
        found = []
        if not self.home.until(lambda: found.append(running()) or found[-1] is not None, 60):
            raise NoResult("nobody can say which apps run on this Home")
        return self.chat is None and chat_app.NAME not in found[-1]

    def unread_from(self, friend, count, seconds=120):
        """Chat shows beside this friend how many messages nobody has read yet. A closed Chat is opened for it. What Chat
        shows instead, or nothing."""
        self.chat = self.chat or chat_app.Chat(self.home)
        wanted = [f"{count} unread"] if count else []

        def marks():
            rows = [row for _, text, row in self.chat.look().list("chats") if friend in text]
            return [badge["label"] for row in rows for badge in row.get("badges", ())] if rows else None
        if self.home.until(lambda: marks() == wanted, seconds):
            return []
        return [str(marks()), self.chat.words()]

    def goes_into(self, friend):
        self.chat.into(friend)

    def writes(self, *messages):
        self.chat.send(*messages)

    def rows(self, words):
        return [text for _, text, _ in self.chat.look().list("messages") if words in text]

    def reads(self, words, seconds=300):
        """Whether this message stands in the open conversation."""
        return bool(self.home.until(lambda: self.rows(words), seconds))

    def stands(self, said, seconds=300):
        """The whole conversation stands there: each of these messages once, one below the other. What is there instead, or
        nothing. It is looked at for a while more, because a message that comes twice comes the second time later."""
        def now():
            rows = [text for _, text, _ in self.chat.look().list("messages")]
            places = [[at for at, row in enumerate(rows) if words in row] for words in said]
            each = len(set(map(tuple, places))) == len(places)  # two of them in one row are one message
            return each and all(len(found) == 1 for found in places) and places == sorted(places), rows
        self.home.until(lambda: now()[0], seconds)
        for _ in range(10):
            right, rows = now()
            if not right:
                return rows
            time.sleep(1)
        return []

    def has_arrived(self, words, seconds=300):
        """Chat says that the friend's Home has confirmed this message."""
        self.chat.row("messages", words, "arrival")
        said = bool(self.home.until(lambda: "has confirmed it" in self.chat.look().text(), seconds))
        self.chat.did({"left": "message-state"})
        return said

    def still_waits(self, seconds=0):
        """Chat goes on saying that a message has not arrived, all this time."""
        self.home.until(lambda: "Sending" in self.chat.look().text(), 20)
        end = time.monotonic() + seconds
        while "Sending" in self.chat.look().text():
            if time.monotonic() >= end:
                return True
            time.sleep(1)
        return False

    # -- who holds a socket -----------------------------------------------------------------------------
    def reaches_out(self):
        """What leaves this computer, by program, and what an app shows of addresses while the two write."""
        rows = dict(self.home.children())
        rows[self.home.host] = str(self.home.elastos)
        apps, found = set(app_workers.workers(self.home)), sockets_of(rows)
        assert len(apps) >= 1, "no app runs while the two write"
        named = {pid: rows[pid].split(str(self.home.folder))[-1] for pid in found}
        return {"apps": [[named[pid], *one] for pid in found if pid in apps for one in found[pid]],
                "out": sorted({(named[pid], kind) for pid in found if pid not in apps for kind, own, other in found[pid]
                               if not is_own(own) or other and not is_own(other) and not other.startswith(("0.0.0.0", "[::]", "*"))}),
                "shown": ADDRESS.findall(self.chat.look().words())}

    # -- permissions ------------------------------------------------------------------------------------
    def permissions(self):
        """Who may do what, as System shows it to the owner: {app: what it says}."""
        reply = self.home.app("/api/apps/system/rights", token=self.home.open_app("system"))
        assert reply.status == 200, f"System does not show who may do what: {reply}"
        # A sentence comes in pieces, because a name in it is not translated.
        return {row["name"]: sorted("".join(part if isinstance(part, str) else part["name"] for part in right["says"])
                                    for right in row["rights"]) for row in reply.json["rows"]}

    def gives_permissions(self):
        """An app asks for two folders. The person allows one for good and the other for one use."""
        project = inbox_app.an_app_that_asks(self.home)
        accepted, self.app = self.home.install_app(project / "dist/bundle", "asks-files")
        assert accepted, f"the app that asks is refused: {self.app}"
        self.home.add_app(project / "dist/bundle", self.app)
        inbox_app.answers_last(self.home)
        running = self.opens_the_app()
        self.says("Documents", ALWAYS, running)
        self.says("Pictures", ONCE, running)
        return self.permissions()

    def opens_the_app(self):
        opened = self.home.launch(self.app)
        assert opened.status == 200, f"the app does not start: {opened}"
        return opened.json["id"]

    def says(self, folder, answer, running):
        inbox = inbox_app.Inbox(self.home)
        try:
            inbox.open("Read access request", "asks-files", folder, ALWAYS, ONCE, "No")
        except NoResult as why:
            raise NoResult(f"{why}; Home itself has {len(self.asked())} such questions that wait") from why
        inbox.press(answer)
        question = inbox.question()
        assert question["yes"] == answer, f"Home asks something else: {question['yes']}"
        inbox.answer(question, True)
        self.home.frame(running, f"{folder} allowed.")

    def asks_again(self):
        """After a new start: what System shows before the app runs, and whether the app then has a folder again without
        asking. The person allows the one for one use again."""
        shown = self.permissions()
        running = self.opens_the_app()
        had = []

        def said():
            text = json.dumps(self.home.frame(running))
            had[:] = [folder for folder in ("Documents", "Pictures") if f"{folder} allowed." in text]
            return self.asked() or len(had) == 2
        if not self.home.until(said, 120):
            raise NoResult(f"after the new start the app neither has nor asks for its folders: {had}")
        if "Pictures" not in had:
            self.says("Pictures", ONCE, running)
        return {"shown": shown, "had": had}

    def asked(self):
        """The apps' questions about files that wait for the person's answer."""
        reply = self.home.app("/api/apps/inbox/summary", token=self.home.open_app("inbox"))
        assert reply.status == 200, f"Inbox does not say what waits: {reply}"
        return [row for row in reply.json["notifications"]["entries"] if row["title"] == "Read access request"
                and row.get("action_ref") and not row.get("acted") and not row.get("dismissed")]


def two_computers_digest():
    """Which version of these tests this is. Two versions do not walk one journey."""
    here = Path(__file__).resolve().parent
    return hashlib.sha256(b"".join(hashlib.sha256((here / name).read_bytes()).digest() for name in (
        "two_computers.py", "two_places.py", "v3home.py", "chat_app.py", "inbox_app.py", "people_app.py"))).hexdigest()


def lay_out(home):
    inbox_app.lay_out(home)
    chat_app.with_people(home)


def install(home, address=""):
    home.install(lay_out)
    for app in (people_app, inbox_app, chat_app):
        app.record(home)
    friend = Friend(home, address)
    friend.moves()
    return friend


def given():
    """The arrangements that this run has computers for, or else the one with both Homes here."""
    if bool(os.environ.get(FAR)) != bool(os.environ.get(MEETING)):
        raise NoResult(f"{FAR} and {MEETING} go together")
    return [setting for setting in (HOUSE, FAR) if os.environ.get(setting)] or [HERE]


class Exchange:
    """What Maya and Sam do with each other, and what it says. `told` is each step of the way, for the private log."""

    def __init__(self, maya, sam, meeting=None):
        self.people, self.meeting = {"Maya": maya, "Sam": sam}, meeting
        self.said, self.began, self.kept, self.after = [], time.monotonic(), {}, []

    def told(self, words):
        print(f"{time.monotonic() - self.began:7.1f} s  {words}", file=sys.stderr, flush=True)

    def other(self, name):
        return next(one for one in self.people if one != name)

    def meet(self):
        """Sam adds Maya by her ID, she accepts, and both open their conversation."""
        maya, sam = self.people.values()
        sam.ask_contact(maya.own_id())
        maya.accept()
        assert maya.has_contact() and sam.has_contact(), "the two people never became contacts"
        for name, one in self.people.items():
            one.opens_chat(self.other(name))
        self.told("they are contacts, and each has the conversation open")

    def writes(self, name, *messages):
        self.people[name].writes(*messages)
        self.said.extend(messages)

    def arrives(self, name, words):
        assert self.people[self.other(name)].reads(words), f"{name}'s message never arrived: {words}"
        assert self.people[name].has_arrived(words), f"{name} is not told that the message arrived: {words}"

    def talk(self, when):
        for name in self.people:
            words = f"{name} writes {when}"
            began = time.monotonic()
            self.writes(name, words)
            self.arrives(name, words)
            self.told(f"{words}: read and confirmed after {time.monotonic() - began:.1f} s")

    def all_stands(self, when):
        for name, one in self.people.items():
            instead = one.stands(self.said)
            assert not instead, f"{when}, {name}'s conversation is not each message once and in order: {instead}, " \
                                f"and it should have {self.said}"
        self.told(f"{when}: both have the whole conversation, {len(self.said)} messages, each once")

    def back(self, *names):
        """These Homes start again, and their people open the app that asks, and their conversation."""
        for name in names:
            self.people[name].comes_back()
        for name in names:
            self.after.append((name, self.people[name].asks_again()))
            self.told(f"{name} started again: {self.after[-1][1]}")
            self.people[name].opens_chat(self.other(name))

    def nothing_was_left(self):
        """After every new start: only the permission that was given for longer."""
        assert {name for name, _ in self.after} == set(self.people), "not both Homes were started again"
        for name, seen in self.after:
            assert "Pictures" not in seen["had"], f"after a new start an app has a folder of {name}'s that it was given for one use"
            assert seen["had"] == ["Documents"], f"after a new start an app lost the folder that {name} gave it for good"
            assert seen["shown"] == self.kept[name], f"after a new start System shows {name} other permissions than the " \
                                                     f"lasting ones: {seen['shown']} instead of {self.kept[name]}"

    def permissions(self):
        for name, one in self.people.items():
            shown = one.gives_permissions()
            mine = shown.get("asks-files", [])
            assert any("Documents" in line for line in mine), f"System does not show {name} the lasting permission: {shown}"
            self.kept[name] = dict(shown, **{"asks-files": [line for line in mine if "Pictures" not in line]})
        self.told("on each Home an app may read one folder for good, and another one for one use")

    def one_is_off(self):
        """Each Home in turn is ended wholly. What is written to it meanwhile waits, also when the writer's Home stays on."""
        for off in reversed(self.people):
            on = self.other(off)
            self.people[off].ends()
            # The second one right after the first, as somebody writes in a hurry.
            self.writes(on, *(f"{on}'s {number} message while {off} was off" for number in ("first", "second")))
            assert self.people[on].still_waits(5), f"{on}'s Chat says that a message arrived at a Home that is off"
            self.back(off)
            for words in self.said[-2:]:
                self.arrives(on, words)
            self.all_stands(f"after {off}'s Home was off")
            self.talk(f"after {off}'s Home was off")

    def both_are_off(self):
        """Maya writes to Sam's Home, which is off, and ends hers too. Then both start again."""
        maya, sam = self.people.values()
        sam.ends()
        self.writes("Maya", "Maya's message before both were off")
        assert maya.still_waits(5), "Maya's Chat says that a message arrived at a Home that is off"
        maya.ends()
        self.back("Sam", "Maya")
        self.arrives("Maya", self.said[-1])
        self.all_stands("after both Homes were off")
        self.talk("after both Homes were off")
        self.all_stands("at the end")

    def confirmed(self, name, messages, when, seconds=300):
        for words in messages:
            assert self.people[name].has_arrived(words, seconds), f"{when}, {name} is not told that the message arrived: {words}"

    def confirmed_before_chat_opens(self):
        """A Home confirms messages while its Chat is closed. Then it stops in good order, or is killed, twice. Its Chat
        has each message once afterwards, and the writer goes on seeing that they arrived."""
        for reader, how in (("Sam", "stops"), ("Maya", "is killed")):
            writer, home = self.other(reader), self.people[reader]
            home.ends()
            home.comes_back()
            assert home.chat_is_closed(), f"{reader}'s Chat runs although nobody opened it"
            messages = [f"{writer}'s {number} message while {reader}'s Chat was closed" for number in ("first", "second")]
            for words in messages:
                self.writes(writer, words)
            self.confirmed(writer, messages, f"while {reader}'s Chat was closed")
            for time_ in ("once", "twice"):
                assert home.chat_is_closed(), f"{reader}'s Chat runs although nobody opened it"
                (home.ends if how == "stops" else home.is_killed)()
                self.confirmed(writer, messages, f"after {reader}'s Home {how} {time_}", 30)
                home.comes_back()
                self.confirmed(writer, messages, f"after {reader}'s Home came back", 30)
            assert home.chat_is_closed(), f"{reader}'s Chat runs although nobody opened it"
            instead = home.unread_from(writer, len(messages))
            assert not instead, f"{reader}'s Chat does not show {len(messages)} unread messages of {writer}: {instead}"
            home.goes_into(writer)
            for words in messages:
                self.arrives(writer, words)
            self.all_stands(f"after {reader}'s Home {how} before its Chat was opened")
            # What was read stays read over the next start.
            instead = home.unread_from(writer, 0)
            assert not instead, f"{reader}'s Chat still shows messages of {writer} as unread after they were read: {instead}"
            home.ends()
            home.comes_back()
            instead = home.unread_from(writer, 0)
            assert not instead, f"{reader}'s Chat shows messages of {writer} as unread that were read: {instead}"
            home.goes_into(writer)
            self.confirmed(writer, messages, f"after {reader} read them", 30)
            self.all_stands(f"after {reader} read them")

    def without_a_way(self, name, words):
        """Nobody can bring this message now. That it waits shows what brought the ones before."""
        self.writes(name, words)
        waits = self.people[name].still_waits(QUIET)
        self.told(f"without the way between them the message {'waits' if waits else 'ARRIVES'}")
        return waits


def sockets(both, exchange, way):
    """While the two write, only the Runtime of each Home speaks with the world."""
    with both.step(SOCKETS.format(way)):
        for name, one in exchange.people.items():
            seen = one.reaches_out()
            exchange.told(f"{name}'s Home: {seen}")
            assert not seen["apps"], f"an app of {name}'s Home has a socket: {seen['apps']}"
            assert not seen["shown"], f"Chat shows {name} an address of the network: {seen['shown']}"
            assert seen["out"], f"nothing in {name}'s Home has a socket that leaves the computer"
            others = [program for program, _ in seen["out"] if not RUNTIME.search(program)]
            assert not others, f"other programs of {name}'s Home speak with the world: {others}"


def begin(maya, sam, network, meeting=None):
    """Two Homes in one community, each with its person. The community starts at the meeting point, or else at Maya's."""
    first = meeting or maya
    community = first.makes_community(network)
    for one in (maya, sam):
        if one is not first:
            one.community(community)
    if meeting:
        meeting.comes_back()
    for one, name in ((maya, "Maya"), (sam, "Sam")):
        one.begins(name, network)


def apart(here, there):
    assert here["computer"] != there["computer"], "both Homes run on one computer"
    if here["tests"] != there["tests"]:
        raise NoResult("the other computer has another version of these tests")
    if here["release"] != there["release"]:
        raise NoResult(f"the two computers have different releases: {here['release']} and {there['release']}")
    if {here["way"], there["way"]} != {"home"}:
        raise NoResult(f"not both Homes were started as a person does: {here['way']} and {there['way']}")


def walk(both, case, setting):
    """The journey in this arrangement. Its steps become steps of `both`, the journey of path 23."""
    others, meeting = [], None
    place = {HERE: "here", HOUSE: "near", FAR: "far"}[setting]
    try:
        maya = install(case.home(f"maya-{place}"))
        if setting == HERE:
            sam, network = install(case.home(f"sam-{place}")), two_homes.DIRECT
            for one in (maya, sam):
                one.stays_here()
        else:
            sam, network = Afar("Sam's computer", os.environ[setting]), {}  # nothing set, just as a person starts Home
            others.append(sam)
        if setting == FAR:
            meeting = Afar("the meeting point", os.environ[MEETING])
            others.append(meeting)
            network = meeting.meeting_point()
        begin(maya, sam, network, meeting)
        exchange = Exchange(maya, sam, meeting)
        exchange.meet()
        exchange.talk("on the first day")
        if setting != HERE:
            sockets(both, exchange, "relay" if meeting else "direct")
        exchange.permissions()
        with both.step(WAITS):
            exchange.one_is_off()
            exchange.both_are_off()
        with both.step(KEPT):
            exchange.confirmed_before_chat_opens()
        with both.step(RIGHTS):
            exchange.nothing_was_left()
        if setting != HERE:
            with both.step(RELAY if meeting else MDNS):
                (through_the_meeting_point if meeting else by_mdns)(exchange, maya, sam)
            with both.step(APART):
                apart(maya.tells(), sam.tells())
        for one in (maya, sam, *([meeting] if meeting else [])):
            one.ends()
    finally:
        for one in others:
            one.close()


def through_the_meeting_point(exchange, maya, sam):
    """Without the meeting point nothing arrives, and with it the same message does."""
    meeting = exchange.meeting
    meeting.ends()
    if not exchange.without_a_way("Maya", "Maya writes without a meeting point"):
        raise NotConnected("the two Homes write to each other without the meeting point too, so nothing shows that they used it")
    meeting.comes_back()
    exchange.arrives("Maya", exchange.said[-1])
    exchange.all_stands("with the meeting point again")


def by_mdns(exchange, maya, sam):
    """Both Homes move, so no address that anybody kept is right. They find each other only when they may ask the house."""
    for ways, wanted in (({"ELASTOS_CARRIER_MDNS": "0"}, False), ({}, True)):
        for one in (maya, sam):
            one.ends()
            one.moves()
        for name, one in exchange.people.items():
            one.comes_back(ways)
            one.opens_chat(exchange.other(name))
        if not wanted and not exchange.without_a_way("Maya", "Maya writes while nobody may ask the house"):
            raise NotConnected("the two Homes find each other without mDNS too, so nothing shows that it supplied the way")
    exchange.arrives("Maya", exchange.said[-1])
    exchange.all_stands("found by mDNS")


class Afar(two_places.Afar):
    """The person at the other computer."""

    def close(self):
        """The other computer ends its Home when nobody asks any more."""
        with contextlib.suppress(OSError):
            self.serving.stdin.close()
        try:
            self.serving.wait(120)
        except subprocess.TimeoutExpired:
            self.serving.kill()
            self.serving.wait()


def main():
    asks = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    asks.add_argument("--serve", metavar="FOLDER", required=True, help="serve one Home of this computer, in this new folder")
    asks.add_argument("--address", default="", help="for the meeting point: HOST:PORT where the others reach this computer")
    options = asks.parse_args()
    two_places.serve(options.serve, lambda folder: install(v3home.Home(folder), options.address))


if __name__ == "__main__":
    tempfile.tempdir = os.environ.get("TMPDIR")
    main()
