#!/usr/bin/env python3
"""Exercise CC-2 without an image, container runtime or network."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


CHECK = Path(__file__).with_name("cc2-cross-os-cid-check.sh").resolve()
REPO = CHECK.parents[1]
SOURCE_LIST = "elastos/crates/elastos-server/src/build_cmd/source_digest.rs"
IMAGE = "registry.example.org/capsule-builder@sha256:" + "11" * 32
LIBRARY = b"wasm32 library"
PIN = json.dumps(dict(builder_image_status="built", builder_image=IMAGE, rust_channel="1.0.0",
                      wasm_std_tree_sha256=hashlib.sha256(LIBRARY).hexdigest()))
CID = "bafybei" + "a" * 52
OTHER = "bafybei" + "b" * 51 + "a"


spec = importlib.util.spec_from_file_location("fixture_git_env", Path(__file__).with_name("fixture-git-env.py"))
fixture_git = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture_git)


class CrossOS(unittest.TestCase):
    def commit_fixture(self):
        """Make the temporary folder a repository with one commit, and touch no other repository."""
        env = fixture_git.fixture_git_env(self.root, {key: "fixture" for key in fixture_git.IDENTITY})
        for args in (("init", "-q"), ("commit", "-q", "--allow-empty", "-m", "one")):
            subprocess.run(["git", "-C", self.root, *args], env=env, check=True)
        return subprocess.check_output(["git", "-C", self.root, "rev-parse", "HEAD"], env=env, text=True).strip()

    def function(self, name, **known):
        """One function of the check, with the names it uses."""
        source = CHECK.read_text()
        start = source.index(f"def {name}(")
        exec(source[start:source.index("\n\n\n", start)], known)
        return known[name]

    def test_short_home_checkout_and_cargo_folders_are_always_scanned(self):
        folders = self.function("machine_folders", REPO=Path("/repo"), os=os, Path=Path)
        env = {"HOME": "/root", "CARGO_HOME": "/cc2-cargo", "RUSTUP_HOME": "/cc2-rustup",
               "ANY_TOOL_HOME": str(self.root), "PREFIX": "/usr", "SLASH": "/", "GONE": "/cc2/not/here", "EMPTY": ""}
        with mock.patch.dict(os.environ, env, clear=True):
            found = folders(Path("/cc2-temp"))
        for name in ("/repo", "/root", "/cc2-cargo", "/cc2-rustup", "/cc2-temp", str(self.root)):
            self.assertIn(name, found)
        for name in ("/usr", "/", "", "/cc2/not/here"):
            self.assertNotIn(name, found)
        # Unset or empty, these two name nothing: an empty value must not become the current folder.
        with mock.patch.dict(os.environ, {"HOME": "/root", "CARGO_HOME": "", "PWD": "/"}, clear=True):
            self.assertEqual(set(folders(Path("/cc2-temp"))), {"/repo", "/root", "/cc2-temp"})

    def test_the_callers_repository_is_never_touched_or_read(self):
        with tempfile.TemporaryDirectory() as directory:
            victim, hostile = fixture_git.victim_repo(directory)
            before = fixture_git.repo_state(victim)
            with mock.patch.dict(os.environ, hostile):
                head = self.commit_fixture()
                checkout_commit = self.function("checkout_commit", REPO=self.root, os=os, subprocess=subprocess)
                self.assertEqual(checkout_commit(), head)
            self.assertEqual(fixture_git.repo_state(victim), before)
            self.assertNotEqual(head, before[0])

    def setUp(self):
        self.assertTrue(CHECK.is_file(), f"missing {CHECK.name}")
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.script = self.root / "scripts" / CHECK.name
        self.script.parent.mkdir()
        shutil.copy(CHECK, self.script)
        self.pin = self.root / "tools/capsule-builder/builder-pin.json"
        self.pin.parent.mkdir(parents=True)
        self.pin.write_text(PIN)
        # The check asks Python which system it runs on. This python3 answers for any of them.
        shim = self.root / "host/python3"
        shim.parent.mkdir()
        shim.write_text(f"""#!/bin/sh
