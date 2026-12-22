"""Path 11: developer tools (CC-1, CC-2, KIT-1). The shared runner of the installed-program table starts this file and
brings `v3home`, the installed Home; app_journey.py beside it runs on its own."""
import json
import time

import app_journey
from v3home import Case, NotConnected, said

with Case("CC-1", "CC-2", "KIT-1") as case:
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
        signed = json.loads(program.run(project, "capsule", "sign", "--json"))
        # In the preview: no Home is needed, and the Home beside it stays as it is.
        store = home.data / "capsules/by-cid"
        before = sorted(store.rglob("*")), (home.data / "config.toml").read_bytes()
        app_journey.preview(program, project, home.data, built, signed)
        app_journey.refusals(program, project, home.folder / "someone-else")
        assert before == (sorted(store.rglob("*")), (home.data / "config.toml").read_bytes()), "the preview changed this Home"
        # The same signed app in the installed Home.
        home.trust_publisher(signed)
        accepted, cid = home.stage(bundle, signed["signature_file"])
        assert accepted, f"the new app was refused: {cid}"
        launched = home.launch(cid)
        assert launched.status == 200, f"the new app does not start: {launched}"
        screen = home.frame(launched.json["id"], "Starter")
        home.press(launched.json["id"], "increment", screen["revision"])
        home.frame(launched.json["id"], "Presses: 1")
        app_journey.crash(program, project)
        app_journey.change(program, project)
        took = time.monotonic() - began
        assert took < 600, f"the journey took {took:.0f} s; the limit is 10 minutes"
        if not app_journey.record_refusal(program, project, home.data):
            raise NotConnected(f"create, build, sign, preview and use work in {took:.0f} s; an app whose "
                               "built-in record was changed cannot be tried, because this program builds none (KIT-2)")
        proven(f"with only the installed program, a new app was created, built, signed, previewed, installed and used "
               f"in {took:.0f} s; the preview refused an unsigned app, a changed app, another person's app and an app "
               "with a changed record")

    with case.check("CC-2"):
        _, help_text, _ = home.command("capsule", "build", "--help")
        if "--hermetic" not in help_text and "--reproducible" not in help_text:
            raise NotConnected("`elastos capsule build` has no option for the pinned builder, so two computers cannot be "
                               "shown to build the same app")
        code, out, err = home.command("capsule", "build", home.folder / "notes-demo", "--hermetic", timeout=900)
        if code:
            raise NotConnected(f"the pinned builder did not run here: {said(err or out)}")
        raise NotConnected("the pinned builder runs; the CC-2 owner compares the result with a second system")

    with case.check("KIT-1"):
        if "elastos-capsule-os" not in (home.folder / "notes-demo/Cargo.toml").read_text():
            raise NotConnected("a new project does not use the app library elastos-capsule-os")
        raise NotConnected("a new project uses the app library; the KIT-1 owner adds the screen and builder tests")
