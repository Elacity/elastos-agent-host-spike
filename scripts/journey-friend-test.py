"""Path 23 installs all three apps and looks at them on each Home while the screens are open."""
import ast
import contextlib
import json
import os
from pathlib import Path
import re
import runpy
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

HERE = Path(__file__).parent / "v3-acceptance"
sys.path.insert(0, str(HERE))
import app_workers
import chat_app
import inbox_app
import journey
import people_app
import release_apps
import run
import system_app
import two_computers
import two_homes
import v3home

NETWORK = (
    "each person starts Home on a separate computer",
    "the two Homes use a relay between separate sites for the Chat exchange",
    "mDNS supplies the direct LAN route for the Chat exchange",
    "only Runtime handles raw sockets and IP addresses during the relay Chat exchange",
    "only Runtime handles raw sockets and IP addresses during the direct Chat exchange",
)


class PeopleEvidence(unittest.TestCase):
    """Path 17 against replies that used to be enough to pass."""

    @staticmethod
    def step(name, **fixtures):
        source = HERE / "path-17-people.py"
        code = ast.parse(source.read_text())
        code.body = [part for part in code.body if isinstance(part, ast.FunctionDef) and part.name == name]
        scope = dict(os=os, people_app=people_app, system_app=system_app, unmarked=v3home.unmarked,
                     NoResult=v3home.NoResult, **fixtures)
        exec(compile(code, str(source), "exec"), scope)
        return scope[name]

    def test_a_row_is_not_a_confirmation(self):
        app = object.__new__(people_app.People)
        app.home = Mock(until=lambda check, seconds: check())
        app.look = app.did = app.contacts = Mock()
        row = {"cells": [[{"text": "Bob"}], [{"text": "Request sent."}]]}
        elements = {"add.id": {"body": {"field": {"value": ""}}},
                    "add.who": {"body": {"status": {"text": "If that is right, send the request."}}},
                    "told": {"body": {"status": {"tone": "good", "text": ""}}}}
        app.windows = {0: {"elements": elements, "order": list(elements), "rows": {"people.rows": {"rows": {0: row}}}}}
        with self.assertRaises(v3home.NoResult):
            app.ask("did:friend")
        elements["told"]["body"]["status"]["text"] = "Request sent."
        app.ask("did:friend")

    def test_refused_name_needs_the_field_from_home(self):
        app, home = Mock(), Mock()
        def rename(name, *wanted):
            app.body.return_value = {"value": name}
            if wanted:
                return "Choose another name"
            home.ok.return_value = {"identity": {"profile": {"display_name": name}}}
            return "Profile saved."
        app.rename.side_effect = rename
        field = {"id": "me.name", "body": {"field": {"value": ""}}}
        elements = []
        app.ask.return_value = Mock(status=200, json={"windows": [{"id": 0, "elements": elements}]})
        profile = self.step("profile", plain=lambda text: None)
        with self.assertRaisesRegex(AssertionError, "refused name"):
            profile(home, app)
        elements.append(field)
        with self.assertRaisesRegex(AssertionError, "refused name"):
            profile(home, app)
        field["body"]["field"]["value"] = "x" * 200
        profile(home, app)

    def test_a_late_request_cannot_end_the_block(self):
        with tempfile.TemporaryDirectory() as work:
            alice, app, clock = Mock(), Mock(), Mock()
            alice.folder = Path(work)
            current = alice.folder / "home.log"
            receipt = b"discarded a blocked contact request\n"
            current.write_bytes(receipt)  # an earlier request
            app.body.return_value = app.row_of.return_value = None
            app.rows.return_value = [{"key": "bob", "cells": [[{"text": "Bob"}]]}]
            blocks = self.step("blocks", People=lambda home: app, time=clock)

            def delivery(check, seconds):
                self.assertEqual(seconds, 20)
                self.assertFalse(check())
                with current.open("ab") as log:
                    log.write(receipt)
                clock.monotonic.return_value = arrived
                return check()
            arrived = 21
            clock.monotonic.return_value = 0
            alice.until.side_effect = delivery
            with self.assertRaises(v3home.NoResult):
                blocks(alice, Mock())
            self.assertFalse(any("row_pressed" in call.args[0] for call in app.did.call_args_list))
            arrived = 10
            clock.monotonic.return_value = 0
            blocks(alice, Mock())
            app.did.assert_called_with({"row_pressed": [people_app.PEOPLE, "bob", "unblock"]})


