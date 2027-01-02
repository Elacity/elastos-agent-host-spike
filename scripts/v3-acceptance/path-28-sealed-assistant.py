"""Path 28: Assistant as a sealed app, on an installed Home (ASSISTANT-1).

An older version of this Home kept conversations. Then this Home gets the release with the sealed Assistant. The owner opens it and finds every conversation, asks the
local model, reads the answer while it grows, stops one, closes the window during another and finds its whole answer
later, adds a file, renames, looks for and deletes a conversation, saves one as a file and changes the settings. Every
step is a click in a real browser, at desktop and at phone size. The app runs in a confined process of its own; Home
starts again and all is there; an empty Home says how to get a model. An app of somebody else that asks for the
conversations gets nothing without the owner's own yes.

While Home opens Assistant as a web page, this path says NOT CONNECTED. The engine and the model are those of path 14.
"""
import base64
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import urllib.error
import urllib.request

import notes_app
import v3home
from app_workers import lasting
from v3home import ROOT, Case, NoResult, NotConnected, Outside, confined, edit_manifest, one_line, script

box = script("installed-engine-box")
APP, SOURCE = "assistant", ROOT / "capsules/assistant/sealed"
RECORD = "localhost://assistant/workspace-v2"
STRANGER = "conversation-reader"
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, APP, "inbox", "system", "library")))

# What Assistant of an older version kept.
OLDER = {"schema": "elastos.assistant.workspace/v1", "if_revision": 0, "draft": "", "sessions": [
    {"id": "s-1", "title": "Paint for the kitchen", "mode": "chat", "pinned": False, "messages": [
        {"role": "user", "content": "Which white is warm?"},
        {"role": "assistant", "content": "**RAL 9010** is a warm white."}]},
    {"id": "s-2", "title": "The lamp of the tower", "mode": "chat", "pinned": False, "messages": [
        {"role": "user", "content": "How large is the glass?"},
        {"role": "assistant", "content": "Its area is $A = \\pi r^2$.\n\n"
         "| Part | What it is made of | How large |\n|---|---|---|\n| Glass | Crown glass with a green edge | 40 cm |\n\n"
         "```sh\necho 5026\n```"}]},
    {"id": "s-3", "title": "Say the word ocean.", "mode": "chat", "pinned": False, "messages": [
        {"role": "user", "content": "Say the word ocean."}, {"role": "assistant", "content": "Ocean."}]}]}


def keep_older(home):
    """The record of an older version, saved as that version saved it. Home opens its page no more, so the request goes
    out with the right of today's app."""
    sent = {"Origin": "null", "Sec-Fetch-Site": "cross-site", "Content-Type": "application/json",
            "x-elastos-home-token": home.open_app(APP)}
    request = urllib.request.Request(f"{home.origin}/api/apps/{APP}/workspace", method="PUT", headers=sent,
                                     data=json.dumps(OLDER).encode())
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(home.jar))
    try:
        with opener.open(request, timeout=60) as answer:
            assert answer.status == 200, f"the record of an older version is refused: {answer.status}"
    except urllib.error.HTTPError as why:
        raise NoResult(f"the record of an older version could not be laid out: {why.code} {one_line(why.read())}") from why


def engine(home, installed):
    """The files of path 14, which knows them by their SHA-256; add_engine checks the engine's once more."""
    inputs = Path(os.environ["V3_SAFE"]) / "inputs"
    archive = Path(os.environ.get("V3_ENGINE_ARCHIVE") or inputs / "llama-server.tar.gz")
    model = Path(os.environ.get("V3_ENGINE_MODEL") or inputs / "model.gguf")
    for file in (archive, model):
        if not file.is_file():
            raise Outside("tool", f"{file.name} is not on this machine")
    entry, facts = box.add_engine(home.data, archive, model)
    installed.update(facts)
    components = json.loads((home.data / "components.json").read_text())
    components["external"]["llama-server"] = entry
    (home.data / "components.json").write_text(json.dumps(components, sort_keys=True) + "\n")


def place_sealed(home):
    """The sealed app in the place of the page, as `ELASTOS_SEALED_ASSISTANT=1` packs it for a release."""
    source = SOURCE if SOURCE.is_dir() else SOURCE.parent  # it moves up when the page goes
    manifest = json.loads((source / "capsule.json").read_text())
    if manifest.get("execution") != "component":
        raise NotConnected("this tree has no sealed Assistant")
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source)],
                           env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=1800)
    if built.returncode:
        raise NoResult(f"the sealed Assistant could not be built for this test: {built.stderr[-300:]}")
    folder = home.data / "capsules" / APP
    if folder.exists():
        shutil.rmtree(folder)
    folder.mkdir(mode=0o755)
    shutil.copy2(source / "capsule.json", folder)
    shutil.copy2(source / manifest["entrypoint"], folder)
    shutil.copytree(source / "icons", folder / "icons")


def record_installed(home):
    """An install writes down the name of every program it put there. This test copied the files by hand."""
    folder = (home.data / "capsules" / APP).resolve()
    named = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)],
                           capture_output=True, text=True, timeout=600, check=True).stdout.split()[-1]
    rows = home.data / "capsules/install-cids.json"
    known = json.loads(rows.read_text()) if rows.is_file() else {}
    rows.write_text(json.dumps({**known, str(folder): named}))


