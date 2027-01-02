"""Path 10: signed updates and rollback (UPG-1), and the update as the person sees it (E2E-5).

The way is walked twice. UPG-1 starts from the published 2.0.2, fetched and checked by its signed hashes
(scripts/update-hop-stable-release.json). UPG-1/RC4, its second half, starts from 2.1.0-rc.4, compiled from its own source
(V3_EARLIER): that release has the paid content, the kits and the permission store of the 2.1 line. Only that this program's
own updater comes back from a broken release is not tried a second time. GitHub's own update job
starts from whatever the public seed serves (scripts/update-hop-previous-release.json).

A person has the first release with a passkey, a wallet, a document, a preference, a recovery kit, the permission
for guests and messages of their own; a talk with Assistant, a document that they published, a file over 16 MiB, a
photo, and a wallet of another program that opens their account; a contact, who has a Home of the published release
beside this one; and answers to the apps, yes to some of what they asked and no to the rest. A signed release brings the program under test, and
System installs it. The release after it never lets Home become ready: Home comes back by itself, with everything as
it was. From 2.0.2 that is done twice, once by that release's own updater and once by this program's, with a passphrase
set and after a fresh start. Then come a good release after this one, a crash, refused offers and Undo.

scripts/update-hop-compare.py does all of it, in a real browser, for CI too. This file gives it the programs of this
run: the one under test and the two that the build step made from the same source (V3_LATER). Outside CI its own
result is a local rehearsal, which CI never takes for its own; here only this file's row counts.
scripts/lib/update-hop-kept.mjs asks after the contact and the answers at every step. 3.0 asks one thing anew on
purpose: which web addresses this Home may ask. The test demands that question once, after the first update.
scripts/lib/update-hop-made.mjs asks after what the person made, at every step too. At the end the contact, whose Home
still has the published release, gets the document that was published before the updates.

The person reads the update card, looks at the photo and opens Assistant, People and Wallet, at a desk and with a phone;
the first update is approved at the desk and the next one with the phone (scripts/lib/update-hop-seen.mjs). The words of
the first card are the published release's own. E2E-5 has a row for that, so that a look that fails, or that nobody took,
does not hide behind UPG-1."""
import contextlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
from pathlib import Path

import people_app
import system_app
from v3home import (PERSON, PERSON_PORT, ROOT, Case, NoResult, Outside, listeners, no_root, one_line, port_is_free,
                    said, script, sha, table_of_processes, with_git)

SAFE, WORK = Path(os.environ["V3_SAFE"]), Path(os.environ["V3_WORK"])
REAL = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
HOP = script("update-hop-compare")
IN_CI = os.environ.get("CI") == "true"
STABLE = ROOT / "scripts/update-hop-stable-release.json"


@contextlib.contextmanager
def timed(what):
    """How long a part took, for the runner's private file."""
    began = time.monotonic()
    try:
        yield
    finally:
        print(f"{time.monotonic() - began:5.0f} s  {what}", file=sys.stderr, flush=True)


def programs():
    """The program under test and the two later ones, by the harness's names."""
    built = Path(os.environ["V3_BIN"]) / "elastos"
    told = subprocess.run([str(built), "--version"], capture_output=True, text=True, timeout=60,
                          env={"HOME": str(WORK), "PATH": "/usr/bin:/bin"}).stdout.strip()
    version = told.removeprefix("elastos ")
    for published in (HOP.cli_previous_pin(STABLE)["version"], HOP.CLI_SOURCE_RELEASE["version"]):
        if published in (version.split("-")[0], version.removesuffix("-dev")):
            raise NoResult(f"the program still calls itself {version}, as an earlier release does. Only a later release "
                           "can be an update of it")
    later = os.environ.get("V3_LATER")
    if not later:
        raise NoResult("the build step made no later releases; it does that for a clean commit, not for given programs")
    return version, {"new": built, "next": Path(later) / "next", "never-ready": Path(later) / "never-ready"}


