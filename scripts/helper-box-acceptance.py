#!/usr/bin/env python3
"""Start the built `elastos` with real helper programs and look at each one.

usage: helper-box-acceptance.py ELASTOS_BINARY HELPER_DIRECTORY
       helper-box-acceptance.py --running PID DATA_DIRECTORY

--running only looks: it checks every helper of an installed Home that is
already in use. The installed journey calls it after a person has signed in.

Each run uses a new private Home installed from a release that this script signs
with a throwaway publisher key:

1. Every helper that Home starts must be running inside a box, and the box must
   refuse that Home's device key. The same Home, now used, is then started again
   as a gateway, the process that serves a person's Home.
2. The same program runs where a box cannot be made. Home stays up and no helper
   may start.
3. Each helper is a stand-in that reports what its box allows. The identity
   folder must stay closed to it.
4. Each helper is a script, or differs from the signed release. None starts.

The program is the ordinary build: this script sets no test switch in it.
"""
import base64
import ctypes
import functools
import hashlib
import importlib.util
import json
import os
import pathlib
import platform
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
MAC = sys.platform == "darwin"
# Helpers an ordinary Home starts by itself from these binaries. Browser has an Engine for ARM64 only, so elsewhere
# Home leaves Browser's helper alone.
BROWSER = "browser-engine-adapter"
WITHOUT_ENGINE = platform.machine() not in ("arm64", "aarch64")
REQUIRED = [
    *([] if WITHOUT_ENGINE else [BROWSER]),
    "content-block-graph-provider",
    "exit-provider",
    "ipfs-provider",
    "net-provider",
    "webspace-provider",
]
START_SECONDS = 180

# A native program that speaks just enough of the helper protocol to be started
# and to say what it could do. It never reports what it read.
STAND_IN = r"""
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <unistd.h>
static const char *said(int worked) {
  return worked ? "OPEN" : errno == ENOENT ? "missing" : "denied";
}
int main(void) {
  char line[65536], byte;
  if (!fgets(line, sizeof line, stdin)) return 1;
  int file = open(KEY, O_RDONLY);
  const char *reads = said(file >= 0 && read(file, &byte, 1) == 1);
  DIR *folder = opendir(FOLDER);
  const char *lists = said(folder && readdir(folder));
  const char *writes = said(open(KEY, O_WRONLY) >= 0);
  const char *links = said(link(KEY, FOLDER "/stand-in") == 0);
  printf("{\"status\":\"error\",\"code\":\"stand_in\",\"message\":\""
         "stand-in " NAME ": read=%s list=%s write=%s link=%s\"}\n",
         reads, lists, writes, links);
  fflush(stdout);
  return 0;
}
"""


def fail(message, home=None):
    print(f"FAIL: {message}", file=sys.stderr)
    if home is not None:
        print(home.log()[-6000:], file=sys.stderr)
    raise SystemExit(1)


def sha256(path):
    return hashlib.sha256(pathlib.Path(path).read_bytes()).hexdigest()


