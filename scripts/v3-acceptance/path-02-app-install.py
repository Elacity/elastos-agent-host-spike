"""Path 2: app install and admission (CORE-1, BUS-1, NS-1, KIT-2). app_interfaces.py says what BUS-1 promises."""
import contextlib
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
from unittest import mock

import app_interfaces
import app_parts
import local_names
import native_programs
import v3home
from v3home import (LIMIT, PERSON, ROOT, Case, NoResult, Outside, edit_manifest, let_macos_check, said, script, sha,
                    stand_in_kubo)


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
BROWSER_ANSWERS = {
    "browser-vm-engine-supervisor": [{"schema": "elastos.browser.vm-engine-prewarm/v1", "ok": True,
                                      "network_mode": "runtime_net_only", "direct_network": False}],
    "browser-vz-engine-supervisor": [{"schema": "elastos.browser.vm-host-capabilities/v1", "available": True}]}
# A stand-in for each of Browser's programs, compiled, because Home starts no script as a helper. Where its box lets it
# write nothing, as when Home only asks about this computer, it writes no note and answers all the same.
BROWSER_PROGRAM = r"""
#include <stdio.h>
int main(int count, char **words) {
  FILE *notes = fopen(NOTES, "a");
  if (notes) {
    fprintf(notes, "%s ", NAME);
    for (int n = 1; n < count; n++) fprintf(notes, n > 1 ? " %s" : "%s", words[n]);
    fprintf(notes, "\n");
    fclose(notes);
  }
  return fputs(ANSWERS, stdout) < 0;
}
"""
BROWSER_NAMES = {"ELASTOS_BROWSER_VM_CONTROL_LAUNCHER": "browser-vz-engine-supervisor",
                 "ELASTOS_BROWSER_VM_TURN_PROGRAM": "turnserver", "ELASTOS_BROWSER_VM_PYTHON": "python3",
                 "ELASTOS_DEBUGFS_BIN": "debugfs"}
BROWSER_STARTS, BROWSER_SKIPPED = "browser-engine-adapter capsule from", "Skipping browser-engine-adapter"
BROWSER_FILE = "is missing or differs from its signed release digest"
BESIDE = "lib/part-of-the-program"  # in each of Browser's tools that comes in an archive
BROWSER_LINK = "does not lead to the program of this Home's release"
BROWSER_SETTING = "is not one this Home's release accepts"
BROWSER_MISSING = "is missing"
CHANGED = "A part of Home was changed or is damaged: {name}. "
WHAT_NEXT = "Close Home, run `elastos setup"
UNAPPROVED = "Nobody on this Home has approved this app's publisher (key {did})."
SECOND = {"did-provider": "did-provider capsule from", "wallet-provider": "wallet-provider v2 capsule from"}
SERVER = "elastos/crates/elastos-server/src/"
SAID_IN = {CHECKSUM: SERVER + "setup.rs", RECORD.split(": ", 1)[1]: SERVER + "bundle_admission.rs",
           EXECUTABLE: "elastos/crates/elastos-runtime/src/provider/checked_executable.rs",
           **{words: SERVER + "changed_part.rs" for words in (CHANGED, WHAT_NEXT)}, UNAPPROVED: SERVER + "ask_publisher.rs",
           **{words: SERVER + "setup/browser_config.rs" for words in
              (BROWSER_FILE, BROWSER_LINK, BROWSER_SETTING, BROWSER_MISSING)},
           **{words: SERVER + "server_infra.rs" for words in (BROWSER_STARTS, BROWSER_SKIPPED)},
           **{words + " {}": SERVER + "server_infra.rs" for words in SECOND.values()},
           **{f"Skipping {name}: {{}}": SERVER + "server_infra.rs" for name in SECOND}}


def refusal(name, file):
    """The words of Home's own check for this changed file. Any other way to end, such as a crash, is no refusal."""
    return rf"installed component '{name}' at .* {CHECKSUM}" if file.startswith("bin/") else rf"{RECORD} {name}:"


