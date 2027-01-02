"""The pinned builder of `elastos capsule build --hermetic`: whether this machine can run it, and the apps that it makes.

CC-2 builds the starter app in it (path 11), KIT-1 the apps of the app kit (path 15). ask() tells once
what the machine lacks; whatever goes wrong afterwards counts as the program's fault.
"""
import contextlib
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from v3home import ROOT, NoResult, Outside, said

ROOM = 2 * 1024 ** 3
PIN = ROOT / "tools/capsule-builder/builder-pin.json"
# What the builder makes of the kit's apps, the same on every system. Written by hand from the words of a failed run, after
# the app, the app library or the pin was changed on purpose; never to make two systems agree. `source_sha256` is the
# source that the record was made from, so a run that fails can tell a record that is too old from a builder that differs.
RECORD = Path(__file__).with_name("kit_sealed.json")


def ask(pin, folder, room=ROOM):
    """Ask this machine whether it can run the pinned amd64 builder now, with a folder of ours in it as the build has
    them. If not, that is no word about the program."""
    image, engine = pin["builder_image"], shutil.which("docker") or shutil.which("podman")  # the order elastos uses
    if not engine or subprocess.run([engine, "image", "inspect", image], capture_output=True).returncode:
        raise Outside("builder", f"this machine needs docker or podman with {image} already fetched")
    # rustc and not `true`: under QEMU small programs ran and only the compiler crashed.
    trial, shared = f"v3-cc2-trial-{os.getpid()}", Path(tempfile.mkdtemp(prefix="builder-", dir=folder))
    (shared / "question").write_text(shared.name)
    rootless = Path(engine).name == "podman" and os.getuid() != 0  # as elastos decides it (hermetic.rs)
    try:
        tried = subprocess.run([engine, "run", "--rm", "--name", trial, "--pull=never", "--platform=linux/amd64",
                                "--network=none", "--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
                                *(["--userns=keep-id"] if rootless else []), "--user", f"{os.getuid()}:{os.getgid()}",
                                "--tmpfs", "/tmp:rw,nosuid", "-e", "HOME=/tmp/home", "-v", f"{shared}:/target:rw",
                                image, "sh", "-c",
                                "rustc -vV && cat /target/question > /target/answer"],
                               capture_output=True, text=True, timeout=300)
    finally:  # a container that hangs outlives the command that started it
        subprocess.run([engine, "rm", "--force", trial], capture_output=True, timeout=60)
    if tried.returncode or "host: x86_64-unknown-linux-gnu" not in tried.stdout:
        raise Outside("builder", f"this machine cannot run the amd64 builder: {said(tried.stderr or tried.stdout)}")
    answer = shared / "answer"
    if not answer.is_file() or answer.read_text() != shared.name:
        raise NoResult("the builder cannot read and write a folder of this machine")
    # The build also reads this machine's own copy of the wasm32 library, and it needs some room.
    rustup = Path(os.environ.get("RUSTUP_HOME") or Path.home() / ".rustup")
    if not list(rustup.glob(f"toolchains/{pin['rust_channel']}-*/lib/rustlib/wasm32-unknown-unknown")):
        raise Outside("tool", f"this machine needs the wasm32-unknown-unknown target of Rust {pin['rust_channel']}")
    if shutil.disk_usage(os.environ["V3_WORK"]).free < room:
        raise NoResult("this machine has under 2 GB of free disk space")


@contextlib.contextmanager
def ours():
    """The machine was asked before. Whatever goes wrong from here on counts as the program's fault: a wrong FAIL costs
    a repeat, a wrong NO RESULT hides a fault."""
    try:
        yield
    except Exception as error:  # noqa: BLE001 - also an answer that is none, or a build that never ends
        why = said(getattr(error, "stderr", None) or error)
        raise AssertionError(f"{why} (if this computer lost its builder in the middle, repeat the run)") from error


def source_of(project):
    """One digest over the files that a project is built from. lib/VERSION is not one: it names the elastos that wrote them."""
    whole = hashlib.sha256()
    for path in sorted(project.rglob("*")):
        name = path.relative_to(project).as_posix()
        if path.is_file() and name != "lib/VERSION" and not {"target", "dist"} & set(name.split("/")):
            whole.update(f"{name}\0{hashlib.sha256(path.read_bytes()).hexdigest()}\n".encode())
    return whole.hexdigest()


def build(home, project, *options):
    """Build this app in the pinned builder and compare what it made with the record of every system."""
    pin, record = json.loads(PIN.read_text()), json.loads(RECORD.read_text())
    with ours():
        source, known = source_of(project), record.get(project.name) or {}
        for crate in (project, *sorted(project.glob("parts/*"))):  # the builder has no network
            subprocess.run(["cargo", "fetch", "--locked", "--manifest-path", str(crate / "Cargo.toml")], env=home.env,
                           capture_output=True, text=True, check=True)
        # As in CC-2: the container engine finds its settings in the real HOME, and sees folders below this one only.
        env = {name: value for name, value in os.environ.items() if not name.startswith("PYTHON")}
        home.record(home.installed(), "command capsule build")
        done = subprocess.run([str(home.elastos), "capsule", "build", "--hermetic", str(project), "--json", *map(str, options)],
                              env=dict(env, TMPDIR=str(home.folder)), capture_output=True, text=True, timeout=1800, check=True)
        made = json.loads(done.stdout)
        for name in ("builder_image", "wasm_std_tree_sha256"):
            assert made[name] == pin[name], f"{project.name} was built with {name} {made[name]}, and the pin is {pin[name]}"
        live = dict(source_sha256=source, bundle_cid=made["bundle_cid"], component_sha256=made["component_sha256"])
        why = ("this builder makes something else from the recorded source" if source == known.get("source_sha256") else
               f"the app or its library changed after the record was made; its source_sha256 is {source} now")
        assert live == {name: known.get(name) for name in live}, \
            f"{project.name} built in the pinned builder is {live} here, and the record of every system says {known}: {why}"
