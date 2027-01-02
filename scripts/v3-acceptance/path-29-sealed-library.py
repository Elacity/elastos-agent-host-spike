"""Path 29: Library as a sealed app (LIBRARY-1).

A person's folders and files, in an installed Home. They begin with the page of Library that Home had before, get the
sealed app in its place, and find everything as it was. Then they do with it what they did with the page: folders, names,
upload and download, preview, search, moving, Trash, sharing, photos by time, thousands of files. Another person of the
same Home sees only their own files.
"""
import base64
import json
import os
import struct
import subprocess
import zlib
from pathlib import Path

import library_app
import v3home
from app_workers import lasting
from library_app import Library
from v3home import ROOT, Case, Outside, confined, one_line

v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "library")))
MANY = 2_000


class OldPage:
    """The requests that the page of Library sent before it was a sealed app. Home opens no web page any more, so they
    go out with the right of today's app. The journey from the published 2.0.2 (path 10) has the page itself."""

    def __init__(self, home):
        self.home, self.token = home, home.open_app("library")
        self.root = home.ok("/api/apps/home/summary")["browser_state"]["localhost_root"]

    def ask(self, operation, **body):
        reply = self.home.app(f"/api/provider/object/{operation}", body, token=self.token)
        assert reply.status == 200 and reply.json.get("status") == "ok", f"the page's {operation} answered {reply}"
        return reply.json["data"]

    def write(self, place, data):
        return self.ask("write", uri=f"{self.root}/{place}", data=base64.b64encode(data).decode())["object"]

    def folder(self, place, name):
        self.ask("mkdir", parent_uri=f"{self.root}/{place}".rstrip("/"), name=name)


def an_earlier_home(home):
    """What a person kept with the page: files with every kind of name, one in Trash, and a folder with thousands."""
    page = OldPage(home)
    for place, name in (("", "Documents"), ("", "Pictures"), ("Documents", "Letters"), ("Pictures", "Many")):
        page.folder(place, name)
    kept = {"Documents/notes.md": b"# Notes\r\nFirst line", "Documents/Rechnung äö 100%.pdf": os.urandom(70_000),
            "Documents/Letters/one.txt": b"one", "Documents/film.mp4": b"not a real film", "Documents/.hidden": b"dot"}
    for place, data in kept.items():
        page.write(place, data)
    old = page.write("Documents/thrown away.txt", b"still here")
    page.ask("trash", uri=old["uri"], if_revision=old["revision"])
    for number in range(MANY):
        page.write(f"Pictures/Many/photo {number:05}.txt", b"%d" % number)
    return kept


def everything_is_there(library, kept):
    library.shows("Letters", "film.mp4", "notes.md", "Rechnung äö 100%.pdf")
    library.press("m-hidden")
    library.wait(lambda: ".hidden" in library.names(), ".hidden")
    library.press("m-hidden")
    for name in ("Rechnung äö 100%.pdf", "notes.md"):
        library.act("i-download", name)
        assert library.downloaded(name) == kept[f"Documents/{name}"], f"{name} came back as something else"
    library.go("Trash")
    library.shows("thrown away.txt")
    library.act("i-restore", "thrown away.txt")
    library.told('Restored "thrown away.txt".')
    library.go("Documents")
    library.wait(lambda: "thrown away.txt" in library.names(), "the restored file")


def looks_elsewhere(library):
    """Whether Library still waits for what Home finds in the other places."""
    library.look()
    return "looks in all places" in library.body("files")["empty"]


def thousands(library):
    library.go("Pictures")
    library.open("Many")
    library.wait(lambda: library.body("files")["total"] == MANY, f"{MANY} files")
    names = library.names()
    assert names == [f"photo {number:05}.txt" for number in range(MANY)], f"the list is another one: {names[:3]}"
    found = sum("1" in name for name in names)
    library.press("find")
    library.wait(lambda: library.body("search"), "the search")
    library.did({"typed": ["search", "0299"]})
    library.wait(lambda: library.body("files")["total"] == 1, "the one found file")
    # More than one call to Home takes, chosen from what the search found.
    # Home looks in the other folders too, and none of them has a name with these letters.
    library.did({"typed": ["search", "1"]})
    library.wait(lambda: library.body("files")["total"] >= found, f"{found} found files")
    library.wait(lambda: not looks_elsewhere(library), "the end of the search in all places")
    elsewhere = [name for name in library.names() if not name.startswith("photo ")]
    found += len(elsewhere)
    library.press("m-all")
    library.wait(lambda: f"{found} selected" in library.text(), "all of them selected")
    library.press("i-trash")
    library.told(f"Moved {found} items to Trash.")
    library.press("find")
    stay = MANY - found + len(elsewhere)
    library.wait(lambda: library.body("files")["total"] == stay, "the files that stay")
    library.press("back")


