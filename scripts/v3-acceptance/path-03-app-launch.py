"""Path 3: app launch in the key-free worker (CORE-3).

The shared v3-acceptance runner supplies v3home and takes this branch's file.
A Mac starts a private checked copy of the worker, so its name says nothing:
the worker is found there by the bytes it runs.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import signal
import subprocess
import sys
import time
import urllib.parse

import people_app
import v3home
from app_workers import WORKER, Watch, apps, workers
from v3home import ROOT, Case, NoResult, NotConnected, Outside, confined, no_root

facts = runpy.run_path(str(Path(__file__).resolve().parents[1] / "app_worker_facts.py"))


def build_documents(home):
    """Documents from this source, built the way setup builds it."""
    source, name = ROOT / "capsules/documents", "documents.component.wasm"
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source)],
                           env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=900)
    if built.returncode:
        raise NoResult(f"Documents could not be built for this test: {built.stderr[-300:]}")
    shutil.copy2(source / name, home.data / "capsules/documents" / name)


def a_document(home):
    """A document of this person, written by Library, and what opens it. Library is an app with a worker of its own."""
    summary = home.ok("/api/apps/home/summary")
    library = home.ok("/api/apps/home/launch", {"target": "library", "query": {"home_origin": home.origin}})
    uri = summary["browser_state"]["localhost_root"] + "/Documents/path-03.md"
    written = home.app("/api/provider/object/write", token=v3home.token_of(library), body={
        "uri": uri, "data": base64.b64encode(b"# Prepared\n").decode()})
    assert written.status == 200, f"the document is not saved: {written}"

    def documents():
        """Open Documents with it, as Library does. Home prepares this app after a person signs in."""
        opened = home.ok("/api/apps/home/launch",
                         {"target": "documents", "query": {"home_origin": home.origin, "uri": uri}})
        assert opened.get("launch_status") in (None, "", "launched"), f"Documents does not open: {opened}"
        return home.frame(opened["capsule_id"], "Prepared")

    return documents


def one_new(home, known):
    """The one worker process that is not in `known`."""
    fresh = set(workers(home)) - set(known)
    assert len(fresh) == 1, f"one more app has {len(fresh)} more worker processes"
    return fresh.pop()


def look(what, *asked):
    """What app_worker_facts.py finds out about the live workers. What it could not see is no result."""
    if no_root():
        raise Outside("tool", "only root may look into an app's worker, and this user is not root without a password")
    try:
        return facts[what](*asked)
    except facts["NotSeen"] as unseen:
        raise NoResult(f"not seen: {unseen}") from unseen


def pinned_app(home, name):
    """A new app, whose source uses the interface packages without the app library."""
    home.run("capsule", "init", name)
    project = home.folder / name
    (project / "src/lib.rs").write_text(PINNED_APP)
    home.build_app(project)
    return project / "dist/bundle"


def other_app(home, name="notes-demo"):
    """The same app with a title of its own, so that a screen tells whose it is."""
    home.run("capsule", "init", name)
    project = home.folder / name
    assert PINNED_TITLE in PINNED_APP, "the title of the app is not where this test looks for it"
    (project / "src/lib.rs").write_text(PINNED_APP.replace(PINNED_TITLE, OTHER_TITLE))
    home.build_app(project)
    return project / "dist/bundle"


# Each app shows its own title, so a screen says which program drew it.
PINNED_TITLE = "Pinned starter"
OTHER_TITLE = "Other starter"

PINNED_APP = '''wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2"],
    inline: "package test:pinned; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "test:pinned/app",
    generate_all,
});

use elastos::core::types::BusError;
use elastos::ui::ui::{present, Block, Button, Span};
use exports::elastos::core::lifecycle::{Deed, Event, Guest, Input};

struct Capsule;

fn screen(count: u32, typed: &str) -> Vec<Block<'static>> {
    vec![
        Block::Heading((1, vec![Span::Plain("PINNED_TITLE".to_string())])),
        Block::Paragraph(vec![Span::Plain(format!("Presses: {count}"))]),
        Block::Button(Button {
            action: "increment".to_string(),
            label: vec![Span::Plain("Add one".to_string())],
            grant: None,
        }),
        Block::Paragraph(vec![Span::Plain(format!("Typed: {typed}."))]),
        Block::Composer(Button {
            action: "write".to_string(),
            label: vec![Span::Plain("Write".to_string())],
            grant: None,
        }),
    ]
}

impl Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut count = 0_u32;
        let mut typed = String::new();
        present(screen(count, &typed)).await?;
        while let Some(event) = events.next().await {
            match event {
                Event::Input(Input { action, deed: Deed::Pressed, .. }) if action == "increment" => {
                    count += 1;
                    present(screen(count, &typed)).await?;
                }
                Event::Input(Input { action, deed: Deed::Text(text), .. }) if action == "write" => {
                    typed.push_str(&text);
                    present(screen(count, &typed)).await?;
                }
                Event::StopRequested => break,
                _ => {}
            }
        }
        Ok(())
    }
}

export!(Capsule);
'''.replace("PINNED_TITLE", PINNED_TITLE)


def page_press(home, app, revision):
    """The request Home's own page sends when a person presses the button."""
    return home.post("/api/apps/home/press", {"app": app, "revision": revision, "action": "increment"})


