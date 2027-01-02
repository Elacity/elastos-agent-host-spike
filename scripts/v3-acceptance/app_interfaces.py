"""BUS-1 on an installed Home: An app names each interface that it uses, with its version. Eight interfaces have a version
of their own: core, screen, parts, messages, files, connections, commands and the pass of a paid app.

The app gets exactly the interfaces that it names. path-09 tries the ones for messages and connections, and path-22 the one
for the pass of a paid app. `prove` is one row of the v3 table: path-02 calls it. Everything is made with the installed program, except the build of the app of 2.0.2: the build
script of the source tree makes that one.

`elastos capsule init` writes an app whose manifest names its interface packages. A test with a source of its own begins
it with CORE_AND_SCREEN, the two that such a project names.
"""
import hashlib
import json
import re
import shutil
import subprocess
from types import SimpleNamespace

from large_screen import Page
from v3home import ROOT, NoResult, edit_manifest, sha

PACKAGES = {"elastos:core@0.1": "core-0.1", "elastos:ui@0.2": "ui-0.2", "elastos:modules@0.1": "modules-0.1",
            "elastos:messaging@0.1": "messaging-0.1", "elastos:webspace@0.1": "webspace-0.1",
            "elastos:carrier@0.1": "carrier-0.1", "elastos:access@0.1": "access-0.1"}
CORE_AND_SCREEN = '''wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2"],
    inline: "package test:app; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "test:app/app",
    generate_all,
});
'''
# The one interface of ElastOS 2.0.2, as every app made with it names it: the digest of the whole file.
OF_2_0_2 = "7a026e0a641c8c04214576dc85a677e0b52c9f02866d231119f9a3ba609d49e2"


# What a paid app checks its pass with. A project from before it has neither.
PASS = ("lib/elastos-common", "lib/elastos-pass")


def write_version(project, version):
    """lib/VERSION as an earlier elastos wrote it for the files that lie there now."""
    paths = sorted(str(path.relative_to(project))
                   for folder in ("lib/elastos-capsule-os", "lib/elastos-frame-rules", *PASS, "wit")
                   for path in (project / folder).rglob("*") if path.is_file())
    digest = hashlib.sha256(b"lib/VERSION\0" + hashlib.sha256(version.encode()).digest())
    for path in paths:
        digest.update(path.encode() + b"\0" + hashlib.sha256((project / path).read_bytes()).digest())
    file = project / "lib/VERSION"
    file.write_text("\n".join([version, digest.hexdigest(), *file.read_text().split("\n")[2:]]))


def whole_interface(project):
    """Make a new project one as a test version of 3.0 made it: one file for all interfaces, and its digest in the
    manifest. No release had that file."""
    whole = project / "wit/elastos-bus-v2.wit"
    shutil.rmtree(whole.parent)
    whole.parent.mkdir()
    whole.write_text("// The one file of a test version of ElastOS 3.0.\n")
    edit_manifest(project, wit_interfaces=None, bus_contract="elastos:bus@2.0.0", wit_world_sha256=sha(whole))
    write_version(project, "elastos 1.0")
    return whole


def names(*wanted):
    return {name: sha(ROOT / "elastos/wit/packages" / PACKAGES[name] / "package.wit") for name in wanted}


def manifest_of(folder):
    return json.loads((folder / "capsule.json").read_text())


def variant(home, bundle, name, **changes):
    """The same built program under another name and manifest."""
    folder = home.folder / "variants" / name / "bundle"
    shutil.copytree(bundle, folder)
    edit_manifest(folder, name=name, **changes)
    return folder