class Home:
    def __init__(self, path):
        self.data = path
        self.origin = path.name
        self.installed = []
        self.recorded = []
        self.running = set()
        self.stopped = False

    def stop(self):
        self.stopped = True


class Friend(unittest.TestCase):
    def walk(self, missing=None, wrong_run=False, network=()):
        with tempfile.TemporaryDirectory() as work, contextlib.ExitStack() as stack:
            stack.enter_context(patch.dict(os.environ, V3_WORK=work))
            for setting in (two_computers.HOUSE, two_computers.FAR, two_computers.MEETING):
                os.environ.pop(setting, None)
            stack.enter_context(patch.object(v3home, "PAGES", v3home.PAGES))
            homes, sizes = {}, []
            def fixed(case, name, edit):
                self.assertNotIn(name, homes)
                self.assertNotIn(chat_app.NAME, v3home.PAGES, "install Chat once as a component")
                home = homes[name] = Home(Path(work) / name)
                edit(home)
                return home

            def install(home, name):
                home.installed.append(name)
                folder = home.data / "capsules" / name
                folder.mkdir(parents=True)
                (folder / "capsule.json").write_text(json.dumps({"execution": "component"}))

            def package(home, names):
                self.assertEqual(tuple(names), (chat_app.NAME,))
                install(home, chat_app.NAME)

            stack.enter_context(patch.object(release_apps, "install", side_effect=package))
            stack.enter_context(patch.object(chat_app, "lay_out", side_effect=AssertionError("use the release archive")))
            for app in (people_app, inbox_app):
                stack.enter_context(patch.object(app, "lay_out", lambda home, name=app.NAME: install(home, name)))
            for app in (people_app, chat_app, inbox_app):
                stack.enter_context(patch.object(app, "record", lambda home, name=app.NAME: home.recorded.append(name)))

            def browse(walk, script, maya, sam, size="", **answers):
                sizes.append(size)
                # Only the steps in the browser script, plus any explicit fixture observations.
                for step in re.findall(r'await step\("([^"]+)"', (HERE.parent / script).read_text()):
                    walk.tell(step, "PASS", "browser fixture", size)
                for step in network:
                    walk.tell(step, "PASS", "network fixture", size)
                for who in (maya, sam):
                    home = homes[who]
                    self.assertCountEqual(home.installed, ["people", "inbox", "chat-room", "home-desk"])
                    self.assertCountEqual(home.recorded, home.installed)
                    for name in ("people", "inbox", "chat-room"):
                        if (size, who == sam, name) != missing:
                            home.running.add(name)
                        run = "old" if wrong_run and name == "chat-room" else name
                        answers["worker"](who=who, app=name, run=run)

            case = stack.enter_context(patch.object(v3home, "Case")).return_value.__enter__.return_value
            stack.enter_context(patch.object(two_homes, "fixed_home", fixed))
            stack.enter_context(patch.object(two_homes, "join_homes"))
            stack.enter_context(patch.object(journey.Journey, "browser", browse))

            def together(walk, _case, setting):
                self.assertEqual(setting, two_computers.HERE, "no second computer was named")
                for step in (two_computers.WAITS, two_computers.KEPT, two_computers.RIGHTS):
                    walk.tell(step, "PASS", "exchange fixture")
            stack.enter_context(patch.object(two_computers, "walk", together))
            stack.enter_context(patch.object(v3home, "confined", return_value=True))
            stack.enter_context(patch.object(app_workers, "lasting", side_effect=lambda home: dict.fromkeys(home.running)))
            stack.enter_context(patch.object(app_workers, "apps", side_effect=lambda home: [
                {"name": name, "id": name, "status": "running"} for name in home.running]))
            proven = case.check.return_value.__enter__.return_value
            if network:
                runpy.run_path(str(HERE / "path-23-friend.py"))
                proven.assert_called_once()
            else:
                with self.assertRaises(v3home.NotConnected) as stopped:
                    runpy.run_path(str(HERE / "path-23-friend.py"))
                proven.assert_not_called()
                (Path(work) / "program-used").write_text("E2E-3\tfixture\tstart\n")
                state, _, steps = run.with_steps("E2E-3", "NOT CONNECTED", str(stopped.exception), Path(work), "fixture")
                self.assertEqual(state, "NOT CONNECTED")
                self.assertEqual([step for step, word in steps.items() if word != "PASS"], list(NETWORK))
                for step in NETWORK:
                    self.assertEqual(steps[step], "NOT CONNECTED")
                    self.assertIn(step, str(stopped.exception))
            self.assertEqual(sizes, ["desk", "phone"])
            self.assertEqual(len(homes), 4)
            self.assertTrue(all(home.stopped for home in homes.values()))
            self.assertIn("\tPASS\t", (Path(work) / "steps").read_text())

    def test_both_sizes_and_both_homes(self):
        self.walk(network=NETWORK)

    def test_the_local_exchange_alone_cannot_claim_the_whole_journey(self):
        self.walk()

    def test_the_screen_must_belong_to_the_running_app(self):
        with self.assertRaisesRegex(AssertionError, "chat-room is not running"):
            self.walk(wrong_run=True)

    def test_a_manifest_without_a_running_app_cannot_pass(self):
        with self.assertRaisesRegex(AssertionError, "inbox is not running"):
            self.walk(("phone", True, "inbox"))