def type_into(home, app, screen, text):
    """The request Home's own page sends when a person sends what they typed."""
    sent = home.post("/api/apps/home/frame/submit",
                     {"app": app, "revision": screen["revision"], "action": "write", "text": text})
    assert sent.status == 200 and sent.json == {"submitted": True}, f"the text was answered {sent}"


MANY = 40


def many_apps(home, start, real):
    """Open MANY apps one after the other and type into each. Then come back to each: the text is there, and goes on.
    Home keeps one process for each app all the time, so none was ended and started again. Returns what the
    largest process of any open app holds, in MiB. `real` is the process of Documents, a real app and a larger one."""
    before, opened = set(workers(home)), []
    for number in range(1, MANY + 1):
        try:
            app, screen = start()
        except AssertionError as why:
            raise AssertionError(f"app {number} of {MANY} did not open: {why}") from why
        type_into(home, app, screen, f"note {number}")
        home.frame(app, f"Typed: note {number}.")
        opened.append(app)
    assert len(set(opened)) == MANY, "one app was opened twice instead of two apps"
    kept = set(workers(home)) - before
    assert len(kept) == MANY, f"{MANY} open apps have {len(kept)} processes"
    for number, app in enumerate(opened, 1):
        assert recorded(home, app)[0] == "running", f"app {number} ended: {recorded(home, app)}"
        screen = home.frame(app, f"Typed: note {number}.")
        type_into(home, app, screen, ", and more")
        home.frame(app, f"Typed: note {number}, and more.")
    assert set(workers(home)) - before == kept, "an app was ended and started again"
    every = set(workers(home))
    assert real in every, "Documents, which was open before, has ended"
    held = subprocess.run(["ps", "-o", "rss=", "-p", ",".join(map(str, every))], capture_output=True, text=True, timeout=60)
    sizes = [int(size) for size in held.stdout.split()]
    if len(sizes) != len(every):
        raise NoResult(f"the size of {len(sizes)} of {len(every)} processes was seen: {held.stderr[-200:]}")
    return max(sizes) // 1024


def recorded(home, app):
    """(status, cause) of one app, from the Runtime below the gateway that runs it."""
    row, = [row for row in apps(home) if row["id"] == app]
    return row["status"], row.get("cause")


