#!/usr/bin/env python3
"""KIT-1: the kit an app is made of, with the installed `elastos` only.

A new project uses the app library in its own lib/ folder. An app with every kind of block is drawn as Home draws it and
answers every input; an app with a part of its own runs it; an older copy of the library is named and renewed, and one
that somebody changed is left alone. in_home() uses the same app in an installed Home; path 15 calls it with people who
have opened the app there. On its own, with one program, its app worker and bundle-cid in one folder:

  python3 scripts/v3-acceptance/kit_journey.py path/to/elastos

It exits 1 unless all of it works. The machine needs Rust with the wasm32-unknown-unknown target.
"""
import hashlib
import json
import shutil
import subprocess
from pathlib import Path

import app_interfaces
import app_journey

HERE = Path(__file__).resolve().parent
KINDS = ("heading paragraph code quote list rule table card status_badge toggle select tabs modal-confirm composer").split()
# What a person can do, as Home's page sends it, and what the app then shows.
INPUTS = (("press", "nested", {}, "asked, refused"),
          ("submit", "note", {"text": "a\tb"}, 'TextSubmitted { action: \\"note\\", text: \\"a\\\\tb\\" }'),
          ("submit", "note", {"text": "n" * 1000}, "n" * 200),  # as long as a note can be
          ("change", "alerts", {"value": True}, "ToggleChanged"),
          ("change", "mode", {"value": "loud"}, "SelectChanged"),
          ("press", "second", {}, 'TabSelected(\\"second\\")'),
          ("press", "remove", {}, 'Confirmed(\\"remove\\")'))


def sign_and_open(program, project, *build):
    program.run(project, "capsule", "build", *build)
    program.run(project, "capsule", "sign")
    return app_journey.Preview(program, project)


def session(shown):
    meta = json.loads(shown.ask("/api/dev/meta", sec_fetch_site="same-origin")[1])
    return meta["capsule_id"], meta["csrf_token"]


def native_tests(program, crate, test):
    """The tests that come with a new project run on this computer, without Home."""
    done = subprocess.run(["cargo", "test", "--locked"], cwd=crate, env=program.env, capture_output=True, text=True)
    assert done.returncode == 0, f"`cargo test` fails in {crate.name}: {app_journey.one_line(done.stderr)}"
    assert f"{test} ... ok" in done.stdout, f"`cargo test` in {crate.name} did not run {test}: {done.stdout}"


def changed(frame):
    """The app keeps what a person changed: the switch is on and the choice is the new one."""
    state = {node["action"]: node for node in frame["nodes"] if node["kind"] in ("toggle", "select")}
    return state["alerts"]["checked"] is True and state["mode"]["selected"] == "loud"


def make_every_block(program, folder):
    program.run(folder, "capsule", "init", "every-block")
    project = folder / "every-block"
    manifest = (project / "Cargo.toml").read_text()
    assert 'path = "lib/elastos-capsule-os"' in manifest and ".." not in manifest, "the project needs more than its own folder"
    source = (project / "src/lib.rs").read_text()
    assert "export_app!" in source and "wit_bindgen" not in source, "the starter writes its own bindings"
    native_tests(program, project, "a_press_adds_one")
    (project / "src/lib.rs").write_text((HERE / "kit_every_block.rs").read_text())
    return project


def every_block(program, folder):
    with sign_and_open(program, make_every_block(program, folder)) as shown:
        app, token = session(shown)
        # The app draws again as soon as it hears that it was opened. A press on the screen before that is one too late.
        frame = shown.screen("Every block", "Opened")
        kinds = [node["kind"] for node in frame["nodes"]]
        assert set(KINDS) == set(kinds), f"kinds that differ: {set(KINDS) ^ set(kinds)}"
        for kind, action, more, seen in INPUTS:
            status = shown.send(kind, app, frame["revision"], action, token, **more)
            assert status == 204, f"{action} was answered with {status}"
            frame = shown.screen(seen, after=frame["revision"])
        assert changed(frame), "the app forgot what was changed"
        shown.stop()


