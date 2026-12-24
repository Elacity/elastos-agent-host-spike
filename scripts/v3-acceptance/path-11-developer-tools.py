"""Path 11: developer tools (CC-1, CC-2). The shared runner of the installed-program table starts this file and brings
`v3home`, the installed Home; app_journey.py beside it runs on its own."""
import contextlib
import json
import os
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

import app_journey
from v3home import ROOT, Case, NoResult, NotConnected, Outside, said

ROOM = 2 * 1024 ** 3


def builder(pin, folder):
    """Ask this machine whether it can run the pinned amd64 builder now, with a folder of ours in it as the build has
    them. If not, that is no word about the program."""
    image, engine = pin["builder_image"], shutil.which("docker") or shutil.which("podman")  # the order elastos uses
    if not engine or subprocess.run([engine, "image", "inspect", image], capture_output=True).returncode:
        raise Outside("tool", f"this machine needs docker or podman with {image} already fetched")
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
        raise Outside("tool", f"this machine cannot run the amd64 builder: {said(tried.stderr or tried.stdout)}")
    answer = shared / "answer"
    if not answer.is_file() or answer.read_text() != shared.name:
        raise NoResult("the builder cannot read and write a folder of this machine")
    # The build also reads this machine's own copy of the wasm32 library, and it needs some room.
    rustup = Path(os.environ.get("RUSTUP_HOME") or Path.home() / ".rustup")
    if not list(rustup.glob(f"toolchains/{pin['rust_channel']}-*/lib/rustlib/wasm32-unknown-unknown")):
        raise Outside("tool", f"this machine needs the wasm32-unknown-unknown target of Rust {pin['rust_channel']}")
    if shutil.disk_usage(os.environ["V3_WORK"]).free < ROOM:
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


with Case("CC-1", "CC-2") as case:
    home = case.home().install().start()
    home.enrol()

    with case.check("CC-1") as proven:
        began = time.monotonic()
        project, bundle = home.new_app()
        if not home.has_command("capsule", "dev"):
            raise NotConnected("a new app can be created and built, but the preview command that CC-1 also promises "
                               "does not exist")
        built = json.loads(home.build_app(project, "--replace", "--json"))
        program = app_journey.Program(home.elastos, home.env, lambda what: home.record(home.installed(), what))
        app_journey.check_build(program, project, built)
        signed = json.loads(program.run(project, "capsule", "sign", "--json"))
        # In the preview: no Home is needed, and the Home beside it stays as it is.
        store = home.data / "capsules/by-cid"
        before = sorted(store.rglob("*")), (home.data / "config.toml").read_bytes()
        app_journey.preview(program, project, home.data, built, signed)
        seen = app_journey.in_browser(program, project, signed, ROOT / "scripts/app-preview-browser.mjs")
        app_journey.refusals(program, project, home.folder / "someone-else")
        assert before == (sorted(store.rglob("*")), (home.data / "config.toml").read_bytes()), "the preview changed this Home"
        # The same signed app in the installed Home.
        home.trust_publisher(signed)
        accepted, cid = home.stage(bundle, signed["signature_file"])
        assert accepted, f"the new app was refused: {cid}"
        launched = home.launch(cid)
        assert launched.status == 200, f"the new app does not start: {launched}"
        screen = home.frame(launched.json["id"], "Starter")
        # The request that Home's own page sends for a press.
        pressed = home.post("/api/apps/home/press", {"app": launched.json["id"], "action": "increment",
                                                     "revision": screen["revision"]})
        assert pressed.status == 204, f"the press was answered with {pressed}"
        home.frame(launched.json["id"], "Presses: 1")
        app_journey.crash(program, project)
        app_journey.change(program, project)
        took = time.monotonic() - began
        assert took < 600, f"the journey took {took:.0f} s; the limit is 10 minutes"
        tried = app_journey.record_refusal(program, project, home.data)
        if not seen:
            raise NoResult("this machine has no browser for tests, so nobody looked at the preview's page")
        if not tried:
            raise NotConnected(f"create, build, sign, preview and use work in {took:.0f} s; an app whose "
                               "built-in record was changed cannot be tried, because this program builds none (KIT-2)")
        proven(f"with only the installed program, a new app was created, built, signed, previewed, seen in a browser, "
               f"installed and used in {took:.0f} s; the preview refused an unsigned app, a changed app, another "
               "person's app and an app with a changed record")

    with case.check("CC-2") as proven:
        tool, tools = ROOT / "scripts/cc2-cross-os-cid-check.sh", ROOT / "tools/capsule-builder"
        if not tool.is_file() or not (tools / "macos-receipt.json").is_file():
            raise NotConnected("this commit has no cross-system build check")
        pin = json.loads((tools / "builder-pin.json").read_text())
        builder(pin, home.folder)
        with ours():
            home.run("init", "cc2-app", "--type", "bus2")
            app, receipt = home.folder / "cc2-app", home.folder / "cc2-receipt.json"
            subprocess.run(["cargo", "fetch", "--locked", "--manifest-path", str(app / "Cargo.toml")],
                           env=home.env, capture_output=True, text=True, check=True)
            # A developer's command: it reads no Home, and the container engine finds its settings in the real HOME.
            # The engine's virtual machine on a Mac must be able to see the scratch folder, so it is not in /tmp.
            env = {name: value for name, value in os.environ.items() if not name.startswith("PYTHON")}
            home.record(home.installed(), "command capsule build")
            # The script builds twice from different folders, changes one byte, and tries seven bad inputs.
            subprocess.run([str(tool), "build", "--elastos", str(home.elastos), "--scaffold", str(app), "--out-receipt",
                            str(receipt)], env=dict(env, TMPDIR=str(home.folder)), capture_output=True, text=True,
                           timeout=1800, check=True)
            live, record = (json.loads(path.read_text()) for path in (receipt, tools / "macos-receipt.json"))
            # Every system compares with the same committed values, so passing on each at one commit means that
            # their fingerprints are equal to each other. First the inputs: a record of other ones must be made again.
            for key in ("starter_source_sha256", "cargo_lock_sha256", "builder_pin_sha256", "bundle_cid",
                        "component_sha256"):
                assert live[key] == record[key], f"{key} differs: here {live[key]}, record {record[key]}"
        proven(f"the installed program builds the starter app to {live['bundle_cid']}, the same on every system")
