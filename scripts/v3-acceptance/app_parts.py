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
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PART = "modules/greeting.wasm"
REFUSED = 'the app\'s part "greeting" '


def make_project(home, name="app-parts"):
    """The example as a developer gets it, with its part compiled beside it."""
    project = home.folder / name
    shutil.copytree(ROOT / "examples/app-parts", project,
                    ignore=shutil.ignore_patterns("target", "modules", "dist"))
    cargo = project / "Cargo.toml"
    cargo.write_text(cargo.read_text().replace("../../elastos/", f"{ROOT}/elastos/"))
    make_part(home, project)
    return project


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


def named(answer, words):
    """The refusal says which part and why, in words, without a program's own notation."""
    text = str(answer)
    assert REFUSED + words in text.replace("\\", ""), f"the refusal does not say so: {text}"
    assert "Denied(" not in text and "Err(" not in text, text


def prove(home, proven):
    """The whole journey in a Home that is running and has an owner."""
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
        accepted, why = home.install_app(folder)
        assert not accepted, f"signed again and installed although its part {words}"
        named(why, words)

    # A part another publisher signed, pinned and shipped by this one.
    stranger = home.folder / "stranger.key"
    stranger.write_text(os.urandom(32).hex())
    stranger.chmod(0o600)
    lent = make_project(home, "lent")
    sign_part(home, lent / PART, stranger)
    accepted, why = home.install_app(build(home, lent, key))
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
    signed_again, proof = home.sign(forged)
    assert signed_again["cid"] != signed["cid"], "the forged app kept its name"
    accepted, why = home.stage(forged, proof)
    assert not accepted, "an app with a false signature in its own record was installed"
    assert "bundle_record_unparsed: bad signature in elastos.module.v1" in why, why
    store = home.data / "capsules/by-cid"
    left = [path.name for path in store.glob(signed_again["cid"] + "*")]
    assert not left, f"a refused app left files behind: {left}"

    # The signed app installs, opens, and shows what its part answered.
    accepted, cid = home.stage(bundle, signature)
    assert accepted and cid == signed["cid"], f"the signed app was refused: {cid}"
    opened = home.launch(cid)
    assert opened.status == 200, f"the app does not start: {opened}"
    app = opened.json["id"]
    screen = home.frame(app, "The part read: hello")
    reply = home.post("/api/apps/home/frame/submit", {"app": app, "action": "ask", "text": "good morning",
                                                      "revision": screen["revision"]})
    assert reply.status in (200, 204), f"writing to the app answered {reply}"
    home.frame(app, "The part read: good morning")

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
    home.frame(again.json["id"], "The part read:")
    assert home.get("/healthz").status == 200, "Home stopped answering"
    proven("an app ran its signed part; a changed, a missing and a stranger's part were "
           "refused by name; a false signature in the app's own record was refused and left nothing behind")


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
        from v3home import Case
        with Case("KIT-2") as case:
            home = case.home().install().start()
            home.enrol()
            with case.check("KIT-2") as proven:
                prove(home, lambda why: (proven(why), passed.append(why)))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
