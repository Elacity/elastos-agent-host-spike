"""Path 10: signed updates and rollback (UPG-1), and the update as the person sees it (E2E-5).

A person has the published release with a passkey, a wallet, a document, a preference, a recovery kit, the permission
for guests and messages of their own; a talk with Assistant, a document that they published, a file over 16 MiB, a
photo, and a wallet of another program that opens their account; a contact, who has a Home of the published release
beside this one; and answers to the apps, yes to some of what they asked and no to the rest. A signed release brings the program under test, and
System installs it. The release after it never lets Home become ready: Home comes back by itself, with everything as
it was. That is done twice, once by the published release's own updater and once by this program's, with a passphrase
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
import fcntl
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import people_app
from v3home import (PERSON, PERSON_PORT, ROOT, Case, NoResult, Outside, listeners, no_root, one_line, port_is_free,
                    said, script, sha, table_of_processes)

SAFE, WORK = Path(os.environ["V3_SAFE"]), Path(os.environ["V3_WORK"])
REAL = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
HOP = script("update-hop-compare")
IN_CI = os.environ.get("CI") == "true"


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
    published, version = HOP.cli_previous_pin()["version"], told.removeprefix("elastos ")
    if version.split("-")[0] == published:
        raise NoResult(f"the program still calls itself {version}, as the published release does. Only a later release "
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
    env = dict(os.environ, HOME=str(REAL))
    env.pop("ELASTOS_UPDATE_HOP_TARGET_VERSION", None)
    if os.environ.get("V3_GIT_DIR"):
        env.update(GIT_DIR=os.environ["V3_GIT_DIR"], GIT_WORK_TREE=str(ROOT))
    env.setdefault("PLAYWRIGHT_BROWSERS_PATH", str(REAL / ("Library/Caches" if sys.platform == "darwin" else ".cache")
                                                   / "ms-playwright"))
    node = shutil.which("node") or shutil.which("node", path=f"{REAL}/.local/bin:/opt/homebrew/bin")
    own = ROOT / "elastos/tools/browser-playwright-engine/node_modules/playwright"
    given = os.environ.get("ELASTOS_PLAYWRIGHT_MODULE") or REAL / ".local/pw/node_modules/playwright-core/index.js"
    if not node or not own.exists() and not Path(given).exists() or not Path(env["PLAYWRIGHT_BROWSERS_PATH"]).is_dir():
        raise Outside("tool", "this machine has no browser for tests")
    if not own.exists():
        module = WORK / "modules/playwright"
        module.mkdir(parents=True)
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
    for name in HOP.CLI_SEALED_CAPSULES:
        people_app.lay_out(home, name)
        program = f"capsules/{name}/{name}.component.wasm"
        shutil.copy2(home.data / program, ROOT / program)
    manifest = json.loads((home.data / "components.json").read_text())
    for name in HOP.CLI_WEB_CAPSULES:
        if not (home.data / "capsules" / name).exists():
            shutil.copytree(ROOT / "capsules" / name, home.data / "capsules" / name,
                            ignore=shutil.ignore_patterns("*.test.mjs", "node_modules", "target"))
            manifest["external"][name] = json.loads((ROOT / "components.json").read_text())["external"][name]
    (home.data / "components.json").write_text(json.dumps(manifest))
    script("stamp-source-home-capsule-metadata").stamp_component_capsules(
        home.data / "components.json", home.data, ROOT, platform, HOP.CLI_WEB_CAPSULES)
    return home.data


@contextlib.contextmanager
def the_port():
    """Every Home of this path is one that a person started, so it needs the person's port, also in a quick run."""
    with (SAFE / "port-8090.lock").open("a") as turn:
        if not PERSON:  # else run.py has it for this path
            fcntl.flock(turn, fcntl.LOCK_EX)
        if not port_is_free(PERSON_PORT):
            rows = table_of_processes()
            names = [rows.get(pid, (0, "a program of another user"))[1] for pid in listeners(PERSON_PORT)]
            if not names or any(mark in name for name in names for mark in ("home --browser", "__update-controller")):
                raise NoResult(f"port {PERSON_PORT} is not free: {names or 'nobody says who has it'}")
            raise Outside("port", f"port {PERSON_PORT} is not free: {names}")
        yield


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


