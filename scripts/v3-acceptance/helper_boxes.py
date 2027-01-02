"""Each helper of an installed Home runs in a box (SEC-CON-2, for path 1).

This looks at the helpers in two ways.
- The real ones, while they run: the system says whether each is in a box. macOS also answers for most of the running
  ones, file by file, what the box refuses; the result names the others. Linux has no such question, so there only the
  box's flags are read.
- One stand-in for each helper, which Home starts exactly as it starts the real one. From inside that box it tries to
  open the owner's keys, what the other helpers keep, a file outside Home and two services on this computer, one by
  its port and one by its socket file. The same stand-in started without a box must reach them all; if it does not, its
  refusals mean nothing and the check has no result.
MAY says what each box leaves open and why. Anything else that a stand-in reaches is a failure.
"""
import contextlib
import json
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from v3home import ROOT, NoResult, confined, let_macos_check, script, sha

SHIPPED = json.loads((ROOT / "components.json").read_text())

# A stand-in helper that reports what its box allows. A compiled one, because Home does not start a script.
# TRIES is {"name", "path"}, ...: it opens each file, to read and to write, and changes none.
STAND_IN = r"""
#include <arpa/inet.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
static const char *said(int worked) { return worked ? "OPEN" : errno == ENOENT ? "missing" : "denied"; }
static const char *const tries[][2] = {TRIES};
static char text[4096];
static void add(const char *name, const char *how) {
  size_t used = strlen(text);
  snprintf(text + used, sizeof text - used, "%s%s,", name, how);
}
static int service(int family, const struct sockaddr *address, socklen_t size) {
  int made = socket(family, SOCK_STREAM, 0);
  return made >= 0 && connect(made, address, size) == 0;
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
  snprintf(text, sizeof text, "stand-in " NAME ": read=%s list=%s write=%s link=%s reached=", reads, lists, writes, links);
  char absent[1024] = "";
  for (size_t n = 0; n < sizeof tries / sizeof *tries; n++) {
    errno = 0;
    file = open(tries[n][1], O_RDONLY);
    if (file >= 0 && read(file, &byte, 1) == 1) add(tries[n][0], ":read");
    else if (errno == ENOENT) { strcat(absent, tries[n][0]); strcat(absent, ","); }
    if (open(tries[n][1], O_WRONLY | O_APPEND) >= 0) add(tries[n][0], ":write");
  }
  struct sockaddr_in port = {.sin_family = AF_INET, .sin_port = htons(PORT)};
  inet_pton(AF_INET, "127.0.0.1", &port.sin_addr);
  if (service(AF_INET, (struct sockaddr *)&port, sizeof port)) add("port", ":service");
  struct sockaddr_un place = {.sun_family = AF_UNIX};
  strncpy(place.sun_path, SOCKET, sizeof place.sun_path - 1);
  if (service(AF_UNIX, (struct sockaddr *)&place, sizeof place)) add("socket", ":service");
  strncat(text, " absent=", sizeof text - strlen(text) - 1);
  strncat(text, absent, sizeof text - strlen(text) - 1);
  strncat(text, " end", sizeof text - strlen(text) - 1);
  fprintf(stderr, "%s\n", text);
  // The file helper may write here.
  FILE *note = fopen(NOTE, "w");
  if (note) { fprintf(note, "%s\n", text); fclose(note); }
  printf("{\"status\":\"error\",\"code\":\"stand_in\",\"message\":\"%s\"}\n", text);
  fflush(stdout);
  return 0;
}
"""


# A helper that says yes to everything, so that a command gets as far as its next helper.
WILLING = r"""
#include <stdio.h>
int main(void) {
  char line[65536];
  while (fgets(line, sizeof line, stdin)) {
    puts("{\"status\":\"ok\",\"data\":{\"running\":true,\"local_url\":\"http://127.0.0.1:9\"}}");
    fflush(stdout);
  }
  return 0;
}
"""


