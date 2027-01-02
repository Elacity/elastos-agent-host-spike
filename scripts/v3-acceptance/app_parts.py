#!/usr/bin/env python3
"""KIT-2 on an installed Home: an app runs its signed part, and a wrong part is refused by name.

The example examples/app-parts is built, signed, installed and opened with the installed program only, by an
owner with a passkey. `prove` is one row of the v3 table: path-02 calls it. On its own:

  V3_BIN=<folder with the release programs> python3 scripts/v3-acceptance/app_parts.py

It exits 1 unless the check passes. The installed Home comes from v3home.py in this folder; V3_HARNESS names
the folder that holds it when that is another checkout.
"""
import contextlib
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(os.environ.get("V3_TREE") or Path(__file__).resolve().parents[2])  # as in v3home.py
PART = "modules/greeting.wasm"
REFUSED = 'the app\'s part "greeting" '


def make_project(home, name="app-parts", edits=()):
    """The example as a developer gets it, with its part compiled beside it. `edits` change its source first."""
    project = home.folder / name
    shutil.copytree(ROOT / "examples/app-parts", project,
                    ignore=shutil.ignore_patterns("target", "modules", "dist"))
    cargo = project / "Cargo.toml"
    cargo.write_text(cargo.read_text().replace("../../elastos/", f"{ROOT}/elastos/"))
    for path, old, new in edits:
        source = (project / path).read_text()
        assert source.count(old) == 1, f"{path} no longer has the line this test changes"
        (project / path).write_text(source.replace(old, new))
    make_part(home, project)
    return project


def named_app(name):
    """An app of its own: Home closes an open app when another version of the same app starts."""
    return "capsule.json", '"name": "parts-demo"', f'"name": "{name}"'


def make_part(home, project):
    done = subprocess.run(["cargo", "build", "--locked", "--release", "--target", "wasm32-unknown-unknown",
                           "--manifest-path", str(project / "part/Cargo.toml"),
                           "--target-dir", str(home.folder / "part-target")],
                          env=home.env, capture_output=True, text=True)
    assert done.returncode == 0, done.stderr
    (project / "modules").mkdir(exist_ok=True)
    shutil.copyfile(home.folder / "part-target/wasm32-unknown-unknown/release/greeting.wasm", project / PART)


def build(home, project, key):
    shutil.rmtree(project / "dist", ignore_errors=True)
    home.run("capsule", "build", project, "--sign-key-file", key, timeout=900)
    return project / "dist/bundle"


def copy(home, bundle, name):
    folder = home.folder / name / "bundle"
    shutil.copytree(bundle, folder)
    return folder


def flip(path):
    path.chmod(0o644)
    data = bytearray(path.read_bytes())
    data[-1] ^= 1
    path.write_bytes(data)


def sign_part(home, path, key):
    """Give a part its own record, signed by `key`, with `elastos sign-payload`."""
    def sign(payload):
        return json.loads(home.run("sign-payload", "--domain", "elastos.module.v1", "--key", key, stdin=payload))
    module = path.read_bytes()
    record = {"creator_did": sign(b"who")["signer_did"], "dependencies": [],
              "module_sha256": hashlib.sha256(module).hexdigest(), "name": "greeting", "schema": "elastos.module.v1"}
    compact = {"separators": (",", ":"), "sort_keys": True}
    record["signature"] = sign(json.dumps(record, **compact).encode())["signature"]
    # The signature is the last field, after the sorted ones.
    text = json.dumps(record, separators=(",", ":")).encode()
    name = b"elastos.module.v1"
    body = bytes([len(name)]) + name + text
    path.write_bytes(module + b"\0" + bytes([len(body) & 0x7f | 0x80, len(body) >> 7]) + body)


