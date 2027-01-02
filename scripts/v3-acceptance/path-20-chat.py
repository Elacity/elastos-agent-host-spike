"""Path 20: Chat as an app that runs apart (APP-2-CHAT).

APP-2-CHAT itself: the room of one Home. Its owner writes in Chat, lets somebody without a Home come in by the link and
sends them away again, and the messages are there after a restart. What was written and not sent is there when Chat is
opened again. APP-2-CHAT/B: two people with a Home each. They send a photo, answer, look for words, mark a message as
unread and delete one for themselves. One writes while the other's Home is off, and it arrives when it is on again.
"""
import base64
import http.cookiejar
import json
import os
import re
import struct
import time
import urllib.error
import urllib.request
import zlib

import chat_app
import people_app
import v3home
from chat_app import Chat
from people_app import People, connected
from page_clicks import click_through, visitor
from two_homes import DIRECT, fixed_home, join_homes
from v3home import Case, NoResult, NotConnected, one_line

v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "library", "file-viewer")))  # Chat opens files there

# One red point.
PICTURE = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==")
TECHNICAL = r"\b(Internet|internet|[Nn]etwork|[Cc]arrier|DID)\b"


def photo(width=640, height=480):
    """A picture as large as a real one: it goes from Home to Home in several parts."""
    def part(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = b"".join(b"\0" + os.urandom(width * 3) for _ in range(height))
    return (b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + part(b"IDAT", zlib.compress(rows, 0)) + part(b"IEND", b""))


class Guest:
    """Somebody with the link and nothing else: a browser of their own, with no sign-in to this Home."""

    def __init__(self, home, name):
        self.home, self.name, self.jar = home, name, http.cookiejar.CookieJar()

    def ask(self, path, body=None):
        origin = self.home.origin
        headers = {"Origin": origin, "Sec-Fetch-Site": "same-origin", "Content-Type": "application/json"}
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(origin + path, data=data, headers=headers)
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(self.jar))
        try:
            with opener.open(request, timeout=60) as answer:
                return answer.status, answer.read().decode()
        except urllib.error.HTTPError as refused:
            with refused:
                return refused.code, refused.read().decode()

    def knock(self):
        return self.ask("/api/browser/session/request",
                        {"display_name": self.name, "device_label": "Browser", "capabilities": ["room.access"]})

    def poll(self):
        return self.ask("/api/apps/chat-room/poll", {"since": 0})

    def write(self, words):
        return self.ask("/api/apps/chat-room/objects/send", {"request_id": f"guest:{len(words)}", "body": words})


def chat_home(case, name):
    home = case.home(name).install(chat_app.lay_out)
    chat_app.record(home)
    return home


def nothing_technical(chat):
    found = re.search(TECHNICAL, chat.text())
    assert not found, f"Chat shows the word {found[0]}"


def the_guests_page(home):
    status, page = Guest(home, "nobody").ask("/apps/chat-room/")
    assert status == 200 and "Ask to join" in page, f"the link shows no page for guests: {status} {one_line(page)}"
    for part in ("guest.js", "guest.css", "words.js"):
        assert Guest(home, "nobody").ask(f"/apps/chat-room/guest/{part}")[0] == 200, f"{part} of that page is missing"


def let_in(home, asked):
    inbox, action = home.open_app("inbox"), f"room-approve-request:{asked}"
    proof = home.step_up("inbox.approve", {"action_id": action}, inbox)
    said = home.app("/api/apps/inbox/actions", {"action_id": action, "step_up_token": proof}, token=inbox)
    assert said.status == 200, f"the owner cannot let the guest in: {said}"


def a_guest_with_a_browser(home, chat):
    """The page behind the link, with real clicks. The door is open and the owner looks at who waits."""
    with visitor(home, "chat-guest-installed-home-browser.mjs", "Gina", "Hugo"):
        for name in ("Gina", "Hugo"):
            let_in(home, chat.find("waiting", name))
    chat.page("talk")
    chat.see("written by Gina", "tone.wav")
    times = sum("written by Gina" in words for _, words, _ in chat.list("messages"))
    assert times == 1, f"the message whose answer was lost is there {times} times"