def with_kubo(home):
    """Put a stand-in kubo into the release, in the shape of the shipped one."""
    capsule, binary, key = home.data / "capsules/kubo", home.data / "bin/kubo", home.platform_key()
    capsule.mkdir(parents=True)
    stand_in_kubo(binary, "signed")
    shutil.copy(binary, capsule / "ipfs")
    (capsule / "capsule.json").write_text(json.dumps({
        "schema": "elastos.capsule/v1", "name": "kubo", "version": "0.1.0", "role": "content", "type": "data",
        "projections": ["content"], "entrypoint": "ipfs", "requires": []}))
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
    ran, planted = home.data / "ipfs-repo/kubo-ran", home.folder / "planted-kubo"
    ran.unlink(missing_ok=True)
    stand_in_kubo(planted, "planted")
    program = home.installed()

    def noted():
        return ran.read_text() if ran.is_file() else ""
    with (home.folder / "provider.log").open("w") as log:
        provider = subprocess.Popen([str(home.elastos), "run", "ipfs-provider"], stdin=subprocess.DEVNULL, stdout=log,
                                    stderr=log, env=dict(home.env, ELASTOS_IPFS_KUBO_PATH=str(planted)),
                                    cwd=home.folder, start_new_session=True)
        with open(os.path.join(os.environ["V3_WORK"], "sessions"), "a") as sessions:  # what the runner must stop
            sessions.write(f"{provider.pid}\n")
        try:
            if not home.until(lambda: "kubo daemon" in noted() or provider.poll() is not None, 120):
                words = said((home.folder / "provider.log").read_text(errors="replace"))
                raise NoResult(f"ipfs-provider neither started kubo's daemon nor ended: {noted()!r}; {words}")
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
    return noted(), ended, (home.folder / "provider.log").read_text(errors="replace")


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
    """Put Browser into the release, with stand-ins for every program that the release lists for its host and for its
    image, in the shape of the shipped ones. Each program writes down that it ran and answers what the real one would.
    A system without an Engine has no such rows, so it gets those of the other Linux: nothing may start there."""
    key, raw_cid = home.platform_key(), script("holder-canary-fixture").raw_cid
    shipped = json.loads((ROOT / "components.json").read_text())
    manifest = json.loads((home.data / "components.json").read_text())
    manifest["external"]["browser"] = shipped["external"]["browser"]

    def digest(content):
        return hashlib.sha256(content).hexdigest()

    def row(name, path, content, **more):
        manifest["external"][name] = {"platforms": {key: {
            "release_path": f"{name}.tar.gz", "install_path": path, "size": len(content),
            "checksum": "sha256:" + digest(content), "cid": raw_cid(hashlib.sha256(content).digest()), **more}}}

    def program(name, path):
        path.parent.mkdir(parents=True, exist_ok=True)
        answers = "".join(json.dumps(line) + "\n" for line in BROWSER_ANSWERS.get(name, ()))
        words = {"NAME": name, "NOTES": str(home.folder / "browser-ran"), "ANSWERS": answers}
        subprocess.run(["cc", "-x", "c", "-o", str(path), *(f"-D{word}={json.dumps(text)}" for word, text in
                                                            words.items()), "-"],
                       input=BROWSER_PROGRAM, text=True, check=True)
        path.chmod(0o755)
        let_macos_check(path)
        return path.read_bytes()
    listed = {}
    for name in shipped["profiles"]["browser-host"]["components"]:
        entry = shipped["external"][name]
        listed[name] = entry["platforms"].get("linux-arm64" if key == "linux-amd64" else key)
        if not listed[name]:
            continue  # another system's program
        place, binary = listed[name].get("install_path") or entry["install_path"], listed[name].get("binary_path")
        if not binary:
            row(name, place, program(name, home.data / place))
            continue
        own = home.data / place / binary
        content = program(name, own)
        (home.data / "bin" / name).symlink_to(own)
        archive, part = f"the archive {name} came in".encode(), home.data / place / BESIDE
        part.parent.mkdir(parents=True, exist_ok=True)
        part.write_bytes(b"what the program loads")
        files = json.dumps({"schema": "elastos.content.object.manifest/v1", "kind": "capsule", "files": [
            {"path": path, "sha256": digest(data), "size": len(data)}
            for path, data in ((binary, content), (BESIDE, part.read_bytes()))]}).encode()
        (home.data / place / "_elastos_object.json").write_bytes(files)
        row(name, place, archive, extract_path=listed[name]["extract_path"], binary_path=binary,
            executable_checksum="sha256:" + digest(content), files_checksum="sha256:" + digest(files))
        (home.data / place / ".elastos-cid").write_text(raw_cid(hashlib.sha256(archive).digest()) + "\n")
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
            "image_cid": raw_cid(bytes.fromhex(parts["rootfs.ext4"]["sha256"])),
            "kernel": {"path": "vmlinux", **parts["vmlinux"]}, "initrd": {"path": "initrd", **parts["initrd"]}})
    manifest["profiles"] = {"browser-host": {"components": [name for name in listed if listed[name]]}}
    (home.data / "components.json").write_text(json.dumps(manifest, sort_keys=True) + "\n")


