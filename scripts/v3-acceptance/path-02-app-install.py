"""Path 2: app install and admission (CORE-1, BUS-1, NS-1, KIT-2)."""
import hashlib
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import tempfile
import threading

from v3home import LIMIT, ROOT, Case, NoResult, NotConnected, edit_manifest, said, script, sha

PACKAGES = {"elastos:core@0.1": "core-0.1", "elastos:ui@0.2": "ui-0.2"}

# An app that calls a local service by its localhost:// name and shows what came back.
SERVICE_APP = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Span};
struct Capsule;
async fn show(text: String) -> Result<(), BusError> {
    elastos::bus::ui::present(vec![Block::Paragraph(vec![Span::Plain(text)])]).await
}
impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        show("asking".to_string()).await?;
        let asked = elastos::bus::capabilities::request(
            "RESOURCE".to_string(), vec!["execute".to_string()], "show my name".to_string()).await;
        let text = match asked {
            Err(error) => format!("request refused: {error:?}"),
            Ok(grant) => match elastos::bus::providers::invoke(InvokeRequest {
                resource: "RESOURCE".to_string(), operation: "OPERATION".to_string(),
                grant: Some(grant.id), params: b"{}".to_vec() }, None).await {
                Err(error) => format!("call refused: {error:?}"),
                Ok((status, body, trailer)) => {
                    let body = body.collect().await;
                    match trailer.await {
                        Err(error) => format!("answer refused: {error:?}"),
                        Ok(()) => format!("service answered {} {}", status.status, String::from_utf8_lossy(&body)),
                    }
                }
            },
        };
        show(text).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def copy(bundle, name):
    folder = bundle.parent.parent.parent / name / "bundle"
    shutil.copytree(bundle, folder)
    return folder


def add(home, bundle, cid):
    """Add an app to Home. Each one needs a yes of its own: exactly one more signature of the owner's passkey."""
    before = home.passkey.count
    home.add_app(bundle, cid)
    assert home.passkey.count == before + 1, "an app was added to Home without the owner's passkey"


def changed_file(path):
    """Change an installed file a little: a function that puts it back. A manifest stays valid JSON with one other
    letter, so that only comparing it with the signed release can refuse it."""
    kept, mode = path.read_bytes(), path.stat().st_mode
    if path.suffix == ".json":
        word = json.loads(kept)["description"].encode()
        new = kept.replace(word, word[:-1] + (b"y" if word.endswith(b"x") else b"x"), 1)
        assert json.loads(new) != json.loads(kept), "the test did not change the manifest"
    else:
        new = kept[:-1] + bytes([kept[-1] ^ 1])

    def write(content):  # as a new file, like an update: Linux writes nothing into a program that still runs
        fresh = path.with_name(path.name + ".new")
        fresh.write_bytes(content)
        fresh.chmod(mode)
        os.replace(fresh, path)
    write(new)
    return lambda: write(kept)


# Home's own words, and where the product says them. A test of the runner compares both, so that new words are noticed
# at once.
CHECKSUM = "failed checksum verification against"
RECORD = "bundle_cid_mismatch: installed folder differs from the signed capsule record bundle CID for"
EXECUTABLE = "provider executable differs from verified release checksum"
BROWSER_HOST = ("browser-vm-engine-supervisor", "browser-vz-engine-supervisor")
BROWSER_LINKED = ("node", "python3", "turnserver", "debugfs")
BROWSER_ANSWERS = {
    "browser-vm-engine-supervisor": [{"schema": "elastos.browser.vm-engine-prewarm/v1", "ok": True,
                                      "network_mode": "runtime_net_only", "direct_network": False}],
    "browser-vz-engine-supervisor": [{"schema": "elastos.browser.vm-host-capabilities/v1", "available": True}]}
BROWSER_NAMES = {"ELASTOS_BROWSER_VM_CONTROL_LAUNCHER": "browser-vz-engine-supervisor",
                 "ELASTOS_BROWSER_VM_TURN_PROGRAM": "turnserver", "ELASTOS_BROWSER_VM_PYTHON": "python3",
                 "ELASTOS_DEBUGFS_BIN": "debugfs"}
