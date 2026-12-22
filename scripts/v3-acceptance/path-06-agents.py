"""Path 6: agents (ID-1)."""
from v3home import Case, NotConnected

with Case("ID-1") as case:
    with case.check("ID-1") as proven:
        home = case.home().install().start()
        home.enrol()
        enabled = home.app("/api/apps/system/agents/enable", {})
        if "not built" in enabled.text:
            raise NotConnected(f"the shipped program is built without agents: {enabled}")
        assert enabled.status == 200, f"the owner cannot turn agents on: {enabled}"
        raise NotConnected("agents can be turned on; the ID-1 owner adds the test: an agent signs its own plan with "
                             "its own identity, and a rolled-back agent file is refused")
