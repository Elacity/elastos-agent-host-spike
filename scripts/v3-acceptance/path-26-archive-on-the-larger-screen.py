"""Path 26: Archive on the larger screen of an app (ARCHIVE-1).

An installed Home with Archive built from capsules/archive-manager. An owner and a guest open archives from
Library, look into them, and copy files out, with the requests that Home's own page sends.
"""
import io
import json
import os
import shutil
import subprocess
import tarfile
import zipfile
from pathlib import Path

import v3home
from app_workers import lasting
from large_screen import Person, in_a_browser
from v3home import ROOT, Case, NoResult, confined, one_line

ARCHIVE = "archive-manager"
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "library", ARCHIVE)))
SOURCE = ROOT / "capsules" / ARCHIVE
ITEMS, EXTRACT, CHOOSER, PLACES = "items", "archive.extract", "chooser", "chooser.list"
MANY = 6000  # items of the large archive


# -- the files of the two people ---------------------------------------------------------------------
def trip(name):
    """A ZIP with folders, a file that is no text, and one entry that points out of the archive."""
    made = io.BytesIO()
    with zipfile.ZipFile(made, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("day one/plan.txt", f"{name} takes the train")
        archive.writestr("day one/picture.bin", bytes(range(256)))
        archive.writestr("notes.md", f"# Notes of {name}\n")
        archive.writestr("../escape.txt", "never to be written")
        for number in range(20):
            archive.writestr(f"photos/{number:02d}.txt", f"photo {number}")
    return made.getvalue()


def large():
    made = io.BytesIO()
    with zipfile.ZipFile(made, "w", zipfile.ZIP_DEFLATED) as archive:
        for number in range(MANY):
            archive.writestr(f"letters/week {number // 100:02d}/letter {number:04d}.txt", f"letter {number}")
    return made.getvalue()


def tar(kind):
    made = io.BytesIO()
    with tarfile.open(fileobj=made, mode=kind) as archive:
        entry = tarfile.TarInfo("inside/letter.txt")
        entry.size, entry.mtime = len(b"a letter from a tar file"), 1_700_000_000
        archive.addfile(entry, io.BytesIO(b"a letter from a tar file"))
    return made.getvalue()


# -- an installed Home -------------------------------------------------------------------------------
def build_app(home):
    """Archive from this source, built the way setup builds it."""
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(SOURCE)],
                           env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=900)
    if built.returncode:
        raise NoResult(f"Archive could not be built for this test: {built.stderr[-300:]}")
    folder = home.data / "capsules" / ARCHIVE
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)
    for name in (f"{ARCHIVE}.component.wasm", "capsule.json"):
        shutil.copy2(SOURCE / name, folder / name)
    shutil.copytree(SOURCE / "icons", folder / "icons")


def record_app(home):
    """What setup records of the app it installs. Home opens an installed folder only with it."""
    folder = (home.data / "capsules" / ARCHIVE).resolve()
    cid = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], check=True,
                         capture_output=True, text=True, timeout=600).stdout.split()[-1]
    place = home.data / "capsules/install-cids.json"
    known = json.loads(place.read_text()) if place.is_file() else {}
    place.write_text(json.dumps(dict(known, **{str(folder): cid})))


# -- what a person does in Archive -------------------------------------------------------------------
def key_of(page, name):
    """The row with this name, and its key."""
    found = [row for row in page.rows(ITEMS) if page.line(row).startswith(name + " |")]
    assert len(found) == 1, f"{name} is {len(found)} times in the list: {[page.line(row) for row in page.rows(ITEMS)][:40]}"
    return found[0]["key"]


def look(page, name, *words):
    return page.does({"row_opened": [ITEMS, key_of(page, name)]}, *words)


def choose(page, *names):
    page.does({"rows_chosen": [ITEMS, [key_of(page, name) for name in names]]}, "You chose")


def search(page, words, *shown):
    return page.does({"typed": ["search", words]}, *shown)


