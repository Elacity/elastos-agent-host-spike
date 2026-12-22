"""Path 5: paid content (PAID-1)."""
from v3home import Case, NotConnected, edit_manifest

POLICY = {"chain": "base-mainnet", "contract": "0x" + "11" * 20, "item_id": "1"}

with Case("PAID-1") as case:
    with case.check("PAID-1") as proven:
        home = case.home().install().start()
        home.enrol()
        _, bundle = home.new_app("paid-demo")
        edit_manifest(bundle, access=POLICY)
        accepted, cid = home.install_app(bundle, "paid-demo")
        if not accepted:
            raise NotConnected(f"a paid app cannot be installed at all: {cid}")
        launched = home.launch(cid)
        assert launched.status != 200, "a paid app started for a person who does not hold the item"
        if "does not hold" not in launched.text:
            raise NotConnected(f"a paid app is refused for everybody, holder or not: {launched}")
        raise NotConnected(f"a person without the item is refused ({launched}), but no holder is tested yet; the "
                             "PAID-1 owner adds a holder with a local chain")
