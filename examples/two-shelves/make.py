#!/usr/bin/env python3
"""Make Two Shelves, its module and its helper as three makers would, and look at them.

  python3 examples/two-shelves/make.py [--elastos PROGRAM] [--into FOLDER] [--show app|helper|nothing]

It needs an installed `elastos`, Rust with the wasm32-unknown-unknown target, and this checkout. It needs no running
Home and changes none. Everything is made in one new folder, by default `two-shelves-preview` in the folder you are in:

  common-threads/   the module, its maker's own key, and the record that the maker signs
  two-shelves/      the app, a project as `elastos capsule init` makes it, with the module and the record in it
  shelf-reader/     the helper, a project of its own

At the end it opens the app in your browser until you press Ctrl-C. Run it again after a change and it builds again.
"""
import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
MARK = ".made-by-two-shelves"
MODULE, APP, HELPER = "common-threads", "two-shelves", "shelf-reader"
MAKER = "Night Ferry Tools"  # invented, like every name in this example
TARGET = "wasm32-unknown-unknown"


class Stopped(Exception):
    """Something did not work, in words for the person who started this."""


def tell(text):
    print(text, flush=True)


class Tools:
    """The installed `elastos` and cargo, with the environment that they run in."""

    def __init__(self, elastos, env=None):
        self.elastos, self.env = str(elastos), dict(os.environ if env is None else env)

    def run(self, *words, cwd, stdin=None, env=None):
        words = [str(word) for word in words]
        try:
            done = subprocess.run(words, cwd=cwd, input=stdin, capture_output=True, env=dict(self.env, **(env or {})))
        except FileNotFoundError:
            raise Stopped(f"{words[0]} is not on this computer") from None
        if done.returncode:
            raise Stopped(f"`{' '.join(words[:3])}` did not work:\n{done.stderr.decode(errors='replace').strip()[-2000:]}")
        return done.stdout.decode()

    def do(self, *words, **options):
        return self.run(self.elastos, *words, **options)


def compact(record):
    return json.dumps(record, separators=(",", ":"), sort_keys=True).encode()


def fresh_folder(into):
    """The folder of an earlier run of this program, or a new one. No other folder is touched."""
    if into.exists():
        if not (into / MARK).is_file():
            raise Stopped(f"{into} is there already and this program did not make it. Name another folder with --into")
        return
    into.mkdir(parents=True)
    (into / MARK).write_text("Made by examples/two-shelves/make.py. You can delete this folder.\n")


def copy_source(name, project):
    """The files of one folder of this example, into a project."""
    for path in sorted((HERE / name).rglob("*")):
        place = path.relative_to(HERE / name)
        if path.is_file() and not {"target", "dist"} & set(place.parts):
            (project / place).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, project / place)


