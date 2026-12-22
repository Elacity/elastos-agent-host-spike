"""Path 14: the local AI engine runs in its own locked box (SEC-CON-1).

The owner opens Assistant from Home's launcher and sends prompts to the local model that Home offers. While the
answer grows, this test looks at the two live programs, the engine and the model provider, from outside:
- who started them, what they hold open, which limits the system put on them;
- it tries what they must not do: open Home's keys, settings and other files, run or start another program,
  reach any address or another program's socket, signal another process. How: scripts/installed-engine-box.py.
Then Home is killed: both programs must end, and the next start clears what was left and answers in the box again.
Then Home stops: nothing of the engine may stay.

Not tried here: getting a model from Marketplace (the installed-Home journey in CI does that), the refusal on an
Ubuntu that forbids private namespaces, and the static release (scripts/ci-engine-box.sh does both).

It downloads nothing. The engine archive and a small model must be on the machine already:
V3_ENGINE_ARCHIVE and V3_ENGINE_MODEL, or llama-server.tar.gz and model.gguf in
~/.cache/elastos-v3-acceptance/inputs. In the lab the model is a stand-in, SmolLM2-135M-Instruct-Q8_0.gguf.
"""
import json
import os
import shutil
import sys
from pathlib import Path

from v3home import LIMIT, ROOT, Case, NoResult, script

box = script("installed-engine-box")
box.PATIENCE = LIMIT  # a busy machine is slow, not wrong
SECRET = "secret-canary"


def given(variable, name):
    path = Path(os.environ.get(variable) or Path(os.environ["V3_SAFE"]) / "inputs" / name)
    if not path.is_file():
        raise NoResult(f"{name} is not on this machine; set {variable}")
    return path


class Owner(box.Home):
    """The harness's prompts, sent through the acceptance Home as Assistant's page sends them."""

    def __init__(self, home):
        self.home, self.data = home, home.data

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
        self.home.start(env={"ELASTOS_BOX_CANARY": SECRET, "OPENAI_API_KEY": SECRET})


def add_engine(home, installed):
    archive, model = given("V3_ENGINE_ARCHIVE", "llama-server.tar.gz"), given("V3_ENGINE_MODEL", "model.gguf")
    entry, facts = box.add_engine(home.data, archive, model, unpinned=True)
    installed.update(facts)
    components = json.loads((home.data / "components.json").read_text())
    components["external"]["llama-server"] = entry
    components["external"]["assistant"] = json.loads((ROOT / "components.json").read_text())["external"]["assistant"]
    shutil.copytree(ROOT / "capsules/assistant", home.data / "capsules/assistant",
                    ignore=shutil.ignore_patterns("*.test.mjs", "node_modules", "target"))
    (home.data / "components.json").write_text(json.dumps(components, sort_keys=True) + "\n")


with Case("SEC-CON-1") as case:
    with case.check("SEC-CON-1") as proven:
        installed = {}
        home = case.home().install(edit=lambda new: add_engine(new, installed))
        engine, provider = installed["engine_sha256"], box.sha256(home.data / "bin/model-provider")
        owner = Owner(home)
        try:
            owner.start()
            home.enrol()
            owner.open_assistant()
            seen = [box.answer(owner, engine, provider), box.kill_and_recover(owner, engine, provider)]
            owner.open_assistant()
            seen += [box.answer(owner, engine, provider), box.stop_clean(owner, engine, provider)]
        except box.Unsure as why:
            raise NoResult(why) from why
        except box.BoxError as wrong:
            raise AssertionError(wrong) from wrong
        facts, needed = (sum(stage[key] for stage in seen) for key in ("facts_seen", "facts_required"))
        assert facts == needed, f"{facts} of {needed} facts"
        pinned = "the pinned engine" if installed["engine_archive_pinned"] else "another build of the pinned engine version"
        proven(f"{pinned} answered in its box on {sys.platform}, before and after a killed Home, and was gone when Home "
               f"stopped: {facts} of {needed} facts seen")