# The app hands its own loader wrong files. Home delivered the right ones, so only the check inside the app
# can refuse these, and the screen shows what it said.
LOADER_TRIAL = ("src/lib.rs", "        let part = checked_part(modules::inputs()?)?;\n", """
        let mut said = String::new();
        for harm in 0..4 {
            let mut given = modules::inputs()?;
            match harm {
                0 => {}
                1 => *given.dependencies[0].bytes.last_mut().unwrap() ^= 1,
                2 => given.dependencies.clear(),
                _ => given.dependencies.push(modules::ModuleInput { name: "rogue".into(), bytes: vec![0] }),
            }
            match checked_part(given) {
                Ok(_) => said += "accepted; ",
                Err(BusError::Denied(why)) => said += &format!("{why}; "),
                Err(_) => said += "other error; ",
            }
        }
        let part: Vec<u8> = vec![];
        if true {
            present(screen(&said)).await?;
            while events.next().await.is_some() {}
            return Ok(());
        }
""")
LOADER_SAID = ("accepted; dependency hash mismatch: greeting; missing dependency: greeting; "
               "extra dependency: rogue; ")
# A part that never answers when the words begin with z.
ENDLESS = ("part/src/lib.rs", "    output[..PREFIX.len()].copy_from_slice(PREFIX);\n", """
    if input[0] == b'z' {
        let mut turn = 0u8;
        loop {
            turn = turn.wrapping_add(1);
            unsafe { core::ptr::write_volatile(&mut output[end], turn) };
        }
    }
    output[..PREFIX.len()].copy_from_slice(PREFIX);
""")

ENDLESS_SAID = "the app ended: denied: the part used up the computing time its app could lend: greeting"


def shown(home, app):
    """The text of the app's paragraph, however many spans hold it."""
    nodes = home.frame(app)["nodes"]
    return "".join(span["text"] for node in nodes if node.get("kind") == "paragraph" for span in node["spans"])


def ask(home, app, text):
    """Type `text` into the app as a person does, and wait until it shows its part's answer to it."""
    revision = home.frame(app)["revision"]
    reply = home.post("/api/apps/home/frame/submit", {"app": app, "action": "ask", "text": text, "revision": revision})
    assert reply.status in (200, 204), f"writing to the app answered {reply}"
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if shown(home, app) == "The part read: " + text:
            return
        time.sleep(0.2)
    raise AssertionError(f"the app did not show the answer to {len(text)} letters: {shown(home, app)[:120]}")


def named(answer, words):
    """The refusal says which part and why, in words, without a program's own notation."""
    text = str(answer)
    assert REFUSED + words in text.replace("\\", ""), f"the refusal does not say so: {text}"
    assert "Denied(" not in text and "Err(" not in text, text


def not_signed(home, folder):
    """Why `sign-bundle` does not sign this app. It leaves no signature behind."""
    out = folder.parent / "bundle.sig.json"
    out.unlink(missing_ok=True)
    code, _, why = home.command("sign-bundle", folder, "--out", out)
    assert code != 0 and not out.exists(), "an app that Home refuses was signed"
    return why


def sign_by_hand(home, folder, key):
    """A right signature over the wrong app, as somebody with a tool of their own could make: (cid, signature file)."""
    cid = json.loads(home.run("stage-bundle", folder))["cid"]  # without a signature it only names the folder
    made = json.loads(home.run("sign-payload", "--domain", "elastos.capsule.bundle.v1", "--key", key, stdin=cid.encode()))
    out = folder.parent / "bundle.sig.json"
    out.write_text(json.dumps(dict(made, schema="elastos.capsule.bundle-signature/v1", cid=cid)))
    return cid, out


