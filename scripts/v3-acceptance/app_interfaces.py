"""BUS-1 on an installed Home: An app names each interface that it uses, with its version. Four interfaces have a version
of their own: core, screen, parts and messages. There are none for files and connections yet.

The app gets exactly the interfaces that it names. path-09 tries the one for messages. `prove` is one row of the v3
table: path-02 calls it. Everything is made with the installed program, except the build of the app of 2.0.2: the build
script of the source tree makes that one.

`elastos capsule init` writes an app whose manifest names its interface packages. A test whose own source speaks the
one whole interface of before calls `whole_interface(project)` after it.
"""
import hashlib
import json
import re
import shutil
import subprocess

from v3home import ROOT, NoResult, edit_manifest, sha

PACKAGES = {"elastos:core@0.1": "core-0.1", "elastos:ui@0.2": "ui-0.2", "elastos:modules@0.1": "modules-0.1"}
WHOLE = ROOT / "elastos/wit-bus-v2/elastos-bus-v2.wit"
# The one interface of ElastOS 2.0.2, as every app made with it names it: the digest of the whole file.
OF_2_0_2 = "7a026e0a641c8c04214576dc85a677e0b52c9f02866d231119f9a3ba609d49e2"


def whole_interface(project):
    """Make a new project one for the whole interface: one file, and one digest in the manifest."""
    shutil.copyfile(WHOLE, project / "wit/elastos-bus-v2.wit")
    edit_manifest(project, wit_interfaces=None, bus_contract="elastos:bus@2.0.0", wit_world_sha256=sha(WHOLE))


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
            ("a version that this Home does not have", {**names("elastos:core@0.1"), "elastos:ui@0.3": ui},
             ('unknown interface "elastos:ui@0.3"',)),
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


def install_refusals(home, bundle):
    """Home itself holds a signed app to the names in its manifest, whoever built it."""
    core, both = names("elastos:core@0.1"), names("elastos:core@0.1", "elastos:ui@0.2")
    for name, changes, words in (
            ("names-too-little", dict(wit_interfaces=core), r'component import "elastos:ui/ui@0\.2\.0" is not allowed'),
            ("other-digest", dict(wit_interfaces={**both, "elastos:ui@0.2": "0" * 64}),
             r'digest for \\?"elastos:ui@0\.2\\?" does not match the pinned package'),
            ("other-version", dict(wit_interfaces={**core, "elastos:ui@0.3": both["elastos:ui@0.2"]}),
             r'names unknown interface \\?"elastos:ui@0\.3'),
            ("both-ways", dict(wit_interfaces=both, bus_contract="elastos:bus@2.0.0", wit_world_sha256=sha(WHOLE)),
             r"cannot declare wit_world_sha256"),
            ("the-whole-again", dict(wit_interfaces=None, bus_contract="elastos:bus@2.0.0", wit_world_sha256=sha(WHOLE)),
             r'component import \\?"elastos:core/[a-z]+@0\.1\.0\\?" is not allowed')):
        accepted, why = home.install_app(variant(home, bundle, name, **changes), name)
        if accepted:  # the last one is checked when the app starts, like every app with the whole interface
            answer = home.launch(why)
            assert answer.status != 200, f"the app {name} was installed and started"
            why = str(answer)
        assert re.search(words, why), f"the app {name} was refused, but not because of its interfaces: {why}"


def app_with_a_part(home):
    """The parts of an app are an interface too, named by the apps that have parts."""
    home.run("capsule", "init", "with-part", "--with-part")
    project = home.folder / "with-part"
    wanted = names(*PACKAGES)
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


def app_with_the_whole_interface(home):
    """An app that names the whole interface by one digest still builds, installs and answers."""
    home.run("capsule", "init", "whole-app")
    project = home.folder / "whole-app"
    whole_interface(project)
    (project / "src/lib.rs").write_text(WHOLE_APP)
    home.build_app(project)
    accepted, cid = home.install_app(project / "dist/bundle", "whole-app")
    assert accepted, f"an app with the whole interface was refused: {cid}"
    launched = home.launch(cid)
    assert launched.status == 200, f"an app with the whole interface does not start: {launched}"
    home.frame(launched.json["id"], "The whole interface")


WHOLE_APP = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event};
use elastos::bus::ui::{present, Block, Span};
struct Capsule;
impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        present(vec![Block::Paragraph(vec![Span::Plain("The whole interface".to_string())])]).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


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
    install_refusals(home, bundle)
    app_with_a_part(home)
    app_with_the_whole_interface(home)
    app_of_2_0_2(home)
    build_refusals(home, project)
    proven("with only the installed program, a new app names each interface it uses by its own version and digest; a "
           "person adds it to Home and uses it. An interface it does not name, another digest and another version are "
           "refused at the build and at install. The parts of an app are an interface it names. An app that names the "
           "whole interface by one digest works as before. An app as 2.0.2 makes it, built with the build "
           "script of the source tree, installs and runs with the installed program. There are no interfaces for files and "
           "connections yet")
