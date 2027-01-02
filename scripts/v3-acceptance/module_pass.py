"""CARRIER-1/PASS: the pass of a connection module. The second half of CARRIER-1 in path 9.

The user's wallet holds an NFT that serves as a pass for a connection module.
Here a signed module names such a pass. The chain is the one of path 5, which exists only in this process: two
local servers that say who holds the item. The owner cannot approve the module without the pass, uses it with the pass,
and loses it when the pass is gone; what nobody could ask changes nothing.
"""
import json
from pathlib import Path

import connection_modules as modules
import people_app
import two_homes
from v3home import NotConnected, edit_manifest

NEEDS = "This module needs a pass, and no wallet of yours holds it."
UNKNOWN = "Home could not find out whether you hold the pass of this module."
STOPS = 15  # seconds: Home itself waits 10 for a module that it stops (PATIENCE in connection_module.rs)
GONE = "The pass of this module is not in your wallet any more, so Home stopped the module."


def of_path_5():
    """The chain of path 5 and the people on it, without its journey."""
    text = Path(__file__).with_name("path-05-paid-content.py").read_text().split("\nwith Case(")[0]
    names = {"__name__": "path_5", "__file__": __file__}
    exec(compile(text, "path-05-paid-content.py", "exec"), names)
    return names


def approve(home, cid, inbox, proof=None):
    """The owner's yes in this window of Inbox: (the answer, the passkey's answer that was sent)."""
    asked = modules.card(home, cid)
    proof = proof or home.step_up("provider.install.approve", asked["request_binding"], inbox)
    return home.app("/api/apps/inbox/actions", {"action_id": asked["action_ref"]["action_id"], "step_up_token": proof},
                    token=inbox), proof


def what_system_says(home, cid):
    now = modules.seen(home)
    return now, next((entry for entry in now["modules"] if entry["bundle_cid"] == cid), None)


def left_out(home, cid, words):
    now, _ = what_system_says(home, cid)
    assert now["in_use"] is None and now["chosen"] == cid and now["problem"] == words, f"System says {now}, not {words!r}"
    # A module that Home stops while it runs has a moment to close what it opened. Nothing takes its place.
    home.until(lambda: not modules.ports(home), STOPS)
    built_in, others = modules.is_open(modules.built_in(home)), modules.ports(home)
    assert not built_in and not others, "Home connects in another way than its owner chose, without a word: " \
        f"the built-in connection is {'open' if built_in else 'closed'}, and it takes packets on {sorted(others)}"


def prove(case):
    path_5 = of_path_5()
    chain = path_5["LocalChain"]()
    home = two_homes.fixed_home(case, "pass", people_app.lay_out)
    people_app.record(home)
    urls = [part for url in chain.urls for part in ("--evidence-rpc-url", url)]
    contract, gateway = path_5["CONTRACT"], path_5["GATEWAY"]
    home.run("protected-content-config", "generate-chain-config", "--data-dir", home.data, "--id", "local-test",
             "--display-name", "Local test", "--chain-id", "31337", "--rpc-url", chain.urls[0], *urls,
             "--rights-contract", gateway, "--authority-gateway-contract", gateway, "--mint-ledger", contract,
             "--mint-pay-token", "0x" + "02" * 20, "--mint-asset-created-emitter", "0x" + "03" * 20)
    home.start(env=two_homes.DIRECT)
    home.enrol("Owner")
    if not modules.seen(home)["supported"]:
        raise NotConnected("the program of this build is one static file and cannot load a library, so it takes no module "
                           "and no pass. V3_RUNTIME=glibc tries the other program of a Linux release")
    path_5["allow_chain"](home)
    chain.wallets = path_5["new_wallets"](home, 1)
    holds = {(chain.wallets[0], 7)}

    bundle = modules.make_module(home, "with-a-pass")
    edit_manifest(bundle, access={"chain": "local-test", "contract": contract, "item_id": "7"})
    accepted, cid = home.install_app(bundle, "with-a-pass")
    assert accepted, f"a signed module with a pass is refused: {cid}"
    body = modules.card(home, cid)["body"]
    assert "comes with a pass" in body and f"local-test:{contract}:7" in body and "runs as part of Home itself" in body, \
        f"the card does not say what the module needs: {body}"

    # No pass is a no, and no answer is not a yes. The passkey's answer is not used up by either.
    inbox = home.open_app("inbox")
    refused, proof = approve(home, cid, inbox)
    assert refused.status != 200 and NEEDS in refused.text, f"a module is approved without its pass: {refused}"
    chain.gives(*holds)
    chain.down = True
    refused, proof = approve(home, cid, inbox, proof)
    assert refused.status != 200 and UNKNOWN in refused.text, f"a silent chain counts as a yes: {refused}"
    # Home's own Direct line is offered to everybody.
    assert what_system_says(home, cid)[1] is None, "a module without an approval is offered in System"
    chain.down = False
    chain.new_block()
    given, _ = approve(home, cid, inbox, proof)
    assert given.status == 200, f"who holds the pass cannot approve the module, or has to use the passkey again: {given}"
    assert modules.save(home, cid, passkey=True).status == 200, "the owner cannot choose the module"
    modules.restart(home)
    modules.uses(home, cid)
    assert what_system_says(home, cid)[1]["pass"]["held"] is True, "System does not say that the pass is there"

    # The chain is silent, also over a restart: the module goes on. Then the pass is sold, and Home finds out by itself.
    chain.down = True
    modules.restart(home)
    modules.uses(home, cid)
    chain.gives()
    chain.down = False
    assert home.until(lambda: modules.seen(home)["in_use"] is None, 180), "the module goes on without its pass"
    left_out(home, cid, GONE)
    assert what_system_says(home, cid)[1]["pass"]["held"] is False, "System does not say that the pass is gone"
    assert modules.save(home, cid, passkey=True).status == 409, "a module without its pass can be chosen"
    modules.restart(home)
    left_out(home, cid, NEEDS)

    # The pass comes back. A restart is all that is missing.
    chain.gives(*holds)
    assert modules.save(home, cid, passkey=True).status == 200, "the pass is back, and the module cannot be chosen"
    modules.restart(home)
    modules.uses(home, cid)
    # And the way back to the built-in connection needs no pass and no passkey.
    assert modules.save(home, None).status == 200, "the owner cannot go back"
    modules.restart(home)
    modules.uses_the_built_in(home)
    kept = json.loads((home.data / "ElastOS/System/Auth/connection-passes.json").read_text())
    assert not chain.wrong and list(kept["passes"]) == [cid], f"Home asked the chain something else: {chain.wrong}"
    return ("a signed module names a pass; without it, and while the chain is silent, the owner cannot approve the module, and "
            "the same answer of the passkey counts once the pass is there; Home then uses the module, also while the chain is "
            "silent; when the pass is sold Home stops the module by itself, says why, and leaves it out after a restart; with "
            "the pass back it runs again; the way back to the built-in connection needs neither")
