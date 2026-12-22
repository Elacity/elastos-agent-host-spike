"""Path 11: developer tools (CC-1, CC-2, KIT-1)."""
import time

from v3home import Case, NotConnected, said

with Case("CC-1", "CC-2", "KIT-1") as case:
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
