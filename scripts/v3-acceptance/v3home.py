"""An installed v3 Home for one acceptance test: install, start, sign in as the owner, stop.

The test only does what a user or a developer can do: it runs the installed `elastos` command and
sends the HTTP requests that Home's own pages send. The passkey is a real P-256 key held by openssl.

Two ways to start Home, chosen for the whole run by V3_START:
  gateway  (default) `elastos gateway` on a free port: quick, and many at a time. It closes no check.
  home     `elastos home --browser --no-open`, as a person starts it. The update controller runs Home from a
           private copy of its program, on port 8090. run.py lets one path at a time do this on a machine.
Standard library only; macOS ships Python 3.9.
"""
import base64
import contextlib
import ctypes
import errno
import hashlib
import http.client
import http.cookiejar
import importlib.util
import json
import mmap
import os
import platform
import re
import runpy
import shutil
import signal
import socket
import stat
import subprocess
import sys
import time
import traceback
import urllib.error
import urllib.request
from pathlib import Path

if not __debug__:
    raise SystemExit("Python runs without assertions here, so no test could fail; unset PYTHONOPTIMIZE")

os.umask(0o077)  # as the runner does: Home refuses installed files that a group can change, and Ubuntu makes such files
own_port = runpy.run_path(str(Path(__file__).resolve().parents[1] / "fixture_port.py"))["own_port"]
ROOT = Path(os.environ.get("V3_TREE") or Path(__file__).resolve().parents[2])  # the tree under test
LIMIT = 600  # seconds to wait for a real sign. A busy machine is slow, not wrong: running out is NO RESULT
STOP_LIMIT = 15  # seconds that Home and its programs have to end
PAGES = ("home", "home-desk", "system", "inbox")
# The release packs these from another folder than capsules/<name>, where some still have the page of an earlier version.
SEALED_APPS = ("home-desk", "chat-room", "inbox", "library", "marketplace", "assistant", "wallet-walletconnect", "browser",
               "wallet")
PERSON = os.environ.get("V3_START", "gateway") == "home"
PERSON_PORT = 8090  # fixed by the program for this start
PASSPHRASE = "the passphrase of a test Home"
HOMES = []  # every Home of this test
# With ELASTOS_FIXED_HOST=1 in front of the run every Home is started with the written list of system calls in force.
ONLY = {name: os.environ[name] for name in ("ELASTOS_FIXED_HOST",) if name in os.environ}
# A stand-in for kubo, compiled, because the box of ipfs-provider starts no script. It writes each call into its storage
# folder, the one place where that box lets it write.
KUBO = r"""
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
int main(int count, char **words) {
  const char *folder = getenv("IPFS_PATH");
  char path[4096];
  if (!folder || count < 2) return 2;
  mkdir(folder, 0700);
  snprintf(path, sizeof path, "%s/kubo-ran", folder);
  FILE *notes = fopen(path, "a");
  if (!notes) return 3;
  fprintf(notes, LABEL " kubo");
  for (int n = 1; n < count; n++) fprintf(notes, " %s", words[n]);
  fprintf(notes, "\n");
  fclose(notes);
  if (!strcmp(words[1], "init")) {
    snprintf(path, sizeof path, "%s/config", folder);
    FILE *config = fopen(path, "w");
    return config && fputs("{}\n", config) >= 0 && !fclose(config) ? 0 : 3;
  }
  if (strcmp(words[1], "daemon")) return 0;
  if (*SAYS) {
    fprintf(stderr, "%s\n", SAYS);
    return 1;
  }
  sleep(86400);
  return 0;
}
"""
CURRENT = ["-"]  # the check that runs now
SECOND_MAY = {"RUST_LOG"}  # what a second Home may have besides a person's settings: how much it writes into its log, nothing it does
SECOND = "gba-second"  # a game that only these tests have


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def components_for(names):
    """What a release brings, and the second game where a test has two."""
    release = json.loads((ROOT / "components.json").read_text())
    assert SECOND not in release["external"]
    if SECOND in names:
        row = json.dumps(release["external"]["gba-nonogram"])
        release["external"][SECOND] = json.loads(row.replace("gba-nonogram", SECOND))
    return release


def second_game(folder):
    """Nonogram on a longer cartridge, as an app of its own in this folder. For Home and for the engine it is another
    game: another name, another checksum, another place for what a person saves."""
    source, place = ROOT / "capsules/gba-nonogram", Path(folder) / SECOND
    shutil.copytree(source / "icons", place / "icons")
    card = (source / "capsule.json").read_text().replace("gba-nonogram", SECOND).replace("/GBA/nonogram/", "/GBA/second/")
    card = dict(json.loads(card), entrypoint="second.gba", description="Second Game — the other cartridge of the tests")
    (place / "capsule.json").write_text(json.dumps(card, indent=2) + "\n")
    (place / "second.gba").write_bytes((source / "nonogram.gba").read_bytes().ljust(4 * 1024 * 1024, b"\0"))
    return place


def edit_manifest(folder, **changes):
    """Change capsule.json of a project or a built app. None removes a key."""
    path = folder / "capsule.json"
    path.chmod(0o644)
    manifest = dict(json.loads(path.read_text()), **changes)
    path.write_text(json.dumps({key: value for key, value in manifest.items() if value is not None}, indent=2) + "\n")


def let_macos_check(program):
    """macOS checks a program file that it has not seen before, and holds the started program until then. Its
    service for that likely crashes when the program is ended and its folder deleted meanwhile, and for up to 20 minutes
    no new program starts on that Mac. So macOS checks this one now, as Home does before a start of its own."""
    if sys.platform == "darwin":
        with open(program, "rb") as file, contextlib.suppress(OSError):  # it is checked, not loaded
            mmap.mmap(file.fileno(), 1, mmap.MAP_PRIVATE, mmap.PROT_READ | mmap.PROT_EXEC).close()


def stand_in_kubo(program, label="stand-in", says=""):
    """Put that stand-in there. As a daemon it only runs, or says these words and ends. A home server has no compiler,
    so scripts/home-server-check.py brings the plain one along."""
    if os.environ.get("V3_KUBO") and (label, says) == ("stand-in", ""):
        shutil.copyfile(os.environ["V3_KUBO"], program)
    else:
        subprocess.run(["cc", "-x", "c", "-o", str(program), f'-DLABEL="{label}"', f'-DSAYS="{says}"', "-"],
                       input=KUBO, text=True, check=True)
    program.chmod(0o755)
    let_macos_check(program)


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def one_line(text, limit=600):
    text = re.sub(r"\x1b\[[0-9;]*m", "", str(text))
    # Remove the command before folding lines. Its arguments can themselves look like log markers.
    text = " ".join(re.sub(r"<launching>[ \t]+[^\r\n]*", "", text).split())
    return text if len(text) <= limit else text[:limit - 1] + "…"


def unmarked(text):
    """Text of a frame as Home's page shows it: People, Sharing and Archive put a name between two marks."""
    return text.replace("\u2068", "").replace("\u2069", "")


def browser_node():
    """The node that run.py found for the browser steps, or None when it found no node or no browser library. A step that
    gets None has no result, never a pass."""
    return os.environ.get("V3_NODE") if os.environ.get("ELASTOS_PLAYWRIGHT_MODULE") else None


