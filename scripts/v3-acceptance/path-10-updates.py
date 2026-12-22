"""Path 10: signed updates and rollback (UPG-1)."""
from v3home import Case, NotConnected

with Case("UPG-1") as case:
    with case.check("UPG-1") as proven:
        home = case.home().install()
        assert home.has_command("update"), "the installed program has no `elastos update`"
        raise NotConnected("`elastos update` exists and update-hop-harness.sh tests the good hop, but this script has no "
                           "second signed release to install, so automatic return from a broken one is untested")
