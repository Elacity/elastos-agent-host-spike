"""The app for an agent that comes with every Home: Agent Host, as a release ships it (APP-1/B).

The app is built from this source as the release builds it, without a signature of its own. The key that signs the
release signs for it there. An owner makes an agent of it, writes a task, starts it with the passkey, answers its
questions in Inbox and reads its screen in System. This file looks at the computer beside them: which process runs the
agent, which files there are, and what is left after Stop.

No model that this app may ask runs on a test computer: it names two offers of outside services. So the agent goes as far
as saying which model it needs, and that no plan and no document comes without one is what this proves. That an approved plan
writes the document is proven beside it, by capsules/agent-host/run-e2e.sh and by path 6 with a program of its own.
"""
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time

from app_workers import agents, workers
from v3home import LIMIT, ROOT, NoResult, said

APP, AGENTS = "agent-host", "/api/apps/system/agents"
OFF = "agents are not turned on for this Home"
TASK = "Write a packing list for Lisbon into packing.md"
RECORDS = "ElastOS/System/Auth/agent-records.json"
NOTHING = "nothing was written"
# What the agent needs, by the number of questions that it asked before. Where a plan has one step, the agent asks a model
# itself, and wants to see the models first. Where a plan has several, Home asks the model that the owner chose.
NEEDS = {5: "Connect OpenRouter", 4: "choose a model"}