def browser_programs(home):
    """{name: (its file, whether it came in an archive)} of Browser's host programs, from this Home's own list."""
    manifest, found = json.loads((home.data / "components.json").read_text()), {}
    for name in manifest["profiles"]["browser-host"]["components"]:
        row = manifest["external"][name]["platforms"][home.platform_key()]
        found[name] = home.data / row["install_path"] / row.get("binary_path", ""), "binary_path" in row
    return found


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
            with caller, contextlib.suppress(OSError):  # whoever asked has gone
                line = caller.recv(65536).decode(errors="replace").split("\r\n")[0]
                if not line:
                    continue  # the adapter only looks whether somebody is there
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


def person_start_refused(home, component, not_fetched=False):
    """A person's start compares the installed parts with the signed release before Home runs, so it notices a changed
    one first. Home wants the signed one again, this release has no place to fetch it from, and Home does not start.
    A part that not every Home has is not fetched. With `not_fetched` Home may refuse that one without wanting it again,
    but then it says first which part it is and what to do.
    Returns which of the Browser's programs ran all the same, and what Home said."""
    ran = home.folder / "browser-ran"
    home.stop()
    ran.write_text("")
    own = home.folder / "home.log"
    before = own.stat().st_size if own.is_file() else 0
    try:
        home.start()
    except AssertionError as ended:
        assert "Home stopped while starting" in str(ended), ended
    else:
        raise AssertionError(f"a person's start started Home although {component} was changed")
    words = own.read_bytes()[before:].decode(errors="replace")
    assert home.process.returncode > 0 and "panicked at" not in words, f"Home did not end in order: {said(words)}"
    # By name, and no other part: so it was this change that Home noticed.
    wanted = set(re.findall(r"Download of (\S+) failed", words))
    first = re.search(r"^Error: (.*)$", words, re.M)
    differs = not_fetched and not wanted and first and \
        first[1].startswith(CHANGED.format(name=component)) and ("ask for help at" in first[1] or WHAT_NEXT in first[1])
    assert wanted == {component} or differs, f"Home wanted {wanted or 'nothing'} again, not {component}: {said(words)}"
    left = home.children()
    assert not left, f"programs of a Home that did not start: {left}"
    home.stop()
    return ran.read_text(), words


def open_browser(home, page):
    """What Browser's page, which is open already, gets when a person opens an address."""
    return home.app("/api/apps/browser/open", {
        "url": "https://example.com/", "display_mode": "webrtc_remote_display",
        "guarantee_level": "mechanism_microvm"}, token=page)


def constant(file, name):
    """The English text of a constant of the product. A sentence stands in words/, and the source names its key."""
    source = (ROOT / SERVER / file).read_text()
    found = re.search(rf'const {name}: &str =\s*(say!\(\s*)?"([^"]+)"', source)
    if not found:
        raise NoResult(f"the text {name} is not where this test looks for it, in {file}")
    if not found[1]:
        return found[2]
    area = json.loads((ROOT / "words/en" / f"{found[2].partition('.')[0]}.json").read_text())
    return area[found[2]]


