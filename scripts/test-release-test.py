#!/usr/bin/env python3
"""scripts/test-release.py and the part of its installer that scripts/install.sh does not have."""
import argparse
import contextlib
import fcntl
import functools
import hashlib
import http.server
import importlib.util
import io
import json
import os
import platform as computer
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
spec = importlib.util.spec_from_file_location("test_release", SCRIPTS / "test-release.py")
tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tool)
OURS, THEIRS = "did:key:z6MkTestHome", "did:key:z6MkTheirs"
ADDRESS = "https://example.invalid/files/latest"
PLATFORM = "aarch64-linux"
SIZES = {name: 1000 for name in tool.inputs.PLATFORMS}
TEMPLATE = (SCRIPTS / "install.sh").read_text()
OWN = (SCRIPTS / "test-release-installer.sh").read_text()
LOCK, JOURNAL = ".elastos.install.lock", ".elastos.update-journal.json"


def sha(data):
    return hashlib.sha256(data).hexdigest()


class Person(unittest.TestCase):
    """A person's folder, the finished installer, and ways to run it."""
    did = OURS
    # The installer refuses a place below a folder that everybody can write in, as /tmp is on Linux.
    base = ROOT / "target/installer-sandboxes"

    def setUp(self):
        self.base.mkdir(parents=True, exist_ok=True)
        folder = tempfile.TemporaryDirectory(dir=self.base)
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.script = self.folder / "install.sh"
        self.script.write_text(self.installer())

    def installer(self):
        return tool.installer(TEMPLATE, OWN, OURS, ADDRESS, tool.LEFT_OUT, SIZES)

    def bash(self, words, *args):
        """The functions of the finished installer, as it runs them."""
        lines = self.script.read_text().replace('if [[ "${BASH_SOURCE[0]:-$0}" == "$0" ]]; then main "$@"; fi', words)
        return subprocess.run(["/bin/bash", "-c", lines, "install.sh", *map(str, args)], capture_output=True, text=True,
                              timeout=60, env={"PATH": os.environ["PATH"], "HOME": str(self.folder)}, check=False)

    def home(self, publisher, folder=".local/bin", name="home"):
        """A person's folder with a Home of this publisher: its program, its parts, and what the person has in it."""
        person = self.folder / name
        data = person / ("Library/Application Support/elastos" if sys.platform == "darwin" else ".local/share/elastos")
        program = person / folder / "elastos"
        source = {"publisher_dids": [publisher], "installed_version": "3.0.0-alpha.1+elacity-test", "install_path": str(program)}
        files = {program: "#!/bin/sh\n", data / "sources.json": json.dumps({"sources": [source]}), data / "components.json": "{}",
                 data / "installation/release.json": "{}", data / "bin/shell": "a helper", data / "capsules/home/index.html": "a page",
                 data / "identity/device.key": "a key", data / "Users/maya/note.md": "a note"}
        for path, words in files.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(words)
        program.chmod(0o755)
        return person, data, program

    def run_it(self, person, *options, script=None, **env):
        """The whole installer, as this person runs it."""
        return subprocess.run(["/bin/bash", str(script or self.script), *map(str, options)], capture_output=True, text=True, timeout=60,
                              cwd=person, check=False,
                              env={"PATH": os.environ["PATH"], "HOME": str(person), "PYTHONDONTWRITEBYTECODE": "1", **env})

    def every_byte(self, folder):
        found = {}
        for path in [folder, *folder.rglob("*")]:
            info = path.lstat()
            found[str(path)] = (info.st_mode, info.st_ino, info.st_mtime_ns, path.read_bytes() if path.is_file() else None)
        return found

    def files(self, folder):
        return {str(path.relative_to(folder)): path.read_bytes() for path in folder.rglob("*") if path.is_file()}


