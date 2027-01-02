#!/usr/bin/env python3
"""The page "Build and preview your first app", word for word, on a machine that has nothing yet, with a clock beside it.

  python3 scripts/developer-site/ten_minutes.py DIR [--rust installed] [--receipt FILE]

Only elastos is copied from DIR. Linux needs cc. The clock starts before the first file is there, and
stops when the changed app was seen in the second preview. The machine is the one of scripts/v3-acceptance/clean_machine.py:
on Linux a new, empty root with the system's own programs and one folder, as a container has; on a Mac a box around the same.
No checkout, no build output, no Home, no crate from before, no settings of anybody. By default there is no Rust either: the
page's own command brings it. `--rust installed` uses the Rust of this computer, for one without a way out to rust-lang.org;
the packages of the app still have to come from the public registry.

It exits 1 when a command, a line of output or a screen is not as the page says, when the machine was not clean, or when it
took ten minutes or more. The receipt says what ran, on what, and how long each step took. Standard library only.
"""
import argparse
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import walk  # it also finds the folder of the installed tests
from pages import ROOT

import app_journey
import clean_machine  # noqa: E402
from v3home import Home, NoResult, Outside, one_line  # noqa: E402

LIMIT = 600
WALK = "start"


def nothing_there(folder):
    """The home of a new account: no packages, no toolchain, no settings, and nothing of ElastOS."""
    found = sorted(str(path.relative_to(folder)) for path in folder.rglob("*"))
    if found:
        raise NoResult(f"the new account already has {found[:5]}")


class NewMachine(clean_machine.CleanMachine):
    """`place` is the whole disk of the developer, `home` their account in it."""

    def __init__(self, place, home, fresh):
        self.fresh, self.home = fresh, home
        if fresh:
            clean_machine.rust = lambda: ()  # the base asks for the Rust of this computer, and here is none
        super().__init__(place, (ROOT, Path(os.environ["V3_BIN"])))
        self.nobody_was_here(Path.home().resolve())

    def rules(self):
        """On a Mac `mktemp` makes its folder where the account keeps temporary files, whatever TMPDIR says, and the installer
        of Rust uses it. The box lets a program have a folder with such a name there, and nothing else of that place."""
        own = subprocess.run(["getconf", "DARWIN_USER_TEMP_DIR"], capture_output=True, text=True).stdout.strip()
        if not own:
            return super().rules()
        place = Path(os.path.realpath(own))
        way = " ".join(f'(literal "{up}")' for up in (place, *place.parents))  # whether it is there, not what lies in it
        names = (f'(allow file-read-metadata {way})'
                 f'(allow file-read* file-write* (regex #"^{re.escape(str(place))}/tmp\\.[A-Za-z0-9]+(/|$)"))')
        return super().rules() + names

    def nobody_was_here(self, real):
        """Of everything in the home folder of whoever runs this, the new machine has only the way to its own disk, and with
        `--rust installed` the two folders of Rust."""
        ways = (self.folder, *map(Path, self.rust))
        there = [path for path in sorted(real.iterdir()) if not any(path == way or path in way.parents for way in ways)]
        for path in [way for one in ways for way in one.parents if real in way.parents]:  # beside the way, too
            there += [beside for beside in sorted(path.iterdir()) if not any(beside == way or beside in way.parents for way in ways)]
        look = 'for one in "$@"; do if /bin/ls -d "$one" >/dev/null 2>&1; then echo "$one"; fi; done'
        seen = subprocess.run([*self.before(), "/bin/bash", "-c", look, "look", *map(str, there)], cwd=self.folder,
                              capture_output=True, text=True)
        if seen.returncode or seen.stdout.strip() or not there:
            raise NoResult(f"the clean machine is not clean: {one_line(seen.stdout or seen.stderr or 'nothing to compare with')}")
        self.hidden = len(there)

    def settings(self):
        """What a terminal of a new account has. The installer of Rust puts its folder in front, for each new terminal."""
        (self.folder / "tmp").mkdir(exist_ok=True)
        plain = {"PATH": f"{self.home / '.cargo/bin'}:/usr/bin:/bin:/usr/sbin:/sbin", "HOME": str(self.home), "LANG": "C.UTF-8",
                 "TMPDIR": str(self.folder / "tmp"), "TERM": "dumb"}
        if not self.fresh:
            programs, toolchains = self.rust
            plain.update(PATH=f"{programs}:/usr/bin:/bin:/usr/sbin:/sbin", RUSTUP_HOME=str(toolchains), RUSTUP_AUTO_INSTALL="0",
                         CARGO_HOME=str(self.home / ".cargo"))
        return plain

    def crates(self):
        """The packages that this developer fetched."""
        return sorted(path.name for path in (self.home / ".cargo").glob("registry/cache/*/*.crate"))

    def rust_version(self):
        done = subprocess.run([*self.before(), "/bin/bash", "-c", "rustc --version"], env=self.settings(), cwd=self.folder,
                              capture_output=True, text=True)
        return done.stdout.strip() or one_line(done.stderr)


