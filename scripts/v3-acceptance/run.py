#!/usr/bin/env python3
"""Run the path tests of scripts/v3-installed-binary-acceptance.sh and write the table.

Every check below always gets exactly one row. A test file that is missing, that says nothing about a
check, that stops, or that hangs can never turn into a PASS.

The runner cannot judge whether a test asks the right question, or enough of them: a PASS says that the test
in that path file passes, and review of that file says what this proves. So the shared path files say PASS
only where they cover the whole check; elsewhere the check's owner brings the test.

A PASS also needs a trace that the installed program itself was used for that check, and the program that
was installed must be the one that was built. A result names a commit only when git itself says so, the same
before the build, before the tests and after them.

One run speaks for one system only, and for one way to start Home (V3_START, see v3home.py), and for one build
(V3_BUILD). A check is closed when it passes on Mac ARM64, Linux ARM64 and Linux x86-64 for the same commit, with the
programs a release ships and with Home started as a person starts it: scripts/v3-acceptance/combine.py puts the
results together.

A run may be divided (--part): every part tries its own paths of PARTS, on a machine of its own, with the same programs.
One machine builds them and hands them on in one file (hand_on, take). Each result names its part and its programs, and
combine.py says which parts are missing and refuses parts that were made with different programs.

This repository is public, so the table says PASS, FAIL, NOT CONNECTED or NO RESULT with a neutral reason, and beside a
PASS the limit of that test (LIMITS). What a test saw goes only to the file named by --private, which CI may not use.
"""
import argparse
import contextlib
import fcntl
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
from pathlib import Path, PurePosixPath
from urllib.parse import urlsplit
from urllib.request import url2pathname

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
SCHEMA = "elastos.v3-acceptance/v4"
STARTS = {"home": "`elastos home --browser`, as a person does", "gateway": "`elastos gateway`, the quick way"}
BUILDS = {"shipped": "what a release ships", "quick": "a quick build, not what a release ships",
          "given": "given from outside"}
STATES = ("PASS", "FAIL", "NOT CONNECTED", "NO RESULT")
NEUTRAL = {"PASS": "the acceptance test passes in the installed program",
           "FAIL": "the acceptance test does not pass; its owner has the details",
           "NOT CONNECTED": "the installed program does not offer this yet, or no full test exists",
           "NO RESULT": "the test could not find out, and names no reason outside Home; a local run with --private "
                        "tells its owner why"}
# What run_path says of a check that its test leaves out, and what the table says then.
UNASKED = "the test said nothing about this check"
UNASKED_NEUTRAL = "no test of this commit says anything about this check yet"
# The only reasons for NO RESULT that lie outside Home, by the word a test gives (v3home.Outside). combine.py may set such a
# run aside when another one passes; any other NO RESULT keeps the check open, as a failure does.
OUTSIDE = {"port": "another program had Home's port before the start", "service": "a public service could not be reached",
           "tool": "a test tool is missing on that machine",
           "kvm": "that machine has no KVM, and Browser's engine needs it",
           "engine": "that machine has no Browser Engine for tests, whose image is made in the lab",
           "builder": "that machine does not have or cannot run the pinned builder, an image for Linux on Intel"}
