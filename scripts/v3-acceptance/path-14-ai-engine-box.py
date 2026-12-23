"""Path 14: the local AI engine runs in its own locked box (SEC-CON-1).

The owner opens Assistant from Home's launcher and sends prompts to the local model that Home offers. While the
answer grows, this test looks at the two live programs, the engine and the model provider, from outside:
- who started them, what they hold open, which limits the system put on them;
- it tries what they must not do, such as opening Home's keys, settings and other files, running or starting
  another program, reaching an address and signalling another process. needed_facts() in
  scripts/installed-engine-box.py lists what is asked of each program on each system.
First the model provider's manifest on disk is changed after the release was signed, to one that allows a little more. Home
must refuse to start that provider and say why. Then the change is undone, and the same Home offers the model.
Then Home is killed: both programs must end, and the next start clears what was left and answers in the box again.
Then Home stops: nothing of the engine may stay.

macOS needs a second kind of answer. It gives no exact one about another process's connections, signals and new
processes: it says "refused" even where the rules allow some. So the harness takes on the live process's own rules
and tries those itself. The result gives each kind its own number: seen on the running programs, tried under their
rules, and seen with the engine absent or cleaned up. And macOS shows no other process's core-dump limit: the result
names that as not visible, and a Runtime test reads it from inside a test engine. On Linux nothing is tried this way.

Not tried here: getting a model from Marketplace (the installed-Home journey in CI does that), the refusal on an
Ubuntu that forbids private namespaces, and the static release (scripts/ci-engine-box.sh does both).

It downloads nothing. Two files must be on the machine already: V3_ENGINE_ARCHIVE and V3_ENGINE_MODEL, or
llama-server.tar.gz and model.gguf in ~/.cache/elastos-v3-acceptance/inputs. They are known by their SHA-256, so
that nobody tests with another model or engine by accident; any other file is NO RESULT.
"""
import json
import os
import shutil
import sys
from pathlib import Path

from app_workers import workers
from v3home import LIMIT, ROOT, Case, Home, NoResult, script

box = script("installed-engine-box")
box.PATIENCE = LIMIT  # a busy machine is slow, not wrong
SECRET = "secret-canary"
# SmolLM2-135M-Instruct-Q8_0.gguf: small and quick, a stand-in. It is not a model for people.
MODEL = "c4a3dd037301b6ecea31d6da37f5cd793ead920dd5ddfe6d589294628d6ce66a"
# The engine is the archive that scripts/release-upstream-recipes.json pins for this system. The lab's ARM64 Linux
# machines have this one instead: llama-b10516-bin-ubuntu22.04-arm64-cpu.tar.gz.
LAB_ENGINE = "a92e404708feae91cbede43322e445971450de8a204f4ff51502a7f42f5df8b8"


def pinned_engine():
    recipes = json.loads((ROOT / "scripts/release-upstream-recipes.json").read_text())["recipes"]
    return next(row["source"]["checksum"] for row in recipes if row["component"] == "llama-server"
                and row["platform"] == Home.platform_key()).removeprefix("sha256:")


def given(variable, name, *known):
    path = Path(os.environ.get(variable) or Path(os.environ["V3_SAFE"]) / "inputs" / name)
    if not path.is_file():
        raise NoResult(f"{name} is not on this machine; set {variable}")
    if box.sha256(path) not in known:
        raise NoResult(f"{name} is not the file this test was written for; its SHA-256 is {box.sha256(path)}")
    return path


class Owner(box.Home):
    """The harness's prompts, sent through the acceptance Home as Assistant's page sends them."""

    def __init__(self, home):
        self.home, self.data, self.extra = home, home.data, {}

    child = property(lambda self: self.home.process)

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
        # Two things the engine must never see, set on the Runtime itself.
        self.home.start(env={"ELASTOS_BOX_CANARY": SECRET, "OPENAI_API_KEY": SECRET, **self.extra})


def add_engine(home, installed):
    lab = [LAB_ENGINE] if Home.platform_key() == "linux-arm64" else []
    archive = given("V3_ENGINE_ARCHIVE", "llama-server.tar.gz", pinned_engine(), *lab)
    model = given("V3_ENGINE_MODEL", "model.gguf", MODEL)
    entry, facts = box.add_engine(home.data, archive, model, unpinned=True)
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
        undo = box.plant_manifest(home.data)
        engine, provider = installed["engine_sha256"], box.sha256(home.data / "bin/model-provider")
        owner = Owner(home)
        try:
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
            owner.open_assistant()
            assert refusals(home) == told, "Home still refuses the model provider after the change was undone"
            # The look that found no provider before does find it now.
            assert workers(home, "model-provider"), "Home offers the model, but no model provider is seen"
            seen = [box.answer(owner, engine, provider)]
            # The second start also asks the model provider for timings, as the installed journey in CI does.
            owner.extra = {box.TIMING: "1"}
            seen.append(box.kill_and_recover(owner, engine, provider))
            owner.open_assistant()
            seen += [box.answer(owner, engine, provider), box.stop_clean(owner, engine, provider)]
        except box.Unsure as why:
            raise NoResult(why) from why
        except box.BoxError as wrong:
            raise AssertionError(wrong) from wrong
        pinned = "the pinned engine" if installed["engine_archive_pinned"] else "the lab's own engine build"
        proven(f"{pinned} answered in its box on {sys.platform}, before and after a killed Home, and was gone when Home "
               f"stopped: {box.summary(box.total(seen))}")