def in_home(people):
    """The app with every block in an installed Home. `people` are (window, app) pairs: a signed-in window of that Home,
    and the id of the app that this person opened. Each person has an app of their own, so nothing that one does shows
    up for the next."""
    routes = {"press": "/api/apps/home/press", "submit": "/api/apps/home/frame/submit", "change": "/api/apps/home/frame/change"}
    for window, app in people:
        frame = window.frame(app, "Opened")  # as above
        assert "Every block" in json.dumps(frame), "Home shows another app"
        assert not changed(frame) and "Submitted" not in json.dumps(frame), "a person sees what somebody else did in the app"
        assert set(KINDS) == {node["kind"] for node in frame["nodes"]}, "Home does not show every kind of block"
        for kind, action, more, seen in INPUTS:
            asked = dict(app=app, revision=frame["revision"], action=action, **more)
            reply = window.post(routes[kind], asked)
            assert reply.status == (204 if kind == "press" else 200), f"{action} was answered with {reply}"
            after = window.frame(app, seen)
            assert after["revision"] > frame["revision"], f"{action} brought no new screen"
            # The screen of before is over: the same request again is stale and does nothing.
            again = window.post(routes[kind], asked)
            assert again.status == 409, f"{action} for an earlier screen was answered with {again}"
            frame = window.frame(app, seen)
            assert frame["revision"] == after["revision"], f"{action} for an earlier screen changed the app"
        assert changed(frame), "the app forgot what was changed"


def own_record(program):
    """The signed record that a program or a part carries as its last section, and the bytes without that section."""
    name, at = b"elastos.module.v1", 8
    while at < len(program):
        start, size, shift, at = at, 0, 0, at + 1
        while True:
            byte, at = program[at], at + 1
            size, shift = size | (byte & 0x7F) << shift, shift + 7
            if byte < 0x80:
                break
        if program[start] == 0 and program[at] == len(name) and program[at + 1:at + 1 + len(name)] == name:
            return json.loads(program[at + 1 + len(name):at + size]), program[:start] + program[at + size:]
        at += size
    raise AssertionError("it carries no signed record")


def with_part(program, folder):
    program.run(folder, "capsule", "init", "with-part", "--with-part")
    project = folder / "with-part"
    native_tests(program, project, "a_text_goes_to_the_part_and_its_answer_is_shown")
    native_tests(program, project / "parts/words", "it_counts_words")
    # The same three commands as for any app: nobody passes a key or copies a file.
    with sign_and_open(program, project) as shown:
        app, token = session(shown)
        first = shown.screen("Starter")
        assert shown.send("submit", app, first["revision"], "ask", token, text="hello there") == 204
        second = shown.screen("The part read 2 words: ", "hello there", after=first["revision"])
        # As much as a person can send at once.
        longest = "word " * 200
        assert shown.send("submit", app, second["revision"], "ask", token, text=longest) == 204
        shown.screen("The part read 200 words: ", longest, after=second["revision"])
        shown.stop()
    bundle = project / "dist/bundle"
    assert (bundle / "modules/words.wasm").is_file(), "the part is not in the app"
    signed = (bundle / "modules/words.wasm").read_bytes()
    record, bare = own_record(signed)
    app_record, _ = own_record(next(bundle.glob("*.wasm")).read_bytes())
    assert record["name"] == "words" and record["module_sha256"] == hashlib.sha256(bare).hexdigest() \
        and record["creator_did"] == app_record["creator_did"], f"the part does not carry its maker's signature: {record}"
    assert app_record["dependencies"] == [{"name": "words", "sha256": hashlib.sha256(signed).hexdigest()}], \
        f"the app's list does not name the signed part: {app_record}"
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
    # A part that is ready keeps the same rule.
    (project / "modules").mkdir()
    ready = project / "modules/ready.wasm"
    ready.write_bytes(b"\0asm\1\0\0\0")
    code, _, err = program.command(project, "capsule", "build", "--replace")
    assert code != 0 and "the part ready" in err, f"a ready part without memory, alloc and run was signed: {err}"
    ready.write_bytes(signed)
    code, _, err = program.command(project, "capsule", "build", "--replace")
    assert code != 0 and "the part ready has a signature already" in err, f"a part that was signed as another one: {err}"
    ready.write_bytes(bare)
    program.run(project, "capsule", "build", "--replace")
    # Nobody signs an app whose part is gone or changed: Home would refuse it.
    part = bundle / "modules/ready.wasm"
    whole = part.read_bytes()
    part.unlink()
    for file, why in ((None, "is missing"), (whole + b"\0\2\1x", "was changed")):
        if file:
            part.write_bytes(file)
        code, _, err = program.command(project, "capsule", "sign")
        assert code != 0 and '"ready"' in err and why in err, f"`capsule sign` and a part that {why}: {err}"
    (project / "dist/bundle").rename(project / "dist/spoiled")
    ready.unlink()
    (project / "modules").rmdir()
    program.run(project, "capsule", "build")
    return project


