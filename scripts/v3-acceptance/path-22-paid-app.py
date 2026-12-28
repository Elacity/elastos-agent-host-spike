"""Path 22: a paid app from another person (E2E-2).

Dora publishes a paid app from her Home. Maya finds it in her Marketplace, sees its price, buys its pass with her Home's
Wallet, and does all of it on her Home's pages, in a real browser: scripts/journey-paid-app.mjs is what she does, also
when it goes wrong. Then she gives her copy to Sam, who does not have the pass.

The app is the one of path 5, a real app that checks the proof it gets. The chain is local_market.py: two servers of the
test that Maya's Home takes for Base. The payment that Home sends there is really signed and really checked, by a wallet
made for this test, with money that is a number in the test. No live chain is asked and nothing of value moves. Who puts
the pass up for sale is the test: Home cannot do that for an app yet, and the last step says so.
What path 5 tries itself is not tried again: old, foreign and changed proofs, servers that disagree, a slow chain.
"""
import json
import re
import shutil
import sys
import time
from pathlib import Path

import journey
from local_market import FEE, SELLER, market
from path_parts import of_path
from two_homes import fixed_home, join_homes, publish
from v3home import ROOT, Case, NotConnected

APP, ITEM, PRICE = "pro-notes", 7, 10**16
PURSE = 10**17  # what Maya's wallet gets when it gets money


def with_chain(home, chain, gateway, ledger):
    """Tell this Home about the test's chain, with the installed program's own command. Wallet signs for Base."""
    servers = [part for url in chain.urls for part in ("--evidence-rpc-url", url)]
    home.run("protected-content-config", "generate-chain-config", "--data-dir", home.data,
             "--id", "base-mainnet", "--display-name", "Base", "--chain-id", "8453",
             "--rpc-url", chain.urls[0], *servers, "--rights-contract", gateway,
             "--authority-gateway-contract", gateway, "--mint-ledger", ledger,
             "--mint-pay-token", "0x" + "02" * 20, "--mint-asset-created-emitter", "0x" + "03" * 20)
    return home


def app_for_base(source, folder):
    """The paid app of path 5, whose code and manifest name an item on the chain that Wallet can pay on."""
    shutil.copytree(source, folder)
    up = "../" * (len(source.relative_to(ROOT).parts) - 1)  # to the elastos folder
    for name, old, new in (("src/lib.rs", '"local-test:', '"base-mainnet:'), ("capsule.json", '"local-test"', '"base-mainnet"')):
        text = (folder / name).read_text()
        assert text.count(old) == 1, f"{name} names its chain in another way now"
        (folder / name).write_text(text.replace(old, new))
    # Its paths go up from its own place in the source tree.
    for name in ("src/lib.rs", "Cargo.toml"):
        text = (folder / name).read_text()
        for path in ("wit-bus-v2", "wit-access", "crates/elastos-common"):
            text = text.replace(f'"{up}{path}"', f'"{ROOT / "elastos" / path}"')
        (folder / name).write_text(text)
    (folder / "build.sh").write_text(f'exec "{ROOT}/scripts/build-component-capsule.sh" "{folder}"\n')
    return folder


with Case("E2E-2") as case:
    with case.check("E2E-2") as proven:
        five, thirteen = of_path(5), of_path(13)
        chain = market(five, ITEM, PRICE)
        dora, maya, sam = (fixed_home(case, name) for name in ("dora", "maya", "sam"))
        for home in (maya, sam):
            with_chain(home, chain, five["GATEWAY"], five["CONTRACT"])
        five["APP"] = app_for_base(five["APP"], dora.folder / "paid-app")
        five["write_app"](dora.folder / APP, APP, five["build_app"](dora), item=str(ITEM))
        dora.run("sign-bundle", dora.folder / APP, "--out", dora.folder / "first.sig.json")  # makes her publisher key
        join_homes(dora, sam, first=maya)
        offer = publish(dora, dora.folder / APP)
        assert offer["access"]["item_id"] == str(ITEM), f"the offer does not name the item that opens the app: {offer}"
        slots = maya.data / "capsules/by-cid"
        hers = {}

        def wallet(address):
            assert re.fullmatch("0x[0-9a-fA-F]{40}", address), f"Wallet gives out {address!r}, which is no address"
            hers["wallet"] = address.lower()
            chain.wallets.append(hers["wallet"])

        def not_installed():
            apps = maya.data / "ElastOS/System/Auth/installed-apps.json"
            assert not apps.exists() or offer["bundle_cid"] not in apps.read_text(), "Home lists the app without the pass"

        def money():
            chain.money[hers["wallet"]] = PURSE

        def payments(sent, confirmed):
            """What left Maya's wallet, counted by the chain and not by Home."""
            deadline = time.monotonic() + 30
            while chain.payments() < sent and time.monotonic() < deadline:
                time.sleep(0.2)
            assert chain.payments() == sent, f"{chain.payments()} payments were sent and not {sent}"
            left = PURSE - confirmed * (PRICE + FEE)
            assert chain.money[hers["wallet"]] == left, f"the wallet has {chain.money[hers['wallet']]} and not {left}"

        def block():
            chain.new_block()

        def move_pass(held):
            chain.holders = {(hers["wallet"], ITEM)} if held else set()

        buyer = journey.Journey(case, "E2E-2")
        try:
            buyer.browser("journey-paid-app.mjs", maya.origin, json.dumps(
                {"name": APP, "key": thirteen["fingerprint"](offer["publisher_did"]), "seller": SELLER}),
                wallet=wallet, not_installed=not_installed, money=money, payments=payments, block=block,
                **{"pass": move_pass})
        finally:
            if chain.wrong:
                print(f"the chain could not answer: {chain.wrong[:3]}", file=sys.stderr, flush=True)
        assert chain.money[SELLER] == PRICE and chain.copies == 999, "the seller got another sum than the price"

        with buyer.step("a copy on a friend's Home does not open"):
            sam.enrol("Sam")
            five["allow_chain"](sam)
            chain.wallets += five["new_wallets"](sam, 1)
            copy, signature = sam.folder / APP, sam.folder / "copy.sig.json"
            shutil.copytree(slots / offer["bundle_cid"], copy)
            shutil.copy(slots / f"{offer['bundle_cid']}.sig.json", signature)
            sam.trust_publisher({"signer_did": offer["publisher_did"]}, APP)
            accepted, cid = sam.stage(copy, signature)
            assert accepted and cid == offer["bundle_cid"], f"the copy is not the app that Maya has: {cid}"
            five["refused"](sam, cid, 403, five["DENIED"], "a copy on the Home of a person without the pass")
            assert (hers["wallet"], ITEM) in chain.holders, "nobody holds the pass, so the refusal shows nothing"
        assert not chain.wrong, f"a Home asked the chain something else: {chain.wrong[:2]}"
        with buyer.step("the publisher makes the pass and sets its price in Home"):
            raise NotConnected("Home can put files up for sale, and no app; here the test's chain has the pass on sale")
        buyer.end(proven, "a person buys, installs and opens a paid app of somebody else, and a copy does not open")
