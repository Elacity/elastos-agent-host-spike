"""Path 2: app install and admission (CORE-1, BUS-1, NS-1, KIT-2)."""
import hashlib
import json
import shutil

import local_names
from v3home import ROOT, Case, NotConnected, edit_manifest

PACKAGES = {"elastos:core@0.1": "core-0.1", "elastos:ui@0.2": "ui-0.2"}


def copy(bundle, name):
    folder = bundle.parent.parent.parent / name / "bundle"
    shutil.copytree(bundle, folder)
    return folder


def app_that_needs(home, bundle, name, part):
    """The app again under another name, signed, with one part it needs: (folder, signature file, its cid)."""
    folder = copy(bundle, name)
    edit_manifest(folder, name=name, requires=[dict(part, kind="capsule")])
    signed, seal = home.sign(folder)
    return folder, seal, signed["cid"]


def shows(home, launched, title):
    """The app that was started really is this one: only its screen has this title."""
    assert launched.status == 200, f"the app {title} does not start: {launched}"
    home.frame(launched.json["id"], title)


with Case("CORE-1", "BUS-1", "NS-1", "KIT-2") as case:
    home = case.home().install().start()
    home.enrol()
    _, bundle = home.new_app(title="The first app")
    signed, signature = home.sign(bundle)

    with case.check("CORE-1") as proven:
        home.refused(bundle, signature, "bundle_signature_not_accepted", "bundle_trust_set_empty")
        home.trust_publisher(signed)
        changed = copy(bundle, "changed")
        with (changed / "notes-demo.component.wasm").open("ab") as wasm:
            wasm.write(b"\0")
        home.refused(changed, signature, "bundle_signature_names_another_cid")
        # The unchanged app with its right content ID and its approved publisher, but with the signature this publisher
        # gave to other content. Everything fits except the signature, so only checking it can refuse this app.
        other = json.loads(home.sign(changed)[1].read_text())
        seal = json.loads(signature.read_text())
        assert other["signer_did"] == seal["signer_did"] and other["cid"] != seal["cid"], "the test's two signatures"
        forged = home.folder / "forged.sig.json"
        forged.write_text(json.dumps(dict(seal, signature=other["signature"])))
        home.refused(bundle, forged, "bundle_signature_not_accepted")
        accepted, cid = home.stage(bundle, signature)
        assert accepted and cid == signed["cid"], f"the signed app was refused: {cid}"
        shows(home, home.launch(cid), "The first app")
        # The parts an app needs are named by their exact content.
        edit_manifest(copy(bundle, "absent-2"), name="absent-2")
        absent = home.sign(home.folder / "absent-2/bundle")[0]["cid"]
        _, second = home.new_app("second-app", title="The second app")
        folder, seal, expected = app_that_needs(home, second, "needs-part", dict(name="notes-demo", cid=cid))
        accepted, whole = home.stage(folder, seal)
        assert accepted and whole == expected, f"an app whose part is installed was refused: {whole}"
        shows(home, home.launch(whole), "The second app")
        for name, part, code in (
                ("needs-absent", dict(name="absent-2", cid=absent), "bundle_missing"),
                ("needs-other-name", dict(name="another-app", cid=cid), "bundle_requirement_mismatch"),
                ("needs-unpinned", dict(name="notes-demo"), "bundle_requirement_unpinned")):
            home.refused(*app_that_needs(home, bundle, name, part)[:2], code, at_launch=True)
        # What a person does with the two apps: add them to Home and open them from its launcher.
        home.add_app(bundle, cid)
        home.add_app(folder, whole)
        for name, content, title in (("notes-demo", cid, "The first app"), ("needs-part", whole, "The second app")):
            home.frame(home.open_from_launcher(name, content), title)
        proven("only a signed, unchanged app of an approved publisher installs, a person can add it to Home and "
               "open it from the launcher, and the parts it needs must be there under their exact content and name")

    with case.check("BUS-1") as proven:
        modular = copy(bundle, "modular")
        edit_manifest(modular, bus_contract=None, wit_world_sha256=None, wit_interfaces={
            name: hashlib.sha256((ROOT / "elastos/wit/packages" / folder / "package.wit").read_bytes()).hexdigest()
            for name, folder in PACKAGES.items()})
        accepted, cid = home.install_app(modular)
        launched = home.launch(cid) if accepted else cid
        if not accepted or launched.status != 200:
            raise NotConnected("an app that names its interfaces one by one "
                               + ("installs but cannot start: " if accepted else "is refused: ") + str(launched))
        raise NotConnected("a manifest with wit_interfaces starts, but this app was built for the old single "
                             "interface; the BUS-1 owner adds a really modular app here")

    with case.check("NS-1") as proven:
        local_names.prove(case, home, proven)

    with case.check("KIT-2"):
        if not (bundle / "record.json").exists() and b"elastos.module.v1" not in \
                (bundle / "notes-demo.component.wasm").read_bytes():
            raise NotConnected("the built and signed app carries no module record, so Home has none to check")
        raise NotConnected("the app carries a module record; the KIT-2 owner adds a good one that installs and one "
                           "whose signature is wrong and is refused for exactly that")
