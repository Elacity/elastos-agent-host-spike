"""Path 22: a paid app from another person (E2E-2).

Dora makes a paid app in the form that every new project has, turns paid apps on in her Home with a press, and puts the pass
up for sale there: scripts/journey-paid-app-sell.mjs is what she does. She publishes the app from her Home. Maya finds it in her Marketplace, sees its price, buys its pass with her Home's
Wallet, and does all of it in a real browser, also when it goes wrong. Then she gives her copy to Sam, who does not have the pass.

The app is the starter of `elastos capsule init --paid` as it comes, and checks the proof it gets. The chain is
local_market.py: two servers of the test that these Homes take for Base. What Home sends there is really signed and really
checked, by wallets made for this test, with money that is a number in the test. No live chain is asked and nothing of value
moves. A last, new Home only turns paid apps on: it then knows the real chain by itself, and asks it nothing.
Each Home installs the publisher's release archives. Each size starts with new people and a fresh test chain.
What path 5 tries itself is not tried again: old, foreign and changed proofs, servers that disagree, a slow chain.
"""
import json
import shutil
import sys
import time
from pathlib import Path

import app_journey
import journey
import kit_journey
import release_apps
import v3home
from large_screen import Page
from types import SimpleNamespace
from local_market import FEE, market
from path_parts import of_path
from two_homes import DIRECT, fixed_home, join_homes, publish
from v3home import Case

APP, ITEM, PRICE, COPIES = "pro-notes", 7, 10**16, 1000
OPEN = "Thank you. This is what you paid for."
CLOSED = "This app stays closed until Home finds your pass."
PURSE = 10**17  # what a wallet gets when it gets money


def with_chain(home, chain, gateway, ledger):
    """Tell this Home about the test's chain, with the installed program's own command. Wallet signs for Base."""
    servers = [part for url in chain.urls for part in ("--evidence-rpc-url", url)]
    home.run("protected-content-config", "generate-chain-config", "--data-dir", home.data,
             "--id", "base-mainnet", "--display-name", "Base", "--chain-id", "8453",
             "--rpc-url", chain.urls[0], *servers, "--rights-contract", gateway,
             "--authority-gateway-contract", gateway, "--mint-ledger", ledger,
             "--mint-pay-token", "0x" + "00" * 20, "--mint-asset-created-emitter", "0x" + "03" * 20)
    return home


def paid_project(home):
    """A new paid app as its maker begins it: `elastos capsule init --paid`. Before its pass exists, the build says what to do."""
    # Her own Home's folder is the only one that these commands know. Rust itself is the one of this computer.
    maker = app_journey.Program(home.elastos, dict(home.env, CARGO_TARGET_DIR=str(home.folder / "app-target")))
    assert Path(home.env["HOME"]) == home.folder or home.folder in Path(home.env["HOME"]).parents, "this is not her Home"
    maker.run(home.folder, "capsule", "init", APP, "--paid")
    project = home.folder / APP
    kit_journey.native_tests(maker, project, "without_a_pass_the_content_stays_away")
    for words in (("build",), ("pass",)):
        code, _, err = maker.command(project, "capsule", *words)
        assert code != 0 and "Paid apps" in err, f"`capsule {words[0]}` before the pass says: {err}"
    return maker, project


def paid_bundle(maker, project, item, dependency):
    """The same project with its item, built and signed. The starter's own words are left as they are."""
    said = maker.run(project, "capsule", "pass")
    assert item in said, f"`capsule pass` names another item: {said}"
    manifest = project / "capsule.json"
    card = json.loads(manifest.read_text())
    card["requires"] = [{"name": dependency["name"], "kind": "capsule", "cid": dependency["bundle_cid"]}]
    manifest.write_text(json.dumps(card))
    maker.run(project, "capsule", "build")
    signed = json.loads(maker.run(project, "capsule", "sign", "--json"))
    return project / "dist/bundle", signed