def add(home):
    """Put the app into the release of this Home, before it is signed: built here, with the row that a release has."""
    folder = home.data / "capsules" / APP
    folder.mkdir(parents=True)
    built = subprocess.run(
        ["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(ROOT / "capsules" / APP)], cwd=ROOT,
        env=dict(home.env, HOME=os.environ.get("V3_REAL_HOME", os.environ["HOME"]), COMPONENT_CAPSULE_OUT_DIR=str(folder),
                 CARGO_TARGET_DIR=str(home.folder / "app-target"), CARGO_BUILD_BUILD_DIR=str(home.folder / "app-build")),
        capture_output=True, text=True, timeout=2 * LIMIT)
    if built.returncode:
        raise NoResult(f"the app for an agent was not built: {said(built.stderr)}")
    shutil.copy(ROOT / "capsules" / APP / "capsule.json", folder)
    assert "signature" not in json.loads((folder / "capsule.json").read_text()), "the app brings a signature of its own"
    rows = home.data / "components.json"
    manifest = json.loads(rows.read_text())
    manifest["external"][APP] = json.loads((ROOT / "components.json").read_text())["external"][APP]
    rows.write_text(json.dumps(manifest, sort_keys=True) + "\n")


class Owner:
    """The owner in System and Inbox, with the requests that those pages send."""

    def __init__(self, home):
        self.home, self.system = home, home.open_app("system")

    def ask(self, what, body=None):
        return self.home.app(f"{AGENTS}{what}", body, token=self.system)

    def done(self, what, body):
        answer = self.ask(what, body)
        assert answer.status == 200, f"the owner's {what} was refused: {answer}"
        return answer.json

    def with_passkey(self, what, operation, request, **body):
        proof = self.home.step_up(operation, request, app_token=self.system)
        return self.ask(what, dict(body, step_up_token=proof))

    def start(self):
        return self.with_passkey("/launch", "agent.start", {"agent_id": self.agent}, agent_id=self.agent)

    def screen(self, press=None):
        """What the agent says now, as one text, and the revision that a press names."""
        body = {"agent_id": self.agent}
        if press:
            body["press"] = {"revision": press, "action": "again"}
        shown = self.done("/screen", body)
        texts = [": ".join(node[part] for part in ("label", "state") if node.get(part))
                 or "".join(span["text"] for span in node.get("spans", ())) for node in shown["nodes"]]
        return shown["running"], shown["revision"], " | ".join(texts)

    def waits(self):
        """The agent's questions in Inbox: the ids that answer them."""
        inbox = self.home.app("/api/apps/inbox/summary", token=self.home.open_app("inbox")).text
        return sorted(set(re.findall(r'"(capability-approve-request:agent:[^"]+)"', inbox)))

    def say_yes_until(self, words, seconds=LIMIT):
        """Answer each question as it comes, until the agent's screen says this: how many there were."""
        answered, deadline = set(), time.monotonic() + seconds
        while time.monotonic() < deadline:
            shown = self.screen()[2]
            if words in shown:
                return len(answered)
            for action in set(self.waits()) - answered:
                answer = self.home.app("/api/apps/inbox/actions", {"action_id": action}, token=self.home.open_app("inbox"))
                assert answer.status == 200, f"the owner's yes was not taken: {answer}"
                answered.add(action)
            time.sleep(0.3)
        raise NoResult(f"the agent never said {words!r}; it says {shown!r}; {len(answered)} answers; {self.home.last_log()}")


def files(home):
    """Every file of people and agents."""
    return {str(path.relative_to(home.data)) for folder in ("Users", "UsersAI", "Public", "MyWebSite")
            for path in (home.data / folder).rglob("*") if path.is_file()}


def check(home, proven):
    """The whole check on an installed Home whose release holds the app and whose owner has just signed in."""
    owner = Owner(home)
    # Off until its owner wants it: the app is there, and nothing else is.
    answer = owner.ask("")
    assert answer.status == 409 and answer.text == OFF, f"agents are not off in a new Home: {answer}"
    assert owner.ask("/apps").json == {"apps": [APP]}, f"System does not offer the release's app: {owner.ask('/apps')}"
    assert not (home.data / RECORDS).exists(), "a new Home has an agent already"
    quiet = set(workers(home))
    targets = json.dumps(home.ok("/api/apps/home/summary"))
    assert f'"target": "{APP}"' not in targets and f'"target":"{APP}"' not in targets, "Home offers to open the agent's app"
    opened = home.post("/api/apps/home/launch", {"target": APP})
    assert opened.status >= 400, f"a person can open the agent's app as an app: {opened}"

    answer = owner.with_passkey("/enable", "agents.enable", {"enabled": True})
    assert answer.status == 200, f"the owner cannot turn agents on: {answer}"
    owner.agent = owner.done("/create", {"display_name": "Ada", "agent_host": APP, "request_id": "agent-app"})["agent_id"]
    owner.done("/document", {"agent_id": owner.agent, "path": "Documents/task.txt", "content": TASK})
    owner.done("/activate", {"agent_id": owner.agent, "active": True})
    assert set(workers(home)) == quiet and not agents(home), "the agent runs before its owner started it"
    assert owner.screen()[0] is False, "an agent that was never started has a screen"

    # It runs in a process of its own, asks for one right after the other, and does nothing before the first yes.
    before = files(home)
    started = owner.start()
    assert started.status == 200, f"the agent does not start: {started}"
    assert home.until(lambda: len(agents(home)) == 1, 60), f"the agent has no process of its own: {workers(home)}"
    first, = agents(home)
    assert home.until(lambda: "keep notes in my own folder" in owner.screen()[2], 60), f"the agent says: {owner.screen()}"
    assert home.until(lambda: len(owner.waits()) == 1, 60), f"its first question is not in Inbox: {owner.waits()}"
    assert files(home) == before, f"files came before the owner's yes: {sorted(files(home) - before)}"
    answers = owner.say_yes_until(NOTHING)
    needs = NEEDS.get(answers)
    assert needs, f"the agent asked {answers} times, not for its notes twice, for plans, its task and, by itself, the models"

    # With no model there is no plan and no document. What came is its notes, and nobody reads them on the disk.
    fresh = sorted(files(home) - before)
    assert len(fresh) == 1 and re.fullmatch(r"UsersAI/[^/]+/\.AppData/Agents/agent-host/tasks/main/journal", fresh[0]), \
        f"the agent left {fresh}"
    kept = (home.data / fresh[0]).read_bytes()
    assert b"Lisbon" not in kept and b"EAHJ" not in kept, "the agent's notes are readable on the disk"
    assert not list((home.data / "inspect-actions").glob("*.json")), "a plan was handed in without a model"
    running, revision, text = owner.screen()
    assert running and needs in text, text

    # The button starts the task again in the same run, and asks for nothing that the owner has allowed already.
    old = owner.ask("/screen", {"agent_id": owner.agent, "press": {"revision": revision + 1, "action": "again"}})
    assert old.status == 409, f"a press on another screen is taken: {old}"
    owner.screen(press=revision)
    assert home.until(lambda: owner.screen()[1] > revision and needs in owner.screen()[2], 60), owner.screen()
    assert not owner.waits(), "the agent asks again for a right that it has"

    # Stop ends the process, its questions and its screen. Its files stay.
    owner.done("/stop", {"agent_id": owner.agent})
    assert home.until(lambda: first not in workers(home), 60), "the stopped agent still runs"
    assert owner.screen() == (False, 0, ""), f"a stopped agent has a screen: {owner.screen()}"
    assert set(files(home)) == before | set(fresh), "Stop took files away or left others"

    # The next start asks again and goes on in its notes. A crash of the agent is no crash of Home.
    started = owner.start()
    assert started.status == 200, f"the agent does not start again: {started}"
    owner.say_yes_until(needs)
    assert (home.data / fresh[0]).read_bytes() != kept, "the second run did not go on in the notes"
    second, = agents(home)
    os.kill(second, signal.SIGKILL)
    assert home.until(lambda: second not in workers(home), 60), "the killed agent still runs"
    assert home.healthy(), "Home does not answer after the agent's process was killed"
    assert home.until(lambda: owner.screen()[0] is False, 60), "Home still shows the screen of a killed agent"

    # Another program in the app's folder is no app for an agent any more, and the agent made from it does not start.
    program = home.data / "capsules" / APP / f"{APP}.component.wasm"
    right = program.read_bytes()
    program.chmod(0o644)
    program.write_bytes(right[:-1] + bytes([right[-1] ^ 1]))
    assert owner.ask("/apps").json == {"apps": []}, "System offers an app that is not the release's"
    refused = owner.start()
    assert refused.status >= 400, f"a changed program started: {refused}"
    program.write_bytes(right)
    print("answers in the first run:", answers, file=sys.stderr, flush=True)
    proven("the release brings an app for an agent, signed by the key of the release and by nothing in the app; no Home has an "
           "agent before its owner makes one; it runs in a process of its own, asks its owner for each right, keeps sealed "
           "notes, says on its screen what it needs, hands in no plan and writes no document without a model, starts its task "
           "again on a press, ends with Stop and after a crash without harm to Home, and a changed program does not start")