def with_git(env):
    """These settings for a program that asks git about the tested source. The runner passes none of git's own on, and the
    lab's copy of the source has its record of the commit beside it."""
    place = os.environ.get("V3_GIT_DIR")
    return dict(env, GIT_DIR=place, GIT_WORK_TREE=str(ROOT)) if place else dict(env)


def did_not_answer(error):
    """Whether this error says that the other side, or the way to it, gave no answer. What fails on this computer itself,
    such as its memory or its open files, is no silence of theirs."""
    why = error.reason if isinstance(error, urllib.error.URLError) and not isinstance(error, urllib.error.HTTPError) else error
    if isinstance(why, socket.gaierror):
        return why.errno in {getattr(socket, name) for name in ("EAI_NONAME", "EAI_NODATA", "EAI_AGAIN", "EAI_FAIL")
                             if hasattr(socket, name)}
    return isinstance(why, (TimeoutError, socket.timeout, ConnectionError)) or getattr(why, "errno", None) in (
        errno.ENETUNREACH, errno.EHOSTUNREACH, errno.ENETDOWN)


def script(name):
    """Another script of this repository, as a module."""
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ROOT / "scripts" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class NotConnected(Exception):
    """The feature is not in the installed program, or cannot be tested there yet."""


class NoResult(Exception):
    """The test could not find out: a wait ran out, or the test itself broke. Never a verdict on the product."""


class Outside(NoResult):
    """No result for a reason that lies outside Home, one of a short list. Only such a run may be set aside when another
    run of the same commit on the same system passes. Whatever may be Home's own doing is an ordinary NoResult: a wait
    that ran out, a hang, a crash, a program that was left running."""
    KINDS = ("port", "service", "tool", "kvm", "engine", "builder")  # run.OUTSIDE says what each one means

    def __init__(self, kind, why):
        assert kind in self.KINDS, kind
        super().__init__(f"[{kind}] {why}")


class Case:
    """Collects one result for each check of a path and prints the lines the runner reads."""

    def __init__(self, *checks):
        self.open, self.homes, self.current, self.rows = list(checks), [], None, {}
        signal.signal(signal.SIGTERM, lambda *_: sys.exit("the runner stopped this test"))  # homes still stop

    def say(self, check, state, reason):
        if check in self.rows:  # a second block may not hide what the first one found, nor the other way round
            state, reason = "NO RESULT", f"the test gave two results: {self.rows[check]} and {(state, reason)}"
        self.rows[check] = (state, one_line(reason))
        if check in self.open:
            self.open.remove(check)

    def used(self, digest, what):
        """Record that an installed program did something, and which one. Without this a PASS does not count."""
        with (Path(os.environ["V3_WORK"]) / "program-used").open("a") as log:
            log.write(f"{self.current or '-'}\t{digest}\t{one_line(what, 80)}\n")

    @contextlib.contextmanager
    def check(self, check):
        """One check. FAIL means the product did the wrong thing, so only a failed `assert` says it.

        proven() only notes the proof: the PASS is given when the whole check has ended without an error."""
        proofs, self.current, CURRENT[0] = [], check, check
        try:
            yield proofs.append
            if len(proofs) == 1:
                self.say(check, "PASS", proofs[0])
            else:
                self.say(check, "NO RESULT", "the test proved nothing" if not proofs else "the test gave two proofs")
        except NotConnected as why:
            self.say(check, "NOT CONNECTED", why)
        except AssertionError as wrong:
            self.say(check, "FAIL", wrong)
        except Outside as why:
            self.say(check, "NO RESULT", why)  # its first word names the kind, which the runner reads
        except Exception as error:  # noqa: BLE001 - a broken test or a wait that ran out still gets its row
            traceback.print_exc()  # into the test's own log, which stays private
            gone = [home.last_log() for home in self.homes if home.process and home.process.poll() is not None]
            self.say(check, "NO RESULT", f"{type(error).__name__}: {error}" + "".join(f". Home had ended: {log}" for log in gone))
        finally:
            self.current, CURRENT[0] = None, "-"

    def __enter__(self):
        return self

    def __exit__(self, kind, error, _trace):
        for home in self.homes:
            home.stop()
        # An error outside the checks, such as a last look at the end, takes every PASS of this file back. So does a Home
        # that did not stop in order or crashed, and then no reason outside Home counts either. A journey that is not
        # offered yet is taken back the same way: the gate treats that word as green, so a crash at the stop may not hide
        # behind it.
        state = "FAIL" if kind and issubclass(kind, AssertionError) else "NO RESULT"
        why = f"the test stopped outside a check: {kind.__name__}: {error}" if kind else "the test said nothing"
        for check in list(self.open):
            self.say(check, state, why)
        faults = [fault for home in HOMES for fault in home.faults]
        if HOMES and (faults or kind or any(found != "PASS" for found, _ in self.rows.values())):
            with (Path(os.environ["V3_WORK"]) / "warnings").open("a") as told:  # stays private, as the test's own log
                told.writelines(home.warnings() for home in HOMES)
        for check, (found, reason) in self.rows.items():
            if found == "PASS" and kind:
                found, reason = state, one_line(why)
            if faults and (found in ("PASS", "NOT CONNECTED") or found == "NO RESULT" and re.match(r"\[\w+\] ", reason)):
                found, reason = min(faults)  # a crash, which is a FAIL, before the rest
                reason = one_line(reason)
            print(f"RESULT\t{check}\t{found}\t{reason}", flush=True)
        return kind is None or issubclass(kind, Exception)

    def home(self, name="home"):
        home = Home(Path(os.environ["V3_WORK"]) / name, self.used)
        self.homes.append(home)
        return home

    def stop_earlier(self):
        """A person's start has one port, so only one Home at a time can have it. The end of a Home that another check used
        says nothing about how this check started its own."""
        for earlier in self.homes:
            earlier.told.add(CURRENT[0])
            earlier.stop()


def said(text):
    """What a command told the user: its Error line when it has one, without the log lines."""
    lines = [re.sub(r"\x1b\[[0-9;]*m", "", line).strip() for line in str(text).splitlines()]
    lines = [line for line in lines if line and not re.match(r"\d{4}-\d\d-\d\dT\S+ ", line)]
    errors = [n for n, line in enumerate(lines) if re.match(r"(?i)error", line)]
    return one_line(" ".join(lines[errors[-1]:] if errors else lines[-2:]))


def no_root():
    """Whether this Linux user cannot act as root. A test that needs it then says nothing about Home."""
    return sys.platform == "linux" and os.getuid() != 0 and (
        not shutil.which("sudo") or subprocess.run(["sudo", "-n", "true"], capture_output=True).returncode != 0)


def table_of_processes():
    """{pid: (parent, command)}."""
    rows = {}
    for line in subprocess.check_output(["ps", "-axwwo", "pid=,ppid=,command="], text=True, errors="replace").strip().split("\n"):
        pid, parent, command = line.split(None, 2)
        rows[int(pid)] = (int(parent), command)
    return rows


def port_is_free(port):
    """Whether Home could listen on this port: the same question the program asks before it starts."""
    for family, address in ((socket.AF_INET, "127.0.0.1"), (socket.AF_INET6, "::1")):
        try:
            made = socket.socket(family)
        except OSError:
            continue  # this machine has no such addresses, so nobody listens on one
        with contextlib.closing(made) as probe:
            probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            try:
                probe.bind((address, port))
            except OSError as error:
                if error.errno == errno.EADDRINUSE:
                    return False
    return True