def prove(programs, fresh=True, place=None):
    """Go through the page. Returns the receipt; whatever is wrong is an exception."""
    work = walk.prepare(programs, place, binary_only=True)
    account, began = work / "disk/you", time.monotonic()
    homes = []

    def new_home(name):
        """Only the release program. The clock is already running."""
        home = Home(work / "disk" / name)
        homes.append(home)
        return app_journey.binary_alone(home)
    try:
        account.mkdir(parents=True)
        nothing_there(account)
        machine = NewMachine(work / "disk", account, fresh)
        reader = walk.Walk(new_home, machine, machine.settings())
        try:
            for name in walk.walks()[WALK]:
                reader.page(name)
        finally:
            reader.close()
        took = time.monotonic() - began
        crates = machine.crates()
        assert crates, "no package was fetched, so they came from somewhere else"
        assert not fresh or (account / ".rustup/toolchains").is_dir(), "Rust came from somewhere else than the page's command"
        assert reader.shown is None, "the page ends with a preview that nobody stopped"
        machine.judge(account / "work/my-app/dist/bundle/capsule.json")
        assert took < LIMIT, f"it took {took:.0f} s; the test limit is ten minutes"
        return {
            "schema": "elastos.developer-site.ten-minutes/v1", "seconds": round(took), "limit": LIMIT,
            "system": f"{platform.system()} {platform.machine()}", "load_at_the_end": round(os.getloadavg()[0], 1),
            "machine": "an empty root with the system's own programs and one new folder" if sys.platform != "darwin"
                       else "a box that hides every place where people keep files",
            "hidden": machine.hidden,
            "rust": {"from": "the page's own command" if fresh else "this computer", "version": machine.rust_version()},
            "programs": {"elastos": reader.you.installed()},
            "source": source(), "packages_fetched": len(crates),
            "steps": [{"seconds": seconds, "where": where, "what": what} for seconds, where, what in reader.timed if seconds >= 0.5],
        }
    finally:
        for home in homes:
            home.stop()
        shutil.rmtree(work, ignore_errors=True)


def source():
    """The commit of these pages; the programs were built by whoever calls this, and their digests say which they are."""
    def git(*words):
        done = subprocess.run(["git", "-C", str(ROOT), *words], capture_output=True, text=True)
        return done.stdout.strip() if done.returncode == 0 else ""
    stated = os.environ.get("TEN_MINUTES_COMMIT", "")
    commit = git("rev-parse", "HEAD") or (stated if re.fullmatch(r"[0-9a-f]{40}", stated) else "")
    return (commit + ("-dirty" if git("status", "--porcelain") else "")) or "unknown"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("programs", type=Path)
    parser.add_argument("--rust", choices=("fresh", "installed"), default="fresh")
    parser.add_argument("--receipt", type=Path)
    parser.add_argument("--place", type=Path, help="a folder that only you may write to, where the test makes its own")
    options = parser.parse_args()
    programs = options.programs.resolve(strict=True)
    try:
        receipt = prove(programs, options.rust == "fresh", options.place)
    except Outside as why:
        sys.exit(f"NO RESULT: {why}")
    except NoResult as why:
        sys.exit(f"NO RESULT: {why}")
    except AssertionError as why:
        sys.exit(f"FAIL: {one_line(why, 3000)}")
    except subprocess.TimeoutExpired as why:
        sys.exit(f"FAIL: a command did not end: {one_line(why)}")
    if options.receipt:
        with tempfile.NamedTemporaryFile("w", dir=options.receipt.resolve().parent, delete=False) as made:
            made.write(json.dumps(receipt, indent=2) + "\n")
        os.chmod(made.name, 0o644)
        os.replace(made.name, options.receipt)
    print(json.dumps(receipt, indent=2))
    print(f"PASS: the page in {receipt['seconds']} s of {LIMIT}, {receipt['packages_fetched']} packages fetched, {receipt['rust']['version']}")


if __name__ == "__main__":
    main()
