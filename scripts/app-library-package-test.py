#!/usr/bin/env python3
"""The app library can be downloaded by itself (CC-1), proven from a local folder and without any connection.

    ELASTOS=<elastos program> scripts/app-library-package-test.py

A folder stands in for the public registry: it has the two packages that scripts/app-library-package.py makes, and the
packages of others that a new project needs, from this computer's own Cargo store. A new project then drops its copy of
the library and names the download, as the first page of the package says. Its tests pass, and `elastos capsule build`
builds the app. A package that was changed on the way is refused."""
import hashlib
import json
import os
import runpy
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
PACKAGE = ROOT / "scripts/app-library-package.py"
OURS = ("elastos-capsule-os", "elastos-frame-rules")


def index_path(name):
    if len(name) <= 3:
        return Path(str(len(name)), *([name[0]] if len(name) == 3 else []), name)
    return Path(name[:2], name[2:4], name)


def needs(manifest):
    """The dependencies of a published package, as the index of a registry lists them."""
    rows = []

    def add(table, kind, target):
        for name, value in table.items():
            value = {"version": value} if isinstance(value, str) else value
            row = {"name": name, "req": value["version"], "features": value.get("features", []),
                   "optional": value.get("optional", False), "default_features": value.get("default-features", True),
                   "target": target, "kind": kind}
            if "package" in value:
                row["package"] = value["package"]
            rows.append(row)

    for key, kind in (("dependencies", "normal"), ("build-dependencies", "build"), ("dev-dependencies", "dev")):
        add(manifest.get(key, {}), kind, None)
        for target, tables in manifest.get("target", {}).items():
            add(tables.get(key, {}), kind, target)
    return rows


class Registry:
    """A folder with the layout of Cargo's local registry."""

    def __init__(self, folder):
        self.folder = folder
        (folder / "index").mkdir(parents=True)

    def add(self, crate):
        with tarfile.open(crate) as packed:
            manifest = tomllib.loads(packed.extractfile(f"{crate.stem}/Cargo.toml").read().decode())
        package = manifest["package"]
        row = {"name": package["name"], "vers": package["version"], "deps": needs(manifest),
               "cksum": hashlib.sha256(crate.read_bytes()).hexdigest(), "features": manifest.get("features", {}), "yanked": False}
        # Features named with "dep:" need the second form of the index.
        row.update(features={}, features2=row["features"], v=2)
        entry = self.folder / "index" / index_path(package["name"].lower())
        entry.parent.mkdir(parents=True, exist_ok=True)
        with entry.open("a") as lines:
            lines.write(json.dumps(row) + "\n")
        shutil.copy(crate, self.folder / crate.name)


class PackageSources(unittest.TestCase):
    def setUp(self):
        self.out = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.packages = runpy.run_path(str(PACKAGE))["packages"]

    def test_serde_matches_the_library(self):
        self.packages(self.out)
        name = "elastos-frame-rules"
        original = tomllib.loads((ROOT / "elastos/crates" / name / "Cargo.toml").read_text())
        made = tomllib.loads((self.out / "source" / name / "Cargo.toml").read_text())
        for table in ("features", "dependencies"):
            self.assertEqual(made[table], original[table])

    def test_only_wit_package_folders_are_copied(self):
        wit = ROOT / "elastos/wit/packages"
        stray = self.out / ".DS_Store"
        stray.touch()
        with mock.patch.object(Path, "iterdir", return_value=[*wit.iterdir(), stray]):
            self.packages(self.out)
        copied = self.out / "source/elastos-capsule-os/wit"
        self.assertEqual({p.name for p in copied.iterdir()},
                         {p.name for p in wit.iterdir() if p.is_dir() and p.name != "commands-0.1"})

    def test_download_builds_and_tests_with_all_features(self):
        self.packages(self.out)
        source = self.out / "source"
        subprocess.run(["cargo", "check", "--all-features", "--offline"], cwd=source, check=True)
        # The same packages of others as in Home, also when one of them was taken back or a newer one is out.
        named = lambda lock: {(p["name"], p["version"]) for p in tomllib.loads(lock.read_text())["package"] if "source" in p}
        used = named(source / "Cargo.lock")
        self.assertIn("serde", dict(used))
        self.assertLessEqual(used, named(ROOT / "elastos/Cargo.lock"))
        for flags in ([], ["--all-features"]):
            tested = subprocess.check_output(["cargo", "test", "--offline", *flags], cwd=source, text=True)
            self.assertIn("a_picture_that_claims_too_much_is_refused ... ok", tested)
            self.assertIn("a_button_respects_the_frame_action_limit ... ok", tested)


