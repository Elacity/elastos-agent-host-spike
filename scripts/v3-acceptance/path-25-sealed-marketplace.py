"""Path 25: Marketplace as a sealed app, on an installed Home (APP-3, the part of Marketplace).

Alice publishes an app from her Home. Bob has the sealed Marketplace: it runs in a confined process of its own, asks
Home for the catalog, and shows Alice's app with what it asks for, in words. Bob installs it with Home's question and
his passkey, opens it and gets the next version. Then Alice withdraws it; Bob reads that and removes it. Every step is
a click in a real browser, at desktop and at phone size. That an app of somebody else gets no answer of this service
without the person's own yes is shown by the tests of home_door.rs and resource_bridge.rs: Home's own command does not yet
publish an app that names elastos:ui@0.3 (`app_requires_bus_v2`), so nobody could install one here.

While Home opens Marketplace as a web page, this path says NOT CONNECTED.
"""
import base64
import json
import os
from pathlib import Path
import shutil
import subprocess

import v3home
from app_workers import lasting
from notes_app import APP, SAVE, SHOW, build
from two_homes import fixed_home, join_homes, publish
from v3home import ROOT, Case, NoResult, NotConnected, Outside, confined, one_line

MARKET = "marketplace"
SOURCE = ROOT / "capsules/marketplace/sealed"
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, MARKET, "library")))


def place_sealed(home):
    """The sealed app in the place of the page, as `ELASTOS_SEALED_MARKETPLACE=1` packs it for a release."""
    source = SOURCE if SOURCE.is_dir() else SOURCE.parent  # it moves up when the page goes
    manifest = json.loads((source / "capsule.json").read_text())
    if manifest.get("execution") != "component":
        raise NotConnected("this tree has no sealed Marketplace")
    program = manifest["entrypoint"]
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source)],
                           env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=900)
    if built.returncode:
        raise NoResult(f"the sealed Marketplace could not be built for this test: {built.stderr[-300:]}")
    folder = home.data / "capsules" / MARKET
    if folder.exists():
        shutil.rmtree(folder)
    folder.mkdir(mode=0o755)
    shutil.copy2(source / "capsule.json", folder)
    shutil.copy2(source / program, folder)
    shutil.copytree(source / "icons", folder / "icons")


def a_home(case, name):
    prepare = v3home.Home.install

    def install(self, edit=None):
        return prepare(self, lambda home: (edit(home) if edit else None, place_sealed(home)))

    v3home.Home.install = install
    try:
        home = fixed_home(case, name)
    finally:
        v3home.Home.install = prepare
    folder = (home.data / "capsules" / MARKET).resolve()
    named = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)],
                           capture_output=True, text=True, timeout=600, check=True).stdout.split()[-1]
    rows = home.data / "capsules/install-cids.json"
    known = json.loads(rows.read_text()) if rows.is_file() else {}
    rows.write_text(json.dumps({**known, str(folder): named}))
    return home


def is_sealed(home):
    """Home draws it on a page of its own, from what the app says in one confined process."""
    opened = home.ok("/api/apps/home/launch", {"target": MARKET, "query": {"home_origin": home.origin}})
    assert opened.get("launch_status") in (None, "", "launched"), f"Marketplace does not start: {one_line(opened)}"
    if not v3home.drawn(opened):
        raise NotConnected("Marketplace still opens as a web page")
    found = lasting(home)
    assert len(found) == 1, f"Marketplace runs in {len(found)} worker processes, not in one of its own"
    assert confined(next(iter(found))) is True, "the process of Marketplace is not confined by the operating system"
    for path in (f"/apps/{MARKET}/", f"/apps/{MARKET}/index.html", f"/apps/{MARKET}/marketplace.js"):
        assert home.get(path).status == 404, f"the page of before still answers at {path}"


