"""CARRIER-1: two Homes on one computer use the pipe between them. A part of path 9.

"When the carrier finds that both parties run on the same hardware machine, it uses a named pipe created by the host OS."
Two installed Homes with two people who set nothing. They become contacts and write to each other, one Home is killed in
the middle, and a program that is no Home tries both ends of a pipe. No Home here has a right address of the other: they
are in one community, and then the port of each changes with every start and nobody is told. So a word that arrives came
through the pipe, and with the pipe switched off none does.
"""
import os
import signal
import socket
import struct
import sys
import threading
import time
from pathlib import Path

import chat_app
import people_app
import two_homes
from connection_modules import meet
from v3home import NoResult

FOLDER = Path(f"/tmp/elastos-pipes-{os.geteuid()}")
ALONE = {"ELASTOS_CARRIER_NETWORK": "direct", "ELASTOS_CARRIER_MDNS": "0"}  # these Homes look for nobody
SETTING = "same_computer_pipe"


def pipes():
    """The pipes that are here now. Other Homes of this account may have theirs beside those of the test."""
    return {path for path in FOLDER.iterdir() if path.is_socket()} if FOLDER.is_dir() else set()


def holder(pipe):
    """The process that listens at this pipe, as the system names it to a caller, or None when nobody does."""
    with socket.socket(socket.AF_UNIX) as caller:
        try:
            caller.connect(str(pipe))
            if sys.platform == "darwin":  # SOL_LOCAL and LOCAL_PEERPID, which Python has no names for
                return struct.unpack("i", caller.getsockopt(0, 2, 4))[0]
            return struct.unpack("3i", caller.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))[0]
        except OSError:
            return None


def own(home, before):
    """The pipes that were not here `before` and that a process of this Home holds. All Homes of an account have theirs in
    one folder, and another test may start one at any moment: its pipe is no word about this Home."""
    everyone = {home.process.pid, home.host, *(pid for pid, _ in home.children())}
    return {pipe for pipe in pipes() - before if holder(pipe) in everyone}


def lay_out(home):
    people_app.lay_out(home)
    chat_app.lay_out(home)


def join(alice, bob):
    """One community, and then the settings of a person who set nothing about pipes. The address in the community is that
    of a Home before, and nobody answers there any more."""
    two_homes.join_homes(alice, bob)
    for home in (alice, bob):
        home.stop()
        (home.data / "config.toml").write_text('carrier_bind_addr = "127.0.0.1:0"\n')


def begin(home, owner):
    """The first start of this Home, with its owner. Says which pipes it opened: Home itself has one, and so has its
    process that runs apps, which begins with the first app."""
    before = pipes()
    home.start(env=ALONE)
    assert home.until(lambda: own(home, before), 60), "Home has no pipe, and its owner set nothing"
    home.enrol(owner)
    people_app.People(home).contacts()
    both = home.until(lambda: len(own(home, before)) >= 2, 60)
    new = own(home, before)
    assert both, f"Home opened {len(new)} pipes, and it has two processes that others may call"
    assert FOLDER.stat().st_mode & 0o777 == 0o711, "others can list the pipes or change them, or cannot come to them"
    return new


def start_again(home, names):
    """The same Home has the same pipes. A killed one left their names behind, and they must answer again."""
    home.start(env=ALONE)
    people_app.People(home).contacts()  # with the first app begins the process that has the second pipe

    def answer():
        for name in names:
            with socket.socket(socket.AF_UNIX) as caller:
                try:
                    caller.connect(str(name))
                except OSError:
                    return False
        return True
    assert home.until(answer, 60), "nobody answers at the pipes of a Home that is on again"
    return names


def killed(home):
    """The computer ends every process of this Home without a word."""
    home.kill_everything()
    home.stop()


class Stranger:
    """A program that is no Home and takes the names of another Home's pipes."""

    def __init__(self, names):
        self.heard, self.open, self.doors = bytearray(), [], []
        for name in names:
            door = socket.socket(socket.AF_UNIX)
            door.bind(str(name))
            door.listen()
            self.doors.append(door)
            threading.Thread(target=self.wait_at, args=(door,), daemon=True).start()

    def wait_at(self, door):
        while True:
            try:
                caller, _ = door.accept()
            except OSError:
                return
            self.open.append(caller)
            threading.Thread(target=self.listen_to, args=(caller,), daemon=True).start()

    def listen_to(self, caller):
        try:
            while part := caller.recv(65536):
                self.heard += part
        except OSError:
            pass

    def ends(self):
        for one in (*self.doors, *self.open):
            try:
                one.shutdown(socket.SHUT_RDWR)  # this ends the thread that waits on it
            except OSError:
                pass
            one.close()