def a_stop(library, folder):
    """The person stops in the middle of many files. Library does not say that nothing happened, and Home goes no further
    than the one it has in hand. The answer tells how many are in the folder, whenever it is asked."""
    def left():
        reply = library.home.app("/api/provider/object/list", {"uri": folder, "max": 1}, token=library.token)
        assert reply.status == 200 and reply.json.get("status") == "ok", f"the list of the folder answered {reply}"
        return reply.json["data"]["total"]
    library.go("Pictures")
    library.open("Many")
    before = left()
    library.wait(lambda: library.body("files")["total"] == before, f"the {before} files that stayed")
    library.press("m-all")
    library.wait(lambda: f"{before} selected" in library.text(), "all of them selected")
    library.press("i-trash")
    if not library.home.until(lambda: left() < before):
        raise v3home.NoResult("no file went to Trash")
    library.look()
    library.did({"left": next(name for name in library.windows[0]["elements"] if name.startswith("work-"))})
    library.told("Stopped. Some of them may already be moved to Trash.")
    now = left()
    assert 0 < now < before, f"{now} of {before} files are left after a stop in the middle"
    library.wait(lambda: library.body("files")["total"] <= now, "the files that stay")
    library.press("back")
    return left, now


def a_large_folder(library):
    """More than one file of Library may hold comes as one ZIP all the same."""
    library.go("Pictures")
    library.press("n-folder")
    library.write_name("Films")
    library.told('Made "Films".')
    library.open("Films")
    library.shows()
    film = bytes(60 * library_app.PART)
    library.upload(("one.mp4", film), ("two.mp4", film))
    library.told("Uploaded 2 files.")
    library.press("up")
    library.wait(lambda: "Films" in library.names(), "the folder above")
    library.act("i-zip", "Films")

    def comes():
        # A press is good for ten seconds. When Home packed longer, Library asks for one more.
        for name in library.windows[0]["elements"]:
            if name.startswith("save-"):
                library.press(name)
        return any(notice.get("download", {}).get("name") == "Films.zip" for notice in library.notices)
    library.wait(comes, "the ZIP of a large folder")
    packed = library.downloaded("Films.zip")
    assert packed.startswith(b"PK") and len(packed) > 2 * len(film), f"the ZIP has only {len(packed)} bytes"
    library.told('Downloaded "Films.zip".')
    library.go("Documents")


def names_and_folders(library):
    library.go("Documents")
    library.press("n-folder")
    library.write_name("Letters")
    library.wait(lambda: "there already" in library.body("d-name")["problem"], "that the name is taken")
    library.write_name("Plans")
    library.told('Made "Plans".')
    library.act("i-rename", "thrown away.txt")
    library.write_name("kept")  # the file stays a text
    library.told('Renamed "thrown away.txt" to "kept.txt".')
    library.drop(["kept.txt"], "files", "Plans")
    library.told("Moved")
    library.open("Plans")
    library.shows("kept.txt")
    library.press("up")
    library.wait(lambda: "Plans" in library.names(), "the folder above")


def files_in_and_out(library):
    large = os.urandom(3 * library_app.PART + 17)
    library.upload(("large.bin", large), ("small.txt", b"small"))
    library.told("Uploaded 2 files.")
    library.wait(lambda: "large.bin" in library.names(), "the new files in their folder")
    library.act("i-download", "large.bin")
    assert library.downloaded("large.bin") == large, "a large file did not come back whole"
    library.upload(("small.txt", b"second"))
    library.wait(lambda: library.body("dialog"), "the question about the name")
    library.press("d-both")
    library.told('Uploaded "small 2.txt".')
    library.upload(("dropped.txt", b"dropped"), onto="Letters")
    library.told("Uploaded")
    library.act("i-zip", "Letters")
    packed = [name for name in ("Letters.zip",) if library.downloaded(name).startswith(b"PK")]
    assert packed, "the folder did not come as a ZIP"
    assert "Letters.zip" not in library.holds("Letters"), "the ZIP stayed in the folder"