RESULTS = WORK / "hop/package/results"
# The looks of update-hop-seen.mjs, by the steps of run.JOURNEYS.
LOOKS = {"offer": "System offers the update in plain words and says what is new",
         "done": "one yes with the passkey brings it, and Home says that it is done",
         "photo": "a photo in Library is still there and opens",
         "screens": "the talk with Assistant, the contact and the linked wallet are on their screens"}


def used(case, made):
    """Record the programs of the journey, which must be the ones that were built. Its result."""
    result = json.loads((RESULTS / "result.json").read_text())
    for name, path in made.items():
        if result.get("build", {}).get(name, {}).get("sha256") != sha(path):
            raise NoResult(f"the {name} program of the journey is not the one that was built")
        case.used(sha(path), f"update journey, {name}")
    return result


def seen(case, made):
    """What the person saw, step by step, at a desk and with a phone. The pictures go to the runner's private folder."""
    from journey import Journey  # only now: it changes which pages a Home of these tests gets
    # What lay outside Home for UPG-1 did so for the looks of the same journey.
    outside = re.match(r"\[(\w+)\] (.*)", case.rows["UPG-1"][1]) if case.rows["UPG-1"][0] == "NO RESULT" else None
    if made is None or not (RESULTS / "result.json").is_file():
        raise Outside(*outside.groups()) if outside else NoResult("there was no update to look at")
    used(case, made)
    way, folder = Journey(case, "E2E-5", sizes=("desk", "phone")), RESULTS / "home-system"
    for picture in folder.glob("seen-*.png"):
        shutil.copy2(picture, way.screens)
    looks = json.loads((folder / "looks.json").read_text()) if (folder / "looks.json").is_file() else {}
    wrong = [f"{look} on a {size}: {how}" for look, sizes in looks.items() for size, how in sizes.items() if how is not True]
    late = [f"{look} on a {size}" for look in LOOKS for size in way.sizes if size not in looks.get(look, {})]
    if outside and (wrong or late):
        raise Outside(*outside.groups())
    for look, step in LOOKS.items():
        for size, how in looks.get(look, {}).items():
            way.tell(step, "PASS" if how is True else "FAIL", "as it should" if how is True else how, size)
    assert not wrong, f"the person did not see what they should: {'; '.join(wrong)}"
    if late:
        raise NoResult(f"the update journey ended before these looks: {', '.join(late)}")
    return way