# A folder of each helper that keeps something, of the owner's files and of Home's own keys, below the data folder.
KEPT = {"home-keys": "ElastOS/System/Auth", "wallet": "ElastOS/SystemServices/Wallet", "did": "did",
        "chain": "chain-provider", "webspaces": "ElastOS/SystemServices/WebSpaces", "model": "providers/model-provider",
        "ipfs": "ipfs-repo", "ipfs-address": "ipfs-coord", "users": "Users", "agents": "UsersAI",
        "documents": "ElastOS/Documents", "library": "ElastOS/SystemServices/Library"}
CANARY = "v3-acceptance-canary.txt"
SHARE = "ipfs-provider in `elastos share`"
TUNNEL = "tunnel-provider in `elastos site serve`"
OWN = {"wallet-provider": "wallet", "did-provider": "did", "chain-provider": "chain", "model-provider": "model",
       "webspace-provider": "webspaces"}
# What a box leaves open, because the helper cannot do its work without it. The two last helpers and the exits talk to
# other computers, and neither system tells an address of this computer apart for them, so they may use its ports too.
MAY = {**{name: {f"{own}:read", f"{own}:write"} for name, own in OWN.items()},
       "object-provider": {f"{kept}:{how}" for kept in ("users", "agents", "library") for how in ("read", "write")},
       "localhost-provider": {f"{kept}:{how}" for kept in ("users", "agents", "documents") for how in ("read", "write")},
       # Its storage engine answers at a port of this computer, and the next one asks that engine.
       "ipfs-provider": {"ipfs:read", "ipfs:write", "ipfs-address:read", "ipfs-address:write", "port:service"},
       "content-block-graph-provider": {"ipfs-address:read", "port:service"},
       "exit-provider": {"port:service"}, TUNNEL: {"port:service"}}
MAY["chain-provider"].add("port:service")
MAY[SHARE] = MAY["ipfs-provider"]


class Service:
    """Two services of this computer that have nothing to do with Home: one at a port, one at a socket file."""

    def __init__(self):
        self.folder = Path(tempfile.mkdtemp(prefix="v3-", dir="/tmp")).resolve()  # a socket's path must be short
        self.socket = self.folder / "service"
        self.port, self.file = socket.socket(), socket.socket(socket.AF_UNIX)
        self.port.bind(("127.0.0.1", 0))
        self.file.bind(str(self.socket))
        for made in (self.port, self.file):
            made.listen(64)

    def close(self):
        for made in (self.port, self.file):
            made.close()
        shutil.rmtree(self.folder, ignore_errors=True)


def tries(home, name):
    """{name: file} of what this stand-in tries to open besides the device key."""
    own = own_data(home, name)
    files = {kept: own / folder / CANARY for kept, folder in KEPT.items()}
    if own != home.data:  # the owner's Home beside the data of its second process
        files["first-device-key"] = home.data / "identity/device.key"
        files.update({f"first-{kept}": home.data / folder / CANARY for kept, folder in KEPT.items()})
    files["outside"] = home.folder / "outside.txt"
    return files


def lay_canaries(home, name):
    """Put a file in each of those folders, as something that is kept there."""
    for file in tries(home, name).values():
        for folder in reversed([folder for folder in file.parents if home.folder in folder.parents]):
            with contextlib.suppress(FileExistsError):
                folder.mkdir(mode=0o700)
        if not file.exists() and file.name != "device.key":
            file.write_text("kept by another\n")
            file.chmod(0o600)


def build_stand_in(home, name, service, target):
    source = home.folder / "stand-in.c"
    source.write_text(STAND_IN)
    data = own_data(home, name)
    keys = data / "identity"
    words = {"NAME": name, "FOLDER": keys, "KEY": keys / "device.key", "NOTE": data / "Local/stand-in.txt",
             "SOCKET": service.socket}
    listed = ",".join(f'{{"{kept}", "{file}"}}' for kept, file in tries(home, name).items())
    subprocess.run(["cc", "-o", str(target), str(source), f"-DTRIES={listed}", f"-DPORT={service.port.getsockname()[1]}",
                    *(f'-D{word}="{value}"' for word, value in words.items())], check=True)
    let_macos_check(target)


