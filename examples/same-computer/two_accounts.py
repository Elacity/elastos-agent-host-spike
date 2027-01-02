#!/usr/bin/env python3
"""Two accounts of one Linux computer, a person with a Home in each. The two write to each other through the pipe, also
while a third account holds pipes with the names of one of them.

  two_accounts.py --bin DIR      DIR holds the built programs

It needs no rights of the system: Linux gives this program a space of its own (`unshare`), in which it has several
accounts and a /tmp that nobody else sees. The Homes are new ones, and their folder is removed at the end.
Standard library only.
"""
import argparse
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
ALICE, BOB, MALLORY = 1000, 1001, 1002


def say(text):
    print(f"{time.strftime('%H:%M:%S')}  {text}", flush=True)


def as_account(account, *command):
    """This command, run by that account. It becomes the command itself."""
    return ["setpriv", "--reuid", str(account), "--regid", str(account), "--clear-groups", "--", *map(str, command)]


def folder_of(account):
    return Path(f"/tmp/elastos-pipes-{account}")


def pipes(account):
    folder = folder_of(account)
    found = {path for path in folder.iterdir() if path.is_socket()} if folder.is_dir() else set()
    assert all(path.stat().st_uid == account for path in found), f"not every pipe in {folder} is that account's"
    return found


def install(case, name, tools):
    home = tools.two_homes.fixed_home(case, name, tools.lay_out)
    tools.people_app.record(home)
    tools.chat_app.record(home)
    return home


def give(home, account):
    """From now on this Home and all its files are that account's."""
    home.folder.chmod(0o700)
    for path in (home.folder, *home.folder.rglob("*")):
        os.chown(path, account, account, follow_symlinks=False)
    home.within = as_account(account)


def start(home, account, tools, new_owner=None):
    home.start(env=tools.ALONE)
    if new_owner:
        home.enrol(new_owner)
    tools.people_app.People(home).contacts()  # with the first app begins the process that has the second pipe
    assert home.until(lambda: len(pipes(account)) == 2, 60), f"{home.folder.name} has {len(pipes(account))} pipes"


def show(case, tools):
    alice, bob = install(case, "alice", tools), install(case, "bob", tools)
    tools.join(alice, bob)
    give(alice, ALICE)
    give(bob, BOB)
    start(alice, ALICE, tools, "Alice")
    start(bob, BOB, tools, "Bob")
    for home, account in ((alice, ALICE), (bob, BOB)):
        owner = os.stat(f"/proc/{home.host}").st_uid
        assert owner == account, f"{home.folder.name} runs as {owner}"
        denied = subprocess.run(as_account(MALLORY, "ls", folder_of(account)), capture_output=True)
        assert denied.returncode, "another account can list the pipes"
    tools.meet(alice, bob, "between two accounts")
    say(f"Alice's Home runs as account {ALICE} and Bob's as {BOB}. They are contacts.")
    chat = tools.chat_app.Chat
    at_alice, at_bob = chat(alice), chat(bob)
    at_alice.see("Bob").open("Bob").send("from account to account")
    tools.once(at_bob.see("Alice").open("Alice"), "from account to account")
    at_bob.send("and back")
    tools.once(at_alice, "and back")
    say("A message and its answer came through the pipe.")

    names = sorted(path.name for path in pipes(BOB))
    heard = Path("/tmp/heard")
    heard.touch()
    os.chown(heard, MALLORY, MALLORY)
    third = os.fork()  # that account cannot read this file, so it gets the program as it runs
    if not third:
        hold(heard, names, tools)
    try:
        assert alice.until(lambda: len(pipes(MALLORY)) == 2, 60), "the third account has no pipes"
        alice.stop()  # so that Alice's Home has to look for Bob's again
        start(alice, ALICE, tools)
        at_alice = chat(alice).see("Bob").open("Bob")
        at_alice.send("only for Bob")
        tools.once(at_bob, "only for Bob")
        assert alice.until(lambda: heard.stat().st_size > 1200, 60), "nobody asked the pipes of the third account"
        assert b"only for Bob" not in heard.read_bytes(), "the third account can read the message"
        say(f"Account {MALLORY} has pipes with the names of Bob's. The message came to Bob, and it can read nothing.")
        bob.stop()
        at_alice.send("nobody is here")
        time.sleep(15)
        at_alice.see("nobody is here", "Sending")
        start(bob, BOB, tools)
        tools.once(chat(bob).see("Alice").open("Alice").see("nobody is here", seconds=240), "nobody is here")
        say("With Bob's Home off the message waited, and it came when his Home was back.")
    finally:
        os.kill(third, signal.SIGKILL)
        os.waitpid(third, 0)


