"""Path 23: writing to a friend (E2E-3).

Maya and Sam have a Home each. In real browsers Sam adds Maya by the ID that she copied, she accepts in Inbox, and they
write to each other: scripts/journey-friend.mjs is what they do. Nobody types an address, and neither browser ever asks
anything but its own Home.

Both Homes are on this machine and meet directly. Two Homes behind two routers, a meeting point between them and a message
that waits for a Home that is off are tried in CI on Linux: scripts/ci-installed-journeys.sh two-home-messages.
"""
import journey
import people_app
from two_homes import fixed_home, join_homes
from v3home import Case

with Case("E2E-3") as case:
    with case.check("E2E-3") as proven:
        maya, sam = (fixed_home(case, name, people_app.lay_out) for name in ("maya", "sam"))
        for home in (maya, sam):
            people_app.record(home)
        join_homes(sam, first=maya)
        both = journey.Journey(case, "E2E-3")
        both.browser("journey-friend.mjs", maya.origin, sam.origin)
        both.in_the_worker("People, Inbox and Chat run in the worker without keys", maya, ("people", "inbox", "chat-room"))
        both.end(proven, "Sam adds Maya by her ID, she accepts, and a message and its answer arrive with the time of delivery")