class World:
    """What lies between the Homes of two people, and each fault that the journey has to notice."""
    def __init__(self, *faults):
        self.faults, self.on_its_way, self.meeting_on = set(faults), [], True


class Someone:
    """Stands for two_computers.Friend: the same questions, answered from memory."""
    def __init__(self, world, name, number=0):
        self.world, self.name, self.number = world, name, number
        self.on, self.said, self.confirmed, self.kept, self.asks = True, [], set(), [], True
        self.shown = {"asks-files": ["Opens your Documents folder.", "Opens your Pictures folder."]}
        self.chat, self.unread, self.killed = False, 0, 0

    def reaches(self):
        both = all(one.on for one in self.world.people)
        way = self.asks if self.number == "house" else self.world.meeting_on
        return both and (way or "another way" in self.world.faults)

    def deliver(self):
        for writer, words in list(self.world.on_its_way):
            reader = next(one for one in self.world.people if one is not writer)
            if self.reaches():
                self.world.on_its_way.remove((writer, words))
                reader.said += [words] * (2 if "twice" in self.world.faults and "was off" in words else 1)
                writer.confirmed.add(words)
                reader.unread += 0 if reader.chat else 1

    own_id = lambda self: self.name
    ask_contact = accept = lambda self, *_: None
    has_contact = lambda self: True

    def opens_chat(self, _friend):
        self.chat = True
        if "keeps unread" not in self.world.faults:
            self.unread = 0

    goes_into = opens_chat

    def chat_is_closed(self):
        return not self.chat and "chat runs" not in self.world.faults

    def unread_from(self, _friend, count):
        self.chat = True
        return [] if self.unread == count else [str(self.unread)]

    def is_killed(self):
        self.killed += 1
        self.ends()
        if "forgets when killed" in self.world.faults:
            self.said = self.said[:-1]
        if "unread lost" in self.world.faults:
            self.unread = 0
        if "tick lost" in self.world.faults:
            for one in self.world.people:
                one.confirmed.clear()

    def writes(self, *messages):
        for words in messages:
            self.said.append(words)
            if "lost" in self.world.faults and "was off" in words:
                continue
            self.world.on_its_way.append((self, words))
        self.deliver()

    def reads(self, words):
        self.deliver()
        return words in self.said

    def has_arrived(self, words, _seconds=300):
        return words in self.confirmed

    def still_waits(self, _seconds):
        self.deliver()
        return any(writer is self for writer, _ in self.world.on_its_way)

    def stands(self, said):
        return [] if sorted(self.said) == sorted(said) else self.said

    def ends(self):
        self.on, self.chat = False, False
        if "forgets" in self.world.faults:
            self.said = []

    def comes_back(self, network=None):
        self.on, self.asks = True, network != {"ELASTOS_CARRIER_MDNS": "0"}

    moves = lambda self: None

    def gives_permissions(self):
        return self.shown

    def asks_again(self):
        return {"shown": self.shown if "still shown" in self.world.faults else {"asks-files": self.shown["asks-files"][:1]},
                "had": ["Documents", "Pictures"] if "still allowed" in self.world.faults else ["Documents"]}

    def reaches_out(self):
        out = [("/bin/elastos", "udp"), *([("/bin/kubo", "tcp")] if "helper" in self.world.faults else [])]
        return {"apps": [["/bin/elastos-component-worker", "tcp", "1.2.3.4:5", "1.2.3.4:6"]] if "app" in self.world.faults else [],
                "out": out if "nothing out" not in self.world.faults else [],
                "shown": ["192.168.1.7"] if "address" in self.world.faults else []}