def prove(home, proven):
    """The whole journey in a Home that is running and has an owner."""
    from page_clicks import click_through

    key = re.search(r"^publisher key: (.+)$", home.run("keys", "publisher"), re.M).group(1)
    project = make_project(home)
    bundle = build(home, project, key)
    signed, signature = home.sign(bundle)
    if signed["signer_did"] not in home.trusted:
        home.trust_publisher(signed, "parts-demo")

    # Wrong parts are refused when the app is installed.
    changed = copy(home, bundle, "parts-changed")
    flip(changed / PART)
    missing = copy(home, bundle, "parts-missing")
    (missing / PART).unlink()
    for folder, words in ((changed, "was changed after the app was signed"), (missing, "is missing")):
        accepted, why = home.stage(folder, signature)
        assert not accepted, f"installed although its part {words}"
        named(why, words)
        # The publisher cannot sign over it either: the app's own record still pins the part.
        named(not_signed(home, folder), words)

    # A part another publisher signed, pinned and shipped by this one.
    stranger = home.folder / "stranger.key"
    stranger.write_text(os.urandom(32).hex())
    stranger.chmod(0o600)
    lent = make_project(home, "lent", [named_app("parts-lent")])
    sign_part(home, lent / PART, stranger)
    code, _, why = home.command("capsule", "build", lent, "--sign-key-file", key, timeout=900)
    assert code != 0 and "the part greeting has a signature already" in why, f"the build does not name the stranger's part: {why}"
    # With its maker's name in the app's manifest it is that maker's part. The person reads that before they install the app.
    maker = json.loads(home.run("sign-payload", "--domain", "elastos.module.v1", "--key", stranger, stdin=b"who"))["signer_did"]
    manifest = json.loads((lent / "capsule.json").read_text())
    (lent / "capsule.json").write_text(json.dumps(dict(manifest, part_makers={"greeting": maker}), indent=2) + "\n")
    theirs = build(home, lent, key)
    accepted, their_cid = home.stage(theirs, home.sign(theirs)[1])
    assert accepted, f"an app that names the maker of its part was refused: {their_cid}"
    opened = home.launch(their_cid)
    assert opened.status == 200, f"the app with another maker's part does not start: {opened}"
    home.frame(opened.json["id"], "The part read: hello")
    # The same app without the name, as somebody with a tool of their own could make it.
    lent = copy(home, theirs, "parts-lent-unnamed")
    (lent / "capsule.json").chmod(0o644)
    card = json.loads((lent / "capsule.json").read_text())
    del card["part_makers"]
    (lent / "capsule.json").write_text(json.dumps(card))
    named(not_signed(home, lent), "was signed by someone else")
    accepted, why = home.stage(lent, sign_by_hand(home, lent, key)[1])
    assert not accepted, "an app with a part signed by someone else was installed"
    named(why, "was signed by someone else")

    # A false signature in the record inside the app's own program. The bundle around it is signed again
    # and correctly, so only the record can stop it. Nothing of it may stay in the store.
    forged = copy(home, bundle, "parts-forged")
    program = forged / "parts-demo.component.wasm"
    data = program.read_bytes()
    begin = data.rindex(b'"signature":"') + len(b'"signature":"')
    program.chmod(0o644)
    program.write_bytes(data[:begin] + b"0" * 128 + data[begin + 128:])
    why = not_signed(home, forged)
    assert "does not verify" in why, f"signing refused the forged app for another reason: {why}"
    forged_cid, proof = sign_by_hand(home, forged, key)
    assert forged_cid != signed["cid"], "the forged app kept its name"
    accepted, why = home.stage(forged, proof)
    assert not accepted, "an app with a false signature in its own record was installed"
    assert "bundle_record_unparsed: bad signature in elastos.module.v1" in why, why
    store = home.data / "capsules/by-cid"
    left = [path.name for path in store.glob(forged_cid + "*")]
    assert not left, f"a refused app left files behind: {left}"

    # The signed app installs, opens, and shows what its part answered.
    accepted, cid = home.stage(bundle, signature)
    assert accepted and cid == signed["cid"], f"the signed app was refused: {cid}"
    opened = home.launch(cid)
    assert opened.status == 200, f"the app does not start: {opened}"
    app = opened.json["id"]
    home.frame(app, "The part read: hello")
    ask(home, app, "good morning")
    # As much as a person can send, and letters of every size, quotes, a tab and a new line.
    ask(home, app, ("long words " * 100)[:1000])
    ask(home, app, "\u00e9 \u4e2d \U0001f600 \"quoted\" <b>\tnext\nline")
    ask(home, app, "still here")

    # The loader inside the app checks for itself.
    trial = build(home, make_project(home, "loader", [LOADER_TRIAL, named_app("parts-loader")]), key)
    accepted, trial_cid = home.install_app(trial)
    assert accepted, f"the loader trial was refused: {trial_cid}"
    opened = home.launch(trial_cid)
    assert opened.status == 200, f"the loader trial does not start: {opened}"
    said = shown(home, opened.json["id"])
    assert said == LOADER_SAID, f"the app's own loader said: {said}"

    # A part that never answers ends its own app, and the owner reads why in System. The other app goes on.
    accepted, endless = home.install_app(build(home, make_project(home, "endless", [ENDLESS, named_app("parts-endless")]), key))
    assert accepted, f"the endless app was refused: {endless}"
    opened = home.launch(endless)
    assert opened.status == 200, f"the endless app does not start: {opened}"
    victim = opened.json["id"]
    screen = home.frame(victim, "The part read: hello")
    reply = home.post("/api/apps/home/frame/submit", {"app": victim, "action": "ask", "text": "zzz",
                                                      "revision": screen["revision"]})
    assert reply.status in (200, 204), f"writing to the endless app answered {reply}"
    deadline, stopped = time.monotonic() + 30, []
    while not stopped:
        assert time.monotonic() < deadline, "System did not say within 30 seconds that the endless app was stopped"
        time.sleep(0.2)
        system = home.app("/api/apps/system/summary")
        assert system.status == 200, f"System answered {system}"
        stopped = [event["summary"] for event in system.json["runtime_log"]["events"]
                   if event["summary"].startswith(f"Stopped {victim}")]
    assert len(stopped) == 1 and stopped[0].endswith(ENDLESS_SAID), f"System gives another reason: {stopped}"
    assert not home.ok(f"/api/apps/home/frame?app={victim}")["nodes"], "the stopped app still has a screen"
    ask(home, app, "after the endless one")

    # The installed copy is checked again at each start.
    slot = home.data / "capsules/by-cid" / cid
    saved = (slot / PART).read_bytes()
    flip(slot / PART)
    refused = home.launch(cid)
    assert refused.status == 400, f"started with a changed part: {refused}"
    named(refused.text, "was changed after the app was signed")
    (slot / PART).unlink()
    refused = home.launch(cid)
    assert refused.status == 400, f"started without its part: {refused}"
    named(refused.text, "is missing")
    (slot / PART).write_bytes(saved)
    again = home.launch(cid)
    assert again.status == 200, f"the repaired app does not start: {again}"
    assert again.json["id"] != app, "Home showed the app that was already open instead of starting it again"
    home.frame(again.json["id"], "The part read: hello")
    ask(home, again.json["id"], "after the repair")

    # End the developer's run so the launcher has to start the installed copy.
    home.come_again()
    home.add_app(bundle, cid)
    try:
        flip(slot / PART)
        click_through(home, "app-parts-installed-home-browser.mjs", 1, slot / PART, bundle / PART)
    finally:
        if not (slot / PART).is_file() or (slot / PART).read_bytes() != saved:
            (slot / PART).write_bytes(saved)
    assert home.get("/healthz").status == 200, "Home stopped answering"
    proven("an app ran its signed part and showed long and foreign text; the check inside the app refused wrong files "
           "by itself; Home's launcher named the changed and missing part and the repaired app answered again; "
           "a stranger's part was refused by name; a part of another "
           "maker ran once the app named that maker; a false signature in the app's "
           "own record was refused and left nothing behind; a part that never ends stopped only its own app, and System says why")


def main():
    sys.path.insert(0, os.environ.get("V3_HARNESS", str(Path(__file__).resolve().parent)))
    os.environ.setdefault("V3_TREE", str(ROOT))
    # Not in /tmp: the release signer refuses a folder that other users can write above.
    base = Path.home() / ".cache/elastos-app-parts"
    base.mkdir(mode=0o700, parents=True, exist_ok=True)
    passed = []
    with contextlib.ExitStack() as stack:
        for name in ("V3_WORK", "V3_SAFE"):
            if name not in os.environ:
                os.environ[name] = stack.enter_context(tempfile.TemporaryDirectory(dir=base))
        try:
            from v3home import Case
            from run import browser_module, node_program
        except ModuleNotFoundError:
            sys.exit("v3home.py is not here; name the folder that holds it in V3_HARNESS")
        for name, found in (("V3_NODE", node_program()), ("ELASTOS_PLAYWRIGHT_MODULE", browser_module(ROOT))):
            if found:
                os.environ[name] = found
        with Case("KIT-2") as case:
            home = case.home().install().start()
            home.enrol()
            with case.check("KIT-2") as proven:
                prove(home, lambda why: (proven(why), passed.append(why)))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