def extract(page, *words, what=None, folder=None, inside=None, rule=None, yes=True):
    """Extract, with the answers of the person in its dialog."""
    page.does({"pressed": "extract"}, "Extract from")
    for id, key in (("extract.what", what), ("extract.folder", folder), ("extract.same-name", rule)):
        if key:
            page.does({"chosen": [id, [key]]})
    if inside is not None:
        page.does({"typed": ["extract.inside", inside]})
    if not yes:
        page.does({"left": EXTRACT})
        assert page.home.until(lambda: EXTRACT not in page.look()[0]["elements"]), "the question stays after a no"
        return page
    return page.does({"confirmed": EXTRACT}, *words)


# -- what each part proves ---------------------------------------------------------------------------
def looks_into(owner):
    before = set(lasting(owner.home))
    page = owner.open(ARCHIVE, "Downloads/Trip.zip")
    page.see("24 items in this archive.", "1 item is blocked.", "Trip.zip")
    new = set(lasting(owner.home)) - before
    assert len(new) == 1 and confined(new.pop()) is True, "Archive does not run in a confined process of its own"
    lines = [page.line(row) for row in page.rows(ITEMS)]
    assert "localhost://" not in page.text(), f"the window names an address: {one_line(page.text())}"
    assert lines[0].startswith("day one | 2 files") and lines[1].startswith("picture.bin | 256 B"), f"not in order: {lines}"
    assert [line for line in lines if "escape" in line] == ["../escape.txt | 19 B | "], f"the blocked item: {lines}"
    blocked = next(row for row in page.rows(ITEMS) if "escape" in page.line(row))
    assert not blocked["enabled"] and blocked["badges"][0]["label"] == "Blocked", f"nobody sees that it is blocked: {blocked}"
    look(page, "plan.txt", "Owner takes the train")
    look(page, "picture.bin", "This file is not plain text.")
    look(page, "photos", "A folder with 20 files.")
    page.does({"left": "panes"})
    assert page.home.until(lambda: "look" not in page.look()[0]["elements"]), "the way back from a file goes nowhere"
    return page


def longest_address(owner):
    folders = "Downloads/" + ("x" * 255 + "/") * 15
    name = "a" * (4096 - len(f"{owner.root}/{folders}é.zip".encode())) + "é.zip"
    place = folders + name
    uri = f"{owner.root}/{place}"
    assert len(uri.encode()) == 4096
    owner.keep(place, trip("Boundary"))
    page = owner.open(ARCHIVE, place).see("24 items in this archive.")
    look(page, "plan.txt", "Boundary takes the train")
    page.does("window_closed")
    refused = owner.launch(ARCHIVE, uri=uri.removesuffix(".zip") + "x.zip")
    assert refused.status == 400 and "This archive cannot be opened." in refused.text, refused


def copies_out(owner, page):
    # Nothing happens without the person's yes.
    choose(page, "plan.txt")
    extract(page, yes=False, folder="documents")
    assert "copied" not in page.text() and owner.names("Documents") == ["plan.md"], "a no copied something"
    # One file, into a new folder.
    extract(page, "1 item copied to Documents/Trip.", what="chosen", folder="documents", inside="Trip")
    assert owner.read("Documents/Trip/day one/plan.txt") == b"Owner takes the train"
    assert owner.names("Documents/Trip/day one") == ["plan.txt"], "more was copied than the one chosen file"
    # A file with the same name is the person's to keep, to replace or to leave.
    owner.keep("Documents/Trip/day one/plan.txt", b"changed since")
    for rule, words, now in (("keep_both", "1 item copied", b"changed since"), ("skip", "1 item not copied", b"changed since"),
                             ("replace", "1 item copied", b"Owner takes the train")):
        choose(page, "plan.txt")
        extract(page, words, what="chosen", rule=rule)
        assert owner.read("Documents/Trip/day one/plan.txt") == now, f"the rule {rule} was not kept"
    assert len(owner.names("Documents/Trip/day one")) == 2, "the rule to keep both files was not kept"
    # What a search finds, and everything.
    search(page, "PHOTOS/1", "10 of 24 items found.")
    extract(page, "10 items copied to Pictures", what="found", folder="pictures", inside="", rule="keep_both")
    assert owner.names("Pictures/photos") == [f"{number:02d}.txt" for number in range(10, 20)]
    search(page, "", "24 items in this archive.")
    extract(page, "23 items copied to the folder of this archive.", what="everything", folder="archive-folder")
    assert owner.read("Downloads/day one/picture.bin") == bytes(range(256)), "a copied file is not the one in the archive"
    places = ("", "Downloads", "Downloads/day one", "Downloads/photos", "Documents", "Pictures")
    everywhere = [name for place in places for name in owner.names(place)]
    assert not [name for name in everywhere if "escape" in name], f"the blocked item was written: {everywhere}"