BROWSER_STARTS, BROWSER_SKIPPED = "browser-engine-adapter capsule from", "Skipping browser-engine-adapter"
BROWSER_FILE = "is missing or differs from its signed release digest"
BROWSER_LINK = "does not lead to the program of this Home's release"
BROWSER_SETTING = "is not one this Home's release accepts"
BROWSER_MISSING = "is missing"
SECOND = {"did-provider": "did-provider capsule from", "wallet-provider": "wallet-provider v2 capsule from"}
SERVER = "elastos/crates/elastos-server/src/"
SAID_IN = {CHECKSUM: SERVER + "setup.rs", RECORD.split(": ", 1)[1]: SERVER + "bundle_admission.rs",
           EXECUTABLE: "elastos/crates/elastos-runtime/src/provider/checked_executable.rs",
           **{words: SERVER + "setup/browser_config.rs" for words in
              (BROWSER_FILE, BROWSER_LINK, BROWSER_SETTING, BROWSER_MISSING)},
           **{words: SERVER + "server_infra.rs" for words in (BROWSER_STARTS, BROWSER_SKIPPED)},
           **{words + " {}": SERVER + "server_infra.rs" for words in SECOND.values()},
           **{f"Skipping {name}: {{}}": SERVER + "server_infra.rs" for name in SECOND}}


def refusal(name, file):
    """The words of Home's own check for this changed file. Any other way to end, such as a crash, is no refusal."""
    return rf"installed component '{name}' at .* {CHECKSUM}" if file.startswith("bin/") else rf"{RECORD} {name}:"


def stand_in_kubo(home, label):
    """A kubo that writes down each call and does just enough for ipfs-provider to start its daemon."""
    return f"""#!/bin/sh
echo "{label} kubo $*" >> '{home.folder / "kubo-ran"}'
case "$1" in
init) mkdir -p "$IPFS_PATH" && echo '{{}}' > "$IPFS_PATH/config" ;;
daemon) exec sleep 60 ;;
esac
"""


def with_kubo(home):
    """Put a stand-in kubo into the release, in the shape of the shipped one."""
    program = stand_in_kubo(home, "signed")
    capsule, binary, key = home.data / "capsules/kubo", home.data / "bin/kubo", home.platform_key()
    capsule.mkdir(parents=True)
    (capsule / "ipfs").write_text(program)
    (capsule / "capsule.json").write_text(json.dumps({
        "schema": "elastos.capsule/v1", "name": "kubo", "version": "0.1.0", "role": "content", "type": "data",
        "projections": ["content"], "entrypoint": "ipfs", "requires": []}))
    binary.write_text(program)
    binary.chmod(0o755)
    row = {"release_path": "kubo.tar.gz", "extract_path": "kubo/ipfs", "install_path": "bin/kubo",
           "checksum": "sha256:" + sha(binary)}
    manifest = json.loads((home.data / "components.json").read_text())
    manifest["external"]["kubo"] = {"platforms": {key: row}, "capsule_metadata": {
        "role": "content", "type": "data", "install_path": "capsules/kubo",
        "platforms": {key: dict(row, extract_path="kubo", install_path="capsules/kubo")}}}
    (home.data / "components.json").write_text(json.dumps(manifest, sort_keys=True) + "\n")


def family(pid):
    """This process and everything it started, also what runs in a process group of its own."""
    parents = {}
    for line in subprocess.check_output(["ps", "-axo", "pid=,ppid="], text=True).splitlines():
        child, parent = map(int, line.split())
        parents.setdefault(parent, []).append(child)
    found = [pid]
    for one in found:
        found += parents.get(one, [])
    return found