TIME_LIMIT = int(os.environ.get("V3_PATH_SECONDS", 3600))
TURN_LIMIT = int(os.environ.get("V3_TURN_SECONDS", 2 * TIME_LIMIT))
# The 12 paths of the wiring map, four more for CC-3, SEC-CON-1, KIT-1 and CC-2's pages, and the checks each one proves.
PATHS = {
    1: ("First start and Home startup", ["CORE-2", "SEC-CON-2"]),
    2: ("App install and admission", ["CORE-1", "BUS-1", "NS-1", "KIT-2"]),
    3: ("App launch in the key-free worker", ["CORE-3"]),
    4: ("App revocation and live stop", ["CC-4"]),
    5: ("Paid content", ["PAID-1"]),
    6: ("Agents", ["ID-1"]),
    7: ("Secure storage area", ["SEC-ENC"]),
    8: ("Lock, unlock and setup keys", ["SEC-NSU"]),
    9: ("Messages and web access", ["BUS-2", "WEB-1", "CARRIER-1"]),
    10: ("Signed updates and rollback", ["UPG-1", "E2E-5"]),
    11: ("Developer tools", ["CC-1", "CC-2"]),
    12: ("Security audit records", ["SEC-AUD"]),
    13: ("Install an app from another Home", ["CC-3"]),
    14: ("The local AI engine in its own box", ["SEC-CON-1"]),
    15: ("The app kit: files and images", ["KIT-1"]),
    16: ("Documents", ["APP-1"]),
    17: ("Contacts, messages and requests", ["APP-2"]),
    18: ("The everyday apps are sealed apps", ["APP-3"]),
    19: ("Wallet and its connections, Browser, games, Home views", ["APP-4"]),
    20: ("Chat as an app that runs apart", ["APP-2-CHAT"]),
    21: ("A person's first day", ["E2E-1"]),
    22: ("A paid app from another person", ["E2E-2"]),
    23: ("Writing to a friend", ["E2E-3"]),
    24: ("An agent works for its owner", ["E2E-4"]),
    25: ("Marketplace as a sealed app", ["MARKET-1"]),
    26: ("Archive", ["ARCHIVE-1"]),
    27: ("The Inbox as an app", ["APP-2/INBOX"]),
    28: ("Assistant as a sealed app", ["ASSISTANT-1"]),
    29: ("Library as a sealed app", ["LIBRARY-1"]),
    30: ("System, and Home's own page for the careful steps", ["SYSTEM-1"]),
    31: ("The games and their viewer as a sealed app", ["GAMES-1"]),
    32: ("Browser as a sealed app", ["BROWSER-1", "BROWSER-2"]),
    33: ("Wallet on the larger screen", ["WALLET-1"]),
    34: ("The developer pages", ["CC-2-SITE"]),
}
# The parts of a divided run, each path in exactly one. By the closing runs of 25 December on Linux ARM64 and a Mac, with the
# slower one for each path, parts 1 and 2 take about 35 minutes and part 3 about 50: path 10 walks its 23 minutes almost twice. A new
# path goes into the shortest. No closing run has timed the sealed apps (20, 25 to 33) and the developers' pages (34) yet.
PARTS = {
    1: (2, 4, 6, 8, 15, 16, 17, 18, 19, 20, 25, 26, 27, 28),
    2: (1, 5, 7, 9, 12, 13, 14, 21, 22, 23, 24, 29, 30, 34),
    3: (3, 10, 11, 31, 32, 33),
}
# Whole journeys of a person, in steps: what each step is called, and what the table says when the installed program does
# not offer it yet. A step has a word of its own, so that one thing that is missing hides neither what works nor what
# breaks. The row is never better than its worst step, and a step that the test does not speak about is NO RESULT.
DOWNLOAD = "the gateway download installs and opens this Home"
JOURNEYS = {
    "E2E-1": {
        DOWNLOAD: "",
        "Home greets a new person in plain words": "",
        "a name, a passkey and a passphrase make the account": "",
        "Home opens the installed desktop and runs its sealed view in its worker": "",
        "the key that set Home up is gone from the disk": "",
        "the Recovery Kit is saved with a password": "",
        "a wallet is made without leaving Home": "",
        "every app on the desktop opens from its icon": "",
        "People hides the Profile ID and copies it on request": "",
        "Documents, Library, People, Chat, Assistant, Wallet and Marketplace open": "",
        "a book of her own opens from Library in Media Viewer": "",
        "signing in with the person's own wallet": "",
        "Home's own screen and apps run in the worker without keys": "",
    },
    "E2E-2": {
        "one press turns paid apps on, without a command and without a new start": "",
        "the publisher makes the pass and sets its price in Home": "",
        "another person's paid app is in Marketplace, with what it asks": "",
        "its price, its currency and what one gets stand there": "",
        "without the pass it is not installed, and Home says why": "",
        "without the money, and after a no in Wallet, nothing is paid": "",
        "Buy hands Wallet one request, with the amount, the receiver and the chain": "",
        "a page closed in between and a second press pay nothing more": "",
        "with the pass it is installed and opens, and the app itself checks the pass": "",
        "a copy on a friend's Home does not open": "",
        "a new Home knows the chain of the passes after one press": "",
    },
    "E2E-3": {
        "both people find their own ID and copy it": "",
        "the ID is also a picture that a friend can scan": "",
        "a request goes out by that ID": "",
        "the friend says yes in Inbox": "",
        "a message arrives, and its writer sees when": "",
        "a photo stands in both chats, and its ticks say that it arrived": "",
        "the answer comes back": "",
        "People, Inbox and Chat run in the worker without keys": "",
        "what was written to a Home that was off arrives once, and both conversations are still there": "",
        "what a Home confirmed before its Chat was opened is there once after that Home stops or is killed": "",
        "after a new start no app keeps a permission that was given for one use": "",
        "each person starts Home on a separate computer": "",
        "the two Homes use a relay between separate sites for the Chat exchange": "",
        "mDNS supplies the direct LAN route for the Chat exchange": "",
        "only Runtime handles raw sockets and IP addresses during the relay Chat exchange": "",
        "only Runtime handles raw sockets and IP addresses during the direct Chat exchange": "",
    },
    "E2E-4": {
        "every Home has an app for agents, and no agent before its owner makes one": "",
        "the owner turns agents on and makes one": "",
        "the owner gives an agent of the release a task": "",
        "one card shows each step: the task, the model and one draft": "",
        "one yes does the whole plan with an answer of the owner's model": "",
        "the owner allows one step after another and stops in the middle": "",
        "the plan reads two reports of the owner": "",
        "a card says what the agent wants to do": "",
        "after the owner's yes only that draft is written, and the owner can read it": "",
        "an agent that reaches for more gets nothing": "",
        "Home goes on when the agent's process is killed": "",
        "Stop ends the agent and its rights": "",
    },
    "E2E-5": {
        "System offers the update in plain words and says what is new": "",
        "one yes with the passkey brings it, and Home says that it is done": "",
        "a photo in Library is still there and opens": "",
        "the talk with Assistant, the contact and the linked wallet are on their screens": "",
    },
}
# Checks that need two Homes at the same time. The person's start has one port on a machine, so the second Home uses
# `elastos gateway`. What is lost: whether the second person's Home also works when a person started it.
TWO_HOMES = {"CC-4": "the publisher's Home", "ID-1": "the other computer of the same person and the Home of their contact",
             "BUS-2": "the other person's Home", "CC-3": "the publisher's Home", "PAID-1": "the publisher's Home",
             "CARRIER-1": "the other person's Home", "APP-2": "the other person's Home", "APP-3": "the contact's Home",
             "E2E-1": "the publisher's Home", "E2E-2": "the publisher's Home and the friend's",
             "E2E-3": "in the exchanges on one computer the friend's Home",  # on two, each person's start is a step of its own
             "UPG-1": "the contact's Home", "E2E-5": "the contact's Home", "APP-2-CHAT": "the other person's Home",
             "MARKET-1": "the publisher's Home", "CC-2-SITE": "the friend's Home"}
# Checks that are proven in two halves of one run: the name of the second half, and which half proves what. The first half
# has the check's own name, and only its Homes say how Home was started. The row never says more than its worse half, so
# a second half that is missing, fails or finds nothing out keeps the check open.
HALVES = {"UPG-1": ("UPG-1/RC4", "UPG-1 itself starts from the published 2.0.2; UPG-1/RC4 starts from 2.1.0-rc.4, compiled from "
                    "its own source, and takes the same steps, but only the old release's updater meets a broken release"),
          "WEB-1": ("WEB-1/B", "WEB-1 itself, with the real public addresses, proves that the owner's yes opens them and "
                    "that taking it back closes them; WEB-1/B, with the test's own servers, proves that nobody was asked "
                    "before the yes and after it was taken back"),
          "APP-2": ("APP-2/PEOPLE", "APP-2 itself goes through the screens of People, Inbox and Chat, as a release packs them; "
                    "APP-2/PEOPLE proves more of People"),
          "SEC-NSU": ("SEC-NSU/ADMIN", "SEC-NSU itself proves the keys: the one that set Home up is gone, and the others are "
                      "locked; SEC-NSU/ADMIN proves that an admin cannot read, open, sign, pay or restore for another "
                      "person of the same Home"),
          "CARRIER-1": ("CARRIER-1/PASS", "CARRIER-1 itself proves the choice of a signed module between two Homes; "
                        "CARRIER-1/PASS proves that a module with a pass runs only while its owner's wallet holds it, on a "
                        "chain inside the test"),
          "APP-1": ("APP-1/B", "APP-1 itself proves Documents and Archive; APP-1/B is the program that an owner makes an "
                    "agent from"),
          "APP-2-CHAT": ("APP-2-CHAT/B", "APP-2-CHAT itself proves the room of one Home, with a guest who comes by the "
                         "link; APP-2-CHAT/B proves messages between two Homes, also when one of them was off")}
