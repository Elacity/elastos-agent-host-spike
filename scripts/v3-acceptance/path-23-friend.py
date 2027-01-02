"""Path 23: writing to a friend (E2E-3).

Each person uses both widths, with a fresh pair of installed Homes for the second exchange. These Homes meet directly on one
computer. A third pair shows what waits for a Home that is off, and that no permission for one use outlives a new start. Whoever
has a second computer says so in the settings of two_computers.py, and then that pair runs on two computers.
"""
import json

import app_workers
import chat_app
import inbox_app
import journey
import journey_gate
import people_app
import release_apps
import two_computers
import v3home
from two_homes import fixed_home, join_homes

# Install Chat once from the component package, without first copying the page.
v3home.PAGES = tuple(name for name in v3home.PAGES if name != chat_app.NAME)
APPS = (people_app, inbox_app, chat_app)
WORKERS = "People, Inbox and Chat run in the worker without keys"


def lay_out(home):
    people_app.lay_out(home)
    inbox_app.lay_out(home)
    release_apps.install(home, (chat_app.NAME,))
    people_app.lay_out(home, "home-desk")


def exchange(case, both, size):
    maya, sam = (fixed_home(case, f"{name}-{size}", lay_out) for name in ("maya", "sam"))
    homes = (maya, sam)
    for home in homes:
        for app in APPS:
            app.record(home)
        people_app.record(home, "home-desk")
    seen = []

    def worker(who, app, run):
        # Look while the person has this screen open. A window can end with the browser.
        home = next(home for home in homes if home.origin == who)
        assert app in {part.NAME for part in APPS}
        manifest = home.data / "capsules" / app / "capsule.json"
        component = json.loads(manifest.read_text()).get("execution") == "component"
        workers = app_workers.lasting(home)
        running = {row["id"]: row["name"] for row in app_workers.apps(home) if row["status"] == "running"}
        confined = len(workers) >= len(running) and all(v3home.confined(pid) is True for pid in workers)
        seen.append((who, app, component, running.get(run), confined))

    try:
        join_homes(sam, first=maya)
        both.browser("journey-friend.mjs", maya.origin, sam.origin, size=size, worker=worker)
        wanted = {(home.origin, app.NAME) for home in homes for app in APPS}
        return wanted, seen
    finally:
        for home in homes:
            home.stop()


with v3home.Case("E2E-3") as case:
    with case.check("E2E-3") as proven:
        both = journey.Journey(case, "E2E-3", sizes=("desk", "phone"))
        results = {size: exchange(case, both, size) for size in both.sizes}
        with both.step(WORKERS):
            for size, (wanted, seen) in results.items():
                for who, app, component, running, confined in seen:
                    assert component, f"{size}: {app} is still a page"
                    assert running == app, f"{size}: {app} is not running for this screen"
                    assert confined, f"{size}: cannot confirm the worker of {app}"
                    wanted.discard((who, app))
                assert not wanted, f"{size}: missing running apps: {sorted(wanted)}"
        for setting in two_computers.given():
            two_computers.walk(both, case, setting)
        # Two Homes on one computer cannot show these, whatever the exchange did.
        for step, why in journey_gate.NOT_HERE[both.check].items():
            if step not in both.told:
                with both.step(step):
                    raise v3home.NotConnected(why)
        both.end(proven, "Sam adds Maya by her ID, she accepts, and a message and its answer arrive with the time of delivery")