def hold(file, names, tools):
    """What the third account runs, until it is ended."""
    try:
        os.setgroups([])
        os.setresgid(MALLORY, MALLORY, MALLORY)
        os.setresuid(MALLORY, MALLORY, MALLORY)
        folder = folder_of(MALLORY)
        folder.mkdir()
        folder.chmod(0o711)
        stranger = tools.Stranger([folder / name for name in names])
        for name in names:
            (folder / name).chmod(0o666)
        while True:
            time.sleep(0.5)
            file.write_bytes(bytes(stranger.heard))
    finally:
        os._exit(1)


def new_root(work):
    """The files of this computer under a root folder that belongs to this space, as Home asks of the folders above it.
    /tmp is empty, and /srv is the work folder: other accounts cannot come into this one's home folder."""
    root = Path("/mnt")
    subprocess.run(["mount", "-t", "tmpfs", "-o", "mode=755", "tmpfs", str(root)], check=True)
    for entry in Path("/").iterdir():
        place = root / entry.name
        if entry.is_symlink():
            place.symlink_to(os.readlink(entry))
        elif entry.is_dir() and entry.name not in ("tmp", "srv", "mnt"):
            place.mkdir()
            subprocess.run(["mount", "--rbind", str(entry), str(place)], check=True)
    (root / "tmp").mkdir()
    (root / "tmp").chmod(0o1777)
    (root / "srv").mkdir()
    subprocess.run(["mount", "--bind", str(work), str(root / "srv")], check=True)
    os.chroot(root)
    os.chdir("/")


def inside(programs, work):
    new_root(work)
    os.environ.pop("XDG_RUNTIME_DIR", None)
    os.environ.update(V3_BIN=str(programs), V3_WORK="/srv", V3_SAFE="/srv", V3_REAL_HOME=os.environ["HOME"],
                      V3_START="gateway", TMPDIR="/tmp")
    sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))
    import same_computer
    import v3home
    try:
        show(v3home.Case(), same_computer)
        say("Everything was as it should be.")
    finally:
        for home in v3home.HOMES:
            home.stop()
        for path in Path("/srv").iterdir():  # only this space may remove what belongs to its other accounts
            shutil.rmtree(path) if path.is_dir() else path.unlink()


def main():
    asked = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    asked.add_argument("--bin", type=Path, required=True, help="the folder with the built programs")
    asked.add_argument("--inside", type=Path, help=argparse.SUPPRESS)
    options = asked.parse_args()
    if options.inside:
        return inside(options.bin, options.inside)
    if sys.platform != "linux":
        raise SystemExit("only Linux gives a program several accounts without rights of the system")
    kept = Path.home() / ".cache/elastos-two-accounts"
    kept.mkdir(mode=0o700, parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(dir=kept))
    work.chmod(0o755)
    space = ["unshare", "--user", "--map-root-user", "--map-auto", "--mount", "--"]
    try:
        done = subprocess.run([*space, sys.executable, __file__, "--inside", str(work), "--bin", str(options.bin.resolve())])
    finally:
        work.rmdir()
    raise SystemExit(done.returncode)


if __name__ == "__main__":
    main()
