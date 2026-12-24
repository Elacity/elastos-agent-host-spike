"""Path 21: a person's first day (E2E-1).

Maya gets a new Home and does everything on its pages, in a real browser: scripts/journey-first-day.mjs is what she does.
This file looks at the computer beside her: what is on the disk after her setup, and what her Recovery Kit is.
"""
import base64
import json

import journey
import people_app
import v3home
from path_parts import of_path
from v3home import Case


def not_on_disk(home, key):
    """The key that let the first page set this Home up: neither it nor what it stands for is in any file."""
    forms = {key.encode()}
    for read in (bytes.fromhex, lambda text: base64.urlsafe_b64decode(text + "==")):
        try:
            raw = read(key)
        except ValueError:
            continue
        forms |= {raw, raw.hex().encode(), base64.b64encode(raw).rstrip(b"="), base64.urlsafe_b64encode(raw).rstrip(b"=")}
    seen = [str(path.relative_to(home.data)) for path in home.data.rglob("*")
            if path.is_file() and not path.is_symlink() and any(form in path.read_bytes() for form in forms if len(form) > 15)]
    assert not seen, f"the setup key is still in {', '.join(seen)}"


def closed_kit(kit):
    """The file on her computer: whose kit it is stands outside, everything else is closed. That a kit brings a
    person back with its password is tried in path 8."""
    package = json.loads(kit)
    assert set(package) == {"schema", "principal_id", "localhost_root", "bundle_id", "created_at", "included", "protection"}, \
        f"the kit shows more than whose it is: {sorted(package)}"
    closed = package["protection"]
    assert (closed["cipher"], closed["kdf"]) == ("aes-256-gcm", "argon2id"), f"the kit is not closed: {sorted(closed)}"
    assert set(closed) == {"cipher", "kdf", "kdf_params", "salt", "nonce", "encrypted_full_recovery_bundle"}
    inside = base64.urlsafe_b64decode(closed["encrypted_full_recovery_bundle"] + "==")
    assert len(inside) > 1000 and b"elastos" not in inside, "the closed part can be read as it is"


with Case("E2E-1") as case:
    with case.check("E2E-1") as proven:
        three = of_path(3)  # Documents and People are programs, so they are built and recorded as setup does it
        v3home.PAGES += ("documents",)
        maya = journey.Journey(case, "E2E-1", sizes=("desk", "phone"))
        for size in maya.sizes:  # one new Home after the other: a person's start has one port
            home = case.home(size).install(lambda home: (three["build_documents"](home), people_app.lay_out(home)))
            three["record_documents"](home)
            people_app.record(home)
            home.start()
            maya.browser("journey-first-day.mjs", home.origin, size=size,
                         setup_key=lambda key: not_on_disk(home, key), kit=closed_kit)
            home.stop()
        maya.in_the_worker("Home's own screen and apps run in the worker without keys", home,
                           ("home-gui", "people", "inbox", "chat-room", "library", "assistant", "wallet", "marketplace"))
        maya.end(proven, "a new person sets up Home, saves a kit, makes a wallet and opens every app, on a desk and on a phone")
