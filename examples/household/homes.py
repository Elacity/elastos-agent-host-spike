#!/usr/bin/env python3
"""A household with real Homes.

  homes.py <folder with the built programs> [folder for pictures]
  homes.py --accounts <folder with the built programs>

It installs ElastOS in a throwaway folder as a release leaves it. Carl installed it and has his own Home in it. He
turns the household on, and Anna and Ben live there: homes.mjs does what they do in a real browser. This file looks at
the computer beside them: what the switch does, and what of Carl went into their Homes.
ELASTOS_PLAYWRIGHT_MODULE names Playwright's index.js.

--accounts starts the household with the rights of the system in a user namespace of Linux, where this user is the
system, and asks the kernel which account each program of each Home has. It needs no browser. With ELASTOS_FIXED_HOST=1
in front it also asks whether every program of each Home is bound to the written list (docs/ONLY_ELASTOS.md).

Exit code 2: something is missing here, and nothing was checked.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path[:0] = [str(HERE.parents[1] / folder) for folder in ("scripts/v3-acceptance", "elastos/crates/elastos-household/tests")]
import accounts  # noqa: E402

NAME = "Carolus"  # Carl's name on his own Home: a word that is in no program
# What a release installs is the same for everybody.
SHARED = ("bin", "capsules", "libexec", "tools", "scripts", "installation", "provider-copies", "update-controller")


def files(folder):
    return [path for path in folder.rglob("*") if path.is_file() and not path.is_symlink()]


# The same in every new Home on one computer: an empty list, a notice and the addresses of the computer.
ALIKE = {"ElastOS/SystemServices/Library/published-cids.json", "web-access-notice.json", "tls.ips",
         "components.json", "model-catalog.json"}


def nothing_of_carl(carl, sha, house):
    """No file of Carl's own Home is in the Home of somebody else, and no file there names him."""
    release = {sha(path) for name in SHARED for path in files(carl.data / name)}
    own = {sha(path): str(path.relative_to(carl.data)) for path in files(carl.data)
           if path.stat().st_size > 2 and path.relative_to(carl.data).parts[0] not in SHARED}
    seen, named, homes = {}, [], files(house / "places")
    for path in homes:
        digest = sha(path)
        if digest in release:
            continue
        if digest in own:
            seen[own[digest]] = str(path.relative_to(house))
        if any(words in path.read_bytes() for words in (NAME.encode(), carl.principal.encode())):
            named.append(str(path.relative_to(house)))
    # Two files sign the release.
    other = {name: place for name, place in seen.items()
             if name not in ALIKE and not name.startswith("ElastOS/SystemServices/Publisher/")}
    assert not other, f"files of the person who installed ElastOS are in another Home: {other}"
    assert not named, f"another Home names the person who installed ElastOS: {named}"
    assert seen and len(homes) > 100, f"the search looked at no Home: {len(homes)} files"
    assert any(NAME.encode() in path.read_bytes() for path in files(carl.data)), "the search does not find Carl himself"


def in_accounts(program, data, house):
    """Inside the namespace: two people move in, and each Home runs with the account of its place."""
    port, bound = accounts.free_ports(), os.environ.get("ELASTOS_FIXED_HOST") == "1"
    command = [program, "household", "--installed-in", data, "start", "--folder", house, "--places", "2"]
    start = subprocess.Popen([*map(str, command), "--port", str(port)], stdout=subprocess.PIPE, text=True)
    try:
        said = "".join(accounts.listen(start))
        assert "rights of the system are given up" in said, said
        code = re.search(r"^ +((?:[A-Z2-9]{5}-){4}[A-Z2-9]{5})$", said, re.M).group(1)
        ask, done = accounts.ask, accounts.done
        for place, name in enumerate(("Anna", "Ben"), 1):
            made = done(ask(port, "/api/setup/invite", {"code": code, "name": name, "stay": "resident"}))
            own, words = port + place, {"code": made["code"], "name": name, "passphrase": f"the passphrase of {name}"}
            paper = done(ask(own, "/api/move-in", words))["paper"]
            done(ask(own, "/api/paper/written", {"text": paper[-5:]}))
            accounts.until(f"the Home of {name} answers", lambda: done(ask(own, "/api/state"))["home"]["ready"])
        parts, homes = accounts.family(start.pid), {}
        for pid, words in parts.items():
            for place in (1, 2):
                if words[1:2] == ["gateway"] and str(house / f"places/{place}/") in words[0]:
                    homes[place] = pid
        assert sorted(homes) == [1, 2], f"the Homes that run: {homes}"
        count = 0
        for place, pid in homes.items():
            # Home has its port already while the one that talks to the browser starts.
            accounts.until(f"place {place} has the key keeper and the front", lambda: {"__key-keeper", "__browser-front"}
                           <= {word for words in accounts.family(pid).values() for word in words[1:2]})
            for part, words in accounts.family(pid).items():
                name = f"{Path(words[0]).name} of place {place}"
                accounts.lowered(part, accounts.FIRST + place, name)
                assert not bound or all(facts["Seccomp"].strip() == "2" for facts in accounts.threads(part)), \
                    f"{name} is not bound to the list of system calls"
                count += 1
        assert count > 8, f"a Home runs helpers of its own, and only {count} programs were found"
        for account, place in ((accounts.FIRST + 1, 2), (accounts.FIRST + 2, 1), (accounts.FIRST, 1)):
            home = house / f"places/{place}/home"
            assert accounts.tried_as(accounts.FIRST + place, "ls", home) == 0, "the own account cannot see its Home"
            assert accounts.tried_as(account, "ls", home), f"account {account} sees the Home of place {place}"
        start.terminate()
        assert start.wait(120) == 0, "the household did not stop cleanly"
        accounts.until("every program of the household ends", lambda: not any(Path(f"/proc/{pid}").exists() for pid in parts))
        print(f"homes: {count} programs of two real Homes, each with the account of its place and no right of the system"
              + ", all of them bound to the list" * bound)
    finally:
        if start.poll() is None:
            start.kill()


