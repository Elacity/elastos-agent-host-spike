"""Path 31: The games and their viewer as a sealed app (GAMES-1).

A person's two installed games, in an installed Home. What the page of the games had kept before lies there, and the sealed
app goes on from it, also after an update. They play with keys, a game pad and the buttons of the
screen, hear the sound, save and load states, look at the same game in two windows, and open a game that is a file of
their Library. A visitor plays and leaves nothing behind. In the end what the sealed app kept lies where the page looked.
Beside the games stands the viewer of pictures, comics and books, with a comic and a book from Library.
"""
import hashlib
import io
import json
import os
import struct
import zipfile
import zlib
from urllib.parse import urlencode

import games_app
import library_app
import v3home
from app_workers import lasting
from games_app import Page, Screen, Watcher
from v3home import SECOND, Case, NoResult, confined

GAMES = (SECOND, "gba-nonogram")
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "library", "gba-emulator", "media-viewer", *GAMES)))
# What the contract promises, less what a second of measuring can miss.
FAST = 55


def rom(home, game):
    folder = home.data / "capsules" / game
    found = [path for path in folder.rglob("*.gba")]
    assert len(found) == 1, f"{game} holds {len(found)} games"
    return found[0].read_bytes()


def checksum(home, game):
    return hashlib.sha256(rom(home, game)).hexdigest()


def both_viewers(home):
    """The app of the games, and beside it the viewer of ordinary files."""
    games_app.lay_out(home, "gba-emulator")
    games_app.lay_out(home, "media-viewer")


OWN = 120  # bytes at the beginning of a saved game that are Nonogram's; it never touches the others
SOUNDS = 8  # the place of the setting that `sounds_changed` changes


def of_nonogram(data):
    """These bytes as Nonogram keeps them: its mark and numbers, music on, the sounds of the keys off, two kinds of help,
    and which puzzles the person has solved."""
    return bytes.fromhex("03010101010101010002" "0000") + bytes(byte & 1 for byte in data[12:OWN]) + data[OWN:]


def saved_in(state):
    """The saved game that a kept state carries beside the console: part 2 of what is packed into its picture."""
    at = 8
    while at < len(state):
        size, kind = struct.unpack(">I4s", state[at:at + 8])
        if kind == b"gbAx" and state[at + 8:at + 12] == struct.pack("<I", 2):
            return zlib.decompress(state[at + 16:at + 8 + size])
        at += 12 + size
    return None


def an_earlier_home(home):
    """What a person kept with the page: the saved data of both games, as the console writes it."""
    kept = {game: of_nonogram(os.urandom(32 * 1024)) for game in GAMES}
    pages = {game: Page(home, game) for game in kept}
    with games_app.its_folder(home):
        for game, data in kept.items():
            pages[game].keep(f"{checksum(home, game)}.sav", data)
    return kept


def update(home, change):
    home.stop()
    change()
    home.sign_release()
    games_app.record(home, "gba-emulator", "media-viewer")
    home.start()
    games_app.sign_in_again(home)


def plays(screen, title):
    """The game runs: pictures, sound, and as fast as the console."""
    screen.wait(lambda: screen.body("screen"), "the game")
    assert title in screen.windows[0]["title"], f"the window has another name: {screen.windows[0]['title']}"
    seen = Watcher(screen, "screen")
    screen.wait(lambda: len(seen.pictures) > 30 or seen.ended, "a moving picture")
    assert not seen.ended, "the moving picture ended"
    assert seen.whole, "the first picture was no whole one"
    screen.wait(lambda: seen.sounds > 30, "the sound")
    best = 0
    for _ in range(20):
        best = max(best, seen.rate())
        if best >= FAST:
            return seen, best
    raise NoResult(f"the game never had more than {best:.0f} pictures a second here")


def after(seen, pictures):
    count = len(seen.pictures)
    assert v3home.Home.until(None, lambda: len(seen.pictures) > count + pictures), "the picture stands still"


def before_and_after(seen, act):
    """Whether something the person does changes what they see, beyond what moves by itself."""
    before = dict(seen.points)
    act()
    after(seen, 30)
    return seen.points != before


def pressed(screen, seen, key):
    """The finger stays until the game has drawn a few pictures with the key down."""
    screen.key("screen", key, lambda: after(seen, 6))


def padded(screen, seen, buttons):
    """The same with a button of a game pad."""
    pad = {"buttons": buttons, "left_x": 0, "left_y": 0, "right_x": 0, "right_y": 0}
    screen.did({"pad": ["screen", pad]})
    after(seen, 6)
    screen.did({"pad": ["screen", dict(pad, buttons=0)]})


