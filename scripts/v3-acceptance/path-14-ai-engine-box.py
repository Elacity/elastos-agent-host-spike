"""Path 14: the local AI engine runs in its own locked box (SEC-CON-1).

The owner opens Assistant from Home's launcher and sends prompts to the local model that Home offers. While the
answer grows, this test looks at the two live programs, the engine and the model provider, from outside:
- who started them, what they hold open, which limits the system put on them;
- it tries what they must not do, such as opening Home's keys, settings and other files, running or starting
  another program, reaching an address and signalling another process. needed_facts() in
  scripts/installed-engine-box.py lists what is asked of each program on each system.
First the model provider's manifest on disk is changed after the release was signed, to one that allows a little more. Home
must refuse to start that provider and say why. Then the change is undone, and the same Home offers the model.
On a Mac the engine is then left alone until Home lets it go and keeps its compiled graphics code. Each later start
may have exactly one private folder with a copy of it, and one name for that folder, and nothing else more than before.
Then Home is killed: both programs must end, and the next start clears what was left and answers in the box again.
Then Home stops: nothing of the engine may stay.

A person's start notices the changed manifest even before Home runs. It puts the signed one back from the archive that
Home keeps, and only then does anything of Home run. Without that archive Home does not start. There this test demands
exactly these two in place of the provider's refusal.

macOS needs a second kind of answer. It gives no exact one about another process's connections, signals and new
processes: it says "refused" even where the rules allow some. So the harness takes on the live process's own rules
and tries those itself. The result gives each kind its own number: seen on the running programs, tried under their
rules, and seen with the engine absent or cleaned up. And macOS shows no other process's core-dump limit: the result
names that as not visible, and a Runtime test reads it from inside a test engine. On Linux nothing is tried this way.

Home itself holds a secret in its settings, which neither program may see. A person's Home gets one such setting from
the shell it is started in: Wallet's own key for prices. The quick way gives Home two more, and at the second start the
model provider's timings. Those three never reach a Home that a person started, so there they are left out.

Not tried here: getting a model from Marketplace (the installed-Home journey in CI does that), the refusal on an
Ubuntu that forbids private namespaces, and the static release (scripts/ci-engine-box.sh does both).

It downloads nothing. Two files must be on the machine already: V3_ENGINE_ARCHIVE and V3_ENGINE_MODEL, or
llama-server.tar.gz and model.gguf in ~/.cache/elastos-v3-acceptance/inputs. They are known by their SHA-256, so
that nobody tests with another model or engine by accident; any other file is NO RESULT.
"""
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import time
import v3home
from pathlib import Path

from app_workers import workers
from v3home import LIMIT, ROOT, Case, Home, NoResult, Outside, script

box = script("installed-engine-box")
box.PATIENCE = LIMIT  # a busy machine is slow, not wrong
SECRET = "secret-canary"
PRICE_KEY = "COINGECKO_DEMO_API_KEY"  # the one secret among the settings that a person's start gives to Home
# SmolLM2-135M-Instruct-Q8_0.gguf: small and quick, a stand-in. It is not a model for people.
MODEL = "c4a3dd037301b6ecea31d6da37f5cd793ead920dd5ddfe6d589294628d6ce66a"


def pinned_engine():
    """The engine a release ships on this system, and no other. Its pin is also ci.yml's."""
    recipes = json.loads((ROOT / "scripts/release-upstream-recipes.json").read_text())["recipes"]
    return next(row["source"]["checksum"] for row in recipes if row["component"] == "llama-server"
                and row["platform"] == Home.platform_key()).removeprefix("sha256:")


def given(variable, name, known):
    path = Path(os.environ.get(variable) or Path(os.environ["V3_SAFE"]) / "inputs" / name)
    if not path.is_file():
        raise Outside("tool", f"{name} is not on this machine; set {variable}")
    if box.sha256(path) != known:
        raise NoResult(f"{name} is not the file this test was written for; its SHA-256 is {box.sha256(path)}")
    return path