# `start()` runs `elastos gateway`, as people do.
with Case("CORE-3") as case:
    v3home.PAGES = (*v3home.PAGES, "library", "documents")
    home = case.home().install(lambda home: (build_documents(home), people_app.lay_out(home)))
    for name in ("documents", people_app.NAME):  # Home prepares and opens an installed folder only with this record
        people_app.record(home, name)
    home.start()
    home.enrol()
    bundle = other_app(home)
    accepted, cid = home.install_app(bundle)
    taken, pinned = home.install_app(pinned_app(home, "pinned-demo"), "pinned-demo")
    with case.check("CORE-3") as proven:
        assert accepted, f"the app was refused: {cid}"
        assert taken, f"the app with pinned interfaces was refused: {pinned}"
        assert not workers(home), "a worker process exists before any app"

        def start(cid):
            launched = home.launch(cid)
            assert launched.status == 200, f"the app does not start: {launched}"
            app = launched.json["id"]
            return app, press(app, home.frame(app, "Presses: 0"), "Presses: 1")

        def press(app, screen, want):
            """The app's own process gets the press and presents a later screen."""
            pressed = page_press(home, app, screen["revision"])
            assert pressed.status == 204, f"the press answered {pressed}"
            later = home.frame(app, want)
            assert later["revision"] > screen["revision"], "the press did not bring a later screen"
            return later

        # Nobody prepared this app. One worker compiles it and ends, and another runs it.
        starts = facts["Starts"](home.process.pid)  # sees the rules of each worker's box, which only its start shows
        with starts, Watch(home) as early:
            first, last_screen = start(cid)
        compiler, running = early.split()
        if not workers(home):
            listed = WORKER in json.loads((home.data / "components.json").read_text())["external"]
            raise NotConnected("the app starts and answers a press, but no worker process exists"
                               + ("" if listed else f"; {WORKER} is not even installed"))
        assert len(compiler) == 1 and len(running) == 1, \
            f"an app opened too early has {len(compiler)} ended and {len(running)} running workers: its own compiles it"
        # Only the first app runs, so this process is the first app's.
        lost = one_new(home, ())
        # The same app once more starts from the program that the first press left.
        with Watch(home) as again:
            third, _ = start(cid)
        compiler, running = again.split()
        assert not compiler and len(running) == 1, "an app that was compiled a moment ago is compiled again"
        assert third != first, "the third launch gave the first app again"
        stop, = running
        os.kill(stop, signal.SIGKILL)
        assert home.until(lambda: stop not in dict(home.children()), 60), "the third app's worker is still there"
        with starts:
            second, screen = start(pinned)
        kept = one_new(home, (lost,))
        assert first != second, "the second launch gave the first app again"
        titles = [[title for title in (OTHER_TITLE, PINNED_TITLE) if title in json.dumps(shown["nodes"])]
                  for shown in (last_screen, screen)]
        assert titles == [[OTHER_TITLE], [PINNED_TITLE]], \
            f"not first the one app and then the other: {titles}"
        digest = hashlib.sha256((home.data / "bin" / WORKER).read_bytes()).hexdigest()
        for pid in (lost, kept):
            assert confined(pid) is True, "an app's worker process is not confined by the operating system"
        seen = look("look", {"the first app": lost, "the second app": kept}, home.data, digest)
        # A box by name is not enough: what each worker must not do is tried, or asked of the system, one by one.
        home.ok("/api/apps/home/state", {"layout": {"note": "the owner's own"}})
        kept_note = next((home.data / "Users").rglob("browser-state.json"))
        other_program = home.data / "capsules/documents/documents.component.wasm"
        denied = look("refusals", {"the first app": lost, "the second app": kept}, home.data, kept_note, other_program,
                      starts)
        assert set(workers(home)) == {lost, kept}, "a worker ended or came while it was asked what it may do"
        screen = press(second, screen, "Presses: 2")

        os.kill(lost, signal.SIGKILL)
        assert home.until(lambda: lost not in dict(home.children()), 60), "the killed worker is still there"

        def ended():
            reply = home.get(f"/api/apps/home/frame?app={first}")
            assert reply.status == 200, f"asking for the lost app's screen answered {reply}"
            return reply.json["nodes"] == []

        assert home.until(ended, 60), "the app whose worker was killed still shows its screen"
        assert home.until(lambda: recorded(home, first)[0] != "running", 60), "Home still calls the lost app running"
        assert recorded(home, first) == ("failed", "abnormal worker exit"), "Home does not record how the app ended"
        refused = page_press(home, first, last_screen["revision"])
        assert refused.status == 409, f"a press on the lost app answered {refused}"
        assert recorded(home, second)[0] == "running", "the other app ended too"
        # The other app is alive: its guest answers one more press.
        press(second, screen, "Presses: 3")
        assert set(workers(home)) == {kept}, "the other app's worker process changed"
        assert home.get("/healthz").status == 200, "Home stopped when an app's worker was killed"
        # What Home's page asks for after a person signs in. Home then prepares the apps in its launcher.
        with Watch(home) as preparing:
            home.ok("/api/apps/home/runtime/ensure", {})
            assert home.until(lambda: len(preparing.split()[0]) >= 2, 120), "People and Documents were not prepared after sign-in"
            # Home prepares the apps of its launcher one after the other, and there are more of them than these two. Between
            # two of them no worker is there for a moment, so all is done once none has come for a while.
            last = [None, 0]

            def quiet():
                compiled, running = preparing.split()
                if running or len(compiled) != last[0]:
                    last[:] = [len(compiled), time.monotonic()]
                return time.monotonic() - last[1] > 15

            assert home.until(quiet, 300), "a worker that only prepares an app goes on running"
        open_document = a_document(home)  # before the watch: Library's own worker is none of these
        for name, open_it in ((people_app.NAME, lambda: home.ok("/api/apps/home/launch", {
                "target": people_app.NAME, "query": {"home_origin": home.origin}})), ("documents", open_document)):
            with Watch(home) as prepared:
                open_it()
            compiler, running = prepared.split()
            assert not compiler, f"{name} was prepared, and is compiled again when it opens"
            assert len(running) == 1, f"{name} opened, and {len(running)} workers came"
        real, = running
        # The same as a person does it: open the app on the desktop, lose it, and open it again there.
        home.add_app(bundle, cid)
        others = set(workers(home))
        gone = home.open_from_launcher("notes-demo", cid)
        press(gone, home.frame(gone, "Presses: 0"), "Presses: 1")
        os.kill(one_new(home, others), signal.SIGKILL)

        def told():
            """What the panel asks Home: it names its run, and that it wants to hear of the end."""
            reply = home.get(f"/api/apps/home/frame?app={gone}&watch_run=true")
            assert reply.status == 200, f"the panel of the lost app was answered {reply}"
            return reply.json["nodes"] == [] and reply.json.get("ended")

        assert home.until(told, 60), "Home does not tell the panel of the lost app that it ended"
        # A browser that was hidden asks later than this, when Home does not know the run any more.
        assert home.until(lambda: all(row["id"] != gone for row in apps(home)), 180), "Home lists the lost app for ever"
        assert told(), "the panel of the lost app goes empty without a word once Home has forgotten the app"
        anew = home.open_from_launcher("notes-demo", cid)
        press(anew, home.frame(anew, "Presses: 0"), "Presses: 1")
        assert recorded(home, second)[0] == "running", "opening the lost app again ended the other app"
        largest = many_apps(home, lambda: start(pinned), real)
        # Two apps with a title each.
        proven("each app runs in its own confined worker; killing one app's worker "
               "ends that app only, and the other app still answers a press. The panel hears of the end, also when it "
               "asks after Home has forgotten the app, and the app opens again from the desktop. An app is compiled by a "
               "worker of its own that ends: at the press when it was opened too early, once for the same app, and before the press "
               "for People and Documents, which then start from the prepared program. "
               f"{MANY} apps opened one after the other, and each still had what was typed into it; the largest process of all open apps, Documents among them, held {largest} MiB. Seen: " + facts["report"](seen)
               + ("; the system says that both workers may not: " if sys.platform == "darwin" else
                  "; tried in both workers, and refused: ") + denied)