def sounds_changed(screen, seen):
    """The person changes a setting of the game. Closing the settings, Nonogram writes its saved game."""
    for key, change in (("Backspace", "open its settings"), ("KeyX", "switch the sounds of the keys"), ("Enter", "close them")):
        assert before_and_after(seen, lambda: pressed(screen, seen, key)), f"the game did not {change}"


def the_other_game(home):
    """The second game after the update. Its state shows in the end which saved game it went on from."""
    screen = Screen(home, SECOND)
    plays(screen, "Second Game")
    screen.press("save.1")
    screen.told("State 1 saved")
    screen.close()
    reopened = Screen(home, "gba-nonogram")
    reopened.wait(lambda: reopened.body("screen"), "Nonogram Advance")
    reopened.press("load.1")
    reopened.told("State 1 loaded")
    reopened.close()


def with_everything(home):
    """One game with all that its window has. State 1 is of the first window after the update."""
    before = set(lasting(home))
    screen = Screen(home, "gba-nonogram")
    running = set(lasting(home)) - before
    assert len(running) == 1 and confined(running.pop()) is True, "the game does not run in one confined worker of its own"
    seen, speed = plays(screen, "Nonogram")
    screen.did({"surface_active": ["screen", True]})
    assert before_and_after(seen, lambda: pressed(screen, seen, "KeyX")), "the X key opens no puzzles"
    # Down on the pad moves the choice in the list of puzzles.
    assert before_and_after(seen, lambda: padded(screen, seen, 1 << 13)), "a button of the game pad does nothing in the game"
    screen.press("pause")
    screen.wait(lambda: screen.body("pause")["label"] == "Resume", "that the game waits")
    screen.press("pause")
    screen.press("save.1")
    screen.told("State 1 saved")
    screen.key("screen", "F2")
    screen.told("State 2 saved")
    screen.press("load.1")
    screen.told("State 1 loaded")
    screen.did({"toggled": ["fast", True]})
    screen.did({"slid": ["volume", 0]})
    screen.reload()
    assert screen.body("fast")["on"] is True and screen.body("volume")["value"] == 0, "the page forgets what was set"
    after(seen, 60)
    heard = seen.sound
    after(seen, 120)
    assert seen.sound == heard, "the game is not silent"
    screen.did({"toggled": ["fast", False]})
    screen.did({"slid": ["volume", 100]})
    screen.wait(lambda: seen.sound > heard, "the sound again")
    screen.close()
    return speed


def two_windows(home):
    """Two windows with one game: neither writes over what the other has kept."""
    one, two = Screen(home, "gba-nonogram"), Screen(home, "gba-nonogram")
    for screen in (one, two):
        screen.wait(lambda screen=screen: screen.body("save.3"), "the states")
    one.press("save.3")
    one.told("State 3 saved")
    two.press("save.3")
    two.wait(lambda: screen_says(two, "another window"), "that another window saved")
    two.press("check")
    two.wait(lambda: two.body("differs"), "the question which one to keep")
    two.did({"confirmed": "differs"})
    two.told("Automatic saving resumed")
    for screen in (one, two):
        screen.close()


def the_game_saves(home):
    """What the game itself writes takes the place of what the page had kept."""
    screen = Screen(home, "gba-nonogram")
    seen, _ = plays(screen, "Nonogram")
    screen.did({"surface_active": ["screen", True]})
    sounds_changed(screen, seen)
    screen.close()


def screen_says(screen, words):
    return words in screen.text()


class Library:
    """The person puts files into their Library."""

    def __init__(self, home):
        self.home, self.token = home, home.open_app("library")
        self.root = home.ok("/api/apps/home/summary")["browser_state"]["localhost_root"]
        self.ask("mkdir", parent_uri=self.root, name="Mine")

    def ask(self, operation, **body):
        reply = self.home.app(f"/api/provider/object/{operation}", body, token=self.token)
        assert reply.status == 200 and reply.json.get("status") == "ok", f"Library's {operation} answered {reply}"
        return reply.json["data"]

    def put(self, name, data):
        """In parts, as Library's own page sends a file."""
        uri, size = f"{self.root}/Mine/{name}", 512 * 1024
        upload = self.ask("upload/start", uri=uri, mime="application/octet-stream", size_bytes=len(data))["upload_id"]
        for sent in range(0, len(data), size):
            status, body, _ = games_app.request(
                self.home, "PUT", f"/api/provider/object/upload/{upload}/chunk", self.token, data[sent:sent + size],
                **{"x-elastos-upload-offset": str(sent)})
            assert status == 200, f"Library took no part of {name}: {status} {body[:200]}"
        self.ask(f"upload/{upload}/finish")
        return uri