def outside(kind, why, command, env, seconds=1200):
    """Something that this machine has to have or to fetch. Without it the product was not tried."""
    done = subprocess.run([str(word) for word in command], cwd=ROOT, env=env, capture_output=True, text=True, timeout=seconds)
    if done.returncode:
        raise Outside(kind, f"{why}: {said(done.stderr or done.stdout)}")
    return done.stdout


def environment():
    """What the harness needs: git's record of this source, and a browser for tests."""
    env = with_git(dict(os.environ, HOME=str(REAL)))
    env.pop("ELASTOS_UPDATE_HOP_TARGET_VERSION", None)
    env.setdefault("PLAYWRIGHT_BROWSERS_PATH", str(REAL / ("Library/Caches" if sys.platform == "darwin" else ".cache")
                                                   / "ms-playwright"))
    node = shutil.which("node") or shutil.which("node", path=f"{REAL}/.local/bin:/opt/homebrew/bin")
    own = ROOT / "elastos/tools/browser-playwright-engine/node_modules/playwright"
    given = os.environ.get("ELASTOS_PLAYWRIGHT_MODULE") or REAL / ".local/pw/node_modules/playwright-core/index.js"
    if not node or not own.exists() and not Path(given).exists() or not Path(env["PLAYWRIGHT_BROWSERS_PATH"]).is_dir():
        raise Outside("tool", "this machine has no browser for tests")
    if not own.exists():
        module = WORK / "modules/playwright"
        module.mkdir(parents=True, exist_ok=True)
        folder = given if Path(given).is_dir() else Path(given).parent
        (module / "index.js").write_text(f"module.exports = require({json.dumps(str(folder))});\n")
        env["NODE_PATH"] = str(module.parent)
    env["PATH"] = f"{Path(node).parent}:{env['PATH']}"
    return env


def without_machines():
    """The words before a command that give up this user's right to start virtual machines. Home starts no Browser machine
    here and says so in its log where it could, so a warning would not tell whether the update brought it."""
    if not os.access("/dev/kvm", os.R_OK | os.W_OK):
        return []
    words = ["sudo", "-n", "-E", "env", "PATH={PATH}", "HOME={HOME}", "setpriv", f"--reuid={os.getuid()}",
             f"--regid={os.getgid()}", "--clear-groups"]
    if no_root() or not all(map(shutil.which, ("sudo", "setpriv"))):
        raise Outside("tool", "this user may start virtual machines, and nothing here can take that right away for a test")
    return words


def published(env):
    """The published 2.0.2, by its signed hashes, and the file that names it."""
    version = HOP.cli_previous_pin(STABLE)["version"]
    if HOP.cli_engine_recovery_needed(HOP.cli_host_platform(), version) and not HOP.cli_engine_archive(env):
        raise Outside("service", "the pinned Linux engine is unavailable; set V3_ENGINE_ARCHIVE")
    previous = WORK / "previous"
    outside("service", "the published release is not in this machine's cache and could not be fetched",
            [sys.executable, ROOT / "scripts/update-hop-compare.py", "fetch-previous-release",
             SAFE / "inputs/published-release", previous], dict(env, **{HOP.CLI_PIN_ENV: str(STABLE)}))
    return previous, STABLE


def from_source(_env):
    """2.1.0-rc.4 as the build step compiled and packed it, and the file that names it."""
    if not os.environ.get("V3_EARLIER"):
        raise NoResult("the build step made no 2.1.0-rc.4 from its source")
    previous = WORK / "earlier"
    with tarfile.open(Path(os.environ["V3_EARLIER"]) / "release.tar") as packed:
        packed.extractall(previous)
    built = json.loads((previous / "previous.json").read_text())
    print(f"2.1.0-rc.4 was compiled by {built['compiler']} for {built['target']}", file=sys.stderr)
    return previous, previous / "pin.json"