def nothing_is_lost(library):
    """What a person must never lose: the old file of a replacement, and what comes to Trash behind Home's question."""
    library.go("Documents")
    library.upload(("small.txt", b"third"))
    library.wait(lambda: library.body("dialog"), "the question about the name")
    assert "to Trash" in library.text(), "nobody says where the old file goes"
    library.press("d-replace")
    library.told('Uploaded "small.txt".')
    library.act("i-download", "small.txt")
    assert library.downloaded("small.txt") == b"third", "the new file is not in the place of the old one"
    assert "small 3.txt" not in library.holds("small.txt", "small 2.txt"), "the new file kept the name that it had meanwhile"
    library.go("Trash")
    library.wait(lambda: "small.txt" in library.names(), "the old file in Trash")
    library.act("i-restore", "small.txt")
    library.told("Restored")
    library.go("Documents")
    library.wait(lambda: sum(name.startswith("small") for name in library.names()) == 3, "both files and the second one")
    # Home finds a file in another folder by the words in it.
    library.go("Pictures")
    library.press("find")
    library.wait(lambda: library.body("search"), "the search")
    library.did({"typed": ["search", "First line"]})
    library.wait(lambda: "notes.md" in library.names(), "the file of another folder with these words")
    assert "in Documents" in json.dumps(library.windows[0]["rows"]["files"]), "nobody says where the found file lies"
    library.press("find")
    library.go("Documents")


def button(library, start):
    """The first button of the screen whose name begins so."""
    return next((name for name in library.windows[0]["elements"] if name.startswith(start)), None)


def every_day(library):
    """What the page could do and a person does without thinking, each pressed once in this Home."""
    library.go("Pictures")
    library.press("n-folder")
    library.write_name("Everyday")
    library.told('Made "Everyday".')
    library.open("Everyday")
    library.wait(lambda: library.body("start-add"), "the way to bring in the first files")
    library.press("n-text")
    library.write_name("Shopping")
    library.told("Home cannot write in it yet")
    library.shows("Shopping.txt")
    assert not library.body("start-add"), "a folder with a file still begins with the way to bring some"
    library.upload(*((f"{name}.txt", name.encode()) for name in ("a", "b", "c", "d")), ("old.7z", b"7z"))
    library.told("Uploaded 5 files.")
    # One file: open it, look at it closely, share it or not.
    library.did({"rows_chosen": ["files", [library.row("a.txt")]]})
    library.wait(lambda: library.body("one-open") and library.body("one-share"), "Open and Share beside the choice")
    library.press("one-share")
    library.answer(False, "a.txt")
    library.told("Nothing was shared.")
    library.press("one-open")
    library.wait(lambda: library.windows[0]["texts"].get("d-text") == "a", "the words of the file")
    library.press("d-properties")
    library.wait(lambda: library.body("d-details"), "the button for the details")
    library.press("d-details")
    library.wait(lambda: "localhost://" in library.text(), "the exact address")
    library.did({"left": "dialog"})
    library.act("i-archive", "old.7z")
    library.wait(lambda: "cannot extract 7z" in library.text(), "what goes for this archive")
    library.did({"left": "dialog"})
    # A choice with a folder in it: the folder is named before and after.
    library.press("n-folder")
    library.write_name("Inside")
    library.told('Made "Inside".')
    library.act("i-share", "a.txt", "Inside")
    library.wait(lambda: "Not included" in library.said() and "Inside" in library.said(), "what is not shared")
    library.answer(False, "a.txt")
    library.told("Nothing was shared.")
    # Packed, taken apart, and one file of many as one file on the device.
    library.act("i-compress", "a.txt", "b.txt")
    library.told("Compressed 2 items into")
    library.wait(lambda: any(name.endswith(".zip") for name in library.names()), "the ZIP")
    packed = next(name for name in library.names() if name.endswith(".zip"))
    library.act("i-extract", packed)
    library.told("Extracted")
    library.act("i-tar", "a.txt", "b.txt")
    library.wait(lambda: any(it.get("download", {}).get("name", "").endswith(".tar.gz") for it in library.notices), "the TAR.GZ")
    # Cut: what is another file by now stays, the others go, and nothing is pasted twice.
    library.go("Pictures")
    library.open("Everyday")
    library.wait(lambda: "c.txt" in library.names(), "the folder again")
    library.act("i-cut", "c.txt", "d.txt")
    library.told("Cut 2 items.")
    folder = f"{root_of(library.home)}/Pictures/Everyday"
    for operation, body in (("trash", {"uri": f"{folder}/d.txt"}),
                            ("write", {"uri": f"{folder}/d.txt", "data": base64.b64encode(b"another").decode()})):
        reply = library.home.app(f"/api/provider/object/{operation}", body, token=library.token)
        assert reply.status == 200 and reply.json.get("status") == "ok", f"{operation} answered {reply}"
    library.open("Inside")
    library.wait(lambda: library.windows[0]["title"] == "Inside", "the folder in it")
    library.press("m-paste")
    library.told("It changed meanwhile. Cut it again.")
    library.wait(lambda: library.names() == ["c.txt"], "the file that was cut and no other")
    assert "m-paste" not in [it["id"] for it in library.body("more-menu")["items"]], "a cut can be pasted again"
    library.press("up")
    library.wait(lambda: "d.txt" in library.names(), "the other file where it was")
    # Everything, with a mark on it, and by one press.
    library.press("m-all")
    library.wait(lambda: f"{library.body('files')['total']} selected" in library.text(), "all of them selected")
    library.press("up")
    library.wait(lambda: library.windows[0]["title"] == "Pictures", "the folder above")
    library.press("back")
    library.wait(lambda: library.windows[0]["title"] == "Everyday", "the way back")
    library.go("Documents")


