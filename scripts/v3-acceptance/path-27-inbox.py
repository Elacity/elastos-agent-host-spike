"""Path 27: the Inbox as an app that runs apart (APP-2, its part for Inbox).

What waits for a person's answer was a page of Home, and becomes an app that runs apart and asks Home for what it shows.
Everything here is done as a person does it: on the app's screen and in Home's own question.
"""
import copy
import http.cookiejar
import json
import re
import shutil

import inbox_app
import v3home
from app_workers import lasting
from inbox_app import Inbox
from v3home import Case, NoResult, confined, one_line

v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "browser", "wallet")))  # they ask, and Inbox opens them
TECHNICAL = r"\b(network|[Cc]arrier|DID)\b"
STORE = "Local/Shared/System/Notifications/notifications.json"
MANY = 3_000


def entry(name, at, **more):
    return dict({"id": name, "source_app": "wallet", "kind": "wallet_note", "title": f"News {name}", "body": "It happened.",
                 "created_at": at, "severity": "info"}, **more)


def earlier_versions(home):
    """What a Home of 2.0.2 and one of 3.0 left in this Home: thousands of entries, read and new, one put away."""
    kept = [entry(f"note-{number}", 1_700_000_000 + number, read=number % 2 == 0) for number in range(MANY)]
    kept.append(entry("put-away", 1_700_009_000, title="Put away in 2.0.2", dismissed=True))
    kept.append(entry("of-3.0", 1_700_009_001, title="Written by 3.0", message_seq=None, dismissed_at=None, read=False,
                      acted=False, expires_at=None, action_ref=None))
    place = home.data / STORE
    place.parent.mkdir(parents=True, exist_ok=True)
    place.write_text(json.dumps({"schema": "elastos.notifications/v1", "entries": kept}))


def stored(home, name):
    return next(row for row in json.loads((home.data / STORE).read_text())["entries"] if row["id"] == name)


def plain(inbox):
    text = inbox.see()
    found = re.search(TECHNICAL, text)
    assert not found, f"Inbox shows the word {found[0]}"
    return text


def an_empty_home(home):
    before = set(lasting(home))
    inbox = Inbox(home)
    inbox.see("No requests")
    running = set(lasting(home)) - before
    assert len(running) == 1 and confined(running.pop()) is True, "Inbox does not run in one confined worker of its own"
    plain(inbox)
    return inbox


def ask_for_browser(home):
    page = home.open_app("browser")
    asked = home.app("/api/apps/browser/internet", {"action": "request"}, token=page)
    assert asked.status == 200 and asked.json["status"] == "requested", f"Browser cannot ask: {asked}"
    return page


def browser_status(home, page):
    return home.app("/api/apps/browser/internet", token=page).json["status"]


