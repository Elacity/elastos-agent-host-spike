"""Path 7: the secure storage area for people who are only visiting (SEC-ENC)."""
from v3home import Case, NotConnected

with Case("SEC-ENC") as case:
    with case.check("SEC-ENC") as proven:
        home = case.home().install()
        home.run("setup", "--host-trust", "wci-operated", "--max-storage-bytes", "67108864", "--list")
        home.start()
        home.enrol()
        home.allow_guests()
        home.jar.clear()
        home.token = ""
        home.enrol("Visitor")
        home.open_app("inbox")
        rooms = home.data / "enclaves"
        used = [path for path in rooms.rglob("*") if path.is_file()] if rooms.exists() else []
        if not used:
            raise NotConnected("a visitor signs in and opens an app on a Home run by someone else, but no protected "
                               "storage area is made for that visit")
        raise NotConnected("a protected area is made; the SEC-ENC owner adds the test: a secret the visitor writes is "
                             "never readable on disk, and the area is gone after sign-out")
