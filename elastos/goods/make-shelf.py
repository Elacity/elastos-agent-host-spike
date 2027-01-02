#!/usr/bin/env python3
"""Make the shelf of a release, once, with the released programs themselves.

  make-shelf.py bundles --elastos PROGRAM --out DIR    build and sign every good
  make-shelf.py tapes --lasting PROGRAM --out DIR --version 3.0.0
                                                       play each story, write its tape and shelf.json

The first step works as any maker does: `elastos capsule init`, `build` and
`sign`. It makes a new publisher key in a folder of its own and deletes the
folder with the key at the end. So nobody can ever sign for these apps again,
and their maker is gone from the first day.

A shelf that was released is never made again. This file says how it was made.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXAMPLES = ROOT / "examples/lasting-goods"
MESSAGES = [{"resource": f"elastos://messaging/inbox/{verb}", "actions": ["message"]} for verb in ("send", "next_event")]
DOCUMENTS = [{"resource": "localhost://Users/self/Documents/*", "actions": ["read"]}]
CORE, UI, PARTS, MAIL = "elastos:core@0.1", "elastos:ui@0.2", "elastos:modules@0.1", "elastos:messaging@0.1"
# Folder: title, description, source (None: as `init` writes it), packages, asks, options of `init`.
GOODS = {
    "perpetual-calendar": ("Perpetual calendar", "A calendar for every month from 1583 to 9999",
                           EXAMPLES / "perpetual-calendar.rs", [CORE, UI], [], []),
    "word-counter": ("Word counter", "Counts words with a part of its own", None, [CORE, UI, PARTS], [], ["--with-part"]),
    "shared-file": ("Shared file", "Shows one file that you hand to it", ROOT / "examples/app-files/lib.rs", [CORE, UI], DOCUMENTS, []),
    "postcard": ("Postcard", "Writes a postcard to a person", EXAMPLES / "postcard.rs", [CORE, UI, MAIL], MESSAGES, []),
    "every-door": ("Every door", "A measuring tool that uses each call of the interfaces once",
                   EXAMPLES / "every-door.rs", [CORE, UI],
                   [{"resource": "localhost://Users/self/.AppData/every-door/notes.txt", "actions": ["read", "write"]}], []),
}
# An app of Home's own release.
DOCUMENTS_APP = ("Documents", ROOT / "capsules/documents")


def run(*words, **options):
    print("+", *words, flush=True)
    return subprocess.run([str(word) for word in words], check=True, text=True, **options)


def bundles(options):
    out = options.out.resolve()
    out.mkdir(parents=True)
    elastos = options.elastos.resolve()
    with tempfile.TemporaryDirectory(prefix="lasting-maker-") as own:
        home = Path(own) / "home"
        home.mkdir()
        keep = ("PATH", "RUSTUP_HOME", "CARGO_HOME", "RUSTUP_TOOLCHAIN", "CARGO_NET_OFFLINE", "TMPDIR", "LANG")
        env = {name: os.environ[name] for name in keep if name in os.environ} | {"HOME": str(home), "RUSTUP_AUTO_INSTALL": "0"}
        run(elastos, "--version", env=env)
        for name, (_, description, source, packages, asks, extra) in GOODS.items():
            project = Path(own) / name
            run(elastos, "capsule", "init", name, "--dir", own, *extra, env=env, stdout=subprocess.DEVNULL)
            if source:
                shutil.copyfile(source, project / "src/lib.rs")
            file = project / "capsule.json"
            manifest = json.loads(file.read_text(encoding="utf-8"))
            digests = {package: digest_of(project, package) for package in packages}
            manifest.update(version="1.0.0", description=description, author="the shelf", wit_interfaces=digests)
            if asks:
                manifest["asks"] = asks
            file.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
            bundle(elastos, project, out / name, env)
        own_app(elastos, out / "documents", env)
    print(f"The key that signed these apps is deleted. Next: make-shelf.py tapes --out {options.out}")


def own_app(elastos, good, env):
    """An app of the release itself is built as the release builds it."""
    folder = DOCUMENTS_APP[1]
    (good / "bundle").mkdir(parents=True)
    build = ["bash", ROOT / "scripts/build-component-capsule.sh", folder]
    run(*build, env=env | {"COMPONENT_CAPSULE_OUT_DIR": str(good / "bundle")}, stdout=subprocess.DEVNULL)
    shutil.copyfile(folder / "capsule.json", good / "bundle/capsule.json")
    shutil.copytree(folder / "icons", good / "bundle/icons")
    run(elastos, "capsule", "sign", good / "bundle", env=env, stdout=subprocess.DEVNULL)


def digest_of(project, package):
    import hashlib
    folder = package.removeprefix("elastos:").replace("@", "-")
    return hashlib.sha256((project / "wit" / folder / "package.wit").read_bytes()).hexdigest()


def bundle(elastos, project, good, env):
    good.mkdir()
    run(elastos, "capsule", "build", project, "--out", good / "bundle", env=env, stdout=subprocess.DEVNULL)
    run(elastos, "capsule", "sign", good / "bundle", env=env, stdout=subprocess.DEVNULL)
    for file in good.iterdir():
        if file.name not in ("bundle", "bundle.sig.json"):
            file.unlink()


def tapes(options):
    out, lasting = options.out.resolve(), options.lasting.resolve()
    titles = {name: good[0] for name, good in GOODS.items()} | {"documents": DOCUMENTS_APP[0]}
    for name in titles:
        run(lasting, "record", out / name, EXAMPLES / "stories" / f"{name}.jsonl")
    run(lasting, "index", out, options.version, *(f"{name}={title}" for name, title in titles.items()))
    # The files of what is frozen now. A package that this version offers only on trial has none here.
    copies = out / "wit"
    copies.mkdir()
    index = json.loads((out / "shelf.json").read_text(encoding="utf-8"))
    for package in index["interfaces"] | index["promised"]:
        name = package.removeprefix("elastos:").replace("@", "-")
        shutil.copyfile(ROOT / "elastos/wit/packages" / name / "package.wit", copies / f"{name}.wit")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    steps = parser.add_subparsers(required=True)
    first = steps.add_parser("bundles")
    first.add_argument("--elastos", type=Path, required=True)
    first.set_defaults(step=bundles)
    second = steps.add_parser("tapes")
    second.add_argument("--lasting", type=Path, required=True)
    second.add_argument("--version", required=True)
    second.set_defaults(step=tapes)
    for step in (first, second):
        step.add_argument("--out", type=Path, required=True)
    options = parser.parse_args()
    options.step(options)


if __name__ == "__main__":
    sys.exit(main())
