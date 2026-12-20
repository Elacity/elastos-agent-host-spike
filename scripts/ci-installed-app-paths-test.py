#!/usr/bin/env python3
"""scripts/ci-installed-app-paths.py: its rule on plain path lists, its reading of a
pull request in throwaway git repositories, and the rule against this repository."""
from contextlib import ExitStack
import errno
import hashlib
import importlib.util
import inspect
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("ci-installed-app-paths.py")


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


paths = load("ci_installed_app_paths", SCRIPT)
fixture_git = load("fixture_git_env", Path(__file__).with_name("fixture-git-env.py"))
REPO = Path(__file__).resolve().parents[1]
NOTES = ["lab/redteam/README.md", "docs/CARRIER.md", "PRINCIPLES.md"]


class RuleTest(unittest.TestCase):
    def test_a_change_list_of_lab_files_skips(self):
        self.assertFalse(paths.must_run(["lab/redteam/README.md", "lab/wasm-capsule/tools/src/run.rs",
                                         "lab/useful-task/Cargo.toml"]))

    def test_a_change_list_of_docs_files_skips(self):
        self.assertFalse(paths.must_run(["docs/CARRIER.md", "docs/system-map/viewer.html", "docs/audits/a.md"]))

    def test_markdown_at_the_repository_root_skips(self):
        self.assertFalse(paths.must_run(["README.md", "PRINCIPLES.md", "AGENTS.md"]))

    def test_one_rust_file_among_notes_runs(self):
        self.assertTrue(paths.must_run([*NOTES, "elastos/crates/elastos-runtime/src/lib.rs"]))
        self.assertTrue(paths.must_run(["capsules/home/src/main.rs", *NOTES]))

    def test_a_path_under_dot_github_runs(self):
        self.assertTrue(paths.must_run([".github/workflows/ci.yml"]))
        self.assertTrue(paths.must_run([*NOTES, ".github/CODEOWNERS"]))

    def test_an_empty_change_list_runs(self):
        self.assertTrue(paths.must_run([]))

    def test_names_that_only_look_like_notes_folders_or_markdown_run(self):
        for path in ("labs/x", "lab-extra/x", "lab", "docs", "docs.md.rs", "docs-old/x.md", "docs.md/x",
                     "Lab/x.md", "DOCS/x.md", "README.MD", "README.md.sh", "notes.mdx", ".md/x",
                     "capsules/lab/x.md", "elastos/docs/PEER_PROTOCOL.md", "scripts/docs/x", "x/lab/y"):
            with self.subTest(path=path):
                self.assertTrue(paths.must_run([path]))
                self.assertTrue(paths.must_run([*NOTES, path]))

    def test_a_readme_outside_the_notes_folders_runs(self):
        # setup-source-home.sh copies each capsule folder whole into the installed app.
        for path in ("capsules/home/README.md", "capsules/documents/README.md", "elastos/README.md",
                     "scripts/README.md", "examples/photo-viewer/README.md", "elastos/CHANGELOG.md"):
            with self.subTest(path=path):
                self.assertTrue(paths.must_run([path]))

    def test_a_manifest_of_a_lab_crate_the_build_loads_runs(self):
        for crate in paths.LAB_CRATES_THE_BUILD_LOADS:
            for name in ("Cargo.toml", "probe/Cargo.toml"):
                with self.subTest(path=crate + name):
                    self.assertTrue(paths.must_run([crate + name]))
                    self.assertTrue(paths.must_run([*NOTES, crate + name]))
            # The release build compiles none of the crate's other files.
            self.assertFalse(paths.must_run([crate + "README.md", crate + "src/lib.rs", crate + "tests/effects.rs",
                                             crate + "falsifiers.json", crate + "Cargo.lock", crate + "xCargo.toml"]))
        # A lab crate no outside manifest names is skipped whole.
        self.assertFalse(paths.must_run(["lab/redteam/Cargo.toml", "lab/redteam/src/lib.rs"]))

    def test_a_file_the_runtime_serves_runs(self):
        for path in paths.SERVED_BY_THE_RUNTIME:
            with self.subTest(path=path):
                self.assertTrue(paths.must_run([path]))
                self.assertTrue(paths.must_run([*NOTES, path]))


class PullRequestTest(unittest.TestCase):
    """A base branch on origin and a pull request head, as the pr-substance job sees them."""

    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="installed-app-paths-")
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        self.env = fixture_git.fixture_git_env(self.root, {key: "fixture" for key in fixture_git.IDENTITY})
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.git("init", "-q", "-b", "main")
        self.write({"lab/x.md": "lab note\n", "capsules/home/src/main.rs": "fn main() {}\n", "docs/a.md": "a\n"})
        self.commit("base")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.git("checkout", "-q", "-b", "work")

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.repo), *args], env=self.env, check=True,
                              capture_output=True, text=True).stdout.strip()

    def write(self, files):
        for name, text in files.items():
            (self.repo / name).parent.mkdir(parents=True, exist_ok=True)
            (self.repo / name).write_text(text)

    def commit(self, message):
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", message)
        return self.git("rev-parse", "HEAD")

    def decide(self, head, base="main", cwd=None):
        with mock.patch.dict(os.environ, self.env, clear=True):
            return paths.decide({"BASE_REF": base, "HEAD_SHA": head}, cwd or self.repo)

    def changed(self, head):
        with mock.patch.dict(os.environ, self.env, clear=True):
            return sorted(paths.changed_paths("origin/main", head, self.repo))

    def test_a_pull_request_of_notes_and_lab_files_skips(self):
        self.write({"lab/x.md": "changed\n", "docs/new/b.md": "b\n", "NOTES.md": "n\n"})
        head = self.commit("notes")
        self.assertEqual(self.changed(head), ["NOTES.md", "docs/new/b.md", "lab/x.md"])
        self.assertEqual(self.decide(head), (False, "all 3 changed paths are notes or lab files"))

    def test_a_pull_request_with_one_code_file_runs(self):
        self.write({"lab/x.md": "changed\n", "capsules/home/src/main.rs": "fn main() { }\n"})
        run, reason = self.decide(self.commit("code"))
        self.assertTrue(run)
        self.assertIn("1 of 2 changed paths are not notes or lab files, first 'capsules/home/src/main.rs'", reason)

    def test_a_pull_request_that_changes_nothing_runs(self):
        self.assertEqual(self.decide(self.commit("empty")), (True, "no changed path"))

    def test_a_rename_out_of_lab_runs(self):
        self.git("mv", "lab/x.md", "capsules/x.md")
        head = self.commit("move out")
        self.assertEqual(self.changed(head), ["capsules/x.md", "lab/x.md"])
        self.assertTrue(self.decide(head)[0])

    def test_a_rename_into_lab_runs(self):
        (self.repo / "lab/src").mkdir()
        self.git("mv", "capsules/home/src/main.rs", "lab/src/main.rs")
        head = self.commit("move in")
        self.assertEqual(self.changed(head), ["capsules/home/src/main.rs", "lab/src/main.rs"])
        self.assertTrue(self.decide(head)[0])

    def test_a_rename_inside_lab_skips(self):
        self.git("mv", "lab/x.md", "lab/y.md")
        head = self.commit("move inside")
        self.assertEqual(self.changed(head), ["lab/x.md", "lab/y.md"])
        self.assertFalse(self.decide(head)[0])

    def test_a_deleted_code_file_runs(self):
        self.git("rm", "-q", "capsules/home/src/main.rs")
        self.assertTrue(self.decide(self.commit("delete"))[0])

    def test_code_that_only_the_base_branch_gained_does_not_count(self):
        self.write({"lab/x.md": "changed\n"})
        head = self.commit("notes")
        self.git("checkout", "-q", "main")
        self.write({"capsules/home/src/main.rs": "fn main() { println!(); }\n"})
        self.git("update-ref", "refs/remotes/origin/main", self.commit("base moved"))
        self.assertEqual(self.changed(head), ["lab/x.md"])
        self.assertFalse(self.decide(head)[0])

    def test_a_git_failure_runs(self):
        self.write({"lab/x.md": "changed\n"})
        head = self.commit("notes")
        self.assertFalse(self.decide(head)[0])
        cases = {"an unknown head": self.decide("0" * 40), "an unknown base branch": self.decide(head, base="gone"),
                 "a folder that is no repository": self.decide(head, cwd=self.root),
                 "a folder that does not exist": self.decide(head, cwd=self.root / "absent")}
        for name, (run, reason) in cases.items():
            with self.subTest(name=name):
                self.assertTrue(run)
                self.assertIn("the changed paths could not be read", reason)
        with mock.patch.dict(os.environ, self.env, clear=True):
            for environ in ({}, {"BASE_REF": "main"}, {"HEAD_SHA": head}):
                self.assertEqual(paths.decide(environ, self.repo),
                                 (True, "the changed paths could not be read (KeyError)"))

    def run_script(self, head):
        output = self.root / "output"
        output.write_text("")
        result = subprocess.run([sys.executable, "-I", str(SCRIPT)], cwd=self.repo, capture_output=True, text=True,
                                env={**self.env, "BASE_REF": "main", "HEAD_SHA": head, "GITHUB_OUTPUT": str(output)})
        return result.returncode, output.read_text(), result.stdout

    def test_the_script_writes_its_answer_as_the_step_output(self):
        self.write({"docs/a.md": "changed\n"})
        notes = self.commit("notes")
        self.assertEqual(self.run_script(notes)[:2], (0, "run=false\n"))
        self.write({"scripts/x.sh": "true\n"})
        code = self.commit("code")
        self.assertEqual(self.run_script(code)[:2], (0, "run=true\n"))
        status, output, shown = self.run_script("0" * 40)
        self.assertEqual((status, output), (0, "run=true\n"))
        self.assertIn("installed-app jobs run: the changed paths could not be read", shown)


TRACKED = frozenset(subprocess.check_output(["git", "ls-files"], cwd=REPO, text=True).splitlines())


def lab_crates_named_from_outside_lab():
    """Every lab crate a manifest outside lab/ names by path, with the lab crates those name."""
    def named(manifest):
        folder = os.path.dirname(manifest)
        for value in re.findall(r"""["']([^"'\n]+)["']""", (REPO / manifest).read_text()):
            crate = os.path.normpath(os.path.join(folder, value))
            if crate.startswith("lab/") and crate + "/Cargo.toml" in TRACKED:
                yield crate + "/"

    found = set()
    queue = [name for name in TRACKED if name.endswith("Cargo.toml") and not name.startswith("lab/")]
    while queue:
        for crate in named(queue.pop()):
            if crate not in found:
                found.add(crate)
                queue.append(crate + "Cargo.toml")
    return found


def tables_naming_lab(manifest, folder):
    """The table of a manifest in folder above each line that names a path under lab/."""
    table = ""
    for line in manifest.splitlines():
        if line.startswith("["):
            table = line.strip()
        for value in re.findall(r"""["']([^"'\n]+)["']""", line):
            if os.path.normpath(os.path.join(folder, value)).startswith("lab/"):
                yield table


INCLUDE = re.compile(r"\binclude(?:_str|_bytes)?!\s*\(")


def include_arguments(text):
    """The argument of each include!, include_str! and include_bytes! call, to its closing bracket."""
    for start in INCLUDE.finditer(text):
        depth, index, quoted = 1, start.end(), False
        while depth and index < len(text):
            char = text[index]
            if quoted:
                index += char == "\\"
                quoted = char != '"'
            elif char == '"':
                quoted = True
            else:
                depth += (char == "(") - (char == ")")
            index += 1
        yield " ".join(text[start.end():index - 1].split())


def included_notes(source_name, text):
    """Notes paths a Rust source includes: a literal path is resolved from the
    source file, and any other include argument must not name notes at all."""
    for argument in include_arguments(text):
        literal = re.fullmatch(r'"([^"]+)"', argument)
        if literal:
            target = os.path.normpath(os.path.join(os.path.dirname(source_name), literal[1]))
            if paths.is_notes_or_lab(target):
                yield target
        elif re.search(r"\.md\b|\bdocs/|\blab/", argument):
            yield argument


class RepositoryTest(unittest.TestCase):
    """The two exceptions in the rule are the ones this repository has."""

    def test_the_rule_lists_every_lab_crate_a_manifest_outside_lab_names(self):
        found = lab_crates_named_from_outside_lab()
        self.assertIn("lab/agent-conformance/", found)
        top = {crate for crate in found if not any(crate != other and crate.startswith(other) for other in found)}
        self.assertEqual(top, set(paths.LAB_CRATES_THE_BUILD_LOADS))

    def test_only_a_dev_dependency_outside_lab_names_a_lab_crate(self):
        # A release build loads a dev-dependency's manifest and compiles none of its files;
        # a lab crate named as a dependency proper would be compiled into the installed app.
        named = {}
        for name in TRACKED:
            if name.endswith("Cargo.toml") and not name.startswith("lab/"):
                tables = set(tables_naming_lab((REPO / name).read_text(), os.path.dirname(name)))
                if tables:
                    named[name] = tables
        self.assertEqual(named, {
            "capsules/model-provider/Cargo.toml": {"[dev-dependencies]"},
            "capsules/wallet-provider/Cargo.toml": {"[dev-dependencies]"},
        })
        self.assertEqual(set(tables_naming_lab('[dependencies]\nlab-x = { path = "../../lab/x" }\n', "capsules/a")),
                         {"[dependencies]"})
        self.assertEqual(set(tables_naming_lab("[build-dependencies.lab-x]\npath = '../../lab/x'\n", "capsules/a")),
                         {"[build-dependencies.lab-x]"})

    def test_the_rule_lists_every_file_the_runtime_serves(self):
        handler = (REPO / "elastos/crates/elastos-server/src/api/handlers/docs.rs").read_text()
        table = handler.split("const ALLOWED_DOCS", 1)[1].split("];", 1)[0]
        served = {path for _, path in re.findall(r'\("([^"]+)",\s*"([^"]+)"\)', table)}
        self.assertEqual(served, set(paths.SERVED_BY_THE_RUNTIME))
        # The handler reads nothing outside that table.
        self.assertEqual(handler.count("docs_dir.join("), 2)
        self.assertEqual(handler.count("docs_dir.join(rel_path)"), 2)

    def test_no_rust_source_outside_lab_includes_a_notes_path(self):
        sources = [name for name in TRACKED if name.endswith(".rs") and not name.startswith("lab/")]
        self.assertGreater(len(sources), 500)
        seen = 0
        for name in sources:
            text = (REPO / name).read_text(encoding="utf-8", errors="replace")
            seen += len(list(include_arguments(text)))
            self.assertEqual(list(included_notes(name, text)), [], name)
        self.assertGreater(seen, 100)
        # The check sees a planted include of each kind.
        self.assertEqual(list(included_notes("elastos/crates/a/src/lib.rs", 'x = include_str!("../../../../docs/A.md");')),
                         ["docs/A.md"])
        self.assertEqual(list(included_notes("capsules/a/src/main.rs", 'include_bytes!(\n  "../../../README.md"\n);')),
                         ["README.md"])
        self.assertEqual(list(included_notes("capsules/a/src/main.rs", 'x = include_str!("../capsule.json");')), [])
        self.assertEqual(list(included_notes("a/b.rs", 'include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../lab/x"));')),
                         ['concat!(env!("CARGO_MANIFEST_DIR"), "/../lab/x")'])

    def test_no_tracked_link_outside_the_notes_folders_points_into_them(self):
        listing = subprocess.check_output(["git", "ls-files", "-s"], cwd=REPO, text=True).splitlines()
        self.assertGreater(len(listing), 1000)
        for line in listing:
            mode, name = line.split(" ", 1)[0], line.split("\t", 1)[1]
            self.assertNotEqual(mode, "160000", f"{name}: a submodule's changes do not show as its paths")
            if mode == "120000" and not paths.is_notes_or_lab(name):
                target = os.path.normpath(os.path.join(os.path.dirname(name), os.readlink(REPO / name)))
                self.assertFalse(paths.is_notes_or_lab(target) or target.rstrip("/") in ("lab", "docs"),
                                 f"{name} points into the notes folders")