# -- the maker of the module ------------------------------------------------------------------------
def make_module(tools, into):
    """Compile the module and sign a record of it. Gives the folder with the three things that its maker hands out."""
    project, out = into / MODULE, into / MODULE / "to-hand-out"
    copy_source("threads", project)
    # No path of the maker's computer may stay in the module: Home's build refuses such a one.
    homes = {name: tools.env.get(name) for name in ("HOME", "CARGO_HOME", "RUSTUP_HOME")}
    paths = [homes["HOME"], homes["CARGO_HOME"], homes["RUSTUP_HOME"], str(project)]
    flags = [f"--remap-path-prefix={path}=/maker" for path in paths if path]
    tools.run("cargo", "build", "--locked", "--release", "--lib", "--target", TARGET, "--target-dir", project / "target",
              cwd=project, env={"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags)})
    module = (project / "target" / TARGET / "release/common_threads.wasm").read_bytes()
    key = project / "maker.key"
    if not key.exists():
        with os.fdopen(os.open(key, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as file:
            file.write(os.urandom(32).hex())
    out.mkdir(exist_ok=True)
    (out / f"{MODULE}.wasm").write_bytes(module)
    who, record = sign_record(tools, key, MODULE, module)
    (out / "record.json").write_bytes(record)
    (out / "maker.json").write_text(json.dumps({"name": MAKER, "id": who}) + "\n")
    return out


def sign_record(tools, key, name, module):
    """The record `elastos.module.v1`: the module's name and SHA-256, signed. It lies beside the module."""
    def sign(payload):
        return json.loads(tools.do("sign-payload", "--domain", "elastos.module.v1", "--key", key, cwd=key.parent, stdin=payload))
    who = sign(b"who")["signer_did"]
    record = {"creator_did": who, "dependencies": [], "module_sha256": hashlib.sha256(module).hexdigest(), "name": name,
              "schema": "elastos.module.v1"}
    # The signature is over the sorted fields without it, and then stands last.
    signed = dict(sorted(record.items()), signature=sign(compact(record))["signature"])
    return who, json.dumps(signed, separators=(",", ":")).encode()


# -- the makers of the app and of the helper --------------------------------------------------------
def make_project(tools, into, name, source):
    """A project as `elastos capsule init` makes it, with this example's code in it."""
    project = into / name
    if not project.exists():
        tools.do("capsule", "init", name, cwd=into)
    if source == "preview":
        # Same shelf, module checks and samples, with a separate entry for the current kit.
        copy_source("app", project)
    copy_source(source, project)
    pins = json.loads((project / "capsule.json").read_text())["wit_interfaces"]
    for package, digest in pins.items():
        file = project / "wit" / package.split(":")[1].replace("@", "-") / "package.wit"
        if hashlib.sha256(file.read_bytes()).hexdigest() != digest:
            raise Stopped(f"your elastos has another {package} than this checkout; use the two of one version")
    record = project / "lib/elastos-module-record"
    if "elastos-module-record" in (project / "Cargo.toml").read_text() and not record.exists():
        shutil.copytree(ROOT / "elastos/crates/elastos-module-record", record)
        cargo = (record / "Cargo.toml").read_text()
        cargo = cargo.replace("version.workspace = true", 'version = "0.1.0"').replace("license.workspace = true", 'license = "MIT"')
        (record / "Cargo.toml").write_text(cargo)
    use_own_library(project)
    return project


def use_own_library(project):
    """The checkout takes ElastOS's crates from their place; a project has its own copy in lib/."""
    cargo, lock = project / "Cargo.toml", project / "Cargo.lock"
    cargo.write_text(cargo.read_text().replace("../../../elastos/crates/", "lib/"))
    text = lock.read_text()
    for crate in sorted((project / "lib").glob("*/Cargo.toml")):
        version = re.search(r'^version = "([^"]+)"', crate.read_text(), re.M).group(1)
        text = re.sub(rf'(name = "{crate.parent.name}"\nversion = )"[^"]+"', rf'\1"{version}"', text)
    lock.write_text(text)


def build(tools, project):
    """`elastos capsule build` and `sign`, as every maker does."""
    again = ["--replace"] if (project / "dist/bundle").exists() else []
    tools.do("capsule", "build", *again, cwd=project)
    tools.do("capsule", "sign", cwd=project)


def make_app(tools, into, handed_out, source):
    project = make_project(tools, into, APP, source)
    (project / "modules").mkdir(exist_ok=True)
    (project / "from-the-maker").mkdir(exist_ok=True)
    shutil.copyfile(handed_out / f"{MODULE}.wasm", project / "modules" / f"{MODULE}.wasm")
    for file in ("record.json", "maker.json"):
        shutil.copyfile(handed_out / file, project / "from-the-maker" / file)
    return project


def make_all(tools, into, *, source="app"):
    """All three. Gives the projects of the app and of the helper, built and signed."""
    into = Path(into).resolve()
    fresh_folder(into)
    tell(f"1. {MAKER} makes the module {MODULE} and signs a record of it.")
    handed_out = make_module(tools, into)
    tell(f"2. You make the app {APP} with that module in it.")
    app = make_app(tools, into, handed_out, source)
    build(tools, app)
    tell(f"3. You make the helper {HELPER}, which may only read.")
    helper = make_project(tools, into, HELPER, "reader")
    build(tools, helper)
    return app, helper


def main():
    words = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    words.add_argument("--elastos", default=shutil.which("elastos") or "elastos", help="the installed program")
    words.add_argument("--into", type=Path, default=Path("two-shelves-preview"))
    words.add_argument("--show", choices=("app", "helper", "nothing"), default="app")
    asked = words.parse_args()
    tools = Tools(asked.elastos)
    try:
        app, helper = make_all(tools, asked.into, source="preview")
    except Stopped as why:
        sys.exit(str(why))
    tell(f"{app / 'dist/bundle'}\n{helper / 'dist/bundle'}")
    if asked.show == "nothing":
        return
    tell("Opening it in your browser. Press “invented shelves” there. Ctrl-C here ends it.")
    try:
        sys.exit(subprocess.run([tools.elastos, "capsule", "dev"], cwd=app if asked.show == "app" else helper).returncode)
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