def allow_browser(home, page):
    """The owner allows Browser to open websites, in Inbox and with the passkey."""
    asked = open_browser(home, page)
    assert asked.status == 403, f"Browser opens an address before the owner allowed it: {asked}"
    wish = json.loads((home.data / "browser-internet.json").read_text())
    text, resource = (constant("api/gateway_browser_internet.rs", name) for name in ("CONSENT_TEXT", "RESOURCE"))
    inbox = home.open_app("inbox")
    proof = home.step_up("browser.internet.grant", {
        "resource": resource, "text": text, "request_id": wish["request_id"],
        "expires_at": wish["expires_at"]}, inbox)
    answer = home.app("/api/apps/inbox/actions", {"action_id": f"browser-internet-allow:{wish['request_id']}",
                                                  "step_up_token": proof}, token=inbox)
    assert answer.status == 200, f"the owner's yes to Browser is refused: {answer}"


def programs_of_the_browser(home, service):
    """Browser's adapter starts, makes its supervisor run and is asked anything only with the host programs of the
    release. Returns what this system could not show."""
    programs = browser_programs(home)
    listed = json.loads((home.data / "components.json").read_text())["external"]
    beside = {name: home.data / listed[name]["platforms"][home.platform_key()]["install_path"] / BESIDE
              for name, (_, from_archive) in programs.items() if from_archive}
    supervisor, link = home.data / "bin/browser-vm-engine-supervisor", home.data / "bin/node"
    planted = home.folder / "planted-node"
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
    node = programs["node"][0]

    def starts_with(when):
        started, ran, words = browser_start(home)
        assert started and "browser-vm-engine-supervisor" in ran, \
            f"{when} Browser's adapter did not start: {said(words)}"

    def refuses(what, reason, component=None):
        if PERSON and component:
            ran, words = person_start_refused(home, component)
            assert not ran, f"with {what} a Browser program ran: {ran}"
            return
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

    def is_not_asked(what, component=None):
        service.asked.clear()
        before = home.log.stat().st_size
        ran = ran_for_the_engine()
        answer = open_browser(home, page)
        with home.log.open("rb") as own:
            own.seek(before)
            told = own.read().decode(errors="replace")
        if component:  # Home first wants the signed one again, and this release has no place to fetch it from
            assert answer.status >= 400 and re.search(
                rf"Download of {component} failed|{component} {BROWSER_FILE}|{refusal(component, 'bin/')}", told), \
                f"with {what} Browser is not refused for {component}: {answer}; {said(told)}"
        else:
            assert answer.status >= 400 and answer.json.get("reason") == "artifact_invalid", \
                f"with {what} Browser does not say that it needs repair: {answer}"
        assert not service.asked and ran_for_the_engine() == ran, \
            f"with {what} the running Engine was asked: {service.asked}, or ran {ran_for_the_engine()}"
    # On Linux Home first says that Browser needs KVM.
    can_ask = home.platform_key() == "darwin-arm64" or os.access("/dev/kvm", os.R_OK | os.W_OK)
    if can_ask:
        is_asked("with the files of the release")
    kept = selection.read_bytes()
    for what, content in (("an emptied selection", b'{"adapters": []}'), ("no selection", None)):
        selection.unlink()
        if content is not None:
            selection.write_bytes(content)
        if can_ask or content is not None:
            is_not_asked(what)
        selection.write_bytes(kept)
        selection.chmod(0o600)
    if can_ask:
        is_asked("after the selection was put back")
        parts = [(name, file) for name, (file, _) in programs.items()] + list(beside.items())
        for name, file in parts:  # beside the Engine that runs
            put_back = changed_file(file)
            try:
                is_not_asked(f"a changed {file.name} of {name}", component=name)
            finally:
                put_back()
            is_asked(f"after {name} was put back")
    for name, (file, from_archive) in programs.items():
        put_back = changed_file(file)
        try:
            # A person's start compares a program that is its component's one file. For one that came in an archive
            # Home starts, and the adapter's own check has to refuse it.
            refuses(f"a changed {name}", f"{name} {BROWSER_FILE}", component=None if from_archive else name)
        finally:
            put_back()
    # What came in the archive beside a tool is compared too, already at the start.
    put_back = changed_file(beside["python3"])
    try:
        refuses("a changed file beside python3", f"python3 {BROWSER_FILE}: {BESIDE} was changed")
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
    if home.platform_key() != "linux-arm64":
        return ""
    # The same Home on a computer without KVM: Browser says what it needs, and Home asks its Engine nothing.
    home.start = without_kvm(home)
    starts_with("without KVM")
    needs = constant("setup/browser_linux.rs", "KVM_MESSAGE")
    service.asked.clear()
    ran, answer = ran_for_the_engine(), open_browser(home, page)
    assert answer.status == 409 and answer.json.get("message") == needs, \
        f"without KVM Browser does not say that it needs it: {answer}"
    assert not service.asked and ran_for_the_engine() == ran, \
        f"without KVM the Engine was asked: {service.asked}, or ran {ran_for_the_engine()}"
    for name, (file, from_archive) in programs.items():
        put_back = changed_file(file)
        try:
            refuses(f"no KVM and a changed {name}", f"{name} {BROWSER_FILE}",
                    component=None if from_archive else name)
        finally:
            put_back()
    if not can_ask:
        raise Outside("kvm", "this computer has no KVM, so nobody can see here that a running Browser Engine is asked only "
                             "with the signed programs")
    return ""