class BelowController:
    """Home after a person's start, with the calls that the harness makes on a process it started itself. Home runs below
    its update controller, so the harness must look at Home and not at the controller."""

    def __init__(self, controller, pid):
        self.controller, self.pid, self.birth = controller, pid, box.identity(pid)["start"]

    def poll(self):
        return None if box.alive(self.pid, self.birth) else 1

    def wait(self, seconds):
        deadline = time.monotonic() + seconds
        self.controller.wait(seconds)
        while self.poll() is None:
            if time.monotonic() > deadline:
                raise subprocess.TimeoutExpired("Home", seconds)
            time.sleep(.05)

    def kill(self):
        """Home alone is killed. Its controller stands still meanwhile, so it neither clears up nor lets Home stop in
        order, and then it ends too."""
        self.controller.send_signal(signal.SIGSTOP)
        try:
            os.kill(self.pid, signal.SIGKILL)
        finally:
            self.controller.kill()

    def terminate(self):
        self.controller.terminate()  # it stops Home in order


class Owner(box.Home):
    """The harness's prompts, sent through the acceptance Home as Assistant's page sends them."""

    def __init__(self, home):
        self.home, self.data, self.extra, self.child = home, home.data, {}, None

    def call(self, method, path, body=None, token=None):
        reply = self.home.app(path, body, token=token)
        return reply.status, reply.json if reply.text.lstrip().startswith("{") else reply.text

    def open_assistant(self):
        shown = [entry["target"] for entry in self.home.ok("/api/apps/home/summary")["targets"]]
        assert "assistant" in shown, "Home's launcher does not show Assistant"
        self.token = self.home.open_app("assistant")
        status, listed = self.model("offers_list", {})
        assert status == 200 and box.OFFER in json.dumps(listed), f"Assistant is not offered the local model: {status}"

    def start(self):
        # Things the engine must never see, set on the Runtime itself.
        given = {PRICE_KEY: SECRET, "ELASTOS_BOX_CANARY": SECRET, "OPENAI_API_KEY": SECRET, **self.extra}
        lost = v3home.not_passed_on(given) if v3home.PERSON else []
        self.home.start(env={name: value for name, value in given.items() if name not in lost})
        self.child = (BelowController(self.home.process, self.home.host) if self.home.way == "home"
                      else self.home.process)
        if f"{PRICE_KEY}={SECRET}" not in box.look(lambda: environment(self.child.pid)):
            raise NoResult("Home does not hold the secret, so nothing shows that the engine cannot see it")


def environment(pid):
    if box.LINUX:
        return Path(f"/proc/{pid}/environ").read_bytes().decode(errors="replace").split("\0")
    return box.macos_ps_environment(pid)


def refused_start(home):
    """A person's start compares the installed parts with the signed release before Home runs. The changed manifest is
    noticed and Home does not start with it: Home wants the signed one again. The archive that Home keeps of it is out of
    reach here, and this release has no place to fetch it from."""
    manifest = home.data / "capsules/model-provider/capsule.json"
    row = json.loads((home.data / "components.json").read_text())["external"]["model-provider"]["capsule_metadata"]
    kept = home.data / "capsules/.archives" / row["platforms"][home.platform_key()]["checksum"].removeprefix("sha256:")
    away = home.folder / "model-provider-archive"
    kept.rename(away)
    changed, before = manifest.read_bytes(), home.log.stat().st_size if home.log.is_file() else 0
    try:
        home.start()
    except AssertionError as ended:
        assert "Home stopped while starting" in str(ended), ended
    else:
        raise AssertionError("Home started although the model provider's manifest was changed")
    said = home.log.read_bytes()[before:].decode(errors="replace")
    assert home.process.returncode > 0 and "panicked at" not in said, f"Home did not end in order: {v3home.said(said)}"
    # By name, and no other part: so it was this change that Home noticed. That the same Home starts after the change
    # is undone is the other half of this proof.
    wanted = set(re.findall(r"Download of (\S+) failed", said))
    assert wanted == {"model-provider"}, f"Home wanted {wanted or 'nothing'} again: {v3home.said(said)}"
    assert manifest.read_bytes() == changed, "the changed manifest was replaced, so nothing was refused"
    left = home.children()
    assert not left, f"programs of a Home that did not start: {left}"
    home.stop()
    away.rename(kept)


