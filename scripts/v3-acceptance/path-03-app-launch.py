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
import urllib.parse
import urllib.request

import v3home
from app_interfaces import whole_interface
from app_workers import WORKER, Watch, workers
from v3home import ROOT, Case, NoResult, NotConnected, confined

facts = runpy.run_path(str(Path(__file__).resolve().parents[1] / "app_worker_facts.py"))


def build_documents(home):
    """Documents from this source, built the way setup builds it."""
    source, name = ROOT / "capsules/documents", "documents.component.wasm"
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source)],
                           env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=900)
    if built.returncode:
        raise NoResult(f"Documents could not be built for this test: {built.stderr[-300:]}")
    shutil.copy2(source / name, home.data / "capsules/documents" / name)


def record_documents(home):
    """What setup records of an app it installs. Home prepares and opens an installed folder only with it."""
    folder = (home.data / "capsules/documents").resolve()
    named = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)],
                           capture_output=True, text=True, timeout=600, check=True).stdout.split()[-1]
    (home.data / "capsules/install-cids.json").write_text(json.dumps({str(folder): named}))


def documents(home):
    """Open Documents with a file, as Library does. Home prepares this app after a person signs in."""
    summary = home.ok("/api/apps/home/summary")
    library = home.ok("/api/apps/home/launch", {"target": "library", "query": {"home_origin": home.origin}})
    fragment = urllib.parse.parse_qs(urllib.parse.urlsplit(library["route"]).fragment)
    uri = summary["browser_state"]["localhost_root"] + "/Documents/path-03.md"
    written = home.app("/api/provider/object/write", token=fragment["home_token"][0], body={
        "uri": uri, "data": base64.b64encode(b"# Prepared\n").decode()})
    assert written.status == 200, f"the document is not saved: {written}"
    opened = home.ok("/api/apps/home/launch", {"target": "documents", "query": {"home_origin": home.origin, "uri": uri}})
    assert opened.get("launch_status") in (None, "", "launched"), f"Documents does not open: {opened}"
    return home.frame(opened["capsule_id"], "Prepared")


def one_new(home, known):
    """The one worker process that is not in `known`."""
    fresh = set(workers(home)) - set(known)
    assert len(fresh) == 1, f"one more app has {len(fresh)} more worker processes"
    return fresh.pop()


def pinned_app(home, name):
    """A new app, whose source uses the interface packages without the app library."""
    home.run("capsule", "init", name)
    project = home.folder / name
    (project / "src/lib.rs").write_text(PINNED_APP)
    home.build_app(project)
    return project / "dist/bundle"


def whole_app(home, name="notes-demo"):
    """The same app for the whole interface, which its manifest names by one digest. It has a title of its own."""
    home.run("capsule", "init", name)
    project = home.folder / name
    whole_interface(project)
    head, code = PINNED_APP.split("});", 1)
    assert "elastos:core/core@0.1.0" in head, "the first lines of the app are not where this test looks for them"
    for pinned, whole in (("elastos::ui::ui", "elastos::bus::ui"), ("elastos::core::", "elastos::bus::"),
                          (PINNED_TITLE, WHOLE_TITLE)):
        assert pinned in code, f"the app no longer has {pinned}"
        code = code.replace(pinned, whole)
    (project / "src/lib.rs").write_text('wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });' + code)
    home.build_app(project)
    return project / "dist/bundle"


# Each app shows its own title, so a screen says which program drew it.
PINNED_TITLE = "Pinned starter"
WHOLE_TITLE = "Whole starter"

