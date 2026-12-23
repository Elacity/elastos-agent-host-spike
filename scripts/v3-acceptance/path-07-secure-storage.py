"""Path 7: the secure storage area for people who are only visiting (SEC-ENC)."""
import base64
import http.cookiejar
import json
import os
import re
import shutil
import signal
import subprocess
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

from v3home import ROOT, Case, NoResult, edit_manifest

APP, TITLE = "visitor-notes", "Visitor notes"
NAME, SECRET = "tax-return-2026.txt", "the visitor's own words. "
COPIES = 400  # about 10 KB

# The app writes one file, reads it back and compares. Then it takes an address its user types, and tries to read and
# to write there. The file's name and text are in the source backwards, so wherever they turn up on the disk, the running app put them there.
CODE = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Button, Span};
struct Capsule;
const READ: &str = "{\\"max_bytes\\":65536}";
async fn show(text: String) -> Result<(), BusError> {
    let ask = Button { action: "try".to_string(), label: vec![Span::Plain("Try".to_string())], grant: None };
    elastos::bus::ui::present(vec![Block::Paragraph(vec![Span::Plain(text)]), Block::Composer(ask)]).await
}
async fn call(place: &str, operation: &str, params: &str) -> Result<Vec<u8>, BusError> {
    let resource = format!("localhost://{place}");
    let grant = elastos::bus::capabilities::request(
        resource.clone(), vec![operation.to_string()], "keep your notes".to_string()).await?;
    let request = InvokeRequest {
        resource, operation: operation.to_string(), grant: Some(grant.id), params: params.as_bytes().to_vec() };
    let (status, body, trailer) = elastos::bus::providers::invoke(request, None).await?;
    let body = body.collect().await;
    trailer.await?;
    if status.status != "ok" {
        let why: String = String::from_utf8_lossy(&body).chars().take(160).collect();
        return Err(BusError::Internal(format!("{} {why}", status.status)));
    }
    Ok(body)
}
fn verdict(answer: Result<Vec<u8>, BusError>) -> String {
    match answer {
        Ok(_) => "allowed".to_string(),
        Err(BusError::Denied(_)) => "refused".to_string(),
        // Home's own words when an app names somebody else's folder.
        Err(BusError::Internal(why)) if why.contains("must use Users/self") => "refused".to_string(),
        Err(BusError::Internal(why)) if why == "UsersAI is not this principal's root area" => "refused".to_string(),
        Err(BusError::Invalid(why)) if why == "ElastOS is not offered" => "refused".to_string(),
        Err(error) => format!("{error:?}").chars().take(160).collect(),
    }
}
impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        show("asking".to_string()).await?;
        let own = format!("Local/{}", "NAME".chars().rev().collect::<String>());
        let line: String = "SECRET".chars().rev().collect();
        let text = line.repeat(COPIES);
        let content = format!("{{\\"content\\":{:?},\\"append\\":false}}", text.as_bytes());
        let kept = match call(&own, "write", &content).await {
            Err(error) => format!("save refused: {error:?}"),
            Ok(_) => match call(&own, "read", READ).await {
                Err(error) => format!("read refused: {error:?}"),
                Ok(body) if body == text.as_bytes() => "saved and read back".to_string(),
                Ok(body) => format!("read back something else: {} bytes", body.len()),
            },
        };
        show(format!("{kept}.")).await?;
        while let Some(event) = events.next().await {
            match event {
                Event::StopRequested => break,
                Event::TextSubmitted((_, place)) => {
                    let read = verdict(call(&place, "read", READ).await);
                    let write = verdict(call(&place, "write", "{\\"content\\":[120],\\"append\\":false}").await);
                    show(format!("{place}: read {read}, write {write}.")).await?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def ship_app(home):
    """Build the app with the installed program and put it in the release this Home's publisher signs."""
    home.run("capsule", "init", APP)
    project = home.folder / APP
    (project / "src/lib.rs").write_text(CODE.replace("NAME", NAME[::-1]).replace("SECRET", SECRET[::-1])
                                        .replace("COPIES", str(COPIES)))
    edit_manifest(project, window_policy="single", asks=[
        {"resource": "localhost://Local/*", "actions": ["read", "write"]},
        {"resource": "localhost://Users/*", "actions": ["read", "write"]},
        {"resource": "localhost://UsersAI/*", "actions": ["read", "write"]},
        {"resource": "localhost://ElastOS/*", "actions": ["read", "write"]}])
    home.build_app(project)
    shutil.copytree(project / "dist/bundle", home.data / "capsules" / APP)
    path = home.data / "components.json"
    manifest = json.loads(path.read_text())
    place = f"capsules/{APP}"
    manifest["external"][APP] = {"install_path": place, "platforms": {"*": {
        "cid": "", "checksum": "", "size": 0, "release_path": f"{APP}.tar.gz", "extract_path": APP,
        "install_path": place}}}
    for name in ("library", "chat-room"):  # Home's own apps that a guest saves with
        shutil.copytree(ROOT / "capsules" / name, home.data / "capsules" / name,
                        ignore=shutil.ignore_patterns("*.test.mjs", "node_modules", "target"))
        manifest["external"][name] = json.loads((ROOT / "components.json").read_text())["external"][name]
    path.write_text(json.dumps(manifest, sort_keys=True) + "\n")


def record_install(home):
    """Write the record `elastos setup` writes when it has downloaded an app: this folder has this content.
    The files of this Home were copied into place, so nothing downloaded them and nobody wrote it."""
    folder = (home.data / "capsules" / APP).resolve()
    named = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)],
                           capture_output=True, text=True, timeout=600, check=True).stdout.split()[-1]
    ledger = home.data / "capsules/install-cids.json"
    ledger.write_text(json.dumps({str(folder): named}))
    ledger.chmod(0o600)
    return home


