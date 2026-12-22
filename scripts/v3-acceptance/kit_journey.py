#!/usr/bin/env python3
"""KIT-1: the kit an app is made of, with the installed `elastos` only.

A new project uses the app library in its own lib/ folder. An app with every kind of block is drawn as Home draws it and
answers every input; an app with a part of its own runs it; an older copy of the library is named and renewed, and one
that somebody changed is left alone. On its own, with nothing but one program:

  python3 scripts/v3-acceptance/kit_journey.py path/to/elastos

It exits 1 unless all of it works. The machine needs Rust with the wasm32-unknown-unknown target.
"""
import hashlib
import json
import subprocess
import sys
from pathlib import Path

import app_journey

HERE = Path(__file__).resolve().parent
KINDS = ("heading paragraph code quote list rule table card status_badge toggle select tabs modal-confirm composer").split()


def sign_and_open(program, project, *build):
    program.run(project, "capsule", "build", *build)
    program.run(project, "capsule", "sign")
    return app_journey.Preview(program, project)


def session(shown):
    meta = json.loads(shown.ask("/api/dev/meta", sec_fetch_site="same-origin")[1])
    return meta["capsule_id"], meta["csrf_token"]


def every_block(program, folder):
    program.run(folder, "capsule", "init", "every-block")
    project = folder / "every-block"
    manifest = (project / "Cargo.toml").read_text()
    assert 'path = "lib/elastos-capsule-os"' in manifest and ".." not in manifest, "the project needs more than its own folder"
    source = (project / "src/lib.rs").read_text()
    assert "export_app!" in source and "wit_bindgen" not in source, "the starter writes its own bindings"
    (project / "src/lib.rs").write_text((HERE / "kit_every_block.rs").read_text())
    with sign_and_open(program, project) as shown:
        app, token = session(shown)
        frame = shown.screen("Every block")
        kinds = [node["kind"] for node in frame["nodes"]]
        assert set(KINDS) == set(kinds), f"kinds that differ: {set(KINDS) ^ set(kinds)}"
        for kind, action, more, seen in (
                ("press", "nested", {}, "asked, refused"),
                ("submit", "note", {"text": "a\tb"}, 'TextSubmitted { action: \\"note\\", text: \\"a\\\\tb\\" }'),
                ("change", "alerts", {"value": True}, "ToggleChanged"),
                ("change", "mode", {"value": "loud"}, "SelectChanged"),
                ("press", "second", {}, 'TabSelected(\\"second\\")'),
                ("press", "remove", {}, 'Confirmed(\\"remove\\")')):
            status = shown.send(kind, app, frame["revision"], action, token, **more)
            assert status == 204, f"{action} was answered with {status}"
            frame = shown.screen(seen, after=frame["revision"])
        state = {node["action"]: node for node in frame["nodes"] if node["kind"] in ("toggle", "select")}
        assert state["alerts"]["checked"] is True and state["mode"]["selected"] == "loud", state
        shown.stop()
    return project


def with_part(program, folder):
    program.run(folder, "capsule", "init", "with-part", "--with-part")
    project = folder / "with-part"
    # The same three commands as for any app: nobody passes a key or copies a file.
    with sign_and_open(program, project) as shown:
        app, token = session(shown)
        first = shown.screen("Starter")
        assert shown.send("submit", app, first["revision"], "ask", token, text="hello there") == 204
        shown.screen("The part read 2 words: hello there", after=first["revision"])
        shown.stop()
    bundle = project / "dist/bundle"
    assert (bundle / "modules/words.wasm").is_file(), "the part is not in the app"
    assert not (project / "modules").exists(), "the build wrote into the project"
    # A part that breaks the rule, or does not compile, stops the build, by name.
    source = project / "parts/words/src/lib.rs"
    good = source.read_text()
    for wrong, why in (('\nextern "C" { fn outside(); }\n#[no_mangle]\npub extern "C" fn call() { unsafe { outside() } }\n', "imports"),
                       ("\nfn half(\n", "build failed")):
        source.write_text(good + wrong)
        code, _, err = program.command(project, "capsule", "build", "--replace")
        # The tool's own last words, after everything the compiler said.
        said = err[err.rindex("Error:"):] if "Error:" in err else ""
        assert code != 0 and "the part words" in said and why in said, app_journey.one_line(err)
    source.write_text(good)
    return project


def renew(program, project):
    """An older copy of the library: build names it, renew replaces it, and a changed copy stays."""
    lib, version = project / "lib/elastos-frame-rules/src/lib.rs", project / "lib/VERSION"
    said = version.read_text()
    assert said.startswith("elastos ") and "elastos capsule renew" in said, said
    current = lib.read_bytes()
    lib.write_bytes(current + b"// earlier\n")
    paths = sorted(str(path.relative_to(project)) for folder in ("elastos-capsule-os", "elastos-frame-rules")
                   for path in (project / "lib" / folder).rglob("*") if path.is_file()) + ["wit/elastos-bus-v2.wit"]
    digest = hashlib.sha256()
    for path in paths:
        digest.update(path.encode() + b"\0" + hashlib.sha256((project / path).read_bytes()).digest())
    version.write_text(f"elastos 1.0\n{digest.hexdigest()}\n")
    _, _, err = program.command(project, "capsule", "build", "--replace")
    assert "elastos 1.0" in err and "elastos capsule renew" in err, f"build does not name the older copy: {err}"
    lib.write_bytes(current + b"// mine\n")
    code, _, err = program.command(project, "capsule", "renew")
    assert code != 0 and "changed by hand" in err, "renew did not refuse a changed copy"
    assert lib.read_bytes().endswith(b"// mine\n"), "renew took a change away"
    lib.write_bytes(current + b"// earlier\n")
    program.run(project, "capsule", "renew")
    assert lib.read_bytes() == current and version.read_text() == said, "renew did not bring this program's copy"
    program.run(project, "capsule", "build", "--replace")


def journey(program, folder, _data):
    every_block(program, folder)
    renew(program, with_part(program, folder))
    # The first thing a developer may do with either starter: its own test, without Home.
    for project in ("every-block", "with-part"):
        done = subprocess.run(["cargo", "test", "--locked", "--quiet"], cwd=folder / project, env=program.env,
                              capture_output=True, text=True)
        assert done.returncode == 0, f"`cargo test` fails in {project}: {app_journey.one_line(done.stderr)}"


def main(source):
    took = app_journey.with_new_developer(source, journey)
    print(f"kit journey PASS in {took:.0f} s: the library in the project, every block and input, a part, and renewing")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    main(Path(sys.argv[1]).resolve(strict=True))