# What five checks promise in 3.0. Each sentence is as long as its test and no longer. The same words stand in the files of
# these tests, in docs/V3_TRUTH_IN_LABELING.md, which says what comes later, and in docs/V3_WIRING_STATUS.md.
PROMISES = {
    "CORE-2": "Neither the part of Home that talks to the browser nor the one that serves its pages holds a key",
    "BUS-1": "An app names each interface that it uses, with its version. Eight interfaces have a version of their own: "
             "core, screen, parts, messages, files, connections, commands and the pass of a paid app",
    "BUS-2": "An app reaches the apps of a person's contacts and nobody else: it sends messages, and it asks one of their "
             "apps a question and gets the answer. It names the person, never a computer",
    "CC-1": "A script takes a developer's steps from a new app to its preview in less than 10 minutes. The app library comes "
            "with each project and is not published yet",
    "CC-3": "An app that one Home publishes is found, installed and updated on another Home, and so is a service: a helper "
            "program of another person, in a box of its own after a yes",
}
# What a PASS does not say, for a check whose test leaves something out or uses a stand-in. The table prints it beside the
# PASS, so that nobody reads more into the word than the test asked. A test's own words stay private; these are fixed.
LIMITS = {
    "CORE-1": "kubo and Browser's own programs are stand-ins, and a Linux machine without KVM does not ask Browser's engine",
    "CORE-3": "on a Mac the test does not try a connection or a signal from inside an app's box",
    "NS-1": "not every local service gives the test an answer to compare",
    "CC-4": "that Home learns of a withdrawal and of a new version by itself is seen at "
            "its start, not every hour",
    "PAID-1": "the chain that says who has the item is one inside the test, and nobody buys anything",
    "ID-1": "the other computer of the same person is a second Home on the same machine",
    "SEC-ENC": "Home crashes in the test and not the whole computer, and a Mac does not tell whether a crash file would hold "
               "the key",
    "SEC-NSU": "a passphrase protects the keys, the key store of the system is not used in this version, and the test does "
               "not find a compressed or encrypted copy of a key",
    "CORE-2": PROMISES["CORE-2"],
    "BUS-1": f"{PROMISES['BUS-1']}. The ones for messages and connections are tried under BUS-2, and the one for the "
             "pass of a paid app under E2E-2. The launcher is tried with the starter and with Screen kit",
    "BUS-2": f"{PROMISES['BUS-2']}. Both Homes are on one machine",
    "CC-1": f"{PROMISES['CC-1']}. The machine has Rust and the system build tools (cc on Linux). The independent trial is still open",
    "CC-2": "path 11 builds the starter app. The combined result also requires the developer pages in path 34",
    "SEC-AUD": "this is the record that Home keeps about itself; the source has no signed review and no audit from outside",
    "CC-3": f"{PROMISES['CC-3']}. All Homes are on one machine",
    "SEC-CON-1": "the model is a small one for tests",
    "E2E-1": "the release was put together and signed for this test, so only a published one shows the company's address and key, "
             "its Community and the download of an AI model",
}
# The limit of all of them: v3home.py makes the Homes itself.
NO_PACKAGE = ("Every Home is put together from the built programs and signed with a key of the test. So no result but E2E-1 "
              "speaks of the package that a person downloads: its installer, the real kubo and the model catalogue.")
WORST = ("FAIL", "NO RESULT", "NOT CONNECTED", "PASS")
# Checks of the developer's commands alone, which no running Home answers. Every other check needs a Home.
NO_HOME = {"CC-2"}
# The paths in which a real browser clicks through Home or the public developer pages.
BROWSER = (2, 8, 9, 11, 13, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 28, 30, 32, 33, 34)
# The paths that ask git about the source: for the files of Browser's image, and for its commit.
ASKS_GIT = (21, 32, 34)
# Not a path: scripts/perf-gate.py measures it on three systems, and combine.py --perf reads what it wrote.
MEASURED = {"PERF-1": "Speed and size, by its own gate"}
# Keep the existing demo ID until the acceptance records and their readers change together.
WITHOUT_ROW = "v3 checks without a row: DEMO-RONG (a demo with a person)."


def node_program():
    """The node that drives a browser: the one on PATH, or the first of its usual places. A shell that nobody logged in
    to often has none of these on its PATH."""
    found = shutil.which("node") or shutil.which("node", path=os.pathsep.join(
        (f"{Path.home()}/.local/bin", "/opt/homebrew/bin", "/usr/local/bin")))
    return found and os.path.abspath(found)


def browser_module(tree):
    """The library that drives a browser: the one that ELASTOS_PLAYWRIGHT_MODULE names, or the first of its usual places.
    A named one that is not there is never replaced by another. The scripts load it with require(), so it is index.js."""
    named = os.environ.get("ELASTOS_PLAYWRIGHT_MODULE")
    if named:
        place = os.path.abspath(url2pathname(urlsplit(named).path) if named.startswith("file:") else named)
        return place if os.path.exists(place) else None
    # As in scripts/test-behaviour.sh, which installs the second one.
    inputs = os.environ.get("BEHAVIOUR_INPUTS") or os.path.join(
        os.environ.get("RUNNER_TEMP") or Path.home() / ".cache/elastos-runtime", "behaviour")
    return next((os.path.abspath(place) for place in (
        Path.home() / ".local/pw/node_modules/playwright-core/index.js",
        Path(inputs) / "browser/node_modules/playwright/index.js",
        tree / "elastos/tools/browser-playwright-engine/node_modules/playwright/index.js") if place.is_file()), None)


def in_git(tree, name):
    """Whether git has a record of this file of the tree, and there is a git to ask."""
    try:
        return subprocess.run(["git", "-C", str(tree), "ls-files", "--error-unmatch", name], capture_output=True).returncode == 0
    except OSError:
        return False


def ready(tree, chosen):
    """Asked before the long build: whether this machine has what the browser steps need. Nobody should learn that an
    hour later. A run that is to close a check stops here; in CI, and in a quick run, those checks say it at the end."""
    # A measurement tries no path, so nobody asks git in it.
    asks = [number for number in chosen or sorted(PATHS) if number in ASKS_GIT and not os.environ.get("V3_MEASURES")]
    unknown = asks and not in_git(tree, "components.json")
    if unknown:
        print(f"this copy of the source has no record in git, so these paths would give no result: {', '.join(map(str, asks))}",
              file=sys.stderr)
    paths = [number for number in chosen or sorted(PATHS) if number in BROWSER]
    lacking = [what for what, there in (("node", node_program()), ("a browser library (ELASTOS_PLAYWRIGHT_MODULE)", browser_module(tree)))
               if not there]
    if paths and lacking:
        print(f"this machine lacks {' and '.join(lacking)}, so these paths would give no result: "
              f"{', '.join(map(str, paths))}", file=sys.stderr)
    elif not unknown:
        return 0
    return 2 if os.environ.get("V3_START") == "home" and not os.environ.get("CI") else 0


def test_files(number, folder, tree):
    """The branch's own test for this path when it has one, else the shared one: ([files], whose)."""
    for place, whose in ((tree / "scripts/v3-acceptance", "branch"), (folder, "shared")):
        files = [file for file in sorted(place.glob(f"path-{number:02d}-*")) if file.suffix == ".py"]
        if files:
            return files, whose
    return [], "none"