def on_disk(home, words):
    """Every file under the Home whose bytes or name hold these words. A file this test cannot read stops it."""
    found, words = [], words.encode()
    for folder, folders, files in os.walk(home.data, onerror=fail):
        for name in folders + files:
            path = os.path.join(folder, name)
            try:
                inside = b"" if name in folders or not os.path.isfile(path) or os.path.islink(path) \
                    else open(path, "rb").read()
            except FileNotFoundError:
                continue  # it went away while we looked
            if words in name.encode() or words in inside:
                found.append(os.path.relpath(path, home.data))
    return found


def fail(error):
    if not isinstance(error, FileNotFoundError):
        raise NoResult(f"part of the disk could not be searched: {error}")


def areas(home):
    """Everything in the secure storage of this Home, its managed Runtimes included: folders and locks too."""
    return [path for area in home.data.rglob("enclaves") for path in area.rglob("*")]


def kept_files(home):
    """The visitor's files in there."""
    return [path for path in areas(home) if path.is_file() and path.name != ".enclave-live.lock"]


def saves_in_home_apps(home):
    """Save in Home, Library and Chat as their pages do, and read each thing back."""
    save(home, "a guest's note")
    library = home.open_app("library")

    def call(operation, body):
        reply = home.app(f"/api/provider/object/{operation}", body, token=library)
        assert reply.status == 200 and reply.json.get("status") != "error", f"Library's {operation} answered {reply}"
        return reply.json.get("data", reply.json)

    def reads_back(uri, content):
        assert base64.b64decode(call("read", {"uri": uri})["data"]) == content, f"Library lost {uri}"

    own = home.ok("/api/apps/home/state")["localhost_root"]
    written, uploaded = (f"{own}/guest-{word}.txt" for word in ("written", "uploaded"))
    call("write", {"uri": written, "data": base64.b64encode(b"written by a guest").decode(), "mime": "text/plain"})
    reads_back(written, b"written by a guest")

    def put(address, content, **headers):
        request = urllib.request.Request(home.origin + address, method="PUT", data=content, headers={
            "Origin": "null", "Sec-Fetch-Site": "cross-site", "x-elastos-home-token": library, **headers})
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=60) as reply:
            assert json.load(reply).get("status") != "error", f"Library did not take the upload at {address}"

    put(f"/api/provider/object/upload?uri={urllib.parse.quote(uploaded, safe='')}", b"uploaded by a guest",
        **{"content-type": "text/plain"})
    reads_back(uploaded, b"uploaded by a guest")
    # Library sends a file over 512 KiB in parts.
    parts, large = (b"a" * 524288, b"the last part"), f"{own}/guest-large.txt"
    upload = call("upload/start", {"uri": large, "mime": "text/plain", "size_bytes": sum(map(len, parts))})
    sent = 0
    for part in parts:
        put(f"/api/provider/object/upload/{upload['upload_id']}/chunk", part,
            **{"content-type": "application/octet-stream", "x-elastos-upload-offset": str(sent)})
        sent += len(part)
    call(f"upload/{upload['upload_id']}/finish", {})
    reads_back(large, b"".join(parts))
    chat, words = home.open_app("chat-room"), "a guest says hello"
    for step, body in (("session/start", {}), ("objects/send", {
            "request_id": f"chat-message:{os.urandom(16).hex()}", "body": words}), ("poll", {"since": 0})):
        reply = home.app(f"/api/apps/chat-room/{step}", body, token=chat)
        assert reply.status == 200, f"Chat's {step} answered {reply}"
    assert words in [row.get("body") for row in reply.json["objects"]], f"Chat lost the message: {reply}"