def listeners(port):
    """The processes that listen on this port. 0 stands for one that this user may not look at."""
    if sys.platform == "darwin":
        told = subprocess.run(["lsof", "-nP", f"-iTCP:{port}", "-sTCP:LISTEN", "-Fp"], capture_output=True, text=True)
        return {int(line[1:]) for line in told.stdout.splitlines() if line.startswith("p")}
    sockets = {}  # which processes hold each one; a program that Home just started can hold Home's for a moment
    for table in ("/proc/net/tcp", "/proc/net/tcp6"):
        with contextlib.suppress(OSError):
            for row in map(str.split, Path(table).read_text().splitlines()[1:]):
                if row[3] == "0A" and int(row[1].rsplit(":", 1)[1], 16) == port:
                    sockets[f"socket:[{row[9]}]"] = set()
    for held in Path("/proc").glob("[0-9]*/fd/*"):
        with contextlib.suppress(OSError):
            name = os.readlink(held)
            if name in sockets:
                sockets[name].add(int(held.parts[2]))
    return set().union(*(holders or {0} for holders in sockets.values()))


def not_passed_on(names):
    """Which of these settings the person's start does not give to Home. The program's own list decides."""
    source = ROOT / "elastos/crates/elastos-server/src/update_controller.rs"
    found = re.search(r"const LAUNCH_ENVIRONMENT: &\[&str\] = &\[(.*?)\];", source.read_text(), re.S)
    if not found:
        raise NoResult("the program's list of settings for a person's start is not where this test looks for it")
    return sorted(set(names) - set(re.findall(r'"([A-Z0-9_]+)"', found.group(1))))


class Reply:
    def __init__(self, status, body, headers):
        self.status, self.body, self.headers = status, body, headers

    @property
    def text(self):
        return self.body.decode("utf-8", "replace")

    @property
    def json(self):
        try:
            return json.loads(self.body)
        except ValueError:
            raise ValueError(f"Home answered no JSON but {self}") from None

    def __str__(self):
        return f"{self.status} {one_line(self.text, 160)}"


def token_of(opened):
    """The right that Home gave an app with the answer to its launch, or "". What has a page of its own, and every app
    of an earlier version, has it in its address."""
    kept = re.search(r"home_token=([^&]+)", opened.get("route") or "")
    return opened.get("app_token") or (urllib.parse.unquote(kept[1]) if kept else "")


def drawn(opened):
    """The app that Home's page draws after this launch, its run and its right. Nothing when Home opens a web page. An
    earlier version gave the three in an address."""
    if opened.get("attach_kind") == "screen":
        return opened["app"], opened["run"], opened["app_token"]
    route = urllib.parse.urlsplit(opened.get("route") or "")
    asked = urllib.parse.parse_qs(route.query)
    return (asked["app"][0], asked["run"][0], token_of(opened)) if route.path.endswith("/screen.html") else None


