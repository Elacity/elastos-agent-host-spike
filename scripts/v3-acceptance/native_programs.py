"""CORE-1: every native program that Home starts is refused when it was changed, one after the other.

Nobody writes the list by hand: it is the installed Home's own signed release list, and what the operating system shows
of the running Home says which of those programs Home really starts, in the process a person starts and in the one that
runs apps. A program that Home neither starts nor refuses has to be named below with the reason, so a new one cannot
come without a test. path-02 calls `prove`.
"""
import ctypes
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

from v3home import PERSON, ROOT, NoResult, Outside, no_root, said, sha, table_of_processes

# In the release list of a Home, but nothing in a running Home starts it.
NOT_STARTED = {"shell": "no process of Home starts it", "operator-drive-adapter": "no process of Home starts it",
               "site-provider": "a command for a website starts it", "tunnel-provider": "so does a public gateway",
               "availability-provider": "only with a setting that a person's start does not pass on",
               "elastos-home-icon": "the person starts it, and it starts Home",
               "browser-vz-engine-supervisor": "only Browser does, and path 2 changes it there"}
# In the shipped list, but not in a Home of these tests, because this repository does not build it.
NOT_HERE = {"llama-server": "path 14 starts the shipped one", "media-tools": "the two programs in it are changed below",
            "cloudflared": "tunnel-provider starts it, and no process of Home starts that"}
MEDIA_TOOLS = "ffmpeg", "ffprobe"


def listed(home):
    """{name: its signed SHA-256} of every single native program in this Home's own release list."""
    rows, key = json.loads((home.data / "components.json").read_text())["external"], home.platform_key()
    found = {}
    for name, row in rows.items():
        here = row.get("platforms", {}).get(key, {})
        if (here.get("install_path") or row.get("install_path")) == f"bin/{name}":
            found[name] = here["checksum"].split(":")[1]
    return found


def from_archive(home, name):
    row = json.loads((home.data / "components.json").read_text())["external"][name]
    return "extract_path" in row["platforms"][home.platform_key()]


CLOSED = object()  # a process that nobody of its own user may look at


def executable(pid):
    """The file that this process runs, or None when it has ended. Linux can start a program from an open file, and a program
    can write any words there, so its command says nothing."""
    if sys.platform == "darwin":
        library, place = ctypes.CDLL("/usr/lib/libproc.dylib"), ctypes.create_string_buffer(4096)
        return Path(os.fsdecode(place.value)) if library.proc_pidpath(pid, place, 4096) > 0 else None
    file = Path(f"/proc/{pid}/exe")
    try:
        os.readlink(file)
    except PermissionError:
        return CLOSED
    except OSError:
        return None
    return file


def as_root_sees(pid):
    """The digest of what this process runs, or None. The part of Home that keeps the keys and the helper that opens protected
    content let nobody of their own user look at them. What they say of themselves proves nothing, so root reads it."""
    if no_root():
        raise Outside("tool", "only root may see which program a helper runs that is closed to its own user, and this user is not root "
                              "without a password")
    done = subprocess.run([*(["sudo", "-n"] if os.getuid() else []), "sha256sum", f"/proc/{pid}/exe"], capture_output=True, text=True)
    return done.stdout.split(" ")[0] if done.returncode == 0 else None


def running(home, digests):
    """[(name, process, whether the process that runs apps started it)] for what this Home started. The name is the
    program's in the list, "elastos", or that of a stranger with its whole command. A program is known by its content, and
    a stranger may call itself "elastos"."""
    rows, found = table_of_processes(), []
    names = {digest: name for name, digest in digests.items()}
    names[home.installed()] = "elastos"
    for name in digests:  # also a changed one
        names.setdefault(sha(home.data / "bin" / name), name)
    for pid, command in home.children():
        file = executable(pid)
        if file is None:
            continue  # it has ended
        try:
            name = names.get(as_root_sees(pid) if file is CLOSED else sha(file))
        except OSError:
            name = None
        above, apps = pid, False
        while above in rows:
            above, words = rows[above]
            apps = apps or " serve " in rows.get(above, (0, ""))[1]
        found.append((name or f"a stranger: {command}", pid, apps))
    return found


CONNECTOR = "wallet-walletconnect"