def the_rest_of_the_list(library):
    """What no other step here presses: the view, the order, the ways back and on, one more window, a copy, one file for
    good, a file that the search found in another folder, and a photo that is turned."""
    library.go("Documents")
    for view, look in (("v-icons", "tiles"), ("v-details", "table")):
        library.press(view)
        library.wait(lambda: library.body("files")["look"] == look, f"the files as {look}")
    for order in ("s-size", "s-down", "s-up", "s-name"):
        library.press(order)
    library.press("m-properties")
    library.wait(lambda: library.body("dialog"), "the properties of the folder")
    library.did({"left": "dialog"})
    library.open("Letters")
    library.wait(lambda: library.windows[0]["title"] == "Letters", "the folder")
    library.press("back")
    library.wait(lambda: library.windows[0]["title"] == "Documents", "the way back")
    library.press("forward")
    library.wait(lambda: library.windows[0]["title"] == "Letters", "the way on")
    library.press("up")
    library.wait(lambda: library.windows[0]["title"] == "Documents", "the folder above")
    library.act("i-window", "Letters")
    library.wait(lambda: any(window["title"] == "Letters" for number, window in library.windows.items() if number), "one more window")
    # A copy, and that copy deleted for good. The file itself stays.
    library.act("i-copy", "notes.md")
    library.told("Copied 1 item.")
    library.go("Pictures")
    library.press("m-paste")
    library.told('Copied "notes.md" to Pictures.')
    library.wait(lambda: "notes.md" in library.names(), "the copy")
    library.act("i-trash", "notes.md")
    library.told('Moved "notes.md" to Trash.')
    library.go("Trash")
    library.wait(lambda: "notes.md" in library.names(), "the copy in Trash")
    library.act("i-delete", "notes.md")
    library.answer(True, "notes.md")
    library.told('Deleted "notes.md".')
    # What the search finds elsewhere opens and says of itself what it does in its own folder.
    library.go("Pictures")
    library.press("find")
    library.wait(lambda: library.body("search"), "the search")
    library.did({"typed": ["search", "notes.md"]})
    library.wait(lambda: "notes.md" in library.names(), "the file of another folder")
    library.open("notes.md")
    library.wait(lambda: "First line" in library.windows[0]["texts"].get("d-text", ""), "the words of the found file")
    library.did({"left": "dialog"})
    library.act("i-properties", "notes.md")
    library.wait(lambda: library.body("dialog"), "the properties of the found file")
    assert "Private" in library.text(), "the properties of a found file do not say who has it"
    library.did({"left": "dialog"})
    library.press("find")
    library.go("Photos")
    library.open("lake.png")
    library.wait(lambda: library.body("d-picture"), "the photo, large")
    if library.body("d-turn"):
        before = json.dumps(library.body("d-picture"))
        library.press("d-turn")
        library.wait(lambda: json.dumps(library.body("d-picture")) != before, "the turned photo")
    library.press("d-properties")
    library.wait(lambda: "Sharing" in library.text(), "the properties of the photo")
    library.did({"left": "dialog"})
    library.go("Documents")