def support(case, env):
    """What a Home of this release gets beside its program: the built helpers, kubo and the pages."""
    home = case.home("support")
    (home.data / "bin").mkdir(parents=True)
    manifest, platform = home.lay_out(Path(os.environ["V3_BIN"])), home.platform_key()
    cache = SAFE / "inputs/kubo"
    cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    outside("service", "kubo is not in this machine's cache and could not be fetched",
            [sys.executable, ROOT / "scripts/ci-kubo-cache.py", "fetch", platform, cache], env)
    outside("tool", "kubo's files are not the pinned ones", [ROOT / "scripts/seed-kubo-cache.sh", cache, home.data, platform], env)
    manifest["external"]["kubo"] = json.loads((ROOT / "components.json").read_text())["external"]["kubo"]
    # These are apps of their own in this source. The stamp below compares their programs with those beside their source.
    (home.data / "components.json").write_text(json.dumps(manifest))
    stamps, sources = script("stamp-source-home-capsule-metadata"), {}
    for name in HOP.CLI_SEALED_CAPSULES:
        source = ROOT / "capsules" / {**stamps.SEALED_APPS, "chat-room": "chat-room/app"}.get(name, name)
        if name == system_app.NAME:
            system_app.lay_out(home)
        else:
            shutil.rmtree(home.data / "capsules" / name, ignore_errors=True)  # the page of an earlier release
            people_app.lay_out(home, name, source)
        if name == "gba-emulator":
            for notice in ("UPSTREAM.md", "MPL-2.0.txt"):
                shutil.copy2(source / "engine" / notice, home.data / "capsules" / name / notice)
        if name == "chat-room":  # the page for guests comes along
            shutil.copytree(source / "guest", home.data / "capsules" / name / "guest")
        shutil.copy2(home.data / f"capsules/{name}/{name}.component.wasm", source)
        if source != ROOT / "capsules" / name:
            sources[name] = source
    manifest = json.loads((home.data / "components.json").read_text())
    for name in HOP.CLI_WEB_CAPSULES:
        if not (home.data / "capsules" / name).exists():
            shutil.copytree(ROOT / "capsules" / name, home.data / "capsules" / name,
                            ignore=shutil.ignore_patterns("*.test.mjs", "node_modules", "target"))
            manifest["external"][name] = json.loads((ROOT / "components.json").read_text())["external"][name]
    (home.data / "components.json").write_text(json.dumps(manifest))
    stamps.stamp_component_capsules(
        home.data / "components.json", home.data, ROOT, platform, HOP.CLI_WEB_CAPSULES, sources)
    return home.data


def need_the_port():
    """Every Home of this path is one that a person started, so it needs the person's port, also in a quick run. run.py
    has waited for this path's turn on this machine, before the path's time began."""
    if not port_is_free(PERSON_PORT):
        rows = table_of_processes()
        names = [rows.get(pid, (0, "a program of another user"))[1] for pid in listeners(PERSON_PORT)]
        if not names or any(mark in name for name in names for mark in ("home --browser", "__update-controller")):
            raise NoResult(f"port {PERSON_PORT} is not free: {names or 'nobody says who has it'}")
        raise Outside("port", f"port {PERSON_PORT} is not free: {names}")


class Strangers(threading.Thread):
    """Who else listens on Home's port while the journey has no Home there, as between two releases. The open page would
    ask that program, so a journey that fails then says nothing about this one."""

    def __init__(self, own):
        super().__init__(daemon=True)
        self.own, self.seen, self.over = own, set(), threading.Event()

    def run(self):
        while not self.over.wait(1):
            rows = table_of_processes()
            for listener in listeners(PERSON_PORT):
                pid = listener
                while pid in rows and pid != self.own:
                    pid = rows[pid][0]
                parent, command = rows.get(listener, (1, ""))
                # A Home whose starter has ended may be this test's own, and then the fault is Home's: not a stranger.
                if parent != 1 and pid != self.own and str(WORK) not in command:
                    self.seen.add(one_line(command, 200))


def page_test_said(results):
    """The sentence with which the page test failed: what of the person's is gone, and after which step."""
    told = []
    for file in sorted(results.glob("*-system.stderr")):
        lines = file.read_text(errors="replace").splitlines()
        told += [one_line(after) for line, after in zip(lines, lines[1:]) if line == "FAIL home-passkey-virtual-auth-smoke"]
    return "".join(f"; {sentence}" for sentence in told)