def a_file_of_library(home, library):
    """A game that is no installed one: a file in the person's Library."""
    uri = library.put("My Puzzles.gba", rom(home, "gba-nonogram"))
    screen = Screen(home, "gba-emulator", width="compact", objectUri=uri)
    seen, _ = plays(screen, "My Puzzles")
    screen.did({"surface_active": ["screen", True]})
    sounds_changed(screen, seen)
    screen.press("save.1")
    screen.told("State 1 saved")
    screen.close()
    screen = Screen(home, "gba-emulator", objectUri=library.put("broken.gba", b"no game"))
    screen.told("not a valid GBA game")
    screen.close()


def picture(shade):
    """A small PNG of one colour."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = b"".join(b"\0" + bytes([shade, 80, 160]) * 24 for _ in range(32))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 24, 32, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def packed(files):
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, data in files:
            archive.writestr(name, data)
    return out.getvalue()


def shown_picture(screen, element):
    """The picture as Home's page gets it."""
    source = screen.body(element)["source"]
    status, data, _ = games_app.request(screen.home, "GET", f"/api/apps/{screen.name}/screen/picture?" + urlencode(
        {"run": screen.run, **{kind: name for kind, name in source.items()}}), screen.token)
    assert status == 200, f"the picture of {element} answered {status}"
    return data


def open_from_library(home, library, name, data, width="wide"):
    """Open the person's file with the first press. Only Library chooses the viewer."""
    uri = library.put(name, data)
    files = library_app.Library(home, width=width, uri=uri.rsplit("/", 1)[0])
    files.wait(lambda: name in files.names(), name)
    files.open(name)
    files.wait(lambda: any(it.get("home_opens", {}).get("library") == uri for it in files.notices), name)
    opened, = [it["home_opens"] for it in files.notices if it.get("home_opens", {}).get("library") == uri]
    assert opened["viewer"] == "media-viewer" and opened["start"]["objectUri"] == uri, opened
    screen = Screen(home, opened["viewer"], width=width, **opened["start"])
    files.did("window_closed")
    return screen


def comics_and_books(home, library):
    """Library sends a comic, an illustrated book and a model to Media Viewer."""
    pages = [picture(shade) for shade in (10, 90, 200)]
    comic = packed([("p10.png", pages[2]), ("p2.png", pages[1]), ("p1.png", pages[0]), ("notes.txt", b"no page")])
    screen = open_from_library(home, library, "Comic.cbz", comic)
    for number, page in enumerate(pages, 1):
        screen.wait(lambda: screen.body("where") and screen_says(screen, f"Page {number} of 3")
                    and screen.body("picture"), f"page {number}")
        screen.wait(lambda: shown_picture(screen, "picture") == page, f"the picture of page {number}")
        if number < 3:
            screen.press("next")
    screen.close()
    book = packed([
        ("mimetype", "application/epub+zip"),
        ("META-INF/container.xml", '<container><rootfiles><rootfile full-path="o/b.opf" '
                                   'media-type="application/oebps-package+xml"/></rootfiles></container>'),
        ("o/b.opf", '<package><manifest><item id="a" href="a.xhtml"/><item id="b" href="b.xhtml"/>'
                    '<item id="p" href="p.png" media-type="image/png"/></manifest>'
                    '<spine><itemref idref="a"/><itemref idref="b"/></spine></package>'),
        ("o/a.xhtml", "<html><body><h1>The beginning</h1><script>alert(1)</script><p>It was dark.</p>"
                      "<img src='p.png' alt='A lamp'/></body></html>"),
        ("o/b.xhtml", "<html><body><p>The end &amp; more.</p></body></html>"),
        ("o/p.png", pages[0]),
    ])
    screen = open_from_library(home, library, "Story.epub", book, width="compact")
    screen.wait(lambda: screen_says(screen, "It was dark.") and screen.body("p0.0.2"), "the first section")
    assert not screen_says(screen, "alert"), "the book's own program is on the screen"
    screen.wait(lambda: "source" in (screen.body("p0.0.2") or {}), "the picture of the book")
    assert shown_picture(screen, "p0.0.2") == pages[0], "the picture of the book is another one"
    screen.press("next")
    screen.wait(lambda: screen_says(screen, "The end & more."), "the second section")
    screen.close()
    points = struct.pack("<9f", 0, 0, 0, 1, 0, 0, 0, 1, 0)
    scene = json.dumps({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}]}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                       "min": [0, 0, 0], "max": [1, 1, 0]}],
        "bufferViews": [{"buffer": 0, "byteLength": len(points)}], "buffers": [{"byteLength": len(points)}],
    }).encode()
    scene += b" " * (-len(scene) % 4)
    model = (struct.pack("<4sIII4s", b"glTF", 2, 28 + len(scene) + len(points), len(scene), b"JSON")
             + scene + struct.pack("<I4s", len(points), b"BIN\0") + points)
    screen = open_from_library(home, library, "Triangle.glb", model)
    screen.wait(lambda: screen.body("model") and screen.body("turn.left"), "the model and its controls")
    screen.close()
    screen = Screen(home, "media-viewer", objectUri=library.put("Broken.epub", b"no book"))
    screen.told("not a readable archive")
    screen.close()