def looks(library):
    # No app for texts is installed here, so Library shows the words itself.
    library.open("notes.md")
    library.wait(lambda: "First line" in library.windows[0]["texts"].get("d-text", ""), "the words of the file")
    library.did({"left": "dialog"})
    # A film without an app is for the player of Home's own page.
    library.open("film.mp4")
    library.wait(lambda: any(notice.get("home_opens", {}).get("media_type") == "video/mp4" for notice in library.notices),
                 "Home playing the film")
    library.act("i-properties", "notes.md")
    library.wait(lambda: library.body("dialog"), "the properties")
    assert "Documents" in library.text(), "the properties do not say where the file is"
    library.did({"left": "dialog"})
    library.act("i-share", "notes.md")
    library.answer(False, "notes.md")
    library.told("Nothing was shared.")


def picture(side):
    """A PNG that Home's photo reader draws: one colour, `side` points wide and high."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = (b"\0" + b"\x30\x90\xc0" * side) * side
    head = struct.pack(">IIBBBBB", side, side, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def photos_and_one_person(library):
    library.go("Photos")
    library.upload(("lake.png", picture(240)))
    library.told('Uploaded "lake.png".')
    library.wait(lambda: "lake.png" in library.names(), "the new photo among the photos")

    def drawn():
        rows = library.windows[0]["rows"].get("files", {"rows": {}})["rows"].values()
        return next((row["picture"] for row in rows if "photo:" in json.dumps(row) and "lake.png" in json.dumps(row)), None)

    def shown(picture):
        """The bytes that Home's page gets for a picture of this screen. No browser may keep them."""
        reply = library.ask("picture", home=picture["home"])
        rules = reply.headers["cache-control"], reply.headers["x-content-type-options"]
        assert (reply.status, rules) == (200, ("no-store", "nosniff")), f"a photo came with {reply.status} and {rules}"
        return reply.body
    library.wait(drawn, "the small picture of the new photo")
    assert shown(drawn()).startswith(b"\xff\xd8"), "the small picture is no JPEG"
    library.open("lake.png")
    library.wait(lambda: "photo-large:" in json.dumps(library.body("d-picture")), "the photo, large")
    assert shown(library.body("d-picture")["source"]) == picture(240), "the large photo is not the one that came in"
    library.did({"left": "dialog"})
    library.go("Pictures")
    library.wait(lambda: "lake.png" in library.names(), "the photo in Pictures")
    library.go("Documents")
    # Home's own sheet asks with whom. The app gets no answer from it.
    library.act("i-one", "notes.md")
    library.wait(lambda: any(notice.get("home_opens", {}).get("share", "").endswith("/notes.md") for notice in library.notices),
                 "Home's sheet for one person")


def for_good(library):
    library.go("Trash")
    before = library.body("files")["total"]
    library.press("empty")
    library.answer(False, "Trash")
    library.told("Nothing was emptied.")
    assert library.body("files")["total"] == before, "a no to Home's question deleted something"
    # While the question stands there one more file goes to Trash. The yes is not for that one.
    root = root_of(library.home)
    library.press("empty")
    library.question()
    late = library.home.app("/api/provider/object/trash", {"uri": f"{root}/Documents/Letters/dropped.txt"}, token=library.token)
    assert late.status == 200 and late.json.get("status") == "ok", f"the late file did not go to Trash: {late}"
    library.answer(True, "Trash")
    library.told("Trash changed meanwhile, so Home asks once more.")
    library.shows_at_least(before + 1)
    library.answer(True, "Trash")
    library.told("Emptied Trash")
    library.shows()