class Apart(unittest.TestCase):
    """The walk of two_computers.py goes well only when nothing of what it promises is broken."""
    def exchange(self, *faults, number="far"):
        world = World(*faults)
        world.people = [Someone(world, name, number) for name in ("Maya", "Sam")]
        made = two_computers.Exchange(*world.people)
        made.told = lambda _words: None
        return world, made

    def off_and_on(self, *faults):
        _, made = self.exchange(*faults)
        made.meet()
        made.talk("on the first day")
        made.permissions()
        made.one_is_off()
        made.both_are_off()
        made.nothing_was_left()

    def test_what_waited_arrives_once_and_nothing_else_is_allowed(self):
        self.off_and_on()
        for fault, words in (("twice", "each message once"), ("lost", "arrived at a Home that is off"),
                             ("forgets", "each message once"), ("still allowed", "given for one use"),
                             ("still shown", "other permissions than")):
            with self.subTest(fault), self.assertRaisesRegex(AssertionError, words):
                self.off_and_on(fault)

    def test_what_was_confirmed_before_chat_opened_is_there_once_after_a_stop(self):
        def kept(*faults):
            world, made = self.exchange(*faults)
            made.meet()
            made.talk("on the first day")
            made.confirmed_before_chat_opens()
            return world
        world = kept()
        self.assertEqual([one.killed for one in world.people], [2, 0])
        for fault, words in (("chat runs", "although nobody opened it"), ("tick lost", "is not told that the message arrived"),
                             ("unread lost", "does not show 2 unread"), ("forgets when killed", "never arrived"),
                             ("keeps unread", "still shows messages")):
            with self.subTest(fault), self.assertRaisesRegex(AssertionError, words):
                kept(fault)

    def test_only_the_runtime_speaks_with_the_world(self):
        for fault, words in ((None, ""), ("app", "has a socket"), ("helper", "other programs"),
                             ("address", "an address of the network"), ("nothing out", "nothing in")):
            _, made = self.exchange(*filter(None, [fault]))
            with self.subTest(fault), contextlib.ExitStack() as stack:
                both = patch("journey.Journey").start()
                stack.callback(patch.stopall)
                if fault:
                    stack.enter_context(self.assertRaisesRegex(AssertionError, words))
                two_computers.sockets(both, made, "relay")

    def test_the_runtime_of_the_apps_counts_as_the_runtime(self):
        for program, counts in (("/bin/elastos serve --addr 127.0.0.1:50123", True),
                                ("/bin/elastos serve --addr 0.0.0.0:50123", False),
                                ("/bin/elastos serve --addr 127.0.0.1:50123 --more", False),
                                ("/bin/elastos update", False), ("/bin/elastos-component-worker", False)):
            _, made = self.exchange()
            seen = {"apps": [], "out": [(program, "udp")], "shown": []}
            made.people["Sam"].reaches_out = lambda: seen
            with self.subTest(program), patch("journey.Journey") as both, contextlib.ExitStack() as stack:
                if not counts:
                    stack.enter_context(self.assertRaisesRegex(AssertionError, "other programs"))
                two_computers.sockets(both, made, "direct")

    def test_a_way_counts_only_when_nothing_arrives_without_it(self):
        def ends(world):
            return lambda: setattr(world, "meeting_on", False)
        for faults in ((), ("another way",)):
            with self.subTest(faults), contextlib.ExitStack() as stack:
                world, made = self.exchange(*faults)
                made.meeting = type("Meeting", (), {"ends": staticmethod(ends(world)),
                                                    "comes_back": staticmethod(lambda: setattr(world, "meeting_on", True))})
                if faults:
                    stack.enter_context(self.assertRaisesRegex(v3home.NotConnected, "without the meeting point too"))
                two_computers.through_the_meeting_point(made, *world.people)
            with self.subTest(("house", *faults)), contextlib.ExitStack() as stack:
                world, made = self.exchange(*faults, number="house")
                if faults:
                    stack.enter_context(self.assertRaisesRegex(v3home.NotConnected, "without mDNS too"))
                two_computers.by_mdns(made, *world.people)

    def test_two_computers_are_two_and_run_the_same_release(self):
        here = {"computer": "a", "way": "home", "tests": "t", "release": "elastos 3"}
        two_computers.apart(here, dict(here, computer="b"))
        with self.assertRaisesRegex(AssertionError, "one computer"):
            two_computers.apart(here, here)
        for change in ({"way": "gateway"}, {"way": "second"}, {"tests": "u"}, {"release": "elastos 2"}):
            with self.subTest(change), self.assertRaises(v3home.NoResult):
                two_computers.apart(here, dict(here, computer="b", **change))

    def test_the_settings_name_the_other_computers(self):
        names = (two_computers.HOUSE, two_computers.FAR, two_computers.MEETING)
        for given, wanted in (((), [two_computers.HERE]), (names[:1], list(names[:1])), (names[1:], [names[1]]),
                              (names, list(names[:2])), (names[1:2], None), (names[2:], None)):
            with self.subTest(given), patch.dict(os.environ, {name: "true" for name in given}):
                for name in set(names) - set(given):
                    os.environ.pop(name, None)
                if wanted is None:
                    self.assertRaises(v3home.NoResult, two_computers.given)
                else:
                    self.assertEqual(two_computers.given(), wanted)

    def test_addresses_are_read_as_a_person_reads_them(self):
        self.assertEqual(two_computers.written("0100007F:1F9A"), "127.0.0.1:8090")
        self.assertEqual(two_computers.written("00000000000000000000000001000000:0050"), "[::1]:80")
        for own in ("127.0.0.1:8090", "[::1]:80", "[::ffff:127.0.0.1]:80", "localhost:80"):
            self.assertTrue(two_computers.is_own(own), own)
        for other in ("0.0.0.0:80", "*:80", "[::]:80", "192.168.1.7:80"):
            self.assertFalse(two_computers.is_own(other), other)


