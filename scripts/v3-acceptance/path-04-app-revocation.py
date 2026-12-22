"""Path 4: app revocation and live stop (CC-4)."""
from v3home import Case, NotConnected

with Case("CC-4") as case:
    with case.check("CC-4") as proven:
        home = case.home().install()
        if not home.has_command("revoke-bundle"):
            raise NotConnected("the installed program has no `elastos revoke-bundle`; revocations can be checked at "
                               "install and launch, but nothing can record one")
        raise NotConnected("`elastos revoke-bundle` exists; the CC-4 owner adds the test: revoke a running app, "
                             "see it stop, and see it refuse to start again")
