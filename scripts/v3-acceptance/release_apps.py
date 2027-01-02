"""Stage the same app archives that the platform release job builds."""
import json
import os
import subprocess
import tempfile
from pathlib import Path

import terminal_view
from v3home import NoResult, Outside, ROOT, SECOND, components_for, second_game


def home_apps():
    release = json.loads((ROOT / "components.json").read_text())
    return tuple(name for name in release["profiles"]["home"]["components"]
                 if release["external"][name].get("install_path") == f"capsules/{name}")


def pages(names):
    """Which of these apps a release still brings as web pages, by the folder that the publisher takes each one from."""
    find = 'source scripts/publish-release.sh; for name in "$@"; do resolve_capsule_dir "$name"; done'
    found = subprocess.run(["bash", "-c", find, "release-app", *names], cwd=ROOT, capture_output=True, text=True, timeout=60)
    folders = found.stdout.split()
    if found.returncode or len(folders) != len(names):
        raise NoResult(f"the publisher names no folder for each of {', '.join(names)}: {found.stderr[-300:]}")
    return [name for name, folder in zip(names, folders)
            if json.loads((ROOT / folder / "capsule.json").read_text()).get("execution") != "component"]


def install(home, names):
    """Use the publisher's selection, build and archive. Each folder starts empty."""
    registry = home.data / "components.json"
    installed = json.loads(registry.read_text())
    names = tuple(dict.fromkeys(names))
    release = components_for(names)
    capsules = home.data / "capsules"
    capsules.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=home.folder) as work:
        project = Path(work) / "project"
        project.write_text("acceptance-test")
        # The publisher's script packs some pages with node, which a shell that nobody logged in to has not on its PATH.
        node = os.environ.get("V3_NODE")
        if not node:
            raise Outside("tool", "this machine has no node, so the release's apps were not packed")
        env = dict(home.env, TMPDIR=work, ELASTOS_WALLETCONNECT_PROJECT_FILE=str(project),
                   PATH=os.pathsep.join((home.env["PATH"], os.path.dirname(node))))
        for name in names:
            row = release["external"][name]
            folder = capsules / name
            assert row["install_path"] == f"capsules/{name}" and not folder.exists(), name
            program = terminal_view.renderer(home) if name == terminal_view.VIEW else ""
            if name == SECOND:  # not in the tree, so the publisher is told where it lies
                env["SECOND_GAME"] = str(second_game(work))
            command = """source scripts/publish-release.sh
if [[ -n "${SECOND_GAME:-}" ]]; then resolve_capsule_dir() { echo "$SECOND_GAME"; }; fi
archive=$(build_packaged_capsule_archive "$1" "$2" "$3" release)
tar -xzf "$archive" -C "$4"
"""
            built = subprocess.run(["bash", "-c", command, "release-app", home.platform_key(), name, str(program),
                                    str(capsules)], env=env, cwd=ROOT, capture_output=True, text=True, timeout=900)
            env.pop("SECOND_GAME", None)
            if built.returncode:
                raise NoResult(f"Home could not package {name}: {built.stderr[-300:]}")
            card = json.loads((folder / "capsule.json").read_text())
            assert card["name"] == name and (folder / card["entrypoint"]).is_file(), name
            installed["external"][name] = row
    registry.write_text(json.dumps(installed, sort_keys=True) + "\n")


def record(home):
    """Bind each installed component to the bytes unpacked from its archive."""
    for path in sorted((home.data / "capsules").glob("*/capsule.json")):
        if json.loads(path.read_text()).get("execution") == "component":
            terminal_view.record(home, path.parent.name)