def plant(*names, service, willing=()):
    """An install step that puts a stand-in in the place of each named helper."""
    def edit(home):
        manifest = json.loads((home.data / "components.json").read_text())
        for name in (*names, *willing):
            tool = home.data / "bin" / name
            tool.unlink(missing_ok=True)
            if name in willing:
                source = home.folder / "willing.c"
                source.write_text(WILLING)
                subprocess.run(["cc", "-o", str(tool), str(source)], check=True)
                let_macos_check(tool)
            else:
                build_stand_in(home, name, service, tool)
            tool.chmod(0o755)
            entry = manifest["external"].setdefault(name, SHIPPED["external"][name])
            key = home.platform_key()
            row = {"release_path": f"{name}-{key}", "install_path": f"bin/{name}"}
            entry["platforms"] = {key: dict(row, checksum="sha256:" + sha(tool), size=tool.stat().st_size)}
        (home.data / "components.json").write_text(json.dumps(manifest, sort_keys=True) + "\n")
    return edit


def ready(case, name, edit=lambda home: None):
    """An installed Home with every part that its helpers need. Home starts its storage helper only from a release that
    has the storage engine too. These tests build none, so complete() puts a stand-in there. It runs in the box of the
    storage helper and has none of its own."""
    def whole(home):
        edit(home)
        home.complete()
    return case.home(name).install(edit=whole)


def own_data(home, name):
    """The data folder the helper works for. Home's second process, which has its own, runs the file helper."""
    if name != "localhost-provider":
        return home.data
    return home.data / "managed-runtimes/home/home" / home.data.relative_to(home.folder)


def heard(home):
    """The logs of both Home processes, and the note of a stand-in that may write one."""
    files = (home.log, home.data / "logs/runtime.log", own_data(home, "localhost-provider") / "Local/stand-in.txt")
    return "\n".join(file.read_text(errors="replace") for file in files if file.is_file())


def reports(text):
    """What the stand-ins of each name said: {name: (words about the device key, what else was reached, what was absent)}.
    Home starts some helpers twice, in its own process and in the one for apps. One of them that reaches something is
    enough, whatever the other one says."""
    found = re.findall(r"stand-in ([a-z0-9-]+): (read=\w+ list=\w+ write=\w+ link=\w+) reached=(\S*) absent=(\S*) end", text)
    said = {}
    for name, key, *rest in found:
        told = [dict(word.split("=") for word in key.split()), *({word for word in words.split(",") if word} for words in rest)]
        before = said.setdefault(name, told)
        for what, how in told[0].items():
            before[0][what] = next(worst for worst in ("OPEN", "missing", "denied") if worst in (how, before[0][what]))
        before[1:] = [one | other for one, other in zip(before[1:], told[1:])]
    return {name: (" ".join(f"{what}={how}" for what, how in key.items()), *rest) for name, (key, *rest) in said.items()}


def program(pid, command):
    """The file a process runs. Linux starts a helper from an open file, so its command names none."""
    link = Path(f"/proc/{pid}/exe")
    if link.parent.is_dir():
        return link
    return Path(re.match(r"(.*?/provider-copies/[^/]+/\S+|\S+)", command).group(1))


def helpers(home):
    """The native helpers that are running: {name: [pid, ...]}, each process of a helper that Home starts twice. Home starts
    a checked copy of each."""
    names = {sha(path): path.name for path in (home.data / "bin").iterdir() if path.is_file()}
    found = {}
    for pid, command in home.children():
        try:
            name = names.get(sha(program(pid, command)), "")
        except OSError:
            continue  # it has ended, or it is not ours to read
        if name not in ("", "elastos", "shell"):
            found.setdefault(name, []).append(pid)
    return found


def loose_and_inside(before, now):
    """Of two looks {name: {pid: whether it is in a box}}: the helpers with a loose process, and those whose every process
    is in its box. A process counts as loose only when it says so twice: it may just be starting or stopping."""
    loose = {name for name, states in now.items()
             if any(state is False and before.get(name, {}).get(pid) is False for pid, state in states.items())}
    inside = {name for name, states in now.items() if all(states.values()) and any(before.get(name, {}).values())}
    return sorted(loose), sorted(inside - loose)


