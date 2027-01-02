"""Path 11: developer tools (CC-1, CC-2). The shared runner of the installed-program table starts this file and brings
`v3home`, the installed Home; app_journey.py beside it runs on its own.

CC-1: A script takes a developer's steps from a new app to its preview in less than 10 minutes. The app library comes with
each project and is not published yet.
The script exercises an active Home and two clean machines. One has the full release and one has only elastos.
Each clean machine starts with Rust, the system build tools and an empty crate cache.
A third computer has what `install.sh --install-only` leaves, before any setup."""
import json
import os
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

import app_journey
import clean_machine
import sealed_builder
from sealed_builder import ours
from v3home import ROOT, Case, NoResult, NotConnected, Outside

ROOM = 2 * 1024 ** 3


def builder(pin, folder):
    sealed_builder.ask(pin, folder, ROOM)


def crates_io():
    """A new developer's first build fetches its crates from the public registry. A registry that is down says nothing
    about the program."""
    for address in ("https://index.crates.io/config.json", "https://static.crates.io/crates/cfg-if/cfg-if-1.0.0.crate"):
        try:
            request = urllib.request.Request(address, headers={"User-Agent": "v3-acceptance"})
            with urllib.request.urlopen(request, timeout=30) as answer:
                answer.read()
        except OSError as error:
            raise Outside("service", f"not proven: {address} gives no answer: {error}") from error


def on_a_clean_machine(home, *, binary_only):
    """Return the elapsed seconds and whether the browser saw the preview. Start the clock before the first copy."""
    seen, real = [], Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    away = (ROOT, Path(__file__), Path(os.environ["V3_BIN"]), home.folder, Path(home.env["CARGO_HOME"]) / "registry",
            real / ("Library/Application Support/elastos" if sys.platform == "darwin" else ".local/share/elastos"))

    def clean(folder):
        machine = clean_machine.CleanMachine(folder, away)
        return machine, machine.environment(home.env["RUSTUP_TOOLCHAIN"])

    def journey(program, folder, data):
        app_journey.whole(program, folder, data, lambda project, signed: seen.append(app_journey.in_browser(
            program, project, signed, ROOT / "scripts/app-preview-browser.mjs")))
    crates_io()
    try:
        took = app_journey.with_new_developer(journey, place=os.environ["V3_WORK"], clean=clean, used=home.record,
                                               binary_only=binary_only)
    except AssertionError:
        crates_io()  # when the registry went away in the middle, nobody can say whose fault it is
        raise
    return took, seen == [True]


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
        # The same signed app, installed and opened from Home's launcher.
        home.trust_publisher(signed)
        accepted, cid = home.stage(bundle, signed["signature_file"])
        assert accepted, f"the new app was refused: {cid}"
        home.add_app(bundle, cid)
        app = home.open_from_launcher("notes-demo", cid)
        screen = home.frame(app, "Starter")
        # The requests that Home's own page sends for a press and a note.
        pressed = home.post("/api/apps/home/press", {"app": app, "action": "increment",
                                                     "revision": screen["revision"]})
        assert pressed.status == 204, f"the press was answered with {pressed}"
        after_press = home.frame(app, "Presses: 1")
        submitted = home.post("/api/apps/home/frame/submit", {"app": app, "action": "note",
                                                              "revision": after_press["revision"],
                                                              "text": app_journey.SHOWN})
        assert submitted.status == 200, f"the note was answered with {submitted}"
        home.frame(app, app_journey.SHOWN)
        app_journey.crash(program, project)
        app_journey.change(program, project)
        took = time.monotonic() - began
        assert took < 600, f"the journey took {took:.0f} s; the limit is 10 minutes"
        tried = app_journey.record_refusal(program, project, home.data)
        app_journey.before_setup(case.home("before-setup"), home)
        installed, seen_installed = on_a_clean_machine(home, binary_only=False)
        alone, seen_alone = on_a_clean_machine(home, binary_only=True)
        if not (seen and seen_installed and seen_alone):
            raise Outside("tool", "this machine has no browser for tests, so nobody looked at the preview's page")
        if not tried:
            raise NotConnected(f"create, build, sign, preview and use work in {took:.0f} s; an app whose "
                               "built-in record was changed cannot be tried, because this program builds none (KIT-2)")
        proven("With Rust and the system build tools, the script created, built, signed, previewed, used and changed a new app "
               f"in a browser in {alone:.0f} s with elastos alone and {installed:.0f} s with the full release. "
               "Both started with an empty crate cache. Beside an "
               f"installed Home the same, installed and used, took {took:.0f} s; the preview refused an unsigned app, a changed app, another "
               "person's app and an app with a changed record. The first preview also works after an install without setup")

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
