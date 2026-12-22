"""Path 11: developer tools (CC-1, CC-2)."""
import json
import os
import shutil
import subprocess
import time

from v3home import ROOT, Case, NoResult, NotConnected, said


def builder(image):
    """The container engine of this machine, once it has run the compiler of the pinned amd64 image."""
    engine = shutil.which("docker") or shutil.which("podman")  # the order elastos uses
    if not engine or subprocess.run([engine, "image", "inspect", image], capture_output=True).returncode:
        raise NoResult(f"this machine needs docker or podman with {image} already fetched")
    # A machine that cannot run the image says nothing about the product.
    # rustc and not `true`: under QEMU small programs ran and only the compiler crashed.
    trial = f"v3-cc2-trial-{os.getpid()}"
    try:
        tried = subprocess.run([engine, "run", "--rm", "--name", trial, "--pull=never", "--platform=linux/amd64",
                                "--network=none", image, "rustc", "-vV"], capture_output=True, text=True, timeout=300)
    finally:  # a container that hangs outlives the command that started it
        subprocess.run([engine, "rm", "--force", trial], capture_output=True, timeout=60)
    if tried.returncode or "host: x86_64-unknown-linux-gnu" not in tried.stdout:
        raise NoResult(f"this machine cannot run the amd64 builder: {said(tried.stderr or tried.stdout)}")
    return engine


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
        image = json.loads((tools / "builder-pin.json").read_text())["builder_image"]
        engine = builder(image)
        home.run("init", "cc2-app", "--type", "bus2")
        app, receipt = home.folder / "cc2-app", home.folder / "cc2-receipt.json"
        subprocess.run(["cargo", "fetch", "--locked", "--manifest-path", str(app / "Cargo.toml")],
                       env=home.env, capture_output=True, check=True)
        # A developer's command: it reads no Home, and the container engine finds its settings in the real HOME.
        # The engine's virtual machine on a Mac must be able to see the scratch folder, so it is not in /tmp.
        env = {name: value for name, value in os.environ.items() if not name.startswith("PYTHON")}
        program = home.installed()
        done = subprocess.run([str(tool), "build", "--elastos", str(home.elastos), "--scaffold", str(app),
                               "--out-receipt", str(receipt)], env=dict(env, TMPDIR=str(home.folder)),
                              capture_output=True, text=True, timeout=1800)
        home.record(program, "command capsule build")
        # The script builds twice from different folders, changes one byte, and tries seven bad inputs.
        # The script says what is wrong with "CC-2: ...". When it was the program's own command that failed and the
        # engine still answers, the program is wrong too. Anything else is the machine, such as an engine that stopped.
        own = "CalledProcessError" in done.stderr and "/bin/elastos" in done.stderr and not subprocess.run(
            [engine, "image", "inspect", image], capture_output=True).returncode
        if done.returncode and "CC-2:" not in done.stderr and not own:
            raise NoResult(f"the sealed build could not be tried: {said(done.stderr or done.stdout)}")
        assert done.returncode == 0, f"the sealed build check fails: {said(done.stderr)}"
        live, record = (json.loads(path.read_text()) for path in (receipt, tools / "macos-receipt.json"))
        for key in ("starter_source_sha256", "cargo_lock_sha256", "builder_pin_sha256"):
            if live[key] != record[key]:
                raise NoResult(f"the committed record is for another {key}; make it again")
        # Both systems compare with the same committed values, so passing on both at one commit means that
        # their fingerprints are equal to each other.
        for key in ("bundle_cid", "component_sha256"):
            assert live[key] == record[key], f"{key} differs: here {live[key]}, record {record[key]}"
        proven(f"the installed program builds the starter app to {live['bundle_cid']}, the same on every system")