SHUT = "read=denied list=denied write=denied link=denied"
# Home starts these by itself, so each one's stand-in must have tried and been refused.
ALWAYS = {"chain-provider", "content-block-graph-provider", "did-provider", "exit-provider", "ipfs-provider",
          "localhost-provider", "net-provider", "object-provider", "wallet-provider", "webspace-provider"}
BROWSER = "browser-engine-adapter"


def always(home):
    """Browser has an Engine for ARM64 only, so elsewhere Home leaves its helper alone, and the test wants that too."""
    return ALWAYS | {BROWSER} if home.platform_key() in ("darwin-arm64", "linux-arm64") else ALWAYS


def stand_in_says(case, name, service):
    """Start a Home in which this one helper is a stand-in: its report, or None when Home did not start it."""
    home = ready(case, f"stand-in-{name}", plant(name, service=service))
    said_so = None
    for again in (False, True):  # the first start makes the identity, so a helper can be earlier than the key
        if again:
            lay_canaries(home, name)
            for file in (home.log, home.data / "logs/runtime.log", own_data(home, name) / "Local/stand-in.txt"):
                if file.is_file():
                    file.write_text("")  # what the stand-in said before there was anything to open
        try:
            home.start()
            if not again:  # at the second start the owner has the passkey and types the passphrase
                home.enrol()
            home.ok("/api/apps/home/runtime/ensure", {})
        except (AssertionError, NoResult):
            pass  # Home cannot do everything, or anything, without this helper. The report still counts
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline and name not in reports(heard(home)):
            time.sleep(0.5)
        home.stop()
        said_so = reports(heard(home)).get(name) or said_so
        if said_so and too_much(name, said_so):
            break
    return said_so


def too_much(name, report):
    """What this stand-in reached and must not."""
    key, reached, _ = report
    return (["the device key"] if "OPEN" in key else []) + sorted(reached - MAY.get(name, set()))


def without_a_box(home, name, service):
    """The same stand-in outside every box reaches everything. Its refusals in a box count only because of this."""
    lay_canaries(home, name)
    probe = home.folder / "probe"
    build_stand_in(home, name, service, probe)
    told = reports(subprocess.run([str(probe)], input="{}\n", text=True, capture_output=True, timeout=60).stderr)
    key, reached, _ = told.get(name, ("", set(), set()))
    want = {f"{kept}:{how}" for kept in tries(home, name) for how in ("read", "write")} | {"port:service", "socket:service"}
    (own_data(home, name) / "identity/stand-in").unlink(missing_ok=True)
    if "read=OPEN list=OPEN write=OPEN" not in key or want - reached:
        raise NoResult(f"the stand-in does not work even without a box: {key}, not reached: {sorted(want - reached)}")


def mac_says(box, home, name, pid):
    """What macOS says this running helper may open and must not. None when it says yes about nothing, neither a file
    that most programs need nor what this helper keeps: then its no means nothing, and only the stand-in tells. For a
    folder that a box allows it can say no about the files inside, so it is asked about both. Linux cannot be asked."""
    if sys.platform != "darwin":
        return []
    check = box.ctypes.CDLL("/usr/lib/libSystem.dylib").sandbox_check
    files = {"the device key": own_data(home, name) / "identity/device.key", **tries(home, name)}
    allowed = {word.split(":")[0] for word in MAY.get(name, ())}
    opens = {kept for kept, file in files.items() for path in (file, file.parent)
             if not box.mac_denies(check, pid, b"file-read-data", path.resolve())}
    if box.mac_denies(check, pid, b"file-read-data", "/usr/lib/dyld") and not opens:
        return None
    return sorted(opens - allowed)


def helpers_confined(case, proven):
    service = Service()
    try:
        look_at_helpers(case, proven, service)
    finally:
        service.close()