def with_accounts(carl, env):
    inside = ["unshare", "--user", "--map-root-user", "--map-auto"]
    if not shutil.which("unshare") or subprocess.run([*inside, "true"], capture_output=True).returncode:
        print("homes: NOTHING WAS CHECKED. This needs Linux with user namespaces")
        return 2
    carl.install()
    carl.run("config", "set", "household", "true")
    # The other accounts have to get as far as the folder of the household, so it is not in this user's own folder.
    away = Path(tempfile.mkdtemp(prefix="household-", dir="/tmp"))
    away.chmod(0o711)
    words = ["--inside", carl.elastos, carl.data, away / "house"]
    try:
        return subprocess.run([*inside, sys.executable, "-I", __file__, *map(str, words)], env=env).returncode
    finally:
        # Inside, this user may remove what belongs to the other accounts.
        subprocess.run([*inside, "rm", "-rf", str(away)], check=True)


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    if sys.argv[1] == "--inside":
        in_accounts(*map(Path, sys.argv[2:5]))
        return 0
    only_accounts = sys.argv[1] == "--accounts"
    programs, *pictures = [Path(word).resolve() for word in sys.argv[1 + only_accounts:]]
    if not (programs / "elastos").is_file():
        print(f"homes: NOTHING WAS CHECKED. There is no program in {programs}")
        return 2
    # The release is signed below a folder that nobody else can write to, so not in /tmp.
    cache = Path.home() / ".cache"
    cache.mkdir(exist_ok=True)
    base = Path(tempfile.mkdtemp(prefix="household-", dir=cache)).resolve()
    os.environ.update(V3_BIN=str(programs), V3_SAFE=str(base / "safe"), V3_WORK=str(base / "work"))
    for name in ("safe", "work"):
        (base / name).mkdir(mode=0o700)
    import v3home

    node = shutil.which("node")
    if not only_accounts and not (node and os.environ.get("ELASTOS_PLAYWRIGHT_MODULE")):
        print("homes: NOTHING WAS CHECKED. This needs node and a browser for Playwright")
        return 2
    house, carl = base / "house", v3home.Home(base / "carl")
    try:
        if only_accounts:
            return with_accounts(carl, dict(carl.env, **v3home.ONLY))
        carl.install()
        # The same release on another computer, where nobody has started it yet.
        abroad = v3home.Home(base / "abroad")
        shutil.copytree(carl.folder, abroad.folder)
        sources = abroad.data / "sources.json"
        sources.write_text(sources.read_text().replace(str(carl.folder), str(abroad.folder)))
        carl.start()
        carl.enrol(NAME)
        carl.stop()

        # Off by default.
        start = ("household", "start", "--folder", house)
        code, _, err = carl.command(*start)
        assert code and "The household is off" in err and not house.exists(), f"it is not off: {code} {err}"
        carl.run("config", "set", "household", "true")

        done = subprocess.run([node, str(HERE / "homes.mjs"), str(carl.elastos), str(house), str(abroad.folder),
                               *map(str, pictures)],
                              env=dict(os.environ, HOUSEHOLD_ENV=json.dumps(dict(carl.env, **v3home.ONLY))))
        assert done.returncode == 0, "the browser part stopped"
        nothing_of_carl(carl, v3home.sha, house)

        carl.run("config", "set", "household", "false")
        code, _, err = carl.command(*start)
        assert code and "The household is off" in err, f"it does not turn off: {code} {err}"
        print("homes: two real Homes, each opened by its own person only, and one of them moved out")
        return 0
    except BaseException:
        kept = Path(tempfile.gettempdir()) / "household-homes-logs"
        shutil.rmtree(kept, ignore_errors=True)
        kept.mkdir()
        for log in base.rglob("home.log"):
            shutil.copy(log, kept / "-".join(log.relative_to(base).parts))
        print(f"homes: the logs are in {kept}", file=sys.stderr)
        raise
    finally:
        carl.stop()
        shutil.rmtree(base, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
