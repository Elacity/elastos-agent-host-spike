"""Path 21: a person's first day (E2E-1).

Maya gets a new Home and does everything on its pages, in a real browser: scripts/journey-first-day.mjs is what she does.
This file looks at the computer beside her: what is on the disk after her setup, and what her Recovery Kit is.
"""
import base64
import json

from app_workers import apps, lasting
import downloaded_home
import journey
import people_app
import real_browser
import release_apps
import v3home
from on_disk import Disk
from v3home import ROOT, Case


def manifest(name):
    return json.loads((ROOT / "capsules" / name / "capsule.json").read_text())


# Setup selects the home profile. Also walk a Home with all the optional apps
# and the second game of the tests as a separate installation.
components = v3home.components_for((v3home.SECOND,))
profile = components["profiles"]["home"]["components"]
available = [name for name in components["external"] if (ROOT / "capsules" / name / "capsule.json").is_file()
             and manifest(name)["role"] in ("app", "viewer", "content") and name != people_app.NAME]
EXTRA = [name for name in available if name not in profile] + [v3home.SECOND]
assert {"home-desk", people_app.NAME, *v3home.PAGES} <= set(profile)
DEFAULT = tuple(dict.fromkeys((*v3home.PAGES, *(n for n in available if n in profile), "home-desk", people_app.NAME)))
assert {"media-viewer", "gba-emulator", "gba-nonogram"} <= set(DEFAULT)
v3home.PAGES = ()  # every app is packed as the release packs it, the ones that are pages too


def desktop_worker(home, opening):
    """Only the desktop has opened. Match its launch to the one running app and its worker."""
    workers = lasting(home)
    live = [(row["id"], row["name"]) for row in apps(home) if row["status"] == "running"]
    assert opening and live == [(opening, "home-desk")], f"the desktop launch {opening} has no unique running component: {live}"
    assert len(workers) == 1, f"the desktop has {len(workers)} workers and not one of its own"
    return ("home-desk", True, "home-desk", v3home.confined(next(iter(workers))) is True)


def app_worker(home, app, run):
    """What runs behind the screen of this app that she has open now."""
    program = json.loads((home.data / "capsules" / app / "capsule.json").read_text()).get("execution") == "component"
    workers = lasting(home)
    running = {row["id"]: row["name"] for row in apps(home) if row["status"] == "running"}
    return (app, program, running.get(run),
            len(workers) >= len(running) and all(v3home.confined(pid) is True for pid in workers))


def not_on_disk(home, key):
    """The key that let the first page set this Home up: neither it nor what it stands for is in any file."""
    forms = {key.encode()}
    for read in (bytes.fromhex, lambda text: base64.urlsafe_b64decode(text + "==")):
        try:
            raw = read(key)
        except ValueError:
            continue
        forms |= {raw, raw.hex().encode(), base64.b64encode(raw).rstrip(b"="), base64.urlsafe_b64encode(raw).rstrip(b"=")}
    # Home goes on writing, and a file that is written has another name first. The second look sees what got its own name
    # during the first one.
    seen = sorted({name for _ in range(2) for name, content in Disk(home.data).files()
                   if content is not None and any(form in content for form in forms if len(form) > 15)})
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
        sizes = ("extras-desk", "extras-phone", "home-desk", "home-phone")
        maya = journey.Journey(case, "E2E-1", sizes=sizes)
        looks = {size: [] for size in sizes}
        for size in sizes:  # one new Home after the other: a person's start has one port
            names = DEFAULT if size.startswith("home-") else DEFAULT + tuple(EXTRA)
            home = None
            if size == "home-desk":  # she downloads this one, when there is a release to download
                with maya.step("the gateway download installs and opens this Home"):
                    home = downloaded_home.install(case, size).start(env=real_browser.DIRECT)
            if not home:
                home = case.home(size).install(lambda home: release_apps.install(home, names))
                release_apps.record(home)
                home.start()
            maya.browser("journey-first-day.mjs", home.origin, size=size,
                         desktop_worker=lambda opening: looks[size].append(desktop_worker(home, opening)),
                         app_worker=lambda app, run: looks[size].append(app_worker(home, app, run)),
                         setup_key=lambda key: not_on_disk(home, key), kit=closed_kit,
                         models=lambda: {"here": home.runs_models()})
            for one in case.homes:  # also the publisher's Home, when she downloaded hers
                one.stop()
        maya.in_the_worker("Home's own screen and apps run in the worker without keys", looks,
                           ("home-desk", "people", "inbox", "chat-room", "library", "assistant", "wallet", "marketplace"))
        maya.end(proven, "a new person sets up Home, saves a kit, makes a wallet and opens every app, on a desk and on a phone")