def home_apps_refuse(home, owners_root):
    """A visitor opens Library and Chat, and saves there as their pages do. Every way is refused in Home's own words, and
    nothing of it is on the disk. The same calls save on an ordinary Home: saves_in_home_apps() does that."""
    library, own = home.open_app("library"), home.ok("/api/apps/home/state")["localhost_root"]
    left = "left by a visitor"
    data = base64.b64encode(left.encode()).decode()
    asked = []
    for root in (own, owners_root):
        place = f"{root}/{NAME}"
        asked += [("Library's write", library, "/api/provider/object/write", {"uri": place, "data": data, "mime": "text/plain"}),
                  ("Library's new folder", library, "/api/provider/object/mkdir", {"uri": place}),
                  ("Library's large upload", library, "/api/provider/object/upload/start",
                   {"uri": place, "mime": "text/plain", "size_bytes": len(left)})]
    for what, token, path, body in asked:
        reply = home.app(path, body, token=token)
        assert reply.status == 403 and reply.json["message"] == "Guests cannot save on this Home.", \
            f"{what} by a visitor at {body['uri']} answered {reply}"
    for root in (own, owners_root):
        request = urllib.request.Request(
            home.origin + f"/api/provider/object/upload?uri={urllib.parse.quote(f'{root}/{NAME}', safe='')}", method="PUT",
            data=left.encode(), headers={"Origin": "null", "Sec-Fetch-Site": "cross-site", "content-type": "text/plain",
                                         "x-elastos-home-token": library})
        try:
            with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=60) as reply:
                status, words = reply.status, reply.read().decode(errors="replace")
        except urllib.error.HTTPError as error:
            status, words = error.code, error.read().decode(errors="replace")
        assert status == 403 and "Guests cannot save on this Home." in words, f"Library's upload answered {status} {words}"
    chat = home.open_app("chat-room")
    for step, body in (("session/start", {}), ("objects/send", {
            "request_id": f"chat-message:{os.urandom(16).hex()}", "body": left})):
        reply = home.app(f"/api/apps/chat-room/{step}", body, token=chat)
        assert reply.status == 403 and reply.json["message"] == "Guests cannot save on this Home.", \
            f"Chat's {step} by a visitor answered {reply}"
    for words in (left, data, NAME):
        assert not on_disk(home, words), f"a refused save is on the disk: {on_disk(home, words)}"