class TheLibraryByItself(unittest.TestCase):
    def setUp(self):
        self.program = os.environ.get("ELASTOS")
        self.assertTrue(self.program, "Name the elastos program: ELASTOS=<path>")
        self.work = Path(tempfile.mkdtemp(prefix="app-library-"))
        self.addCleanup(shutil.rmtree, self.work, True)
        self.store = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/cache"
        home = self.work / "home"
        home.mkdir()
        rust = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
        self.env = dict(os.environ, HOME=str(home), RUSTUP_TOOLCHAIN=rust, XDG_DATA_HOME=str(home / "data"),
                        CARGO_HOME=str(self.work / "cargo-home"), CARGO_TARGET_DIR=str(self.work / "target"),
                        CARGO_NET_OFFLINE="true",
                        RUSTUP_HOME=os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")))

    def run_in(self, folder, *command, ok=True):
        done = subprocess.run([str(part) for part in command], cwd=folder, env=self.env, capture_output=True, text=True)
        if ok:
            self.assertEqual(done.returncode, 0, f"{command}\n{done.stdout}\n{done.stderr}")
        return done

    def package(self, name):
        out = self.work / name
        done = subprocess.run([sys.executable, str(PACKAGE), str(out)], capture_output=True, text=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        return out

    def test_a_project_uses_the_download_in_place_of_its_copy(self):
        made, again = self.package("made"), self.package("again")
        self.assertEqual((made / "SHA256SUMS").read_text(), (again / "SHA256SUMS").read_text(),
                         "the same source gave other packages")
        self.run_in(self.work, self.program, "capsule", "init", "notes")
        project = self.work / "notes"

        # What is downloaded is what a project gets as its copy, word for word.
        version = tomllib.loads((ROOT / "elastos/Cargo.toml").read_text())["workspace"]["package"]["version"]
        for name in OURS:
            with tarfile.open(made / f"{name}-{version}.crate") as packed:
                packed.extractall(self.work / "unpacked", filter="data")
            opened = self.work / "unpacked" / f"{name}-{version}"
            files = lambda folder: {str(path.relative_to(folder)): path.read_bytes()
                                    for path in folder.rglob("*") if path.is_file()}
            self.assertEqual(files(opened / "src"), files(project / "lib" / name / "src"), name)
            self.assertTrue((opened / "LICENSE").is_file() and (opened / "README.md").is_file())
            if name == OURS[0]:
                self.assertEqual(files(opened / "wit"), files(project / "wit"))
                readme = (opened / "README.md").read_text()

        registry = Registry(self.work / "registry")
        for name in OURS:
            registry.add(made / f"{name}-{version}.crate")
        for package in tomllib.loads((project / "Cargo.lock").read_text())["package"]:
            if "checksum" in package:
                stored = f"{package['name']}-{package['version']}.crate"
                found = next(self.store.glob(f"*/{stored}"), None)
                self.assertIsNotNone(found, f"{stored} is not in this computer's Cargo store")
                registry.add(found)
        (self.work / "cargo-home").mkdir(exist_ok=True)
        (self.work / "cargo-home/config.toml").write_text(
            f'[source.crates-io]\nreplace-with = "folder"\n[source.folder]\nlocal-registry = "{registry.folder}"\n')

        def build():
            built = json.loads(self.run_in(project, self.program, "capsule", "build", "--replace", "--json").stdout)
            cid = built.get("cid") or built.get("bundle_cid")
            self.assertTrue(cid, built)
            return cid
        with_copy = build()

        # The project follows the first page of the package.
        lines = readme.split("```toml\n")[1].split("```")[0]
        manifest = (project / "Cargo.toml").read_text()
        head, rest = manifest.split("[dependencies]", 1)
        (project / "Cargo.toml").write_text(head + lines + "\n[profile.release]" + rest.split("[profile.release]", 1)[1])
        shutil.rmtree(project / "lib")
        # Before refreshing Cargo.lock, the locked build refuses the changed dependencies.
        stale = self.run_in(project, self.program, "capsule", "build", "--replace", "--json", ok=False)
        self.assertNotEqual(stale.returncode, 0)
        self.assertIn("--locked", stale.stderr)
        commands = [shlex.split(line) for line in readme.split("```sh\n")[1].split("```")[0].splitlines() if line.strip()]
        self.assertEqual(commands, [["cargo", "generate-lockfile"]])
        for command in commands:
            self.run_in(project, *command)
        lock = tomllib.loads((project / "Cargo.lock").read_text())["package"]
        self.assertEqual({one["name"] for one in lock if one["name"] in OURS and "checksum" in one}, set(OURS))
        tested = self.run_in(project, "cargo", "test", "--locked")
        self.assertIn("1 passed", tested.stdout)
        # The compiler writes into the app where the library's source stood, so the ID is another one. The first page
        # says so. When this fails, take that sentence away.
        self.assertIn("another ID", readme)
        self.assertNotEqual(build(), with_copy)

        # The build checks what was downloaded: a changed package is refused.
        crate = registry.folder / f"{OURS[0]}-{version}.crate"
        crate.write_bytes(crate.read_bytes() + b"\0")
        shutil.rmtree(self.work / "cargo-home/registry", True)
        refused = self.run_in(project, "cargo", "test", "--locked", ok=False)
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("checksum", refused.stderr)


if __name__ == "__main__":
    unittest.main()