def disturb(names):
    """The same program calls at these pipes: rubbish, half a packet, and nothing at all. It stays there."""
    callers = []
    for name in names:
        for words in (b"\x00\x03abc" + b"\x04\xb0" + bytes(1200), b"\xff\xff half", b""):
            caller = socket.socket(socket.AF_UNIX)
            caller.connect(str(name))
            caller.sendall(words)
            callers.append(caller)
    return callers


def once(chat, words):
    """This message is there, one time."""
    chat.find("messages", words)  # the list of the people has the last words too, and is there first
    found = [text for _, text, _ in chat.list("messages") if words in text]
    assert len(found) == 1, f"the message {words!r} is there {len(found)} times"


def prove(case):
    alice, bob = (two_homes.fixed_home(case, name, lay_out) for name in ("pipe-alice", "pipe-bob"))
    for home in (alice, bob):
        people_app.record(home)
        chat_app.record(home)
    join(alice, bob)
    alices, bobs = begin(alice, "Alice"), begin(bob, "Bob")
    meet(alice, bob, "through the pipe")
    at_alice, at_bob = chat_app.Chat(alice), chat_app.Chat(bob)
    at_alice.see("Bob").open("Bob").send("are you near?")
    once(at_bob.see("Alice").open("Alice"), "are you near?")
    at_bob.send("in the same room")
    once(at_alice, "in the same room")

    callers = disturb(bobs)
    at_alice.send("somebody knocks at your door")
    once(at_bob, "somebody knocks at your door")
    for caller in callers:
        caller.close()

    # Bob's Home stands still with a message on its way to it, and is killed.
    frozen = [bob.host, *(pid for pid, _ in bob.children())]
    for pid in frozen:
        os.kill(pid, signal.SIGSTOP)
    at_alice.send("this one is on its way")
    time.sleep(1)
    killed(bob)
    at_alice.see("this one is on its way", "Sending")
    assert pipes() >= bobs, "a killed Home cannot take its pipes away, and this test wants to see them left behind"
    assert start_again(bob, bobs) == bobs, "after the crash Bob's Home has other pipes than before"
    at_bob = chat_app.Chat(bob)
    once(at_bob.see("Alice").open("Alice").see("this one is on its way", seconds=240), "this one is on its way")
    at_alice.gone("Sending", 240)

    # A program that is no Home has the names of Bob's pipes while his Home is off.
    bob.stop()
    assert not pipes() & bobs, "Bob's Home has ended, and its pipes are still there"
    stranger = Stranger(bobs)
    at_alice.send("only Bob may read this")
    if not alice.until(lambda: len(stranger.heard) > 1200, 120):
        raise NoResult("Alice's Home never called at the pipe that the other program holds")
    time.sleep(5)
    at_alice.see("only Bob may read this", "Sending")
    assert b"only Bob may read this" not in stranger.heard, "a program that is not Bob's Home can read the message"
    stranger.ends()
    start_again(bob, bobs)
    at_bob = chat_app.Chat(bob)
    once(at_bob.see("Alice").open("Alice").see("only Bob may read this", seconds=240), "only Bob may read this")
    at_alice.gone("Sending", 240)

    # The owner's way back. It also shows that nothing else than the pipe carried all this.
    bob.stop()
    bob.run("config", "set", SETTING, "false")
    bob.start(env=ALONE)
    assert not pipes() & bobs, "Bob switched the pipe off, and it is there"
    at_alice.send("no pipe, no way")
    time.sleep(20)
    at_alice.see("no pipe, no way", "Sending")
    bob.stop()
    bob.run("config", "set", SETTING, "true")
    start_again(bob, bobs)
    at_bob = chat_app.Chat(bob)
    once(at_bob.see("Alice").open("Alice").see("no pipe, no way", seconds=240), "no pipe, no way")
    for home, theirs in ((alice, alices), (bob, bobs)):
        home.stop()
        assert not pipes() & theirs, "a Home has ended, and its pipes are still there"
    return ("two Homes on one computer whose owners set nothing become contacts and write to each other through the pipe "
            "between them; a message that was on its way when one Home was killed arrives once when it is back; a program "
            "that is no Home disturbs nobody at a pipe, and with the name of one it reads nothing; the owner can switch "
            "the pipe off")
