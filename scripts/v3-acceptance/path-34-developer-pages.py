"""Path 34: the developer pages (CC-2, its second half: the documentation for people who make apps).

scripts/developer-site/walk.py goes through every page as its reader does. This file gives it the installed Homes of the
shared runner, so a page that says something else than the installed program is a FAIL with the page and the line.
"""
import json
import os
import subprocess
import sys
import time
from pathlib import Path

import sealed_builder
import v3home
from v3home import ROOT, Case, NotConnected, Outside, one_line

sys.path.insert(1, str(ROOT / "scripts/developer-site"))


def public_pages(names):
    node = v3home.browser_node()
    if not node:
        raise Outside("tool", "no browser for the public developer pages")
    env = v3home.with_git(os.environ)
    done = subprocess.run([node, str(ROOT / "scripts/developer-site/public.mjs"), *names],
                          capture_output=True, text=True, timeout=600, env=env)
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser did not start: {one_line(done.stderr)}")
    if done.returncode == 3:
        raise Outside("service", one_line(done.stderr))
    if done.returncode == 4:
        assert "has no developer pages yet, and no link to them" in done.stderr, "missing public site evidence"
        return one_line(done.stderr)
    assert done.returncode == 0, one_line(done.stderr, 1500)
    assert f"PASS {len(names)} public pages" in done.stdout.splitlines(), "incomplete public page walk"
    return None


with Case("CC-2-SITE") as case:
    with case.check("CC-2-SITE") as proven:
        if not (ROOT / "scripts/developer-site/walk.py").is_file():
            raise NotConnected("this commit has no developer pages")
        import check
        import walk
        wrong = [line for one in check.CHECKS for line in one()]
        assert not wrong, f"{len(wrong)} places of the pages do not fit the source: {wrong[0]}"
        pin = json.loads(sealed_builder.PIN.read_text())
        try:
            sealed_builder.ask(pin, Path(os.environ["V3_WORK"]))
        except subprocess.TimeoutExpired as error:
            raise Outside("builder", "the pinned compiler check timed out") from error
        pages, told = 0, []
        for title, names in walk.walks().items():
            began = time.monotonic()
            with walk.reader(lambda name, title=title: walk.installed_home(case, f"{title}-{name}")) as reader:
                reader.builder_pin = pin
                for name in names:
                    reader.page(name)
                    if name == "test":
                        # Both local builds already agree. Keep the pair for comparison with the other hosts.
                        tested = {"bundle_cid": reader.values["bundle-id"], "component_sha256": reader.values["component"]}
                        (Path(os.environ["V3_WORK"]) / "tested.json").write_text(json.dumps(tested))
                    pages += 1
            told.append(f"{title} {time.monotonic() - began:.0f} s")
        missing = public_pages(walk.pages.ORDER)
        if missing is not None:
            raise NotConnected(f"[release] {missing}. A release needs to publish the pages and the link. "
                               f"The installed program gave the documented results on {pages} pages ({', '.join(told)})")
        proven(f"the public pages match the commit in a browser. The installed program gave the documented results on "
               f"{pages} pages. The walk built and used the examples. A friend's Home installed, updated and removed "
               f"the published app ({', '.join(told)})")