BESIDE = []  # what support() made, for both starts
# Where the journey from each start has its files. Names stay short: a socket's path has little room.
PLACES = {"UPG-1": WORK / "hop", "UPG-1/RC4": WORK / "hop4"}
RESULTS = PLACES["UPG-1"] / "package/results"
# The looks of update-hop-seen.mjs, by the steps of run.JOURNEYS.
LOOKS = {"offer": "System offers the update in plain words and says what is new",
         "done": "one yes with the passkey brings it, and Home says that it is done",
         "photo": "a photo in Library is still there and opens",
         "screens": "the talk with Assistant, the contact and the linked wallet are on their screens"}


def used(case, made, results=RESULTS):
    """Record the programs of the journey, which must be the ones that were built. Its result."""
    result = json.loads((results / "result.json").read_text())
    for name, path in made.items():
        if result.get("build", {}).get(name, {}).get("sha256") != sha(path):
            raise NoResult(f"the {name} program of the journey is not the one that was built")
        case.used(sha(path), f"update journey, {name}")
    return result


def looked(results, sizes):
    """(what the page test saw, what of it was wrong, what it never looked at)."""
    file = results / "home-system/looks.json"
    looks = json.loads(file.read_text()) if file.is_file() else {}
    return (looks, [f"{look} on a {size}: {how}" for look, found in looks.items() for size, how in found.items() if how is not True],
            [f"{look} on a {size}" for look in LOOKS for size in sizes if size not in looks.get(look, {})])


def check_apps(result):
    for name in HOP.CLI_SEALED_CAPSULES:
        assert f"capsules/{name}/{name}.component.wasm" in result["candidate_support"], \
            f"the update did not include sealed {name}"
    for file in ("nonogram.gba", "LICENSE", "ATTRIBUTION.md"):
        assert f"capsules/gba-nonogram/{file}" in result["candidate_support"], f"the update lacks Nonogram's {file}"
    assert not any(path.startswith("capsules/gba-ucity/") for path in result["candidate_support"])


def seen(case, made):
    """What the person saw, step by step, at a desk and with a phone. The pictures go to the runner's private folder."""
    from journey import Journey  # only now: it changes which pages a Home of these tests gets
    # What lay outside Home for UPG-1 did so for the looks of the same journey.
    state, reason = case.rows["UPG-1"]
    outside = re.match(r"\[(\w+)\] (.*)", reason) if state == "NO RESULT" else None
    if made is None or not (RESULTS / "result.json").is_file():
        raise Outside(*outside.groups()) if outside else NoResult("there was no update to look at")
    result = used(case, made)
    way, folder = Journey(case, "E2E-5", sizes=("desk", "phone")), RESULTS / "home-system"
    for picture in folder.glob("seen-*.png"):
        shutil.copy2(picture, way.screens)
    looks, wrong, late = looked(RESULTS, way.sizes)
    if outside:
        raise Outside(*outside.groups())
    for look, step in LOOKS.items():
        for size, how in looks.get(look, {}).items():
            way.tell(step, "PASS" if how is True else "FAIL", "as it should" if how is True else how, size)
    assert not wrong, f"the person did not see what they should: {'; '.join(wrong)}"
    assert state != "FAIL", f"the update from 2.0.2 failed: {reason}"
    if state != "PASS":
        raise NoResult(f"the update from 2.0.2 was not proven: {reason}")
    assert result["old"]["version"] == "2.0.2", "E2E-5 did not start from 2.0.2"
    check_apps(result)
    if late:
        raise NoResult(f"the update journey ended before these looks: {', '.join(late)}")
    return way