def repaired_start(home, signed):
    """With the archive that Home keeps, the same start puts the signed manifest back, and Home runs with that one. It is
    back before anything runs: a start that ends there, because another program has Home's port, has done it already."""
    manifest = home.data / "capsules/model-provider/capsule.json"
    assert manifest.read_bytes() != signed, "the manifest is the signed one already, so this shows nothing"
    if not home.until(lambda: v3home.port_is_free(v3home.PERSON_PORT)):
        raise NoResult(f"port {v3home.PERSON_PORT} is not free")
    with socket.create_server(("127.0.0.1", v3home.PERSON_PORT)):
        code, _, told = home.command("home", "--browser", "--no-open")
    assert code > 0 and f"Port {v3home.PERSON_PORT} is in use" in told, f"Home did not end at the port: {v3home.said(told)}"
    left = home.children()
    assert not left, f"programs of a Home that did not start: {left}"
    assert manifest.read_bytes() == signed, "Home came to its port, and the model provider's manifest is still the changed one"
    home.start()
    assert manifest.read_bytes() == signed, "Home runs, and the model provider's manifest is not the signed one"
    home.stop()


def add_engine(home, installed):
    archive = given("V3_ENGINE_ARCHIVE", "llama-server.tar.gz", pinned_engine())
    model = given("V3_ENGINE_MODEL", "model.gguf", MODEL)
    entry, facts = box.add_engine(home.data, archive, model)
    installed.update(facts)
    components = json.loads((home.data / "components.json").read_text())
    components["external"]["llama-server"] = entry
    components["external"]["assistant"] = json.loads((ROOT / "components.json").read_text())["external"]["assistant"]
    shutil.copytree(ROOT / "capsules/assistant", home.data / "capsules/assistant",
                    ignore=shutil.ignore_patterns("*.test.mjs", "node_modules", "target"))
    (home.data / "components.json").write_text(json.dumps(components, sort_keys=True) + "\n")


def refusals(home):
    """What Home's logs say about a model provider that is not the signed one."""
    logs = {home.folder / "home.log", home.data / "update-controller/runtime.log"}
    said = "".join(log.read_text(errors="replace") for log in logs if log.is_file())
    return [line for line in said.splitlines()
            if "The signed release does not admit the installed model-provider: " in line and "bundle_cid_mismatch" in line]


with Case("SEC-CON-1") as case:
    with case.check("SEC-CON-1") as proven:
        installed = {}
        home = case.home().install(edit=lambda new: add_engine(new, installed))
        signed = (home.data / "capsules/model-provider/capsule.json").read_bytes()
        undo = box.plant_manifest(home.data)
        engine, provider = installed["engine_sha256"], box.sha256(home.data / "bin/model-provider")
        owner = Owner(home)
        try:
            if v3home.PERSON:
                refused_start(home)
                repaired_start(home, signed)
                told = []
            else:
                owner.start()
                home.enrol()
                # The provider's manifest was changed after signing, so the provider does not start.
                try:
                    owner.open_assistant()
                except AssertionError as refused:
                    assert "is not offered the local model" in str(refused), refused
                else:
                    raise AssertionError("Home offers the model although its provider's manifest was changed")
                told = refusals(home)
                assert told, "Home does not say that it refused the changed model provider"
                assert not workers(home, "model-provider"), "the changed model provider runs"
                assert not box.engine_processes(home.data), "an engine runs without its provider"
                home.stop()
            undo()
            owner.start()
            if v3home.PERSON:
                home.enrol()
            owner.open_assistant()
            assert refusals(home) == told, "Home still refuses the model provider after the change was undone"
            # The look that found no provider before does find it now.
            assert workers(home, "model-provider"), "Home offers the model, but no model provider is seen"
            seen = [box.answer(owner, engine, provider)]
            if sys.platform == "darwin":
                # The next starts use kept graphics code, each its own copy.
                seen += [box.kept_graphics(owner, engine, provider), box.answer(owner, engine, provider)]
            # The second start also asks the model provider for timings, as the installed journey in CI does.
            owner.extra = {box.TIMING: "1"}
            seen.append(box.kill_and_recover(owner, engine, provider))
            owner.open_assistant()
            seen += [box.answer(owner, engine, provider), box.stop_clean(owner, engine, provider)]
        except box.Unsure as why:
            raise NoResult(why) from why
        except box.BoxError as wrong:
            raise AssertionError(wrong) from wrong
        proven(f"the pinned engine answered in its box on {sys.platform}, before and after a killed Home, and was gone when "
               f"Home stopped: {box.summary(box.total(seen))}")