def build_refusals(home, project):
    """The build holds the project to what its manifest names, and says what is wrong."""
    kept = (project / "capsule.json").read_text()
    ui = names("elastos:ui@0.2")["elastos:ui@0.2"]

    def refuses(what, *words):
        code, _, err = home.command("capsule", "build", project, "--replace", timeout=600)
        assert code != 0, f"an app with {what} was built"
        for word in words:
            assert word in err, f"the build of an app with {what} does not say {word!r}: {err[-600:]}"

    for what, pins, words in (
            ("an interface that it does not name", names("elastos:core@0.1"),
             ("component import elastos:ui/ui@0.2.0 is not pinned", f'"elastos:ui@0.2": "{ui}"')),
            ("another digest", {**names("elastos:core@0.1"), "elastos:ui@0.2": "0" * 64},
             ('digest for "elastos:ui@0.2" does not match',)),
            ("a version that this Home does not have", {**names("elastos:core@0.1"), "elastos:ui@0.4": ui},
             ('unknown interface "elastos:ui@0.4"',)),
            ("no core", names("elastos:ui@0.2"), ('must pin "elastos:core@0.1"',))):
        edit_manifest(project, wit_interfaces=pins)
        refuses(what, *words)
    (project / "capsule.json").write_text(kept)
    package = project / "wit/ui-0.2/package.wit"
    text = package.read_bytes()
    package.write_bytes(text + b"// mine\n")
    refuses("a changed interface file", "wit/ui-0.2/package.wit does not match elastos:ui@0.2")
    package.write_bytes(text)
    home.build_app(project, "--replace")


def refused_ask(why, resource):
    """A build or install error can quote a manifest. Require Home's refusal for this exact ask."""
    refusal = r"\b(?:bundle_asks_for_another_apps_data:|bundle_ask_too_wide: the ask for)"
    assert re.search(rf'{refusal} "{re.escape(resource)}"', why), f"the app was refused for another reason: {why}"


def install_refusals(home, bundle):
    """Home itself holds a signed app to the names in its manifest, whoever built it."""
    core, both = names("elastos:core@0.1"), names("elastos:core@0.1", "elastos:ui@0.2")
    for name, changes, words in (
            ("names-too-little", dict(wit_interfaces=core), r'component import "elastos:ui/ui@0\.2\.0" is not allowed'),
            ("other-digest", dict(wit_interfaces={**both, "elastos:ui@0.2": "0" * 64}),
             r'digest for \\?"elastos:ui@0\.2\\?" does not match the pinned package'),
            ("other-version", dict(wit_interfaces={**core, "elastos:ui@0.4": both["elastos:ui@0.2"]}),
             r'names unknown interface \\?"elastos:ui@0\.4'),
            ("both-ways", dict(wit_interfaces=both, bus_contract="elastos:bus@v1", wit_world_sha256=OF_2_0_2),
             r"cannot declare wit_world_sha256")):
        accepted, why = home.install_app(variant(home, bundle, name, **changes), name)
        assert not accepted, f"the app {name} was installed"
        assert re.search(words, why), f"the app {name} was refused, but not because of its interfaces: {why}"


def app_with_a_part(home):
    """The parts of an app are an interface too, named by the apps that have parts."""
    home.run("capsule", "init", "with-part", "--with-part")
    project = home.folder / "with-part"
    wanted = names("elastos:core@0.1", "elastos:ui@0.2", "elastos:modules@0.1")
    assert manifest_of(project)["wit_interfaces"] == wanted, "a new app with a part does not name what it uses"
    home.build_app(project)
    accepted, cid = home.install_app(project / "dist/bundle", "with-part")
    assert accepted, f"the app with a part was refused: {cid}"
    launched = home.launch(cid)
    assert launched.status == 200, f"the app with a part does not start: {launched}"
    app = launched.json["id"]
    revision = home.frame(app, "Starter")["revision"]
    sent = home.post("/api/apps/home/frame/submit",
                     {"app": app, "action": "ask", "text": "one two three", "revision": revision})
    assert sent.status in (200, 204), f"writing to the app answered {sent}"
    home.frame(app, "The part read 3 words: ")


