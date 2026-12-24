"""Path 22: a paid app from another person (E2E-2).

Dora publishes a paid app from her Home. Maya finds it in her Marketplace and does everything on her Home's pages, in a
real browser: scripts/journey-paid-app.mjs is what she does. Then she gives her copy to Sam, who does not have the pass.

The app and the chain are those of path 5: a real app that checks the proof it gets, and two servers of the test that say
who holds the pass. No live chain and no money: in 3.0 a person gets a pass outside Home, and here the test hands it out.
What path 5 tries itself is not tried again: old, foreign and changed proofs, servers that disagree, a slow chain.
"""
import json
import shutil
from pathlib import Path

import journey
from path_parts import of_path
from two_homes import fixed_home, join_homes, publish
from v3home import Case

APP, ITEM = "pro-notes", 7


def with_chain(home, chain, gateway, ledger):
    """Tell this Home about the test's chain, with the installed program's own command."""
    servers = [part for url in chain.urls for part in ("--evidence-rpc-url", url)]
    home.run("protected-content-config", "generate-chain-config", "--data-dir", home.data,
             "--id", "local-test", "--display-name", "Local test", "--chain-id", "31337",
             "--rpc-url", chain.urls[0], *servers, "--rights-contract", gateway,
             "--authority-gateway-contract", gateway, "--mint-ledger", ledger,
             "--mint-pay-token", "0x" + "02" * 20, "--mint-asset-created-emitter", "0x" + "03" * 20)
    return home


with Case("E2E-2") as case:
    with case.check("E2E-2") as proven:
        five, thirteen = of_path(5), of_path(13)
        chain = five["LocalChain"]()
        dora, maya, sam = (fixed_home(case, name) for name in ("dora", "maya", "sam"))
        for home in (maya, sam):
            with_chain(home, chain, five["GATEWAY"], five["CONTRACT"])
        five["write_app"](dora.folder / APP, APP, five["build_app"](dora), item=str(ITEM))
        dora.run("sign-bundle", dora.folder / APP, "--out", dora.folder / "first.sig.json")  # makes her publisher key
        join_homes(dora, sam, first=maya)
        offer = publish(dora, dora.folder / APP)
        slots = maya.data / "capsules/by-cid"
        hers = {}

        def wallet(address):
            hers["wallet"] = address.lower()
            chain.wallets.append(hers["wallet"])

        def not_installed():
            apps = maya.data / "ElastOS/System/Auth/installed-apps.json"
            assert not apps.exists() or offer["bundle_cid"] not in apps.read_text(), "Home lists the app without the pass"

        def move_pass(held):
            chain.holders = {(hers["wallet"], ITEM)} if held else set()

        buyer = journey.Journey(case, "E2E-2")
        buyer.browser("journey-paid-app.mjs", maya.origin, json.dumps(
            {"name": APP, "key": thirteen["fingerprint"](offer["publisher_did"])}),
            wallet=wallet, not_installed=not_installed, **{"pass": move_pass})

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
        buyer.end(proven, "a person buys, installs and opens a paid app of somebody else, and a copy does not open")