# The start of every test process. It notes each file under a scripts folder that the test opens, imports or starts, so
# that the result can name the files that really asked the questions, and not only the path file.
START = """
import importlib.util, os, runpy, sys
here, own, test, notes, *roots = sys.argv[1:]
noted = set()
def note(event, details):
    names = [details[0]] if event == "open" else details[1] if event == "subprocess.Popen" else ()
    for name in (names,) if isinstance(names, (str, bytes)) else names or ():
        if not isinstance(name, (str, os.PathLike)):
            continue
        try:
            path = os.path.realpath(os.fspath(name))
        except OSError:
            continue  # the program of a process that nobody may look at: no file of ours, and no reason to stop the test
        if isinstance(path, str) and path not in noted and any(path.startswith(root + os.sep) for root in roots):
            noted.add(path)
            if path.endswith(".pyc"):
                path = importlib.util.source_from_cache(path)
            if os.path.isfile(path):
                with open(notes, "a") as file:
                    file.write(path + chr(10))
sys.addaudithook(note)
sys.path[:1] = [here]
import v3home
sys.path[:1] = [own]
sys.argv = [test]
runpy.run_path(test, run_name="__main__")
"""


def helpers(work, tree):
    """{name in the repository: SHA-256} of every file under scripts/ that the test used, without the runner and the path
    file, which a result names anyway. v3home.py is in every list, so an empty one says that nothing was noted. A page or
    a program that such a file loads itself lies beside it, in the same checkout."""
    notes, found = work / "used-files", {}
    for line in sorted(set(notes.read_text().splitlines())) if notes.is_file() else ():
        path = Path(line)
        root = next((root for root in (tree, ROOT) if str(path).startswith(f"{root.resolve() / 'scripts'}{os.sep}")), None)
        if root:
            found[str(path.relative_to(root.resolve()))] = digest(path)
    return {name: sha256 for name, sha256 in found.items()
            if not re.fullmatch(r"scripts/v3-acceptance/(run|path-\d\d-.*)\.py", name)}


def harness():
    """Which version of the shared part of these tests this is. combine.py accepts no other version's results."""
    parts = (HERE / "run.py", HERE / "v3home.py", HERE.parent / "v3-installed-binary-acceptance.sh")
    return hashlib.sha256("".join(digest(part) for part in parts).encode()).hexdigest()


TESTED_FIELDS = {"bundle_cid": r"bafybei[a-h][a-z2-7]{50}[aeimquy4]", "component_sha256": r"[0-9a-f]{64}"}


def valid_tested_build(build):
    """Only the two public fingerprints of the guide's tested project belong in the table."""
    return isinstance(build, dict) and build.keys() == TESTED_FIELDS.keys() and all(
        isinstance(build[key], str) and re.fullmatch(pattern, build[key]) for key, pattern in TESTED_FIELDS.items())


def start_of(work, check):
    """How the Homes that this check used were started, those of the whole path included: "home" only when every one
    was started as a person does. v3home writes a line for each start, and for each check that uses a Home."""
    told = work / "starts"
    rows = [line.split("\t") for line in told.read_text().splitlines()] if told.is_file() else []
    starts = [row for row in rows if row[0] in ("-", check)]
    ways = {row[1] for row in starts}
    if not ways:
        return "none"  # no Home was used
    if check == "E2E-1" and "second" in ways:
        if any(row[1] == "second" and row[2:3] != ["publisher"] for row in starts) or not any(
                row[1:3] == ["home", "home-desk"] for row in starts):
            return "gateway"
    return "home" if ways == {"home"} else "home+second" if ways == {"home", "second"} else "gateway"


def outside(state, reason):
    """The kinds in OUTSIDE of a NO RESULT that the test itself gave for such a reason, else none."""
    kind = re.match(r"\[(\w+)\] ", reason) if state == "NO RESULT" else None
    return [kind[1]] if kind and kind[1] in OUTSIDE else []


def all_outside(check, found):
    """The kinds when every part of this check that gave no result has a reason outside Home and the others passed, else
    none: a half that is not connected, or fails, is something that the run did find out."""
    parts = [found[name] for name in (check, *HALVES.get(check, ())[:1])]
    if any(state not in ("PASS", "NO RESULT") for state, _ in parts):
        return []
    kinds = [outside(*part) for part in parts if part[0] == "NO RESULT"]
    return sorted({kind for part in kinds for kind in part}) if kinds and all(kinds) else []


def both_halves(check, found, work):
    """A check with its second half: (state, reason, {half: its state and how its Homes were started} or None)."""
    if check not in HALVES:
        return (*found[check], None)
    names = (check, HALVES[check][0])
    halves = {name: {"state": found[name][0], "start": start_of(work, name)} for name in names}
    return (min((found[name][0] for name in names), key=WORST.index),
            "; ".join(f"{name} {found[name][0]}: {found[name][1]}" for name in names), halves)


def with_steps(check, state, reason, work, expected):
    """A journey with its steps: (state, reason, {step: state} or None). Two words about one step are no word, and a step
    passes only in the installed program, as a check does."""
    if check not in JOURNEYS:
        return state, reason, None
    told, said = work / "steps", {}
    for line in told.read_text().splitlines() if told.is_file() else ():
        about, step, word, why = (line.split("\t", 3) + [""] * 3)[:4]
        if about == check and step in JOURNEYS[check] and word in STATES:
            said[step] = ("NO RESULT", "the test spoke twice about this step") if step in said else (word, why)
    unproven = program_was_used(check, work, expected, download_step=said.get(DOWNLOAD, (None,))[0])
    if unproven:
        said = {step: ("NO RESULT", unproven) if word == "PASS" else (word, why) for step, (word, why) in said.items()}
    steps = {step: said.get(step, ("NO RESULT", "the test did not get to this step")) for step in JOURNEYS[check]}
    worst = min((word for word, _ in steps.values()), key=WORST.index)
    return (min(state, worst, key=WORST.index),
            "; ".join([reason, *(f"\n           {word:<14} {step}: {why}" for step, (word, why) in steps.items())]),
            {step: word for step, (word, _) in steps.items()})


def neutral(state, reason, check, halves, steps=None, kinds=()):
    """What the public table says: for a PASS also its limit, for a check in two halves what each one proves and how it ended,
    and for NO RESULT the reasons outside Home (`kinds`) when it has only such ones."""
    words = UNASKED_NEUTRAL if reason == UNASKED else NEUTRAL.get(state, reason)
    outside_home = "; ".join(OUTSIDE[kind] for kind in kinds)
    if kinds:
        words = f"the test could not find out: {outside_home}"
    if check == "CC-2-SITE":
        if state == "NOT CONNECTED" and reason.startswith("[release] "):
            words = "A release needs to publish the developer pages and link to them from the home page for the browser check."
        if kinds == ["builder"]:
            words = "Use Docker or Podman to fetch and test the pinned Linux x86-64 image first. See docs/developers/commands.md."
    if steps:
        words = f"{sum(word == 'PASS' for word in steps.values())} of its {len(steps)} steps work, see below the table" + (
            f"; not all could be tried: {outside_home}" if kinds else "")
    if state == "PASS" and check in LIMITS:
        words += f"; limit: {LIMITS[check]}"
    if halves:
        ended = ", ".join(f"{name}: {half['state']}" for name, half in halves.items())
        words += f"; {HALVES[check][1]} ({ended})"
    return words


