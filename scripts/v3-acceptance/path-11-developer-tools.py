"""Path 11: developer tools (CC-1, CC-2)."""
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

from v3home import ROOT, Case, NoResult, NotConnected, said

ROOM = 2 * 1024 ** 3


def builder(pin, folder):
    """Ask this machine whether it can run the pinned amd64 builder now, with a folder of ours in it as the build has
    them. If not, that is no word about the program."""
    image, engine = pin["builder_image"], shutil.which("docker") or shutil.which("podman")  # the order elastos uses
    if not engine or subprocess.run([engine, "image", "inspect", image], capture_output=True).returncode:
        raise NoResult(f"this machine needs docker or podman with {image} already fetched")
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
        raise NoResult(f"this machine cannot run the amd64 builder: {said(tried.stderr or tried.stdout)}")
    answer = shared / "answer"
    if not answer.is_file() or answer.read_text() != shared.name:
        raise NoResult("the builder cannot read and write a folder of this machine")
    # The build also reads this machine's own copy of the wasm32 library, and it needs some room.
    rustup = Path(os.environ.get("RUSTUP_HOME") or Path.home() / ".rustup")
    if not list(rustup.glob(f"toolchains/{pin['rust_channel']}-*/lib/rustlib/wasm32-unknown-unknown")):
        raise NoResult(f"this machine needs the wasm32-unknown-unknown target of Rust {pin['rust_channel']}")
    if shutil.disk_usage(os.environ["V3_WORK"]).free < ROOM:
        raise NoResult("this machine has under 2 GB of free disk space")


def fetch(app, env):
    """Get what the new app's lock file names. A lock file that does not fit the app is the program's fault."""
    done = subprocess.run(["cargo", "fetch", "--locked", "--manifest-path", str(app / "Cargo.toml")],
                          env=env, capture_output=True, text=True)
    why = said(done.stderr)  # from cargo's last error on, without its warnings
    if done.returncode and not re.search(r"lock ?file|Cargo\.(lock|toml)", why) and \
            re.search(r"download|offline|network|registry|resolve host|timed out|os error|toolchain", why):
        raise NoResult(f"this machine could not fetch the new app's parts: {why}")
    assert done.returncode == 0, f"cargo does not take the new app: {why}"


def sealed_build(command, pin, env):
    """Run the build check. First what its words prove: a wrong fingerprint, or an answer that is none, is the program's
    doing whatever the machine does later. A lost builder shows only as a command that failed, as a refusal with other
    words, or as an error of the system. Then ask the machine: while the builder works, that is the program too."""
    done = subprocess.run(command, env=env, capture_output=True, text=True, timeout=1800)
    if done.returncode and re.search(r"(?m)^CC-2: (Command |[\w-]+: expected |\[Errno )", done.stderr):
        builder(pin, env["TMPDIR"])
    assert done.returncode == 0, f"the sealed build check fails: {said(done.stderr or done.stdout)}"


with Case("CC-1", "CC-2") as case:
    home = case.home().install().start()
    home.enrol()

    with case.check("CC-1"):
        began = time.monotonic()
        project, bundle = home.new_app()
        signed, signature = home.sign(bundle)
        home.trust_publisher(signed)
        accepted, cid = home.stage(bundle, signature)
        assert accepted, f"the new app was refused: {cid}"
        launched = home.launch(cid)
        assert launched.status == 200, f"the new app does not start: {launched}"
        screen = home.frame(launched.json["id"], "Starter")
        home.press(launched.json["id"], "increment", screen["revision"])
        home.frame(launched.json["id"], "Presses: 1")
        took = time.monotonic() - began
        assert took < 600, f"the journey took {took:.0f} s; the limit is 10 minutes"
        if not home.has_command("dev") and not home.has_command("capsule", "dev"):
            raise NotConnected(f"create, build, sign, install and use work in {took:.0f} s, but the preview command that "
                               "CC-1 also promises does not exist")
        raise NotConnected("the preview command exists; the CC-1 owner adds the test: the preview checks its page "
                           "loader, shows the app, takes a press, and refuses an unsigned or changed app")

    with case.check("CC-2") as proven:
        tool, tools = ROOT / "scripts/cc2-cross-os-cid-check.sh", ROOT / "tools/capsule-builder"
        if not tool.is_file() or not (tools / "macos-receipt.json").is_file():
            raise NotConnected("this commit has no cross-system build check")
        pin = json.loads((tools / "builder-pin.json").read_text())
        builder(pin, home.folder)
        home.run("init", "cc2-app", "--type", "bus2")
        app, receipt = home.folder / "cc2-app", home.folder / "cc2-receipt.json"
        fetch(app, home.env)
        # A developer's command: it reads no Home, and the container engine finds its settings in the real HOME.
        # The engine's virtual machine on a Mac must be able to see the scratch folder, so it is not in /tmp.
        env = {name: value for name, value in os.environ.items() if not name.startswith("PYTHON")}
        home.record(home.installed(), "command capsule build")
        # The script builds twice from different folders, changes one byte, and tries seven bad inputs.
        sealed_build([str(tool), "build", "--elastos", str(home.elastos), "--scaffold", str(app),
                      "--out-receipt", str(receipt)], pin, dict(env, TMPDIR=str(home.folder)))
        live, record = (json.loads(path.read_text()) for path in (receipt, tools / "macos-receipt.json"))
        for key in ("starter_source_sha256", "cargo_lock_sha256", "builder_pin_sha256"):
            if live[key] != record[key]:
                raise NoResult(f"the committed record is for another {key}; make it again")
        # Both systems compare with the same committed values, so passing on both at one commit means that
        # their fingerprints are equal to each other.
        for key in ("bundle_cid", "component_sha256"):
            assert live[key] == record[key], f"{key} differs: here {live[key]}, record {record[key]}"
        proven(f"the installed program builds the starter app to {live['bundle_cid']}, the same on every system")