def clicks(home, part, about):
    """One part of the journey in a real browser. Without a browser there is no result, never a pass."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = v3home.browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody clicked in Marketplace")
    key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(home.passkey.path)],
                         check=True, capture_output=True).stdout
    home.passkey.count += 1000
    owner = {"name": "Bob", "id": base64.b64encode(home.passkey.id).decode(),
             "key": base64.b64encode(key).decode(), "count": home.passkey.count}
    seen = {name: os.environ[name] for name in ("SMOKE_SCREENSHOTS",) if name in os.environ}
    done = subprocess.run([node, str(ROOT / "scripts/sealed-marketplace-installed-home-browser.mjs"), home.origin, part],
                          env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"], **seen),
                          input=json.dumps({"owner": owner, **about}), capture_output=True, text=True, timeout=900)
    home.record(home.running, f"Marketplace in a browser: {part}")
    home.passkey.count += 1000
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    assert done.returncode == 0, f"{part}: {one_line(done.stderr, 1800)}"
    assert f"PASS {part}" in done.stdout, f"{part} ended without saying so: {one_line(done.stdout)}"


def leads_to_the_models(home):
    """Assistant and System open Marketplace at the models. While it runs, the same run goes there."""
    def launch(**start):
        opened = home.ok("/api/apps/home/launch", {"target": MARKET, "query": {"home_origin": home.origin, **start}})
        return v3home.drawn(opened)[1:]

    first, _ = launch()
    run, token = launch(category="models")
    assert run == first, "Marketplace started a second time instead of going to the models"
    place = []

    def there():
        view = home.app(f"/api/apps/{MARKET}/screen/view?after=0&now=true&run={run}", token=token).json
        shown = {element["id"]: element["body"] for element in view["windows"][0]["elements"]}
        place[:] = [span["text"] for span in shown.get("place", {}).get("text", {}).get("spans", [])]
        return place == ["Models"]

    assert home.until(there, 60), f"Marketplace was opened at the models and shows {place}"


def leads_to_a_listing(home):
    """A link that somebody passed on opens Media. This Home cannot ask for the listing and says so; the link that Bob typed
    before stays in its field."""
    link = "elastos://bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"
    opened = home.ok("/api/apps/home/launch", {"target": MARKET, "query": {"home_origin": home.origin, "listing_uri": link}})
    _, run, token = v3home.drawn(opened)
    typed, seen = f"https://base.ela.city/asset/0x{'1' * 40}/5", []

    def there():
        view = home.app(f"/api/apps/{MARKET}/screen/view?after=0&now=true&run={run}", token=token).json
        shown = {element["id"]: element["body"] for element in view["windows"][0]["elements"]}
        seen[:] = [shown.get("place", {}).get("text", {}).get("spans", [{}])[0].get("text"),
                   shown.get("link", {}).get("field", {}).get("value"), shown.get("status", {}).get("status", {}).get("text")]
        return seen[0] == "Media" and seen[1] == typed and "could not be" in (seen[2] or "")

    assert home.until(there, 120), f"Marketplace was opened with a listing and shows {seen}"


def arrives(home, offer):
    """Another Home's offer comes in its own time. Whether it came is said here, and not by the wait for its tile."""
    opened = home.ok("/api/apps/home/launch", {"target": MARKET, "query": {"home_origin": home.origin}})
    token = v3home.token_of(opened)
    asked = lambda: home.app("/api/apps/marketplace/capsules", token=token)
    if not home.until(lambda: offer["bundle_cid"] in asked().text, 180):
        raise NoResult(f"the offer of version {offer['version']} did not reach this Home in 3 minutes: {one_line(asked().text)}")


def installed(home):
    return [(app["active_cid"], app["active_version"]) for app in home.ok("/api/home/apps")["apps"]]


with Case("MARKET-1") as case:
    with case.check("MARKET-1") as proven:
        alice, bob = fixed_home(case, "alice"), a_home(case, "bob")
        alice.run("capsule", "init", APP)
        project = alice.folder / APP
        first = build(alice, project, "0.1.0", SAVE)
        alice.run("sign-bundle", first, "--out", alice.folder / "first.sig.json")  # makes this Home's publisher key
        join_homes(alice, bob)
        bob.enrol("Bob")
        is_sealed(bob)
        one = publish(alice, first)
        about = {"app": APP, "key": one["publisher_fingerprint"], "asks": 'Read and write "note.txt" in its own folder.'}

        arrives(bob, one)
        clicks(bob, "look around", about)
        assert installed(bob) == [], "looking at an app installed it"
        clicks(bob, "say no", about)
        assert installed(bob) == [], "the app was installed although Bob said no"
        clicks(bob, "install", about)
        assert installed(bob) == [(one["bundle_cid"], "0.1.0")], f"Home lists {installed(bob)}"

        # The next version comes with a press in Marketplace, and Bob's data stays.
        two = publish(alice, build(alice, project, "0.2.0", SHOW))
        arrives(bob, two)
        clicks(bob, "update", {**about, "version": "0.2.0"})
        assert installed(bob) == [(two["bundle_cid"], "0.2.0")], f"the update did not land: {installed(bob)}"
        app = bob.open_from_launcher(APP, two["bundle_cid"])
        assert bob.settle(app, ("0.2.0 ",)).startswith("0.2.0 "), "the updated app does not run"

        # It stays so after a new start of Home, and the page of before does not come back.
        bob.stop()
        bob.start()
        is_sealed(bob)
        alice.run("catalog", "revoke", two["bundle_cid"], "--reason", "It had a fault")
        bob.run("catalog", "refresh", "--publisher", one["publisher_did"])
        clicks(bob, "withdrawn", about)
        clicks(bob, "remove", about)
        assert installed(bob) == [], f"the removed app is still listed: {installed(bob)}"
        leads_to_the_models(bob)

        # With protected content and numbered copies on there is more to see, and each place says how it stands.
        bob.stop()
        config = bob.data / "config.toml"
        config.write_text("protected_content = true\nowned_copies = true\n" + config.read_text())
        bob.start()
        is_sealed(bob)
        clicks(bob, "every place", about)
        leads_to_a_listing(bob)
        proven("on an installed Home Marketplace is a sealed app in a confined process of its own: with clicks at desktop and "
               "phone size a person finds another person's app, reads what it asks for, says no, installs it with Home's "
               "question and the passkey, updates it, reads that it was withdrawn and removes it; opened at the models it "
               "goes there while it runs, and with a listing's link to Media; with protected content and numbered copies on, "
               "each of its places says how it stands")
