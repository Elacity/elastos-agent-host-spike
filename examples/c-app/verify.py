#!/usr/bin/env python3
"""Go the whole way of the example app in C with one `elastos` program, use the app, and break it on purpose.

  python3 examples/c-app/verify.py path/to/elastos [--keep FOLDER]

The app worker (`elastos-component-worker`) lies beside the program. Everything happens in a temporary folder with a HOME
of its own. The last line is JSON with the content IDs and the SHA-256 of every file, to compare two computers: give both the
same key with ELASTOS_EXAMPLE_KEY=<64 hex digits>. The last step also builds Rust, so it needs the wasm32-unknown-unknown target.
Standard library only."""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "scripts/v3-acceptance"))
from app_journey import Preview, Program, one_line, refused, sha  # noqa: E402

WORKER = "elastos-component-worker"


def step(text):
    print(f"ok: {text}", flush=True)


def installed(elastos, folder):
    """The program and its worker in a folder of their own, as an installation has them."""
    program = folder / "program"
    program.mkdir(mode=0o700)
    for name, source in (("elastos", elastos), (WORKER, elastos.parent / WORKER)):
        shutil.copyfile(source, program / name)
        (program / name).chmod(0o700)
    return program / "elastos"


def use(program, project):
    """Sums, words and the fingerprints of the parts, as a person asks for them."""
    with Preview(program, project) as shown:
        meta = json.loads(shown.ask("/api/dev/meta", sec_fetch_site="same-origin")[1])
        app, token = meta["capsule_id"], meta["csrf_token"]
        frame = shown.screen("A desk in C")

        def send(kind, action, *wanted, **more):
            nonlocal frame
            said = shown.send(kind, app, frame["revision"], action, token, **more)
            assert said == 204, f"{kind} {action} answered {said}"
            frame = shown.screen(*wanted, after=frame["revision"])

        for text, answer in (("(2 + 3) * 4.5", "22.5"), ("10 / 4 - 3", "-0.5"), ("1 / 3", "0.333333333"),
                             ("7 / 0", "nothing can be divided by 0"), ("2 * (3 + 4", "a bracket is not closed"),
                             ("(" * 300 + "1", "too many brackets"), ("two plus two", "a number is missing")):
            send("submit", "sum", json.dumps(answer)[1:-1], text=text)
        step("the part `sums` works out sums and says what is wrong with a text")
        send("submit", "words", "4 words, the longest is", "\U0001F34E", text="an apple \U0001F34E today")
        step("the part `words` counts words")
        parts = {part.stem: part.read_bytes() for part in (project / "dist/bundle/modules").iterdir()}
        assert sorted(parts) == ["sums", "words"], sorted(parts)
        send("change", "parts", *(f"{name}: {len(data)} bytes, checked by name. Fingerprint {sha(data)[:16]}"
                                  for name, data in parts.items()), value=True)
        step("the app's own loader checked each part by name, and shows the fingerprints of the files")
        send("press", "clear", "A desk in C")
        assert "22.5" not in json.dumps(frame) and "4 words" not in json.dumps(frame), "the desk was not cleared"
        shown.stop()


def publish(program, project, cid):
    """Offer the app from this Home, as `elastos publish` does for every app."""
    key = next(Path(program.env["HOME"]).rglob("publisher/signing.key"))
    program.run(project, "identity", "nickname", "set", "Maker")
    notice = json.loads(program.run(project, "publish", "dist/bundle", "--bundle", "--key", key).splitlines()[-1])
    assert cid in json.dumps(notice), f"another app was published: {one_line(json.dumps(notice))}"
    step("published, with the same content ID")


def breaks(program, project):
    """A part that was changed, taken away, added or renamed after signing: the app does not start."""
    modules = project / "dist/bundle/modules"
    sums, words = modules / "sums.wasm", modules / "words.wasm"
    good = {sums: sums.read_bytes(), words: words.read_bytes()}

    def restore():
        for path in modules.iterdir():
            path.unlink()
        for path, data in good.items():
            path.write_bytes(data)

    for what, code, change in (
        ("one more byte", "bundle_part_changed", lambda: sums.write_bytes(good[sums] + b"x")),
        ("another byte", "bundle_part_changed", lambda: words.write_bytes(good[words][:-1] + bytes([good[words][-1] ^ 1]))),
        ("a part is gone", "bundle_part_missing", sums.unlink),
        ("one more part", "bundle_part_not_pinned", lambda: (modules / "more.wasm").write_bytes(good[words])),
        ("two parts changed names", "bundle_part_changed",
         lambda: (sums.write_bytes(good[words]), words.write_bytes(good[sums]))),
    ):
        change()
        refused(program, project, code)
        # The maker's signature on the whole bundle does not help: the record inside the app names each part.
        cid = json.loads(program.run(project, "stage-bundle", "dist/bundle"))["cid"]
        key = next(Path(program.env["HOME"]).rglob("publisher/signing.key"))
        signature = project / "dist/bundle.sig.json"
        before = signature.read_bytes()
        made = json.loads(program.run(project, "sign-payload", "--domain", "elastos.capsule.bundle.v1", "--key", key,
                                      stdin=cid))
        signature.write_text(json.dumps(dict(made, schema="elastos.capsule.bundle-signature/v1", cid=cid)))
        refused(program, project, code)
        print(f"    {what}: {code}")
        signature.write_bytes(before)
        restore()
    with Preview(program, project) as shown:
        shown.screen("A desk in C")
        shown.stop()
    step("a changed, missing, added or renamed part stops the app, also under a new signature")