def whole(home):
    """What the release and its owner may add, so that Home starts the programs which need it: the settings that a
    release ships with its WalletConnect page, and protected content."""
    place = home.data / "capsules" / CONNECTOR
    shutil.copytree(ROOT / "capsules" / CONNECTOR, place, ignore=shutil.ignore_patterns("*.test.mjs", "node_modules"))
    pinned = json.loads((place / "vendor/adapter.json").read_text())
    (place / "vendor/connector.json").write_text(json.dumps(dict(
        {name: pinned[name] for name in ("sdk_package", "sdk_version", "sdk_sha256")},
        schema="elastos.walletconnect.connector/v1", project_id="a-project-of-this-test")))
    manifest = json.loads((home.data / "components.json").read_text())
    manifest["external"][CONNECTOR] = json.loads((ROOT / "components.json").read_text())["external"][CONNECTOR]
    (home.data / "components.json").write_text(json.dumps(manifest, sort_keys=True) + "\n")
    for config in home.folder.rglob("config.toml"):
        with config.open("a") as file:
            file.write("protected_content = true\n")
    home.complete()  # with a kubo that only runs, so that ipfs-provider and kubo start here too


def import_media_tools(home):
    """The two programs of the media helper, as `elastos setup` leaves them: without them Home never starts that helper.
    Setup itself wants a release that it can fetch from, so the test writes the files, with stand-ins for the two."""
    place = (home.data / "protected-content/media-provider").resolve()
    for folder in (place.parent, place, place / "tools", place / "staging"):
        folder.mkdir(mode=0o700, exist_ok=True)
    for name in MEDIA_TOOLS:
        (place / "tools" / name).write_text("#!/bin/sh\nexit 1\n")
        (place / "tools" / name).chmod(0o500)
    for name, content in (
            ("tools.sha256.json", dict({name: sha(place / "tools" / name) for name in MEDIA_TOOLS},
                                       schema="elastos.protected-content.media-tool-pins/v1")),
            ("config.json", dict(
                {f"{name}_path": str(place / "tools" / name) for name in MEDIA_TOOLS},
                schema="elastos.protected-content.media-provider-config/v1", staging_root=str(place / "staging"),
                output_profile="browser_fmp4_h264_v1", timeout_ms=60000, max_stdio_bytes=65536,
                max_input_bytes=1 << 20, max_output_part_bytes=1 << 20, max_duration_secs=60, max_source_width=640,
                max_source_height=480, max_source_fps=30, max_segment_count=16, max_total_output_bytes=1 << 24))):
        (place / name).write_text(json.dumps(content))
        (place / name).chmod(0o600)
    return place / "tools"


def left_out(home, digests):
    """What the shipped list has for this system and this Home does not, without Browser's own programs."""
    shipped, key = json.loads((ROOT / "components.json").read_text()), home.platform_key()
    native = {name for name, row in shipped["external"].items() if key in row.get("platforms", {}) and not
              (row["platforms"][key].get("install_path") or row["install_path"]).startswith("capsules/")}
    return sorted(native - set(digests) - set(shipped["profiles"]["browser-host"]["components"]) - {"browser-vm-image"})


def plain(text):
    return re.sub(r"\x1b\[[0-9;]*m", "", text)


class Since:
    """What the logs of both processes say from now on. The process for apps does not run yet, so its log is emptied."""
    def __init__(self, home):
        if (home.data / "logs/runtime.log").is_file():
            (home.data / "logs/runtime.log").write_text("")
        self.logs = [home.folder / "home.log",
                     *(home.data / name for name in ("update-controller/runtime.log", "logs/runtime.log"))]
        self.sizes = [log.stat().st_size if log.is_file() else 0 for log in self.logs]

    def words(self):
        text = ""
        for log, size in zip(self.logs, self.sizes):
            if log.is_file():
                with log.open("rb") as file:
                    file.seek(size if log.stat().st_size >= size else 0)  # a new start may begin a log again
                    text += file.read().decode(errors="replace")
        return plain(text)