class Installer(Person):
    def test_it_knows_only_this_publisher_this_channel_and_this_address(self):
        text = self.script.read_text()
        self.assertEqual(subprocess.run(["/bin/bash", "-n", str(self.script)], check=False).returncode, 0)
        self.assertEqual(re.findall(r"^ALLOWED_CHANNELS=.*", text, re.M), ['ALLOWED_CHANNELS=("elacity-test")'])
        self.assertIn(f'MAINTAINER_DID="${{ELASTOS_MAINTAINER_DID:-{OURS}}}"', text)
        self.assertIn(f'PUBLISHER_GATEWAY="${{ELASTOS_PUBLISHER_GATEWAY:-{ADDRESS}}}"', text)
        self.assertNotRegex(text, "__(MAINTAINER_DID|PUBLISHER_GATEWAY|HEAD_CID|SOURCE_CONNECT_TICKET|PUBLISHER_NODE_ID|IPNS_NAME)__")
        self.assertNotIn(tool.official_did(), text)
        self.assertNotIn(tool.CHANNEL, TEMPLATE)
        said = subprocess.run(["/bin/bash", str(self.script), "--help"], capture_output=True, text=True, check=False).stdout
        self.assertIn(tool.CHANNEL, said)
        self.assertNotIn("canary", said)
        self.assertIn("Setup then opens Home", said)
        self.assertNotRegex(said, r"Carrier|\bDID\b|aintainer key|release source|that source|UDP port|(?i:internet|network)")
        printed = re.findall(r"^ *(?:echo|info|warn|ok|step) .*", text, re.M)
        self.assertGreater(len(printed), 50)
        self.assertEqual([line for line in printed if re.search(r"Carrier|\bDID\b|aintainer key|release source|that source|UDP port|(?i:internet|network)", line)], [])
        # Some people read the script before they run it, and an error names the file that did not come.
        self.assertNotIn("Carrier", text.partition("set -euo pipefail")[0])
        self.assertNotIn("/artifacts/", text)

    def test_a_changed_installer_is_noticed(self):
        with self.assertRaisesRegex(ValueError, "install.sh changed"):
            tool.installer(TEMPLATE.replace('step 4 "Install"', 'step 4 "Install it"'), OWN, OURS, ADDRESS, tool.LEFT_OUT, SIZES)

    def test_it_leaves_the_home_of_another_publisher_alone(self):
        data, binary = self.folder / "data", self.folder / "bin/elastos"
        data.mkdir()
        binary.parent.mkdir()
        words = 'test_release_refuse_other_home "$1" "$2"'
        self.assertEqual(self.bash(words, data, binary).returncode, 0, "a new computer")

        def home(publishers):
            (data / "sources.json").write_text(json.dumps({"sources": [{"publisher_dids": publishers, "install_path": str(binary)}]}))
            return self.bash(words, data, binary)
        self.assertEqual(home([OURS]).returncode, 0, "an update of a test Home")
        for publishers in ([THEIRS], [OURS, THEIRS], []):
            refused = home(publishers)
            self.assertEqual(refused.returncode, 1, publishers)
            self.assertIn("Nothing was changed", refused.stderr)
        for broken in ("", "{}", "no list"):
            (data / "sources.json").write_text(broken)
            self.assertEqual(self.bash(words, data, binary).returncode, 1, broken)
        (data / "sources.json").unlink()
        binary.write_text("a program without its records")
        self.assertEqual(self.bash(words, data, binary).returncode, 1)

    def test_no_mode_touches_a_home_of_another_publisher(self):
        modes = [[], ["--install-only"], ["--isolated"], ["--uninstall"], ["--uninstall", "--remove-data"], ["--remove-data", "--uninstall"],
                 ["--maintainer-did", THEIRS], ["--uninstall", "--remove-data", "--maintainer-did", THEIRS]]

        def refuses(person, *also):
            before = self.every_byte(person)
            for mode in modes:
                for env in ({}, {"ELASTOS_MAINTAINER_DID": THEIRS}):
                    with self.subTest(person=person.name, mode=mode, env=env):
                        done = self.run_it(person, *mode, *also, **env)
                        self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
                        self.assertIn("Nothing was changed", done.stderr)
                        after = self.every_byte(person)
                        self.assertEqual({name for name in {*before, *after} if before.get(name) != after.get(name)}, set())
        official, data, program = self.home(THEIRS, name="official")
        refuses(official)
        refuses(official, "--install-dir", official / "tools")
        # The official uninstall leaves what the person has. That is still not ours.
        done = self.run_it(official, "--uninstall", script=SCRIPTS / "install.sh")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertFalse(program.exists() or (data / "sources.json").exists())
        self.assertTrue((data / "Users/maya/note.md").exists())
        refuses(official)
        # A program of somebody else beside a test Home.
        both, data, program = self.home(OURS, name="both")
        (both / "tools").mkdir()
        (both / "tools/elastos").write_text("the official program")
        refuses(both, "--install-dir", both / "tools")

    def test_a_test_home_goes_and_its_data_stays_a_test_homes(self):
        person, data, program = self.home(OURS)
        asks = f'test_release_refuse_other_home "{data}" "{program}"'
        for again in range(2):
            done = self.run_it(person, "--uninstall")
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            self.assertNotIn("sudo", done.stdout, "a test release has no Browser to turn off")
            left = {str(path.relative_to(data)) for path in data.rglob("*") if path.is_file()}
            self.assertEqual(left, {"identity/device.key", "Users/maya/note.md", "sources.json"})
            self.assertEqual(json.loads((data / "sources.json").read_text())["sources"][0]["installed_version"], "", "no version is installed")
            self.assertFalse(program.exists())
            self.assertEqual(self.bash(asks).returncode, 0, "the same test version can come back")
        # The official version takes the data over, and is removed again. Now the data is no test Home's.
        kept = self.every_byte(person)
        self.home(THEIRS)
        self.assertEqual(self.bash(asks).returncode, 1)
        self.assertEqual(self.run_it(person, "--uninstall", script=SCRIPTS / "install.sh").returncode, 0)
        self.assertEqual(self.bash(asks).returncode, 1)
        self.assertLess(set(self.every_byte(person)), set(kept))
        self.home(OURS)
        done = self.run_it(person, "--uninstall", "--remove-data")
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertFalse(data.exists() or program.exists())

    def test_what_a_first_install_left_is_no_other_home(self):
        words = 'test_release_refuse_other_home "$1" "$2"'
        data, program = self.folder / "data", self.folder / "elastos"
        (data / "managed-runtimes/home").mkdir(parents=True)
        self.assertEqual(self.bash(words, data, program).returncode, 0, "only empty folders")
        (data / "host-process.lock").touch()
        self.assertEqual(self.bash(words, data, program).returncode, 1, "a file of somebody")
        # The installer was stopped after it had placed the parts, and then while it put the program there.
        shutil.rmtree(data)
        self.assertEqual(self.bring()[0].returncode, 0)
        self.assertEqual(self.bash(words, data, program).returncode, 0)
        program.write_text("the program")
        self.assertEqual(self.bash(words, data, program).returncode, 0)
        self.assertEqual(self.bash(words, data, self.script).returncode, 1, "another program")

    def test_an_uninstall_that_cannot_begin_changes_nothing(self):
        person, data, program = self.home(OURS)
        modes = (["--uninstall"], ["--uninstall", "--remove-data"])

        def refused(words):
            before = self.files(person)
            for mode in modes:
                done = self.run_it(person, *mode)
                self.assertEqual(done.returncode, 1, done.stdout)
                self.assertIn(words, done.stderr)
                self.assertEqual(self.files(person), before, (words, mode))
        for state in ("installed", "its data stayed"):
            with self.subTest(state):
                with open(program.parent / LOCK, "w") as lock:
                    os.fchmod(lock.fileno(), 0o600)
                    fcntl.flock(lock, fcntl.LOCK_EX)
                    refused("an install or update is running")
                (program.parent / JOURNAL).write_text(json.dumps({
                    "schema": "elastos.install-transaction/v3", "transaction_id": "a" * 32,
                    "data_dir": os.path.realpath(data), "binary_basename": "elastos", "phase": "prepared",
                    "entries": [{"id": name, "original_sha256": "0f" * 32, "original_mode": 0o600,
                                 "staged_sha256": "0f" * 32, "staged_mode": 0o600}
                                for name in ("runtime_binary", "sources", "release_head", "release_manifest")]}))
                (program.parent / JOURNAL).chmod(0o600)  # as Home writes it
                refused("an install or update was interrupted")
                (program.parent / JOURNAL).unlink()
                aside = data.with_name("aside")
                data.rename(aside)
                data.symlink_to(aside)
                refused("is a link")
                data.unlink()
                aside.rename(data)
            self.assertEqual(self.run_it(person, "--uninstall").returncode, 0)

    def test_a_home_changes_only_together_with_its_program(self):
        for name, folder, other, said in (("usual", ".local/bin", ["--install-dir", "tools"], "~/.local/bin"), ("own", "my tools", [], None)):
            person, data, program = self.home(OURS, folder, name)
            before = self.every_byte(person)
            for mode in ([], ["--install-only"], ["--uninstall"], ["--uninstall", "--remove-data"]):
                with self.subTest(name, mode=mode):
                    done = self.run_it(person, *mode, *other)
                    self.assertEqual(done.returncode, 1, done.stdout)
                    self.assertIn("Nothing was changed", done.stderr)
                    self.assertIn("write --install-dir " + (said or str(program.parent).replace(" ", "\\ ")) + " after", done.stderr)
                    self.assertEqual(self.every_byte(person), before)
            self.assertTrue(program.exists())
            self.assertNotEqual(json.loads((data / "sources.json").read_text())["sources"][0]["installed_version"], "")
            self.assertEqual(self.run_it(person, "--uninstall", "--install-dir", program.parent).returncode, 0)
            self.assertFalse(program.exists() or (data / "capsules").exists())
            self.assertEqual(self.run_it(person, "--uninstall", *other).returncode, 0, "no program is left that this could part from its Home")

    def test_an_uninstall_asks_again_when_it_holds_the_lock(self):
        for publisher, place, words in ((THEIRS, ".local/bin", "not known to be this test Home"), (OURS, "tools", "was installed in")):
            person, data, program = self.home(publisher, name=place.replace("/", "-"))
            before = self.files(data)
            exported = re.search(r"^ *export -f installer_runtime_control.*$", self.script.read_text(), re.M)[0]
            done = self.bash(exported + '\nuninstall_files "$1" "$2" true', person / place, data)
            self.assertEqual(done.returncode, 1, done.stdout)
            self.assertIn(words, done.stderr)
            self.assertIn("nothing was removed", done.stderr)
            self.assertEqual(self.files(data), before)
            self.assertTrue(program.exists())

    @unittest.skipIf(os.geteuid() == 0, "root opens every folder")
    def test_a_removal_that_was_stopped_can_run_again(self):
        person, data, program = self.home(OURS)
        # A folder that cannot be opened is found before anything goes.
        closed = data / "folder/closed"
        closed.mkdir(parents=True)
        (closed / "file").touch()
        before = self.files(person)
        closed.chmod(0)
        try:
            self.assertEqual(self.run_it(person, "--uninstall", "--remove-data").returncode, 1)
        finally:
            closed.chmod(0o700)
        self.assertEqual({name: held for name, held in self.files(person).items() if name in before}, before)
        # The run ends when all has gone but the last.
        step = "            remove_tree_keeping_lock(data_dir, lock)\n            entries = []\n"
        text = self.script.read_text()
        self.assertEqual(text.count(step), 1)
        stopped = self.script.with_name("stopped.sh")
        stopped.write_text(text.replace(step, "            os.kill(os.getpid(), 9)\n"))
        self.assertEqual(self.run_it(person, "--uninstall", "--remove-data", script=stopped).returncode, 1)
        self.assertFalse(program.exists())
        self.assertEqual(self.files(data).keys(), {"sources.json"}, "it still says whose Home this is")
        done = self.run_it(person, "--uninstall", "--remove-data")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertFalse(data.exists())

    def bring(self, change=lambda members, parts: None, platform=PLATFORM):
        """Lay out a release with two parts for this system and one for another, change what arrives, and let the installer place it."""
        parts = [b"the app", b"the helper" * 100]
        names = ["*", tool.inputs.PLATFORMS[platform][0], "another-system"]
        rows = {f"part{n}": {"platforms": {name: {"release_path": f"{n}.tar.gz", "checksum": "sha256:" + sha(part), "size": len(part)}}}
                for n, (name, part) in enumerate(zip(names, [*parts, b"a part for another system"]))}
        listed = json.dumps({"external": rows}).encode()
        members = [["components.json", listed, tarfile.REGTYPE], *([sha(part), part, tarfile.REGTYPE] for part in parts)]
        change(members, parts)
        with tarfile.open(self.folder / "arrives.tar", "w") as archive:
            for name, data, kind in members:
                member = tarfile.TarInfo(name)
                member.type, member.size = kind, len(data) if kind == tarfile.REGTYPE else 0
                member.linkname = "" if kind == tarfile.REGTYPE else "/etc/passwd"
                archive.addfile(member, io.BytesIO(data))
        scratch, data = self.folder / "scratch", self.folder / "data"
        for folder in (scratch, data):
            folder.mkdir(exist_ok=True)
        (scratch / "release.json").write_text(json.dumps({"payload": {"platforms": {platform: {
            "components": {"sha256": sha(listed), "size": len(listed)}}}}}))
        shutil.rmtree(scratch / "capsules", ignore_errors=True)
        source = {"publisher_dids": [OURS], "installed_version": "3.0.0-alpha.1", "install_path": str(self.folder / "elastos")}
        (scratch / "sources.json").write_text(json.dumps({"sources": [source]}))
        done = self.bash(f'INSTALL_SCRATCH=$1 DATA_DIR=$2 COPY=$3 INSTALL_DIR=$4 PG={ADDRESS} PLATFORM={platform} RELEASE_VERSION=3 SOURCES_PATH=$1/sources.json\n'
                         'require_install_space() { :; }; fetch_url() { cp "$COPY" "${@: -2:1}"; }\n'
                         'test_release_fetch_parts; [[ -z "$(find "$DATA_DIR" -newer "$COPY" -type f)" ]] || die "too early"; test_release_place_parts',
                         scratch, data, self.folder / "arrives.tar", self.folder)
        record = json.dumps({"sources": [{**source, "installed_version": ""}]}).encode()
        return done, self.files(data), {"sources.json": record, **{f"capsules/.archives/{sha(part)}": part for part in [listed, *parts]}}

    def test_the_parts_lie_under_their_digests(self):
        for platform in tool.inputs.PLATFORMS:
            with self.subTest(platform):
                done, kept, whole = self.bring(platform=platform)
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertEqual({name: kept[name] for name in whole}, whole)
                self.assertLessEqual(len(kept), len(whole) + 2, "lists of the systems before")

    def test_only_signed_parts_are_kept(self):
        def other_bytes(members, parts):
            members[1][1] = b"THE APP"

        def other_size(members, parts):
            members[1][1] += b"!"

        def other_list(members, parts):
            members[0][1] = members[0][1].replace(b"part0", b"part9")

        def no_list(members, parts):
            members.pop(0)

        def unnamed(members, parts):
            members.append([sha(b"more"), b"more", tarfile.REGTYPE])

        def outside(members, parts):
            members.append(["../../sources.json", b"{}", tarfile.REGTYPE])

        def link(members, parts):
            members[1][2] = tarfile.SYMTYPE

        def twice(members, parts):
            members.append(members[1])

        def one_missing(members, parts):
            members.pop(1)

        def all_missing(members, parts):
            del members[1:]
        no_file, names_none = "a part is no file of the signed size", "the signed release names no part"
        for change, why in ((other_bytes, "a part has other bytes than the signed ones"), (other_size, no_file), (link, no_file),
                            (other_list, "a part has other bytes than the signed ones"), (no_list, "the list of parts is missing"),
                            (unnamed, names_none), (outside, names_none), (twice, names_none),
                            (one_missing, "1 parts of the signed release did not arrive"),
                            (all_missing, "2 parts of the signed release did not arrive")):
            with self.subTest(change.__name__):
                done, kept, whole = self.bring(change)
                self.assertEqual(done.returncode, 1)
                self.assertIn(why, done.stderr)
                self.assertIn("This installation was not changed", done.stderr)
                self.assertEqual(kept, {}, "nothing reaches the Home before everything is checked")
                self.assertFalse((self.folder / "sources.json").exists())