PASS = app_interfaces.PASS


def renew(program, project):
    """An older copy of the library: build names it, renew replaces it, and a changed copy stays."""
    lib, version = project / "lib/elastos-frame-rules/src/lib.rs", project / "lib/VERSION"
    wit, manifest = project / "wit/core-0.1/package.wit", project / "capsule.json"
    now = {path: path.read_bytes() for path in (lib, version, wit, manifest, project / PASS[1] / "src/lib.rs")}
    said = version.read_text()
    assert said.startswith("elastos ") and "elastos capsule renew" in said, said

    def hint(err):
        assert "elastos 1.0" in err and "elastos capsule renew" in err, f"build does not name the older copy: {err}"

    lib.write_bytes(now[lib] + b"// earlier\n")
    app_interfaces.write_version(project, "elastos 1.0")
    earlier = version.read_text()
    code, _, err = program.command(project, "capsule", "build", "--replace")
    hint(err)
    assert code == 0, f"an app with an older library does not build: {err}"
    for path, mine in ((lib, now[lib] + b"// mine\n"), (version, earlier.encode() + b"my note\n"),
                       (version, earlier.replace("elastos 1.0", "elastos 1.0 my note", 1).encode())):
        before = path.read_bytes()
        path.write_bytes(mine)
        code, _, err = program.command(project, "capsule", "renew")
        assert code != 0 and "changed by hand" in err, f"renew did not refuse a changed {path.name}"
        assert path.read_bytes() == mine, f"renew took a change to {path.name} away"
        path.write_bytes(before)
    # An older interface too, as after an update of elastos: the build stops, and says what helps.
    wit.write_bytes(now[wit] + b"// earlier\n")
    pins = [hashlib.sha256(text).hexdigest().encode() for text in (now[wit], wit.read_bytes())]
    manifest.write_bytes(now[manifest].replace(*pins))
    app_interfaces.write_version(project, "elastos 1.0")
    code, _, err = program.command(project, "capsule", "build", "--replace")
    hint(err)
    assert code != 0, "an app with an older interface was built"
    program.run(project, "capsule", "renew")
    for path, text in now.items():
        assert path.read_bytes() == text, f"renew did not bring this program's {path.name}"
    # A project of a test version of 3.0, with one file for all interfaces and one digest: renew gives it the packages
    # and names the ones it uses.
    for folder in PASS:
        shutil.rmtree(project / folder)
    whole = app_interfaces.whole_interface(project)
    program.run(project, "capsule", "renew")
    for path, text in now.items():
        assert path.read_bytes() == text, f"renew did not bring this program's {path.name} to an older project"
    assert not whole.exists(), "two kinds of interface"
    program.run(project, "capsule", "build", "--replace")


def journey(program, folder, _data):
    every_block(program, folder)
    renew(program, with_part(program, folder))


def main():
    took = app_journey.on_its_own(journey)
    print(f"kit journey PASS in {took:.0f} s: the library in the project, every block and input, a part, and renewing")


if __name__ == "__main__":
    main()