def in_browser(home, part, about):
    """One part of the journey in a real browser. Without a browser there is no result, never a pass."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = v3home.browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody clicked in Assistant")
    key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(home.passkey.path)],
                         check=True, capture_output=True).stdout
    home.passkey.count += 1000
    owner = {"name": "Owner", "id": base64.b64encode(home.passkey.id).decode(),
             "key": base64.b64encode(key).decode(), "count": home.passkey.count}
    seen = {name: os.environ[name] for name in ("SMOKE_SCREENSHOTS",) if name in os.environ}
    done = subprocess.run([node, str(ROOT / "scripts/sealed-assistant-installed-home-browser.mjs"), home.origin, part],
                          env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"], **seen),
                          input=json.dumps({"owner": owner, **about}), capture_output=True, text=True, timeout=1200)
    home.record(home.running, f"Assistant in a browser: {part}")
    home.passkey.count += 1000
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    assert done.returncode == 0, f"{part}: {one_line(done.stderr, 1800)}"
    assert f"PASS {part}" in done.stdout, f"{part} ended without saying so: {one_line(done.stdout)}"


def is_sealed(home):
    """Home draws its screen in a page of Home's own, and the app runs in one confined process."""
    opened = home.ok("/api/apps/home/launch", {"target": APP, "query": {"home_origin": home.origin}})
    how = {name: value for name, value in opened.items() if name not in ("route", "app_token")}
    assert opened.get("launch_status") in (None, "", "launched"), f"Assistant does not start: {how} {home.last_log()}"
    if not (v3home.drawn(opened) or [None])[0] == APP:
        raise NotConnected("Assistant still opens as a web page")
    found = lasting(home)
    assert len(found) == 1, f"Assistant runs in {len(found)} worker processes, not in one of its own"
    assert confined(next(iter(found))) is True, "the process of Assistant is not confined by the operating system"
    for path in (f"/apps/{APP}/", f"/apps/{APP}/index.html", f"/apps/{APP}/assistant.js"):
        assert home.get(path).status == 404, f"the page of before still answers at {path}"


def another_app_gets_nothing(home):
    """An app that names the conversations in its manifest, and reads them without the owner's yes, hears a refusal."""
    home.run("capsule", "init", STRANGER)
    project = home.folder / STRANGER
    code = notes_app.NOTES_APP
    for name, value in (("NOTE", RECORD), ("ACTION", "get"), ("PARAMS", "{}"), ("VERSION", "reader")):
        code = code.replace(name, value)
    # The right is called read, and the call is named get.
    code = code.replace('vec!["get".to_string()]', 'vec!["read".to_string()]')
    (project / "src/lib.rs").write_text(code)
    edit_manifest(project, asks=[{"resource": RECORD, "actions": ["read"]}])
    home.build_app(project)
    accepted, cid = home.install_app(project / "dist/bundle", STRANGER)
    if not accepted:
        raise NoResult(f"the other app was not installed, so nobody asked for the conversations: {one_line(cid)}")
    launched = home.launch(cid)
    assert launched.status == 200, f"the other app does not start, so nothing is proven about it: {launched}"
    inbox, seen = home.open_app("inbox"), {"card": None, "said": ""}

    def told():
        seen["said"] = home.get(f"/api/apps/home/frame?app={launched.json['id']}").text
        assert "reader get" not in seen["said"], "an app of somebody else reads the conversations without a yes"
        if "refused:" in seen["said"]:
            return True
        summary = home.app("/api/apps/inbox/summary", token=inbox).text
        card = re.search(r'"capability-approve-request:([^"]+)"', summary)
        if card and seen["card"] is None:
            seen["card"] = card.group(1)
            answer = {"action_id": f"capability-deny-request:{seen['card']}"}
            denied = home.app("/api/apps/inbox/actions", answer, token=inbox)
            assert denied.status == 200, f"the owner's no was not taken: {denied}"
        return False

    if not home.until(told, 120):
        raise NoResult(f"the other app never said what it heard: {one_line(seen['said'])}")
    how = "until the owner answers, and nothing after a no" if seen["card"] else "and the owner is not even asked"
    return f"an app of somebody else that asks for the conversations gets nothing {how}"


with Case("ASSISTANT-1") as case:
    with case.check("ASSISTANT-1") as proven:
        installed = {}
        try:
            home = case.home().install(edit=lambda new: engine(new, installed))
        except box.BoxError as wrong:
            raise NoResult(wrong) from wrong
        home.start()
        home.enrol()
        keep_older(home)
        home.stop()

        # The same Home gets the release with the sealed app, as an update brings it.
        place_sealed(home)
        home.sign_release()
        record_installed(home)
        home.start()
        is_sealed(home)
        about = {"model": "Engine box"}
        for part in ("find everything", "ask and stop", "goes on when closed", "files and long texts", "keep order",
                     "settings", "nothing is lost", "every day", "on a phone"):
            in_browser(home, part, about)

        # It stays so after a new start of Home, and the page of before does not come back.
        home.stop()
        home.start()
        is_sealed(home)
        in_browser(home, "after a new start", about)
        refused = another_app_gets_nothing(home)

        empty = case.home("empty").install(edit=place_sealed)
        record_installed(empty)
        home.stop()
        empty.start()
        empty.enrol()
        in_browser(empty, "an empty Home", {"models_here": empty.runs_models()})
        proven("on an installed Home Assistant is a sealed app in a confined process of its own. With clicks at desktop and phone "
               "size the owner finds every conversation of the version before, asks the local model, reads the answer as it "
               "grows, stops one, finds one whole that went on while the window was closed, adds a file and a long text, "
               "renames, looks for, saves and deletes conversations and changes the settings; all is there after a new "
               f"start; an empty Home says how to get a model; {refused}")