def prove(home, add_app, changed_file, person_start_refused, refusal, tool_refusal):
    """`refusal(name)` is a pattern for Home's own words about a changed program, and `tool_refusal` what it says about
    one that a helper starts."""
    digests = listed(home)
    absent = [name for name in left_out(home, digests) if name not in NOT_HERE]
    print("In the shipped list, but not in this Home:", absent, "and", sorted(NOT_HERE), file=sys.stderr)
    if absent and os.environ.get("V3_BUILD") == "shipped":
        raise NoResult(f"these programs of a release are not in this Home, so nobody looks at them: {absent}")

    def names(apps):
        rows = running(home, digests)
        strange = {name for name, _, _ in rows if name not in digests and name != "elastos"}
        assert not strange, f"Home runs programs that its signed list does not name: {sorted(strange)}"
        return {name for name, _, for_apps in rows if for_apps == apps} & set(digests)

    def open_app():
        """The app from Home's launcher, on the screen: whether it opened."""
        answer = home.post("/api/apps/home/launch", {"target": "notes-demo", "query": {"home_origin": home.origin}})
        app = answer.json.get("capsule_id") if answer.status == 200 else None
        if app:
            home.frame(app, "Presses: 0.")
        return bool(app)
    imported = import_media_tools(home)
    home.start()
    home.enrol()
    first = names(False)
    add_app(home)
    second = names(True)
    print("Home starts", sorted(first), "and for apps", sorted(second), file=sys.stderr)
    if not ("elastos-component-worker" in second and "did-provider" in first & second and "media-provider" in first):
        raise NoResult(f"the test does not see what Home starts: {sorted(first)}, for apps {sorted(second)}")

    # Changed before Home starts. What only apps need is not looked at yet by the quick start.
    home.stop()
    for name in sorted(digests if PERSON else set(digests) - (second - first)):
        put_back, since = changed_file(home.data / "bin" / name), Since(home)
        try:
            # A person's start compares every part of the list, also one that nothing starts, but not what came in an
            # archive. There Home starts, and its own check has to refuse the program.
            if PERSON and not from_archive(home, name):
                person_start_refused(home, name, not_fetched=True)
                continue
            home.start()
            told = home.until(lambda: re.search(refusal(name), since.words()), 5 if name in NOT_STARTED else 120)
            assert told or name in NOT_STARTED, \
                f"Home does not say that it refused the changed {name}: {said(since.words())}"
            assert name not in names(False), f"Home started the changed {name}"
            assert "panicked at" not in since.words(), f"with a changed {name} a program crashed: {said(since.words())}"
        finally:
            home.stop()
            put_back()

    # The media helper's two programs. Setup wrote down what they were, and Home starts the helper only with these.
    for name in MEDIA_TOOLS:
        put_back, since = changed_file(imported / name), Since(home)
        try:
            home.start()
            assert home.until(lambda: re.search(f"Could not prepare media-provider: .*{name} was refused: {tool_refusal}",
                                                since.words()), 120), \
                f"Home does not say that it refused the changed {name}: {said(since.words())}"
            assert "media-provider" not in names(False), f"Home started the media helper with a changed {name}"
        finally:
            home.stop()
            put_back()

    # Changed after Home started, and before the process for apps does: a person's start has checked and repaired
    # everything by then, so only that process and Home beside it can refuse the program.
    for name in sorted(second):
        home.start()
        put_back, since = changed_file(home.data / "bin" / name), Since(home)
        try:
            opened = open_app()
            assert home.until(lambda: re.search(refusal(name), since.words()), 120), \
                f"nobody says that the changed {name} was refused for apps: opened {opened}, {said(since.words())}"
            assert name not in names(True), f"the changed {name} started where apps run"
            assert "panicked at" not in since.words(), f"with a changed {name} a program crashed: {said(since.words())}"
        finally:
            home.stop()
            put_back()

    # The same Home with the signed files starts every one of them again, so each refusal was about the change.
    home.start()
    assert open_app(), "the app does not open after the files were put back"
    again = []

    def the_same():
        """Beside them a worker of Home can compile an app ahead for a moment. It ends by itself."""
        again[:] = [names(False), names(True)]
        return again == [first, second]
    home.until(the_same)
    assert again == [first, second], f"after the files were put back Home starts {again}, not {(first, second)}"
    home.stop()
    return first | second, sorted(set(digests) - first - second)