def kubo_that_ran(home):
    """Start ipfs-provider, which starts kubo itself, while the environment names another kubo:
    (what the kubo that ran wrote down, how the command ended or None, all it said)."""
    ran, planted = home.folder / "kubo-ran", home.folder / "planted-kubo"
    ran.write_text("")
    planted.write_text(stand_in_kubo(home, "planted"))
    planted.chmod(0o755)
    program = home.installed()
    with (home.folder / "provider.log").open("w") as log:
        provider = subprocess.Popen([str(home.elastos), "run", "ipfs-provider"], stdin=subprocess.DEVNULL, stdout=log,
                                    stderr=log, env=dict(home.env, ELASTOS_IPFS_KUBO_PATH=str(planted)),
                                    cwd=home.folder, start_new_session=True)
        with open(os.path.join(os.environ["V3_WORK"], "sessions"), "a") as sessions:  # what the runner must stop
            sessions.write(f"{provider.pid}\n")
        try:
            if not home.until(lambda: "kubo daemon" in ran.read_text() or provider.poll() is not None, 120):
                words = said((home.folder / "provider.log").read_text(errors="replace"))
                raise NoResult(f"ipfs-provider neither started kubo's daemon nor ended: {ran.read_text()!r}; {words}")
        finally:
            ended = provider.poll()
            # A provider that is left over would hold the lock that the next one waits for.
            for one in reversed(family(provider.pid)):
                try:
                    os.kill(one, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            provider.wait(30)
    home.record(program, "command run ipfs-provider")
    return ran.read_text(), ended, (home.folder / "provider.log").read_text(errors="replace")


KUBO_REFUSALS = {
    "bin/kubo": f"kubo was refused: {EXECUTABLE}",
    "capsules/kubo/ipfs": rf"kubo was refused: .*{refusal('kubo', 'capsules/')}",
    "bin/ipfs-provider": refusal("ipfs-provider", "bin/")}


def programs_of_providers(home):
    """A program that a provider starts itself is the signed one, also when the environment names another."""
    def signed_one_runs(when):
        ran, _, log = kubo_that_ran(home)
        assert "signed kubo daemon" in ran and "planted" not in ran, \
            f"{when} ipfs-provider did not start the signed kubo: {ran or said(log)}"
    signed_one_runs("with the files of the release")
    for file, words in KUBO_REFUSALS.items():
        put_back = changed_file(home.data / file)
        try:
            ran, ended, log = kubo_that_ran(home)
        finally:
            put_back()
        assert not ran, f"with a changed {file} a kubo ran: {ran}"
        assert ended == 1 and "panicked at" not in log and re.search(words, log), \
            f"with a changed {file} the command ended with {ended}, but not with Home's refusal: {said(log)}"
    signed_one_runs("after the files were put back")


def with_browser_host(home):
    """Put Browser into the release, with stand-ins for the programs its adapter makes run and for its image, in the
    shape of the shipped ones. Each program writes down that it ran and answers what the real one would."""
    key, raw_cid = home.platform_key(), script("holder-canary-fixture").raw_cid
    manifest = json.loads((home.data / "components.json").read_text())
    manifest["external"]["browser"] = json.loads((ROOT / "components.json").read_text())["external"]["browser"]
    shutil.copytree(ROOT / "capsules/browser", home.data / "capsules/browser",
                    ignore=shutil.ignore_patterns("*.test.mjs", "node_modules", "target"))

    def digest(content):
        return hashlib.sha256(content).hexdigest()

    def row(name, path, content, **more):
        manifest["external"][name] = {"platforms": {key: {
            "release_path": f"{name}.tar.gz", "install_path": path, "size": len(content),
            "checksum": "sha256:" + digest(content), "cid": raw_cid(hashlib.sha256(content).digest()), **more}}}

    def program(name, path):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"""#!/bin/sh\necho "{name} $*" >> '{home.folder / "browser-ran"}'\n"""
                        + "".join(f"echo '{json.dumps(line)}'\n" for line in BROWSER_ANSWERS.get(name, ())))
        path.chmod(0o755)
        return path.read_bytes()
    for name in BROWSER_HOST:
        row(name, f"bin/{name}", program(name, home.data / "bin" / name))
    for name in BROWSER_LINKED:
        own = home.data / "libexec" / name / "bin" / name
        content = program(name, own)
        (home.data / "bin" / name).symlink_to(own)
        archive = f"the archive {name} came in".encode()
        row(name, f"libexec/{name}", archive, extract_path=name, binary_path=f"bin/{name}",
            executable_checksum="sha256:" + digest(content))
        (home.data / "libexec" / name / ".elastos-cid").write_text(raw_cid(hashlib.sha256(archive).digest()) + "\n")
    image, files = home.data / "browser-vm/image-set", {"rootfs.ext4": b"root", "vmlinux": b"kernel", "initrd": b"ram"}
    parts = {name: {"size": len(content), "sha256": digest(content)} for name, content in files.items()}
    ready = {"ok": True}
    receipt = json.dumps(dict(
        parts["rootfs.ext4"], schema="elastos.browser.vm-rootfs-build/v1", ok=True, target_platform="linux-arm64",
        inputs_sha256="c" * 64, kernel=parts["vmlinux"], initrd=parts["initrd"],
        recipe_options={"target_platform": "linux-arm64", "rootfs_size": "8192M", "debian_suite": "bookworm",
                        "debian_mirror": "https://deb.debian.org/debian", "cdp_timeout_ms": "20000"},
        preflight={"ok": True, "audio_default_ready": True, "missing": [], "manifest_errors": [], "script_errors": [],
                   "required": {name: ready for name in (
                       "manifest init native_proxy runtime_relay guest_control_bridge control_service selkies_start "
                       "node chromium xvfb python3 gst_inspect").split()},
                   "optional_audio": {name: ready for name in "pipewire pipewire_pulse wireplumber pw_cli".split()},
                   "manifest": {
                       "schema": "elastos.browser.vm-target/v1", "engine": "chromium_microvm",
                       "network_mode": "runtime_net_only", "direct_network": False, "wallet_injection": False,
                       "media_transport": "runtime_relay", "display_mode": "webrtc_remote_display",
                       "guarantee_level": "mechanism_microvm", "control_transport": "vsock_relay",
                       "control_port": 19092, "runtime_exit_transport": "vsock_relay",
                       "display_backend": "vm_selkies_gstreamer_webrtc"}})).encode()
    files["browser-vm-rootfs-manifest.json"] = receipt
    files[".elastos-image-manifest-sha256"] = f"sha256:{digest(receipt)}".encode()
    files[".elastos-signed-image.json"] = json.dumps({
        f"{part}_sha256": parts[name]["sha256"]
        for part, name in (("rootfs", "rootfs.ext4"), ("kernel", "vmlinux"), ("initrd", "initrd"))}).encode()
    image.mkdir(parents=True)
    for name, content in files.items():
        (image / name).write_bytes(content)
    boot = "bin" if key == "darwin-arm64" else "browser-vm"
    for alias, name in (("browser-vm/rootfs.ext4", "rootfs.ext4"), (f"{boot}/vmlinux", "vmlinux"),
                        (f"{boot}/initrd", "initrd"),
                        ("browser-vm/browser-vm-rootfs-manifest.json", "browser-vm-rootfs-manifest.json")):
        (home.data / alias).symlink_to(image / name)
    row("browser-vm-image", "browser-vm/image-set", b"the archive the image came in", extract_path="browser-vm-image",
        strategy="browser-vm-image", vm_image={
            "path": "rootfs.ext4", **parts["rootfs.ext4"],
            "cid": raw_cid(bytes.fromhex(parts["rootfs.ext4"]["sha256"])),
            "kernel": {"path": "vmlinux", **parts["vmlinux"]}, "initrd": {"path": "initrd", **parts["initrd"]}})
    manifest["profiles"] = {"browser-host": {"components": [*BROWSER_HOST, *BROWSER_LINKED]}}
    (home.data / "components.json").write_text(json.dumps(manifest, sort_keys=True) + "\n")