class ThrowawayPublisher:
    """Ed25519 (RFC 8032) with a key that lives only in this process.

    The arithmetic is not constant time. It must never hold a real key.
    """

    P = 2**255 - 19
    L = 2**252 + 27742317777372353535851937790883648493
    D = -121665 * pow(121666, P - 2, P) % P

    def __init__(self):
        digest = hashlib.sha512(os.urandom(32)).digest()
        self.scalar = (int.from_bytes(digest[:32], "little") & ((1 << 254) - 8)) | (1 << 254)
        self.prefix = digest[32:]
        y = 4 * pow(5, self.P - 2, self.P) % self.P
        x2 = (y * y - 1) * pow(self.D * y * y + 1, self.P - 2, self.P) % self.P
        x = pow(x2, (self.P + 3) // 8, self.P)
        if (x * x - x2) % self.P:
            x = x * pow(2, (self.P - 1) // 4, self.P) % self.P
        self.base = (self.P - x if x & 1 else x, y)
        self.public = self.pack(self.times(self.base, self.scalar))

    def add(self, a, b):
        cross = self.D * a[0] * b[0] * a[1] * b[1] % self.P
        x = (a[0] * b[1] + b[0] * a[1]) * pow(1 + cross, self.P - 2, self.P)
        y = (a[1] * b[1] + a[0] * b[0]) * pow(1 - cross, self.P - 2, self.P)
        return x % self.P, y % self.P

    def times(self, point, count):
        total = (0, 1)
        while count:
            if count & 1:
                total = self.add(total, point)
            point, count = self.add(point, point), count >> 1
        return total

    @staticmethod
    def pack(point):
        return (point[1] | (point[0] & 1) << 255).to_bytes(32, "little")

    def sign(self, message):
        number = lambda data: int.from_bytes(hashlib.sha512(data).digest(), "little")
        nonce = number(self.prefix + message) % self.L
        commit = self.pack(self.times(self.base, nonce))
        answer = (nonce + number(commit + self.public + message) * self.scalar) % self.L
        return commit + answer.to_bytes(32, "little")

    def did(self):
        alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
        value, text = int.from_bytes(b"\xed\x01" + self.public, "big"), ""
        while value:
            value, digit = divmod(value, 58)
            text = alphabet[digit] + text
        return "did:key:z" + text

    def envelope(self, domain, payload):
        body = compact(payload)
        signature = self.sign(hashlib.sha256(domain.encode() + b"\0" + body).digest())
        return compact({"payload": payload, "signature": signature.hex(), "signer_did": self.did()})


def compact(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def raw_cid(data):
    digest = b"\x01\x55\x12\x20" + hashlib.sha256(data).digest()
    return "b" + base64.b32encode(digest).decode().lower().rstrip("=")


def descriptor(data):
    return {"cid": raw_cid(data), "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)}


@functools.lru_cache(maxsize=None)
def records():
    """The maker of signed capsule records that all test releases share, and the program it computes them with."""
    spec = importlib.util.spec_from_file_location("fixture_records", ROOT / "scripts/release-fixture-records.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module, module.bundle_helper()


def data_folder(root):
    return pathlib.Path(root).resolve() / "home" / (
        "Library/Application Support/elastos" if MAC else ".local/share/elastos"
    )


class Home:
    def __init__(self, root, binary, helpers, prefix=(), preexec=None, swapped=None):
        self.root = pathlib.Path(root).resolve()
        home = self.root / "home"
        (home / ".local/bin").mkdir(parents=True)
        self.binary = home / ".local/bin/elastos"
        self.binary.write_bytes(binary.read_bytes())
        self.binary.chmod(0o755)
        self.data = data_folder(self.root)
        for folder in ("bin", "storage"):
            (self.data / folder).mkdir(parents=True)
        self.names = self.install(helpers)
        # Bytes changed after signing, as another program on this computer could.
        for source in swapped.iterdir() if swapped else ():
            (self.data / "bin" / source.name).write_bytes(source.read_bytes())
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            self.address = "127.0.0.1:%d" % probe.getsockname()[1]
        self.environment = {"HOME": str(home), "PATH": "/usr/bin:/bin", "RUST_LOG": "info",
                            "TMPDIR": str(self.root)}
        self.start([*prefix, str(self.binary), "serve", "-a", self.address,
                    "--storage-path", str(self.data / "storage")], "/api/health", preexec)

    def start(self, command, page, preexec=None):
        self.page = page
        self.output = open(self.root / "serve.log", "wb")
        self.process = subprocess.Popen(
            command, env=self.environment, stdin=subprocess.DEVNULL, stdout=self.output,
            stderr=self.output, start_new_session=True, preexec_fn=preexec,
        )

    def start_gateway(self):
        self.start([str(self.binary), "gateway", "--addr", self.address], "/")

    def install(self, helpers):
        catalogue = json.loads((ROOT / "components.json").read_text())["external"]
        machine = {"arm64": "arm64", "aarch64": "arm64", "x86_64": "amd64"}[platform.machine()]
        selected = f"{'darwin' if MAC else 'linux'}-{machine}"
        rows, names = {}, {}
        for source in sorted(helpers.iterdir()):
            if source.name not in catalogue or source.name == "kubo" or not source.is_file():
                continue
            target = self.data / "bin" / source.name
            target.write_bytes(source.read_bytes())
            target.chmod(0o755)
            row = dict(catalogue[source.name])
            row["platforms"] = {selected: {
                "install_path": f"bin/{source.name}", "release_path": source.name,
            }}
            rows[source.name] = row
            names[sha256(target)] = source.name
        rows["kubo"] = self.storage_engine(selected)
        (self.data / "components.json").write_bytes(compact({
            "schema": "elastos.components/v1", "external": rows, "capsules": {}, "profiles": {}}))
        maker, bundle_cid = records()
        manifest = maker.installed(self.data, selected, bundle_cid)  # writes each file's checksum, size and CIDs
        self.publish(manifest, f"{'aarch64' if machine == 'arm64' else 'x86_64'}-"
                               f"{'darwin' if MAC else 'linux'}")
        return names

    def storage_engine(self, selected):
        """Home starts its storage helper only from a release that has the storage engine too. Nothing here asks for
        its work, so this one ends at once. The row has the shape of the shipped one."""
        program, folder = self.data / "bin/kubo", self.data / "capsules/kubo"
        subprocess.run(["cc", "-x", "c", "-o", str(program), "-"], input="int main(void) { return 1; }",
                       text=True, check=True)
        program.chmod(0o755)
        folder.mkdir(parents=True)
        (folder / "ipfs").write_bytes(program.read_bytes())
        (folder / "ipfs").chmod(0o755)
        (folder / "capsule.json").write_bytes(compact({
            "schema": "elastos.capsule/v1", "name": "kubo", "version": "0.1.0", "role": "content", "type": "data",
            "projections": ["content"], "entrypoint": "ipfs", "requires": []}))
        engine = descriptor(program.read_bytes())
        row = {"release_path": "kubo.tar.gz", "extract_path": "kubo/ipfs", "install_path": "bin/kubo",
               "checksum": f"sha256:{engine['sha256']}", "size": engine["size"], "cid": engine["cid"]}
        return {"platforms": {selected: row}, "capsule_metadata": {
            "role": "content", "type": "data", "install_path": "capsules/kubo",
            "platforms": {selected: {**row, "extract_path": "kubo", "install_path": "capsules/kubo"}}}}

    def publish(self, manifest, release_platform):
        """Leave what an installer leaves: a signed release with a record of each program, and its trusted source."""
        publisher, version = ThrowawayPublisher(), "0.0.1"
        about = {"version": version, "channel": "stable"}
        components = (self.data / "components.json").read_bytes()
        signed = records()[0].release_fields(
            manifest, version, lambda payload, domain: json.loads(publisher.envelope(domain, payload)))
        release = publisher.envelope("elastos.release.v1", {
            "schema": "elastos.release/v1", **about, **signed,
            "platforms": {release_platform: {
                "binary": descriptor(self.binary.read_bytes()),
                "components": descriptor(components),
            }},
        })
        head = publisher.envelope("elastos.release.head.v1", {
            "schema": "elastos.release.head/v1", **about,
            "latest_release_cid": raw_cid(release),
            "release_sha256": hashlib.sha256(release).hexdigest(),
        })
        folder = self.data / "ElastOS/SystemServices/Publisher"
        folder.mkdir(parents=True)
        for path, data in [
            (folder / "release.json", release),
            (folder / "release-head.json", head),
            (self.data / "sources.json", compact({
                "schema": "elastos.trusted-sources/v1", "default_source": "acceptance",
                "sources": [{
                    "name": "acceptance", "publisher_dids": [publisher.did()],
                    "channel": "stable", "installed_version": version,
                    "install_path": str(self.binary), "head_cid": raw_cid(head),
                }],
            })),
        ]:
            path.write_bytes(data)
            path.chmod(0o600)

    def log(self):
        return (self.root / "serve.log").read_text(errors="replace")

    def answers(self):
        try:
            with urllib.request.urlopen(f"http://{self.address}{self.page}", timeout=2) as reply:
                return reply.status == 200
        except (OSError, urllib.error.URLError):
            return False

    def helpers(self):
        """Name each running program by its bytes; None is an unknown program."""
        own, running = sha256(self.binary), {}
        for pid in descendants(self.process.pid):
            digest = program_digest(pid)
            if digest is None or digest == own:
                continue
            running[pid] = self.names.get(digest)
        return running

    def stop(self):
        try:
            os.killpg(self.process.pid, signal.SIGTERM)
            self.process.wait(20)
        except (ProcessLookupError, subprocess.TimeoutExpired):
            pass
        try:
            os.killpg(self.process.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
        self.process.wait()
        self.output.close()


def descendants(root):
    table = subprocess.run(["/bin/ps", "-axo", "pid=,ppid="], capture_output=True, text=True,
                           check=True).stdout
    children = {}
    for line in table.splitlines():
        pid, parent = map(int, line.split())
        children.setdefault(parent, []).append(pid)
    found, queue = [], [root]
    while queue:
        for pid in children.get(queue.pop(), []):
            found.append(pid)
            queue.append(pid)
    return found


def program_digest(pid):
    """The digest of the file a process runs, or None once it has exited."""
    if MAC:
        buffer = ctypes.create_string_buffer(4096)
        if ctypes.CDLL("/usr/lib/libproc.dylib").proc_pidpath(pid, buffer, 4096) <= 0:
            return None
        path = os.fsdecode(buffer.value)
    else:
        path = f"/proc/{pid}/exe"
    try:
        return sha256(path)
    except OSError:
        return None


def mac_denies(check, pid, operation, path):
    # 1 selects a path filter. arm64 passes variadic arguments on the stack, so
    # fill the five remaining registers first.
    registers = [ctypes.c_long(0)] * (5 if platform.machine() == "arm64" else 0)
    return check(ctypes.c_int(pid), operation, ctypes.c_int(1), *registers,
                 ctypes.c_char_p(os.fsencode(path))) == 1


def box_problem(pid, key):
    """Why this process is not safely boxed, or None."""
    if MAC:
        check = ctypes.CDLL("/usr/lib/libSystem.dylib").sandbox_check
        if check(ctypes.c_int(pid), None, ctypes.c_int(0)) != 1:
            return "is not in a box"
        for operation in (b"file-read-data", b"file-write-data", b"file-write-unlink"):
            if not mac_denies(check, pid, operation, key):
                return f"may use {operation.decode()} on the device key"
        # The same question must say yes about a file every program needs, or
        # the answers above mean nothing. The file helper's box names people's
        # folders and nothing else, so for it the question is about those.
        if all(mac_denies(check, pid, b"file-read-data", path)
               for path in ("/usr/lib/dyld", key.parent.parent / "Users")):
            return "gives no usable answer about its box"
        return None
    try:
        status = dict(line.split(":\t", 1) for line in
                      pathlib.Path(f"/proc/{pid}/status").read_text().splitlines() if ":\t" in line)
    except OSError:
        return None
    if status["NoNewPrivs"].strip() != "1" or status["Seccomp"].strip() != "2":
        return f"has NoNewPrivs {status['NoNewPrivs']} and Seccomp {status['Seccomp']}"
    return None


def require_boxes(home, how):
    deadline, seen, answered = time.monotonic() + START_SECONDS, {}, False
    while time.monotonic() < deadline:
        if home.process.poll() is not None:
            fail(f"elastos stopped while it was starting ({how})", home)
        seen, answered = home.helpers(), home.answers()
        if answered and set(REQUIRED) <= set(seen.values()):
            break
        time.sleep(0.5)
    if not answered:
        fail(f"Home never answered ({how})", home)
    missing = sorted(set(REQUIRED) - set(seen.values()))
    if missing:
        fail(f"these helpers did not start ({how}): {missing}", home)
    if WITHOUT_ENGINE and BROWSER in seen.values():
        fail(f"Home started {BROWSER}, but Browser has no Engine on this system ({how})", home)
    key = home.data / "identity/device.key"
    if not key.is_file():
        fail("this Home has no device key, so there is nothing to protect", home)
    for pid, name in sorted(seen.items(), key=lambda item: str(item[1])):
        problem = box_problem(pid, key)
        if problem:
            fail(f"{name or 'an unknown program'} (pid {pid}) {problem} ({how})", home)
        print(f"ok: {name or 'child program'} runs in a box and cannot reach the device key ({how})")


def works_in_boxes(root, binary, helpers):
    home = Home(root, binary, helpers)
    try:
        require_boxes(home, "new Home")
        home.stop()
        home.start_gateway()
        require_boxes(home, "used Home, gateway")
    finally:
        home.stop()


def deny_landlock():
    """Make every later Landlock call answer 'not supported', as an old kernel does."""
    libc = ctypes.CDLL(None, use_errno=True)

    class Filter(ctypes.Structure):
        _fields_ = [("code", ctypes.c_ushort), ("jt", ctypes.c_ubyte), ("jf", ctypes.c_ubyte),
                    ("k", ctypes.c_uint)]

    class Program(ctypes.Structure):
        _fields_ = [("len", ctypes.c_ushort), ("filter", ctypes.POINTER(Filter))]

    rules = (Filter * 5)(
        Filter(0x20, 0, 0, 0),            # load the call number
        Filter(0x35, 0, 2, 444),          # below landlock_create_ruleset: allow
        Filter(0x25, 1, 0, 446),          # above landlock_restrict_self: allow
        Filter(0x06, 0, 0, 0x00050000 | 38),  # ENOSYS
        Filter(0x06, 0, 0, 0x7FFF0000),
    )
    program = Program(5, rules)
    if libc.prctl(38, 1, 0, 0, 0) or libc.prctl(22, 2, ctypes.byref(program)):
        os._exit(97)


def refuses_without_a_box(root, binary, helpers):
    # A process already in a box on macOS cannot make another one.
    prefix = ("/usr/bin/sandbox-exec", "-p", "(version 1)(allow default)") if MAC else ()
    home = Home(root, binary, helpers, prefix, None if MAC else deny_landlock)
    try:
        # Helpers start before and just after Home answers.
        started = {}

        def any_started():
            started.update(home.helpers())
            return bool(started)

        wait_until_settled(home, any_started)
        if started:
            fail(f"started without a box: {sorted(map(str, started.values()))}", home)
        if home.process.poll() is not None or not home.answers():
            fail("Home did not stay up beside its refused helpers", home)
        refused = [name for name in REQUIRED if not re.search(
            rf"{name}[^\n]*confinement cannot be applied", home.log())]
        if refused:
            fail(f"no refusal names its cause for: {refused}", home)
        print("ok: with no box available, Home stayed up, no helper started and the log says why")
    finally:
        home.stop()


def one_refused_helper_stops_alone(root, binary, helpers):
    """The box of one helper cannot be made: its folder is a link to somewhere else."""
    home = Home(root, binary, helpers)
    try:
        require_boxes(home, "before one is refused")
        home.stop()
        folder = home.data / "ElastOS/SystemServices/WebSpaces"
        folder.rename(folder.with_name("WebSpaces-moved"))
        folder.symlink_to("WebSpaces-moved")
        home.start_gateway()
        others = set(REQUIRED) - {"webspace-provider"}
        wait_until_settled(home, lambda: home.answers() and others <= set(home.helpers().values()))
        running = set(home.helpers().values())
        if "webspace-provider" in running or not others <= running:
            fail(f"one refused helper changed the others; running: {sorted(map(str, running))}", home)
        if home.process.poll() is not None or not home.answers():
            fail("Home did not stay up beside one refused helper", home)
        if not re.search(r"webspace-provider[^\n]*confinement cannot be applied", home.log()):
            fail("the refusal of one helper does not name its cause", home)
        print("ok: one refused helper did not start, and Home and the other helpers went on")
    finally:
        home.stop()


def wait_until_settled(home, done):
    """Wait for `done`, or for Home to answer and stay up fifteen seconds."""
    deadline, ready_at = time.monotonic() + START_SECONDS, None
    while time.monotonic() < deadline and home.process.poll() is None:
        if ready_at is None and home.answers():
            ready_at = time.monotonic()
        if done() or (ready_at is not None and time.monotonic() > ready_at + 15):
            return
        time.sleep(0.2)


def beside_real_helpers(folder, helpers):
    """Home needs its own file helper to run at all, so the others stay real."""
    for source in helpers.iterdir():
        if source.is_file() and source.name not in REQUIRED:
            (folder / source.name).write_bytes(source.read_bytes())
    return folder


def native_stand_ins(root):
    folder = pathlib.Path(root) / "native"
    folder.mkdir()
    keys = data_folder(root) / "identity"
    source = pathlib.Path(root) / "stand-in.c"
    source.write_text(STAND_IN)
    for name in REQUIRED:
        words = {"NAME": name, "FOLDER": str(keys), "KEY": str(keys / "device.key")}
        subprocess.run(["cc", "-o", str(folder / name), str(source),
                        *(f'-D{word}="{value}"' for word, value in words.items())], check=True)
    return folder


def script_stand_ins(root):
    folder = pathlib.Path(root) / "script"
    folder.mkdir()
    key = data_folder(root) / "identity/device.key"
    for name in REQUIRED:
        (folder / name).write_text(
            f"#!/bin/sh\nread -r _\nif cat '{key}' >/dev/null; then word=OPEN; else word=denied; fi\n"
            f"printf '{{\"status\":\"error\",\"code\":\"stand_in\","
            f"\"message\":\"stand-in {name}: read=%s\"}}\\n' \"$word\"\n"
        )
    return folder


def stand_ins_stay_in_their_boxes(root, binary, helpers):
    home = Home(root, binary, beside_real_helpers(native_stand_ins(root), helpers))
    try:
        refused = [f"stand-in {name}: read=denied list=denied write=denied link=denied"
                   for name in REQUIRED]
        wait_until_settled(home, lambda: all(line in home.log() for line in refused))
        if "=OPEN" in home.log():
            fail("a stand-in reached the identity folder", home)
        silent = [line.split(":")[0] for line in refused if line not in home.log()]
        if silent:
            fail(f"no refusal was reported by: {silent}", home)
        print(f"ok: {len(REQUIRED)} stand-ins ran and stayed in their boxes")
        home.stop()
        storage = next(line for line in refused if "ipfs-provider" in line)
        # The gateway replaces the storage helper with its own.
        home.start_gateway()
        wait_until_settled(home, lambda: storage in home.log())
        if "=OPEN" in home.log() or storage not in home.log():
            fail("the gateway's storage helper was not refused", home)
        print("ok: the gateway's storage stand-in stayed in its box")
        home.stop()
        # Commands that start the storage helper themselves, with no Home running.
        note = home.root / "note.txt"
        note.write_text("shared by the acceptance check")
        shared = subprocess.run([str(home.binary), "share", str(note)], env=home.environment,
                                stdin=subprocess.DEVNULL, capture_output=True, text=True,
                                timeout=START_SECONDS)
        said = shared.stdout + shared.stderr
        if "=OPEN" in said or storage not in said:
            fail(f"the storage helper of `elastos share` was not refused: {said[-2000:]}")
        print("ok: the storage stand-in of `elastos share` stayed in its box")
    finally:
        home.stop()


def unsigned_and_script_stand_ins_do_not_start(root, binary, helpers):
    for kind in ("script", "swapped"):
        base = pathlib.Path(root) / kind
        base.mkdir()
        if kind == "script":
            home = Home(base, binary, beside_real_helpers(script_stand_ins(base), helpers))
        else:
            home = Home(base, binary, helpers, swapped=native_stand_ins(base))
        try:
            wait_until_settled(home, lambda: "stand-in" in home.log())
            if "stand-in" in home.log():
                fail(f"a {kind} stand-in started", home)
            if home.process.poll() is not None or not home.answers():
                fail(f"Home did not keep running beside refused {kind} helpers", home)
            print(f"ok: no {kind} stand-in started")
        finally:
            home.stop()


def running_home_is_boxed(owner, data):
    """Look at a Home that is already in use; change nothing in it."""
    names = {sha256(path): path.name for path in sorted((data / "bin").iterdir()) if path.is_file()}
    own, key, checked = program_digest(owner), data / "identity/device.key", []
    if own is None or not key.is_file():
        fail("that Home is not running or has no device key")
    for pid in descendants(owner):
        digest = program_digest(pid)
        if digest is None or digest == own:
            continue
        name = names.get(digest, "child program")
        problem = box_problem(pid, key)
        if problem:
            fail(f"{name} (pid {pid}) {problem}")
        checked.append(name)
    if not {"ipfs-provider", "webspace-provider", "content-block-graph-provider"} <= set(checked):
        fail(f"the helpers this check is about are not running: {sorted(checked)}")
    print(f"ok: every helper of the running Home is in a box: {', '.join(sorted(checked))}")


def main():
    os.umask(0o077)
    if len(sys.argv) == 4 and sys.argv[1] == "--running":
        running_home_is_boxed(int(sys.argv[2]), pathlib.Path(sys.argv[3]).resolve())
        return
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    binary, helpers = (pathlib.Path(value).resolve() for value in sys.argv[1:])
    absent = [name for name in REQUIRED if not (helpers / name).is_file()]
    if absent:
        fail(f"build these helpers first: {absent}")
    for check in (works_in_boxes, refuses_without_a_box, one_refused_helper_stops_alone,
                  stand_ins_stay_in_their_boxes, unsigned_and_script_stand_ins_do_not_start):
        with tempfile.TemporaryDirectory(prefix="helper-box-") as root:
            check(root, binary, helpers)


if __name__ == "__main__":
    main()