class Home:
    def __init__(self, folder, record=lambda digest, what: None):
        self.folder, self.record, self.digests = folder, record, {}
        self.data = folder / ("Library/Application Support/elastos" if sys.platform == "darwin"
                              else ".local/share/elastos")
        self.elastos = self.data / "bin/elastos"
        self.process = self.port = self.passkey = self.running = None
        self.token = self.system_token = ""
        self.jar = http.cookiejar.CookieJar()
        self.missing, self.approved, self.trusted, self.opened = [], [], set(), set()
        self.log, self.way, self.opener, self.told = folder / "home.log", None, None, set()
        self.kubo = ""  # what the stand-in for kubo says and ends with when it should serve; see complete()
        self.within = []  # a command that starts Home inside limits, and becomes Home itself
        self.faults = []  # what went wrong when this Home stopped: (state, words)
        HOMES.append(self)

    # -- install ----------------------------------------------------------------------------------
    @property
    def env(self):
        real = os.environ.get("V3_REAL_HOME", os.environ["HOME"])
        env = {key: os.environ[key] for key in ("PATH", "TMPDIR", "LANG", "USER", "LOGNAME") if key in os.environ}
        env.update(HOME=str(self.folder), ELASTOS_QUIET_RUNTIME_NOTICES="1",
                   CARGO_HOME=os.environ.get("CARGO_HOME", f"{real}/.cargo"),
                   RUSTUP_HOME=os.environ.get("RUSTUP_HOME", f"{real}/.rustup"),
                   RUSTUP_AUTO_INSTALL="0", CARGO_NET_OFFLINE=os.environ.get("CARGO_NET_OFFLINE", "false"))
        toolchain = re.search(r'channel\s*=\s*"([^"]+)"', (ROOT / "rust-toolchain.toml").read_text())
        if toolchain:
            env["RUSTUP_TOOLCHAIN"] = toolchain.group(1)
        if sys.platform != "darwin":
            env["XDG_DATA_HOME"] = str(self.data.parent)
        return env

    def install(self, edit=None):
        """Put the release files in a clean Home, with a manifest and a release a publisher signed.

        `edit(home)` may change the data folder after the copy and before the release is signed."""
        source = Path(os.environ["V3_BIN"])
        self.data.mkdir(parents=True)
        os.chmod(self.folder, 0o700)
        os.chmod(self.data, 0o700)
        (self.data / "bin").mkdir()
        manifest = self.lay_out(source)
        config = 'carrier_bind_addr = "127.0.0.1:0"\n'
        (self.data / "config.toml").write_text(config)
        for label in ("home", "identity", "chat"):  # Home's own managed Runtimes: a free port too
            child = self.data / "managed-runtimes" / label / "home" / self.data.relative_to(self.folder)
            child.mkdir(parents=True)
            (child / "config.toml").write_text(config)
        (self.data / "components.json").write_text(json.dumps(manifest, sort_keys=True) + "\n")
        if edit:
            edit(self)
        # Some paths supply these components themselves. The others need the release archives.
        missing = [name for name in PAGES if self.lacks(name)]
        if missing:
            import release_apps
            import terminal_view
            for name in missing:
                shutil.rmtree(self.data / "capsules" / name, ignore_errors=True)
            release_apps.install(self, missing)
        if PERSON:
            self.complete()
        self.sign_release()
        for name in missing:
            terminal_view.record(self, name)
        return self

    def lacks(self, name):
        """Whether this Home still needs the app as a release brings it: it is not here, or only its source is."""
        place = self.data / "capsules" / name
        if not place.exists():
            return name in SEALED_APPS
        card = json.loads((place / "capsule.json").read_text()) if (place / "capsule.json").is_file() else {}
        return card.get("execution") == "component" and not (place / card["entrypoint"]).is_file()

    def runs_models(self):
        """Whether the release of this Home has AI models that run on it. Without its catalogue Home says that online ones work."""
        return "model_catalog" in json.loads((self.data / "components.json").read_text())

    def complete(self):
        """A person's start refuses a release in which a part is missing. These tests build no kubo, so
        ipfs-provider gets a stand-in that starts and does nothing, or ends at once when the test sets `kubo` before.
        The model catalogue would have to be fetched, so it is left out."""
        place = self.data / "components.json"
        manifest = json.loads(place.read_text())
        manifest.pop("model_catalog", None)
        if "ipfs-provider" in manifest["external"] and "kubo" not in manifest["external"]:
            program, folder = self.data / "bin/kubo", self.data / "capsules/kubo"
            if not program.exists():  # a publisher's Home brings the real one, see real_browser.py
                stand_in_kubo(program, says=self.kubo)
                folder.mkdir(parents=True)
                shutil.copy(program, folder / "ipfs")
                (folder / "capsule.json").write_text(json.dumps({
                    "schema": "elastos.capsule/v1", "name": "kubo", "version": "0.1.0", "role": "content", "type": "data",
                    "projections": ["content"], "entrypoint": "ipfs", "requires": []}))
            key = self.platform_key()
            # With a cid and a size the signer packs the folder and gives both rows the record of that archive.
            row = {"release_path": "kubo.tar.gz", "extract_path": "kubo/ipfs", "install_path": "bin/kubo",
                   "checksum": "sha256:" + sha(program), "size": program.stat().st_size,
                   "cid": script("holder-canary-fixture").raw_cid(hashlib.sha256(program.read_bytes()).digest())}
            manifest["external"]["kubo"] = {"platforms": {key: row}, "capsule_metadata": {
                "role": "content", "type": "data", "install_path": "capsules/kubo",
                "platforms": {key: dict(row, extract_path="kubo", install_path="capsules/kubo")}}}
        place.write_text(json.dumps(manifest, sort_keys=True) + "\n")
        for path in self.data.rglob("*"):  # as an installer leaves them, whatever this checkout's own files allow
            if not path.is_symlink():
                path.chmod(stat.S_IMODE(path.stat().st_mode) & ~0o022)

    @staticmethod
    def platform_key():
        return {"Linux-x86_64": "linux-amd64", "Linux-aarch64": "linux-arm64",
                "Darwin-arm64": "darwin-arm64"}[f"{platform.system()}-{platform.machine()}"]

    def lay_out(self, source):
        """The files components.json says a Home gets, from built binaries. What it leaves out of
        the manifest is not installed here either."""
        shipped = components_for(PAGES)
        key, kept = self.platform_key(), {}
        shutil.copy2(source / "elastos", self.elastos)
        let_macos_check(self.elastos)
        for name, entry in shipped["external"].items():
            place = entry.get("install_path", "")
            if place != f"bin/{name}" or key not in entry.get("platforms", {}):
                continue
            if not (source / name).is_file():
                if "source" not in entry["platforms"][key]:  # that names a script, which no build makes
                    self.missing.append(name)
                continue
            shutil.copy2(source / name, self.data / place)
            os.chmod(self.data / place, 0o755)
            entry["platforms"] = {key: dict(entry["platforms"][key], checksum="sha256:" + sha(source / name),
                                            size=(source / name).stat().st_size)}
            kept[name] = entry
            for card in (ROOT / "capsules" / name / "capsule.json", ROOT / "elastos/capsules" / name / "capsule.json"):
                if card.is_file() and entry.get("provider_runtime"):
                    (self.data / "capsules" / name).mkdir(parents=True)
                    shutil.copy2(card, self.data / "capsules" / name / "capsule.json")
        for name in PAGES:
            if name in SEALED_APPS:
                kept[name] = shipped["external"][name]
                continue
            if name == SECOND:
                second_game(self.data / "capsules")
            else:  # a program beside the source was left there by an earlier build, and nobody knows from which source
                shutil.copytree(ROOT / "capsules" / name, self.data / "capsules" / name, ignore=shutil.ignore_patterns(
                    "*.test.mjs", "node_modules", "target", ".DS_Store", "*.component.wasm"))
            kept[name] = shipped["external"][name]
        if self.missing and os.environ.get("V3_BUILD") == "shipped":  # a quick build may lack some and closes no check
            raise NoResult(f"the build made no {', '.join(self.missing)}, so this is not the Home that a release gives")
        return dict(shipped, external=kept, capsules={}, profiles={})

    def sign_release(self):
        """Sign these files as one release, with a publisher key made for this Home and then deleted."""
        helper = script("release-fixture-records").stage_bundle_helper(
            Path(os.environ["V3_BIN"]) / "bundle-cid", parent=Path(os.environ["V3_SAFE"]))
        script("holder-canary-fixture").sign_install(
            self.folder, self.data, self.elastos, lambda _home: self.env, freeze_installed=True, bundle_cid_bin=helper)

    def installed(self):
        facts = self.elastos.stat()
        key = (facts.st_ino, facts.st_size, facts.st_mtime_ns)
        if key not in self.digests:
            self.digests[key] = sha(self.elastos)
        return self.digests[key]

    # -- commands ---------------------------------------------------------------------------------
    def command(self, *args, stdin=b"", timeout=LIMIT, cwd=None):
        """Run the installed `elastos`: (exit code, output, errors)."""
        self.tell()
        program = self.installed()
        done = subprocess.run([str(self.elastos), *map(str, args)], input=stdin, capture_output=True,
                              env=self.env, cwd=cwd or self.folder, timeout=timeout)
        out, err = done.stdout.decode(errors="replace"), done.stderr.decode(errors="replace")
        self.record(program, f"command {' '.join(map(str, args[:2]))}")
        # A crash is never an answer, least of all a correct refusal.
        name = f"`elastos {' '.join(map(str, args[:2]))}`"
        if done.returncode == -signal.SIGKILL:
            raise NoResult(f"{name} was killed from outside, as a machine short of memory does")
        assert done.returncode >= 0 and "panicked at" not in err, f"{name} crashed: {said(err)}"
        return done.returncode, out, err

    def run(self, *args, **options):
        code, out, err = self.command(*args, **options)
        assert code == 0, f"`elastos {' '.join(map(str, args[:3]))}` failed: {said(err or out)}"
        return out

    def has_command(self, *words):
        """Whether the installed program knows this command at all."""
        _, out, _ = self.command(*words, "--help")
        return f"Usage: elastos {' '.join(words)}" in out

    # -- the running Home -------------------------------------------------------------------------
    @property
    def origin(self):
        return f"http://localhost:{self.port}"

    def start(self, env=None, port=None):
        """Start Home the way this run says, and wait until it answers. A test that needs a setting which a person's
        Home never gets has `elastos gateway` instead, and the result says so. The person's start has one port, so
        while such a Home runs, a second one of the same test uses the gateway too. `port`: the one that this Home had
        before, for a Home that others find by its address. It keeps its way with it, whichever Home comes back first:
        at another address no sign-in of its person would count. A second Home with a setting that a person's never gets,
        other than those in SECOND_MAY, is no person's Home either, and its row closes nothing."""
        way, lost = "gateway", not_passed_on(env or {}) if PERSON else []
        if PERSON and set(lost) <= SECOND_MAY and (
                port not in (None, PERSON_PORT) or any(home.process and home.way == "home" for home in HOMES if home is not self)):
            way = "second"
        elif PERSON and not lost:
            way = "home"
        if way == "home":
            self.port, arguments = PERSON_PORT, ("home", "--browser", "--no-open")
            if not self.until(lambda: port_is_free(self.port), LIMIT):
                rows = table_of_processes()
                names = [rows.get(pid, (0, "a program of another user"))[1] for pid in listeners(self.port)]
                why = (f"a person's start needs port {self.port}, and it is not free: "
                       f"{names or 'nobody says who has it'}")
                # A Home of an earlier test that did not end is Home's own fault, and nobody may set that aside.
                a_home = ("home --browser", "__update-controller", "elastos-v3-acceptance")
                if not names or any(mark in name for name in names for mark in a_home):
                    raise NoResult(why)
                raise Outside("port", why)
        else:
            self.port = port or own_port()
            arguments = "gateway", "--addr", f"127.0.0.1:{self.port}"
        self.started_as(way, f"settings {', '.join(lost)}" if lost else "")
        self.running = self.installed()  # an update may replace the file while this program goes on running
        with (self.folder / "home.log").open("ab") as log:
            self.process = subprocess.Popen([*self.within, *self.watched(), str(self.elastos), *arguments], stdout=log, stderr=log,
                                            env=dict(self.env, **ONLY, **(env or {})), cwd=self.folder,
                                            start_new_session=True)
        with (Path(os.environ["V3_WORK"]) / "sessions").open("a") as sessions:  # what the runner must stop
            sessions.write(f"{self.process.pid}\n")
        deadline, why = time.monotonic() + LIMIT, ""
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                words = self.last_log()
                # The gateway's words and the update controller's words; somebody was faster.
                if f"another program is using port {self.port}" in words or f"Port {self.port} is in use" in words:
                    raise NoResult(words)
                raise AssertionError(f"Home stopped while starting: {words}")
            with contextlib.suppress(OSError):
                if self.healthy():
                    why = self.stranger() if way == "home" else ""
                    if not why:
                        self.record(self.running, "start")
                        if way == "home":  # Home writes there; home.log has the update controller's words
                            self.log = self.data / "update-controller/runtime.log"
                        if self.opener:
                            self.open_keys()
                        return self
            time.sleep(0.2)
        raise NoResult(f"Home did not answer in {LIMIT} s: {why or self.last_log()}")

    @staticmethod
    def watched():
        """With V3_WATCH=DIR (Linux): note what this Home asks Linux for in a new file in DIR. The program keeps its
        process number. V3_WATCH_EVERY=1: also what is on the written list. See scripts/fixed-host-watch.py."""
        folder = os.environ.get("V3_WATCH")
        if not folder:
            return []
        out = Path(folder) / f"{Path(sys.argv[0]).stem}-{os.getpid()}-{time.monotonic_ns()}.json"
        return [sys.executable, "-I", str(ROOT / "scripts/fixed-host-watch.py"), "watch",
                *(["--every"] if os.environ.get("V3_WATCH_EVERY") else []), str(out), "--"]

    def healthy(self):
        """Whether something answers at this Home's address. Only a question: start() judges when Home has ended, and
        a program that never answers may not hold the start up."""
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(self.origin + "/healthz", timeout=5) as answer:
            return answer.status == 200

    def started_as(self, way, why=""):
        """Tell the runner how this Home was started. It writes that into the result."""
        self.way, self.told = way, {CURRENT[0]}
        with (Path(os.environ["V3_WORK"]) / "starts").open("a") as starts:
            starts.write(f"{CURRENT[0]}\t{way}\t{self.folder.name}\t{why}\n")

    def tell(self):
        """A check uses this Home while it runs. Tell how it was started, also when another check started it. What
        happens outside the checks, such as the stop at the end, says nothing about one of them."""
        if self.process and self.way is None:
            self.started_as("own", "the test started this Home itself, so nobody can say how")
        elif self.process and CURRENT[0] not in self.told | {"-"}:
            self.told.add(CURRENT[0])
            with (Path(os.environ["V3_WORK"]) / "starts").open("a") as starts:
                starts.write(f"{CURRENT[0]}\t{self.way}\t{self.folder.name}\tused, started before\n")

    def stranger(self):
        """Why the Home that answers may be another one than this, which the update controller runs. "" when it is not."""
        try:
            host = self.host
        except NoResult as why:
            return str(why)
        rows, holders = table_of_processes(), listeners(self.port)
        others = holders - {host} - {pid for pid, _ in self.children()}
        if host in holders and not others:
            return ""
        names = [rows.get(pid, (0, "a program of another user"))[1] for pid in others]
        return f"port {self.port}: this Home {'has' if host in holders else 'does not have'} it, others: {names}"

    @property
    def host(self):
        """The process that is Home. After a person's start home.process is the update controller that runs it."""
        self.tell()
        if self.way != "home":
            return self.process.pid
        found = [pid for pid, (parent, command) in table_of_processes().items()
                 if parent == self.process.pid and command.endswith(" home --browser")]
        if len(found) != 1:
            raise NoResult(f"the update controller runs {len(found)} Homes")
        return found[0]

    def last_log(self):
        lines = []
        for log in dict.fromkeys((self.folder / "home.log", self.data / "update-controller/runtime.log")):
            if log.is_file():
                lines += [line for line in log.read_text(errors="replace").splitlines() if line.strip()][-3:]
        return one_line(" / ".join(lines))

    def warnings(self, most=30):
        """The last of what this Home itself warned of. Without it a red row can need a day in a lab to be understood."""
        told = []
        for log in (self.folder / "home.log", self.data / "update-controller/runtime.log", self.data / "logs/runtime.log"):
            with contextlib.suppress(OSError):  # there is none, or it goes away meanwhile
                lines = [re.sub(r"\x1b\[[0-9;]*m", "", line) for line in log.read_text(errors="replace").splitlines()]
                lines = [line for line in lines if re.search(r"\b(WARN|ERROR)\b|panicked at|^Error", line)][-most:]
                told += [f"{self.folder.name}, {log.parent.name}/{log.name}: {one_line(line)}\n" for line in lines]
        return "".join(told)

    def children(self):
        """Every process this Home started: [(pid, command)]. Not Home itself, nor its update controller."""
        self.tell()
        rows = table_of_processes()
        found = [self.process.pid] if self.process else []
        for pid in found:
            found += [child for child, (parent, _) in rows.items() if parent == pid]
        itself = found[:1]
        if self.way == "home":
            itself += [pid for pid in found[1:]
                       if rows[pid][0] == itself[0] and rows[pid][1].endswith(" home --browser")]
        mine = str(self.data)

        def of_its_session(pid):
            # A helper whose Home has ended has another parent, and one that runs from a private copy does not name Home's folder.
            try:
                return bool(self.process) and os.getsid(pid) == self.process.pid
            except OSError:
                return False  # it has ended, or it is another user's
        # Whoever started another one stands before it.
        return [(pid, rows[pid][1]) for pid in dict.fromkeys([*found, *rows]) if pid in rows and pid not in itself and
                pid != os.getpid() and (pid in found or mine in rows[pid][1] or of_its_session(pid))]

    def kill_everything(self):
        """Every program of this Home ends at once, and none of them tidies up or starts anything again. First all of them
        stand still. Then whoever started another one goes after it: the system wakes a program that stands still when its
        parent ends, and tells it to end in order, which is no crash."""
        everyone, host = [], self.host
        try:
            for _ in range(2):  # the second look finds what one of them had just started
                for pid in dict.fromkeys([self.process.pid, host, *(pid for pid, _ in self.children())]):
                    if pid not in everyone:
                        everyone.append(pid)
                        with contextlib.suppress(ProcessLookupError):
                            os.kill(pid, signal.SIGSTOP)
        finally:  # also when a look fails or the walk is ended: nothing is left standing still
            for pid in reversed(everyone):
                with contextlib.suppress(ProcessLookupError):
                    os.kill(pid, signal.SIGKILL)
        self.process.wait(30)

    def stop(self):
        """Stop Home with one signal, as a person does, and then end whatever is still there. Home ends its programs itself
        and does not crash: anything else goes to `faults`, and Case takes the PASS or the NOT CONNECTED back for it."""
        if not self.process:
            return
        mine, rows = dict(self.children()), table_of_processes()
        # After a person's start Home itself has a process group of its own, which its controller ends.
        mine.update({pid: rows[pid][1] for pid in rows if self.way == "home" and rows[pid][0] == self.process.pid})

        def still():
            """What ran before and runs now: {pid: command}. A program that ended may wait for a moment to be cleared away."""
            rows, now = table_of_processes(), dict(self.children())
            return {pid: rows[pid][1] for pid, command in mine.items() if pid in rows
                    and (rows[pid][1] == command or pid in now) and not rows[pid][1].endswith("<defunct>")}
        deadline = time.monotonic() + STOP_LIMIT
        for action, wait in ((signal.SIGTERM, STOP_LIMIT), (signal.SIGKILL, 5)):
            try:
                os.killpg(self.process.pid, action)
            except (ProcessLookupError, PermissionError):  # it has ended, or a test started it without a group of its own
                self.process.send_signal(action)
            with contextlib.suppress(subprocess.TimeoutExpired):
                self.process.wait(wait)
                break
        if action == signal.SIGKILL:
            self.faults.append(("NO RESULT", f"Home did not stop within {STOP_LIMIT} s and was ended by force: {self.last_log()}"))
        elif not self.until(lambda: not still(), max(0, deadline - time.monotonic())):
            self.faults.append(("NO RESULT", f"Home stopped, and {STOP_LIMIT} s later these programs of it still ran: "
                                             f"{'; '.join(still().values())}"))
        for pid in still():
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        # os.walk goes on where a person's folders lie too deep for one address; a Mac takes 1,024 bytes.
        logs = {Path(place, name) for place, _, names in os.walk(self.data) for name in names if name.endswith(".log")}
        for log in sorted({self.folder / "home.log", *logs}):
            with contextlib.suppress(OSError):
                crash = re.search(r".*panicked at.*(?:\n.*)?", log.read_text(errors="replace"))
                if crash:
                    self.faults.append(("FAIL", f"a program of Home crashed, {log.name} says: {crash[0]}"))
        self.process = self.way = None

    # -- HTTP as Home's page sends it -------------------------------------------------------------
    def send(self, path, body=None, token=None, page="/home/", headers=None):
        self.tell()
        sent = {"Origin": self.origin, "Referer": self.origin + page, "Sec-Fetch-Site": "same-origin"}
        if page == "/home/":  # today's page says which desktop it knows; one from before an update hears the former name
            sent["x-elastos-home-desktop"] = "home-desk"
        if token is None:
            token = self.token
        if token:
            sent["x-elastos-home-token"] = token
        if body is not None:
            sent["Content-Type"] = "application/json"
        sent.update(headers or {})
        sent = {name: value for name, value in sent.items() if value is not None}
        request = urllib.request.Request(self.origin + path, headers=sent,
                                         data=body if body is None or isinstance(body, bytes) else json.dumps(body).encode())
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),
                                             urllib.request.HTTPCookieProcessor(self.jar))
        try:
            answer = opener.open(request, timeout=LIMIT)
        except urllib.error.HTTPError as error:
            answer = error
        except (OSError, http.client.HTTPException):  # nobody listens there; a Mac can even connect a request to itself
            assert not self.process or self.process.poll() is None, f"Home stopped: {self.last_log()}"
            raise
        with answer:
            reply = Reply(answer.status, answer.read(), answer.headers)
        self.record(self.running, f"request {path.split('?')[0]}")
        return reply

    def get(self, path, **options):
        return self.send(path, **options)

    def post(self, path, body=None, **options):
        return self.send(path, {} if body is None else body, **options)

    def until(self, sign, seconds=LIMIT):
        """Wait until sign() is true: True, or False when the time ran out."""
        deadline = time.monotonic() + seconds
        while not sign():
            if time.monotonic() > deadline:
                return False
            time.sleep(0.5)
        return True

    def app(self, path, body=None, token=None, headers=None):
        """A request from an app's own page. Home shows apps in a sealed frame, which has no origin."""
        sealed = {"Origin": "null", "Referer": None, "Sec-Fetch-Site": "cross-site"}
        return self.send(path, body, token=token or self.system_token, headers=dict(sealed, **(headers or {})))

    def ok(self, path, body=None, **options):
        reply = self.send(path, body, **options)
        # Home keeps the reason of a failure in its log, and the answer has only words for a person.
        assert reply.status == 200, f"{path} answered {reply}" + (f"; its log: {self.last_log()}" if reply.status >= 500 else "")
        return reply.json

    # -- the owner and the passkey ----------------------------------------------------------------
    def enrol(self, name="Owner", passphrase=True):
        """Create this person's passkey and sign in. The first person on a Home is its owner. Home's page ends the
        setup of a new Home with a passphrase, so this does it too. `passphrase=False` leaves that to the test."""
        self.passkey = Passkey(self.folder / f"passkey-{b64(os.urandom(6))}.pem")
        intent = {"purpose": "create", "public_name": name}
        begin = self.ok("/api/auth/passkey/register/begin", {"intent": intent})
        done = self.ok("/api/auth/passkey/register/complete", {
            "ceremony_id": begin["ceremony_id"], "intent": intent,
            "response": self.passkey.create(begin["options"]["publicKey"], self.origin)})
        self.token, self.system_token, self.principal = done["home_token"], done["system_token"], done["principal_id"]
        if passphrase:
            done.update(self.set_passphrase())
        return done

    def set_passphrase(self):
        """The owner ends the setup of a new Home with a passphrase. Home's page asks for it after the first passkey,
        and before it brings back a Recovery Kit. Returns the refreshed sign-in, or {} when Home has its keys already."""
        keys = self.get("/api/auth/home/lock-status")
        if keys.status != 200 or keys.json["kek_backend"] != "none":
            return {}
        self.ok("/api/auth/home/wrap-keys", {"passphrase": PASSPHRASE})  # this leaves Home locked
        self.opener = self.token, self.jar
        self.open_keys()
        done = self.ok("/api/auth/sessions/refresh", {})  # the page loads again and does this
        self.token, self.system_token = done["home_token"], done["system_token"]
        self.opener = self.token, self.jar
        return done

    def open_keys(self):
        """The owner types the passphrase, as after each start of their Home."""
        token, own = self.opener
        jar, self.jar = self.jar, own
        try:
            opened = self.ok("/api/auth/home/unlock", {"passphrase": PASSPHRASE}, token=token)
        finally:
            self.jar = jar
        assert opened["locked"] is False, f"the passphrase does not open Home: {opened}"

    def come_again(self):
        """The person signs out, which ends their apps, and signs in again."""
        self.ok("/api/auth/sessions/sign-out", {})
        self.jar, self.token = http.cookiejar.CookieJar(), ""
        begin = self.ok("/api/auth/passkey/authenticate/begin", {}, token="",
                        headers={"x-elastos-passkey-secret": os.urandom(32).hex()})
        done = self.ok("/api/auth/passkey/authenticate/complete", {
            "ceremony_id": begin["ceremony_id"],
            "response": self.passkey.sign(begin["options"]["publicKey"], self.origin)}, token="")
        self.token, self.system_token = done["home_token"], done["system_token"]
        self.opener = self.token, self.jar
        if self.ok("/api/auth/home/lock-status")["locked"]:  # the last person who signed out locked Home
            self.open_keys()

    def step_up(self, operation, request, app_token=None):
        """The fresh passkey approval Home asks for before an important change. For a change in an app,
        `app_token` is what open_app(name) gave."""
        begin = self.ok("/api/auth/passkey-step-up/begin", {
            "schema": "elastos.auth.passkey-step-up.begin.request/v1", "app_token": app_token or self.token,
            "operation": operation, "request": request})
        return self.ok("/api/auth/passkey-step-up/complete", {
            "schema": "elastos.auth.passkey-step-up.complete.request/v1", "ceremony_id": begin["ceremony_id"],
            "response": self.passkey.sign(begin["options"]["publicKey"], self.origin)})["step_up_token"]

    def import_kit(self, request, token=None):
        """Bring in a Recovery Kit: the passkey approves exactly these bytes, then they are sent. With the `token` that
        open_app("system") gave, as System does it. Without one, as the sign-in page does it after a recovery."""
        request = dict(request, schema="elastos.full-recovery-bundle.import.request/v1")
        digest = hashlib.sha256(json.dumps(request).encode()).hexdigest()  # send() writes the body the same way
        proof = {"x-elastos-step-up-token": self.step_up("auth.full-recovery-bundle.import", {
            "schema": "elastos.full-recovery-bundle.import.step-up-intent/v1", "request_sha256": f"sha256:{digest}"},
            app_token=token)}
        path = "/api/auth/recovery/full-import"
        return self.app(path, request, token=token, headers=proof) if token else self.send(path, request, headers=proof)

    # -- apps -------------------------------------------------------------------------------------
    def new_app(self, name="notes-demo", title=None):
        """`elastos capsule init` and `capsule build`: (project folder, bundle folder). With a `title` of its own
        the app's screen shows which app is running."""
        self.run("capsule", "init", name)
        project = self.folder / name
        if title:
            code = (project / "src/lib.rs").read_text()
            if code.count('"Starter"') != 1:
                raise NoResult("the new app's title is not where this test looks for it")
            (project / "src/lib.rs").write_text(code.replace('"Starter"', json.dumps(title)))
        self.build_app(project)
        return project, project / "dist/bundle"

    def build_app(self, project, *options):
        return self.run("capsule", "build", project, *options, timeout=2 * LIMIT)

    def sign(self, bundle):
        out = bundle.parent / "bundle.sig.json"
        with contextlib.suppress(FileNotFoundError):
            out.unlink()
        return json.loads(self.run("sign-bundle", bundle, "--out", out).splitlines()[-1]), out

    def trust_publisher(self, signed, name="notes-demo"):
        """The owner approves the publisher in Home with the passkey."""
        secret = b64(os.urandom(32))
        base = "/api/home/publisher-trust/"
        asked = self.ok(base + "request", {"requester_secret": secret, "did": signed["signer_did"], "app_name": name})
        waiting = {row["request_id"]: row for row in self.ok(base + "waiting", {})["requests"]}[asked["request_id"]]
        token = self.step_up("home.publisher-trust.approve", {
            "request_id": waiting["request_id"], "did": waiting["did"], "fingerprint": waiting["fingerprint"]})
        self.ok(base + "approve", {"request_id": waiting["request_id"], "step_up_token": token})
        self.trusted.add(signed["signer_did"])

    def stage(self, bundle, signature):
        """`elastos stage-bundle`: (accepted, cid or the refusal)."""
        code, out, err = self.command("stage-bundle", bundle, "--signature", signature)
        if code:
            return False, said(err or out)
        found = re.search(r"\b(baf[a-z2-7]{50,})\b", out)
        return True, found.group(1) if found else one_line(out)

    def install_app(self, bundle, name="notes-demo"):
        """Sign, approve the publisher, install: (accepted, cid or the refusal). A refusal can come from any of
        these steps; to prove one particular refusal use refused()."""
        out = bundle.parent / "bundle.sig.json"
        with contextlib.suppress(FileNotFoundError):
            out.unlink()
        code, said_out, err = self.command("sign-bundle", bundle, "--out", out)
        if code:
            return False, said(err or said_out)
        signed = json.loads(said_out)
        if signed["signer_did"] not in self.trusted:
            self.trust_publisher(signed, name)
        return self.stage(bundle, out)

    def refused(self, bundle, signature, *codes, at_launch=False):
        """Prove that Home itself refuses this app, for one of these reasons (its refusal codes)."""
        accepted, why = self.stage(bundle, signature)
        if accepted and at_launch:  # some conditions are only checked when the app starts
            answer = self.launch(why)
            accepted, why = answer.status == 200, str(answer)
        assert not accepted, f"an app that must be refused ({' or '.join(codes)}) was let in"
        found = re.findall(r"\bbundle_[a-z_]+\b", why)
        assert set(found) & set(codes), f"refused, but not for {' or '.join(codes)}: {why}"

    def launch(self, cid):
        """Start an app by its content ID, as a developer does. A person opens it with open_from_launcher()."""
        reply = self.post("/api/apps/home/launch/resident", {"cid": cid})
        if reply.status == 200:
            self.opened.add(reply.json["id"])
        return reply

    def run_approved(self, sentence, *args):
        """Run a command that waits for the owner, who reads `sentence` in Home and approves it with the passkey."""
        self.tell()
        program, base, deadline = self.installed(), "/api/home/cli-mint/", time.monotonic() + LIMIT
        waiting = subprocess.Popen([str(self.elastos), *map(str, args)], stdout=subprocess.PIPE, text=True,
                                   stderr=subprocess.PIPE, env=self.env, cwd=self.folder)
        while waiting.poll() is None and time.monotonic() < deadline:
            asked = self.ok(base + "waiting", {"schema": "elastos.home.cli-mint.waiting/v1", "shows_changes": True})["requests"]
            if asked:
                assert asked[0].get("summary") == sentence, f"the owner reads something else: {asked[0]}"
                request = {"request_id": asked[0]["request_id"]}
                begun = self.ok(base + "begin", dict(request, schema="elastos.home.cli-mint.begin/v1", shown=sentence))
                self.ok(base + "approve", dict(request, schema="elastos.home.cli-mint.approve/v1",
                                               response=self.passkey.sign(begun["options"]["publicKey"], self.origin)))
                break
            time.sleep(0.2)
        out, err = waiting.communicate(timeout=LIMIT)
        self.record(program, f"command {' '.join(map(str, args[:2]))}")
        assert waiting.returncode >= 0 and "panicked at" not in err, f"`elastos {args[0]}` crashed: {said(err)}"
        return waiting.returncode, out, err

    def add_app(self, bundle, cid):
        """The owner adds a staged app to Home, with the command that a person has for it."""
        if not self.has_command("capsule", "install"):
            raise NotConnected("the installed program has no `elastos capsule install`, so a person cannot add an app "
                               "to Home")
        manifest = json.loads((bundle / "capsule.json").read_text())
        code, out, err = self.run_approved(f"Install {manifest['name']} {manifest['version']}.", "capsule", "install", cid)
        assert code == 0 and cid in out, f"the owner cannot add the app to Home: {said(err or out)}"

    def open_from_launcher(self, name, cid):
        """Open an app as a person does: find it among the apps that Home shows, and open that one. Its app id.
        Home shows the copy that runs already. One from before says nothing about opening an app, so it ends first.
        Check the screen afterwards: a name alone does not say which app was opened."""
        app = self.press_in_launcher(name, cid)
        if app in self.opened:
            self.come_again()
            app = self.press_in_launcher(name, cid)
        if app in self.opened:
            raise NoResult("the launcher answered with an app that was open before, so it shows nothing about opening one")
        self.opened.add(app)
        return app

    def press_in_launcher(self, name, cid):
        shown = [entry for entry in self.ok("/api/apps/home/summary")["targets"]
                 if entry.get("role") != "shell" and (entry["target"] == name or cid in json.dumps(entry))]
        if not shown:
            raise NotConnected("Home's launcher does not show the installed app, so a person cannot open it")
        assert len(shown) == 1, f"Home's launcher shows the app {len(shown)} times"
        said, body = [], {"target": shown[0]["target"], "query": {"home_origin": self.origin}}

        def pressed():
            said[:] = [self.post("/api/apps/home/launch", body)]
            # Home starts the app's service again after its own start, and says: "Home is not ready. Try again."
            return not (said[0].status == 403 and '"service_not_running"' in said[0].text)
        if not self.until(pressed):
            raise NoResult(f"Home never had the service of {name} ready: {said[0]}")
        assert said[0].status == 200, f"Home does not open {name}: {said[0]}"
        opened = said[0].json
        # What Home's page asks for before it shows the app (launchHomeTarget in home-shell-host.js).
        app = opened.get("capsule_id")
        assert app and opened.get("attach_kind") == "component" and \
            opened.get("launch_status") in (None, "", "launched"), f"Home does not open the app: {one_line(opened)}"
        return app

    def frame(self, app, want=None, seconds=LIMIT):
        """The app's current screen, once `want` is in it."""
        deadline, seen = time.monotonic() + seconds, ""
        while time.monotonic() < deadline:
            reply = self.get(f"/api/apps/home/frame?app={app}")
            seen = str(reply)
            if reply.status == 200 and reply.json.get("nodes") and (want is None or want in reply.text):
                return reply.json
            time.sleep(0.2)
        raise NoResult(f"the app never showed {want or 'a screen'}: {seen}")


    def settle(self, app, words, seconds=LIMIT):
        """Wait until the app's screen holds one of the words, approving what it asks the owner for."""
        deadline, seen, inbox = time.monotonic() + seconds, "", self.open_app("inbox")
        while time.monotonic() < deadline:
            asked = re.findall(r'"(capability-approve-request:[^"]+)"', self.app("/api/apps/inbox/summary", token=inbox).text)
            for action in asked[:1]:
                self.approved.append(str(self.app("/api/apps/inbox/actions", {"action_id": action}, token=inbox)))
            nodes = self.ok(f"/api/apps/home/frame?app={app}")["nodes"]
            seen = " ".join(span["text"] for node in nodes for span in node.get("spans", ()))
            if any(word in seen for word in words):
                return one_line(seen)
            time.sleep(0.3)
        raise NoResult(f"the app never finished: {one_line(seen)}")

    def open_app(self, name):
        """Open one of Home's own apps the way its icon does: the app's launch token."""
        opened = self.post("/api/apps/home/launch", {"target": name})
        assert opened.status == 200, f"{name} does not open: {opened}"
        assert opened.json.get("launch_status") in (None, "", "launched"), f"{name} did not start: {one_line(opened.json)}"
        return token_of(opened.json)

    def press(self, app, action, revision):
        reply = self.post("/api/apps/home/frame/press", {"app": app, "action": action, "revision": revision})
        assert reply.status == 200, f"pressing {action} answered {reply}"
        return reply

    def allow_guests(self):
        """The owner lets visitors make an account here."""
        change, system = {"enabled": True}, self.open_app("system")
        proof = self.step_up("auth.account.guest-registration", change, app_token=system)
        reply = self.app("/api/apps/system/access/guest-registration", change, token=system,
                         headers={"x-elastos-step-up-token": proof})
        assert reply.status == 200, f"the owner cannot let visitors in: {reply}"