def mixed(program, folder):
    """The app and its part need not have the same language. The starters of both have a part named `words`."""
    program.run(folder, "capsule", "init", "in-c", "--language", "c", "--with-part")
    program.run(folder, "capsule", "init", "in-rust", "--with-part")
    c, rust = folder / "in-c", folder / "in-rust"
    (c / "parts").rename(folder / "part-in-c")
    (rust / "parts").rename(c / "parts")
    (folder / "part-in-c").rename(rust / "parts")
    code, _, err = program.command(rust, "capsule", "build")
    assert code != 0 and "Copy lib/elastos-c from a project" in err, one_line(err)
    shutil.copytree(c / "lib/elastos-c", rust / "lib/elastos-c")
    for project in (c, rust):
        code, _, said = program.command(project, "capsule", "build")
        assert code == 0 and "capsule renew" not in said, one_line(said)
        program.run(project, "capsule", "sign")
        with Preview(program, project) as shown:
            meta = json.loads(shown.ask("/api/dev/meta", sec_fetch_site="same-origin")[1])
            first = shown.screen("Starter")
            assert shown.send("submit", meta["capsule_id"], first["revision"], "ask", meta["csrf_token"], text="hello there") == 204
            shown.screen("The part read 2 words:", "hello there", after=first["revision"])
            shown.stop()
    step("an app in C uses a part in Rust, and an app in Rust a part in C")


def main():
    options = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    options.add_argument("elastos", type=Path)
    options.add_argument("--keep", type=Path, help="keep the finished project here")
    given = options.parse_args()
    real = Path(os.environ["HOME"])
    with tempfile.TemporaryDirectory(prefix="c-app-") as temporary:
        folder = Path(temporary).resolve()
        for name in ("home", "tmp"):
            (folder / name).mkdir()
        elastos = installed(given.elastos.resolve(), folder)
        env = {"HOME": str(folder / "home"), "XDG_DATA_HOME": str(folder / "home/data"), "TMPDIR": str(folder / "tmp"),
               "RUSTUP_HOME": os.environ.get("RUSTUP_HOME", str(real / ".rustup")), "PATH": os.environ["PATH"],
               "CARGO_HOME": os.environ.get("CARGO_HOME", str(real / ".cargo"))}  # for the app in Rust
        env.update({name: os.environ[name] for name in ("RUSTUP_TOOLCHAIN",) if name in os.environ})
        program = Program(elastos, env)
        project = folder / "c-desk"

        def start():
            return subprocess.run([HERE / "start.sh", project], env=dict(env, ELASTOS=str(elastos), START_ONLY_BUILDS="1"),
                                  capture_output=True, text=True, timeout=600)

        off = start()
        assert off.returncode != 0 and "elastos config set c_apps true" in off.stderr, one_line(off.stderr)
        assert not project.exists(), "a refused start left a project behind"
        step("switched off, nothing is written")
        program.run(folder, "config", "set", "c_apps", "true")
        if "ELASTOS_EXAMPLE_KEY" in os.environ:
            data = folder / ("home/Library/Application Support" if sys.platform == "darwin" else "home/data") / "elastos"
            (data / "publisher").mkdir(mode=0o700)
            key = data / "publisher/signing.key"
            key.touch(0o600)
            key.write_text(bytes.fromhex(os.environ["ELASTOS_EXAMPLE_KEY"]).hex() + "\n")
        made = start()
        assert made.returncode == 0, one_line(made.stderr)
        step("the example is a project, built and signed")
        built = json.loads(program.run(project, "capsule", "build", "--replace", "--json"))
        signed = json.loads(program.run(project, "capsule", "sign", "--json"))
        assert signed["cid"] == built["bundle_cid"], "signing changed an app with parts"
        step("built again, it is the same app")
        use(program, project)
        publish(program, project, built["bundle_cid"])
        breaks(program, project)
        mixed(program, folder)
        bundle = project / "dist/bundle"
        files = {str(path.relative_to(bundle)): sha(path.read_bytes()) for path in sorted(bundle.rglob("*")) if path.is_file()}
        lock = json.loads((project / "c.lock").read_text())["programs"]
        if given.keep:
            shutil.copytree(project, given.keep, ignore=shutil.ignore_patterns("dist"))
        print(json.dumps({"bundle_cid": built["bundle_cid"], "signer_did": signed["signer_did"], "files": files,
                          "programs": {name: made["program_sha256"] for name, made in lock.items()},
                          "compiler": lock["src"]["compiler"]}))


if __name__ == "__main__":
    main()