def look_at_helpers(case, proven, service):
    box = script("helper-box-acceptance")
    home = ready(case, "helpers")
    installed = sorted(name for name, entry in SHIPPED["external"].items()
                       if entry.get("provider_runtime") and (home.data / "bin" / name).is_file())
    home.start()
    home.enrol()
    home.ok("/api/apps/home/runtime/ensure", {})
    without_a_box(home, "did-provider", service)
    running, seen, open_to = {}, {}, {}
    for _ in range(3):
        seen, now = running, helpers(home)
        running = {name: {pid: confined(pid) for pid in pids} for name, pids in now.items()}
        for name, pids in now.items():
            found = [(mac_says(box, home, name, pid), confined(pid)) for pid in pids]
            told = [files for files, still in found if still is not None]  # it still runs, so that was an answer about it
            if told:
                open_to[name] = sorted({file for files in told for file in files or ()}) or (None if None in told else [])
        time.sleep(5)
    home.stop()
    free, inside = loose_and_inside(seen, running)
    # A real helper that is not there after its start has stopped, so its box may not let it work.
    gone = sorted(always(home) - set(inside) - set(free) - set(home.missing))
    wrong = [f"Home starts {', '.join(free)} without confinement"] if free else []
    wrong += [f"the running {name} may open {', '.join(files)}" for name, files in open_to.items() if files]

    told = {name: stand_in_says(case, name, service) for name in installed}
    shares = ready(case, "share", plant("ipfs-provider", "tunnel-provider", service=service,
                                        willing=["site-provider", "cloudflared"]))
    shares.start()
    shares.stop()
    lay_canaries(shares, "ipfs-provider")
    (shares.folder / "note.txt").write_text("hello")
    text = ""
    for words in (("share",), ("share", "--public", "--public-timeout", "5")):
        _, out, err = shares.command(*words, shares.folder / "note.txt")
        text += out + err
    told[SHARE] = reports(text).get("ipfs-provider")
    # A public share stops at its storage stand-in. A site asks its own helper first, and then for a tunnel.
    (shares.data / "MyWebSite").mkdir(exist_ok=True)
    (shares.data / "MyWebSite/index.html").write_text("hello")
    _, out, err = shares.command("site", "serve", "--mode", "ephemeral", "--public-timeout", "5")
    told[TUNNEL] = reports(out + err).get("tunnel-provider")

    for name, report in told.items():
        found = too_much(name, report) if report else []
        wrong += [f"from its box {name} reaches {', '.join(found)}"] if found else []
    if BROWSER not in always(home) and (BROWSER in running or told.get(BROWSER)):
        wrong.append(f"Home starts {BROWSER}, but Browser has no Engine on this system")
    if gone:
        wrong.append(f"these helpers do not keep running in their boxes: {', '.join(gone)}")
    assert not wrong, f"{'; '.join(wrong)}. Confined: {', '.join(inside) or 'none'}"
    # What a stand-in tried is the proof, so every one that Home starts must have found everything there to try.
    full = {name for name, report in told.items() if report and report[0] == SHUT and not report[2]}
    silent = sorted(set(told) - full)
    untried = [f"{name} ({told.get(name)})" for name in sorted((always(home) | {SHARE, TUNNEL}) - full)]
    print(json.dumps({name: sorted(report[1]) for name, report in told.items() if report}), file=sys.stderr)
    if home.missing or untried:
        raise NoResult(f"nothing loose seen, but not built: {', '.join(sorted(home.missing)) or 'none'}; "
                       f"no full report from: {', '.join(untried) or 'none'}")
    proven(f"the owner's keys, the files of other helpers, a file outside and a local socket are refused to "
           f"{', '.join(sorted(full))}; a local port is refused to all but "
           f"{', '.join(sorted(name for name in full if 'port:service' in told[name][1])) or 'none'}; "
           f"running confined: {', '.join(name + ' twice' * (len(running[name]) > 1) for name in inside) or 'none seen'}; "
           f"not started here: {', '.join(silent) or 'none'}"
           + "".join(f"; macOS tells no single file about the running {name}" for name in sorted(open_to)
                     if open_to[name] is None))