class Passkey:
    """A software passkey: one P-256 key, user present and verified."""

    def __init__(self, path):
        self.path, self.id, self.count = path, os.urandom(32), 0
        subprocess.run(["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", str(path)],
                       check=True, capture_output=True)
        os.chmod(path, 0o600)
        der = subprocess.run(["openssl", "ec", "-in", str(path), "-pubout", "-outform", "DER"],
                             check=True, capture_output=True).stdout
        self.x, self.y = der[-64:-32], der[-32:]

    @staticmethod
    def client(kind, challenge, origin):
        return json.dumps({"type": kind, "challenge": challenge, "origin": origin, "crossOrigin": False}).encode()

    def create(self, options, origin):
        client = self.client("webauthn.create", options["challenge"], origin)
        key = b"\xa5\x01\x02\x03\x26\x20\x01\x21\x58\x20" + self.x + b"\x22\x58\x20" + self.y
        data = (hashlib.sha256(options["rp"]["id"].encode()).digest() + b"\x45" + bytes(4) + bytes(16)
                + len(self.id).to_bytes(2, "big") + self.id + key)
        attestation = (b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x59" + len(data).to_bytes(2, "big") + data)
        return {"id": b64(self.id), "rawId": b64(self.id), "type": "public-key",
                "response": {"clientDataJson": b64(client), "attestationObject": b64(attestation)}}

    def sign(self, options, origin):
        self.count += 1
        client = self.client("webauthn.get", options["challenge"], origin)
        data = hashlib.sha256(options["rpId"].encode()).digest() + b"\x05" + self.count.to_bytes(4, "big")
        signature = subprocess.run(["openssl", "dgst", "-sha256", "-sign", str(self.path)], check=True,
                                   input=data + hashlib.sha256(client).digest(), capture_output=True).stdout
        return {"id": b64(self.id), "rawId": b64(self.id), "type": "public-key",
                "response": {"clientDataJson": b64(client), "authenticatorData": b64(data),
                             "signature": b64(signature), "userHandle": None}}


def confined(pid):
    """Whether the operating system confines this process: True, False, or None when it has gone."""
    if sys.platform == "darwin":
        library = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
        library.sandbox_check.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int]
        answer = library.sandbox_check(pid, None, 0)
        return None if answer < 0 else answer == 1
    try:
        status = Path(f"/proc/{pid}/status").read_text()
    except OSError:
        return None
    return bool(re.search(r"^Seccomp:\s*2$", status, re.M)) and bool(re.search(r"^NoNewPrivs:\s*1$", status, re.M))