# An app that keeps files in a folder of its own. The test types one command at a time into it.
FILES_APP = r'''wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2", "wit/webspace-0.1"],
    inline: "package test:keeper; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:webspace/files@0.1.0; }",
    world: "test:keeper/app",
    generate_all,
});
use elastos::core::types::BusError;
use elastos::ui::ui::{present, Block, Button, Span};
use elastos::webspace::files::{self, Condition};
use elastos::core::handles::Grant;
use exports::elastos::core::lifecycle::{Deed, Event, Input};
const FOLDER: &str = "localhost://Users/self/.AppData/keeper";
struct Capsule;
fn refusal(error: BusError) -> String {
    let (kind, why) = match error {
        BusError::Denied(why) => ("denied", why),
        BusError::NotFound(why) => ("not-found", why),
        BusError::Invalid(why) => ("invalid", why),
        BusError::Unavailable(why) => ("unavailable", why),
        BusError::Timeout(why) => ("timeout", why),
        BusError::Conflict(why) => ("conflict", why),
        BusError::Internal(why) => ("internal", why),
    };
    format!("refused|{kind}|{why}")
}
async fn grant(action: &str) -> Result<Grant, BusError> {
    elastos::core::handles::request(
        format!("{FOLDER}/*"), vec![action.to_string()], "keep files".to_string()).await
}
fn at(name: &str) -> String {
    if name.contains("://") { name.to_string() } else { format!("{FOLDER}/{name}") }
}
async fn answer(rights: &[Grant; 3], command: &str) -> Result<String, BusError> {
    let words: Vec<&str> = command.splitn(4, '|').collect();
    let [read, write, delete] = rights;
    Ok(match words[..] {
        ["save", name, when, text] => {
            let when = match when { "always" => Condition::Always, "new" => Condition::IsNew, same => Condition::IsUnchanged(same.to_string()) };
            format!("saved|{}", files::write(write, at(name), text.as_bytes().to_vec(), when).await?)
        }
        ["read", name, start, most] => {
            let piece = files::read(read, at(name), start.parse().unwrap(), most.parse().unwrap(), None).await?;
            format!("read|{}|{}|{}", piece.revision, piece.last, String::from_utf8_lossy(&piece.bytes))
        }
        ["list", folder, after] => {
            let after = (!after.is_empty()).then(|| after.to_string());
            let found = files::list(read, if folder.is_empty() { FOLDER.to_string() } else { at(folder) }, after).await?;
            let names: Vec<String> = found.entries.iter().map(|it| format!("{}{}", it.name, if it.folder { "/" } else { "" })).collect();
            format!("list|{}|{}", found.more, names.join(","))
        }
        ["remove", name] => { files::remove(delete, at(name)).await?; "removed".to_string() }
        _ => "unknown command".to_string(),
    })
}
async fn show(text: String) -> Result<(), BusError> {
    present(vec![
        Block::Paragraph(vec![Span::Plain(text)]),
        Block::Composer(Button { action: "command".to_string(), label: vec![Span::Plain("Command".to_string())], grant: None }),
    ]).await.map(|_| ())
}
impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let rights = [grant("read").await?, grant("write").await?, grant("delete").await?];
        let mut count = 0_u32;
        show("#0 ready".to_string()).await?;
        while let Some(event) = events.next().await {
            match event {
                Event::Input(Input { deed: Deed::Text(text), .. }) => {
                    count += 1;
                    let text = answer(&rights, &text).await.unwrap_or_else(refusal);
                    show(format!("#{count} {text}")).await?;
                }
                Event::StopRequested => break,
                _ => {}
            }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def commands(home, cid):
    """Opens that app, with the owner's yes to what it asks for. What it answers to a command."""
    launched = home.launch(cid)
    assert launched.status == 200, f"the app that keeps files does not start: {launched}"
    app, count = launched.json["id"], 0
    home.settle(app, ("#0 ready",))

    def told(command):
        nonlocal count
        count += 1
        revision = home.ok(f"/api/apps/home/frame?app={app}")["revision"]
        sent = home.post("/api/apps/home/frame/submit", {"app": app, "action": "command", "text": command, "revision": revision})
        assert sent.status in (200, 204), f"writing to the app answered {sent}"
        return home.settle(app, (f"#{count} ",)).split(f"#{count} ", 1)[1].removesuffix("Command").strip()
    return told


def files_beside_browsers(home):
    """A person lets the same app into the folder in which Browser keeps its files. It has its own files there, and
    Browser's stay Browser's, however the app writes the address."""
    folder, name = "BrowserProfiles/default", "beside-browser"
    home.run("capsule", "init", name)
    project = home.folder / name
    (project / "src/lib.rs").write_text(FILES_APP.replace(".AppData/keeper", folder))
    edit_manifest(project, asks=[{"resource": f"localhost://Users/self/{folder}/*", "actions": ["read", "write", "delete"]}],
                  wit_interfaces=names("elastos:core@0.1", "elastos:ui@0.2", "elastos:webspace@0.1"))
    home.build_app(project)
    accepted, cid = home.install_app(project / "dist/bundle", name)
    assert accepted, f"the app that asks for that folder was refused: {cid}"
    root = home.ok("/api/apps/home/summary")["browser_state"]["localhost_root"].removeprefix("localhost://")
    place = home.data / root / folder
    place.mkdir(parents=True, exist_ok=True)
    kept = {place / file: f"Browser's own {file}".encode() for file in ("choice.json", "profile.ext4")}
    for file, words in kept.items():
        file.write_bytes(words)
    told = commands(home, cid)
    assert told("save|mine.txt|new|hello").startswith("saved|"), "the app cannot save in the folder that the person gave it"
    for file in kept:
        for written in (file.name, f"localhost://Users/self/BrowserProfiles//default/{file.name}"):
            for command in (f"read|{written}|0|99", f"save|{written}|always|x", f"remove|{written}"):
                got = told(command)
                assert got.startswith(("refused|denied|", "refused|invalid|", "refused|internal|")), f"{command} answered {got}"
    assert {file: file.read_bytes() for file in kept} == kept, "an app changed what Browser keeps"
    assert told("read|mine.txt|0|99").endswith("|true|hello"), "the app lost its own file beside them"


def files_of_an_app(home):
    """An app that names the interface for files keeps some in its own folder, finds them again, and never loses a newer
    text. The same program without that name is refused before it opens."""
    home.run("capsule", "init", "keeper")
    project = home.folder / "keeper"
    (project / "src/lib.rs").write_text(FILES_APP)
    own = "localhost://Users/self/.AppData/keeper/*"
    asks = [{"resource": own, "actions": ["read", "write", "delete"]}]
    edit_manifest(project, asks=asks, wit_interfaces=names("elastos:core@0.1", "elastos:ui@0.2"))
    code, _, err = home.command("capsule", "build", project, timeout=600)
    line = f'"elastos:webspace@0.1": "{names("elastos:webspace@0.1")["elastos:webspace@0.1"]}"'
    assert code != 0 and "elastos:webspace/files@0.1.0 is not pinned" in err and line in err, \
        f"the build does not say which name is missing: {err[-600:]}"
    edit_manifest(project, wit_interfaces=names("elastos:core@0.1", "elastos:ui@0.2", "elastos:webspace@0.1"))
    home.build_app(project)
    bundle = project / "dist/bundle"
    hidden = variant(home, bundle, "hides-files", wit_interfaces=names("elastos:core@0.1", "elastos:ui@0.2"))
    accepted, why = home.install_app(hidden, "hides-files")
    assert not accepted and re.search(r'component import \\?"elastos:webspace/files@0\.1\.0\\?" is not allowed', str(why)), \
        f"an app that hides an interface was not refused for it: {why}"
    accepted, cid = home.install_app(bundle, "keeper")
    assert accepted, f"the app that keeps files was refused: {cid}"
    told = commands(home, cid)
    assert told("list||") == "list|false|", "a new app's folder is not empty"
    assert told("read|note|0|99").startswith("refused|not-found|"), "a file that is not there is not said to be missing"
    first = told("save|note|new|hello world")
    assert re.fullmatch(r"saved\|\S+", first), f"the file was not saved: {first}"
    revision = first[6:]
    assert told("read|note|0|5") == f"read|{revision}|false|hello", "the first piece of the file is wrong"
    assert told("read|note|6|99") == f"read|{revision}|true|world", "the last piece of the file is wrong"
    assert told("save|note|new|lost").startswith("refused|conflict|"), "a file was replaced by a new one of its name"
    second = told(f"save|note|{revision}|hello again")
    assert second.startswith("saved|") and second[6:] != revision, f"the file was not saved again: {second}"
    assert told(f"save|note|{revision}|lost").startswith("refused|conflict|"), "a newer text was lost"
    assert told("read|note|0|99") == f"read|{second[6:]}|true|hello again", "the newer text is not there"
    assert told("save|old/one|always|1").startswith("saved|"), "a folder on the way was not made"
    assert told("list||") == "list|false|note,old/", "the app does not see its own names"
    assert told("list||note") == "list|false|old/", "the names after one are wrong"
    assert told("remove|old").startswith("refused|invalid|"), "a folder was removed as if it were a file"
    # Not in its folder, whichever way the app writes it.
    for other in ("localhost://Users/self/Documents/letter.txt", "localhost://Users/self/.AppData/other/x",
                  "localhost://Users/self/.AppData/keeper/../other/x"):
        for command in (f"read|{other}|0|9", f"save|{other}|always|x", f"remove|{other}", f"list|{other}|"):
            got = told(command)
            assert got.startswith(("refused|denied|", "refused|invalid|", "refused|internal|")), f"{command} answered {got}"
    assert told("remove|note") == "removed" and told("remove|note").startswith("refused|not-found|"), "a file was not removed once"
    assert told("list||") == "list|false|old/", "the removed file is still there"


def the_whole_interface_is_gone(home, bundle):
    """A test version of 3.0 had one file for all interfaces, which an app named by one digest. Whoever still has such a
    project or app hears what to do, and `elastos capsule renew` does it."""
    what_to_do = "run `elastos capsule renew`, then build the app and install it again"
    home.run("capsule", "init", "whole-app")
    project = home.folder / "whole-app"
    new = manifest_of(project)
    whole_interface(project)
    code, _, err = home.command("capsule", "build", project, timeout=600)
    assert code != 0 and what_to_do in err, f"the build says nothing useful about the whole interface: {err[-600:]}"
    home.run("capsule", "renew", project)
    assert manifest_of(project) == new, "renew did not name the interfaces of the project one by one"
    assert not (project / "wit/elastos-bus-v2.wit").exists(), "renew left the file for all interfaces there"
    home.build_app(project)
    old = variant(home, bundle, "the-whole-again", wit_interfaces=None, bus_contract="elastos:bus@2.0.0",
                  wit_world_sha256=OF_2_0_2)
    accepted, why = home.install_app(old, "the-whole-again")
    assert not accepted and what_to_do in str(why), f"an app that names the whole interface is not refused with help: {why}"


def app_of_2_0_2(home):
    """An app as 2.0.2 makes it: its `elastos init` wrote these same files, and its guide names this build script.
    Its manifest names the one interface of that version by one digest."""
    name = "app-of-2-0-2"
    home.run("init", name, "--type", "wasm")
    project = home.folder / name
    wit = project / "wit/elastos-bus-v1.wit"
    written = manifest_of(project)
    assert hashlib.sha256(wit.read_bytes()).hexdigest() == OF_2_0_2 == written["wit_world_sha256"], \
        "this is not the interface that apps of 2.0.2 name"
    assert "wit_interfaces" not in written and written["bus_contract"] == "elastos:bus@v1", f"not as 2.0.2: {written}"
    lock = (ROOT / "elastos/tests/fixtures/components/bus-v1/Cargo.lock").read_text()
    assert lock.count('"elastos-bus-conformance"') == 1, "the lock file for this build has changed"
    (project / "Cargo.lock").write_text(lock.replace('"elastos-bus-conformance"', f'"{name}"'))
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(project)],
                           env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=900)
    if built.returncode:
        raise NoResult(f"the app of 2.0.2 could not be built for this test: {built.stderr[-300:]}")
    folder = home.folder / "variants" / name / "bundle"
    folder.mkdir(parents=True)
    for file in ("capsule.json", f"{name}.component.wasm"):
        shutil.copy2(project / file, folder / file)
    accepted, cid = home.install_app(folder, name)
    assert accepted, f"an app of 2.0.2 was refused: {cid}"
    ran = json.loads(home.run("run", "--bundle", cid).splitlines()[-1])
    assert (ran["cid"], ran["name"], ran["ended"]) == (cid, name, "ok"), f"the app of 2.0.2 did not run: {ran}"
    # The command that its developer knows from 2.0.2.
    _, _, err = home.command("run", folder)
    assert f"Component capsule '{name}' exited" in err, f"`elastos run` does not run an app of 2.0.2: {err[-600:]}"


def installed_screen(home, add):
    """Open a separately installed larger screen from the same launcher as the starter."""
    name = "screen-kit"
    project = home.folder / name
    source = ROOT / "examples" / name
    project.mkdir()
    for file in ("Cargo.toml", "Cargo.lock", "capsule.json"):
        shutil.copy2(source / file, project / file)
    for folder in ("src", "wit"):
        shutil.copytree(source / folder, project / folder)
    cargo = project / "Cargo.toml"
    cargo.write_text(cargo.read_text().replace("../../elastos/", f"{ROOT}/elastos/"))
    home.build_app(project)
    bundle = project / "dist/bundle"
    pins = names("elastos:core@0.1", "elastos:modules@0.1")
    pins["elastos:ui@0.3"] = sha(ROOT / "elastos/wit/packages/ui-0.3/package.wit")
    assert manifest_of(bundle)["wit_interfaces"] == pins, "Screen kit was built with other interfaces"
    accepted, cid = home.install_app(bundle, name)
    assert accepted, f"Screen kit was refused: {cid}"
    add(home, bundle, cid)
    summary = home.ok("/api/apps/home/summary")
    rows = [row for row in summary["capsule_catalog"]["capsules"] if row.get("active_cid") == cid]
    assert len(rows) == 1 and rows[0].get("wit_interfaces") == pins, "the catalogue lost the installed packages"
    assert not {"bus_contract", "wit_world_sha256"} & rows[0].keys(), "the catalogue substituted a whole interface"
    targets = [row for row in summary["targets"] if row["target"] == name]
    assert len(targets) == 1 and targets[0]["attach_kind"] == "screen", "the launcher did not offer a window"
    assert targets[0]["route"] == "", "the launcher gives an address for what Home draws itself"
    opened = home.ok("/api/apps/home/launch", {"target": name, "query": {"home_origin": home.origin}})
    assert opened["attach_kind"] == "screen" and opened.get("launch_status") in (None, "", "launched")
    page = Page(SimpleNamespace(home=home), name, opened)
    page.see("Screen kit", "Say hello")
    page.does({"pressed": "hello"}, "Hello!")


def prove(home, add, works, proven):
    project, bundle = home.new_app("names-its-own", title="The app that names its interfaces")
    wanted = names("elastos:core@0.1", "elastos:ui@0.2")
    for folder in (project, bundle):
        written = manifest_of(folder)
        assert written["wit_interfaces"] == wanted, f"the new app names other interfaces: {written['wit_interfaces']}"
        assert not {"wit_world_sha256", "bus_contract"} & set(written), "the new app names the whole interface too"
    program = (bundle / written["entrypoint"]).read_bytes()
    assert b"elastos:ui/ui@0.2.0" in program, "this app asks for no screen, so it proves nothing"
    for other in (b"elastos:modules/", b"elastos:messaging/", b"elastos:bus/"):
        assert other not in program, f"the app asks for {other.decode()}, which its manifest does not name"
    accepted, cid = home.install_app(bundle, "names-its-own")
    assert accepted, f"an app that names its interfaces was refused: {cid}"
    # What a person does: add it to Home with the owner's yes, open it from the launcher and use it.
    add(home, bundle, cid)
    works(home, home.open_from_launcher("names-its-own", cid), "The app that names its interfaces")
    installed_screen(home, add)
    install_refusals(home, bundle)
    app_with_a_part(home)
    files_of_an_app(home)
    files_beside_browsers(home)
    the_whole_interface_is_gone(home, bundle)
    app_of_2_0_2(home)
    build_refusals(home, project)
    proven("with only the installed program, a new app names each interface it uses by its own version and digest; a "
           "person adds it to Home and uses it, and Screen kit opens in a window of its own. An interface it does "
           "not name, another digest and another version are refused at the build and at install. The parts of an app are an interface it names, and so are its files: it "
           "keeps them in its own folder, sees their names, removes one, reaches no other folder and loses no newer text. "
           "One file for all interfaces is gone, and whoever still names it is told what to do. An app as 2.0.2 makes it, "
           "built with the build script of the source tree, installs and runs with the installed program")