def without_kvm(home):
    """home.start, but Home runs as on a computer without KVM: for it and what it starts, /dev/kvm is a plain file."""
    if not os.path.exists("/dev/kvm"):
        return home.start
    plain, start, popen = home.folder / "no-kvm", home.start, subprocess.Popen
    plain.write_text("")
    within = ["unshare", "--user", "--map-root-user", "--mount", "sh", "-c",
              f'mount --bind "$0" /dev/kvm && exec unshare --user --map-user={os.getuid()} '
              f'--map-group={os.getgid()} "$@"', str(plain)]
    tried = subprocess.run([*within, "sh", "-c", "test ! -c /dev/kvm && id -u"], capture_output=True, text=True)
    if tried.returncode or tried.stdout.strip() != str(os.getuid()):
        raise Outside("tool", f"this computer cannot run a program without its KVM: {said(tried.stderr or tried.stdout)}")

    def in_front(command, *more, **options):  # each of these programs becomes the next one, so Home keeps its process
        return popen([*within, *command] if command[0] == str(home.elastos) else command, *more, **options)

    def started(*more, **options):
        with mock.patch.object(subprocess, "Popen", in_front):
            return start(*more, **options)
    return started


def second_process(home, app, file=None):
    """Start Home and open an app from its launcher: (which of the two providers started in the Runtime process that
    runs apps, by its own log; whether the app opened; that log; what Home's log says since this start). `file` of
    Home's folder changes after Home has started and before the app opens: a person's start checks and repairs the
    release first, so a file that changed earlier would never reach the process that runs apps."""
    log = home.data / "logs/runtime.log"
    home.stop()
    log.write_text("")
    before = home.log.stat().st_size
    home.start()
    put_back = changed_file(home.data / file) if file else lambda: None
    try:
        return opened_with(home, app, log, before)
    finally:
        put_back()


def opened_with(home, app, log, before):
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
            started, opened, runtime, own = second_process(home, app, file)
            assert name not in started, f"{name} started although {file} was changed"
            assert "panicked at" not in runtime + own, f"with a changed {file} a program crashed: {said(runtime + own)}"
            # The refusal must come from the process that runs apps, or from Home when it did not start that process.
            told = re.search(rf"Skipping {name}: {refusal(name, file)}", runtime) if opened else \
                re.search(rf"could not start the installed app.*{refusal(name, file)}", own)
            assert told, f"{name} did not start, but not because {file} was refused: {said(runtime)}; {said(own)}"
            assert not opened or started == set(SECOND) - {name}, f"a changed {file} also stopped the other provider"
    both_start("after the files were put back")


# A program whose refusal has other words.
PROGRAM_REFUSALS = {"kubo": KUBO_REFUSALS["bin/kubo"]}


def an_app_from_the_launcher(home):
    """An owner of a new Home adds an app and opens it."""
    _, bundle = home.new_app(title="The first app")
    accepted, cid = home.install_app(bundle)
    assert accepted, f"the signed app was refused: {cid}"
    add(home, bundle, cid)
    works(home, home.open_from_launcher("notes-demo", cid), "The first app")