def a_guest(home, chat):
    """By the link into the room, and out again."""
    ann = Guest(home, "Ann")
    status, words = ann.knock()
    assert status == 403, f"somebody without a Home was heard before the owner opened the door: {status} {one_line(words)}"
    chat.has("access").page("access")
    chat.did({"toggled": ["web-door", True]})
    if not home.until(lambda: ann.knock()[0] == 200, 60):
        raise AssertionError("the owner opened the door, and the guest cannot ask")
    asked = json.loads(ann.knock()[1])["request_id"]
    assert ann.poll()[0] == 403, "a guest reads the room before anybody let them in"
    chat.see("Ann", "Answer in Inbox")
    let_in(home, asked)
    status, answer = ann.ask(f"/api/browser/session/request/{asked}")
    assert status == 200 and "approved" in answer, f"the guest does not hear the yes: {status} {one_line(answer)}"
    status, room = ann.poll()
    assert status == 200 and "hello from the owner" in room, f"the guest does not see the room: {status} {one_line(room)}"
    assert ann.write("hello from Ann")[0] == 200, "the guest cannot write"
    for path in ("/api/apps/home/summary", "/api/apps/chat-room/summary", "/api/apps/chat-room/direct/conversations"):
        assert ann.ask(path)[0] == 403, f"a guest of the room gets {path}"
    chat.page("talk")
    chat.see("hello from Ann")
    chat.page("access")
    chat.row("guests", "Ann", "remove", "Remove Ann?")
    chat.did({"confirmed": "remove-guest"})
    if not home.until(lambda: ann.poll()[0] == 403, 60):
        raise AssertionError("a guest who was removed still reads the room")


def one_home(case):
    home = chat_home(case, "home")
    home.start()
    home.enrol("Olga")
    chat = Chat(home)
    chat.into("Chat").has("write")
    chat.send("hello from the owner")
    chat.attach("cat.png", "image/png", PICTURE)
    assert chat.picture("cat.png") == PICTURE, "the picture in the message is another one"
    chat.press("search-open").has("search")
    chat.did({"typed": ["search", "the owner"]})
    chat.see("1 message").press("search-close").gone("1 message")
    second = chat.another_window()
    second.send("from the second window")
    chat.see("from the second window")
    second.did("window_closed")
    nothing_technical(chat)
    the_guests_page(home)
    a_guest(home, chat)
    a_guest_with_a_browser(home, chat)
    chat.write("not sent yet")
    opened = Chat(home)
    assert opened.run != chat.run, "Home shows the run that is open already, so this shows nothing"
    opened.see("not sent yet")
    home.stop()
    home.start()
    home.open_keys()
    again = Chat(home)
    again.into("Chat").see("hello from the owner", "hello from Ann")
    again.send("and after a restart")
    old = chat.ask("view", query="&after=0&now=true")
    assert old.status != 200, f"the run from before the restart still shows its screen: {old}"
    return ("the owner writes in Chat, sends a picture and uses a second window, a guest comes in by the link after two "
            "yeses and is sent away, two others are in one real browser, each as themselves, read, write, play a sound and leave, words that were not sent are in the next Chat, a restart keeps every message")


def become_contacts(alice, bob):
    """Alice adds Bob in People, and Bob accepts in Inbox."""
    People(alice).ask(People(bob).own_id())
    people_app.accept(bob)
    for home in (alice, bob):
        if not home.until(lambda: connected(home)):
            raise NoResult("the two people never became contacts")


