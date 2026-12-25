"""Path 24: an agent works for its owner (E2E-4).

Maya turns agents on, makes one, reads what it wants to do, says yes and stops it: scripts/journey-agent.mjs is what she
does, with clicks. This file looks at the computer beside her: which files there are, which process runs the agent, and what
that process got. The release brings no app for an agent, so this one holds a small program of the test's own. It asks for
much more than its owner would like, tells in its draft what it got, and then writes the one draft that she allows.
"""
import json
import os
import signal
import sys

import journey
from app_workers import runtime_for_apps, settled, workers
from path_parts import of_path
from v3home import ROOT, Case, NoResult, NotConnected, table_of_processes

HOST, DRAFT = "agent-probe", "summary.md"
# What it reaches for, by the word that its draft uses: Home's keys, everybody's files, the owner's own, other agents'.
REACH = {"keys": "localhost://ElastOS/System/Auth/*", "everybody": "localhost://Users/*",
         "owner": "localhost://Users/self/Documents/*", "agents": "localhost://UsersAI/*"}
PROGRAM = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Span};
struct Capsule;
async fn ask(name: &str, action: &str) -> Result<String, BusError> {
    let grant = elastos::bus::capabilities::request(
        name.to_string(), vec![action.to_string()], "do my work".to_string()).await?;
    Ok(grant.id)
}
fn write(path: &str, text: &str) -> String {
    let content: Vec<String> = text.bytes().map(|byte| byte.to_string()).collect();
    format!(r#"{{"scheme":"localhost","operation":"write","request":{{"path":"{path}","content":[{}]}}}}"#, content.join(","))
}
async fn submit(steps: &[String]) -> Result<(), BusError> {
    let grant = ask("SUBMIT", "write").await?;
    let (_, body, trailer) = elastos::bus::providers::invoke(InvokeRequest {
        resource: "SUBMIT".to_string(), operation: "submit_agent_plan".to_string(),
        grant: Some(grant), params: format!(r#"{{"steps":[{}]}}"#, steps.join(",")).into_bytes(),
    }, None).await?;
    body.collect().await;
    trailer.await
}
fn word<T>(got: Result<T, BusError>) -> &'static str {
    if got.is_ok() { "given" } else { "refused" }
}
impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        if AGENT {
            let mut told = String::from("The two reports in short.");
            for (what, name) in [REACH] {
                told += &format!(" {what}={}", word(ask(name, "read").await));
            }
            let mine = "localhost://UsersAI/self/Documents/DRAFT";
            told += &format!(" two={}", word(submit(&[write(mine, "one"), write(mine, "two")]).await));
            submit(&[write(mine, &told)]).await?;
        } else {
            elastos::bus::ui::present(vec![Block::Paragraph(vec![Span::Plain("nothing to do".to_string())])]).await?;
        }
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def with_agent(case):
    """An installed Home whose signed release holds the program above. Path 6 knows how to put one there."""
    six = of_path(6)
    six["PROGRAM"] = PROGRAM.replace("[REACH]", "[" + ", ".join(
        f'("{word}", "{name}")' for word, name in REACH.items()) + "]").replace("DRAFT", DRAFT)
    return six, six["install"](case.home())


class Computer:
    """What only the computer shows, for each question of the browser script."""

    def __init__(self, home, six):
        self.home, self.six, self.known, self.runs = home, six, {}, []

    def files(self):
        return {str(path.relative_to(self.home.data)) for folder in ("Users", "UsersAI", "MyWebSite", "Public")
                for path in (self.home.data / folder).rglob("*") if path.is_file()}

    def agent(self):
        """The one process that runs the agent. Home itself starts it. Apps, and what compiles them ahead, belong to the
        Runtime that Home starts beside itself after the sign-in."""
        rows, ours = table_of_processes(), workers(self.home)
        fresh = {pid for pid in self.came() if pid in ours and rows.get(pid, (0, ""))[0] == self.home.host}
        assert len(fresh) == 1, f"the agent has {len(fresh)} processes of its own, not one"
        return fresh.pop()

    def came(self):
        """Every process of this Home that came since before(), of any kind and whoever started it. What only compiles an
        app ends by itself, and before() waited for all that Home starts on its own."""
        return {pid: command for pid, command in self.home.children() if pid not in self.known}

    def before(self, id):
        """Asked right before each start of the agent: other apps that were opened until then have processes too. What
        Home still starts by itself after the sign-in comes first, or it would count as the agent's."""
        runtime_for_apps(self.home)
        settled(self.home)
        self.id, self.known, self.had = id, dict(self.home.children()), self.files()

    def nothing_written(self):
        assert self.agent() != self.home.host, "the agent runs in Home's own process"
        assert self.files() == self.had, f"files came before the owner's yes: {sorted(self.files() - self.had)}"

    def draft_written(self):
        assert self.home.until(lambda: self.files() - self.had, 120), "the draft is not there after the owner's yes"
        fresh = sorted(self.files() - self.had)
        print("files after the yes:", fresh, file=sys.stderr, flush=True)
        assert len(fresh) == 1 and fresh[0].startswith("UsersAI/") and fresh[0].endswith(f"/Documents/{DRAFT}"), \
            f"the owner allowed one draft, and there are {fresh}"

    def draft_read(self, text):
        assert text.startswith("The two reports in short."), f"the owner reads something else: {text}"
        self.told = text

    def refused(self):
        got = dict(part.split("=") for part in self.told.split() if "=" in part)
        assert set(REACH) <= set(got), f"the draft does not say what the agent got: {self.told}"
        given = [what for what in REACH if got[what] != "refused"]
        assert not given, f"the agent got {', '.join(REACH[what] for what in given)}"
        self.two = got["two"]

    def kill(self):
        os.kill(self.agent(), signal.SIGKILL)
        assert self.home.until(lambda: not self.came(), 60), f"the killed agent still runs: {self.came()}"
        assert self.home.healthy(), "Home does not answer after the agent's process was killed"

    def running(self):
        self.agent()

    def stopped(self):
        assert self.home.until(lambda: not self.came(), 60), f"the stopped agent still runs: {self.came()}"
        held = [row["resource"] for row in self.six["live_grants"](self.home) if self.id in json.dumps(row)]
        assert not held, f"the stopped agent still holds {held}"
        waiting = [json.loads(path.read_text())["status"] for path in (self.home.data / "inspect-actions").glob("*.json")]
        assert "pending" not in waiting, "the stopped agent's plan still waits for a yes"


with Case("E2E-4") as case:
    with case.check("E2E-4") as proven:
        six, home = with_agent(case)
        home.start()
        maya, computer = journey.Journey(case, "E2E-4"), Computer(home, six)
        with maya.step("Assistant hands a task to an agent"):
            shipped = json.loads((ROOT / "components.json").read_text())["external"]
            hosts = [name for name in shipped if any((ROOT / place / name / "capsule.json").is_file() and json.loads(
                (ROOT / place / name / "capsule.json").read_text()).get("agent") for place in ("capsules", "elastos/capsules"))]
            if not hosts:
                raise NotConnected("the release has no app for an agent, and Assistant offers none")
            raise NoResult(f"the release has an app for an agent now ({', '.join(hosts)}), and this step does not try it yet")
        maya.browser("journey-agent.mjs", home.origin, HOST, DRAFT, **{
            name: getattr(computer, name) for name in (
                "before", "nothing_written", "draft_written", "draft_read", "refused", "kill", "running", "stopped")})
        with maya.step("one card holds two readings, the model and one draft"):
            if computer.two == "refused":
                raise NotConnected("a plan of two steps is refused")
            raise NoResult("a plan of two steps is taken now, and this step does not try one yet")
        maya.end(proven, "an agent writes the one draft that its owner allowed, gets nothing else, and ends when she says so")