def has_thousands(owner):
    first = owner.open(ARCHIVE, "Downloads/Trip.zip").see("24 items in this archive.")
    page = owner.open(ARCHIVE, "Downloads/large.zip").see(f"{MANY:,} items in this archive.")
    assert page.run != first.run and "Trip.zip" in first.text(), "the second archive took the window of the first one"
    folded = page.rows(ITEMS)
    assert len(folded) == 61, f"a large archive does not open folded: {len(folded)} rows"
    page.does({"typed": ["search", "letter 5"]}, "1,000 of 6,000 items found.")
    found = page.rows(ITEMS)
    assert page.line(found[-1]).startswith("letters/week 59/letter 5999.txt"), f"the last one is missing: {page.line(found[-1])}"
    page.does({"typed": ["search", ""]}, f"{MANY:,} items in this archive.")
    page.does({"pressed": "extract"}, "Extract from large.zip")
    page.does({"chosen": ["extract.folder", ["pictures"]]})
    page.does({"confirmed": EXTRACT}, "Copying to Pictures")
    page.see(f"{MANY:,} items copied to Pictures.")
    assert owner.read("Pictures/letters/week 59/letter 5999.txt") == b"letter 5999", "the last file is missing"
    assert len(owner.names("Pictures/letters/week 30")) == 100
    page.does("window_closed")


def every_kind(owner):
    for name in ("box.tar", "box.tar.gz", "box.tgz"):
        page = owner.open(ARCHIVE, f"Downloads/{name}").see("1 item in this archive.", name)
        row = next(row for row in page.rows(ITEMS) if page.line(row).startswith("letter.txt"))
        assert row["cells"][2][0]["when"]["at_ms"] == 1_700_000_000_000, f"the date of a file is lost: {row}"
        page.does({"row_opened": [ITEMS, row["key"]]}, "a letter from a tar file")
        page.does("window_closed")
    for name, words in (("box.7z", "Archive opens ZIP, TAR, TAR.GZ and TGZ files."), ("broken.zip", "Try again")):
        page = owner.open(ARCHIVE, f"Downloads/{name}").see(words)
        assert page.body("extract") == (None, None), f"{name} offers its files"
        page.does("window_closed")
    # An archive that Library makes, which is where most people make them.
    made = owner.files("compress_archive", {"uri": f"{owner.root}/Downloads/photos"})["object"]["name"]
    page = owner.open(ARCHIVE, f"Downloads/{made}").see("in this archive.", made)
    page.does({"typed": ["search", "07.txt"]}, "1 of ")
    look(page, "photos/07.txt", "photo 7")
    page.does("window_closed")
    asked = owner.home.app("/api/apps/inbox/summary", token=owner.home.open_app("inbox")).text
    assert "capability-approve-request" not in asked, f"Archive asks for a file that its person opened: {one_line(asked)}"