def journey_lines(told):
    """The steps of each journey, one to a line, with the reason for a step that the program does not offer yet."""
    return [line for check, steps in told.items() for line in (f"{check}, step by step:", *(
        f"  {word:<14} {step}{': ' if word == 'NOT CONNECTED' and JOURNEYS[check][step] else ''}"
        f"{JOURNEYS[check][step] if word == 'NOT CONNECTED' else ''}" for step, word in steps.items()))]


def alone(folder, start):
    """The person's start has one port, so one path at a time does it on a machine. This waits for its turn: (the lock,
    why there is none). The wait does not count against the path's time, but it has a limit of its own, longer than
    one path may take. The lock ends with the file, also when this program is killed."""
    if start != "home":
        return None, None
    turn, deadline, told = (folder / "port-8090.lock").open("a"), time.monotonic() + TURN_LIMIT, False
    while True:
        try:
            fcntl.flock(turn, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return turn, None
        except BlockingIOError:
            if time.monotonic() > deadline:
                turn.close()
                return None, f"another run kept Home's port 8090 for more than {TURN_LIMIT} seconds"
        if not told:
            print("waiting: another run on this machine has a Home on port 8090", file=sys.stderr, flush=True)
            told = True
        time.sleep(1)


def processes(work):
    """The processes that belong to this test: its folder is in their command line, or they run in a session
    that the test started. Linux starts a helper from an open file, so its command line may name nothing."""
    marks = {str(work) + "/", str(work.resolve()) + "/"}
    started = work / "sessions"
    sessions = {int(line) for line in started.read_text().split()} if started.is_file() else set()
    found = []
    # The list has everybody's programs, also one whose words are no text.
    for row in subprocess.run(["ps", "-axwwo", "pid=,uid=,command="], capture_output=True,
                              text=True, errors="replace").stdout.strip().split("\n"):
        pid, user, command = row.split(None, 2)
        if int(user) != os.getuid() or int(pid) == os.getpid():
            continue
        try:
            if any(mark in command for mark in marks) or os.getsid(int(pid)) in sessions:
                found.append(int(pid))
        except OSError:
            pass  # it has ended
    return found


def sweep(work):
    """Stop what a test left running, such as a Home in its own session. True when nothing is left."""
    for action, seconds in ((signal.SIGTERM, 15), (signal.SIGKILL, 5)):
        for pid in processes(work):
            try:
                os.kill(pid, action)
            except (ProcessLookupError, PermissionError):
                pass
        deadline = time.monotonic() + seconds
        while processes(work) and time.monotonic() < deadline:
            time.sleep(0.2)
    return not processes(work)


@contextlib.contextmanager
def ended_with_us(work):
    """Whoever kills this runner, also by force, does not leave its test and the test's Homes running: a program of its own
    session waits for the end of this one, and then stops them."""
    waits = "import sys; sys.path.insert(0, sys.argv[1]); import run; run.end_what_is_left()"
    with subprocess.Popen([sys.executable, "-I", "-B", "-c", waits, str(HERE)], stdin=subprocess.PIPE, text=True,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True) as after:
        # Not in its command line: there the folder is the mark of what has to end.
        after.stdin.write(f"{work}\n")
        after.stdin.flush()
        yield  # an error or a Ctrl-C in here says nothing, so then it stops them too
        with contextlib.suppress(BrokenPipeError):  # somebody ended it, and there is nothing left to do for it
            after.stdin.write("swept")
            after.stdin.close()


def end_what_is_left():
    """The other side of `ended_with_us`. The pipe closes when the runner is gone."""
    work = Path(sys.stdin.readline().rstrip("\n"))
    if sys.stdin.read() != "swept" and work.name:
        sweep(work)


def release_program():
    """{the digest of `elastos` in the prepared release that V3_RELEASE_INPUT names}, when that release was made from the
    very commit under test. The program itself must match the platform receipt."""
    folder, commit = os.environ.get("V3_RELEASE_INPUT"), os.environ.get("V3_COMMIT")
    if not folder or not commit:
        return set()
    try:
        receipt = json.loads((Path(folder) / "platform-input.json").read_text())
        platform = receipt["platform"]
        if receipt["source"]["commit"] != commit or platform not in ("aarch64-linux", "x86_64-linux", "aarch64-darwin"):
            return set()
        name = f"artifacts/elastos-{platform}"
        actual = digest(Path(folder) / name)
        return {actual} if actual and actual == receipt["files"][name]["sha256"] else set()
    except (OSError, ValueError, KeyError, TypeError):
        return set()


def program_was_used(check, work, expected, *, download_step=None):
    """Why this PASS does not count, or None. The trace comes from v3home, which runs the installed program."""
    trace = work / "program-used"
    lines = [line.split("\t") for line in trace.read_text().splitlines()] if trace.is_file() else []
    used = [line for line in lines if line[0] == check]
    if not used:
        return "the installed program was not used for this check"
    if any(len(line) != 3 for line in used):
        return "the installed program record is incomplete"
    if check == "E2E-1":
        downloaded = [line for line in used if line[2].startswith("downloaded ")]
        used = [line for line in used if not line[2].startswith("downloaded ")]
        # Only the other steps of a direct install can pass without a download.
        if downloaded or os.environ.get("V3_RELEASE_INPUT") or download_step != "NOT CONNECTED":
            if not any(line[2] == "downloaded start" for line in downloaded) or \
                    {line[1] for line in downloaded} != release_program():
                return "the downloaded Home did not start with the prepared release"
            if not any(line[2] == "start" for line in used):
                return "the built program did not start a separate Home"
    programs = {line[1] for line in used}
    if programs != {expected} and check.split("/")[0] not in PATHS[10][1]:  # an update starts from another release
        return "a program other than the one that was built was used for this check"
    if expected not in programs:
        return "the built program was not used for this check"
    return None


def run_path(number, files, work, expected=None, tree=None):
    """{check: (state, reason)} for one path. The second half of a check has a result of its own here."""
    checks = PATHS[number][1] + [HALVES[check][0] for check in PATHS[number][1] if check in HALVES]
    rows = {}
    if len(files) != 1:
        why = "no acceptance test is plugged in for this path" if not files else "more than one test file for this path"
        return {check: ("NOT CONNECTED" if not files else "NO RESULT", why) for check in checks}
    # Always with the v3home.py beside this runner, also when a branch has an older copy beside its own test.
    command = [sys.executable, "-c", START, str(HERE), str(files[0].parent), str(files[0]), str(work / "used-files"),
               *dict.fromkeys(str((root / "scripts").resolve()) for root in (tree or ROOT, ROOT))]
    # PYTHONOPTIMIZE would remove every assertion and leave the PASS, so no Python setting is passed on.
    # Nor is this computer's screen: the browser of a test has no window, but its graphics driver still asks the screen
    # server that is named here, and a server that never answers leaves the page without a single drawn frame.
    env = {name: value for name, value in os.environ.items()
           if not name.startswith(("PYTHON", "GIT_")) and name not in ("DISPLAY", "WAYLAND_DISPLAY")}
    env.update(V3_WORK=str(work), PYTHONDONTWRITEBYTECODE="1", PYTHONPATH=str(HERE))
    # Both streams go to files: a program the test left running would keep a pipe open for ever.
    with ended_with_us(work), (work / "test.log").open("w") as log, (work / "results").open("w") as results:
        process = subprocess.Popen(command, stdout=results, stderr=log, env=env, cwd=work, start_new_session=True)
        try:
            ended = process.wait(TIME_LIMIT)
        except subprocess.TimeoutExpired:
            ended = "timeout"
            process.terminate()
            try:
                process.wait(60)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        clean = sweep(work)
    output = (work / "results").read_text(errors="replace")
    errors = [line.strip() for line in (work / "test.log").read_text(errors="replace").splitlines() if line.strip()]
    for line in output.splitlines():
        parts = line.split("\t", 3)
        if parts[0] != "RESULT":
            continue
        if len(parts) != 4 or parts[1] not in checks or parts[2] not in STATES or not parts[3].strip():
            return {check: ("NO RESULT", f"the test printed a result line that cannot be read: {line[:80]}") for check in checks}
        if parts[1] in rows:
            rows[parts[1]] = ("NO RESULT", "the test gave two results for this check")
        else:
            rows[parts[1]] = (parts[2], parts[3].strip())
    problem = None
    if ended == "timeout":
        problem = f"the test did not end within {TIME_LIMIT} seconds"
    elif ended != 0:
        problem = f"the test ended with code {ended}: {errors[-1][:160] if errors else 'no message'}"
    if not clean:
        problem = problem or "the test left a program running that could not be stopped"
    for check in checks:
        if rows.get(check, ("",))[0] == "PASS" and not problem:
            unproven = program_was_used(check, work, expected)
            if unproven:
                rows[check] = ("NO RESULT", unproven)
        if problem and (rows.get(check, ("PASS",))[0] in ("PASS", "NOT CONNECTED") or outside(*rows[check])):
            rows[check] = ("NO RESULT", problem)  # a hang or a left-over program is no reason outside Home
        rows.setdefault(check, ("NO RESULT", problem or UNASKED))
    return rows


def clear(work, base):
    """Delete a folder this run made. Refuse anything that is not directly inside our own base."""
    real, root = work.resolve(strict=True), base.resolve(strict=True)
    if work.is_symlink() or real.parent != root or root.name != "elastos-v3-acceptance" or not real.name.startswith("p"):
        raise SystemExit(f"refused to delete {real}: it is not a test folder directly inside {root}")
    for folder, _, _ in os.walk(real):  # Home installs its AI engine in folders that nobody may write in
        with contextlib.suppress(OSError):  # it is gone, or another user's: what cannot be deleted stays, as below
            os.chmod(folder, 0o700)
    shutil.rmtree(real, ignore_errors=True)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None


def programs_of(folder):
    """{name: SHA-256} of the programs in this folder."""
    files = sorted(folder.iterdir()) if folder.is_dir() else ()
    return {file.name: digest(file) for file in files if file.is_file() and os.access(file, os.X_OK)}


def one_digest(programs):
    """One SHA-256 for a whole set of programs: equal only when every name and every program is."""
    return hashlib.sha256("".join(f"{name} {sha256}\n" for name, sha256 in sorted(programs.items())).encode()).hexdigest()


def changed(folder, said):
    """What is really changed of `said`, the answer of `git status --porcelain -z` in this folder. update-hop-compare.py asks too.

    A local run brings git's record of the commit without the contents of the files. Git compares a link with its
    content and so calls every link changed there; the record still names the hash that its target must have."""
    def same_link(change):
        path = folder / change[3:]
        if not change.startswith(" M ") or not path.is_symlink():
            return False
        target = os.fsencode(os.readlink(path))
        listed = subprocess.run(["git", "-C", str(folder), "ls-files", "-s", "-z", "--", str(path)], capture_output=True, text=True)
        return listed.stdout.split()[:2] == ["120000", hashlib.sha1(b"blob %d\0" % len(target) + target).hexdigest()]
    return [change for change in said.split("\0") if change and not same_link(change)]


def source(tree):
    """The commit these programs were built from, or a plain statement that nobody knows."""
    if os.environ.get("V3_BUILT") != "1":
        return "unknown (programs given with --bin)"

    def state(folder, *paths):
        """The commit checked out in this folder, with -dirty after local changes. None when git cannot tell."""
        def git(*args):
            done = subprocess.run(["git", "-C", str(folder), *args], capture_output=True, text=True)
            return done.stdout.rstrip("\n") if done.returncode == 0 else None
        top, head = git("rev-parse", "--show-toplevel"), git("rev-parse", "--verify", "HEAD")
        changes = git("status", "--porcelain", "-z", "--untracked-files=normal", "--", *paths)
        if not top or Path(top).resolve() != folder.resolve() or not head or changes is None:
            return None
        return head + ("-dirty" if changed(folder, changes) else "")

    commit = state(tree)
    if not commit:
        return "unknown (not a git checkout)"
    # The shared tests may come from another checkout. Tests that nobody committed close nothing either.
    if not commit.endswith("-dirty") and (state(ROOT, "scripts") or "").endswith("-dirty"):
        commit += "-dirty"
    return commit


def collect(folder):
    """Put the programs that Cargo says it just built into this folder, under their own names, and nothing else.
    Cargo's words come on standard input, so a file that an older build left somewhere is never taken for a new one."""
    folder.mkdir(parents=True, exist_ok=True)
    for line in sys.stdin:
        built = json.loads(line) if line.startswith("{") else {}
        if built.get("reason") == "compiler-artifact" and built.get("executable"):
            place = folder / built["target"]["name"]
            place.unlink(missing_ok=True)
            os.link(built["executable"], place)


HANDED = "elastos.v3-programs/v1"
SYSTEM = f"{os.uname().sysname}-{os.uname().machine}"


def hand_on(file):
    """Put the programs that this machine just built, and the earlier and later releases of path 10, into one file for the machines
    that try the paths, with a list that says which commit, build and system they are from. Prints the file's SHA-256."""
    commit, places = source(Path(os.environ["V3_TREE"])), {"programs": Path(os.environ["V3_BIN"])}
    if not re.fullmatch(r"[0-9a-f]{40}", commit) or commit != os.environ.get("V3_COMMIT"):
        raise SystemExit(f"refused: nobody can tell which commit these programs are ({os.environ.get('V3_COMMIT')} before "
                         f"the build, {commit} after it)")
    for kind in ("later", "earlier"):
        if os.environ.get(f"V3_{kind.upper()}"):
            places[kind] = Path(os.environ[f"V3_{kind.upper()}"])
    made = {kind: programs_of(folder) for kind, folder in places.items()}
    if not any(made.values()):
        raise SystemExit("refused: nothing was built, so there is nothing to hand on")
    told = json.dumps(dict(made, schema=HANDED, commit=commit, build=os.environ["V3_BUILD"], platform=SYSTEM), indent=2)
    file.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as folder, tarfile.open(file, "w") as archive:
        (Path(folder) / "programs.json").write_text(told + "\n")
        archive.add(Path(folder) / "programs.json", "programs.json")
        for kind, names in made.items():
            for name in names:
                archive.add(places[kind] / name, f"{kind}/{name}")
    print(digest(file))


def take(file, sha256, folder, later, earlier):
    """The other end: put handed programs into these three folders, one file after the other. The file must be the one whose SHA-256 the building machine
    gave, from this very commit, build and system, and hold exactly the programs of its own list, unchanged."""
    def refuse(why):
        raise SystemExit(f"refused: {file} {why}")
    if not re.fullmatch(r"[0-9a-f]{64}", sha256) or digest(file) != sha256:
        refuse("is not the file that the building machine handed on")
    commit = source(Path(os.environ["V3_TREE"]))
    with tarfile.open(file) as archive:
        inside = {member.name: member for member in archive.getmembers()}
        told = json.load(archive.extractfile("programs.json")) if "programs.json" in inside else {}
        wanted = {"schema": HANDED, "commit": commit, "build": os.environ["V3_BUILD"], "platform": SYSTEM}
        wrong = [f"{name} {told.get(name)} instead of {value}" for name, value in wanted.items() if told.get(name) != value]
        if wrong:
            refuse(f"does not fit: {', '.join(wrong)}")
        listed = {f"{kind}/{name}": sha for kind in ("programs", "later", "earlier") for name, sha in told.get(kind, {}).items()}
        if set(inside) - {"programs.json"} != set(listed) or len(inside) != len(archive.getmembers()) or not all(
                inside[name].isfile() and re.fullmatch(r"(programs|later|earlier)/[\w-][\w.-]*", name) for name in listed):
            refuse("does not hold exactly the programs that it lists")
        for name, sha in listed.items():
            place = {"programs": folder, "later": later, "earlier": earlier}[PurePosixPath(name).parts[0]] / PurePosixPath(name).name
            place.parent.mkdir(parents=True, exist_ok=True)
            if place.exists():
                refuse(f"brings {name}, and another file brought it already")
            with archive.extractfile(name) as packed, place.open("wb") as unpacked:
                shutil.copyfileobj(packed, unpacked)
            place.chmod(0o700)
            if digest(place) != sha:
                refuse(f"holds another {name} than it lists")
    if told.get("later"):
        (later / "commit").write_text(f"{commit}\n")  # as the build leaves it, last


def drop(folder):
    """Remove the links that collect() made, and their folder. Never anything else, and nothing below it."""
    if os.environ.get("V3_BUILT") == "1" and folder.name.startswith("v3-programs-") and not folder.is_symlink():
        for link in folder.iterdir():
            link.unlink()
        folder.rmdir()


def keep_private(path, lines):
    """What the tests saw, for nobody else on this computer. A run that is ended in the middle leaves a whole file."""
    path.parent.mkdir(parents=True, exist_ok=True)
    made = path.with_name(path.name + ".new")
    made.unlink(missing_ok=True)
    with os.fdopen(os.open(made, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as file:
        file.write("PRIVATE: may describe unfixed faults. Do not commit, post or upload.\n" + "\n".join(lines) + "\n")
    made.replace(path)


def main():
    if sys.argv[1:2] == ["--collect"]:
        return collect(Path(sys.argv[2]))
    if sys.argv[1:] == ["--source"]:  # asked before the build
        print(source(Path(os.environ.get("V3_TREE") or ROOT)))
        return 0
    if sys.argv[1:2] == ["--ready"]:  # asked before the build, with the --path options of the run
        return ready(Path(os.environ.get("V3_TREE") or ROOT), [int(word) for word in sys.argv[2:] if word != "--path"])
    if sys.argv[1:2] == ["--paths-of"]:
        print(*PARTS[int(sys.argv[2])])
        return 0
    if sys.argv[1:2] == ["--hand-on"]:
        return hand_on(Path(sys.argv[2]))
    if sys.argv[1:2] == ["--take"]:
        return take(Path(sys.argv[2]), sys.argv[3], *map(Path, sys.argv[4:7]))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    which = parser.add_mutually_exclusive_group()
    which.add_argument("--path", type=int, action="append", choices=sorted(PATHS))
    which.add_argument("--part", type=int, choices=sorted(PARTS), help="only the paths of this part of a divided run")
    parser.add_argument("--require-all", action="store_true")
    parser.add_argument("--tests", type=Path, default=HERE, help=argparse.SUPPRESS)
    parser.add_argument("--private", type=Path, help="also write what the tests saw to this file")
    options = parser.parse_args()
    if options.private and (os.environ.get("CI") or os.environ.get("GITHUB_ACTIONS")):
        raise SystemExit("--private is refused in CI: its logs and uploads are public")
    start = os.environ.setdefault("V3_START", "gateway")
    if start not in STARTS:
        raise SystemExit(f"V3_START is {start!r}; it can be {' or '.join(STARTS)}")
    build = os.environ.get("V3_BUILD", "given") if os.environ.get("V3_BUILT") == "1" else "given"
    if build not in BUILDS:
        raise SystemExit(f"V3_BUILD is {build!r}; it can be {' or '.join(BUILDS)}")
    tree = Path(os.environ.get("V3_TREE") or ROOT)
    # What ready() found is what the browser steps get, by v3home.browser_node(); they never look for themselves. Not by
    # PATH: every Home under test gets that too, and would find programs there that its person does not have.
    for name, found in (("V3_NODE", node_program()), ("ELASTOS_PLAYWRIGHT_MODULE", browser_module(tree))):
        os.environ.pop(name, None)
        if found:
            os.environ[name] = found
    options.out.mkdir(parents=True, exist_ok=True)
    program = Path(os.environ["V3_BIN"]) / "elastos"
    commit, expected, programs = source(tree), digest(program), one_digest(programs_of(program.parent))
    rows, private, chosen = [], [], options.path or PARTS.get(options.part) or sorted(PATHS)
    # The signer's helper must not sit in /tmp: the signer refuses a folder that other users can write above.
    safe = Path(os.environ.get("RUNNER_TEMP") or Path.home() / ".cache") / "elastos-v3-acceptance"
    base = Path(os.environ["V3_WORK_ROOT"]) / "elastos-v3-acceptance" if os.environ.get("V3_WORK_ROOT") else safe
    for folder in (safe, base):
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    os.environ["V3_SAFE"] = str(safe)
    for number, (title, checks) in PATHS.items():
        if number not in chosen:
            rows += [dict(check=check, path=number, title=title, state="NOT CONNECTED", ran=False, test="none",
                          start="none", reason="not run this time (--path)" if not options.part else
                          f"in part {next(part for part, paths in PARTS.items() if number in paths)} of this divided run")
                     for check in checks]
            continue
        work = Path(tempfile.mkdtemp(prefix=f"p{number}-", dir=base))
        files, whose = test_files(number, options.tests, tree)
        one = len(files) == 1
        asked = {"test_file": f"scripts/v3-acceptance/{files[0].name}" if one else None,
                 "test_sha256": digest(files[0]) if one else None}
        # Every Home of path 10 is one that a person started, whatever this run does for the others.
        turn, late = alone(safe, "home" if number == 10 else start) if one else (None, None)
        began = time.monotonic()
        found = run_path(number, files, work, expected, tree) if not late else {
            name: ("NO RESULT", f"[port] {late}") for check in checks for name in (check, *HALVES.get(check, ())[:1])}
        if "CC-2-SITE" in found:
            try:
                tested = json.loads((work / "tested.json").read_text())
            except (OSError, ValueError):
                tested = None
            if valid_tested_build(tested):
                asked["tested"] = tested
            elif found["CC-2-SITE"][0] == "PASS":
                found["CC-2-SITE"] = ("NO RESULT", "missing or invalid fingerprints for the tested project")
        joined = {check: both_halves(check, found, work) for check in checks}
        journeys = {check: with_steps(check, *joined[check][:2], work, expected) if files else (*joined[check][:2], None)
                    for check in checks}
        ways = {check: start_of(work, check) for check in checks}
        if turn:
            turn.close()
        if options.private and (work / "starts").is_file():
            private.append(f"--- path {number} Homes: check, way, name, why\n{(work / 'starts').read_text()}")
        if options.private and (work / "warnings").is_file() and (told := (work / "warnings").read_text(errors="replace")):
            private.append(f"--- path {number}: what its Homes warned of\n{told}")
        if options.private and (work / "test.log").is_file():
            private.append(f"--- path {number} log, last lines\n" + "\n".join(
                (work / "test.log").read_text(errors="replace").splitlines()[-40:]))
        asked["helpers"] = helpers(work, tree)
        if options.private and (work / "screens").is_dir():
            shutil.copytree(work / "screens", options.private.parent / f"screens-{number}", dirs_exist_ok=True)
        clear(work, base)
        for check in checks:
            (state, reason, steps), halves = journeys[check], joined[check][2]
            kinds = all_outside(check, found) if state == "NO RESULT" else []
            private.insert(sum(row["path"] in chosen for row in rows), f"{check:<10} {state:<14} {reason}")
            rows.append(dict(check=check, path=number, title=title, state=state, ran=bool(files), test=whose,
                             start=ways[check], reason=neutral(state, reason, check, halves, steps, kinds), **asked,
                             **({"steps": steps} if steps else {}),
                             **({"halves": halves} if halves and files else {}),
                             **({"outside": kinds} if kinds else {})))
        print(f"path {number:2d} {time.monotonic() - began:5.0f} s  " +
              ", ".join(f"{check} {journeys[check][0]}" for check in checks), file=sys.stderr, flush=True)
        # A whole run takes hours. Who looks into a fault reads it when its path has ended.
        if options.private:
            keep_private(options.private, ["the run goes on: these are the paths so far", *private])
    rows += [dict(check=check, path=0, title=title, state="NO RESULT", ran=False, test="none", start="none",
                  reason="measured on three systems; combine.py --perf reads it") for check, title in MEASURED.items()]
    if os.environ.get("V3_BUILT") == "1" and not commit == source(tree) == os.environ.get("V3_COMMIT"):
        private.insert(0, f"the source was {os.environ.get('V3_COMMIT')} before the build, {commit} before the tests "
                          f"and {source(tree)} after them, so nobody can tell what was tested")
        commit = "unknown (the source changed during the run)"
    if digest(program) != expected or one_digest(programs_of(program.parent)) != programs:
        for row in rows:
            if row["state"] == "PASS":
                row.update(state="NO RESULT", reason=NEUTRAL["NO RESULT"])
        private.insert(0, "a built program changed while the tests ran, so no PASS counts")
    drop(program.parent)
    ran = [row for row in rows if row["ran"]]
    count = {state: sum(row["state"] == state for row in ran) for state in STATES}
    second = {"runtime": "glibc"} if os.environ.get("V3_RUNTIME") == "glibc" else {}
    result = {"schema": SCHEMA, "harness": harness(), "commit": commit, "start": start, "build": build, **second,
              "program_sha256": expected, "programs_sha256": programs, "platform": SYSTEM,
              "part": {"number": options.part, "of": len(PARTS)} if options.part else None,
              "count": count, "passed": sorted(
                  row["check"] for row in rows if row["state"] == "PASS"
                  and not commit.startswith("unknown") and not commit.endswith("-dirty")), "rows": rows}
    (options.out / "v3-acceptance.json").write_text(json.dumps(result, indent=2) + "\n")
    lines = [f"{'check':<10} {'path':<38} {'state':<20} reason"]
    system = " ".join({"Darwin": "Mac", "arm64": "ARM64", "aarch64": "ARM64", "x86_64": "x86-64"}.get(word, word)
                      for word in (os.uname().sysname, os.uname().machine))
    shown = {row["check"]: f"PASS on {system}" if row["state"] == "PASS" else row["state"] for row in rows}
    lines += [f"{row['check']:<10} {row['path'] or '-':>2} {row['title']:<35} {shown[row['check']]:<20} {row['reason']}"
              for row in rows]
    lines += journey_lines({row["check"]: row["steps"] for row in rows if row.get("steps")})
    lines.append(f"{count['PASS']} of the {len(ran)} checks tried work in the installed program on {system}; {count['FAIL']} fail, "
                 f"{count['NOT CONNECTED']} not connected, {count['NO RESULT']} no result. {len(rows) - len(ran)} not tried. Commit "
                 + (commit if commit.startswith("unknown") else commit[:12] + commit[40:]) + ".")
    if options.part:
        lines.append(f"This is part {options.part} of {len(PARTS)} of a divided run; the other checks are in the other parts.")
    lines.append(f"Home was started with {STARTS[start]}." + ("" if start == "home" else " That closes no check."))
    lines.append(f"The programs are {BUILDS[build]}." + ("" if build == "shipped" else " That closes no check."))
    if second:
        lines.append("The Runtime is the second one of a Linux release, which uses the C library of the system.")
    other = [row["check"] for row in ran if start == "home" and row["start"] not in ("home", "none")]
    if other:
        lines.append(f"Not every Home of these checks was started so: {', '.join(other)}.")
    lines += [NO_PACKAGE, WITHOUT_ROW]
    (options.out / "v3-acceptance.txt").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))
    if options.private:
        keep_private(options.private, private)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a") as page:
            page.write("### v3 checks in the installed program\n\n| check | path | state | reason |\n|---|---|---|---|\n")
            page.writelines(f"| {row['check']} | {row['path']} {row['title']} | {shown[row['check']]} | "
                            f"{row['reason'].replace('|', '/')} |\n" for row in rows)
    wanted = [row for row in rows if row["path"] in chosen]
    return 1 if options.require_all and len(result["passed"]) < len(wanted) else 0


if __name__ == "__main__":
    sys.exit(main())