class IdleRamJourneyTest(unittest.TestCase):
    """The idle-memory journey is registered and refuses one byte over the budget file."""

    def setUp(self):
        self.journey = load("ci_installed_journeys", REPO / "scripts/ci-installed-journeys.py")
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)

    def test_perf_idle_ram_refuses_one_byte_over_the_budget(self):
        self.assertIn("perf-idle-ram", getattr(self.journey, "JOURNEY_HANDLERS", {}))
        budgets = json.loads((REPO / "elastos/perf-budgets.json").read_text())
        budget = budgets["home_idle_ram_mib"] * 1024 * 1024
        self.assertEqual(budgets["home_idle_ram_mib"], 250)
        handler = self.journey.JOURNEY_HANDLERS["perf-idle-ram"]
        over = handler(sample_bytes=budget + 1)
        self.assertFalse(over["pass"])
        self.assertEqual(over["budget_mib"], 250)
        self.assertIn("250", over["cause"])
        self.assertTrue(handler(sample_bytes=budget)["pass"])

    def test_passkey_registration_uses_a_persistent_browser_context(self):
        script = self.journey.PASSKEY_REGISTRATION
        self.assertIn("launchPersistentContext(process.argv[3]", script)
        self.assertNotIn("--user-data-dir", script)
        self.assertNotIn("chromium.launch(", script)
        path = self.root / "idle-passkey.mjs"
        path.write_text(script)
        checked = subprocess.run(["node", "--check", str(path)], capture_output=True, text=True)
        self.assertEqual(checked.returncode, 0, checked.stderr)

    def test_idle_journey_signs_and_binds_the_installed_candidate(self):
        source = inspect.getsource(self.journey.run_perf_idle_ram)
        self.assertLess(source.index("sign_fixture_install"), source.index('"gateway"'))
        self.assertIn("require_idle_installation", source)
        self.assertIn("require_idle_providers", source)
        self.assertLess(source.index("require_idle_providers"), source.index("collect_sample"))
        for word in ("browser-vz-engine-supervisor", "IDLE_BROWSER_PLATFORMS"):
            self.assertIn(word, source)
            missing = source.replace(word, "")
            self.assertNotIn(word, missing)
            with self.assertRaises(AssertionError):
                self.assertIn(word, missing)
        commit, tree = "a" * 40, "b" * 40
        digest = "sha256:" + "c" * 64
        components = "sha256:" + "d" * 64
        host = self.journey.host_install_platform()
        receipt = {
            "source": {"commit": commit, "tree": tree, "clean": True},
            "runtime": {"parity": True, "built_sha256": digest, "installed_sha256": digest},
            "components_sha256": components,
            "platform": host,
        }
        self.assertEqual(
            self.journey.require_idle_installation(receipt, commit, tree, components), host)
        # A receipt for another platform must fail against this host (e.g. linux-amd64 on macOS).
        other = "darwin-arm64" if host != "darwin-arm64" else "linux-amd64"
        wrong_host = json.loads(json.dumps(receipt))
        wrong_host["platform"] = other
        with self.assertRaises(RuntimeError) as caught:
            self.journey.require_idle_installation(wrong_host, commit, tree, components)
        self.assertIn("does not match host", str(caught.exception))
        linux_receipt = json.loads(json.dumps(receipt))
        linux_receipt["platform"] = "linux-amd64"
        with self.assertRaises(RuntimeError) as caught:
            self.journey.require_idle_installation(
                linux_receipt, commit, tree, components, expected_platform="darwin-arm64")
        self.assertIn("does not match host", str(caught.exception))
        self.assertEqual(self.journey.host_install_platform("linux", "x86_64"), "linux-amd64")
        self.assertEqual(self.journey.host_install_platform("linux", "aarch64"), "linux-arm64")
        self.assertEqual(self.journey.host_install_platform("darwin", "arm64"), "darwin-arm64")
        for bad_os, bad_arch in (("darwin", "x86_64"), ("freebsd", "x86_64")):
            with self.assertRaises(RuntimeError):
                self.journey.host_install_platform(bad_os, bad_arch)
        stale = json.loads(json.dumps(receipt))
        stale["source"]["commit"] = "e" * 40
        with self.assertRaises(RuntimeError) as caught:
            self.journey.require_idle_installation(stale, commit, tree, components)
        self.assertIn("candidate", str(caught.exception))
        dirty = json.loads(json.dumps(receipt))
        dirty["source"]["clean"] = False
        with self.assertRaises(RuntimeError):
            self.journey.require_idle_installation(dirty, commit, tree, components)
        drifted = json.loads(json.dumps(receipt))
        drifted["source"]["tree"] = "f" * 40
        with self.assertRaises(RuntimeError):
            self.journey.require_idle_installation(drifted, commit, tree, components)
        unsigned = json.loads(json.dumps(receipt))
        unsigned["runtime"]["parity"] = False
        with self.assertRaises(RuntimeError):
            self.journey.require_idle_installation(unsigned, commit, tree, components)
        replaced = json.loads(json.dumps(receipt))
        replaced["runtime"]["built_sha256"] = "sha256:" + "a" * 64
        with self.assertRaises(RuntimeError):
            self.journey.require_idle_installation(replaced, commit, tree, components)
        swapped = json.loads(json.dumps(receipt))
        swapped["components_sha256"] = "sha256:" + "b" * 64
        with self.assertRaises(RuntimeError):
            self.journey.require_idle_installation(swapped, commit, tree, components)
        for platform in (None, "", "Linux"):
            blank = json.loads(json.dumps(receipt))
            blank["platform"] = platform
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_installation(blank, commit, tree, components)
            self.assertIn("platform", str(caught.exception))
        for conflicting in (
            {**receipt, "runtime": {**receipt["runtime"], "cargo_profile": "dev"}},
            {**receipt, "runtime": {**receipt["runtime"], "cargo_profile": "release"}},
            {**receipt, "cargo_profile": "dev"},
        ):
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_installation(conflicting, commit, tree, components)
            self.assertIn("conflicts with build provenance", str(caught.exception))
        for extra_shape in (
            {**receipt, "runtime": {**receipt["runtime"], "extra": True}},
            {**receipt, "source": {**receipt["source"], "extra": True}},
            {**receipt, "extra": True},
            {**receipt, "schema": "wrong/v0"},
        ):
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_installation(extra_shape, commit, tree, components)
            self.assertIn("candidate", str(caught.exception))

    def _mock_proc_exe(self, mapping=None):
        """Isolate synthetic PIDs from the host's /proc/<pid>/exe links."""
        targets = {} if mapping is None else dict(mapping)
        real_readlink = os.readlink

        def readlink(path, *args, **kwargs):
            text = os.fspath(path)
            if text.startswith("/proc/") and text.endswith("/exe"):
                pid_text = text[len("/proc/"):-len("/exe")]
                if pid_text.isdigit() and int(pid_text) in targets:
                    value = targets[int(pid_text)]
                    if isinstance(value, BaseException):
                        raise value
                    return value
                raise OSError(errno.ENOENT, "no synthetic proc entry", text)
            return real_readlink(path, *args, **kwargs)

        return mock.patch.object(os, "readlink", side_effect=readlink)

    def _install_idle_providers(self, platform):
        bindir = self.root / "bin"
        bindir.mkdir()
        for name in self.journey.idle_provider_names(platform):
            path = bindir / name
            path.write_bytes(b"provider")
            path.chmod(0o700)
        return bindir

    def test_idle_providers_must_be_running_before_a_sample(self):
        bindir = self._install_idle_providers("linux-amd64")
        owned = {}
        for name in self.journey.idle_provider_names("linux-amd64"):
            owned[len(owned) + 1] = {"role": name.replace("-", "_"), "command": str(bindir / name)}
        with self._mock_proc_exe():
            self.journey.require_idle_providers(owned, self.root, "linux-amd64")
            stopped = dict(owned)
            stopped.pop(1)
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(stopped, self.root, "linux-amd64")
            self.assertIn("did not start", str(caught.exception))
            extra = bindir / "did-provider-extra"
            extra.write_bytes(b"not-did-provider")
            decoy = {pid: dict(row) for pid, row in owned.items()}
            decoy[1] = {"role": "did_provider", "command": str(extra)}
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(decoy, self.root, "linux-amd64")
            self.assertIn("did not start", str(caught.exception))
            # An unrelated helper that merely names the provider binary in its arguments must fail.
            helper_arg = {pid: dict(row) for pid, row in owned.items()}
            helper_arg[1] = {"role": "other", "command": "/usr/bin/helper --input " + str(bindir / "did-provider")}
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(helper_arg, self.root, "linux-amd64")
            self.assertIn("did not start", str(caught.exception))
            sandbox_arg = {pid: dict(row) for pid, row in owned.items()}
            sandbox_arg[1] = {
                "role": "other",
                "command": "sandbox-exec -p (allow default) /usr/bin/helper --input " + str(bindir / "did-provider"),
            }
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(sandbox_arg, self.root, "linux-amd64")
            self.assertIn("did not start", str(caught.exception))
            (bindir / "did-provider").unlink()
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(owned, self.root, "linux-amd64")
            self.assertIn("missing", str(caught.exception))
            arm = self.root / "arm"
            arm.mkdir()
            self.root = arm
            self._install_idle_providers("linux-amd64")
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(owned, arm, "darwin-arm64")
            self.assertIn("browser-engine-adapter", str(caught.exception))

    def test_idle_provider_accepts_a_private_exec_copy(self):
        bindir = self._install_idle_providers("linux-amd64")
        copy_dir = self.root / "provider-copies" / "elastos-provider-abc123"
        copy_dir.mkdir(parents=True)
        copy = copy_dir / "provider"
        copy.write_bytes((bindir / "did-provider").read_bytes())
        owned = {}
        for name in self.journey.idle_provider_names("linux-amd64"):
            command = str(bindir / name)
            if name == "did-provider":
                command = "sandbox-exec -p (allow default) " + str(copy)
            owned[len(owned) + 1] = {"role": "other", "command": command}
        with self._mock_proc_exe():
            self.journey.require_idle_providers(owned, self.root, "linux-amd64")
            self.assertEqual(owned[1]["role"], "did_provider")
            # Real Seatbelt flags (-p with multiple S-expressions and -D defines) and -- are accepted when the copy is the executable.
            owned[1] = {
                "role": "other",
                "command": (
                    '/usr/bin/sandbox-exec -p (version 1) (deny default) '
                    '(allow process-exec (literal (param "PROVIDER_EXECUTABLE"))) '
                    f'-D PROVIDER_EXECUTABLE={copy} {copy} --stdio'
                ),
            }
            self.journey.require_idle_providers(owned, self.root, "linux-amd64")
            self.assertEqual(owned[1]["role"], "did_provider")
            owned[1] = {"role": "other", "command": f"sandbox-exec -- {copy}"}
            self.journey.require_idle_providers(owned, self.root, "linux-amd64")
            self.assertEqual(owned[1]["role"], "did_provider")
            # Direct execution of the verified copy is accepted, but a helper naming the copy as an argument is refused.
            owned[1] = {"role": "other", "command": str(copy) + " --stdio"}
            self.journey.require_idle_providers(owned, self.root, "linux-amd64")
            self.assertEqual(owned[1]["role"], "did_provider")
            for decoy_command in (
                "/usr/bin/helper --input " + str(copy),
                "sandbox-exec -p (allow default) /usr/bin/helper --input " + str(copy),
                "sandbox-exec -p (allow default) helper --input " + str(copy),
                f"sandbox-exec -p (allow default) -D PROVIDER_EXECUTABLE={copy} /usr/bin/helper --input {copy}",
                f"sandbox-exec -p (allow default) -D FOO=/tmp/x helper --input {copy}",
                f"sandbox-exec -p (unclosed {copy}",
            ):
                with self.subTest(decoy_command=decoy_command):
                    owned[1] = {"role": "other", "command": decoy_command}
                    with self.assertRaises(RuntimeError) as caught:
                        self.journey.require_idle_providers(owned, self.root, "linux-amd64")
                    self.assertIn("did not start", str(caught.exception))
            owned[1] = {"role": "other", "command": "sandbox-exec -p (allow default) " + str(copy)}
            copy.write_bytes(b"different-bytes")
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(owned, self.root, "linux-amd64")
            self.assertIn("did not start", str(caught.exception))
            short = self.root / "provider-copies" / "elastos-provider-abcd" / "provider"
            short.parent.mkdir(parents=True)
            short.write_bytes((bindir / "did-provider").read_bytes())
            owned[1] = {"role": "other", "command": "sandbox-exec " + str(short)}
            with self.assertRaises(RuntimeError):
                self.journey.require_idle_providers(owned, self.root, "linux-amd64")
            legacy = self.root / "elastos-exec-abc123" / "executable"
            legacy.parent.mkdir()
            legacy.write_bytes((bindir / "did-provider").read_bytes())
            owned[1] = {"role": "other", "command": "sandbox-exec " + str(legacy)}
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(owned, self.root, "linux-amd64")
            self.assertIn("did not start", str(caught.exception))

    def test_idle_provider_accepts_a_proc_executable(self):
        bindir = self._install_idle_providers("linux-amd64")
        owned = {}
        for name in self.journey.idle_provider_names("linux-amd64"):
            command = str(bindir / name)
            if name == "did-provider":
                command = "/proc/self/fd/9"
            owned[len(owned) + 1] = {"role": "other", "command": command}
        with self._mock_proc_exe({1: str(bindir / "did-provider")}):
            self.journey.require_idle_providers(owned, self.root, "linux-amd64")
        self.assertEqual(owned[1]["role"], "did_provider")
        # When /proc/<pid>/exe resolves to another executable, command text must not override it.
        spoofed = {pid: dict(row) for pid, row in owned.items()}
        spoofed[1] = {"role": "other", "command": str(bindir / "did-provider")}
        with self._mock_proc_exe({1: "/usr/bin/helper"}):
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(spoofed, self.root, "linux-amd64")
        self.assertIn("did not start", str(caught.exception))
        # /proc/<pid>/exe pointing to a verified provider copy is accepted.
        copy_dir = self.root / "provider-copies" / "elastos-provider-xyz789"
        copy_dir.mkdir(parents=True)
        copy = copy_dir / "provider"
        copy.write_bytes((bindir / "did-provider").read_bytes())
        with self._mock_proc_exe({1: str(copy)}):
            self.journey.require_idle_providers(owned, self.root, "linux-amd64")
        self.assertEqual(owned[1]["role"], "did_provider")
        with self._mock_proc_exe():
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(owned, self.root, "linux-amd64")
        self.assertIn("did not start", str(caught.exception))

    def test_idle_provider_records_the_matched_role(self):
        bindir = self._install_idle_providers("linux-amd64")
        names = self.journey.idle_provider_names("linux-amd64")
        owned = {}
        for name in names:
            owned[len(owned) + 1] = {"role": "other", "command": str(bindir / name)}
        with self._mock_proc_exe():
            self.journey.require_idle_providers(owned, self.root, "linux-amd64")
        self.assertEqual(
            [owned[index]["role"] for index in range(1, len(names) + 1)],
            [name.replace("-", "_") for name in names])
        self.assertNotIn("other", [row["role"] for row in owned.values()])

    def test_idle_provider_accepts_a_spaced_home_provider_copy(self):
        data = self.root / "Library/Application Support/elastos"
        data.mkdir(parents=True)
        saved = self.root
        self.root = data
        try:
            bindir = self._install_idle_providers("linux-amd64")
        finally:
            self.root = saved
        names = self.journey.idle_provider_names("linux-amd64")
        owned = {}
        for name in names:
            owned[len(owned) + 1] = {
                "role": "other",
                "command": os.path.realpath(bindir / name),
            }
        with self._mock_proc_exe():
            self.journey.require_idle_providers(owned, data, "linux-amd64")
            self.assertEqual(owned[1]["role"], "did_provider")
            self.assertIn("Application Support", owned[1]["command"])
            copy = data / "provider-copies" / "elastos-provider-Ab12Cd" / "provider"
            copy.parent.mkdir(parents=True)
            copy.write_bytes((bindir / "did-provider").read_bytes())
            storage_root = data / "did"
            storage_root.mkdir()
            owned[1] = {"role": "other", "command": "sandbox-exec -p (allow default) " + str(copy)}
            self.journey.require_idle_providers(owned, data, "linux-amd64")
            self.assertEqual(owned[1]["role"], "did_provider")
            owned[1] = {
                "role": "other",
                "command": (
                    f"/usr/bin/sandbox-exec -p (version 1) (deny default) "
                    f"-D STORAGE_ROOT={storage_root} -D PROVIDER_EXECUTABLE={copy} {copy} --stdio"
                ),
            }
            self.journey.require_idle_providers(owned, data, "linux-amd64")
            self.assertEqual(owned[1]["role"], "did_provider")
            owned[1] = {
                "role": "other",
                "command": (
                    f"/usr/bin/sandbox-exec -p (version 1) (deny default) "
                    f"-D STORAGE_ROOT={storage_root} -D PROVIDER_EXECUTABLE={copy} "
                    f"/usr/bin/helper --input {copy}"
                ),
            }
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(owned, data, "linux-amd64")
            self.assertIn("did not start", str(caught.exception))
            linked = self.root / "link-elastos"
            linked.symlink_to(data)
            owned[1] = {"role": "other", "command": "sandbox-exec " + os.path.realpath(copy)}
            self.journey.require_idle_providers(owned, linked, "linux-amd64")
            self.assertEqual(owned[1]["role"], "did_provider")
            copy.write_bytes(b"different-bytes")
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(owned, data, "linux-amd64")
            self.assertIn("did not start", str(caught.exception))

    def test_perf_idle_ram_one_argument_is_bound_under_nounset(self):
        text = (REPO / "scripts/ci-installed-journeys.sh").read_text(encoding="utf-8")
        marker = "    perf-idle-ram)\n"
        arm = text.split(marker, 1)[1].split("\n        ;;", 1)[0]
        self.assertNotIn("${@:", arm)
        self.assertTrue(arm.lstrip().startswith("shift\n"))
        self.assertIn('"$@"', arm)

        def run_arm(arguments):
            body = "\n".join((
                "set -euo pipefail",
                "python3() { printf '%s\\n' \"$@\"; }",
                "CI_HOME=/home",
                "DATA='/home/Library/Application Support/elastos'",
                "EVIDENCE=/evidence",
                "set -- " + arguments,
                arm,
            ))
            return subprocess.run(
                ["/bin/bash", "--noprofile", "--norc", "-c", body],
                capture_output=True, text=True, check=False)

        one = run_arm("perf-idle-ram")
        self.assertEqual(one.returncode, 0, one.stderr)
        self.assertEqual(one.stdout.splitlines(), [
            "scripts/ci-installed-journeys.py",
            "/home",
            "/home/Library/Application Support/elastos",
            "/evidence/perf-idle-ram",
            "--perf-idle-ram",
        ])
        gated = run_arm("perf-idle-ram --release-gate")
        self.assertEqual(gated.returncode, 0, gated.stderr)
        self.assertEqual(gated.stdout.splitlines()[-2:], ["--perf-idle-ram", "--release-gate"])

    def test_owned_processes_name_provider_basenames(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        runtime = bindir / "elastos"
        runtime.write_bytes(b"runtime")
        (bindir / "did-provider").write_bytes(b"did")
        (bindir / "wallet-provider").write_bytes(b"wallet")
        (bindir / "did-provider-extra").write_bytes(b"extra")
        rows = {
            4: {"ppid": 1, "start": "boot", "command": str(runtime) + " gateway"},
            5: {"ppid": 4, "start": "boot", "command": str(bindir / "did-provider")},
            6: {"ppid": 4, "start": "boot", "command": "sandbox-exec " + str(bindir / "wallet-provider")},
            7: {"ppid": 4, "start": "boot", "command": str(bindir / "did-provider-extra")},
            8: {"ppid": 4, "start": "boot", "command": "/proc/self/fd/9"},
        }
        with self._mock_proc_exe():
            owned = self.journey.owned_processes(rows, 4, self.root)
        self.assertEqual(owned[4]["role"], "runtime")
        self.assertEqual(owned[5]["role"], "did_provider")
        self.assertEqual(owned[6]["role"], "wallet_provider")
        self.assertEqual(owned[7]["role"], "other")
        self.assertEqual(owned[8]["role"], "other")
        counts = self.journey.process_counts(owned)
        self.assertEqual(counts["runtime"], 1)
        self.assertEqual(counts["other"], 4)
        self.assertEqual(set(counts), set(self.journey.CENSUS_ROLES))
        info = (bindir / "did-provider").lstat()
        self.assertTrue(stat.S_ISREG(info.st_mode))

    def test_browser_cleanup_requires_registration_harness_ownership(self):
        uid = os.geteuid()
        profile = self.root / "Application Support" / "idle-browser-profile"
        profile.mkdir(parents=True)
        marker = "--elastos-idle-passkey=" + "a1b2c3d4" * 4
        rows = {
            500: {"ppid": 1, "uid": uid, "start": "t0", "command": f"du -sh {profile}"},
            501: {"ppid": 500, "uid": uid, "start": "t0", "command": f"find {profile}"},
            502: {"ppid": 1, "uid": uid, "start": "t0", "command": f"chromium --user-data-dir={profile} {marker}"},
            503: {"ppid": 502, "uid": uid, "start": "t0", "command": "crashpad-handler"},
            504: {"ppid": 1, "uid": uid + 1, "start": "t0", "command": f"chromium {marker}"},
            505: {"ppid": 1, "uid": uid, "start": "t0", "command": f"chromium {marker}-extra"},
            506: {"ppid": 1, "uid": uid, "start": "t0", "command": f"chromium {marker.upper()}"},
            507: {"ppid": 1, "uid": uid, "start": "t0", "command": "node idle-passkey.private.mjs"},
            508: {"ppid": 507, "uid": uid, "start": "t0", "command": "detached-browser"},
            os.getpid(): {"ppid": 1, "uid": uid, "start": "t0", "command": "python3 harness"},
        }
        owner = mock.Mock(pid=507)
        owner.poll.return_value = None
        known = {}
        matched = self.journey._remember_owned_browser_processes(
            known, owner_proc=owner, marker=marker, rows=rows)
        self.assertEqual(set(matched), {502, 503, 507, 508})
        # Unrelated processes mentioning the profile path, different UIDs, or partial markers stay untouched.
        for excluded in (500, 501, 504, 505, 506):
            self.assertNotIn(excluded, matched)

    def test_passkey_timeout_kills_the_browser_process_group(self):
        bindir = self.root / "node-bin"
        bindir.mkdir()
        node_file = self.root / "node.json"
        detached_file = self.root / "detached.json"
        detached_script = self.root / "detached-browser.py"
        detached_script.write_text(
            "import json, os, signal, subprocess, sys, time\n"
            "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
            "grandchild = subprocess.Popen([\n"
            "    sys.executable, '-c',\n"
            "    'import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(120)',\n"
            "    os.environ['PASSKEY_TEST_MARKER'],\n"
            "])\n"
            "payload = json.dumps({'pid': os.getpid(), 'pgid': os.getpgid(0), 'grandchild': grandchild.pid})\n"
            "target = os.environ['PASSKEY_DETACHED_FILE']\n"
            "tmp = target + '.tmp'\n"
            "with open(tmp, 'w', encoding='utf-8') as out:\n"
            "    out.write(payload)\n"
            "os.replace(tmp, target)\n"
            "time.sleep(120)\n",
            encoding="utf-8")
        node = bindir / "node"
        node.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, signal, subprocess, sys, time\n"
            "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
            "profile = sys.argv[3]\n"
            "in_group = subprocess.Popen([\n"
            "    sys.executable, '-c',\n"
            "    'import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(120)',\n"
            "    os.environ['PASSKEY_TEST_MARKER'],\n"
            "])\n"
            "subprocess.Popen(\n"
            "    [sys.executable, os.environ['PASSKEY_DETACHED_SCRIPT'], f'--user-data-dir={profile}'],\n"
            "    start_new_session=True)\n"
            "payload = json.dumps({'node_pgid': os.getpgid(0), 'in_group': in_group.pid})\n"
            "target = os.environ['PASSKEY_NODE_FILE']\n"
            "tmp = target + '.tmp'\n"
            "with open(tmp, 'w', encoding='utf-8') as out:\n"
            "    out.write(payload)\n"
            "os.replace(tmp, target)\n"
            "time.sleep(120)\n",
            encoding="utf-8")
        node.chmod(0o700)

        marker = "--perf-passkey-test=" + os.urandom(16).hex()
        identities = {}
        exited = set()

        def ours(pid, row):
            """Signal only a process this test started: same UID, this test's
            marker or script, and the start time first seen (never a reused pid)."""
            command = row.get("command", "")
            return (row.get("uid") == os.geteuid()
                    and (marker in command or str(detached_script) in command)
                    and identities.get(pid, row.get("start")) == row.get("start"))

        def remember_identities(pids):
            rows = self.journey._browser_process_rows()
            for pid in pids:
                row = rows.get(pid)
                if row is not None and ours(pid, row):
                    identities.setdefault(pid, row["start"])

        def cleanup_pids():
            pids = []
            for path, keys in ((node_file, ("in_group",)), (detached_file, ("pid", "grandchild"))):
                if not path.is_file():
                    continue
                try:
                    data = json.loads(path.read_text(encoding="utf-8"))
                except (OSError, json.JSONDecodeError):
                    continue
                pids.extend(data.get(key) for key in keys)
            pids = [pid for pid in pids if isinstance(pid, int) and pid > 1 and pid not in exited]
            if not pids:
                return
            try:
                rows = self.journey._browser_process_rows()
            except RuntimeError:
                return
            for pid in pids:
                row = rows.get(pid)
                if row is not None and ours(pid, row):
                    try:
                        os.kill(pid, 9)
                    except OSError:
                        pass

        self.addCleanup(cleanup_pids)
        home = self.root / "passkey home"
        home.mkdir()
        profile = home / "idle-browser-profile"
        profile.mkdir()
        # An unrelated process mentioning the profile path (like `du -sh <profile>`) must survive cleanup.
        unrelated = subprocess.Popen(
            [sys.executable, "-c", "import time; time.sleep(120)", str(profile)],
            start_new_session=True)

        def stop_unrelated():
            if unrelated.poll() is None:
                unrelated.kill()
                unrelated.wait(timeout=5)

        self.addCleanup(stop_unrelated)
        env = dict(os.environ)
        env["PATH"] = str(bindir) + os.pathsep + env.get("PATH", "")
        env["PASSKEY_NODE_FILE"] = str(node_file)
        env["PASSKEY_DETACHED_FILE"] = str(detached_file)
        env["PASSKEY_DETACHED_SCRIPT"] = str(detached_script)
        env["PASSKEY_TEST_MARKER"] = marker
        started = time.monotonic()
        with mock.patch.object(self.journey, "PASSKEY_REGISTRATION_S", 2):
            with mock.patch.object(self.journey, "PASSKEY_GROUP_STOP_S", 1):
                with self.assertRaises(RuntimeError) as caught:
                    self.journey.register_configured_home(home, "localhost:1", env, profile)
        self.assertEqual(str(caught.exception), "passkey registration failed")
        self.assertLess(time.monotonic() - started, 20)
        self.assertIsNone(unrelated.poll(), "browser cleanup terminated an unrelated process naming the profile path")
        self.assertTrue(node_file.is_file(), "fake node did not record its group child")
        self.assertTrue(detached_file.is_file(), "detached browser did not start before timeout")
        node_info = json.loads(node_file.read_text(encoding="utf-8"))
        detached_info = json.loads(detached_file.read_text(encoding="utf-8"))
        remember_identities((node_info["in_group"], detached_info["pid"], detached_info["grandchild"]))
        self.assertNotEqual(
            node_info["node_pgid"], detached_info["pgid"],
            "detached browser must run in its own process group like Playwright Chromium")
        for label, pid in (
            ("in-group child", node_info["in_group"]),
            ("detached browser", detached_info["pid"]),
            ("detached browser grandchild", detached_info["grandchild"]),
        ):
            deadline = time.monotonic() + 5
            alive = True
            while time.monotonic() < deadline:
                try:
                    os.kill(pid, 0)
                except OSError:
                    alive = False
                    break
                time.sleep(0.05)
            self.assertFalse(alive, f"passkey timeout left {label} running")
            exited.add(pid)

    def test_idle_ram_invalidates_stale_receipt_and_publishes_after_cleanup(self):
        measure = self.journey.perf_module()
        evidence = self.root / "evidence"
        evidence.mkdir()
        receipt_path = evidence / "perf-idle-ram.json"
        # An existing passing receipt must be invalidated when a later run fails early.
        receipt_path.write_text(json.dumps({"pass": True}) + "\n", encoding="utf-8")
        source_home = self.root / "source-home"
        source_home.mkdir()
        leftover = self.root / "idle-ram-home"
        leftover.mkdir()
        with mock.patch.object(
                self.journey, "fresh_fixture",
                side_effect=RuntimeError("installation receipt is unreadable")):
            with self.assertRaises(RuntimeError) as caught:
                self.journey.run_perf_idle_ram(source_home, source_home / "data", evidence, False, measure)
        self.assertIn("unreadable", str(caught.exception))
        self.assertTrue(receipt_path.exists(), "early failure left no idle memory receipt")
        early = json.loads(receipt_path.read_text(encoding="utf-8"))
        self.assertFalse(early["pass"])
        self.assertIn("unreadable", early["cause"])
        self.assertNotIn("peak_bytes", early)
        self.assertTrue(leftover.is_dir())

        # Under-budget sampling followed by a cleanup failure must publish pass=False after cleanup.
        commit, tree = "a" * 40, "b" * 40
        for cleanup_mode in ("failed_status", "raised"):
            with self.subTest(cleanup_mode=cleanup_mode):
                run_root = self.root / f"case-{cleanup_mode}"
                run_home = run_root / "home"
                run_ev = run_root / "evidence"
                run_home.mkdir(parents=True)
                run_ev.mkdir()
                run_receipt = run_ev / "perf-idle-ram.json"
                run_receipt.write_text(json.dumps({"pass": True, "stale": True}) + "\n", encoding="utf-8")

                def fake_fresh(_home, _data, dest, include_engine=False):
                    return self._idle_home_fixture(dest, commit, tree)

                saw_no_receipt_during_cleanup = []

                def failing_cleanup(*_args, **_kwargs):
                    saw_no_receipt_during_cleanup.append(not run_receipt.exists())
                    if cleanup_mode == "raised":
                        raise OSError("cleanup crashed")
                    return {"status": "failed"}

                fake_measure = dict(measure)
                fake_measure["sample_process"] = lambda _pid: {"checked_bytes": 1024, "rss_bytes": 1024}
                fake_measure["read_cgroup_memory"] = lambda _group: {"current_bytes": 1024, "peak_bytes": 1024}

                fake_pid = os.getpid() + 100000

                class FakeFinite:
                    def __init__(self, *_args, **_kwargs):
                        self.pid = fake_pid
                        self.error = None
                        self.group = run_root / "cgroup"
                        self.home_group = self.group / "home"
                        self.binding = {"MainPID": str(fake_pid + 1)}

                    def start(self):
                        home = self.home_group
                        home.mkdir(parents=True, exist_ok=True)
                        (home / "cgroup.procs").write_text(f"{fake_pid}\n", encoding="utf-8")
                        return self

                    def finish(self):
                        return failing_cleanup()

                fake_child = mock.Mock(pid=fake_pid)
                patches = (
                    mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
                    mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
                    mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
                    mock.patch.object(self.journey, "sign_fixture_install"),
                    mock.patch.object(self.journey, "free_port", return_value=12345),
                    mock.patch.object(self.journey, "wait_healthy"),
                    mock.patch.object(self.journey, "register_configured_home", return_value=({}, "--elastos-idle-passkey=" + "0" * 32)),
                    mock.patch.object(self.journey, "_remember_owned_browser_processes", return_value={}),
                    mock.patch.object(self.journey, "process_rows", return_value={}),
                    mock.patch.object(self.journey, "owned_processes", return_value={fake_pid: {"role": "runtime", "command": "elastos"}}),
                    mock.patch.object(self.journey, "require_idle_providers"),
                    mock.patch.object(self.journey.time, "sleep"),
                    mock.patch.object(self.journey, "FiniteRuntime", FakeFinite),
                    mock.patch.object(self.journey, "cleanup_runtime", side_effect=failing_cleanup),
                    mock.patch.object(self.journey.subprocess, "Popen", return_value=fake_child),
                    mock.patch.object(self.journey.sys, "platform", "linux"),
                )
                with ExitStack() as stack:
                    for patch in patches:
                        stack.enter_context(patch)
                    with self.assertRaises(RuntimeError) as caught:
                        self.journey.run_perf_idle_ram(run_home, run_home / "data", run_ev, False, fake_measure)
                self.assertEqual(str(caught.exception), "idle memory journey did not stop cleanly")
                self.assertEqual(saw_no_receipt_during_cleanup, [True])
                published = json.loads(run_receipt.read_text(encoding="utf-8"))
                self.assertFalse(published["pass"])
                self.assertFalse(published["cleanup_passed"])
                self.assertIn("stop cleanly", published["cause"])

    def test_idle_budget_is_bound_to_the_candidate_tree(self):
        measure = self.journey.perf_module()
        canonical = (REPO / "elastos/perf-budgets.json").read_bytes()
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=REPO, text=True).strip()
        self.assertEqual(self.journey.git_show(head, "elastos/perf-budgets.json"), canonical)
        live_bound, live_text = self.journey.require_candidate_idle_budget(head)
        self.assertEqual(live_bound, 250 * 1024 * 1024)
        self.assertEqual(live_text.encode("utf-8"), canonical)
        edited = self.root / "edited-budgets.json"
        edited.write_text(json.dumps({
            "capsule_cold_start_ms": 500,
            "confined_worker_rss_overhead_mib": 24,
            "standard_app_bundle_mib": 2,
            "home_idle_ram_mib": 300,
        }) + "\n", encoding="utf-8")
        with mock.patch.object(self.journey, "git_show", return_value=canonical):
            bound, text = self.journey.require_candidate_idle_budget(
                "a" * 40, working_path=REPO / "elastos/perf-budgets.json")
        self.assertEqual(bound, 250 * 1024 * 1024)
        self.assertEqual(text.encode("utf-8"), canonical)
        with mock.patch.object(self.journey, "git_show", return_value=canonical):
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_candidate_idle_budget("a" * 40, working_path=edited)
        self.assertEqual(str(caught.exception), "performance budget does not match this candidate")
        over = 251 * 1024 * 1024
        refused = measure["judge_samples"](
            [{
                "checked_bytes": over,
                "process_bytes": over,
                "cgroup_bytes": None,
                "processes": [{"role": "runtime", "bytes": over, "rss_bytes": over}],
                "rss_bytes": over,
            }] * 3,
            candidate="a" * 40, platform=self.journey.host_install_platform(),
            binary_sha256="sha256:" + "c" * 64, require_cgroup=False,
            budgets_text=canonical.decode("utf-8"))
        self.assertFalse(refused["pass"])
        self.assertEqual(refused["budget_mib"], 250)
        source = inspect.getsource(self.journey.run_perf_idle_ram)
        for word in ("require_candidate_idle_budget", "judge_samples"):
            self.assertIn(word, source)
            missing = source.replace(word, "")
            self.assertNotIn(word, missing)
            with self.assertRaises(AssertionError):
                self.assertIn(word, missing)
        self.assertLess(source.index("require_candidate_idle_budget"), source.index("judge_samples"))
        oversized = b"x" * (self.journey.MAX_BUDGET_BYTES + 1)
        with mock.patch.object(self.journey.subprocess, "check_output", return_value=oversized):
            with self.assertRaises(RuntimeError) as caught:
                self.journey.git_show("a" * 40, "elastos/perf-budgets.json")
        self.assertEqual(str(caught.exception), "performance budget is unreadable")
        with mock.patch.object(self.journey.subprocess, "check_output", return_value=b""):
            with self.assertRaises(RuntimeError) as caught:
                self.journey.git_show("a" * 40, "elastos/perf-budgets.json")
        self.assertEqual(str(caught.exception), "performance budget is unreadable")
        with mock.patch.object(self.journey.subprocess, "check_output", side_effect=subprocess.CalledProcessError(1, "git")):
            with self.assertRaises(RuntimeError) as caught:
                self.journey.git_show("a" * 40, "elastos/perf-budgets.json")
        self.assertEqual(str(caught.exception), "performance budget is unreadable")
        for bad_rev, bad_path in (
            ("", "elastos/perf-budgets.json"),
            ("HEAD", "elastos/perf-budgets.json"),
            ("A" * 40, "elastos/perf-budgets.json"),
            ("a" * 39, "elastos/perf-budgets.json"),
            ("a" * 40 + "?", "elastos/perf-budgets.json"),
            ("a" * 40 + "#", "elastos/perf-budgets.json"),
            ("../" + "a" * 37, "elastos/perf-budgets.json"),
            ("a" * 40, ""),
            ("a" * 40, "."),
            ("a" * 40, ".."),
            ("a" * 40, "elastos/perf-budgets.json.bak"),
            ("a" * 40, "Elastos/perf-budgets.json"),
        ):
            with self.subTest(revision=bad_rev, path=bad_path):
                with self.assertRaises(RuntimeError) as caught:
                    self.journey.git_show(bad_rev, bad_path)
                self.assertEqual(str(caught.exception), "performance budget is unreadable")
        missing = self.root / "missing-budgets.json"
        with mock.patch.object(self.journey, "git_show", return_value=canonical):
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_candidate_idle_budget("a" * 40, working_path=missing)
        self.assertEqual(str(caught.exception), "performance budget file is unreadable")

    def test_idle_ram_writes_a_failure_receipt_when_a_sample_is_unreadable(self):
        measure = self.journey.perf_module()
        commit, tree = "a" * 40, "b" * 40
        run_home = self.root / "home"
        run_ev = self.root / "evidence"
        run_home.mkdir()
        run_ev.mkdir()
        run_receipt = run_ev / "perf-idle-ram.json"

        def fake_fresh(_home, _data, dest, include_engine=False):
            return self._idle_home_fixture(dest, commit, tree)

        fake_pid = os.getpid() + 100000

        class FakeFinite:
            def __init__(self, *_args, **_kwargs):
                self.pid = fake_pid
                self.error = None
                self.group = self.root / "cgroup"
                self.home_group = self.group / "home"
                self.binding = {"MainPID": str(fake_pid + 1)}

            def start(self):
                home = self.home_group
                home.mkdir(parents=True, exist_ok=True)
                (home / "cgroup.procs").write_text(f"{fake_pid}\n", encoding="utf-8")
                return self

            def finish(self):
                return {"status": "passed"}

        FakeFinite.root = self.root
        fake_measure = dict(measure)
        fake_measure["sample_process"] = lambda _pid: (_ for _ in ()).throw(
            measure["MeasurementError"]("owned process memory sample is missing"))
        fake_measure["read_cgroup_memory"] = lambda _group: {"current_bytes": 1024, "peak_bytes": 1024}
        fake_child = mock.Mock(pid=fake_pid)
        patches = (
            mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
            mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
            mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
            mock.patch.object(self.journey, "sign_fixture_install"),
            mock.patch.object(self.journey, "free_port", return_value=12345),
            mock.patch.object(self.journey, "wait_healthy"),
            mock.patch.object(self.journey, "register_configured_home", return_value=({}, "--elastos-idle-passkey=" + "0" * 32)),
            mock.patch.object(self.journey, "_remember_owned_browser_processes", return_value={}),
            mock.patch.object(self.journey, "process_rows", return_value={}),
            mock.patch.object(self.journey, "owned_processes", return_value={fake_pid: {"role": "runtime", "command": "elastos"}}),
            mock.patch.object(self.journey, "require_idle_providers"),
            mock.patch.object(self.journey.time, "sleep"),
            mock.patch.object(self.journey, "FiniteRuntime", FakeFinite),
            mock.patch.object(self.journey, "cleanup_runtime", return_value={"status": "passed"}),
            mock.patch.object(self.journey.subprocess, "Popen", return_value=fake_child),
            mock.patch.object(self.journey.sys, "platform", "linux"),
        )
        with ExitStack() as stack:
            for patch in patches:
                stack.enter_context(patch)
            with self.assertRaises(measure["MeasurementError"]) as caught:
                self.journey.run_perf_idle_ram(run_home, run_home / "data", run_ev, False, fake_measure)
        self.assertEqual(str(caught.exception), "owned process memory sample is missing")
        self.assertTrue(run_receipt.is_file(), "unreadable sample left no idle memory receipt")
        published = json.loads(run_receipt.read_text(encoding="utf-8"))
        self.assertFalse(published["pass"])
        self.assertTrue(published["cleanup_passed"])
        self.assertEqual(published["cause"], "owned process memory sample is missing")
        self.assertEqual(published["candidate"], commit)
        self.assertNotIn("peak_bytes", published)
        self.assertNotIn("processes", published)

    def test_process_rows_keeps_untruncated_arguments(self):
        captured = {}

        def fake_check_output(cmd, **_kwargs):
            captured["cmd"] = list(cmd)
            return "11 1 Mon Jan  1 00:00:00 2026 /usr/bin/elastos gateway\n"

        with mock.patch.object(self.journey.subprocess, "check_output", side_effect=fake_check_output):
            rows = self.journey.process_rows()
        self.assertEqual(rows[11]["command"], "/usr/bin/elastos gateway")
        command = captured.get("cmd") or []
        self.assertTrue(
            any(token in ("-axww", "-ww") or token.endswith("ww") for token in command),
            "process_rows must ask ps for untruncated arguments")
        long_arg = "W" * 180
        child = subprocess.Popen(
            [sys.executable, "-c", "import time; time.sleep(30)", long_arg],
            start_new_session=True)
        self.addCleanup(lambda: child.poll() is None and child.kill())
        deadline = time.monotonic() + 5
        seen = ""
        while time.monotonic() < deadline:
            live = self.journey.process_rows().get(child.pid, {})
            seen = live.get("command", "")
            if long_arg in seen:
                break
            time.sleep(0.05)
        self.assertIn(long_arg, seen)
        child.kill()
        child.wait(timeout=5)

    def test_stop_process_group_skips_a_reaped_owner(self):
        owner = mock.Mock(pid=424242)
        owner.poll.return_value = 0
        owner.wait.return_value = 0
        with mock.patch.object(self.journey.os, "killpg") as killpg:
            self.journey.stop_process_group(owner, wait_s=0)
        killpg.assert_not_called()
        live = mock.Mock(pid=424243)
        alive = {"value": True}
        live.poll.side_effect = lambda: None if alive["value"] else 0
        live.wait.return_value = 0

        def stop_live(pid, _sig):
            self.assertEqual(pid, 424243)
            alive["value"] = False

        with mock.patch.object(self.journey.os, "killpg", side_effect=stop_live) as killpg:
            with mock.patch.object(self.journey.time, "sleep"):
                self.journey.stop_process_group(live, wait_s=0)
        self.assertTrue(killpg.called)
        self.assertEqual(killpg.call_args_list[0][0][0], 424243)

    def test_idle_ram_starts_home_inside_the_measured_cgroup(self):
        helper = inspect.getsource(self.journey.runtime_unit_helper)
        start = inspect.getsource(self.journey.FiniteRuntime.start)
        prepare = inspect.getsource(self.journey.FiniteRuntime._prepare_home_cgroup)
        for source, word in (
            (helper, "helper-ready.json"),
            (helper, "isolate.json"),
            (helper, "HOME_CGROUP_WRAPPER"),
            (start, "_prepare_home_cgroup"),
            (start, "helper-ready.json"),
            (start, "runtime.json"),
            (prepare, "cgroup.subtree_control"),
        ):
            self.assertIn(word, source)
            missing = source.replace(word, "")
            self.assertNotIn(word, missing)
            with self.assertRaises(AssertionError):
                self.assertIn(word, missing)
        self.assertLess(helper.index("helper-ready.json"), helper.index("subprocess.Popen"))
        self.assertLess(helper.index("isolate.json"), helper.index("subprocess.Popen"))
        self.assertLess(helper.index("HOME_CGROUP_WRAPPER"), helper.index('control / "runtime.json"'))
        for word in ("subprocess.Popen",):
            self.assertIn(word, helper)
            missing = helper.replace(word, "")
            self.assertNotIn(word, missing)
            with self.assertRaises(AssertionError):
                self.assertIn(word, missing)
        self.assertLess(start.index("helper-ready.json"), start.index("_prepare_home_cgroup"))
        self.assertLess(start.index("_prepare_home_cgroup"), start.index('self.control / "runtime.json"'))
        self.assertNotIn("_isolate_home_cgroup", start)
        self.assertIn("stop.json", helper)
        procs = self.root / "home" / "cgroup.procs"
        procs.parent.mkdir()
        procs.write_text("", encoding="utf-8")
        self.journey.place_pid_in_home_cgroup(str(procs), 4242)
        self.assertEqual(procs.read_text(encoding="utf-8").strip(), "4242")
        for bad_pid in (0, -1, True, "7"):
            with self.subTest(pid=bad_pid):
                with self.assertRaises(RuntimeError) as caught:
                    self.journey.place_pid_in_home_cgroup(str(procs), bad_pid)
                self.assertEqual(str(caught.exception), "idle memory cgroup isolation failed")
        marker = self.root / "wrapper-pid"
        wrapped = subprocess.run(
            [sys.executable, "-c", self.journey.HOME_CGROUP_WRAPPER, str(procs),
             sys.executable, "-c",
             "import os,sys; open(sys.argv[1],'w',encoding='utf-8').write(str(os.getpid()))",
             str(marker)],
            check=False, timeout=5, capture_output=True, text=True)
        self.assertEqual(wrapped.returncode, 0, wrapped.stderr)
        placed = procs.read_text(encoding="utf-8").strip()
        self.assertEqual(placed, marker.read_text(encoding="utf-8").strip())
        self.assertTrue(placed.isdecimal())
        missing = subprocess.run(
            [sys.executable, "-c", self.journey.HOME_CGROUP_WRAPPER,
             str(self.root / "missing" / "home" / "cgroup.procs"),
             sys.executable, "-c", "raise SystemExit(0)"],
            check=False, timeout=5, capture_output=True, text=True)
        self.assertNotEqual(missing.returncode, 0)
        link_home = self.root / "linkparent" / "home"
        link_home.parent.mkdir()
        link_home.mkdir()
        (link_home / "cgroup.procs").symlink_to(procs)
        for bad in (
            "",
            "home/cgroup.procs",
            str(self.root / "helper" / "cgroup.procs"),
            str(self.root / "Home" / "cgroup.procs"),
            str(procs.parent / "CGROUP.PROCS"),
            str(procs.parent / "cgroupProcs"),
            str(procs.parent) + "/../home/cgroup.procs",
            str(procs.parent) + "/./cgroup.procs",
            str(procs) + "?",
            str(procs) + "#",
            str(link_home / "cgroup.procs"),
        ):
            with self.subTest(path=bad):
                with self.assertRaises(RuntimeError) as caught:
                    self.journey.place_pid_in_home_cgroup(bad, 7)
                self.assertEqual(str(caught.exception), "idle memory cgroup isolation failed")

    def test_idle_ram_cgroup_excludes_the_measurement_helper(self):
        measure = self.journey.perf_module()
        commit, tree = "a" * 40, "b" * 40
        host = self.journey.host_install_platform()
        run_home = self.root / "home"
        run_ev = self.root / "evidence"
        run_home.mkdir()
        run_ev.mkdir()
        helper_pid = os.getpid() + 100001
        runtime_pid = os.getpid() + 100000
        seen = []

        def fake_fresh(_home, _data, dest, include_engine=False):
            return self._idle_home_fixture(dest, commit, tree)

        class FakeFinite:
            def __init__(self, *_args, **_kwargs):
                self.pid = runtime_pid
                self.error = None
                self.group = run_home / "cgroup"
                self.home_group = self.group / "home"
                self.binding = {"MainPID": str(helper_pid)}

            def start(self):
                home = self.home_group
                home.mkdir(parents=True, exist_ok=True)
                (home / "cgroup.procs").write_text(f"{runtime_pid}\n", encoding="utf-8")
                return self

            def finish(self):
                return {"status": "passed"}

        def sample_process(pid):
            if pid == helper_pid:
                return {"checked_bytes": 40, "rss_bytes": 50}
            return {"checked_bytes": 10, "rss_bytes": 10}

        seen_groups = []
        fake_measure = dict(measure)
        fake_measure["sample_process"] = sample_process

        def read_cgroup(group):
            seen_groups.append(Path(group))
            if Path(group).name != "home":
                return {"current_bytes": 130, "peak_bytes": 130}
            return {"current_bytes": 80, "peak_bytes": 80}

        fake_measure["read_cgroup_memory"] = read_cgroup
        real_collect = measure["collect_sample"]

        def capture_collect(owned, read_pid, cgroup_bytes=None):
            seen.append(cgroup_bytes)
            return real_collect(owned, read_pid, cgroup_bytes)

        fake_measure["collect_sample"] = capture_collect
        fake_child = mock.Mock(pid=runtime_pid)
        patches = (
            mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
            mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
            mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
            mock.patch.object(self.journey, "sign_fixture_install"),
            mock.patch.object(self.journey, "free_port", return_value=12345),
            mock.patch.object(self.journey, "wait_healthy"),
            mock.patch.object(self.journey, "register_configured_home", return_value=({}, "--elastos-idle-passkey=" + "0" * 32)),
            mock.patch.object(self.journey, "_remember_owned_browser_processes", return_value={}),
            mock.patch.object(self.journey, "process_rows", return_value={}),
            mock.patch.object(self.journey, "owned_processes", return_value={runtime_pid: {"role": "runtime", "command": "elastos"}}),
            mock.patch.object(self.journey, "require_idle_providers"),
            mock.patch.object(self.journey.time, "sleep"),
            mock.patch.object(self.journey, "FiniteRuntime", FakeFinite),
            mock.patch.object(self.journey, "cleanup_runtime", return_value={"status": "passed"}),
            mock.patch.object(self.journey.subprocess, "Popen", return_value=fake_child),
            mock.patch.object(self.journey.sys, "platform", "linux"),
        )
        with ExitStack() as stack:
            for patch in patches:
                stack.enter_context(patch)
            self.journey.run_perf_idle_ram(run_home, run_home / "data", run_ev, False, fake_measure)
        self.assertEqual(seen, [80, 80, 80])
        self.assertEqual([path.name for path in seen_groups], ["home", "home", "home"])

    def test_idle_ram_cgroup_isolation_moves_helper_and_home_to_leaves(self):
        group = self.root / "cgroup"
        group.mkdir()
        (group / "cgroup.procs").write_text("99\n", encoding="utf-8")
        writes = []
        owner = self.journey.FiniteRuntime.__new__(self.journey.FiniteRuntime)
        owner.group = group
        owner.pid = None
        owner.binding = {"ControlGroup": "/system.slice/elastos-ci-model-fixture.service", "MainPID": "99"}
        owner.home_group = None
        owner.helper_group = None
        owner.command = mock.Mock(side_effect=AssertionError("isolation used sudo mkdir"))

        def membership(pid, *_args):
            for name in ("home", "helper"):
                procs = group / name / "cgroup.procs"
                if procs.is_file() and str(pid) in procs.read_text(encoding="utf-8").split():
                    return owner.binding["ControlGroup"] + "/" + name
            if str(pid) in (group / "cgroup.procs").read_text(encoding="utf-8").split():
                return owner.binding["ControlGroup"]
            raise RuntimeError("finite journey requires visible cgroup v2 membership")

        def write_cgroup(path, text):
            path = Path(path)
            writes.append((path.name if path.name != "cgroup.procs" else path.parent.name, str(text).strip()))
            if path.name == "cgroup.subtree_control":
                leftover = (group / "cgroup.procs").read_text(encoding="utf-8").split()
                self.assertEqual(leftover, [], "controllers enabled while the unit still held processes")
                for leaf in ("home", "helper"):
                    (group / leaf / "memory.current").write_text("0\n", encoding="utf-8")
                path.write_text(str(text).strip() + "\n", encoding="utf-8")
                return
            pid = str(text).strip()
            parent = [value for value in (group / "cgroup.procs").read_text(encoding="utf-8").split() if value != pid]
            (group / "cgroup.procs").write_text(("\n".join(parent) + ("\n" if parent else "")), encoding="utf-8")
            leaf = path.parent
            leaf.mkdir(exist_ok=True)
            current = leaf.joinpath("cgroup.procs")
            existing = current.read_text(encoding="utf-8").split() if current.exists() else []
            existing.append(pid)
            current.write_text("\n".join(existing) + "\n", encoding="utf-8")

        owner._write_cgroup = write_cgroup
        owner._chown_cgroup = mock.Mock()
        real_ensure = owner._ensure_nested_cgroup

        def ensure(nested):
            real_ensure(nested)
            procs = Path(nested) / "cgroup.procs"
            if not procs.exists():
                procs.write_text("", encoding="utf-8")
            current = Path(nested) / "memory.current"
            if not current.exists():
                current.write_text("0\n", encoding="utf-8")

        owner._ensure_nested_cgroup = ensure
        with mock.patch.object(self.journey, "cgroup_membership", side_effect=membership):
            owner._prepare_home_cgroup()
        self.assertEqual((group / "cgroup.procs").read_text(encoding="utf-8").split(), [])
        self.assertEqual((group / "helper" / "cgroup.procs").read_text(encoding="utf-8").split(), ["99"])
        self.assertEqual((group / "home" / "cgroup.procs").read_text(encoding="utf-8").split(), [])
        # A real cgroup.procs write migrates one PID; this fixture file is not a kernel node.
        (group / "home" / "cgroup.procs").write_text("100\n101\n", encoding="utf-8")
        owner.pid = 100
        self.assertEqual(owner.home_group, group / "home")
        self.assertTrue(any(name == "cgroup.subtree_control" for name, _value in writes))
        self.assertEqual(owner._census_pids(), [100, 101, 99])
        self.assertTrue(owner._owned_cgroup(owner.binding["ControlGroup"] + "/home"))
        self.assertTrue(owner._owned_cgroup(owner.binding["ControlGroup"] + "/helper"))
        self.assertFalse(owner._owned_cgroup(owner.binding["ControlGroup"]))

    def test_idle_ram_uses_a_fresh_directory_and_cleans_it_up(self):
        measure = self.journey.perf_module()
        evidence = self.root / "evidence"
        evidence.mkdir()
        source_home = self.root / "source-home"
        source_home.mkdir()
        leftover = self.root / "idle-ram-home"
        leftover.mkdir()
        (leftover / "keep").write_text("old", encoding="utf-8")
        created = []

        def fake_fresh(_home, _data, dest, include_engine=False):
            created.append(Path(dest))
            dest.mkdir(parents=True, mode=0o700)
            copied = dest / "data"
            (copied / "bin").mkdir(parents=True)
            (copied / "receipts").mkdir(parents=True)
            runtime = copied / "bin/elastos"
            runtime.write_bytes(b"runtime-bytes")
            runtime.chmod(0o700)
            components = copied / "components.json"
            components.write_text("{}\n", encoding="utf-8")
            commit, tree = "a" * 40, "b" * 40
            runtime_sha = "sha256:" + hashlib.sha256(b"runtime-bytes").hexdigest()
            comp_sha = "sha256:" + hashlib.sha256(components.read_bytes()).hexdigest()
            (copied / "receipts/source-home-installation.json").write_text(json.dumps({
                "source": {"commit": commit, "tree": tree, "clean": True},
                "runtime": {"parity": True, "built_sha256": runtime_sha, "installed_sha256": runtime_sha},
                "components_sha256": comp_sha,
                "platform": self.journey.host_install_platform(),
            }) + "\n", encoding="utf-8")
            raise RuntimeError("installation receipt is unreadable")

        with mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh):
            with self.assertRaises(RuntimeError):
                self.journey.run_perf_idle_ram(source_home, source_home / "data", evidence, False, measure)
            with self.assertRaises(RuntimeError):
                self.journey.run_perf_idle_ram(source_home, source_home / "data", evidence, False, measure)
        self.assertEqual(len(created), 2)
        self.assertNotEqual(created[0], created[1])
        self.assertNotEqual(created[0], leftover)
        self.assertTrue(leftover.is_dir())
        self.assertEqual((leftover / "keep").read_text(encoding="utf-8"), "old")
        for dest in created:
            self.assertFalse(dest.exists(), "idle memory fixture was left behind")
        receipt = json.loads((evidence / "perf-idle-ram.json").read_text(encoding="utf-8"))
        self.assertFalse(receipt["pass"])
        self.assertNotIn("fresh Home", receipt["cause"])

    def test_stop_owned_browser_processes_refuses_survivors(self):
        uid = os.geteuid()
        row = {"ppid": 1, "uid": uid, "start": "t0", "command": "chromium"}
        known = {999999: row}
        harness = {"ppid": 1, "uid": uid, "start": "t0", "command": "python3 harness"}
        census = {999999: row, os.getpid(): harness}
        with mock.patch.object(self.journey, "_browser_process_rows", return_value=census):
            with mock.patch.object(self.journey.os, "kill", side_effect=PermissionError()):
                with mock.patch.object(self.journey.time, "sleep"):
                    with self.assertRaises(RuntimeError) as caught:
                        self.journey.stop_owned_browser_processes(known, wait_s=0)
        self.assertEqual(str(caught.exception), "the browser process is still running")

    def test_passkey_registration_failure_still_refuses_a_live_browser(self):
        home = self.root / "passkey-fail-home"
        home.mkdir()
        profile = home / "idle-browser-profile"
        profile.mkdir()
        remaining = {"pid": True}

        def fake_popen(*_args, **_kwargs):
            proc = mock.Mock()
            proc.pid = 424242
            proc.poll.return_value = 1
            proc.wait.return_value = 1
            return proc

        def remember(known, **_kwargs):
            return {7: {"command": "chromium"}} if remaining["pid"] else {}

        with mock.patch.object(self.journey.subprocess, "Popen", side_effect=fake_popen):
            with mock.patch.object(self.journey, "stop_process_group"):
                with mock.patch.object(self.journey, "stop_owned_browser_processes"):
                    with mock.patch.object(self.journey, "_remember_owned_browser_processes", side_effect=remember):
                        with mock.patch.object(self.journey.time, "sleep"):
                            with self.assertRaises(RuntimeError) as caught:
                                self.journey.register_configured_home(
                                    home, "localhost:1", dict(os.environ), profile)
        self.assertEqual(str(caught.exception), "the browser process is still running")

    def test_idle_failure_receipt_drops_private_exception_text(self):
        leaked = self.journey._idle_failure_cause(
            RuntimeError("installed binary SuperSecretToken is a debug build"))
        self.assertEqual(leaked, "idle memory journey failed")
        self.assertNotIn("SuperSecretToken", leaked)
        kept = self.journey._idle_failure_cause(
            RuntimeError("owned process memory sample is missing"))
        self.assertEqual(kept, "owned process memory sample is missing")
        named = self.journey._idle_failure_cause(
            RuntimeError("installed provider did not start: model-provider"))
        self.assertEqual(named, "installed provider did not start: model-provider")
        debug = self.journey._idle_failure_cause(
            RuntimeError("installed binary model-provider is a debug build"))
        self.assertEqual(debug, "installed binary model-provider is a debug build")
        supervisor = self.journey._idle_failure_cause(
            RuntimeError("installed binary browser-vz-engine-supervisor is a debug build"))
        self.assertEqual(
            supervisor, "installed binary browser-vz-engine-supervisor is a debug build")
        unnamed = self.journey._idle_failure_cause(
            RuntimeError("installed binary is a debug build"))
        self.assertEqual(unnamed, "installed binary is a debug build")
        private_name = self.journey._idle_failure_cause(
            RuntimeError("installed provider did not start: SuperSecretToken-provider"))
        self.assertEqual(private_name, "idle memory journey failed")

    def test_perf_idle_ram_cli_dispatches_the_journey(self):
        home = self.root / "cli-home"
        data = self.root / "cli-data"
        evidence = self.root / "cli-evidence"
        home.mkdir()
        data.mkdir()
        evidence.mkdir()
        script = REPO / "scripts/ci-installed-journeys.py"
        result = subprocess.run(
            [sys.executable, str(script), str(home), str(data), str(evidence), "--perf-idle-ram"],
            capture_output=True, text=True, check=False, timeout=20)
        self.assertNotEqual(result.returncode, 0)
        receipt = evidence / "perf-idle-ram.json"
        self.assertTrue(receipt.is_file(), result.stderr)
        published = json.loads(receipt.read_text(encoding="utf-8"))
        self.assertFalse(published["pass"])
        self.assertIn("cause", published)

    def _idle_home_fixture(self, dest, commit, tree):
        return self._home_profile_fixture(
            dest, commit, tree, self.journey.host_install_platform())

    def test_idle_ram_browser_survivor_sets_cleanup_failed(self):
        measure = self.journey.perf_module()
        commit, tree = "a" * 40, "b" * 40
        run_home = self.root / "home"
        run_ev = self.root / "evidence"
        run_home.mkdir()
        run_ev.mkdir()
        fake_pid = os.getpid() + 100000

        def fake_fresh(_home, _data, dest, include_engine=False):
            return self._idle_home_fixture(dest, commit, tree)

        class FakeFinite:
            def __init__(self, *_args, **_kwargs):
                self.pid = fake_pid
                self.error = None
                self.group = run_home / "cgroup"
                self.home_group = self.group / "home"
                self.binding = {"MainPID": str(fake_pid + 1)}

            def start(self):
                return self

            def finish(self):
                return {"status": "passed"}

        fake_measure = dict(measure)
        fake_measure["sample_process"] = lambda _pid: {"checked_bytes": 10, "rss_bytes": 10}
        fake_measure["read_cgroup_memory"] = lambda _group: {"current_bytes": 80, "peak_bytes": 80}
        fake_child = mock.Mock(pid=fake_pid)
        patches = (
            mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
            mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
            mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
            mock.patch.object(self.journey, "sign_fixture_install"),
            mock.patch.object(self.journey, "free_port", return_value=12345),
            mock.patch.object(self.journey, "wait_healthy"),
            mock.patch.object(
                self.journey, "register_configured_home",
                side_effect=RuntimeError("the browser process is still running")),
            mock.patch.object(self.journey, "_remember_owned_browser_processes", return_value={}),
            mock.patch.object(self.journey, "process_rows", return_value={}),
            mock.patch.object(self.journey, "owned_processes", return_value={fake_pid: {"role": "runtime", "command": "elastos"}}),
            mock.patch.object(self.journey, "require_idle_providers"),
            mock.patch.object(self.journey.time, "sleep"),
            mock.patch.object(self.journey, "FiniteRuntime", FakeFinite),
            mock.patch.object(self.journey, "cleanup_runtime", return_value={"status": "passed"}),
            mock.patch.object(self.journey.subprocess, "Popen", return_value=fake_child),
            mock.patch.object(self.journey.sys, "platform", "linux"),
        )
        with ExitStack() as stack:
            for patch in patches:
                stack.enter_context(patch)
            with self.assertRaises(RuntimeError) as caught:
                self.journey.run_perf_idle_ram(run_home, run_home / "data", run_ev, False, fake_measure)
        self.assertEqual(str(caught.exception), "the browser process is still running")
        published = json.loads((run_ev / "perf-idle-ram.json").read_text(encoding="utf-8"))
        self.assertFalse(published["pass"])
        self.assertEqual(published["cause"], "the browser process is still running")
        self.assertFalse(published["cleanup_passed"])

    def test_idle_ram_cli_hides_private_installation_path(self):
        home = self.root / "cli-private-home"
        data = self.root / "cli-private-data"
        evidence = self.root / "cli-private-evidence"
        home.mkdir()
        data.mkdir()
        evidence.mkdir()
        script = REPO / "scripts/ci-installed-journeys.py"
        result = subprocess.run(
            [sys.executable, str(script), str(home), str(data), str(evidence), "--perf-idle-ram"],
            capture_output=True, text=True, check=False, timeout=20)
        self.assertNotEqual(result.returncode, 0)
        leaked = str(data / "receipts/source-home-installation.json")
        self.assertNotIn(leaked, result.stderr)
        self.assertNotIn(str(data), result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        self.assertNotIn("FileNotFoundError", result.stderr)
        self.assertTrue(result.stderr.strip())
        receipt = json.loads((evidence / "perf-idle-ram.json").read_text(encoding="utf-8"))
        self.assertFalse(receipt["pass"])
        self.assertNotIn(str(data), json.dumps(receipt))
        private = evidence / "perf-idle-ram.private.log"
        self.assertTrue(private.is_file(), "CLI left no private diagnostic log")
        self.assertEqual(private.stat().st_mode & 0o777, 0o600)
        self.assertIn(leaked, private.read_text(encoding="utf-8"))

    def test_idle_ram_journey_counts_provider_memory_over_budget(self):
        measure = self.journey.perf_module()
        commit, tree = "a" * 40, "b" * 40
        budget = json.loads((REPO / "elastos/perf-budgets.json").read_text())["home_idle_ram_mib"] * 1024 * 1024
        run_home = self.root / "home"
        run_ev = self.root / "evidence"
        run_home.mkdir()
        run_ev.mkdir()
        runtime_pid = os.getpid() + 100000
        provider_pid = runtime_pid + 1
        seen = []

        def fake_fresh(_home, _data, dest, include_engine=False):
            return self._idle_home_fixture(dest, commit, tree)

        class FakeFinite:
            def __init__(self, *_args, **_kwargs):
                self.pid = runtime_pid
                self.error = None
                self.group = run_home / "cgroup"
                self.home_group = self.group / "home"
                self.binding = {"MainPID": str(runtime_pid + 2)}

            def start(self):
                home = self.home_group
                home.mkdir(parents=True, exist_ok=True)
                (home / "cgroup.procs").write_text(
                    f"{runtime_pid}\n{provider_pid}\n", encoding="utf-8")
                return self

            def finish(self):
                return {"status": "passed"}

        def sample_process(pid):
            if pid == runtime_pid:
                return {"checked_bytes": budget, "rss_bytes": budget}
            if pid == provider_pid:
                return {"checked_bytes": 1, "rss_bytes": 1}
            raise AssertionError(f"unexpected pid {pid}")

        fake_measure = dict(measure)
        fake_measure["sample_process"] = sample_process
        fake_measure["read_cgroup_memory"] = lambda _group: {"current_bytes": 80, "peak_bytes": 80}
        real_collect = measure["collect_sample"]

        def capture_collect(owned, read_pid, cgroup_bytes=None):
            seen.append(sorted(owned))
            return real_collect(owned, read_pid, cgroup_bytes)

        fake_measure["collect_sample"] = capture_collect
        fake_child = mock.Mock(pid=runtime_pid)
        patches = (
            mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
            mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
            mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
            mock.patch.object(self.journey, "sign_fixture_install"),
            mock.patch.object(self.journey, "free_port", return_value=12345),
            mock.patch.object(self.journey, "wait_healthy"),
            mock.patch.object(self.journey, "register_configured_home", return_value=({}, "--elastos-idle-passkey=" + "0" * 32)),
            mock.patch.object(self.journey, "_remember_owned_browser_processes", return_value={}),
            mock.patch.object(self.journey, "process_rows", return_value={}),
            mock.patch.object(self.journey, "owned_processes", return_value={
                runtime_pid: {"role": "runtime", "command": "elastos"},
                provider_pid: {"role": "model_provider", "command": "model-provider"},
            }),
            mock.patch.object(self.journey, "require_idle_providers"),
            mock.patch.object(self.journey.time, "sleep"),
            mock.patch.object(self.journey, "FiniteRuntime", FakeFinite),
            mock.patch.object(self.journey, "cleanup_runtime", return_value={"status": "passed"}),
            mock.patch.object(self.journey.subprocess, "Popen", return_value=fake_child),
            mock.patch.object(self.journey.sys, "platform", "linux"),
        )
        with ExitStack() as stack:
            for patch in patches:
                stack.enter_context(patch)
            with self.assertRaises(RuntimeError) as caught:
                self.journey.run_perf_idle_ram(run_home, run_home / "data", run_ev, False, fake_measure)
        self.assertEqual(str(caught.exception), "idle memory is over the 250 MiB home budget")
        self.assertEqual(seen, [[runtime_pid, provider_pid]] * 3)
        published = json.loads((run_ev / "perf-idle-ram.json").read_text(encoding="utf-8"))
        self.assertFalse(published["pass"])
        self.assertEqual(published["peak_bytes"], budget + 1)
        roles = sorted(row["role"] for row in published["peak_processes"])
        self.assertEqual(roles, ["model_provider", "runtime"])


    def test_browser_identity_survives_a_command_change_and_refuses_an_empty_census(self):
        uid = os.geteuid()
        harness = {"ppid": 1, "uid": uid, "start": "t0", "command": "python3 harness"}
        known = {600: {"ppid": 599, "uid": uid, "start": "t1", "command": "chromium --type=renderer"},
                 601: {"ppid": 600, "uid": uid, "start": "t1", "command": "chromium --type=gpu-process"}}
        # The parent exited and the child rewrote its title; pid, UID and start hold.
        rows = {os.getpid(): harness,
                600: {"ppid": 1, "uid": uid, "start": "t1", "command": "Chromium Helper (Renderer)"},
                601: {"ppid": 600, "uid": uid, "start": "t1", "command": "Chromium Helper (GPU)"}}
        matched = self.journey._remember_owned_browser_processes(dict(known), rows=rows)
        self.assertEqual(set(matched), {600, 601})
        # A reused pid has another start time: it is not the tracked browser.
        reused = {os.getpid(): harness,
                  600: {"ppid": 1, "uid": uid, "start": "t9", "command": "chromium --type=renderer"}}
        self.assertEqual(self.journey._remember_owned_browser_processes(dict(known), rows=reused), {})
        # An empty or partial census proves nothing about the browser.
        for census in ({}, {600: rows[600]}):
            with self.assertRaises(RuntimeError) as caught:
                self.journey._remember_owned_browser_processes(dict(known), rows=census)
            self.assertEqual(str(caught.exception), "the browser process could not be checked")
        for output in ("", "garbage line\n"):
            with mock.patch.object(self.journey.subprocess, "check_output", return_value=output):
                with self.assertRaises(RuntimeError) as caught:
                    self.journey._remember_owned_browser_processes(dict(known))
            self.assertEqual(str(caught.exception), "the browser process could not be checked")
        # A survivor whose command changed is still stopped and still refused.
        killed = []
        with mock.patch.object(self.journey, "_browser_process_rows", return_value=rows):
            with mock.patch.object(self.journey.os, "kill", side_effect=lambda pid, sig: killed.append(pid)):
                with mock.patch.object(self.journey.time, "sleep"):
                    with self.assertRaises(RuntimeError) as caught:
                        self.journey.stop_owned_browser_processes(dict(known), wait_s=0)
        self.assertEqual(str(caught.exception), "the browser process is still running")
        self.assertEqual(sorted(set(killed)), [600, 601])

    def _home_profile_fixture(self, dest, commit, tree, platform, omit=()):
        """An installed Home holding every Home-profile component except `omit`."""
        measure = self.journey.perf_module()
        copied = dest / "data"
        (copied / "bin").mkdir(parents=True)
        (copied / "receipts").mkdir(parents=True)
        manifest = json.loads((REPO / "components.json").read_text(encoding="utf-8"))
        names = ["elastos", "browser-vz-engine-supervisor"]
        for name in manifest["profiles"]["home"]["components"]:
            component = manifest["external"][name]
            entry = component["platforms"].get(platform, component["platforms"].get("*"))
            relative = entry.get("install_path", component.get("install_path"))
            if name in omit:
                continue
            if relative == f"bin/{name}":
                names.append(name)
            else:
                (copied / relative).mkdir(parents=True, exist_ok=True)
        binaries = {}
        for name in names:
            path = copied / "bin" / name
            path.write_bytes(name.encode() + b"-release")
            path.chmod(0o700)
            if measure["_release_binary_name"](name):
                binaries[name] = {"sha256": "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest(),
                                  "cargo_profile": "release", "release_settings": "shipped",
                                  "profile_overrides": []}
        (copied / "receipts/source-home-build-provenance.json").write_text(
            json.dumps({"schema": measure["PROVENANCE_SCHEMA"], "binaries": binaries}), encoding="utf-8")
        shutil.copyfile(REPO / "components.json", copied / "components.json")
        runtime_sha = "sha256:" + hashlib.sha256((copied / "bin/elastos").read_bytes()).hexdigest()
        comp_sha = "sha256:" + hashlib.sha256((copied / "components.json").read_bytes()).hexdigest()
        (copied / "receipts/source-home-installation.json").write_text(json.dumps({
            "source": {"commit": commit, "tree": tree, "clean": True},
            "runtime": {"parity": True, "built_sha256": runtime_sha, "installed_sha256": runtime_sha},
            "components_sha256": comp_sha,
            "platform": platform,
        }) + "\n", encoding="utf-8")
        return copied

    def test_release_gate_requires_the_whole_home_profile(self):
        measure = self.journey.perf_module()
        commit, tree = "a" * 40, "b" * 40
        omitted = ("localhost-provider", "browser-local-exit")
        for platform in ("darwin-arm64", "linux-amd64", "linux-arm64"):
            with self.subTest(platform=platform):
                root = self.root / f"inventory-{platform}"
                partial = self._home_profile_fixture(root / "partial", commit, tree, platform, omit=omitted)
                with self.assertRaises(RuntimeError) as caught:
                    self.journey.home_installation_binaries(partial, platform, measure)
                self.assertEqual(str(caught.exception),
                                 "installed Home component is missing: localhost-provider, browser-local-exit")
                whole = self._home_profile_fixture(root / "whole", commit, tree, platform)
                native = self.journey.home_installation_binaries(whole, platform, measure)
                for name in (*omitted, "shell", "kubo", "did-provider"):
                    self.assertIn(name, native)
                (whole / "capsules/home-gui").rmdir()
                with self.assertRaises(RuntimeError) as caught:
                    self.journey.home_installation_binaries(whole, platform, measure)
                self.assertEqual(str(caught.exception), "installed Home component is missing: home-gui")
        # End to end: the release gate refuses the partial Home before Home starts.
        for omit, expected in ((omitted, "installed Home component is missing: localhost-provider, browser-local-exit"),
                               ((), "installed Home health deadline")):
            with self.subTest(omit=omit):
                run_root = self.root / ("gate-partial" if omit else "gate-whole")
                run_home, run_ev = run_root / "home", run_root / "evidence"
                run_home.mkdir(parents=True)
                run_ev.mkdir()
                required = []
                gate = dict(measure)

                def capture(data, required_binaries=None, executables=None):
                    required.append(tuple(required_binaries or ()))
                    return measure["assert_release_binaries"](
                        data, required_binaries=required_binaries, executables=executables)

                gate["assert_release_binaries"] = capture

                def fake_fresh(_home, _data, dest, include_engine=False, omit=omit):
                    return self._home_profile_fixture(
                        dest, commit, tree, self.journey.host_install_platform(), omit=omit)

                patches = (
                    mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
                    mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
                    mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
                    mock.patch.object(self.journey, "sign_fixture_install"),
                    mock.patch.object(self.journey, "free_port", return_value=12345),
                    mock.patch.object(self.journey, "wait_healthy",
                                      side_effect=RuntimeError("installed Home health deadline")),
                    mock.patch.object(self.journey, "cleanup_runtime", return_value={"status": "passed"}),
                    mock.patch.object(self.journey.subprocess, "Popen", return_value=mock.Mock(pid=os.getpid() + 100000)),
                    mock.patch.object(self.journey.sys, "platform", "darwin"),
                    mock.patch.object(self.journey.host_platform, "machine", return_value="arm64"),
                )
                with ExitStack() as stack:
                    for patch in patches:
                        stack.enter_context(patch)
                    with self.assertRaises(RuntimeError) as caught:
                        self.journey.run_perf_idle_ram(run_home, run_home / "data", run_ev, True, gate)
                self.assertEqual(str(caught.exception), expected)
                published = json.loads((run_ev / "perf-idle-ram.json").read_text(encoding="utf-8"))
                self.assertEqual(published["cause"], expected)
                if not omit:
                    self.assertEqual(len(required), 1)
                    for name in (*omitted, "shell", "browser-vz-engine-supervisor", "model-provider"):
                        self.assertIn(name, required[0])

    def test_idle_failure_cause_keeps_actionable_causes(self):
        measure = self.journey.perf_module()
        cause = self.journey._idle_failure_cause
        for text in (
            "process memory sample has no proportional total",
            "process memory sample has no resident total",
            "installed binary localhost-provider is a debug build",
            "installed binary browser-local-exit is not a release build",
            "installed journey requires a 2 GiB free disk reserve",
            "installed Home health deadline",
            "installed Home component is missing: localhost-provider, kubo",
            "installed release binary is missing: localhost-provider",
            "build provenance receipt is missing",
            "build provenance receipt repeats a key",
            "installation receipt repeats a key",
            "installed component manifest has no Home profile",
            "finite journey kernel limits differ",
        ):
            with self.subTest(text=text):
                self.assertEqual(cause(measure["MeasurementError"](text)), text)
                self.assertEqual(cause(RuntimeError(text)), text)
        private = "/Users/someone/Library/private-home"
        unhealthy = AssertionError(
            f"installed Home did not become healthy (exit 3) (start: OSError: {private}); evidence: {private}/x.json")
        self.assertEqual(cause(unhealthy), "installed Home did not become healthy (exit 3)")
        self.assertEqual(cause(AssertionError("installed Home did not become healthy; evidence: " + private)),
                         "installed Home did not become healthy")
        self.assertEqual(cause(RuntimeError("installed Home component is missing: Private Name")),
                         "idle memory journey failed")
        self.assertEqual(cause(RuntimeError(f"open {private}")), "idle memory journey failed")
        # Every fixed sentence the journey or the sampler raises stays readable.
        import ast
        for source, names in ((REPO / "scripts/ci-installed-journeys.py", ("RuntimeError", "AssertionError")),
                              (REPO / "scripts/perf_measure.py", ("MeasurementError",))):
            literals = set()
            for node in ast.walk(ast.parse(source.read_text(encoding="utf-8"))):
                call = node.exc if isinstance(node, ast.Raise) else None
                if (isinstance(call, ast.Call) and call.args
                        and (getattr(call.func, "id", None) or getattr(call.func, "attr", None)) in names
                        and isinstance(call.args[0], ast.Constant)):
                    literals.add(call.args[0].value)
            self.assertGreater(len(literals), 20)
            for text in sorted(literals):
                self.assertEqual(cause(RuntimeError(text)), text)


    def test_every_home_component_executable_has_a_release_check(self):
        """Each Home-profile component is a release-checked bin/ binary, a listed
        non-Cargo binary, or a tree searched for native executables."""
        manifest = json.loads((REPO / "components.json").read_text(encoding="utf-8"))
        measure = self.journey.perf_module()
        for platform in ("darwin-arm64", "linux-amd64", "linux-arm64"):
            for name in manifest["profiles"]["home"]["components"]:
                component = manifest["external"][name]
                entry = component["platforms"].get(platform, component["platforms"].get("*"))
                relative = entry.get("install_path", component.get("install_path"))
                with self.subTest(platform=platform, name=name):
                    if relative == f"bin/{name}":
                        self.assertTrue(measure["_release_binary_name"](name)
                                        or name in self.journey.PRESENCE_ONLY_NATIVE)
                    else:
                        self.assertTrue(relative.startswith("capsules/"), relative)
        self.assertEqual(set(self.journey.PRESENCE_ONLY_NATIVE), {"kubo"})

    def test_release_gate_checks_executables_inside_capsules(self):
        measure = self.journey.perf_module()
        commit, tree = "a" * 40, "b" * 40
        platform = "linux-amd64"
        # End to end: a debug-built Home CLI is refused before Home starts.
        for profile, expected in (("dev", "installed binary home-cli is a debug build"),
                                  ("release", "installed Home health deadline"),
                                  (None, "installed binary home-cli has no build provenance")):
            with self.subTest(profile=profile):
                run_root = self.root / f"cli-{profile}"
                run_home, run_ev = run_root / "home", run_root / "evidence"
                run_home.mkdir(parents=True)
                run_ev.mkdir()

                def fake_fresh(_home, _data, dest, include_engine=False, profile=profile):
                    copied = self._home_profile_fixture(
                        dest, commit, tree, self.journey.host_install_platform())
                    binary = copied / "capsules/home-cli/bin/home-cli"
                    binary.parent.mkdir(parents=True)
                    binary.write_bytes(b"\x7fELF-home-cli-" + str(profile).encode())
                    binary.chmod(0o755)
                    if profile is not None:
                        record = copied / "receipts/source-home-build-provenance.json"
                        receipt = json.loads(record.read_text(encoding="utf-8"))
                        receipt["binaries"]["capsules/home-cli/bin/home-cli"] = {
                            "sha256": "sha256:" + hashlib.sha256(binary.read_bytes()).hexdigest(),
                            "cargo_profile": profile, "release_settings": "shipped", "profile_overrides": []}
                        record.write_text(json.dumps(receipt), encoding="utf-8")
                    return copied

                signed = []
                patches = (
                    mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
                    mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
                    mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
                    mock.patch.object(self.journey, "sign_fixture_install", side_effect=lambda *a: signed.append(a)),
                    mock.patch.object(self.journey, "free_port", return_value=12345),
                    mock.patch.object(self.journey, "wait_healthy",
                                      side_effect=RuntimeError("installed Home health deadline")),
                    mock.patch.object(self.journey, "cleanup_runtime", return_value={"status": "passed"}),
                    mock.patch.object(self.journey.subprocess, "Popen", return_value=mock.Mock(pid=os.getpid() + 100000)),
                    mock.patch.object(self.journey.sys, "platform", "darwin"),
                    mock.patch.object(self.journey.host_platform, "machine", return_value="arm64"),
                )
                with ExitStack() as stack:
                    for patch in patches:
                        stack.enter_context(patch)
                    with self.assertRaises(RuntimeError) as caught:
                        self.journey.run_perf_idle_ram(run_home, run_home / "data", run_ev, True, measure)
                self.assertEqual(str(caught.exception), expected)
                self.assertEqual(json.loads((run_ev / "perf-idle-ram.json").read_text(encoding="utf-8"))["cause"],
                                 expected)
                self.assertEqual(bool(signed), profile == "release")
        whole = self._home_profile_fixture(self.root / "inventory", commit, tree, platform)
        cli = whole / "capsules/home-cli/bin/home-cli"
        cli.parent.mkdir(parents=True)
        cli.write_bytes(b"\x7fELF-home-cli")
        cli.chmod(0o755)
        for magic in (b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe"):
            other = whole / "capsules/browser/helper"
            other.write_bytes(magic + b"-helper")
            native, found = self.journey.home_installation_inventory(whole, platform, measure)
            self.assertEqual(found, {"capsules/browser/helper": "browser",
                                     "capsules/home-cli/bin/home-cli": "home-cli"})
            other.unlink()
        (whole / "capsules/home/script.js").write_text("// not native\n", encoding="utf-8")
        native, found = self.journey.home_installation_inventory(whole, platform, measure)
        self.assertEqual(found, {"capsules/home-cli/bin/home-cli": "home-cli"})
        self.assertIn("kubo", native)
        link = whole / "capsules/home/linked"
        link.symlink_to(whole / "bin/elastos")
        with self.assertRaises(RuntimeError) as caught:
            self.journey.home_installation_inventory(whole, platform, measure)
        self.assertEqual(str(caught.exception), "installed Home component holds a link: home")
        link.unlink()

    def test_public_receipts_never_name_a_private_lowercase_binary(self):
        cause = self.journey._idle_failure_cause
        private = "sample-private-label-provider"
        for text in (
            f"installed binary {private} is a debug build",
            f"installed release binary is missing: {private}",
            f"installed release binary is missing: localhost-provider, {private}",
            f"installed Home component is missing: {private}",
            f"installed Home component holds a link: {private}",
            f"installed Home component has no release check: {private}",
            f"installed provider did not start: {private}",
            "installation receipt platform linux-private does not match host darwin-arm64",
        ):
            with self.subTest(text=text):
                self.assertEqual(cause(RuntimeError(text)), "idle memory journey failed")
        for text in ("installed binary localhost-provider is a debug build",
                     "installed binary home-cli has no build provenance",
                     "installed Home component holds a link: home",
                     "installation receipt platform linux-amd64 does not match host darwin-arm64"):
            self.assertEqual(cause(RuntimeError(text)), text)
        # End to end: a private provider in bin/ with a debug record.
        commit, tree = "a" * 40, "b" * 40
        run_home, run_ev = self.root / "private-home", self.root / "private-evidence"
        run_home.mkdir()
        run_ev.mkdir()
        measure = self.journey.perf_module()

        def fake_fresh(_home, _data, dest, include_engine=False):
            copied = self._home_profile_fixture(dest, commit, tree, self.journey.host_install_platform())
            binary = copied / "bin" / private
            binary.write_bytes(b"private-bytes")
            record = copied / "receipts/source-home-build-provenance.json"
            receipt = json.loads(record.read_text(encoding="utf-8"))
            receipt["binaries"][private] = {
                "sha256": "sha256:" + hashlib.sha256(b"private-bytes").hexdigest(),
                "cargo_profile": "dev", "release_settings": "shipped", "profile_overrides": []}
            record.write_text(json.dumps(receipt), encoding="utf-8")
            return copied

        patches = (
            mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
            mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
            mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
            mock.patch.object(self.journey, "sign_fixture_install"),
            mock.patch.object(self.journey, "cleanup_runtime", return_value={"status": "passed"}),
            mock.patch.object(self.journey.sys, "platform", "darwin"),
            mock.patch.object(self.journey.host_platform, "machine", return_value="arm64"),
        )
        with ExitStack() as stack:
            for patch in patches:
                stack.enter_context(patch)
            with self.assertRaises(RuntimeError):
                self.journey.run_perf_idle_ram(run_home, run_home / "data", run_ev, True, measure)
        published = (run_ev / "perf-idle-ram.json").read_text(encoding="utf-8")
        self.assertNotIn(private, published)
        self.assertNotIn("private-label", published)
        self.assertEqual(json.loads(published)["cause"], "installed binary is a debug build")

    def _linux_idle_patches(self, fake_fresh, fake_measure, fake_finite, owned, commit, tree):
        return (
            mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
            mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
            mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
            mock.patch.object(self.journey, "sign_fixture_install"),
            mock.patch.object(self.journey, "free_port", return_value=12345),
            mock.patch.object(self.journey, "wait_healthy"),
            mock.patch.object(self.journey, "register_configured_home", return_value=({}, "--elastos-idle-passkey=" + "0" * 32)),
            mock.patch.object(self.journey, "_remember_owned_browser_processes", return_value={}),
            mock.patch.object(self.journey, "process_rows", return_value={}),
            mock.patch.object(self.journey, "owned_processes", return_value=owned),
            mock.patch.object(self.journey, "require_idle_providers"),
            mock.patch.object(self.journey.time, "sleep"),
            mock.patch.object(self.journey, "FiniteRuntime", fake_finite),
            mock.patch.object(self.journey, "cleanup_runtime", return_value={"status": "passed"}),
            mock.patch.object(self.journey.subprocess, "Popen", return_value=mock.Mock(pid=next(iter(owned)))),
            mock.patch.object(self.journey.sys, "platform", "linux"),
        )

    def test_idle_sample_requires_home_cgroup_census(self):
        """A Home cgroup PID missing from the ps ownership list cannot pass."""
        measure = self.journey.perf_module()
        commit, tree = "a" * 40, "b" * 40
        run_home = self.root / "census-home"
        run_ev = self.root / "census-evidence"
        run_home.mkdir()
        run_ev.mkdir()
        runtime_pid = os.getpid() + 100000
        hidden_pid = runtime_pid + 7
        listed = 200 * 1024 * 1024
        hidden = 60 * 1024 * 1024
        cgroup = 220 * 1024 * 1024

        def fake_fresh(_home, _data, dest, include_engine=False):
            return self._idle_home_fixture(dest, commit, tree)

        class FakeFinite:
            def __init__(self, *_args, **_kwargs):
                self.pid = runtime_pid
                self.error = None
                self.group = run_home / "cgroup"
                self.home_group = self.group / "home"
                self.binding = {"MainPID": str(runtime_pid + 1)}

            def start(self):
                self.home_group.mkdir(parents=True, exist_ok=True)
                (self.home_group / "cgroup.procs").write_text(
                    f"{runtime_pid}\n{hidden_pid}\n", encoding="utf-8")
                return self

            def finish(self):
                return {"status": "passed"}

        def sample_process(pid):
            if pid == runtime_pid:
                return {"checked_bytes": listed, "rss_bytes": listed}
            if pid == hidden_pid:
                return {"checked_bytes": hidden, "rss_bytes": hidden}
            raise AssertionError(f"unexpected pid {pid}")

        fake_measure = dict(measure)
        fake_measure["sample_process"] = sample_process
        fake_measure["read_cgroup_memory"] = lambda _group: {
            "current_bytes": cgroup, "peak_bytes": cgroup}
        owned = {runtime_pid: {"role": "runtime", "command": "elastos"}}
        patches = self._linux_idle_patches(
            fake_fresh, fake_measure, FakeFinite, owned, commit, tree)
        with ExitStack() as stack:
            for patch in patches:
                stack.enter_context(patch)
            with self.assertRaises(RuntimeError) as caught:
                self.journey.run_perf_idle_ram(
                    run_home, run_home / "data", run_ev, False, fake_measure)
        self.assertEqual(
            str(caught.exception),
            "owned process list disagrees with the Home cgroup")
        published = json.loads((run_ev / "perf-idle-ram.json").read_text(encoding="utf-8"))
        self.assertFalse(published["pass"])
        self.assertEqual(
            published["cause"],
            "owned process list disagrees with the Home cgroup")
        self.assertNotIn("peak_bytes", published)
        source = inspect.getsource(self.journey.run_perf_idle_ram)
        word = "require_owned_cgroup_agreement"
        self.assertIn(word, source)
        missing = source.replace(word, "")
        self.assertNotIn(word, missing)
        with self.assertRaises(AssertionError):
            self.assertIn(word, missing)
        self.assertLess(source.index(word), source.index("collect_sample"))
        matched = self.root / "matched-cgroup"
        matched.mkdir()
        (matched / "cgroup.procs").write_text(f"{runtime_pid}\n", encoding="utf-8")
        self.journey.require_owned_cgroup_agreement(owned, matched)
        extra_owned = dict(owned)
        extra_owned[hidden_pid] = {"role": "other", "command": "/proc/self/fd/9"}
        with self.assertRaises(RuntimeError) as caught:
            self.journey.require_owned_cgroup_agreement(extra_owned, matched)
        self.assertEqual(
            str(caught.exception),
            "owned process list disagrees with the Home cgroup")
        missing_file = self.root / "missing-cgroup"
        missing_file.mkdir()
        with self.assertRaises(RuntimeError) as caught:
            self.journey.require_owned_cgroup_agreement(owned, missing_file)
        self.assertEqual(str(caught.exception), "idle memory cgroup census is unreadable")
        linked = self.root / "linked-cgroup"
        linked.mkdir()
        (linked / "cgroup.procs").symlink_to(matched / "cgroup.procs")
        with self.assertRaises(RuntimeError) as caught:
            self.journey.require_owned_cgroup_agreement(owned, linked)
        self.assertEqual(str(caught.exception), "idle memory cgroup census is unreadable")
        for bad in ("", "0\n", "-1\n", "1 1\n", "abc\n", "1?\n", "1#\n"):
            with self.subTest(census=bad):
                group = self.root / ("bad-census-" + hashlib.sha256(bad.encode()).hexdigest()[:8])
                group.mkdir()
                (group / "cgroup.procs").write_text(bad, encoding="utf-8")
                with self.assertRaises(RuntimeError) as caught:
                    self.journey.home_cgroup_pids(group)
                self.assertEqual(str(caught.exception), "idle memory cgroup census is unreadable")
        over_bytes = self.root / "census-over-bytes"
        over_bytes.mkdir()
        (over_bytes / "cgroup.procs").write_bytes(b"1\n" + b"2" * self.journey.MAX_HOME_CGROUP_CENSUS_BYTES)
        with self.assertRaises(RuntimeError) as caught:
            self.journey.home_cgroup_pids(over_bytes)
        self.assertEqual(str(caught.exception), "idle memory cgroup census is unreadable")
        over_pids = self.root / "census-over-pids"
        over_pids.mkdir()
        (over_pids / "cgroup.procs").write_text(
            "".join(f"{pid}\n" for pid in range(1, self.journey.MAX_HOME_CGROUP_PIDS + 2)),
            encoding="utf-8")
        with self.assertRaises(RuntimeError) as caught:
            self.journey.home_cgroup_pids(over_pids)
        self.assertEqual(str(caught.exception), "idle memory cgroup census is unreadable")
        at_limit = self.root / "census-at-limit"
        at_limit.mkdir()
        (at_limit / "cgroup.procs").write_text(
            "".join(f"{pid}\n" for pid in range(1, self.journey.MAX_HOME_CGROUP_PIDS + 1)),
            encoding="utf-8")
        self.assertEqual(len(self.journey.home_cgroup_pids(at_limit)), self.journey.MAX_HOME_CGROUP_PIDS)

    def test_receipt_roles_use_public_component_names(self):
        public = self.journey.perf_module()["public_component_names"]()
        self.assertIn("did-provider", public)
        self.assertEqual(self.journey.safe_process_role("did-provider"), "did_provider")
        self.assertEqual(self.journey.safe_process_role("shell"), "shell")
        self.assertEqual(self.journey.safe_process_role("elastos"), "elastos")
        private = "private-label-provider"
        self.assertNotIn(private, public)
        self.assertEqual(self.journey.safe_process_role(private), "other")
        self.assertEqual(self.journey.safe_process_role("did-provider-extra"), "other")
        for bad in (
            "DID-PROVIDER", "Did-Provider", "did-providers", "didProvider",
            "did-provider?", "did-provider#", "", ".", "..", "did provider",
            "did-provider/../x",
        ):
            with self.subTest(name=bad):
                self.assertEqual(self.journey.safe_process_role(bad), "other")
        bindir = self.root / "bin"
        bindir.mkdir()
        runtime = bindir / "elastos"
        runtime.write_bytes(b"runtime")
        (bindir / private).write_bytes(b"private")
        rows = {
            4: {"ppid": 1, "start": "boot", "command": str(runtime) + " gateway"},
            5: {"ppid": 4, "start": "boot", "command": str(bindir / private)},
        }
        with self._mock_proc_exe():
            owned = self.journey.owned_processes(rows, 4, self.root)
        self.assertEqual(owned[5]["role"], "other")
        self.assertEqual(self.journey.process_counts(owned)["other"], 1)
        measure = self.journey.perf_module()
        sample = measure["collect_sample"](
            owned,
            lambda _pid: {"checked_bytes": 1024, "rss_bytes": 1024},
            None)
        roles = [row["role"] for row in sample["processes"]]
        self.assertEqual(roles, ["runtime", "other"])
        self.assertNotIn("private_label_provider", roles)
        self.assertEqual(sample["process_bytes"], 2048)
        commit, tree = "a" * 40, "b" * 40
        run_home = self.root / "role-home"
        run_ev = self.root / "role-evidence"
        run_home.mkdir()
        run_ev.mkdir()
        runtime_pid = os.getpid() + 100000
        private_pid = runtime_pid + 3
        copied_holder = {}

        def fake_fresh(_home, _data, dest, include_engine=False):
            copied = self._idle_home_fixture(dest, commit, tree)
            binary = copied / "bin" / private
            binary.write_bytes(b"private")
            binary.chmod(0o700)
            copied_holder["data"] = copied
            return copied

        def process_rows():
            data = copied_holder["data"]
            return {
                runtime_pid: {"ppid": 1, "start": "boot",
                              "command": str(data / "bin/elastos") + " gateway"},
                private_pid: {"ppid": runtime_pid, "start": "boot",
                              "command": str(data / "bin" / private)},
            }

        patches = (
            mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
            mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
            mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
            mock.patch.object(self.journey, "sign_fixture_install"),
            mock.patch.object(self.journey, "free_port", return_value=12345),
            mock.patch.object(self.journey, "wait_healthy"),
            mock.patch.object(self.journey, "register_configured_home", return_value=({}, "--elastos-idle-passkey=" + "0" * 32)),
            mock.patch.object(self.journey, "_remember_owned_browser_processes", return_value={}),
            mock.patch.object(self.journey, "process_rows", side_effect=process_rows),
            mock.patch.object(self.journey, "require_idle_providers"),
            mock.patch.object(self.journey.time, "sleep"),
            mock.patch.object(self.journey, "cleanup_runtime", return_value={"status": "passed"}),
            mock.patch.object(self.journey.subprocess, "Popen", return_value=mock.Mock(pid=runtime_pid)),
            mock.patch.object(self.journey.sys, "platform", "darwin"),
            mock.patch.object(self.journey.host_platform, "machine", return_value="arm64"),
        )
        fake_measure = dict(measure)
        fake_measure["sample_process"] = lambda _pid: {"checked_bytes": 1024, "rss_bytes": 1024}
        with ExitStack() as stack:
            for patch in patches:
                stack.enter_context(patch)
            self.journey.run_perf_idle_ram(
                run_home, run_home / "data", run_ev, False, fake_measure)
        published = (run_ev / "perf-idle-ram.json").read_text(encoding="utf-8")
        receipt = json.loads(published)
        self.assertTrue(receipt["pass"])
        self.assertNotIn(private, published)
        self.assertNotIn("private_label_provider", published)
        self.assertIn("other", [row["role"] for row in receipt["processes"]])

    def test_fixture_signing_hides_private_diagnostics(self):
        home = self.root / "sign-home"
        data = home / "data"
        home.mkdir()
        data.mkdir()
        leaked = "/Users/someone/Library/private-home/secret-token"
        error = subprocess.CalledProcessError(
            1, ["sign-install", str(home)], stderr=leaked.encode("utf-8"))
        with mock.patch.object(self.journey.subprocess, "run", side_effect=error):
            with self.assertRaises(Exception) as caught:
                self.journey.sign_fixture_install(home, data)
        self.assertIsInstance(caught.exception, RuntimeError)
        self.assertEqual(str(caught.exception), "fixture signing failed")
        self.assertNotIn(leaked, str(caught.exception))
        self.assertNotIn("private-home", str(caught.exception))
        private = home / "fixture-signing.private.log"
        self.assertTrue(private.is_file(), "signing failure left no private log")
        self.assertEqual(private.stat().st_mode & 0o777, 0o600)
        self.assertIn(leaked, private.read_text(encoding="utf-8"))
        timeout = subprocess.TimeoutExpired(["sign-install"], 60, stderr=leaked.encode("utf-8"))
        with mock.patch.object(self.journey.subprocess, "run", side_effect=timeout):
            with self.assertRaises(Exception) as caught:
                self.journey.sign_fixture_install(home, data)
        self.assertIsInstance(caught.exception, RuntimeError)
        self.assertEqual(str(caught.exception), "fixture signing failed")
        self.assertNotIn(leaked, str(caught.exception))

    def test_missing_installation_receipt_keeps_its_cause(self):
        home = self.root / "missing-receipt-home"
        data = home / "data"
        evidence = self.root / "missing-receipt-evidence"
        (data / "bin").mkdir(parents=True)
        (data / "receipts").mkdir()
        (data / "components.json").write_text("{}\n", encoding="utf-8")
        evidence.mkdir()
        with self.assertRaises(Exception) as caught:
            self.journey.run_perf_idle_ram(
                home, data, evidence, False, self.journey.perf_module())
        published = json.loads((evidence / "perf-idle-ram.json").read_text(encoding="utf-8"))
        self.assertFalse(published["pass"])
        self.assertEqual(published["cause"], "installation receipt is unreadable")
        self.assertIsInstance(caught.exception, RuntimeError)
        self.assertEqual(str(caught.exception), "installation receipt is unreadable")
        self.assertNotIn(str(data), published["cause"])

    def test_default_idle_journey_requires_the_whole_home_profile(self):
        """Default idle-RAM measurement refuses a Home that is missing a profile component."""
        measure = self.journey.perf_module()
        commit, tree = "a" * 40, "b" * 40
        omitted = ("localhost-provider",)
        expected = "installed Home component is missing: localhost-provider"
        run_root = self.root / "default-partial"
        run_home, run_ev = run_root / "home", run_root / "evidence"
        run_home.mkdir(parents=True)
        run_ev.mkdir()
        started = []
        signed = []
        provenance = []

        def fake_fresh(_home, _data, dest, include_engine=False):
            copied = self._home_profile_fixture(
                dest, commit, tree, self.journey.host_install_platform(), omit=omitted)
            record = copied / "receipts/source-home-build-provenance.json"
            if record.exists():
                record.unlink()
            return copied

        def capture_release(*_args, **_kwargs):
            provenance.append(True)
            raise AssertionError("default journey checked build provenance")

        def health(*_args, **_kwargs):
            started.append(True)
            raise RuntimeError("installed Home health deadline")

        gate = dict(measure)
        gate["assert_release_binaries"] = capture_release
        patches = (
            mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
            mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
            mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
            mock.patch.object(self.journey, "sign_fixture_install", side_effect=lambda *a: signed.append(a)),
            mock.patch.object(self.journey, "free_port", return_value=12345),
            mock.patch.object(self.journey, "wait_healthy", side_effect=health),
            mock.patch.object(self.journey, "cleanup_runtime", return_value={"status": "passed"}),
            mock.patch.object(self.journey.subprocess, "Popen", return_value=mock.Mock(pid=os.getpid() + 100000)),
            mock.patch.object(self.journey.sys, "platform", "darwin"),
            mock.patch.object(self.journey.host_platform, "machine", return_value="arm64"),
        )
        with ExitStack() as stack:
            for patch in patches:
                stack.enter_context(patch)
            with self.assertRaises(RuntimeError) as caught:
                self.journey.run_perf_idle_ram(run_home, run_home / "data", run_ev, False, gate)
        self.assertEqual(str(caught.exception), expected)
        published = json.loads((run_ev / "perf-idle-ram.json").read_text(encoding="utf-8"))
        self.assertEqual(published["cause"], expected)
        self.assertEqual(started, [])
        self.assertEqual(signed, [])
        self.assertEqual(provenance, [])

        whole_root = self.root / "default-whole"
        whole_home, whole_ev = whole_root / "home", whole_root / "evidence"
        whole_home.mkdir(parents=True)
        whole_ev.mkdir()
        reached = []

        def fake_whole(_home, _data, dest, include_engine=False):
            copied = self._home_profile_fixture(
                dest, commit, tree, self.journey.host_install_platform())
            record = copied / "receipts/source-home-build-provenance.json"
            if record.exists():
                record.unlink()
            return copied

        whole_patches = (
            mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_whole),
            mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
            mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
            mock.patch.object(self.journey, "sign_fixture_install", side_effect=lambda *a: reached.append("sign")),
            mock.patch.object(self.journey, "free_port", return_value=12345),
            mock.patch.object(self.journey, "wait_healthy",
                              side_effect=RuntimeError("installed Home health deadline")),
            mock.patch.object(self.journey, "cleanup_runtime", return_value={"status": "passed"}),
            mock.patch.object(self.journey.subprocess, "Popen", return_value=mock.Mock(pid=os.getpid() + 100000)),
            mock.patch.object(self.journey.sys, "platform", "darwin"),
            mock.patch.object(self.journey.host_platform, "machine", return_value="arm64"),
        )
        with ExitStack() as stack:
            for patch in whole_patches:
                stack.enter_context(patch)
            with self.assertRaises(RuntimeError) as caught:
                self.journey.run_perf_idle_ram(whole_home, whole_home / "data", whole_ev, False, gate)
        self.assertEqual(str(caught.exception), "installed Home health deadline")
        self.assertEqual(reached, ["sign"])
        self.assertEqual(provenance, [])

    def test_idle_ram_keeps_fixture_when_cleanup_is_incomplete(self):
        """A Home whose Runtime or browser is still alive stays on disk."""
        measure = self.journey.perf_module()
        commit, tree = "a" * 40, "b" * 40
        fake_pid = os.getpid() + 100000

        def run_case(name, cleanup_status, browser_error=None, leftover_browser=False,
                     platform="linux"):
            run_root = self.root / name
            run_home, run_ev = run_root / "home", run_root / "evidence"
            run_home.mkdir(parents=True)
            run_ev.mkdir()
            created = []
            stopped = []

            def fake_fresh(_home, _data, dest, include_engine=False):
                created.append(Path(dest))
                return self._idle_home_fixture(dest, commit, tree)

            class FakeFinite:
                def __init__(self, *_args, **_kwargs):
                    self.pid = fake_pid
                    self.error = None
                    self.group = run_home / "cgroup"
                    self.home_group = self.group / "home"
                    self.binding = {"MainPID": str(fake_pid + 1)}

                def start(self):
                    self.home_group.mkdir(parents=True, exist_ok=True)
                    (self.home_group / "cgroup.procs").write_text(f"{fake_pid}\n", encoding="utf-8")
                    return self

                def finish(self):
                    stopped.append(True)
                    return {"status": cleanup_status}

            def cleanup_runtime_status(*_args, **_kwargs):
                stopped.append(True)
                return {"status": cleanup_status}

            def remember_browsers(*_args, **_kwargs):
                if leftover_browser and stopped:
                    return {7: {"command": "chromium"}}
                return {}

            fake_measure = dict(measure)
            fake_measure["sample_process"] = lambda _pid: {"checked_bytes": 1024, "rss_bytes": 1024}
            fake_measure["read_cgroup_memory"] = lambda _group: {"current_bytes": 1024, "peak_bytes": 1024}
            register = (
                mock.patch.object(
                    self.journey, "register_configured_home",
                    side_effect=RuntimeError(browser_error))
                if browser_error else
                mock.patch.object(
                    self.journey, "register_configured_home",
                    return_value=({7: {"uid": os.geteuid(), "start": "t0"}},
                                  "--elastos-idle-passkey=" + "0" * 32))
            )
            patches = (
                mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_fresh),
                mock.patch.object(self.journey, "git_rev", side_effect=lambda rev: commit if rev == "HEAD" else tree),
                mock.patch.object(self.journey, "git_show", return_value=(REPO / "elastos/perf-budgets.json").read_bytes()),
                mock.patch.object(self.journey, "sign_fixture_install"),
                mock.patch.object(self.journey, "free_port", return_value=12345),
                mock.patch.object(self.journey, "wait_healthy"),
                register,
                mock.patch.object(self.journey, "_remember_owned_browser_processes",
                                  side_effect=remember_browsers),
                mock.patch.object(self.journey, "process_rows", return_value={}),
                mock.patch.object(self.journey, "owned_processes",
                                  return_value={fake_pid: {"role": "runtime", "command": "elastos"}}),
                mock.patch.object(self.journey, "require_idle_providers"),
                mock.patch.object(self.journey.time, "sleep"),
                mock.patch.object(self.journey, "FiniteRuntime", FakeFinite),
                mock.patch.object(self.journey, "cleanup_runtime", side_effect=cleanup_runtime_status),
                mock.patch.object(self.journey.subprocess, "Popen", return_value=mock.Mock(pid=fake_pid)),
                mock.patch.object(self.journey.sys, "platform", platform),
            )
            with ExitStack() as stack:
                for patch in patches:
                    stack.enter_context(patch)
                with self.assertRaises(RuntimeError):
                    self.journey.run_perf_idle_ram(
                        run_home, run_home / "data", run_ev, False, fake_measure)
            self.assertEqual(len(created), 1)
            return created[0], json.loads((run_ev / "perf-idle-ram.json").read_text(encoding="utf-8"))

        failed_dest, failed_receipt = run_case("cleanup-failed", "failed")
        self.assertTrue(failed_dest.exists(), "failed Runtime shutdown removed the Home")
        self.assertFalse(failed_receipt["cleanup_passed"])
        self.assertEqual(failed_receipt["cause"], "idle memory journey did not stop cleanly")

        darwin_dest, darwin_receipt = run_case(
            "cleanup-failed-darwin", "failed", platform="darwin")
        self.assertTrue(darwin_dest.exists(), "failed Darwin Runtime shutdown removed the Home")
        self.assertFalse(darwin_receipt["cleanup_passed"])
        self.assertEqual(darwin_receipt["cause"], "idle memory journey did not stop cleanly")

        browser_dest, browser_receipt = run_case(
            "browser-alive", "passed", browser_error="the browser process is still running")
        self.assertTrue(browser_dest.exists(), "browser survivor check ran after Home removal")
        self.assertFalse(browser_receipt["cleanup_passed"])
        self.assertEqual(browser_receipt["cause"], "the browser process is still running")

        leftover_dest, leftover_receipt = run_case(
            "browser-leftover", "passed", leftover_browser=True)
        self.assertTrue(leftover_dest.exists(), "leftover browser process was not confirmed before removal")
        self.assertFalse(leftover_receipt["cleanup_passed"])
        self.assertEqual(leftover_receipt["cause"], "idle memory journey did not stop cleanly")

        clean_root = self.root / "cleanup-clean"
        clean_home, clean_ev = clean_root / "home", clean_root / "evidence"
        clean_home.mkdir(parents=True)
        clean_ev.mkdir()
        created = []

        def fake_clean(_home, _data, dest, include_engine=False):
            created.append(Path(dest))
            dest.mkdir(parents=True, mode=0o700)
            copied = dest / "data"
            (copied / "bin").mkdir(parents=True)
            (copied / "receipts").mkdir(parents=True)
            runtime = copied / "bin/elastos"
            runtime.write_bytes(b"runtime-bytes")
            runtime.chmod(0o700)
            components = copied / "components.json"
            components.write_text("{}\n", encoding="utf-8")
            runtime_sha = "sha256:" + hashlib.sha256(b"runtime-bytes").hexdigest()
            comp_sha = "sha256:" + hashlib.sha256(components.read_bytes()).hexdigest()
            (copied / "receipts/source-home-installation.json").write_text(json.dumps({
                "source": {"commit": commit, "tree": tree, "clean": True},
                "runtime": {"parity": True, "built_sha256": runtime_sha, "installed_sha256": runtime_sha},
                "components_sha256": comp_sha,
                "platform": self.journey.host_install_platform(),
            }) + "\n", encoding="utf-8")
            raise RuntimeError("installation receipt is unreadable")

        with mock.patch.object(self.journey, "fresh_fixture", side_effect=fake_clean):
            with self.assertRaises(RuntimeError):
                self.journey.run_perf_idle_ram(
                    clean_home, clean_home / "data", clean_ev, False, measure)
        self.assertEqual(len(created), 1)
        self.assertFalse(created[0].exists(), "clean early failure left the idle memory fixture")


if __name__ == "__main__":
    unittest.main()
