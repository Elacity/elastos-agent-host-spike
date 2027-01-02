"""Home's sealed views for an acceptance test: built from this source, the way setup builds them, and put into a Home."""
import json
import os
import shutil
import subprocess
from pathlib import Path

from v3home import ROOT, NoResult

VIEW = "home-cli"
DESK = "home-desk"
FOLDER = ROOT / "capsules" / VIEW


def run_build(what, *command, env):
    built = subprocess.run(command, cwd=ROOT, env=env, capture_output=True, text=True, timeout=1800)
    if built.returncode:
        raise NoResult(f"{what} could not be built for this test: {built.stderr[-300:]}")


def lay_out_view(home, name):
    """One sealed view. For `Home.install(edit)`, before the signature."""
    folder, place = ROOT / "capsules" / name, home.data / "capsules" / name
    if not place.exists():
        shutil.copytree(folder, place, ignore=shutil.ignore_patterns("*.test.mjs", "target"))
        manifest = json.loads((home.data / "components.json").read_text())
        manifest["external"][name] = json.loads((ROOT / "components.json").read_text())["external"][name]
        (home.data / "components.json").write_text(json.dumps(manifest, sort_keys=True) + "\n")
    run_build(f"the view {name}", "bash", str(ROOT / "scripts/build-component-capsule.sh"), str(folder), env=home.env)
    shutil.copy2(folder / f"{name}.component.wasm", place / f"{name}.component.wasm")
    return place


def renderer(home):
    program = Path(os.environ["V3_BIN"]) / VIEW
    if not program.is_file():  # a quick build has only the programs that a Home needs to start
        target = home.folder / "home-cli-target"
        run_build("the program of `elastos home`", "cargo", "build", "--locked", "--release", "--bin", VIEW,
                  "--manifest-path", str(FOLDER / "Cargo.toml"), env=dict(home.env, CARGO_TARGET_DIR=str(target)))
        program = target / "release" / VIEW
    return program


def lay_out(home):
    """The Terminal view, and beside it the program of `elastos home`."""
    place = lay_out_view(home, VIEW)
    program = renderer(home)
    (place / "bin").mkdir(exist_ok=True)
    shutil.copy2(program, place / "bin" / VIEW)
    os.chmod(place / "bin" / VIEW, 0o755)


def record(home, name=VIEW):
    """What setup records of a sealed app that it installs. Home opens an installed folder only with it."""
    folder = (home.data / "capsules" / name).resolve()
    cid = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], check=True, capture_output=True,
                         text=True, timeout=600).stdout.split()[-1]
    kept = home.data / "capsules/install-cids.json"
    known = json.loads(kept.read_text()) if kept.is_file() else {}
    kept.write_text(json.dumps(dict(known, **{str(folder): cid})))