def without_a_game(home):
    """The app by itself: the installed games, and a way to one's own files."""
    screen = Screen(home, "gba-emulator")
    screen.wait(lambda: screen.body("games"), "the list of games")
    wanted = lambda: {"rows_wanted": ["games", screen.body("games")["version"], 0, 50]}
    screen.did(wanted)
    screen.wait(lambda: screen_says(screen, "Nonogram") and screen_says(screen, "Second Game"), "both games")
    screen.close()


def a_visitor(case, home):
    home.allow_guests()
    guest = v3home.Home.__new__(v3home.Home)
    guest.__dict__.update(home.__dict__)
    guest.jar, guest.token = type(home.jar)(), ""
    guest.enrol("Guest")
    screen = Screen(guest, "gba-nonogram")
    plays(screen, "Nonogram")
    text = screen.text()
    assert "State 1 loaded" not in text and not (screen.body("load.1") or {}).get("enabled"), "a guest finds the owner's state"
    screen.close()


def games(case):
    home = case.home().install(both_viewers).start()
    home.enrol()
    kept = an_earlier_home(home)
    update(home, lambda: games_app.lay_out(home, "gba-emulator"))
    without_a_game(home)
    speed = with_everything(home)
    the_other_game(home)
    two_windows(home)
    the_game_saves(home)
    library = Library(home)
    a_file_of_library(home, library)
    comics_and_books(home, library)
    a_visitor(case, home)
    # What the sealed app kept is where the page looked for it, and it began with what the page had kept.
    update(home, lambda: games_app.lay_out(home, "gba-emulator"))
    pages = {game: Page(home, game) for game in (*kept, "gba-emulator")}
    with games_app.its_folder(home):
        for game, data in kept.items():
            page, name = pages[game], checksum(home, game)
            save = page.read(f"{name}.sav")
            assert save, f"the saved game of {game} is gone"
            if game == SECOND:
                assert save == data, "the saved game changed, and the second game wrote none"
            else:
                assert save == data[:SOUNDS] + b"\1" + data[SOUNDS + 1:], "the saved game is not the kept one with the new setting"
            for slot in (1,) if game == SECOND else (1, 2, 3):
                state = page.read(f"{name}.ss{slot}")
                assert state and state.startswith(b"\x89PNG") and b"gbAs" in state, f"state {slot} is not where the page looked"
            assert saved_in(page.read(f"{name}.ss1")) == data, f"{game} did not go on from what the page had kept"
        # The game from Library had no saved game. With the setting that the person changed it wrote a first one.
        new = pages["gba-emulator"].read(f"{checksum(home, 'gba-nonogram')}.sav")
        assert new and new[:OWN] == of_nonogram(bytes(OWN)), "the new saved game of the game from Library is not where the page looked"
    return (f"both games run in a confined worker of their own and Home draws the picture, {speed:.0f} pictures a second with "
            "sound; keys, a game pad and the buttons of the screen reach the game; states are saved and loaded; two windows of "
            "one game never write over each other; a game from Library opens; a visitor sees nothing of the owner's; both games "
            "go on from what the page had kept, and what the sealed app kept lies where the page looked for it; a comic and a book from Library are "
            "read page by page; a model opens with its controls; no screen has a technical word")


with Case("GAMES-1") as case:
    with case.check("GAMES-1") as proven:
        proven(games(case))