def journey(case, version, made, env, start=published, check="UPG-1"):
    """The harness's own steps from one start, as CI runs them. The result it checked."""
    root = PLACES[check]
    root.mkdir(mode=0o700)
    tool = [sys.executable, ROOT / "scripts/update-hop-compare.py"]
    local = [] if IN_CI else ["--local-rehearsal", f"local-rehearsal:{os.environ['V3_COMMIT']}:v3-path-10"]
    env = dict(env, ELASTOS_UPDATE_HOP_TARGET_VERSION=version)
    inputs = root / "inputs"
    with timed("the release to start from"):
        previous, pin = start(env)
    env[HOP.CLI_PIN_ENV] = str(pin)
    if check != "UPG-1":
        env[HOP.CLI_BROKEN_ONCE_ENV] = "old"
    with timed("the helpers and pages of the new one"):
        if not BESIDE:  # the same programs and pages from both starts
            BESIDE.append(support(case, env))

    def step(*words):
        with timed(words[0]):
            done = subprocess.run([str(word) for word in (*tool, *words)], cwd=ROOT, env=env, capture_output=True, text=True,
                                  timeout=1200)
        if done.returncode:
            raise NoResult(f"{words[0]}: {one_line(done.stderr or done.stdout)}")
        return json.loads(done.stdout)

    size, limit = made["new"].stat().st_size, 200 * 1024 * 1024
    if size > limit:
        said = f"the program has {size} bytes, and the updaters that people have refuse a file of more than {limit}"
        if os.environ.get("V3_BUILD") != "shipped":
            raise NoResult(said + "; what a release ships may be smaller")
        raise AssertionError(said)
    later = ["--system-runtime", made["next"], "--never-ready-runtime", made["never-ready"]]
    step("build-ci-hop", inputs, "--next-runtime", made["new"], *later, "--previous", previous, *local,
         *(["--shipped"] if os.environ.get("V3_BUILD") == "shipped" else []))
    fixture = step("generate-ci-hop", root / "package", "--runtime", inputs / "elastos-old", "--next-runtime", inputs / "elastos-new",
                   "--system-runtime", inputs / "elastos-system", "--never-ready-runtime", inputs / "elastos-never-ready",
                   "--build-receipt", inputs / "build.json", "--support-home", BESIDE[0], "--previous", previous,
                   # Built with the programs: a machine that was handed them has no crates to build it from.
                   "--bundle-cid", Path(os.environ["V3_BIN"]) / "bundle-cid", *local)
    results = root / "package/results"
    env.update(ELASTOS_CI_FIXTURE_MANIFEST_SHA256=fixture["manifest_sha256"], ELASTOS_CI_REQUIRE_REAL_RUNTIME="1",
               ELASTOS_CI_FIXTURE_SCOPE="ci-rehearsal" if IN_CI else "local-rehearsal")
    before = [word.format(**env) for word in without_machines()]
    need_the_port()
    # Other tests of this user may start older Homes, which clean up in the shared folder. The name stays short: sockets.
    with tempfile.TemporaryDirectory(prefix="upg1-") as own, timed("the journey itself"):
        env["ELASTOS_UPDATE_HOP_TMPDIR"] = own
        with (WORK / "starts").open("a") as starts:
            starts.write(f"{check}\t{'home' if PERSON else 'gateway'}\thop\tevery Home of this path is started as a person does, but the contact's\n")
            starts.write(f"{check}\tsecond\tcontact\tthe contact's Home, beside the person's: that start has one port\n")
            if check == "UPG-1":
                starts.write(f"E2E-5\t{'home' if PERSON else 'gateway'}\thop\tthe same Homes as UPG-1's\nE2E-5\tsecond\tcontact\tthe same\n")
        with (root / "hop.log").open("wb") as log:
            run = subprocess.Popen([*before, *map(str, tool), "run", str(root / "package/fixture.json"), str(results), *local],
                                   cwd=ROOT, env=env, stdout=log, stderr=log)
            strangers = Strangers(run.pid)
            strangers.start()
            try:
                run.wait()
            finally:
                strangers.over.set()
                if run.poll() is None:
                    run.terminate()
                    run.wait(60)
    # The words of the browser, and of the old release's own command, for the runner's private file.
    for file in ("cli-system.stderr", "home-system.stderr", "cli-interrupt.stdout", "cli-interrupt.stderr"):
        with contextlib.suppress(OSError):
            print(f"{file}: {one_line((results / file).read_text(errors='replace'), 2500)}", file=sys.stderr)
    if run.returncode:  # and the last ones of each start of a Home: the one that did not come up says why
        for file in sorted(results.glob("*.stderr")):
            if re.search(r"home-start$|-home$|-restored$", file.stem) and file.stat().st_size:
                print(f"{file.name}: {one_line(file.read_text(errors='replace')[-1500:], 1500)}", file=sys.stderr)
    for log in sorted((results / "homes").rglob("update-controller/runtime.log")):  # which input changed during a page check
        lines = log.read_text(errors="replace").splitlines()
        told = [line for line in lines if "app page" in line]
        print(f"{log.relative_to(results / 'homes').parts[0]}: {len(told)} page checks met a change", *map(one_line, told[-20:]),
              sep="\n", file=sys.stderr)
        if run.returncode:  # what Home itself wrote down as wrong, for the runner's private file
            wrong = [line for line in lines if re.search(r"\b(WARN|ERROR)\b|panicked at", line)]
            print(*(f"  its log: {one_line(line, 400)}" for line in wrong[-25:]), sep="\n", file=sys.stderr)
    lines = (root / "hop.log").read_text(errors="replace").splitlines()
    said_last = one_line("\n".join([line for line in lines if line.startswith("update hop failed")] or lines[-10:]), 1500)
    said_last += page_test_said(results)
    print(said_last, file=sys.stderr)
    if not (results / "result.json").is_file():
        raise NoResult(f"the update journey did not start: {said_last}")
    result = used(case, made, results)
    if run.returncode and strangers.seen:
        raise Outside("port", f"other programs used port {PERSON_PORT} during the journey: {sorted(strangers.seen)}. {said_last}")
    assert run.returncode == 0, f"the update journey: {said_last}"
    checked = subprocess.run([*map(str, tool), "check-result", str(results / "result.json")], cwd=ROOT, env=env,
                             capture_output=True, text=True)
    assert checked.returncode == 0, f"the journey ended, and its result is not a good one: {one_line(checked.stderr)}"
    return result