PINNED_APP = '''wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2"],
    inline: "package test:pinned; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "test:pinned/app",
    generate_all,
});

use elastos::core::types::{BusError, Event};
use elastos::ui::ui::{present, Block, Button, Span};

struct Capsule;

fn screen(count: u32) -> Vec<Block> {
    vec![
        Block::Heading((1, vec![Span::Plain("PINNED_TITLE".to_string())])),
        Block::Paragraph(vec![Span::Plain(format!("Presses: {count}"))]),
        Block::Button(Button {
            action: "increment".to_string(),
            label: vec![Span::Plain("Add one".to_string())],
            grant: None,
        }),
    ]
}

impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut count = 0_u32;
        present(screen(count)).await?;
        while let Some(event) = events.next().await {
            match event {
                Event::Pressed(action) if action == "increment" => {
                    count += 1;
                    present(screen(count)).await?;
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


def recorded(home, app):
    """(status, cause) of one app, from the Runtime below the gateway that runs it."""
    coords = json.loads((home.data / "home-runtime-coords.json").read_text())

    def ask(path, body=None, token=None):
        headers = {"Content-Type": "application/json", **({"Authorization": "Bearer " + token} if token else {})}
        request = urllib.request.Request(coords["api_url"].rstrip("/") + path, headers=headers,
                                         data=None if body is None else json.dumps(body).encode())
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(request, timeout=30) as reply:
            return json.load(reply)

    token = ask("/api/auth/attach", {"secret": coords["attach_secret"], "scope": "shell"})["token"]
    row, = [row for row in ask("/api/capsules", token=token)["capsules"] if row["id"] == app]
    return row["status"], row.get("cause")


# `start()` runs `elastos gateway`, as people do.
with Case("CORE-3") as case:
    v3home.PAGES = (*v3home.PAGES, "library", "documents")
    home = case.home().install(build_documents)
    record_documents(home)
    home.start()
    home.enrol()
    accepted, cid = home.install_app(whole_app(home))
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
        with Watch(home) as early:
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
        second, screen = start(pinned)
        kept = one_new(home, (lost,))
        assert first != second, "the second launch gave the first app again"
        titles = [[title for title in (WHOLE_TITLE, PINNED_TITLE) if title in json.dumps(shown["nodes"])]
                  for shown in (last_screen, screen)]
        assert titles == [[WHOLE_TITLE], [PINNED_TITLE]], \
            f"not one app with the whole interface and then one with pinned interfaces: {titles}"
        digest = hashlib.sha256((home.data / "bin" / WORKER).read_bytes()).hexdigest()
        for pid in (lost, kept):
            assert confined(pid) is True, "an app's worker process is not confined by the operating system"
        try:
            seen = facts["look"]({"the first app": lost, "the second app": kept}, home.data, digest)
        except facts["NotSeen"] as unseen:
            raise NoResult(f"not seen: {unseen}") from unseen
        # A box by name is not enough: what each worker must not do is tried, or asked of the system, one by one.
        home.ok("/api/apps/home/state", {"layout": {"note": "the owner's own"}})
        kept_note = next((home.data / "Users").rglob("browser-state.json"))
        other_program = home.data / "capsules/documents/documents.component.wasm"
        try:
            denied = facts["refusals"]({"the first app": lost, "the second app": kept}, home.data, kept_note, other_program)
        except facts["NotSeen"] as unseen:
            raise NoResult(f"not seen: {unseen}") from unseen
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
            assert home.until(lambda: preparing.split()[0], 60), "no app was prepared after sign-in"
            quiet = lambda: not preparing.split()[1]
            assert home.until(quiet, 60), "a worker that only prepares an app goes on running"
        with Watch(home) as prepared:
            documents(home)
        compiler, running = prepared.split()
        assert not compiler and len(running) == 1, "Documents was prepared, and is compiled again when it opens"
        # The second app pins its interfaces one by one, the first names a whole contract.
        proven("each app runs in its own confined worker; killing one app's worker "
               "ends that app only, and the other app still answers a press. An app is compiled by a worker of its "
               "own that ends: at the press when it was opened too early, once for the same app, and before the press "
               "for Documents, which then starts from the prepared program. Seen: " + facts["report"](seen)
               + ("; the system says that both workers may not: " if sys.platform == "darwin" else
                  "; tried in both workers, and refused: ") + denied)