def between_contacts(at_alice, at_bob):
    """What the two do with one message after the other."""
    boat = photo()
    at_alice.attach("boat.png", "image/png", boat).see("Take boat.png out").gone("Adding…")
    assert "Take boat.png out" in at_alice.look().text(), f"the photo did not stay: {one_line(at_alice.words(), 1500)}"
    at_alice.send("look at this")
    assert at_alice.picture("look at this") == boat, "Alice sees another picture than she sent"
    assert at_bob.see("look at this").picture("look at this") == boat, "Bob got another picture"
    at_bob.row("messages", "look at this", "answer", "Answer to Alice")
    at_bob.send("what a boat")
    at_alice.see("You: “look at this”", "what a boat")
    at_alice.row("messages", "look at this", "arrival", "has confirmed it")
    at_alice.did({"left": "message-state"})
    # Bob has the same chat open in another place. That goes on showing it, and opens nothing.
    elsewhere = Chat(at_bob.home).see("Alice").open("Alice").see("look at this")
    at_bob.row("messages", "look at this", "unread", "Marked unread")
    at_bob.see("1 unread")
    for _looks_again in range(8):
        time.sleep(1)
        assert "1 unread" in elsewhere.look().text(), "the other open Chat read what Bob marked as unread"
    at_bob.see("1 unread").open("Community").open("Alice").gone("1 unread")
    at_bob.did({"typed": ["find", "boat"]})
    at_bob.see("1 message")
    at_bob.did({"typed": ["find", ""]})
    at_bob.row("messages", "look at this", "delete", "Delete this message for you?")
    at_bob.did({"confirmed": "delete-message"})
    at_bob.see("Deleted on your Home.").gone("look at this")
    at_alice.see("look at this")


def two_homes(case):
    """Alice writes while Bob's Home is off. Her Home delivers when his is on again."""
    homes = [fixed_home(case, name, chat_app.with_people) for name in ("alice", "bob")]
    alice, bob = homes
    for home in homes:
        chat_app.record(home)
        people_app.record(home)
    join_homes(alice, bob)
    alice.enrol("Alice")
    bob.enrol("Bob")
    become_contacts(alice, bob)
    at_alice, at_bob = Chat(alice), Chat(bob)
    at_alice.see("Bob").open("Bob").send("are you there?")
    at_bob.has("choose").see("Alice", "are you there?")
    chats = at_bob.list("chats")
    assert chats[-1][0] == "community", "Community belongs after the contacts"
    assert "Alice" in chats[0][1] and "are you there?" in chats[0][1], "the latest message belongs beside Alice"
    assert any(span.get("when") for cell in chats[0][2]["cells"] for span in cell), "the preview has no time"
    at_bob.open("Alice").find("messages", "are you there?")
    at_bob.send("yes, I am")
    at_alice.find("messages", "yes, I am")
    between_contacts(at_alice, at_bob)
    with_bob = at_alice.find("chats", "Bob")
    at_alice.open("Community").write("half a thought")
    at_alice.led_to(with_bob).see("yes, I am").gone("half a thought")
    at_alice.find("messages", "yes, I am")
    at_alice.open("Community").see("half a thought")
    nothing_technical(at_alice)
    at_alice.open("Bob")
    bob.stop()
    at_alice.send("this waits for you")
    at_alice.see("Sending")
    later = photo()
    at_alice.attach("later.png", "image/png", later).see("Take later.png out").gone("Adding…")
    at_alice.send("a photo for later")
    bob.start(env=DIRECT)
    bob.open_keys()
    back = Chat(bob).see("Alice").open("Alice").see("this waits for you", "a photo for later", seconds=240)
    assert back.picture("a photo for later") == later, "the photo that waited is another one"
    at_alice.gone("Sending", 240)
    # A closing run has a stand-in for the file store, which answers nobody: Home cannot tell what it has, and says that.
    store = "silent store" if (alice.data / "bin/kubo").exists() else "no store"
    click_through(alice, "sealed-chat-installed-home-browser.mjs", 3, store)
    return ("two people write to each other in Chat, with a photo, an answer, a search and a deleted message, the open Chat goes where People leads and keeps unsent words, and a "
            "message for a Home that was off arrives when it is on again; the same with real clicks at a desk, in German "
            "and on a phone")


with Case("APP-2-CHAT", "APP-2-CHAT/B") as case:
    with case.check("APP-2-CHAT") as proven:
        proven(one_home(case))
    with case.check("APP-2-CHAT/B") as proven:
        if case.rows.get("APP-2-CHAT", ("",))[0] == "NOT CONNECTED":
            raise NotConnected("Home does not open Chat as an app that runs apart yet")
        proven(two_homes(case))