class InboxScreen:
    """Home's screen of an Inbox with two rows. The list gets a new version just before the first row is opened, and Home
    keeps that press until the page has asked for the new rows."""

    def __init__(self, changes):
        self.changes, self.version, self.revision, self.held, self.opened = changes, 1, 1, None, "news"
        self.kept, self.asked, self.presses = True, False, 0

    def row(self, key):
        title = {"news": "New message", "ask": "Read access request"}[key]
        line = "The app did not wait." if self.changes and self.version > 1 else "look"
        return {"key": key, "cells": [[{"text": title}], [{"text": line}]]}

    def ok(self, path):
        return {"cursor": "1", "events": []}

    def until(self, sign, seconds):
        return any(sign() for _ in range(20))

    def app(self, path, body=None, token=None):
        if "/view?" in path:
            rows = {}
            if self.asked:
                rows = {"requests": {"version": self.version, "rows": [[0, self.row("news")], [1, self.row("ask")]]}}
                self.asked = False
            shown = "Read access request Pictures" if self.opened == "ask" else "New message"
            elements = [{"id": "requests", "body": {"rows": {"version": self.version, "total": 2}}},
                        {"id": "shown", "body": {"text": {"spans": [{"text": shown}]}}}]
            window = {"id": 0, "shown": True, "elements": elements, "order": ["requests", "shown"], "rows": rows}
            said = {"revision": self.revision, "windows": [window]}
        else:
            what = body[0]["did"]["what"]
            if "rows_wanted" in what:
                self.asked = self.kept = True
                self.revision += 1
                if self.held == self.row("ask"):
                    self.opened = "ask"
                self.held = None
            elif "row_opened" in what:
                self.presses += 1
                seen = self.row("ask")
                if self.presses == 1:
                    self.version, self.kept = 2, False
                    self.revision += 1
                if self.kept:
                    self.opened = "ask"
                else:
                    self.held = seen
            said = [{"ok": {}}]
        return v3home.Reply(200, json.dumps(said).encode(), {})


class InboxPage(unittest.TestCase):
    def test_a_row_opens_when_its_list_changes_at_that_moment(self):
        for changes, presses in ((False, 1), (True, 2)):
            with self.subTest(changes=changes):
                screen = InboxScreen(changes)
                page = inbox_app.Inbox.__new__(inbox_app.Inbox)
                page.home, page.after, page.order, page.elements, page.rows, page.questions = screen, 0, [], {}, {}, []
                page.leaves, page.heard, page.width, page.run, page.token = False, "", "wide", "r", "t"
                self.assertIn("Pictures", page.open("Read access request", "Pictures"))
                self.assertEqual(screen.presses, presses)


if __name__ == "__main__":
    unittest.main()