def release_home(case, name):
    apps = ("home", "home-desk", "system", "inbox", "library", "marketplace", "wallet")
    home = fixed_home(case, name, lambda h: release_apps.install(h, apps))
    release_apps.record(home)
    for app in ("home-desk", "marketplace", "wallet"):
        card = json.loads((home.data / "capsules" / app / "capsule.json").read_text())
        assert card["execution"] == "component", f"{app} still opens as a page"
    return home


def copy_part(home, slots, cid):
    accepted, staged = home.stage(slots / cid, slots / f"{cid}.sig.json")
    assert accepted and staged == cid, f"Home could not stage the same dependency: {staged}"


def launch(home, cid):
    reply = home.launch(cid)
    assert reply.status == 200, f"the holder could not open the starter: {reply}"
    app = reply.json["id"]
    return app, home.frame(app, OPEN)


def walk(case, steps, size):
    five, thirteen = of_path(5), of_path(13)
    chain = market(five, ITEM)
    # Only the archives supply the installed apps. The other paths above set PAGES on import.
    v3home.PAGES = ()
    homes = []
    try:
        for name in ("dora", "maya", "sam", "nina", "preview"):
            homes.append(release_home(case, f"{name}-{size}"))
        dora, maya, sam, nina, preview = homes
        for home in (dora, maya, sam, preview):
            with_chain(home, chain, five["GATEWAY"], five["CONTRACT"])
        # Her Home has the settings of the test's chain, and paid apps are off until she presses.
        # Installing a chain file alone enables compatibility with an older Home.
        for home in (dora, maya):
            home.run("config", "set", "paid_apps", "false")
        maker, project = paid_project(dora)
        maker.run(dora.folder, "sign-bundle", shutil.copytree(five["FREE"], dora.folder / "first"),
                  "--out", dora.folder / "first.sig.json")  # makes her publisher key
        join_homes(dora, sam, first=maya, later=(nina,))
        hers = {}

        def wallet_of(who):
            def made(address):
                hers[who] = address.lower()
                chain.wallets.append(hers[who])
            return made

        def money_for(who):
            def given():
                chain.money[hers[who]] = PURSE
            return given

        def sent(count):
            assert chain.payments() == count, f"Dora's wallet sent {chain.payments()} instructions and not {count}"
            assert not chain.wrong, f"her Home asked the chain something else: {chain.wrong[:2]}"

        def on_sale(text):
            assert (chain.sale.seller, chain.sale.price, chain.sale.copies) == (hers["maker"], PRICE, COPIES), f"the chain sells {chain.sale}"
            assert f"Item {ITEM} in the channel {five['CONTRACT'][:8]}…{five['CONTRACT'][-6:]}" in text, f"Home names another item: {text}"
            assert chain.sale.name.endswith(f"/{APP}/metadata.json"), f"the item on the chain is not named for the app: {chain.sale.name}"

        maker.run(dora.folder, "capsule", "init", "notes-tools")
        tools = dora.folder / "notes-tools"
        maker.run(tools, "capsule", "build")
        dependency = publish(dora, tools / "dist/bundle")
        bundle = project / "dist/bundle"

        def first_screen():
            # Render a real frame of the signed starter before adding the picture.
            built, signed = paid_bundle(maker, project, f"item {ITEM}", dependency)
            preview.start(env=DIRECT)
            preview.enrol("Preview")
            five["allow_chain"](preview)
            address, = five["new_wallets"](preview, 0)
            chain.wallets.append(address)
            chain.new_block(lambda: chain.holders.add((address, ITEM)))
            try:
                preview.trust_publisher(signed, APP)
                copy_part(preview, dora.data / "marketplace-published", dependency["bundle_cid"])
                accepted, cid = preview.stage(built, signed["signature_file"])
                assert accepted and cid == signed["cid"], f"the preview cannot open the signed app: {cid}"
                _, frame = launch(preview, cid)
                return frame
            finally:
                chain.new_block(lambda: chain.holders.discard((address, ITEM)))
                preview.stop()

        steps.browser("journey-paid-app-sell.mjs", dora.origin, json.dumps(
            {"name": APP, "price": "0.01", "copies": str(COPIES), "channel": five["CONTRACT"]}),
            size=size, preview=first_screen, wallet=wallet_of("maker"), money=money_for("maker"), sent=sent, on_sale=on_sale,
            allow=lambda: chain.makers.add(hers["maker"]), blocks=lambda: [chain.new_block() for _ in range(12)] and None)
        seller = chain.sale.seller
        assert chain.money[seller] == PURSE - FEE, "putting the pass up for sale cost something else than the fee"
        pictures = project / "screenshots"
        pictures.mkdir()
        shutil.copyfile(steps.screens / f"starter-{size}.png", pictures / "1.png")
        maker.run(project, "capsule", "build", "--replace")
        assert (bundle / "screenshots/1.png").read_bytes() == (pictures / "1.png").read_bytes()
        # publish signs the final bundle, including the picture.
        offer = publish(dora, bundle)
        assert offer["dependencies"] == [[dependency["name"], dependency["bundle_cid"]]]
        assert len(offer["screenshots"]) == 1
        assert offer["access"] == {"chain": "base-mainnet", "contract": five["CONTRACT"], "item_id": str(ITEM)}, f"the offer names another item: {offer}"
        assert "elastos:access@0.1" in offer["wit_interfaces"], f"the app is not in the form of new projects: {offer}"
        assert chain.sale.name == f"elastos-app:{offer['publisher_did']}/{APP}/metadata.json", "the item and the offer do not name each other"
        first = chain.payments()  # Dora's own
        slots = maya.data / "capsules/by-cid"
        def not_installed():
            apps = maya.data / "ElastOS/System/Auth/installed-apps.json"
            assert not apps.exists() or offer["bundle_cid"] not in apps.read_text(), "Home lists the app without the pass"
            assert not (slots / dependency["bundle_cid"]).exists(), "a preview kept the dependency before approval"

        def payments(sent, confirmed):
            """What left Maya's wallet, counted by the chain and not by Home."""
            if sent == 0:
                not_installed()
            deadline = time.monotonic() + 30
            sent += first
            while chain.payments() < sent and time.monotonic() < deadline:
                time.sleep(0.2)
            assert chain.payments() == sent, f"{chain.payments()} payments were sent and not {sent}"
            left = PURSE - confirmed * (PRICE + FEE)
            assert chain.money[hers["wallet"]] == left, f"the wallet has {chain.money[hers['wallet']]} and not {left}"

        def block():
            chain.new_block()

        def move_pass(held):
            chain.new_block(lambda: setattr(chain, "holders", {(hers["wallet"], ITEM)} if held else set()))

        buyer = steps
        try:
            buyer.browser("journey-paid-app.mjs", maya.origin, json.dumps(
                {"name": APP, "key": thirteen["fingerprint"](offer["publisher_did"]), "seller": seller, "gateway": five["GATEWAY"]}),
                size=size, wallet=wallet_of("wallet"), not_installed=not_installed, money=money_for("wallet"), payments=payments, block=block,
                **{"pass": move_pass})
        finally:
            if chain.wrong:
                print(f"the chain could not answer: {chain.wrong[:3]}", file=sys.stderr, flush=True)
        assert chain.money[seller] == PURSE - FEE + PRICE and chain.copies == COPIES - 1, "the seller got another sum than the price"

        with buyer.step("a copy on a friend's Home does not open", size):
            sam.enrol("Sam")
            five["allow_chain"](sam)
            friends = five["new_wallets"](sam, 1)
            chain.wallets += friends
            assert (slots / dependency["bundle_cid"] / "capsule.json").is_file()
            copy, signature = sam.folder / APP, sam.folder / "copy.sig.json"
            shutil.copytree(slots / offer["bundle_cid"], copy)
            shutil.copy(slots / f"{offer['bundle_cid']}.sig.json", signature)
            sam.trust_publisher({"signer_did": offer["publisher_did"]}, APP)
            copy_part(sam, slots, dependency["bundle_cid"])
            accepted, cid = sam.stage(copy, signature)
            assert accepted and cid == offer["bundle_cid"], f"the copy is not the app that Maya has: {cid}"
            five["refused"](sam, cid, 403, five["DENIED"], "a copy on the Home of a person without the pass")
            assert (hers["wallet"], ITEM) in chain.holders, "nobody holds the pass, so the refusal shows nothing"
            # The same installed bytes, now running. Lend a test pass for launch
            # only, then take it back and ask the starter itself to check again.
            lent = (friends[0], ITEM)
            chain.new_block(lambda: chain.holders.add(lent))
            try:
                app, frame = launch(sam, cid)
            finally:
                chain.new_block(lambda: chain.holders.discard(lent))
            assert five["press"](sam, app, "again", frame["revision"]).status == 204
            closed = json.dumps(sam.frame(app, CLOSED)["nodes"])
            assert OPEN not in closed and "Check again" in closed, closed
            kit_journey.native_tests(maker, project, "without_a_pass_the_content_stays_away")
            payments(1, 1)
        assert not chain.wrong, f"a Home asked the chain something else: {chain.wrong[:2]}"
        with buyer.step("a new Home knows the chain of the passes after one press", size):
            api = "/api/apps/marketplace/"
            # Sam's Marketplace has the offer too. The test itself opened that Home, so it can read it there.
            table, seen = sam.open_app("marketplace"), []

            def arrived():
                seen[:] = [row for row in sam.app(api + "capsules", token=table).json["capsules"] if row["name"] == APP]
                return seen

            assert sam.until(arrived, 120), "the offer never came to Sam's Marketplace"
            announcement = seen[0]["announcement"]
            sam.stop()
            nina.start(env=DIRECT)
            nina.enrol("Nina")
            opened = nina.ok("/api/apps/home/launch", {"target": "marketplace", "query": {"home_origin": nina.origin}})
            market_page = Page(SimpleNamespace(home=nina), "marketplace", opened)
            page = market_page.token
            # Home's page says that the window is there. Marketplace asks for nothing before somebody looks.
            market_page.look()
            market_page.say({"window_shown": "wide"})
            settings = nina.data / "protected-content/chain-provider.json"
            before = nina.app(api + "passes", token=page).json
            assert before["on"] is False and not settings.exists(), f"a new Home has paid apps on: {before}"
            look = lambda: nina.app(api + "capsules/pass", {"announcement": announcement}, token=page).json
            assert look()["code"] == "paid_apps_off", f"the price of a pass in a new Home: {look()}"
            market_page.see("Paid apps").does({"pressed": "paid-apps"}, "Turn on paid apps")
            market_page.does({"pressed": "paid-on"}, "Turn off paid apps")
            assert json.loads(settings.read_text())["protected_content_network"]["chain_id"] == 8453, "it knows another chain"
            # It may not ask the real chain yet, and says so instead of a price. Nobody allowed an address here.
            assert look()["code"] == "pass_unchecked", f"after the switch: {look()}"
            needs = nina.app(api + "web-access", token=page).json
            assert needs["can_allow"] and any(need["purpose"] == "purchases" for need in needs["needs"]), f"Home names no address to allow: {needs}"
            market_page.does({"pressed": "paid-off"}, "Turn on paid apps")
            assert look()["code"] == "paid_apps_off"
    finally:
        for home in homes:
            home.stop()
        for server in chain.servers:
            server.shutdown()
            server.server_close()


with Case("E2E-2") as case:
    with case.check("E2E-2") as proven:
        sizes = ("desk", "phone")
        steps = journey.Journey(case, "E2E-2", sizes=sizes)
        failures = []
        for size in sizes:
            try:
                walk(case, steps, size)
            except (AssertionError, v3home.NoResult) as error:
                failures.append((size, error))
        if failures:
            reasons = "; ".join(f"{size}: {error}" for size, error in failures)
            if any(isinstance(error, AssertionError) for _, error in failures):
                raise AssertionError(reasons)
            if any(not isinstance(error, v3home.Outside) for _, error in failures):
                raise v3home.NoResult(reasons)
            # Its kind stands first and decides; the other size's reason is kept behind it.
            first = failures[0][1]
            first.args = ("; ".join([str(first), *(f"{size}: {error}" for size, error in failures[1:])]),)
            raise first
        steps.end(proven, "At desk and phone size a maker sells a pass. A buyer installs and opens the app. A copy stays closed without the pass.")