def journey(case, version, made, env):
    """The harness's own steps, as CI runs them. The result it checked, and where it lies."""
    root = WORK / "hop"
    root.mkdir(mode=0o700)
    tool = [sys.executable, ROOT / "scripts/update-hop-compare.py"]
    local = [] if IN_CI else ["--local-rehearsal", f"local-rehearsal:{os.environ['V3_COMMIT']}:v3-path-10"]
    env = dict(env, ELASTOS_UPDATE_HOP_TARGET_VERSION=version)
    previous, inputs = WORK / "previous", root / "inputs"
    with timed("the published release"):
        outside("service", "the published release is not in this machine's cache and could not be fetched",
                [*tool, "fetch-previous-release", SAFE / "inputs/published-release", previous], env)
    with timed("the helpers and pages of the new one"):
        beside = support(case, env)

    def step(*words):
        with timed(words[0]):
            done = subprocess.run([str(word) for word in (*tool, *words)], cwd=ROOT, env=env, capture_output=True, text=True,
                                  timeout=1200)
        if done.returncode:
            raise NoResult(f"{words[0]}: {one_line(done.stderr or done.stdout)}")
        return json.loads(done.stdout)

    later = ["--system-runtime", made["next"], "--never-ready-runtime", made["never-ready"]]
    step("build-ci-hop", inputs, "--next-runtime", made["new"], *later, "--previous", previous, *local,
         *(["--shipped"] if os.environ.get("V3_BUILD") == "shipped" else []))
    fixture = step("generate-ci-hop", root / "package", "--runtime", inputs / "elastos-old", "--next-runtime", inputs / "elastos-new",
                   "--system-runtime", inputs / "elastos-system", "--never-ready-runtime", inputs / "elastos-never-ready",
                   "--build-receipt", inputs / "build.json", "--support-home", beside, "--previous", previous,
                   # Built with the programs: a machine that was handed them has no crates to build it from.
                   "--bundle-cid", Path(os.environ["V3_BIN"]) / "bundle-cid", *local)
    results = RESULTS
    env.update(ELASTOS_CI_FIXTURE_MANIFEST_SHA256=fixture["manifest_sha256"], ELASTOS_CI_REQUIRE_REAL_RUNTIME="1",
               ELASTOS_CI_FIXTURE_SCOPE="ci-rehearsal" if IN_CI else "local-rehearsal")
    before = [word.format(**env) for word in without_machines()]
    # Other tests of this user may start older Homes, which clean up in the shared folder. The name stays short: sockets.
    with the_port(), tempfile.TemporaryDirectory(prefix="upg1-") as own, timed("the journey itself"):
        env["ELASTOS_UPDATE_HOP_TMPDIR"] = own
        with (WORK / "starts").open("a") as starts:
            starts.write(f"UPG-1\t{'home' if PERSON else 'gateway'}\thop\tevery Home of this path is started as a person does, but the contact's\n")
            starts.write("UPG-1\tsecond\tcontact\tthe contact's Home, beside the person's: that start has one port\n")
            starts.write(f"E2E-5\t{'home' if PERSON else 'gateway'}\thop\tthe same Homes as UPG-1's\nE2E-5\tsecond\tcontact\tthe same\n")
        with (WORK / "hop.log").open("wb") as log:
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
    for file in ("cli-system.stderr", "home-system.stderr"):  # the browser's words, for the runner's private file
        with contextlib.suppress(OSError):
            print(f"{file}: {one_line((results / file).read_text(errors='replace'), 2500)}", file=sys.stderr)
    for log in sorted((results / "homes").rglob("update-controller/runtime.log")):  # which input changed during a page check
        told = [line for line in log.read_text(errors="replace").splitlines() if "app page" in line]
        print(f"{log.relative_to(results / 'homes').parts[0]}: {len(told)} page checks met a change", *map(one_line, told[-20:]),
              sep="\n", file=sys.stderr)
    lines = (WORK / "hop.log").read_text(errors="replace").splitlines()
    said_last = one_line("\n".join([line for line in lines if line.startswith("update hop failed")] or lines[-10:]), 1500)
    said_last += page_test_said(results)
    print(said_last, file=sys.stderr)
    if not (results / "result.json").is_file():
        raise NoResult(f"the update journey did not start: {said_last}")
    result = used(case, made)
    if run.returncode and strangers.seen:
        raise Outside("port", f"other programs used port {PERSON_PORT} during the journey: {sorted(strangers.seen)}. {said_last}")
    assert run.returncode == 0, f"the update journey: {said_last}"
    checked = subprocess.run([*map(str, tool), "check-result", str(results / "result.json")], cwd=ROOT, env=env,
                             capture_output=True, text=True)
    assert checked.returncode == 0, f"the journey ended, and its result is not a good one: {one_line(checked.stderr)}"
    return result


with Case("UPG-1", "E2E-5") as case:
    made = None
    with case.check("UPG-1") as proven:
        version, made = programs()
        result = journey(case, version, made, environment())
        home = result["paths"]["m1-install"]["checks"]["initial-home"]
        kept = home["user_data_zero_loss"]
        assert {"rollback", "cutover", "next", "undo"} <= set(kept), f"the data was compared only at {sorted(kept)}"
        assert home["never_ready_first"] and home["never_ready"], "Home did not come back by itself from both broken releases"
        assert home["contact_message"] == {"delivered": True, "answered": True, "document_received": True}, \
            "no message went to the contact and back, or the published document did not arrive"
        proven(f"{result['old']['version']} to {version} to {result['build']['next']['version']} and Undo "
               "with the person's data, talk with Assistant, published document, file over 16 MiB, linked wallet, contact and "
               "answers to apps equal; a message to the contact and back, and the published document reached them; "
               "Home came back by itself from a release that never became ready, twice")
    with case.check("E2E-5") as proven:
        seen(case, made).end(proven, "the person read the offers, updated once at a desk and once with a phone, and found "
                                     "their photo, talk, contact and linked wallet on the screens at both sizes")