def somebody_else(home):
    home.allow_guests()
    guest = library_app.person(home, "Guest")
    library = Library(guest)
    text = "\n".join(library.names("places")) + "\n".join(library.names())
    assert "notes.md" not in text, "a guest sees the owner's files"
    library.press("n-folder")
    library.write_name("Mine")
    library.told('Made "Mine".')
    # The guest's own folder is there each time, so the list is one that Home gave.
    assert "notes.md" not in library.holds("Mine"), "a guest sees the owner's files"
    # The address of the owner's folder opens the guest's own Documents, not the owner's.
    root = root_of(home)
    other = Library(guest, uri=f"{root}/Documents")
    assert "notes.md" not in other.holds("Mine"), "an address of somebody else opened their folder"


def root_of(home):
    return home.ok("/api/apps/home/summary")["browser_state"]["localhost_root"]


def on_a_phone(home):
    library = Library(home, width="compact")
    assert library.body("split")["main_shown"], "a phone starts with something else than the files"
    library.did({"left": "split"})
    library.wait(lambda: not library.body("split")["main_shown"], "the places")
    library.go("Pictures")
    assert library.body("split")["main_shown"], "the files do not come to the front"


def in_a_browser(home):
    """The same with clicks, keys and files of the device, on the page that Home draws."""
    node = v3home.browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody clicked in Library")
    key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(home.passkey.path)],
                         check=True, capture_output=True).stdout
    home.passkey.count += 1000
    owner = {"name": "Owner", "id": base64.b64encode(home.passkey.id).decode(), "key": base64.b64encode(key).decode(),
             "count": home.passkey.count}
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    seen = {name: os.environ[name] for name in ("SMOKE_SCREENSHOTS",) if name in os.environ}
    done = subprocess.run([node, str(ROOT / "scripts/sealed-library-installed-home-browser.mjs"), home.origin],
                          env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"], **seen),
                          input=json.dumps({"owner": owner}), capture_output=True, text=True, timeout=900)
    home.record(home.running, "Library in a browser")
    home.passkey.count += 1000
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    assert done.returncode == 0 and "PASS every day" in done.stdout, f"in a browser: {one_line(done.stderr, 1800)}"


def sealed_library(case):
    home = case.home().install().start()
    home.enrol()
    kept = an_earlier_home(home)
    home.stop()
    library_app.lay_out(home)
    home.sign_release()
    library_app.record(home)
    home.start()
    library_app.sign_in_again(home)
    before = set(lasting(home))
    library = Library(home)
    running = set(lasting(home)) - before
    assert len(running) == 1 and confined(running.pop()) is True, "Library does not run in one confined worker of its own"
    everything_is_there(library, kept)
    thousands(library)
    left, stopped_at = a_stop(library, f"{root_of(home)}/Pictures/Many")
    names_and_folders(library)
    files_in_and_out(library)
    a_large_folder(library)
    nothing_is_lost(library)
    every_day(library)
    looks(library)
    photos_and_one_person(library)
    the_rest_of_the_list(library)
    # Long after the stop: one more was in Home's hand by then, and no other.
    assert left() in (stopped_at, stopped_at - 1), f"Home went on after the stop, from {stopped_at} files to {left()}"
    for_good(library)
    on_a_phone(home)
    in_a_browser(home)
    somebody_else(home)
    return (f"Library runs in a confined worker of its own and Home draws its screen; the files, the {MANY} of one folder and "
            "the Trash that the page left are all there, byte for byte; folders and files are made, renamed, moved, searched, "
            "uploaded and downloaded, a folder as one ZIP, also one of 120 MiB; a stop in the middle of many files stops Home; "
            "a name that is there is never written over, a replaced file waits in Trash, and what comes to Trash behind Home's "
            "question stays; a file is found in another folder by its words and opens from there; a photo is turned; photos of all folders stand by time and open large; one file goes to one "
            "person by Home's own sheet; only a yes in Home's "
            "own question shares or deletes for good; a phone shows the same, and so does a real browser with clicks, keys and files of the device; a guest sees nothing of the owner's; no screen "
            "has a technical word")


with Case("LIBRARY-1") as case:
    with case.check("LIBRARY-1") as proven:
        proven(sealed_library(case))