def browser(home, inbox):
    """The person refuses Browser, allows it after all with the passkey, and takes that back."""
    title = "Allow Browser to open websites?"
    # The same Inbox stands on another page too, and nobody looks at that one any more.
    other = Inbox(home, width="compact")
    assert other.run == inbox.run and "ok" in other.say("window_hidden")
    page = ask_for_browser(home)
    inbox.see("Needs review (1)")
    inbox.open(title, "Don't allow", "Allow")
    inbox.press("Don't allow")
    inbox.see("Not allowed.")
    assert not inbox.questions, "a no was asked for twice"
    assert browser_status(home, page) == "refused", "Home did not take the no"

    # A yes to the refused request: Home asks anew, itself, and shows what the passkey approves.
    inbox.open("Browser access", "Allow")
    inbox.press("Allow")
    question = inbox.question()
    assert question["title"] == title and question["passkey"]["operation"] == "browser.internet.grant", \
        f"Home asks something else: {one_line(question)}"
    assert question["passkey"]["request"]["text"] in json.dumps(question), "the passkey approves words that are not shown"
    assert browser_status(home, page) == "requested", "Browser was allowed before the person said yes to Home"
    inbox.answer(question, False)
    inbox.see("Nothing was changed.")
    assert browser_status(home, page) == "requested", "a no to Home's question allowed Browser"
    # A yes without what the passkey gives changes nothing.
    inbox.press("Allow")
    question = inbox.question()
    reply = inbox.ask("answer", {"question": {"number": question["number"], "consent": {}}})
    assert reply.status == 200, f"the answer to Home's question answered {reply}"
    inbox.questions = []
    inbox.see("Your passkey is needed for this answer.")
    assert browser_status(home, page) == "requested", "Browser was allowed without the passkey"
    # Somebody else answers it while Home's question stands: the question goes, and nobody is told that a yes counted.
    inbox.press("Allow")
    question = inbox.question()
    deny = {"action_id": f"browser-internet-deny:{question['passkey']['request']['request_id']}"}
    refused = home.app("/api/apps/inbox/actions", deny, token=inbox.token)
    assert refused.status == 200, f"the other answer was not taken: {refused}"
    inbox.see("This request changed after it was shown.")
    assert not inbox.questions, "Home still asks about a request that was answered"
    # On a phone what waits stands in front, with its answers in its place.
    ask_for_browser(home)
    inbox.close()
    phone = Inbox(home, width="compact")
    phone.see("One thing needs your answer", title, "Allow")
    assert phone.shows_request(False) and "requests" not in phone.elements, "a phone does not show what waits with its answers"
    phone.press("Don't allow")
    phone.see("Not allowed.")
    assert browser_status(home, page) == "refused", "Home did not take the no of a phone"
    phone.close()
    # The app that asks opens Inbox at its question. With the answer that window goes.
    ask_for_browser(home)
    inbox = Inbox(home, notification_id="browser-internet:permission")
    inbox.see(title)
    assert not inbox.leaves, "the window goes before the person has answered"
    inbox.yes(title, "Allow", "Browser can open websites.", "Open Browser")
    assert browser_status(home, page) == "granted", "Browser is not allowed after the yes"
    assert home.until(lambda: inbox.look() or inbox.leaves, 60), "the window stays after its one question"
    inbox.close()
    inbox = Inbox(home)

    question, _ = inbox.yes("Browser access", "Turn off web access", "Turned off.")
    assert question["danger"] and question["passkey"]["operation"] == "browser.internet.revoke"
    assert browser_status(home, page) == "revoked", "Browser may still open websites"
    return inbox


def an_app_asks(home, inbox):
    """An app asks for two folders. The person refuses the first one. They leave the second question for longer than the app
    waits, and allow it then."""
    project = inbox_app.an_app_that_asks(home)
    accepted, cid = home.install_app(project / "dist/bundle", "asks-files")
    assert accepted, f"the app that asks is refused: {cid}"
    opened = home.launch(cid)
    assert opened.status == 200, f"the app does not start: {opened}"
    app, title = opened.json["id"], "Read access request"
    inbox.open(title, "asks-files", "Documents", "Don't allow", "Allow")
    inbox.press("Don't allow")
    home.frame(app, "Documents refused.")
    inbox.see("Needs review (1)")
    home.frame(app, "Pictures waits.", seconds=90)
    inbox.see("Needs review (1)")
    inbox.open(title, "asks-files", "Pictures")
    inbox.press("Allow")
    question = inbox.question()
    assert question["title"] == title and all(part in json.dumps(question) for part in ("asks-files", "Pictures")), \
        f"Home's question does not say who asks for what: {one_line(question)}"
    inbox.answer(question, True)
    home.frame(app, "Pictures allowed.")
    return project


def an_answer_lasts(case, project):
    """The owner of another Home adds the app and chose that answers to apps last. They allow one folder for good and
    the other for one use."""
    case.stop_earlier()
    home = case.home("lasting").install(inbox_app.lay_out)
    inbox_app.record(home)
    home.start()
    home.enrol()
    shutil.rmtree(project / "dist")
    home.build_app(project)  # its maker is a person of this Home now
    bundle = project / "dist/bundle"
    accepted, cid = home.install_app(bundle, "asks-files")
    assert accepted, f"the app that asks is refused: {cid}"
    home.add_app(bundle, cid)
    inbox_app.answers_last(home)
    inbox, title = Inbox(home), "Read access request"
    opened = home.launch(cid)
    assert opened.status == 200, f"the app does not start: {opened}"
    for folder, answer in (("Documents", "Always, for this folder"), ("Pictures", "Only this time")):
        inbox.open(title, "asks-files", folder, "Always, for this folder", "Only this time", "No")
        inbox.press(answer)
        question = inbox.question()
        assert question["yes"] == answer, f"Home asks something else: {one_line(question)}"
        inbox.answer(question, True)
        home.frame(opened.json["id"], f"{folder} allowed.")