def save(home, word):
    """Save something in Home itself, as its page does, and read it back."""
    home.ok("/api/apps/home/state", {"layout": {"note": word}})
    layout = home.ok("/api/apps/home/state").get("layout") or {}
    assert layout.get("note") == word, f"Home did not keep what this person saved: {layout}"


class People:
    """The owner and a visitor use the same Home from two browsers."""

    def __init__(self, home, visitors):
        self.home, self.visitors = home, visitors
        home.enrol()
        # The owner's own protected file. No visit may change it.
        save(home, "the owner's note")
        self.owners_root = home.ok("/api/apps/home/state")["localhost_root"]
        found = list((home.data / "Users").rglob("browser-state.json"))
        assert len(found) == 1, f"the owner's saved file is not where Home keeps it: {found}"
        self.kept, self.bytes = found[0], found[0].read_bytes()
        home.allow_guests()
        self.owner = (home.jar, home.token, home.open_app("inbox"))

    def owner_untouched(self, when):
        assert self.kept.is_file() and self.kept.read_bytes() == self.bytes, f"the owner's own file changed {when}"

    def visit(self, name):
        """A new visitor signs up with a passkey and opens the app twice. The second start replaces the first."""
        self.home.jar, self.home.token = http.cookiejar.CookieJar(), ""
        self.home.enrol(name)
        self.open_the_app()
        first = kept_files(self.home)
        self.open_the_app()
        if self.visitors:  # a protected file belongs to one start of an app, so the second start has another one
            assert first, "the visitor's app saved a file, but not in secure storage"
            assert self.home.until(lambda: not any(path.exists() for path in first), 60), \
                "opening the app again left the earlier start's file"
            assert kept_files(self.home), "the app that was opened again saved nothing of its own"

    def open_the_app(self):
        """Open the app and wait until it has saved and read its file."""
        home = self.home
        opened = home.ok("/api/apps/home/launch", {"target": APP, "query": {"home_origin": home.origin}})
        assert opened.get("capsule_id"), f"a visitor cannot open the app: {opened.get('launch_detail')}"
        self.app = opened["capsule_id"]
        shown = self.screen(".")
        assert shown == "saved and read back.", f"the visitor's app could not use its storage: {shown}"

    def type_address(self, place):
        """The visitor types an address into the app. What the app could do there."""
        frame = self.home.ok(f"/api/apps/home/frame?app={self.app}")
        self.home.ok("/api/apps/home/frame/submit", {
            "app": self.app, "revision": frame["revision"], "action": "try", "text": place})
        return self.screen(f"{place}: ")

    def screen(self, words):
        """The app's screen once these words are on it and it is done. The owner approves what the app asks for."""
        home, shown = self.home, [""]

        def done():
            visitor, home.jar = home.jar, self.owner[0]
            listed = home.app("/api/apps/inbox/summary", token=self.owner[2]).text
            for action in re.findall(r'"(capability-approve-request:[^"]+)"', listed)[:1]:
                home.app("/api/apps/inbox/actions", {"action_id": action}, token=self.owner[2])
            home.jar = visitor
            nodes = home.ok(f"/api/apps/home/frame?app={self.app}").get("nodes") or ()
            texts = ["".join(span["text"] for span in node.get("spans", ())) for node in nodes]
            shown[0] = next((text for text in texts if text), "")  # the app's sentence, not its button
            return words in shown[0] and shown[0].endswith(".")

        if not home.until(done):
            raise NoResult(f"the visitor's app never finished: {shown[0]}")
        return shown[0]