def app_that_needs(home, bundle, name, part):
    """The app again under another name, signed, with one part it needs: (folder, signature file, its cid)."""
    folder = copy(bundle, name)
    edit_manifest(folder, name=name, requires=[dict(part, kind="capsule")])
    signed, seal = home.sign(folder)
    return folder, seal, signed["cid"]


def nobody_approved(home, bundle, signature, signed):
    """An app whose publisher nobody approved stays out, whoever runs the command. Home then asks its owner about this
    publisher and this app, and nobody else."""
    asked, did = "/api/home/publisher-trust/waiting", signed["signer_did"]
    assert not home.ok(asked, {})["requests"], "a new Home already asks its owner about a publisher"
    accepted, why = home.stage(bundle, signature)
    assert not accepted, "an app whose publisher nobody approved was let in"
    assert UNAPPROVED.format(did=signed["fingerprint"]) in why, f"refused, but not because nobody approved the publisher {did}: {why}"
    waiting = [(row["did"], row["app_name"]) for row in home.ok(asked, {})["requests"]]
    assert waiting == [(did, "notes-demo")], f"Home asks its owner about another publisher or app: {waiting}"
    started = home.launch(signed["cid"])
    assert started.status != 200, "an app that was refused at the install starts"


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
        asked[:] = home.ok(base + "waiting", {"schema": "elastos.home.cli-mint.waiting/v1", "shows_changes": True})["requests"]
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
        nobody_approved(home, bundle, signature, signed)
        home.trust_publisher(signed)
        changed = copy(bundle, "changed")
        with (changed / "notes-demo.component.wasm").open("ab") as wasm:
            wasm.write(b"\0")
        home.refused(changed, signature, "bundle_signature_names_another_cid")
        # The unchanged app with its right content ID and its approved publisher, but with the signature this publisher
        # gave to other content. Everything fits except the signature, so only checking it can refuse this app.
        # `sign-bundle` signs no app whose program was changed after its build, so the other content is another text.
        renamed = copy(bundle, "renamed")
        edit_manifest(renamed, description="The same app with another description")
        other = json.loads(home.sign(renamed)[1].read_text())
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
        home.stop()  # the person's start has one port, and the next Homes are to have it
        started, checked = native_programs.prove(
            case.home("native").install(edit=native_programs.whole), an_app_from_the_launcher, changed_file,
            person_start_refused, lambda name: PROGRAM_REFUSALS.get(name) or refusal(name, "bin/"),
            EXECUTABLE)
        service, other = ControlService(), case.home("browser")
        try:
            with mock.patch.object(v3home, "PAGES", (*v3home.PAGES, "browser")):  # the app itself, as the release packs it
                other.install(edit=with_browser_host)
            unseen = programs_of_the_browser(other, service)
        finally:
            other.stop()
            service.close()
        home.start()
        proven("only a signed, unchanged app of an approved publisher installs, not under a release app's name; a "
               "person can add it to Home only with the owner's yes and open it from the launcher; the parts it needs "
               "must be there under their exact content and name; each native program of this Home's release list is "
               f"refused by its name when it was changed ({len(started)} seen running and {len(checked)} not), and so "
               "are every host program of Browser and the files that came with it (stand-ins here), also beside a "
               "running Engine"
               + (f" ({unseen})" if unseen else ""))

    with case.check("BUS-1") as proven:
        case.stop_earlier()  # also one that CORE-1 left running when it ended early
        home = case.home("interfaces").install().start()
        home.enrol()
        app_interfaces.prove(home, add, works, proven)

    with case.check("NS-1") as proven:
        case.stop_earlier()
        home = case.home("names")
        pages = v3home.PAGES if home.platform_key() == "linux-amd64" else (*v3home.PAGES, "browser")
        with mock.patch.object(v3home, "PAGES", pages):
            home.install()
        home.start()
        home.enrol()
        local_names.prove(case, home, proven)

    with case.check("KIT-2") as proven:
        if not home.process:  # NS-1 ended early, while its other Home had the port
            case.stop_earlier()
            home.start(port=home.port)
        app_parts.prove(home, proven)