# What the installer runs of a Runtime. Files beside the person's folder say what happens to it.
RUNTIME = """#!/bin/bash
printf '%s\\n' "$*" >> "$HOME/../calls"
if [[ -e "$HOME/../window" && -z "${WINDOW:-}" ]]; then
    WINDOW=1 /bin/bash "$HOME/../window" --uninstall >> "$HOME/../said" 2>&1
    echo "$1 $?" >> "$HOME/../codes"
fi
case "$1" in
    --version) echo "elastos VERSION" ;;
    install-release)
        data="$3" binary="$5"
        if [[ "${*: -1}" == --check ]]; then
            ls "$(dirname "${10}")/capsules/.archives" > "$HOME/../listed"
            rm -f "$(dirname "$binary")/JOURNAL"
            [[ ! -e "$HOME/../other" ]] || cp "$HOME/../other" "$data/sources.json"
            [[ ! -e "$HOME/../refuses" ]] || exit 1
            exit 0
        fi
        cp "$7" "$binary.new" && mv "$binary.new" "$binary"
        [[ ! -e "$HOME/../stops" ]] || { touch "$(dirname "$binary")/JOURNAL"; exit 1; }
        cp "$8" "$data/sources.json" ;;
    setup)
        [[ ! -e "$HOME/../fails" ]] || exit 1
        [[ ! -e "$HOME/../stays" ]] || { sleep 60 > /dev/null 2>&1 & echo $! > "$HOME/../stays"; } ;;
    principal-root-upgrade) ;;
    *) exit 97 ;;
esac
"""
# Signs as `elastos sign-payload` does, with the arithmetic that the installer verifies with.
SIGNER = """#!PYTHON
import importlib.util, json, sys
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("bootstrap", "SCRIPTS/install-bootstrap-test.py")
bootstrap = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bootstrap)
domain, key = sys.argv[3], bytes.fromhex(open(sys.argv[5]).read())
print(json.dumps(bootstrap.sign_envelope(json.load(sys.stdin), domain, key)))
"""