class ControlService(threading.Thread):
    """A stand-in for the service that the Browser's supervisor starts. It writes down what it is asked, and says that
    this computer cannot run the Engine, so that no Browser starts."""
    def __init__(self):
        super().__init__(daemon=True)
        self.folder = tempfile.mkdtemp(prefix="v3b-", dir="/tmp")  # a socket's path has to be short
        self.path, self.asked = os.path.join(self.folder, "s"), []
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.bind(self.path)
        self.socket.listen()
        self.start()

    def run(self):
        while True:
            try:
                caller, _ = self.socket.accept()
            except OSError:
                return
            with caller:
                line = caller.recv(65536).decode(errors="replace").split("\r\n")[0]
                self.asked.append(line)
                body = json.dumps({"schema": "elastos.browser.engine-readiness/v1",
                                   "readiness": {"state": "unavailable", "reason": "host_unsupported"}})
                caller.sendall(f"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                               f"Content-Length: {len(body)}\r\nConnection: close\r\n\r\n{body}".encode())

    def close(self):
        self.socket.close()
        shutil.rmtree(self.folder)


def browser_start(home):
    """Start Home: (whether the Browser adapter started, which of its programs ran, what Home said)."""
    ran = home.folder / "browser-ran"
    home.stop()
    ran.write_text("")
    before = {log: log.stat().st_size for log in
              (home.folder / "home.log", home.data / "update-controller/runtime.log") if log.is_file()}
    home.start()

    def words():
        with home.log.open("rb") as own:
            own.seek(before.get(home.log, 0))
            return own.read().decode(errors="replace")
    if home.platform_key() != "linux-amd64" and \
            not home.until(lambda: BROWSER_STARTS in words() or BROWSER_SKIPPED in words(), 120):
        raise NoResult("Home never said whether the Browser adapter started")
    return BROWSER_STARTS in words(), ran.read_text(), words()


def open_browser(home, page):
    """What Browser's page, which is open already, gets when a person opens an address."""
    return home.app("/api/apps/browser/open", {
        "url": "https://example.com/", "display_mode": "webrtc_remote_display",
        "guarantee_level": "mechanism_microvm"}, token=page)


def allow_browser(home, page):
    """The owner allows Browser to open websites, in Inbox and with the passkey."""
    asked = open_browser(home, page)
    assert asked.status == 403, f"Browser opens an address before the owner allowed it: {asked}"
    wish = json.loads((home.data / "browser-internet.json").read_text())
    source = (ROOT / SERVER / "api/gateway_browser_internet.rs").read_text()
    text = re.search(r'CONSENT_TEXT: &str =\s*"([^"]+)"', source).group(1)
    inbox = home.open_app("inbox")
    proof = home.step_up("browser.internet.grant", {
        "resource": "elastos://browser/internet", "text": text, "request_id": wish["request_id"],
        "expires_at": wish["expires_at"]}, inbox)
    answer = home.app("/api/apps/inbox/actions", {"action_id": f"browser-internet-allow:{wish['request_id']}",
                                                  "step_up_token": proof}, token=inbox)
    assert answer.status == 200, f"the owner's yes to Browser is refused: {answer}"


def programs_of_the_browser(home, service):
    """Browser's adapter starts, makes its supervisor run and is asked anything only with the host programs of the
    release. Returns what this system could not show."""
    supervisor, link = home.data / "bin/browser-vm-engine-supervisor", home.data / "bin/node"
    node, planted = home.data / "libexec/node/bin/node", home.folder / "planted-node"
    selection = home.data / "config/browser-engine-adapter.json"
    selection.parent.mkdir(exist_ok=True)

    def select(**changes):
        places = {name: str(home.data / "bin" / program) for name, program in BROWSER_NAMES.items()}
        env = {**places, "ELASTOS_BROWSER_VM_DATA_DIR": str(home.data),
               "ELASTOS_BROWSER_VM_PLATFORM": home.platform_key(),
               "ELASTOS_BROWSER_VM_PREWARM_CONTROL_SERVICE": "1", **changes}
        selection.write_text(json.dumps({"adapters": [{
            "id": "browser-vm-product", "kind": "chromium_microvm", "network_mode": "runtime_net_only",
            "display_modes": ["webrtc_remote_display"], "supervisor": {
                "program": str(supervisor), "control_socket_path": service.path,
                "env": {name: value for name, value in env.items() if value is not None}}}]}))
        selection.chmod(0o600)
    select()
    if home.platform_key() == "linux-amd64":  # Browser has no Engine on this system.
        started, ran, _ = browser_start(home)
        assert not started and not ran, f"a Browser program started on a system without an Engine: {ran}"
        return "Browser has no Engine on this system"

    def starts_with(when):
        started, ran, words = browser_start(home)
        assert started and "browser-vm-engine-supervisor" in ran, \
            f"{when} Browser's adapter did not start: {said(words)}"

    def refuses(what, reason):
        started, ran, words = browser_start(home)
        assert not started and not ran, f"with {what} a Browser program ran: {ran or said(words)}"
        assert reason in words, f"with {what} the adapter did not start, but not with Home's refusal: {said(words)}"
    starts_with("with the files of the release")
    home.enrol()
    page = home.open_app("browser")
    allow_browser(home, page)

    def last_words():
        lines = home.log.read_text(errors="replace").splitlines()
        return " / ".join([line for line in lines if "Browser" in line][-2:])

    def is_asked(when):
        service.asked.clear()
        answer = open_browser(home, page)
        assert answer.status >= 400 and answer.json.get("reason") == "host_unsupported" and \
            any(line.startswith("GET /readiness ") for line in service.asked), \
            f"{when} the Engine was not asked whether it is ready: {last_words()}; {service.asked}; {answer}"

    def ran_for_the_engine():  # Home itself asks the checked launcher whether this computer has KVM
        return [line for line in (home.folder / "browser-ran").read_text().splitlines()
                if not line.endswith(" --host-capabilities")]

    def is_not_asked(what):
        service.asked.clear()
        ran = ran_for_the_engine()
        answer = open_browser(home, page)
        assert answer.status >= 400 and answer.json.get("reason") == "artifact_invalid", \
            f"with {what} Browser does not say that it needs repair: {answer}"
        assert not service.asked and ran_for_the_engine() == ran, \
            f"with {what} the running Engine was asked: {service.asked}, or ran {ran_for_the_engine()}"
    # On Linux Home first says that Browser needs KVM, which a machine for tests may not have.
    can_ask = home.platform_key() == "darwin-arm64" or os.access("/dev/kvm", os.R_OK | os.W_OK)
    if can_ask:
        is_asked("with the files of the release")
    kept = selection.read_bytes()
    for what, content in (("an emptied selection", b'{"adapters": []}\n'), ("no selection", None)):
        selection.unlink()
        if content is not None:
            selection.write_bytes(content)
        if can_ask or content is not None:
            is_not_asked(what)
        selection.write_bytes(kept)
        selection.chmod(0o600)
    if can_ask:
        is_asked("after the selection was put back")
    for file in (supervisor, node):
        put_back = changed_file(file)
        try:
            refuses(f"a changed {file.name}", f"{file.name} {BROWSER_FILE}")
        finally:
            put_back()
    shutil.copy2(node, planted)  # the same bytes: only the link is wrong
    link.unlink()
    link.symlink_to(planted)
    refuses("a link that leads elsewhere", f"bin/node {BROWSER_LINK}")
    link.unlink()
    link.symlink_to(node)
    select(ELASTOS_BROWSER_VM_CONTROL_SERVICE=str(planted))
    refuses("another program in its settings",
            f"Browser Engine setting ELASTOS_BROWSER_VM_CONTROL_SERVICE {BROWSER_SETTING}")
    for name in ("ELASTOS_BROWSER_VM_PYTHON", "ELASTOS_DEBUGFS_BIN"):
        select(**{name: None})
        refuses(f"no {name}", f"Browser Engine setting {name} {BROWSER_MISSING}")
    select()
    starts_with("after the files were put back")
    return "" if can_ask else "without KVM Home asks the Browser's Engine nothing here"


def second_process(home, app):
    """Start Home and open an app from its launcher: (which of the two providers started in the Runtime process that
    runs apps, by its own log; whether the app opened; that log; what Home's log says since this start)."""
    log = home.data / "logs/runtime.log"
    home.stop()
    log.write_text("")
    before = home.log.stat().st_size
    home.start()
    launched = home.post("/api/apps/home/launch", {"target": app, "query": {"home_origin": home.origin}})
    opened = launched.status == 200 and bool(launched.json.get("capsule_id"))

    def decided():
        text = log.read_text(errors="replace")
        return all(line in text or f"Skipping {name}" in text for name, line in SECOND.items())
    # Home checks some programs before it starts that process. Then the app does not open, and Home's log says why.
    if opened and not home.until(decided):
        raise NoResult("the process that runs apps never said which providers it started")
    runtime = log.read_text(errors="replace")
    with home.log.open("rb") as own:
        own.seek(before)
        return {name for name, line in SECOND.items() if line in runtime}, opened, runtime, \
            own.read().decode(errors="replace")


def providers_of_the_second_process(home, app):
    def both_start(when):
        started, opened, runtime, own = second_process(home, app)
        assert opened and started == set(SECOND), \
            f"{when} only {sorted(started)} started where apps run: {said(runtime)}; {said(own)}"
    both_start("with the files of the release")
    for name in SECOND:
        for file in (f"bin/{name}", f"capsules/{name}/capsule.json"):
            put_back = changed_file(home.data / file)
            try:
                started, opened, runtime, own = second_process(home, app)
            finally:
                put_back()
            assert name not in started, f"{name} started although {file} was changed"
            assert "panicked at" not in runtime + own, f"with a changed {file} a program crashed: {said(runtime + own)}"
            # The refusal must come from the process that runs apps, or from Home when it did not start that process.
            told = re.search(rf"Skipping {name}: {refusal(name, file)}", runtime) if opened else \
                re.search(rf"could not start the installed app.*{refusal(name, file)}", own)
            assert told, f"{name} did not start, but not because {file} was refused: {said(runtime)}; {said(own)}"
            assert not opened or started == set(SECOND) - {name}, f"a changed {file} also stopped the other provider"
    both_start("after the files were put back")


def app_that_needs(home, bundle, name, part):
    """The app again under another name, signed, with one part it needs: (folder, signature file, its cid)."""
    folder = copy(bundle, name)
    edit_manifest(folder, name=name, requires=[dict(part, kind="capsule")])
    signed, seal = home.sign(folder)
    return folder, seal, signed["cid"]


def works(home, app, title):
    """The app that was opened really is this one, and it runs: only its screen has this heading, and it counts."""
    screen = home.frame(app, "Presses: 0.")
    headings = ["".join(span["text"] for span in node["spans"])
                for node in screen["nodes"] if node["kind"] == "heading"]
    assert headings == [title], f"the app {title} shows another heading: {headings}"
    # The request Home's own page sends for a press (pressHomeV2Frame); home.press() uses another one.
    pressed = home.post("/api/apps/home/press", {"app": app, "revision": screen["revision"], "action": "increment"})
    assert pressed.status == 204, f"Home's page cannot press the app's button: {pressed}"
    home.frame(app, "Presses: 1.")


def starts(home, cid, title):
    launched = home.launch(cid)
    assert launched.status == 200, f"the app {title} does not start: {launched}"
    works(home, launched.json["id"], title)


def declined(home, name, cid):
    """The owner says no to `elastos capsule install`: the command fails and the app stays out of Home."""
    base, program, asked = "/api/home/cli-mint/", home.installed(), []
    waiting = subprocess.Popen([str(home.elastos), "capsule", "install", cid], stdout=subprocess.PIPE, text=True,
                               stderr=subprocess.PIPE, env=home.env, cwd=home.folder)

    def answered():
        asked[:] = home.ok(base + "waiting", {"schema": "elastos.home.cli-mint.waiting/v1"})["requests"]
        return asked or waiting.poll() is not None
    try:
        if not home.until(answered):
            raise NoResult("the install command neither asked the owner nor ended")
        assert asked, "the install command ended without asking the owner"
        home.ok(base + "cancel", {"schema": "elastos.home.cli-mint.cancel/v1", "request_id": asked[0]["request_id"]})
        out, err = waiting.communicate(timeout=LIMIT)
    finally:
        if waiting.poll() is None:
            waiting.kill()
    home.record(program, "command capsule install")
    assert waiting.returncode > 0 and "panicked at" not in err, \
        f"after the owner's no the command says: {said(err or out)}"
    shown = [entry for entry in home.ok("/api/apps/home/summary")["targets"]
             if entry["target"] == name or cid in json.dumps(entry)]
    assert not shown, "Home shows an app that its owner declined"
    opened = home.post("/api/apps/home/launch", {"target": name, "query": {"home_origin": home.origin}})
    assert opened.status != 200 or not opened.json.get("capsule_id"), \
        f"Home opens an app that its owner declined: {opened}"


with Case("CORE-1", "BUS-1", "NS-1", "KIT-2") as case:
    home = case.home().install().start()
    home.enrol()
    _, bundle = home.new_app(title="The first app")
    signed, signature = home.sign(bundle)

    with case.check("CORE-1") as proven:
        home.refused(bundle, signature, "bundle_signature_not_accepted", "bundle_trust_set_empty")
        home.trust_publisher(signed)
        changed = copy(bundle, "changed")
        with (changed / "notes-demo.component.wasm").open("ab") as wasm:
            wasm.write(b"\0")
        home.refused(changed, signature, "bundle_signature_names_another_cid")
        # The unchanged app with its right content ID and its approved publisher, but with the signature this publisher
        # gave to other content. Everything fits except the signature, so only checking it can refuse this app.
        other = json.loads(home.sign(changed)[1].read_text())
        seal = json.loads(signature.read_text())
        assert other["signer_did"] == seal["signer_did"] and other["cid"] != seal["cid"], "the test's two signatures"
        forged = home.folder / "forged.sig.json"
        forged.write_text(json.dumps(dict(seal, signature=other["signature"])))
        home.refused(bundle, forged, "bundle_signature_not_accepted")
        accepted, cid = home.stage(bundle, signature)
        assert accepted and cid == signed["cid"], f"the signed app was refused: {cid}"
        starts(home, cid, "The first app")
        # The parts an app needs are named by their exact content.
        edit_manifest(copy(bundle, "absent-2"), name="absent-2")
        absent = home.sign(home.folder / "absent-2/bundle")[0]["cid"]
        _, second = home.new_app("second-app", title="The second app")
        folder, seal, expected = app_that_needs(home, second, "needs-part", dict(name="notes-demo", cid=cid))
        accepted, whole = home.stage(folder, seal)
        assert accepted and whole == expected, f"an app whose part is installed was refused: {whole}"
        starts(home, whole, "The second app")
        for name, part, code in (
                ("needs-absent", dict(name="absent-2", cid=absent), "bundle_missing"),
                ("needs-other-name", dict(name="another-app", cid=cid), "bundle_requirement_mismatch"),
                ("needs-unpinned", dict(name="notes-demo"), "bundle_requirement_unpinned")):
            home.refused(*app_that_needs(home, bundle, name, part)[:2], code, at_launch=True)
        # What a person does with the two apps: add them to Home and open them from its launcher.
        # The owner declines the first request, so that the yes afterwards means something.
        if home.has_command("capsule", "install"):
            declined(home, "notes-demo", cid)
        add(home, bundle, cid)
        add(home, folder, whole)
        for name, content, title in (("notes-demo", cid, "The first app"), ("needs-part", whole, "The second app")):
            works(home, home.open_from_launcher(name, content), title)
        # An approved publisher cannot take the name of an app of the release.
        named = copy(bundle, "release-name")
        edit_manifest(named, name="inbox")
        home.refused(named, home.sign(named)[1], "bundle_not_release_row")
        programs_of_providers(case.home("providers").install(edit=with_kubo))
        providers_of_the_second_process(home, "notes-demo")
        home.stop()  # the person's start has one port, and the Browser's Home is to have it
        service, other = ControlService(), case.home("browser")
        try:
            unseen = programs_of_the_browser(other.install(edit=with_browser_host), service)
        finally:
            other.stop()
            service.close()
        home.start()
        proven("only a signed, unchanged app of an approved publisher installs, not under a release app's name; a "
               "person can add it to Home only with the owner's yes and open it from the launcher; the parts it needs "
               "must be there under their exact content and name; and the kubo that ipfs-provider starts, the "
               "Browser's host programs (stand-ins here), and the did-provider and wallet-provider where apps run, are "
               "the signed ones" + (f" ({unseen})" if unseen else ""))

    with case.check("BUS-1") as proven:
        modular = copy(bundle, "modular")
        edit_manifest(modular, bus_contract=None, wit_world_sha256=None, wit_interfaces={
            name: hashlib.sha256((ROOT / "elastos/wit/packages" / folder / "package.wit").read_bytes()).hexdigest()
            for name, folder in PACKAGES.items()})
        accepted, cid = home.install_app(modular)
        launched = home.launch(cid) if accepted else cid
        if not accepted or launched.status != 200:
            raise NotConnected("an app that names its interfaces one by one "
                               + ("installs but cannot start: " if accepted else "is refused: ") + str(launched))
        raise NotConnected("a manifest with wit_interfaces starts, but this app was built for the old single "
                             "interface; the BUS-1 owner adds a really modular app here")

    with case.check("NS-1") as proven:
        name = "service-app"
        home.run("capsule", "init", name)
        folder = home.folder / name
        (folder / "src/lib.rs").write_text(SERVICE_APP.replace("RESOURCE", "localhost://did/get_did")
                                           .replace("OPERATION", "get_did"))
        edit_manifest(folder, asks=[{"resource": "localhost://did/*", "actions": ["execute"]}])
        home.build_app(folder)
        built = folder / "dist/bundle"
        accepted, cid = home.install_app(built)
        assert accepted, f"an app that asks for localhost://did/* is refused at install: {cid}"
        launched = home.launch(cid)
        assert launched.status == 200, f"the app does not start: {launched}"
        screen = home.settle(launched.json["id"], ("refused", "answered"))
        answer = re.search(r"service answered ok (\{.*\})", screen)
        data = json.loads(answer.group(1)) if answer else {}
        found = str(data.get("data", data).get("did"))
        assert re.fullmatch(r"did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}", found), \
            f"the app got no identity from the service by its localhost:// name: {screen}"
        raise NotConnected("the call works; the NS-1 owner adds the old names and the refusals here")

    with case.check("KIT-2"):
        if not (bundle / "record.json").exists() and b"elastos.module.v1" not in \
                (bundle / "notes-demo.component.wasm").read_bytes():
            raise NotConnected("the built and signed app carries no module record, so Home has none to check")
        raise NotConnected("the app carries a module record; the KIT-2 owner adds a good one that installs and one "
                           "whose signature is wrong and is refused for exactly that")