[ "$1 $2" = "-I -" ] || exit 9
shift 2
exec {sys.executable} -I -c 'import os, platform, sys
platform.system, platform.machine = (lambda value: lambda: value)(os.environ["FAKE_OS"]), \\
    (lambda value: lambda: value)(os.environ["FAKE_ARCH"])
exec(compile(sys.stdin.read(), "check", "exec"))' "$@"
""")
        shim.chmod(0o755)

    def test_build_controls(self):
        script, pin, library = self.script, self.pin, LIBRARY
        rustup = self.root / "rustup"
        installed = rustup / "toolchains/1.0.0-host/lib/rustlib/wasm32-unknown-unknown/lib/core.rlib"
        installed.parent.mkdir(parents=True)
        installed.write_bytes(library)
        (self.root / "version").write_text("elastos 1.0.0")
        # The files Codex found missing from the first digest are listed by name.
        listed = ("elastos/Cargo.lock", "elastos/crates/elastos-server/src/build_cmd.rs",
                  "elastos/crates/elastos-server/src/component.rs", "elastos/crates/elastos-server/src/stage_cmd.rs")
        source_list = (REPO / SOURCE_LIST).read_text()
        for name in listed:
            self.assertIn(f'    "{name}",\n', source_list)
        builder_source = [self.root / name for name in listed]
        for path in builder_source:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("// builder\n")
        (self.root / SOURCE_LIST).parent.mkdir()
        (self.root / SOURCE_LIST).write_text(
            "const SOURCES: &[(&str, &[u8])] = sources![\n" + "".join(f'    "{name}",\n' for name in listed) + "];\n")
        built_from = hashlib.sha256()
        for name in listed:
            built_from.update(name.encode() + b"\0" + hashlib.sha256(b"// builder\n").digest())
        (self.root / "built-from").write_text(built_from.hexdigest())
        scaffold = self.root / "guest"
        (scaffold / "src").mkdir(parents=True)
        lib = scaffold / "src/lib.rs"
        lib.write_text('"Starter"')

        def library_of(version, digest="ab" * 32):
            """What elastos writes beside the app library in a new project."""
            (scaffold / "lib").mkdir(exist_ok=True)
            (scaffold / "lib/VERSION").write_text(f"elastos {version}\n{digest}\nThe library of that version.\n")
        library_of("1.0.0")
        crate = b"locked crate bytes"
        # A mirror's stale copy sorts first and must not be picked.
        (scaffold / "Cargo.lock").write_text(
            '[[package]]\nname = "guest"\nversion = "0.1.0"\n\n'
            '[[package]]\nname = "dep"\nversion = "1.0.0"\nsource = "registry+https://example.org"\n'
            f'checksum = "{hashlib.sha256(crate).hexdigest()}"\n')
        cargo_home = self.root / "cargo-home"
        archive = cargo_home / "registry/cache/example/dep-1.0.0.crate"
        archive.parent.mkdir(parents=True)
        archive.write_bytes(crate)
        stale = cargo_home / "registry/cache/a-mirror/dep-1.0.0.crate"
        stale.parent.mkdir()
        stale.write_bytes(b"stale")
        output = self.root / "receipt.json"
        cli = self.root / "elastos-cli"
        # The no-engine check runs the command with an empty PATH.
        cli.write_text(f"#!{sys.executable}\n" + r'''
import hashlib, json, os, re, shutil, subprocess, sys
from pathlib import Path
root = Path(__file__).parent
mode = (root / "mode").read_text()
cid = "bafybei" + "a" * 52
other = "bafybei" + "b" * 51 + "a"
def move_head():
    subprocess.run(["git", "-C", root, "commit", "-q", "--allow-empty", "-m", "moved"], check=True)
if sys.argv[1] == "--version":
    if mode == "moves-early":
        move_head()
    print((root / "version").read_text())
elif sys.argv[1] == "stage-bundle":
    staged = (Path(sys.argv[2]) / "guest.component.wasm").read_text()[:59]
    print(json.dumps({"cid": other if mode == "stage" else staged}))
else:
    assert sys.argv[1:4] == ["capsule", "build", "--hermetic"]
    assert "--json" in sys.argv
    src = Path(sys.argv[4])
    out = Path(sys.argv[sys.argv.index("--out") + 1])
    lock = src / "Cargo.lock"
    def refuse(name, cause):
        # A faulty build accepts this input, blames something else, or leaves a bundle behind.
        if mode == "accept-" + name:
            print(json.dumps({"bundle_cid": cid, "component_sha256": "0" * 64}))
            raise SystemExit(0)
        if mode == "leave-" + name:
            out.mkdir()
        raise SystemExit("other cause" if mode == "blame-" + name else cause)
    # The harness may name an image only to see an unpinned one refused.
    if "--builder-image" in sys.argv:
        assert "@sha256:" not in sys.argv[sys.argv.index("--builder-image") + 1]
        refuse("unpinned-image", "expected a builder image REF@sha256:<64 hex digits>")
    if not lock.is_file():
        refuse("no-lockfile", "hermetic builds require a regular Cargo.lock file")
    if (src / "src/extra.rs").is_symlink():
        refuse("symlink", "source symlink at src/extra.rs")
    crate = Path(os.environ["CARGO_HOME"]) / "registry/cache/example/dep-1.0.0.crate"
    if hashlib.sha256(crate.read_bytes()).hexdigest() not in lock.read_text():
        refuse("tampered-crate", "dep-1.0.0.crate checksum does not match Cargo.lock")
    if not shutil.which("podman"):
        refuse("no-engine", "hermetic builds require docker or podman on PATH")
    pin = json.loads((root / "tools/capsule-builder/builder-pin.json").read_text())
    found = list(Path(os.environ["RUSTUP_HOME"]).glob("toolchains/1.0.0-*/lib/rustlib/wasm32-unknown-unknown/lib/core.rlib"))
    if not found:
        refuse("no-library", "Run rustup toolchain install 1.0.0 --target wasm32-unknown-unknown")
    if hashlib.sha256(found[0].read_bytes()).hexdigest() != pin["wasm_std_tree_sha256"]:
        refuse("changed-library", "the library does not match builder-pin.json")
    lib = src / "src/lib.rs"
    stat = lib.stat()
    stray = (src / ".DS_Store").exists()
    with (root / "calls").open("a") as log:
        print(json.dumps([str(src), stray, stat.st_mode, stat.st_mtime, lib.read_text()]), file=log)
    if (mode != "constant" and lib.read_text() == '"Ttarter"') or (mode == "drift" and stray):
        cid = other
    out.mkdir()
    component = cid
    if mode.startswith("host-path"):
        # The CID stays valid: only the component's bytes name the folder.
        component += {"host-path": str(src), "host-path-cargo": os.environ["CARGO_HOME"],
                      "host-path-scratch": os.environ["TMPDIR"], "host-path-other": os.environ["ANY_TOOL_HOME"]}[mode]
    if mode == "moves":
        move_head()
    if mode == "empty-folder":
        (out / "src").mkdir()
    (out / "capsule.json").write_text(json.dumps({"entrypoint": "guest.component.wasm"}))
    (out / "guest.component.wasm").write_text(component)
    print(json.dumps({"bundle_cid": cid, "component_sha256": hashlib.sha256(component.encode()).hexdigest(),
                      "builder_image": "other@sha256:" + "0" * 64 if mode == "other-pin" else pin["builder_image"],
                      "wasm_std_tree_sha256": pin["wasm_std_tree_sha256"],
                      "builder_source_sha256": (root / "built-from").read_text()}))
''')
        cli.chmod(0o755)
        engine = self.root / "engine/podman"
        engine.parent.mkdir()
        engine.write_text("")
        engine.chmod(0o755)
        env = {**fixture_git.fixture_git_env(self.root, {key: "fixture" for key in fixture_git.IDENTITY}), "CARGO_HOME": str(cargo_home), "RUSTUP_HOME": str(rustup),
               "PATH": f"{self.root}/host:{engine.parent}:{os.environ['PATH']}", "FAKE_OS": "Linux", "FAKE_ARCH": "x86_64"}
        env.pop("GITHUB_RUN_ID", None)
        faults = [f"{fault}-{name}" for fault in ("accept", "leave", "blame")
                  for name in ("no-lockfile", "symlink", "unpinned-image", "no-engine", "tampered-crate",
                               "no-library", "changed-library")]
        head = self.commit_fixture()
        elsewhere = tempfile.TemporaryDirectory()  # outside the home folder and the checkout
        self.addCleanup(elsewhere.cleanup)
        env["ANY_TOOL_HOME"] = elsewhere.name
        host_path = "the component names a folder of this machine"
        causes = {"stage": "stage-bundle: ", "constant": "one-byte mutation kept", "drift": "bundle_cid differs",
                  "empty-folder": "unexpected bundle contents", "host-path": host_path, "host-path-cargo": host_path,
                  "host-path-scratch": host_path, "host-path-other": host_path, "moves": "the checkout moved away from commit",
                  "moves-early": "the checkout moved away from commit"}
        for mode in (*causes, *faults, "success"):
            output.write_text("receipt of an older run")
            (self.root / "mode").write_text(mode)
            calls = self.root / "calls"
            calls.write_text("")
            result = subprocess.run([script, "build", "--elastos", cli, "--scaffold", scaffold,
                                     "--out-receipt", output], text=True, capture_output=True, env=env)
            self.assertEqual(result.returncode == 0, mode == "success", (mode, result.stderr))
            # Each fault must be caught by its own guard, not by another one before it.
            self.assertIn(causes.get(mode, ""), result.stderr, mode)
            if mode.startswith("moves"):
                head = subprocess.check_output(["git", "-C", self.root, "rev-parse", "HEAD"], env=env, text=True).strip()
            self.assertEqual(output.exists(), mode == "success")
        receipt = json.loads(output.read_text())
        self.assertEqual(receipt["bundle_cid"], CID)
        self.assertEqual(receipt["builder_image"], IMAGE)
        self.assertIn(receipt["bundle_cid"], result.stdout)
        self.assertIn(receipt["component_sha256"], result.stdout)
        first, second, changed = map(json.loads, calls.read_text().splitlines())
        self.assertNotEqual(len(Path(first[0]).parts), len(Path(second[0]).parts))
        self.assertNotEqual(len(first[0]), len(second[0]))
        self.assertEqual([first[1], second[1]], [False, True])
        self.assertNotEqual(first[2], second[2])
        self.assertNotEqual(first[3], second[3])
        self.assertEqual(first[4], second[4])
        self.assertEqual(first[4], lib.read_text())
        self.assertEqual(changed[4], '"Ttarter"')

        # Linux against the Apple chip record, and each live half against the other.
        linux, intel, apple = ("linux", "x86_64"), ("darwin", "x86_64"), ("darwin", "arm64")
        self.assertEqual((receipt["host_os"], receipt["host_arch"]), linux)
        self.assertNotIn("note", receipt)
        committed = self.root / "other-system.json"

        def against(record, host=linux, run=None):
            calls.write_text("")
            output.write_text("receipt of an older run")
            committed.write_text(json.dumps(record))
            on = {**env, "FAKE_OS": host[0].capitalize(), "FAKE_ARCH": host[1], **({"GITHUB_RUN_ID": run} if run else {})}
            result = subprocess.run([script, "build", "--elastos", cli, "--scaffold", scaffold, "--out-receipt", output,
                                     "--against", committed], text=True, capture_output=True, env=on)
            self.assertEqual(output.exists(), result.returncode == 0, "only a passing run may leave a receipt")
            return result

        other = dict(receipt, host_os=apple[0], host_arch=apple[1])
        result = against(other)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("the bundle and component fingerprints match", result.stdout)
        self.assertIn("(receipt from a Mac Studio, not a live build)", result.stdout)
        self.assertIn("(built by this job)", result.stdout)

        # Two live halves must also name one commit.
        live = dict(receipt, github_run="77", commit=head)
        for commit in ("0" * 40, "", None):
            with self.subTest(commit=commit):
                result = against(dict(live, commit=commit), intel, "77")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("was built from commit", result.stderr)
                self.assertEqual(calls.read_text(), "")
        for host in (intel, apple):
            result = against(live, host, "77")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("(built live by the other job of this CI run)", result.stdout)
            made = json.loads(output.read_text())
            self.assertEqual((made["host_os"], made["host_arch"], made["github_run"]), (*host, "77"))
            self.assertEqual("note" in made, host == apple)
        self.assertEqual(against(dict(live, host_os="darwin"), linux, "77").returncode, 0)
        # A live half from another run, or from no run, is refused before anything is built.
        for made_in, run in (("78", "77"), ("", "77"), (None, "77"), ("77", None), ("", None)):
            with self.subTest(made_in=made_in, run=run):
                result = against(dict(live, github_run=made_in), intel, run)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("must come from this CI run", result.stderr)
                self.assertEqual(calls.read_text(), "")
        # Between two live halves every different input fails, newer build code included.
        for field in ("starter_source_sha256", "cargo_lock_sha256", "builder_pin_sha256", "wasm_std_tree_sha256",
                      "builder_source_sha256", "builder_image", "elastos_version"):
            with self.subTest(live_input=field):
                result = against(dict(live, **{field: "0" * 64}), intel, "77")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("the two live halves were built from different inputs", result.stderr)
                self.assertIn(f"  {field}: receipt ", result.stderr)
                self.assertNotIn("::warning", result.stdout)
                self.assertEqual(calls.read_text(), "")
        for field, value in (("bundle_cid", OTHER), ("component_sha256", "55" * 32)):
            result = against(dict(live, **{field: value}), intel, "77")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(f"{field} differs: {value} != {receipt[field]}", result.stderr)

        # A receipt that disagrees with the live build fails, and both values are shown.
        for field, value in (("bundle_cid", OTHER), ("component_sha256", "55" * 32)):
            with self.subTest(different=field):
                result = against(dict(other, **{field: value}))
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f"{field} differs: {value} != {receipt[field]}", result.stderr)

        # A receipt that cannot count is refused before anything is built.
        without = [({k: v for k, v in other.items() if k != field}, f"without {field}")
                   for field in other if field not in ("github_run", "commit")]
        relabelled = [(dict(other, host_os=system, host_arch=arch), f"from {system} {arch}")
                      for system, arch in (linux, ("linux", "arm64"), intel, ("windows", "x86_64"))]
        bad_cids = [(dict(other, bundle_cid=cid), f"cid {cid}")
                    for cid in (OTHER[:-1], OTHER.upper(), OTHER[:-1] + "b", OTHER[:-1] + "0", "z" + OTHER[1:])]
        for record, name in [({}, "empty"), (None, "null"), ([], "list"), *without, *relabelled, *bad_cids]:
            with self.subTest(receipt=name):
                self.assertNotEqual(against(record).returncode, 0)
                self.assertEqual(calls.read_text(), "")

        # The program must have used the pin of this checkout.
        (self.root / "mode").write_text("other-pin")
        result = against(other)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("elastos used builder_image", result.stderr)
        (self.root / "mode").write_text("success")

        # Change one real input at a time. Each must stop the check and say how to remake the receipt.
        edits = (
            ("starter_source_sha256", scaffold / "src/lib.rs", '"Starter"', '"Starter" '),
            ("starter_source_sha256", scaffold / "lib/VERSION", "of that", "of a"),
            ("cargo_lock_sha256", scaffold / "Cargo.lock", "[[package]]", "# changed\n[[package]]"),
            ("builder_pin_sha256", pin, "{", "{ "),
            ("wasm_std_tree_sha256", pin, hashlib.sha256(library).hexdigest(), "ab" * 32),
            ("builder_image", pin, "11" * 32, "12" * 32),
        )
        remake = "scripts/cc2-remake-macos-receipt.sh"
        for name, path, old, new in edits:
            with self.subTest(changed=name, path=path.name):
                original = path.read_text()
                self.assertIn(old, original)
                path.write_text(original.replace(old, new, 1))
                result = against(other)
                path.write_text(original)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("the macOS receipt is stale", result.stderr)
                self.assertIn(f"  {name}: receipt ", result.stderr)
                self.assertIn(remake, result.stderr)
                self.assertEqual(calls.read_text(), "", "a stale receipt must stop the check before it builds")
                # A changed pin also changes the values read from it. Every other input stands alone.
                named = [line.split(":")[0].strip() for line in result.stderr.splitlines() if ": receipt " in line]
                self.assertEqual(named, [name] if path != pin or name == "builder_pin_sha256"
                                 else ["builder_pin_sha256", name])

        # Another version writes its own name into the starter. That is one changed input, not two: a release compares
        # its starter with a record that a development build made. A name of anybody else is refused at once.
        (self.root / "version").write_text("elastos 1.0.1")
        library_of("1.0.1", "cd" * 32)
        result = against(other)
        self.assertNotEqual(result.returncode, 0)
        named = [line.split(":")[0].strip() for line in result.stderr.splitlines() if ": receipt " in line]
        self.assertEqual(named, ["elastos_version"])
        made = dict(other, elastos_version="elastos 1.0.1")
        self.assertEqual(against(made).returncode, 0)
        for version, digest in (("1.0.0", "ab" * 32), ("1.0.1", "short")):
            library_of(version, digest)
            result = against(made)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("lib/VERSION names", result.stderr)
            self.assertEqual(calls.read_text(), "")
        (self.root / "version").write_text("elastos 1.0.0")
        library_of("1.0.0")

        # Newer build code: a pull request passes with a clear warning, a release check fails.
        older = "the Mac half is older than the build code; remake it before a release"
        summary = self.root / "summary.md"
        env["GITHUB_STEP_SUMMARY"] = str(summary)
        shipped = self.root / "tools/capsule-builder/macos-receipt.json"
        shipped.write_text(json.dumps(dict(receipt, host_os="darwin", host_arch="arm64")))

        def release():
            return subprocess.run([script, "require-current-receipt"], text=True, capture_output=True, env=env)

        self.assertEqual(release().returncode, 0)
        summary.write_text("")
        self.assertEqual(against(other).returncode, 0)
        self.assertEqual(summary.read_text(), "", "a current receipt gives no warning")
        for path in builder_source:
            with self.subTest(newer=path.name):
                path.write_text("// changed\n")
                # An older program beside newer source is refused: it reports what it was built from.
                result = against(other)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("elastos used builder_source_sha256", result.stderr)
                rebuilt = hashlib.sha256()
                for name in listed:
                    rebuilt.update(name.encode() + b"\0" + hashlib.sha256((self.root / name).read_bytes()).digest())
                (self.root / "built-from").write_text(rebuilt.hexdigest())
                summary.write_text("")
                result = against(other)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f"::warning title=CC-2::{older}", result.stdout)
                self.assertIn(older, summary.read_text())
                self.assertIn(remake, summary.read_text())
                # The warning excuses nothing else.
                self.assertNotEqual(against(dict(other, bundle_cid=OTHER)).returncode, 0)
                self.assertNotEqual(against(dict(other, builder_image=IMAGE.replace("11", "12"))).returncode, 0)
                result = release()
                path.write_text("// builder\n")
                (self.root / "built-from").write_text(built_from.hexdigest())
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("  builder_source_sha256: receipt ", result.stderr)
                self.assertIn(remake, result.stderr)
        for record in ({}, None, [], dict(receipt, host_os="linux", host_arch="x86_64")):
            shipped.write_text(json.dumps(record))
            self.assertNotEqual(release().returncode, 0, record)
        shipped.unlink()
        self.assertNotEqual(release().returncode, 0)

    def test_committed_macos_receipt(self):
        repo = CHECK.parents[1]
        receipt = json.loads((repo / "tools/capsule-builder/macos-receipt.json").read_text())
        pin = (repo / "tools/capsule-builder/builder-pin.json").read_bytes()
        self.assertEqual((receipt["host_os"], receipt["host_arch"]), ("darwin", "arm64"))
        self.assertIn("Not a live CI build", receipt["note"])
        # Its value may be older than the build code between releases, but it must be there.
        self.assertRegex(str(receipt.get("builder_source_sha256")), r"^[0-9a-f]{64}\Z")
        remake = "make the macOS receipt again: run scripts/cc2-remake-macos-receipt.sh"
        self.assertEqual(receipt["builder_pin_sha256"], hashlib.sha256(pin).hexdigest(), remake)
        for field in ("builder_image", "wasm_std_tree_sha256"):
            self.assertEqual(receipt[field], json.loads(pin)[field], remake)


if __name__ == "__main__":
    unittest.main()