def goes_through_library(owner):
    """Another folder, another archive and a new ZIP, with the person's yes to look into their Library, given once."""
    page = owner.open(ARCHIVE, "Downloads/Trip.zip").see("24 items in this archive.")
    page.does({"pressed": "extract"}, "Extract from")
    page.does({"pressed": "extract.other"}, "Copy to which folder?")
    assert owner.home.until(lambda: owner.answer_requests("Library") == 1), "nobody was asked whether Archive may see Library"

    def into(name):
        return page.does({"row_opened": [PLACES, page.row(PLACES, name)["key"]]}, f'"text": "{name}"')

    into("Documents")
    into("Trip")
    page.does({"confirmed": CHOOSER}, "Documents/Trip")
    page.does({"confirmed": EXTRACT}, "copied to Documents/Trip")
    assert owner.read("Documents/Trip/notes.md") == b"# Notes of Owner\n"

    page.does({"pressed": "new"}, "Choose what goes into the new ZIP file")
    into("Documents")
    page.does({"rows_chosen": [PLACES, [page.row(PLACES, "plan.md")["key"]]]}, "1 item chosen")
    page.does({"confirmed": CHOOSER}, "Making the ZIP file")
    assert owner.home.until(lambda: owner.answer_requests("Library") == 1), "nobody was asked whether Archive may change Library"
    page.see("is in your Library.")
    made = [name for name in owner.names("Documents") if name.endswith(".zip")]
    assert made == ["plan.md.zip"], f"the new ZIP file: {made}"


def somebody_else(owner, guest):
    """A guest sees what is in their own archive, and nothing of the owner's."""
    others = guest.launch(ARCHIVE, uri=f"{owner.root}/Downloads/Trip.zip")
    assert others.status == 400 and "not in your Library" in others.text, f"a guest opens the owner's archive: {others}"
    page = guest.open(ARCHIVE, "Downloads/Trip.zip").see("24 items in this archive.")
    look(page, "plan.txt", "Guest takes the train")
    assert "Owner" not in page.text(), "a guest sees the owner's file"
    extract(page, "23 items copied", what="everything")
    assert guest.read("Downloads/day one/plan.txt") == b"Guest takes the train"
    assert owner.read("Downloads/day one/plan.txt") == b"Owner takes the train", "the guest wrote into the owner's folder"


def the_right_ends(owner):
    """What the owner opened stays theirs only while they are signed in."""
    page = owner.open(ARCHIVE, "Downloads/Trip.zip").see("Trip.zip")
    owner.home.ok("/api/auth/sessions/sign-out", {})
    left = page.ask("view", after=0, now="true")
    assert left.status in (401, 403, 410), f"a signed-out window still gets the app's screen: {left.status}"
    owner.sign_in_again()
    fresh = owner.open(ARCHIVE).see("No archive is open")
    assert "Trip" not in fresh.text(), "Archive still shows an archive after its person signed out"
    owner.open(ARCHIVE, "Downloads/Trip.zip").see("24 items in this archive.")


with Case("ARCHIVE-1") as case:
    with case.check("ARCHIVE-1") as proven:
        home = case.home().install(build_app)
        record_app(home)
        home.start()
        owner = Person(home, "Owner")
        owner.home.allow_guests()
        guest = Person(home, "Guest")
        for person in (owner, guest):
            person.keep("Downloads/Trip.zip", trip(person.name))
        owner.keep("Documents/plan.md", b"# The plan\n")
        owner.keep("Downloads/large.zip", large())
        for name, kind in (("box.tar", "w"), ("box.tar.gz", "w:gz"), ("box.tgz", "w:gz")):
            owner.keep(f"Downloads/{name}", tar(kind))
        owner.keep("Downloads/box.7z", b"7z\xbc\xaf\x27\x1c")
        owner.keep("Downloads/broken.zip", trip("Owner")[:300])
        page = looks_into(owner)
        copies_out(owner, page)
        longest_address(owner)
        has_thousands(owner)
        every_kind(owner)
        goes_through_library(owner)
        somebody_else(owner, guest)
        the_right_ends(owner)
        in_a_browser(home, owner, "archive-large-screen-browser.mjs", passes=2)
        proven(f"every kind of archive that 2.0.2 opened, and one with {MANY:,} files, opened from Library in windows of their own; "
               "a person looked at files, searched, chose, and copied one file, the found ones and all of them out, by each rule "
               "for same names, into any folder and a new one; an entry that points out of the archive was never written; a new "
               "ZIP file was made; a guest reached only their own files; the right ended at sign-out; and the window was used in "
               "Home's page, with the keyboard, at desktop and phone size")