def thousands(home):
    """All that was there before the change is there, and the news of it is read once it was shown."""
    inbox = Inbox(home)
    inbox.see("Written by 3.0")
    assert inbox.list()["total"] == MANY + 1, f"{inbox.list()['total']} entries of {MANY + 1} are left"
    inbox.open("News note-7", "It happened.", "Dismiss")
    assert not inbox.rows_with("Put away in 2.0.2"), "what was put away is back"
    if not home.until(lambda: stored(home, "note-7")["read"] and stored(home, "note-2999")["read"], 120):
        raise NoResult("the news that was shown is still new")
    assert stored(home, "put-away")["dismissed"] is True, "Home forgot what was put away"
    inbox.open("News note-7")
    inbox.press("Dismiss")
    inbox.see("Dismissed.")
    assert stored(home, "note-7")["dismissed"] is True, "Dismiss did not put the entry away"
    # An Inbox that is open goes on on a phone, with the request that the person has open.
    inbox.open("News note-9", "It happened.")
    phone = Inbox(home, width="compact")
    assert phone.run == inbox.run, "Home started a second Inbox for the same person"
    phone.see("News note-9", "It happened.")
    assert phone.shows_request(True), "a phone lost the request that the person reads"
    # One that starts there shows the list first. The list and the request take turns.
    phone.close()
    phone = Inbox(home, width="compact")
    assert phone.run != inbox.run, "Home shows an Inbox that has ended"
    phone.see(f"All ({MANY})")
    assert phone.shows_request(False), "a phone shows a request before the list"
    phone.open("News note-9", "It happened.")
    assert phone.shows_request(True), "a phone does not show the request"
    phone.say({"left": "panes"})
    assert phone.shows_request(False), "a phone does not go back to the list"


def at_one_request(home):
    """Home opens Inbox at the request that a notification is about."""
    inbox = Inbox(home, notification_id="note-11")
    inbox.see("News note-11", "It happened.")
    gone = Inbox(home, notification_id="wallet-approval-request:gone")
    gone.see("This request is unavailable. Go back to the app and start a new request.")


def another_person(home):
    """A guest of this Home has an Inbox of their own, without the owner's requests."""
    ask_for_browser(home)
    home.allow_guests()
    guest = copy.copy(home)
    guest.jar, guest.token = http.cookiejar.CookieJar(), ""
    guest.enrol("Guest", passphrase=False)
    theirs = Inbox(guest)
    theirs.see("Requests" if "Requests" in theirs.text() else "All (")
    assert "Browser" not in theirs.text(), "a guest reads a request that is the owner's"
    # The guest's page cannot read the owner's screen.
    owners = Inbox(home)
    owners.open("Allow Browser to open websites?")
    other = theirs.home.app(f"/api/apps/inbox/screen/view?run={owners.run}&now=true", token=theirs.token)
    assert other.status != 200 or "Allow Browser" not in other.text, "a guest reads the owner's screen"
    return owners


def inbox_path(case):
    home = case.home().install(inbox_app.lay_out)
    inbox_app.record(home)
    earlier_versions(home)
    home.start()
    home.enrol()
    thousands(home)
    at_one_request(home)
    home.stop()
    (home.data / STORE).unlink()
    home.start()
    inbox = an_empty_home(home)
    inbox = browser(home, inbox)
    project = an_app_asks(home, inbox)
    owners = another_person(home)

    # Nobody else reads on after the person signed out.
    signed_out = home.post("/api/auth/sessions/sign-out", {})
    assert signed_out.status == 200, f"signing out answered {signed_out}"
    late = owners.ask("view", now="true")
    assert late.status != 200, f"Inbox shows its screen after the person signed out: {late}"
    an_answer_lasts(case, project)
    return (f"Inbox runs in a confined worker of its own and Home draws its screen; the {MANY} entries that earlier versions "
            "wrote are all there, on a desk and on a phone, read ones as read and put away ones not; an empty Home says so; "
            "a no goes straight to Home, and a yes counts only in Home's own question, which shows the request and has the "
            "passkey step over exactly it: a no there, or a yes without the passkey, changes nothing; Browser is refused, "
            "allowed and turned off again, and an app that asks for files is refused and then allowed; Home opens Inbox at "
            "one request; a question of Home goes when somebody else answers its request; a phone shows what waits with its "
            "answers; a folder is allowed for good and another for one use; a guest sees nothing of the owner's; no screen has a "
            "technical word, and nothing is shown after sign-out")


with Case("APP-2/INBOX") as case:
    with case.check("APP-2/INBOX") as proven:
        proven(inbox_path(case))