def nothing_lost(result, version, broken=("never_ready_first", "never_ready")):
    """What the journey from this start proved, in words. `broken`: whose updaters met a release that never becomes ready."""
    home = result["paths"]["m1-install"]["checks"]["initial-home"]
    check_apps(result)
    kept = home["user_data_zero_loss"]
    assert {"rollback", "cutover", "next", "undo"} <= set(kept), f"the data was compared only at {sorted(kept)}"
    assert all(home[name] for name in broken), "Home did not come back by itself from each broken release"
    assert home["contact_message"] == {"delivered": True, "answered": True, "document_received": True}, \
        "no message went to the contact and back, or the published document did not arrive"
    return (f"{result['old']['version']} to {version} to {result['build']['next']['version']} and Undo "
            "with the person's data, talk with Assistant, published document, file over 16 MiB, linked wallet, contact and "
            "answers to apps equal; a message to the contact and back, and the published document reached them; "
            f"Home came back by itself from a release that never became ready{', twice' if len(broken) == 2 else ''}; the way back to the first release is "
            "refused before anything changes")


with Case("UPG-1", "UPG-1/RC4", "E2E-5") as case:
    made = None
    with case.check("UPG-1") as proven:
        version, made = programs()
        proven(nothing_lost(journey(case, version, made, environment()), version))
    with case.check("E2E-5") as proven:
        seen(case, made).end(proven, "the person read the offers, updated once at a desk and once with a phone, and found "
                                     "their photo, talk, contact and linked wallet on the screens at both sizes")
    with case.check("UPG-1/RC4") as proven:  # its second half, see HALVES in run.py
        version, made = programs()
        told = nothing_lost(journey(case, version, made, environment(), from_source, "UPG-1/RC4"), version, ("never_ready_first",))
        _, wrong, late = looked(PLACES["UPG-1/RC4"] / "package/results", ("desk", "phone"))
        assert not wrong, f"the person did not see what they should: {'; '.join(wrong)}"
        if late:
            raise NoResult(f"the update journey ended before these looks: {', '.join(late)}")
        proven(told)