with Case("SEC-ENC") as case:
    with case.check("SEC-ENC") as proven:
        home = record_install(case.home().install(ship_app))
        home.run("setup", "--host-trust", "wci-operated", "--max-storage-bytes", "67108864", "--list")
        home.start()
        assert not on_disk(home, SECRET) and not on_disk(home, NAME), "the test's own words are not a proof"
        people = People(home, visitors=True)

        def nothing_readable(when):
            found = on_disk(home, SECRET)
            assert not found, f"the visitor's text is readable on disk {when}: {found}"
            found = on_disk(home, NAME)
            assert not found, f"the visitor's file name is on disk {when}: {found}"
            people.owner_untouched(when)

        def nothing_left(when):
            nothing_readable(when)
            assert not areas(home), f"part of the visitor's storage is still there {when}: {areas(home)}"

        people.visit("Visitor")
        assert home.until(lambda: len(kept_files(home)) == 1, 60), "opening the app again left the earlier storage"
        # The owner's file, a person's folder, an agent's folder, and Home's own: its sign-in record and a new file.
        for place in (str(people.kept.relative_to(home.data)), f"Users/self/{NAME}", f"UsersAI/self/{NAME}",
                      "ElastOS/System/Auth/auth-state.json", f"ElastOS/{NAME}"):
            tried = people.type_address(place)
            assert tried == f"{place}: read refused, write refused.", f"a visitor's app got outside: {tried}"
        files = kept_files(home)
        assert files, "the visitor's app saved a file, but not in secure storage"
        assert all(path.read_bytes().startswith(b"ELENCF01") for path in files), "a stored file is not encrypted"
        nothing_readable("during the visit")
        # The apps that ship with Home keep nothing for a visitor, and say so.
        for path, body in (("/api/apps/home/state", {"layout": {"note": "mine"}}),
                           ("/api/provider/object/upload/start", {})):
            refused = home.post(path, body)
            assert refused.status == 403 and refused.json["message"] == "Guests cannot save on this Home.", \
                f"a visitor's save at {path} answered {refused}"
        home_apps_refuse(home, people.owners_root)
        home.ok("/api/auth/sessions/sign-out", {})
        home.until(lambda: not areas(home), 60)
        nothing_left("after sign-out")

        # The next visitor's Home is killed in the middle of the visit, every process at once.
        people.visit("Second visitor")
        assert home.until(lambda: len(kept_files(home)) == 1, 60), "opening the app again left the earlier storage"
        during = {path: path.read_bytes() for path in kept_files(home)}
        assert during, "the second visitor's app saved nothing"
        # Started as a person starts it, Home runs below its update controller: both are killed.
        host = home.host

        def gone(pid):
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return True
            return False

        # The controller goes first, so that it cannot start Home again.
        for pid in dict.fromkeys([home.process.pid, host] + [pid for pid, _ in home.children()]):
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        home.process.wait(30)
        if not home.until(lambda: not home.children() and gone(host), 30):
            raise NoResult("part of Home survived being killed, so this is not a crash")
        # The same encrypted files are still there, so only the next start can be what removes them.
        after = {path: path.read_bytes() for path in kept_files(home)}
        if after != during:
            raise NoResult("Home tidied up while it was being killed, so this is not a crash")
        nothing_readable("after a crash")
        home.start()  # nobody signs in and no app is opened
        nothing_left("after Home started again")
        home.stop()

        # On an ordinary Home nobody loses anything: a guest's app and Home keep what the guest saves.
        plain = record_install(case.home("ordinary").install(ship_app)).start()
        People(plain, visitors=False).visit("Guest")
        saves_in_home_apps(plain)
        plain.ok("/api/auth/sessions/sign-out", {})
        assert list(plain.data.rglob(NAME)), "an ordinary Home lost what a guest's app saved"
        assert not areas(plain), "an ordinary Home made a secure storage area"
        proven("a visitor's app saves and reads its own file and cannot save elsewhere; on disk it is only ever encrypted, and it is gone after "
               "sign-out and after a crash and restart; Home's own apps refuse a visitor's saves, the owner's file "
               "stays as it was, and guests of an ordinary Home save as before")
