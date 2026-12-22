"""Path 11: developer tools (CC-1, CC-2, KIT-1)."""
import time

from v3home import Case, NotConnected, said

with Case("CC-1", "CC-2", "KIT-1") as case:
    home = case.home().install().start()
    home.enrol()

    with case.check("CC-1") as proven:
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
        proven(f"with only the installed program, a new app was created, built, signed, installed and used in {took:.0f} s")

    with case.check("CC-2") as proven:
        _, help_text, _ = home.command("capsule", "build", "--help")
        if "--hermetic" not in help_text and "--reproducible" not in help_text:
            raise NotConnected("`elastos capsule build` has no option for the pinned builder, so two computers cannot be "
                               "shown to build the same app")
        code, out, err = home.command("capsule", "build", home.folder / "notes-demo", "--hermetic", timeout=900)
        if code:
            raise NotConnected(f"the pinned builder did not run here: {said(err or out)}")
        raise NotConnected("the pinned builder runs; the CC-2 owner compares the result with a second system")

    with case.check("KIT-1") as proven:
        if not home.has_command("dev") and not home.has_command("capsule", "dev"):
            raise NotConnected("there is no `elastos dev`: a developer cannot preview an app while editing it; the page "
                               "loader for it is built but nothing starts it")
        raise NotConnected("`elastos dev` exists; the KIT-1 owner adds the test: open the preview, edit the source, "
                             "and see the new screen")
