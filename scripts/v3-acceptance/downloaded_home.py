"""A Home that its person downloads: `curl .../install.sh | bash` from a publisher's gateway, for path 21.

V3_RELEASE_INPUT is the folder that scripts/prepare-release-platform.sh prepared from the very commit under test. A second
Home on this computer publishes it, signed with a key of this test, and the person's Home comes from there and nowhere else:
the installer, the program, the signed release and every part of it. Limit: LIMITS in run.py says what only a published
release can show.
"""
import json
import os
from pathlib import Path

import real_browser
import v3home
from v3home import NoResult, NotConnected


def release_input():
    """The prepared release of this commit. Without one nobody downloads anything here."""
    folder = os.environ.get("V3_RELEASE_INPUT")
    if not folder:
        raise NotConnected("this path installs the release files directly (V3_RELEASE_INPUT names no prepared release)")
    made = json.loads((Path(folder) / "platform-input.json").read_text())["source"]["commit"]
    here = os.environ.get("V3_COMMIT")
    if not here or made != here:
        raise NoResult(f"the prepared release is from commit {made[:12]}, and this run tries {(here or 'an unknown one')[:12]}")
    return Path(folder)


def install(case, name):
    """This Home as the publisher's own installer leaves it. The publisher's Home is one of the case, which stops it."""
    prepared = release_input()
    work = Path(os.environ["V3_WORK"]) / f"{name}-release"
    work.mkdir(mode=0o700)
    rows = json.loads((prepared / "components.json").read_text())["external"]
    signer = Path(os.environ["V3_BIN"]) / "bundle-cid"
    before = len(v3home.HOMES)
    try:
        source = real_browser.seed(work, prepared, rows, v3home.Home.platform_key(), signer)
        release = v3home.sha(v3home.HOMES[-1].data / "ElastOS/SystemServices/Publisher/release.json")
    finally:
        case.homes += v3home.HOMES[before:]
    home = case.home(name)
    home.folder.mkdir(mode=0o700)
    home.elastos = home.folder / ".local/bin/elastos"  # where the installer puts it
    real_browser.install(home, work, source)
    # The program alone can be identical to the local build. Check the release the installer kept.
    if v3home.sha(home.data / "installation/release.json") != release:
        raise NoResult("the installed Home has a different release from the one published for this journey")
    home.record = lambda digest, what: case.used(digest, f"downloaded {what}")
    return home