class Quiet(http.server.SimpleHTTPRequestHandler):
    asked = []

    def do_GET(self):
        self.asked.append(self.path)
        super().do_GET()

    def log_message(self, *args):
        pass


class Packed(Person):
    """A release from `pack`, on a web server of this computer, and the installer that people run."""

    @classmethod
    def setUpClass(cls):
        folder = tempfile.TemporaryDirectory()
        cls.addClassCleanup(folder.cleanup)
        cls.made, cls.www = Path(folder.name).resolve(), Path(folder.name).resolve() / "www"
        cls.platform = "aarch64-darwin" if sys.platform == "darwin" else computer.machine().replace("arm64", "aarch64") + "-linux"
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=cls.www))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        cls.addClassCleanup(server.server_close)
        cls.addClassCleanup(server.shutdown)
        cls.address = f"http://127.0.0.1:{server.server_port}"
        cls.parts = cls.pack("3.0.0-alpha.1+elacity-test", b"one")
        cls.newer = cls.pack("3.0.0-alpha.2+elacity-test", b"two")
        cls.did = json.loads((cls.made / "3.0.0-alpha.1+elacity-test/release.json").read_text())["signer_did"]

    @classmethod
    def pack(cls, version, words, *, glibc=None, connections=False):
        """The program and the parts are small stand-ins; `pack` and all that it calls to sign and to write are real."""
        key, program = cls.made / "key", cls.made / "program"
        key.write_text("07" * 32)
        key.chmod(0o600)
        program.write_text(SIGNER.replace("PYTHON", sys.executable).replace("SCRIPTS", str(SCRIPTS)))
        program.chmod(0o755)
        here = tool.inputs.PLATFORMS[cls.platform][0]
        artifacts = {f"elastos-{cls.platform}": RUNTIME.replace("VERSION", version).replace("JOURNAL", JOURNAL).encode(),
                     "app.tar.gz": b"the app " + words, "nested/helper.tar.gz": b"the helper " + words, "browser.tar.gz": b"Browser"}
        if glibc:
            artifacts[f"elastos-{cls.platform}-glibc"] = glibc
        files = {name: {"sha256": sha(data), "size": len(data)} for name, data in artifacts.items()}

        def row(name):
            cid = tool.signer.raw_cid(artifacts[name])
            return {"release_path": name, "checksum": "sha256:" + sha(artifacts[name]), "size": len(artifacts[name]), "cid": cid, "bundle_cid": cid}
        manifest = {"external": {"app": {"platforms": {"*": row("app.tar.gz")}}, "browser": {"platforms": {here: row("browser.tar.gz")}},
                                 "helper": {"platforms": {here: row("nested/helper.tar.gz"), "another-system": {"install_path": "x"}}}},
                    "profiles": {"home": {"components": ["app", "browser", "helper"]}}, "model_catalog": {"head_cid": "of a server"}}

        def stage_inputs(values, named, stage, preview):
            assert (values, named, preview) == ([cls.platform + "=input"], version, cls.platform)
            for name, data in artifacts.items():
                path = stage / "artifacts" / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
            return {"files": files, "platforms": [cls.platform], "source": {"commit": "1" * 40, "tree": "2" * 40}}
        args = argparse.Namespace(version=version, address=cls.address, key=key, program=program, bundle_cid=program,
                                  output=cls.made / version, inputs=[cls.platform + "=input"], connections=connections)
        with mock.patch.object(tool.inputs, "stage_inputs", stage_inputs), mock.patch.dict(os.environ), \
                mock.patch.object(tool.inputs, "prepared_components_bytes", lambda *_: json.dumps(manifest).encode()), \
                contextlib.redirect_stdout(io.StringIO()):
            tool.pack(args)
        return [artifacts["app.tar.gz"], artifacts["nested/helper.tar.gz"]]

    def setUp(self):
        super().setUp()
        self.offer("3.0.0-alpha.1+elacity-test")
        self.person = self.folder / "maya"
        self.person.mkdir()
        self.data = self.person / ("Library/Application Support/elastos" if sys.platform == "darwin" else ".local/share/elastos")
        self.program = self.person / ".local/bin/elastos"

    def installer(self):
        return (self.made / "3.0.0-alpha.1+elacity-test/install.sh").read_text()

    def offer(self, version):
        shutil.rmtree(self.www, ignore_errors=True)
        shutil.copytree(self.made / version, self.www)
        self.tar = self.www / f"home-parts-{self.platform}.tar"
        with tarfile.open(self.tar) as parts:
            self.list = parts.extractfile("components.json").read()

    def install(self, code=0, words="", *options):
        done = self.run_it(self.person, *options, script=self.www / "install.sh", ELASTOS_NO_MODIFY_PATH="1")
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        self.assertIn(words, done.stderr)
        return done

    def archives(self):
        return {name: data for name, data in self.files(self.data).items() if name.startswith("capsules/.archives/")}

    def named(self, *parts):
        return {"capsules/.archives/" + sha(part): part for part in parts}

    def version(self):
        return json.loads((self.data / "sources.json").read_text())["sources"][0]["installed_version"]

    def test_what_pack_makes_is_what_the_installer_brings(self):
        self.assertEqual({path.name for path in self.www.iterdir()},
                         {"install.sh", "release.json", "release-head.json", "SHA256SUMS", f"elastos-{self.platform}", f"home-parts-{self.platform}.tar"})
        for line in (self.www / "SHA256SUMS").read_text().splitlines():
            self.assertEqual(line.split()[0], sha((self.www / line.split()[1]).read_bytes()))
        left = json.loads(self.list)
        self.assertEqual((set(left["external"]), left["profiles"]), ({"app", "helper"}, {"home": {"components": ["app", "helper"]}}))
        self.assertNotIn("model_catalog", left)
        done = self.install()
        self.assertIn("Fresh install", done.stdout)
        before = " ".join(done.stdout.partition("Check this computer")[0].split())
        self.assertIn("It is not the official release.", before)
        # These inputs hold no project number of WalletConnect, so the release says that too.
        words = {**tool.LEFT_OUT, **tool.NO_WALLETCONNECT}
        self.assertEqual(left["left_out"], [*words])
        self.assertIn(tool.left_out_words(words), before)
        self.assertRegex(done.stdout, r"Update +curl -fsSL \S+/install\.sh \| bash\n")
        self.assertEqual(self.archives(), self.named(self.list, *self.parts))
        self.assertEqual(self.files(self.data).keys() - self.archives().keys(), {"sources.json"})
        self.assertEqual(self.program.read_bytes(), (self.www / f"elastos-{self.platform}").read_bytes())
        self.assertEqual((self.folder / "listed").read_text().split(), [sha(self.list)], "the check finds the list beside the release")
        self.assertEqual([call.split()[0] for call in (self.folder / "calls").read_text().splitlines()],
                         ["--version", "install-release", "install-release", "principal-root-upgrade", "setup"])
        self.offer("3.0.0-alpha.2+elacity-test")
        self.install()
        self.assertEqual(self.version(), "3.0.0-alpha.2+elacity-test")
        self.assertLessEqual(self.named(self.list, *self.newer).items(), self.archives().items())

    def test_a_removal_in_another_window_waits_for_the_whole_install(self):
        shutil.copy(self.www / "install.sh", self.folder / "window")
        self.install()
        self.assertEqual((self.folder / "codes").read_text().splitlines(),
                         ["--version 1", "install-release 1", "install-release 1", "principal-root-upgrade 1", "setup 1"])
        said = "Another install or removal is running in this account"
        self.assertEqual((self.folder / "said").read_text().count(said), 5)
        self.assertEqual(self.version(), "3.0.0-alpha.1+elacity-test")
        self.assertEqual(self.archives(), self.named(self.list, *self.parts))
        # The other way round, and an install beside an install.
        window = os.open(self.person, os.O_RDONLY)
        self.addCleanup(os.close, window)
        fcntl.flock(window, fcntl.LOCK_EX)
        before = self.files(self.person)
        for options in ((), ("--install-dir", self.person / "tools"), ("--uninstall",)):
            self.install(1, said, *options)
        self.assertEqual(self.files(self.person), before)

    def test_what_setup_starts_does_not_keep_the_turn(self):
        (self.folder / "stays").touch()
        self.install()
        started = int((self.folder / "stays").read_text())
        try:
            os.kill(started, 0)
            self.install(0, "", "--uninstall")
        finally:
            os.kill(started, 15)

    def test_after_a_setup_that_failed_the_install_command_helps(self):
        (self.folder / "fails").touch()
        done = self.install(1)
        self.assertIn(f"Run the install command again: curl -fsSL {self.address}/install.sh | bash", done.stdout)
        self.assertNotIn("do not need to run", done.stdout)
        (self.folder / "fails").unlink()
        shutil.rmtree(self.data / "capsules")
        self.install()
        self.assertEqual(self.archives(), self.named(self.list, *self.parts))

    def test_a_home_with_a_place_of_its_own_is_told_its_own_command(self):
        done = self.install(0, "", "--install-dir", self.person / "my tools")
        place = str(self.person / "my tools").replace(" ", "\\ ")
        self.assertIn(f"/install.sh | bash -s -- --install-dir {place}\n", done.stdout)

    def test_it_looks_for_room_before_it_downloads(self):
        tools = self.folder / "tools"
        tools.mkdir()
        # The disk of the person's folder, and another one for the download.
        (tools / "df").write_text(f"""#!/bin/bash
echo "Filesystem 1024-blocks Used Available Capacity Mounted on"
case "${{@: -1}}" in
    "{self.folder}"*) echo "one 9 9 $ROOM_HOME 9% /home" ;;
    *) echo "two 9 9 $ROOM_DOWNLOAD 9% $DOWNLOAD_DISK" ;;
esac
""")
        (tools / "df").chmod(0o755)
        parts, program = self.tar.stat().st_size, (self.www / f"elastos-{self.platform}").stat().st_size

        def kib(size):
            """What `df` says when there is just enough for this and the 2 GB that stay free."""
            return (2 << 20) + -(-size // 1024)

        def run(home, download, disk="/download"):
            Quiet.asked.clear()
            return self.run_it(self.person, script=self.www / "install.sh", ELASTOS_NO_MODIFY_PATH="1", ROOM_HOME=str(home),
                               ROOM_DOWNLOAD=str(download), DOWNLOAD_DISK=disk, PATH=f"{tools}:{os.environ['PATH']}")
        download, home = parts + program, parts * 3 + program * 2
        make_room = "Make room, then run the command again"
        both = kib(download + home) - 1
        for name, room, words in (("download", (kib(home), kib(download) - 1), "TMPDIR=FOLDER" if sys.platform == "linux" else make_room),
                                  ("home", (kib(home) - 1, kib(download)), make_room), ("one disk", (both, both, "/home"), make_room)):
            with self.subTest(name):
                done = run(*room)
                self.assertEqual(done.returncode, 1, done.stdout)
                self.assertIn("not enough free space", done.stderr)
                self.assertIn(words, done.stderr)
                self.assertEqual([path for path in Quiet.asked if "elastos-" in path or "home-parts" in path], [])
                self.assertFalse(self.data.exists() or self.program.exists())
        done = run(kib(home), kib(download))
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_refused_install_leaves_every_byte(self):
        """In a new Home, in one with a version, and in one whose data stayed."""
        lock = self.program.parent / LOCK

        def short():
            self.tar.write_bytes(self.tar.read_bytes()[:len(self.list) + 600])

        def tampered():
            self.tar.write_bytes(self.tar.read_bytes().replace(b"the helper", b"THE HELPER"))

        def refused():
            (self.folder / "refuses").touch()
        for state in ("new", "installed", "its data stayed"):
            if state == "installed":
                self.install()
            elif state != "new":
                self.install(0, "", "--uninstall")
            for change, words in ((short, "This installation was not changed"), (tampered, "This installation was not changed"),
                                  (refused, "This installation was not changed"), (None, "another install or update is running")):
                with self.subTest(state, change=change and change.__name__):
                    self.offer("3.0.0-alpha.2+elacity-test")
                    before = self.files(self.person)
                    before.pop(str(lock.relative_to(self.person)), None)
                    if change:
                        change()
                        self.install(1, words)
                    else:
                        lock.parent.mkdir(parents=True, exist_ok=True)
                        with open(lock, "a") as held:
                            fcntl.flock(held, fcntl.LOCK_EX)
                            self.install(1, words)
                    after = self.files(self.person)
                    after.pop(str(lock.relative_to(self.person)), None)
                    self.assertEqual(after, before)
                    (self.folder / "refuses").unlink(missing_ok=True)
            self.offer("3.0.0-alpha.1+elacity-test")
        self.assertIn("Fresh install", self.install().stdout)
        self.assertEqual(self.version(), "3.0.0-alpha.1+elacity-test")

    def test_parts_that_cannot_be_placed_are_taken_back(self):
        self.install()
        self.offer("3.0.0-alpha.2+elacity-test")
        for state in ("installed", "its data stayed", "new"):
            with self.subTest(state):
                if state != "installed":
                    self.install(0, "", "--uninstall", *(["--remove-data"] if state == "new" else []))
                # A folder stands where the last part goes.
                way = self.data / "capsules/.archives" / max(map(sha, self.newer))
                way.mkdir(parents=True)
                before = self.files(self.data)
                self.install(1, "as they were")
                self.assertEqual(self.files(self.data), before)
                way.rmdir()
                if state != "installed":
                    self.assertFalse(self.program.exists())

    def test_a_home_that_changed_during_the_download_is_asked_again(self):
        self.install()
        source = {"publisher_dids": [THEIRS], "installed_version": "3.0.0", "install_path": str(self.program)}
        (self.folder / "other").write_text(json.dumps({"sources": [source]}))
        before = self.files(self.data)
        self.offer("3.0.0-alpha.2+elacity-test")
        self.install(1, "this Home changed during the download")
        self.assertEqual(self.files(self.data), {**before, "sources.json": (self.folder / "other").read_bytes()})
        self.assertNotIn("alpha.2", self.program.read_text())

    def test_an_install_that_was_stopped_can_run_again(self):
        for state in ("new", "its data stayed"):
            with self.subTest(state):
                options = () if state == "new" else ("--install-dir", self.person / "tools")
                program = self.person / "tools/elastos" if options else self.program
                (self.folder / "stops").touch()
                self.install(1, "The previous installation was preserved", *options)
                self.assertTrue(program.exists() and (program.parent / JOURNAL).exists())
                self.assertEqual(self.version(), "", "the version is not installed yet")
                self.install(1, "run install.sh again to restore it", "--uninstall", *options)
                (self.folder / "stops").unlink()
                self.install(0, "", *options)
                self.assertEqual(self.version(), "3.0.0-alpha.1+elacity-test")
                self.install(0, "", "--uninstall", *options)

    def test_a_new_home_that_was_stopped_at_its_record_can_run_again(self):
        script, step = self.www / "install.sh", "        os.replace(added[-1], path)\n"
        for options in ((), ("--uninstall",), ("--uninstall", "--remove-data")):
            with self.subTest(options=options):
                text = script.read_text()
                self.assertEqual(text.count(step), 1)
                script.write_text(text.replace(step, "        os.kill(os.getpid(), 9)\n"))
                self.install(1, "was not installed")
                self.assertEqual(self.files(self.data).keys(), {"sources.json.part"})
                script.write_text(text)
                self.install(0, "", *options)
                self.install()
                self.assertEqual(self.version(), "3.0.0-alpha.1+elacity-test")
                self.assertFalse((self.data / "sources.json.part").exists())
                self.install(0, "", "--uninstall", "--remove-data")


class Owner(unittest.TestCase):
    """The one command of the owner. The sticks are folders; the program that makes a key is real, the one that signs is a stand-in."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.box, self.sticks, self.result = self.folder / "box", self.folder / "sticks", self.folder / "desk/ElastOS test release"
        for made in (self.box / "source/scripts", self.box / "inputs/aarch64-darwin", self.sticks, self.result.parent):
            made.mkdir(parents=True)
        shutil.copy(SCRIPTS / "test-release-owner.sh", self.box / "start.sh")
        (self.box / "version").write_text("3.0.0-alpha.1+elacity-test\n")
        (self.box / "address").write_text(ADDRESS + "\n")
        subprocess.run(["git", "init", "-q", str(self.box / "source")], check=True)
        self.program(f"import runpy, sys\nsys.path.insert(0, {str(SCRIPTS)!r})\n"
                     f"runpy.run_path({str(SCRIPTS / 'test-release.py')!r}, run_name='__main__')\n")

    def program(self, text):
        (self.box / "source/scripts/test-release.py").write_text(text)
        for words in (["add", "-A"], ["-c", "user.name=lab", "-c", "user.email=lab@example.invalid", "commit", "-q", "-m", "source"]):
            subprocess.run(["git", "-C", str(self.box / "source"), *words], check=True)

    def start(self):
        done = subprocess.run(["/bin/bash", str(self.box / "start.sh")], capture_output=True, text=True, check=False, timeout=60,
                              env={"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": str(self.folder), "TEST_RELEASE_VOLUMES": str(self.sticks),
                                   "TEST_RELEASE_RESULT": str(self.result)})
        return done.returncode, done.stdout + done.stderr

    def stick(self, name):
        (self.sticks / name).mkdir()
        return self.sticks / name / "elastos-test-release.key"

    def test_the_key_is_made_once_on_both_sticks_and_never_shown(self):
        first = self.stick("KEY1")
        code, said = self.start()
        self.assertEqual((code, first.exists()), (1, False))
        self.assertIn("Plug in both sticks", said)
        second = self.stick("KEY2")
        code, said = self.start()
        self.assertEqual(code, 0, said)
        key = first.read_bytes()
        self.assertEqual((second.read_bytes(), first.stat().st_mode & 0o777, second.stat().st_mode & 0o777), (key, 0o600, 0o600))
        self.assertNotIn(key.decode().strip(), said)
        self.assertEqual([path for path in self.box.rglob("*") if path.is_file() and key.strip() in path.read_bytes()], [])
        first.unlink()
        second.unlink()
        code, said = self.start()
        self.assertEqual((code, first.exists()), (1, False), "a second key would leave the testers of the first one behind")
        self.assertIn("The key was made already", said)

    def test_a_stick_that_cannot_keep_a_key_private_gets_none(self):
        # A stick as it is sold shows every file as open to everybody, whatever a program asks for.
        self.program("import os, sys\nopen(sys.argv[2], 'w').write('07' * 32)\nos.chmod(sys.argv[2], 0o777)\n")
        keys = [self.stick("KEY1"), self.stick("KEY2")]
        code, said = self.start()
        self.assertEqual((code, [key.exists() for key in keys]), (1, [False, False]))
        self.assertIn("APFS (Encrypted)", said)

    def test_with_the_key_it_signs_and_checks_the_files(self):
        self.program("import pathlib, sys\nat = dict(zip(sys.argv[2::2], sys.argv[3::2]))\nout = pathlib.Path(at['--output'])\nout.mkdir()\n"
                     "(out / 'install.sh').write_text('words')\n"
                     f"(out / 'SHA256SUMS').write_text('{sha(b'words')}  install.sh\\n')\n"
                     "(out.parent / 'asked').write_text(at['--key'] + ' ' + at['--version'] + ' ' + at['--address'] + ' ' + sys.argv[-1])\n")
        key = self.stick("KEY2")
        key.write_text("07" * 32)
        code, said = self.start()
        self.assertEqual(code, 0, said)
        self.assertIn('The 2 files are in the folder "ElastOS test release"', said)
        self.assertEqual((self.result.parent / "asked").read_text(),
                         f"{key} 3.0.0-alpha.1+elacity-test {ADDRESS} aarch64-darwin={self.box / 'inputs/aarch64-darwin'}")
        code, said = self.start()
        self.assertEqual(code, 1)
        self.assertIn("is on your desktop already", said)
        self.stick("KEY1").write_text("08" * 32)
        code, said = self.start()
        self.assertEqual(code, 1)
        self.assertIn("two different keys", said)

    def test_a_source_that_changed_on_the_way_is_not_signed(self):
        self.stick("KEY1").write_text("07" * 32)
        os.chmod(self.box / "source/scripts/test-release.py", 0o777)
        code, said = self.start()
        self.assertEqual((code, self.result.exists()), (1, False))
        self.assertIn("was changed on its way here", said)

    def test_damaged_files_are_not_called_done(self):
        self.program("import pathlib, sys\nout = pathlib.Path(sys.argv[sys.argv.index('--output') + 1])\nout.mkdir()\n"
                     f"(out / 'install.sh').write_text('other')\n(out / 'SHA256SUMS').write_text('{sha(b'words')}  install.sh\\n')\n")
        self.stick("KEY1").write_text("07" * 32)
        code, said = self.start()
        self.assertEqual(code, 1)
        self.assertIn("damaged", said)
        self.assertNotIn("DONE", said)


class Release(unittest.TestCase):
    def test_connection_package_needs_the_second_linux_program(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.multiple(
                Packed, create=True, platform=PLATFORM, made=Path(folder), address=ADDRESS):
            with self.assertRaisesRegex(ValueError, "glibc-runtime"):
                Packed.pack("3.0.0-alpha.1+elacity-test", b"one", connections=True)

    def test_connection_package_keeps_people_and_both_linux_programs(self):
        fixture = tool.module("glibc_fixture", "verify-glibc-runtime-test.py")
        version = "3.0.0-alpha.1+elacity-test"
        for platform in tool.inputs.PLATFORMS:
            with self.subTest(platform=platform), tempfile.TemporaryDirectory() as folder:
                program = fixture.glibc_program(platform) if platform in tool.inputs.GLIBC_TARGETS else None
                with mock.patch.multiple(Packed, create=True, platform=platform, made=Path(folder), address=ADDRESS):
                    Packed.pack(version, b"one", glibc=program, connections=True)
                output = Path(folder) / version
                entry = json.loads((output / "release.json").read_text())["payload"]["platforms"][platform]
                self.assertEqual(entry["binary"]["sha256"], sha((output / f"elastos-{platform}").read_bytes()))
                if program:
                    self.assertEqual((output / f"elastos-{platform}-glibc").read_bytes(), program)
                    self.assertEqual(entry["glibc"], {"min_version": "2.34", "binary": {
                        "sha256": sha(program), "size": len(program), "cid": tool.signer.cid_from_hash(sha(program))}})
                else:
                    self.assertNotIn("glibc", entry)
                with tarfile.open(output / f"home-parts-{platform}.tar") as archive:
                    manifest = json.load(archive.extractfile("components.json"))
                self.assertNotIn("people", manifest["left_out"])
                self.assertNotIn("collaboration_network", manifest)
                self.assertNotIn(tool.LEFT_OUT["people"], (output / "install.sh").read_text())

    def test_what_needs_a_server_is_left_out_and_the_rest_stays(self):
        manifest = json.loads((ROOT / "components.json").read_text())
        before = json.dumps(manifest)
        left = tool.lists_without_a_server(manifest, tool.LEFT_OUT)
        self.assertEqual(json.dumps(manifest), before)
        self.assertNotIn("model_catalog", left)
        self.assertNotIn("collaboration_network", left)
        gone = set(manifest["external"]) - set(left["external"])
        self.assertEqual(gone, {*tool.BROWSER, "browser-vm-image", *manifest["profiles"]["browser-host"]["components"]} & set(manifest["external"]))
        home = left["profiles"]["home"]["components"]
        self.assertEqual([name for name in manifest["profiles"]["home"]["components"] if name not in gone], home)
        self.assertLessEqual(set(home), set(left["external"]))
        self.assertLessEqual({"media-viewer", "gba-emulator", "gba-nonogram"}, set(home))
        self.assertNotIn("gba-ucity", left["external"])
        self.assertEqual(left["left_out"], [*tool.LEFT_OUT])
        self.assertIn("people", left["left_out"])
        self.assertNotIn("left_out", manifest, "the official release leaves nothing out")

    def test_home_knows_every_name_that_is_left_out(self):
        listed = (ROOT / "elastos/crates/elastos-server/src/release_left_out.rs").read_text().partition("use std")[0]
        self.assertLessEqual({*tool.LEFT_OUT, *tool.NO_WALLETCONNECT}, set(re.findall(r"`([a-z-]+)`", listed)))

    def test_walletconnect_is_there_only_with_a_real_number(self):
        with tempfile.TemporaryDirectory() as folder:
            self.assertFalse(tool.walletconnect_connects(Path(folder)))
            for number, connects in (("TEST-STAND-IN-not-a-real-number", False), ("0123456789abcdef" * 2, True)):
                config = json.dumps({"schema": "elastos.walletconnect.connector/v1", "project_id": number}).encode()
                with tarfile.open(Path(folder, "wallet-walletconnect.tar.gz"), "w:gz") as archive:
                    member = tarfile.TarInfo("wallet-walletconnect/vendor/connector.json")
                    member.size = len(config)
                    archive.addfile(member, io.BytesIO(config))
                self.assertEqual(tool.walletconnect_connects(Path(folder)), connects)

    def test_the_stand_in_for_the_browser_image_is_taken_and_never_shipped(self):
        with tempfile.TemporaryDirectory() as folder:
            image = Path(folder, "image.tar.gz")
            subprocess.run([sys.executable, str(SCRIPTS / "test-release.py"), "no-browser", str(image)], capture_output=True, check=True)
            self.assertLess(image.stat().st_size, 2000)
            tool.inputs.check_browser_image_archive(image, "darwin-arm64")
        left = tool.lists_without_a_server(json.loads((ROOT / "components.json").read_text()), tool.LEFT_OUT)
        names = [row["release_path"] for setup, _, _ in tool.inputs.PLATFORMS.values() for row in tool.rows(left, setup)]
        self.assertIn("home.tar.gz", names)
        self.assertEqual([name for name in names if "browser" in name], [])

    def test_the_words_come_first_and_fit(self):
        changes = [tool.NOTICE, tool.left_out_words({**tool.LEFT_OUT, **tool.NO_WALLETCONNECT}), *tool.inputs.changelog_changes("3.0.0")]
        tool.signer.check_release_changes(changes)
        self.assertIn("not the official release", changes[0])

    def test_its_versions_are_older_than_the_official_ones(self):
        self.assertRegex("3.0.0-alpha.1+elacity-test", tool.VERSION)
        for version in ("3.0.0", "3.0.0-rc.1+elacity-test", "3.0.0-alpha.1", "3.0.0-alpha.1+elacity-test.x"):
            self.assertIsNone(tool.VERSION.fullmatch(version), version)
        tool.inputs.check_version("3.0.0-alpha.1+elacity-test")

    def test_a_key_is_made_once_and_only_for_its_owner(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder, "test.key")
            shown = subprocess.run([sys.executable, str(SCRIPTS / "test-release.py"), "key", str(path)], capture_output=True, text=True, check=True).stdout
            key = path.read_text()
            self.assertRegex(key, "^[0-9a-f]{64}$")
            self.assertNotIn(key, shown)
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            again = subprocess.run([sys.executable, str(SCRIPTS / "test-release.py"), "key", str(path)], capture_output=True, text=True, check=False)
            self.assertNotEqual(again.returncode, 0)
            self.assertEqual(path.read_text(), key)

    def test_it_refuses_the_official_key_and_an_open_file(self):
        with tempfile.TemporaryDirectory() as folder:
            key, program = Path(folder, "key"), Path(folder, "program")
            key.write_text("00" * 32)
            key.chmod(0o600)
            for signer_did, words in ((tool.official_did(), "official release"), (OURS, None)):
                program.write_text(f"#!/bin/sh\ncat > /dev/null\necho '{json.dumps({'signature': '00' * 64, 'signer_did': signer_did})}'\n")
                program.chmod(0o755)
                if words:
                    with self.assertRaisesRegex(ValueError, words):
                        tool.Key(program, key)
                else:
                    self.assertEqual(tool.Key(program, key).did, OURS)
            key.chmod(0o644)
            with self.assertRaisesRegex(ValueError, "only you can read"):
                tool.Key(program, key)


if __name__ == "__main__":
    unittest.main()
