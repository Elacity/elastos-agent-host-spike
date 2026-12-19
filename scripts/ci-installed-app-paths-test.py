#!/usr/bin/env python3
"""scripts/ci-installed-app-paths.py: its rule on plain path lists, its reading of a
pull request in throwaway git repositories, and the rule against this repository."""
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
        commit, tree = "a" * 40, "b" * 40
        digest = "sha256:" + "c" * 64
        components = "sha256:" + "d" * 64
        receipt = {
            "source": {"commit": commit, "tree": tree, "clean": True},
            "runtime": {"parity": True, "built_sha256": digest, "installed_sha256": digest},
            "components_sha256": components,
            "platform": "linux-amd64",
        }
        self.assertEqual(
            self.journey.require_idle_installation(receipt, commit, tree, components), "linux-amd64")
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
        self.journey.require_idle_providers(owned, self.root, "linux-amd64")
        self.assertEqual(owned[1]["role"], "did_provider")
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
        real_readlink = os.readlink

        def readlink(path, *args, **kwargs):
            if str(path).endswith("/1/exe"):
                return str(bindir / "did-provider")
            return real_readlink(path, *args, **kwargs)

        with mock.patch.object(os, "readlink", side_effect=readlink):
            self.journey.require_idle_providers(owned, self.root, "linux-amd64")
        self.assertEqual(owned[1]["role"], "did_provider")
        with mock.patch.object(os, "readlink", side_effect=OSError(errno.ENOENT, "gone")):
            with self.assertRaises(RuntimeError) as caught:
                self.journey.require_idle_providers(owned, self.root, "linux-amd64")
        self.assertIn("did not start", str(caught.exception))

    def test_idle_provider_records_the_matched_role(self):
        bindir = self._install_idle_providers("linux-amd64")
        names = self.journey.idle_provider_names("linux-amd64")
        owned = {}
        for name in names:
            owned[len(owned) + 1] = {"role": "other", "command": str(bindir / name)}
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
        self.journey.require_idle_providers(owned, data, "linux-amd64")
        self.assertEqual(owned[1]["role"], "did_provider")
        self.assertIn("Application Support", owned[1]["command"])
        copy = data / "provider-copies" / "elastos-provider-Ab12Cd" / "provider"
        copy.parent.mkdir(parents=True)
        copy.write_bytes((bindir / "did-provider").read_bytes())
        owned[1] = {"role": "other", "command": "sandbox-exec -p (allow default) " + str(copy)}
        self.journey.require_idle_providers(owned, data, "linux-amd64")
        self.assertEqual(owned[1]["role"], "did_provider")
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
        owned = self.journey.owned_processes(rows, 4, self.root)
        self.assertEqual(owned[4]["role"], "runtime")
        self.assertEqual(owned[5]["role"], "did_provider")
        self.assertEqual(owned[6]["role"], "wallet_provider")
        self.assertEqual(owned[7]["role"], "did_provider_extra")
        self.assertEqual(owned[8]["role"], "other")
        counts = self.journey.process_counts(owned)
        self.assertEqual(counts["runtime"], 1)
        self.assertEqual(counts["other"], 4)
        self.assertEqual(set(counts), set(self.journey.CENSUS_ROLES))
        info = (bindir / "did-provider").lstat()
        self.assertTrue(stat.S_ISREG(info.st_mode))

    def test_command_matches_profile_handles_spaces_symlinks_and_boundaries(self):
        home = self.root / "Application Support" / "idle home"
        profile = home / "idle-browser-profile"
        profile.mkdir(parents=True)
        linked = self.root / "profile-link"
        linked.symlink_to(profile)
        matcher = self.journey._command_matches_profile
        self.assertTrue(matcher(f"chromium --user-data-dir={profile} --headless", profile))
        self.assertTrue(matcher(f"crashpad --database={profile}/Crash Reports", profile))
        self.assertTrue(matcher(f"node script.mjs http://localhost:1 {profile}", profile))
        self.assertTrue(matcher(f"chromium --user-data-dir={os.path.realpath(profile)}", linked))
        self.assertFalse(matcher(f"chromium --user-data-dir={profile}-other", profile))
        self.assertFalse(matcher(f"chromium --user-data-dir={profile}2", profile))
        self.assertFalse(matcher(f"chromium --user-data-dir={str(profile).upper()}", profile))
        self.assertFalse(matcher("chromium --user-data-dir=/", Path("/")))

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

        def cleanup_pids():
            for path, keys in ((node_file, ("in_group",)), (detached_file, ("pid", "grandchild"))):
                if not path.is_file():
                    continue
                try:
                    data = json.loads(path.read_text(encoding="utf-8"))
                except (OSError, json.JSONDecodeError):
                    continue
                for key in keys:
                    pid = data.get(key)
                    if isinstance(pid, int) and pid > 1:
                        try:
                            os.kill(pid, 9)
                        except OSError:
                            pass

        self.addCleanup(cleanup_pids)
        home = self.root / "passkey home"
        home.mkdir()
        profile = home / "idle-browser-profile"
        profile.mkdir()
        env = dict(os.environ)
        env["PATH"] = str(bindir) + os.pathsep + env.get("PATH", "")
        env["PASSKEY_NODE_FILE"] = str(node_file)
        env["PASSKEY_DETACHED_FILE"] = str(detached_file)
        env["PASSKEY_DETACHED_SCRIPT"] = str(detached_script)
        started = time.monotonic()
        with mock.patch.object(self.journey, "PASSKEY_REGISTRATION_S", 2):
            with mock.patch.object(self.journey, "PASSKEY_GROUP_STOP_S", 1):
                with self.assertRaises(RuntimeError) as caught:
                    self.journey.register_configured_home(home, "localhost:1", env, profile)
        self.assertEqual(str(caught.exception), "passkey registration failed")
        self.assertLess(time.monotonic() - started, 20)
        self.assertTrue(node_file.is_file(), "fake node did not record its group child")
        self.assertTrue(detached_file.is_file(), "detached browser did not start before timeout")
        node_info = json.loads(node_file.read_text(encoding="utf-8"))
        detached_info = json.loads(detached_file.read_text(encoding="utf-8"))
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


def _sha256_file(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _owner_dir(path):
    path.mkdir(parents=True, exist_ok=True)
    path.chmod(0o700)


def _write_receipt(path, receipt):
    path.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    path.chmod(0o600)


class RestartReceiptCargoProfileTest(unittest.TestCase):
    """Restart accepts the old receipt and the receipt that records cargo_profile."""

    def setUp(self):
        # Anchor under Path.home() on every OS so TMPDIR=/tmp on macOS does not
        # trip disposable_location, and run against a clean fixture repository
        # so dirty local worktrees do not fail linux-source-home-restart's git gate.
        home = Path.home().resolve()
        self.base = Path(tempfile.mkdtemp(prefix="perf-restart-receipt.", dir=home)).resolve()
        self.base.chmod(0o700)
        self.addCleanup(shutil.rmtree, self.base, True)
        self.repo, self.git_env = self._init_clean_repo()

    def _init_clean_repo(self):
        repo = self.base / "repo"
        for rel, mode in (
            ("scripts/linux-source-home-restart.sh", 0o700),
            ("scripts/mac-source-home-restart.sh", 0o700),
            ("capsules/home/browser/index.html", 0o600),
            ("capsules/system/browser/index.html", 0o600),
        ):
            dest = repo / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(REPO / rel, dest)
            dest.chmod(mode)
        env = fixture_git.fixture_git_env(
            self.base, {key: "fixture" for key in fixture_git.IDENTITY})
        for args in (
            ("init", "-q", "-b", "main"),
            ("add", "-A"),
            ("commit", "-q", "-m", "fixture"),
        ):
            subprocess.run(
                ["git", "-C", str(repo), *args],
                env=env, stdin=subprocess.DEVNULL,
                capture_output=True, text=True, check=True)
        return repo, env

    def _git(self, revision):
        return subprocess.check_output(
            ["git", "-C", str(self.repo), "rev-parse", revision],
            env=self.git_env, stdin=subprocess.DEVNULL, text=True).strip()

    def _mac_fixture(self):
        home = self.base / "mac home"
        data = home / "Library/Application Support/elastos"
        for path in (home, data, data / "bin", data / "receipts"):
            _owner_dir(path)
        runtime = data / "bin/elastos"
        runtime.write_bytes(b"#!/bin/sh\nexit 0\n")
        runtime.chmod(0o700)
        components = data / "components.json"
        components.write_text('{"profile":"source-home"}\n', encoding="utf-8")
        components.chmod(0o600)
        capsules = data / "receipts/source-home-capsules.json"
        capsules.write_text(
            '{"schema":"elastos.source-home.managed-capsules/v1","capsules":[]}\n',
            encoding="utf-8")
        capsules.chmod(0o600)
        receipt = {
            "schema": "elastos.source-home.installation-receipt/v1",
            "source": {"commit": self._git("HEAD"), "tree": self._git("HEAD^{tree}"), "clean": True},
            "runtime": {
                "built_sha256": "sha256:" + _sha256_file(runtime),
                "installed_sha256": "sha256:" + _sha256_file(runtime),
                "parity": True,
            },
            "components_sha256": "sha256:" + _sha256_file(components),
            "source_home_capsule_metadata_receipt_sha256": "sha256:" + _sha256_file(capsules),
            "platform": "darwin-arm64",
            "installation_time_utc": "2026-08-28T12:00:00Z",
        }
        _write_receipt(data / "receipts/source-home-installation.json", receipt)
        return home, data / "receipts/source-home-installation.json", receipt

    def _linux_fixture(self):
        home = self.base / "linux home"
        xdg = self.base / "xdg data"
        data = xdg / "elastos"
        for path in (home, xdg, data, data / "bin", data / "receipts",
                     data / "capsules/home/browser", data / "capsules/system/browser"):
            _owner_dir(path)
        runtime = data / "bin/elastos"
        shutil.copyfile(Path(sys.executable).resolve(), runtime)
        runtime.chmod(0o700)
        components = data / "components.json"
        components.write_bytes(b'{"profile":"source-home"}\n')
        components.chmod(0o600)
        capsules = data / "receipts/source-home-capsules.json"
        capsules.write_bytes(b'{"schema":"elastos.source-home.managed-capsules/v1","capsules":[]}\n')
        capsules.chmod(0o600)
        for name in ("home", "system"):
            target = data / f"capsules/{name}/browser/index.html"
            shutil.copyfile(self.repo / f"capsules/{name}/browser/index.html", target)
            target.chmod(0o600)
        machine = os.uname().machine.lower()
        platform = "linux-amd64" if machine in {"x86_64", "amd64"} else "linux-arm64"
        receipt = {
            "schema": "elastos.source-home.installation-receipt/v1",
            "source": {"commit": self._git("HEAD"), "tree": self._git("HEAD^{tree}"), "clean": True},
            "runtime": {
                "built_sha256": "sha256:" + _sha256_file(runtime),
                "installed_sha256": "sha256:" + _sha256_file(runtime),
                "parity": True,
            },
            "components_sha256": "sha256:" + _sha256_file(components),
            "source_home_capsule_metadata_receipt_sha256": "sha256:" + _sha256_file(capsules),
            "platform": platform,
            "installation_time_utc": "2026-08-28T12:00:00Z",
        }
        _write_receipt(data / "receipts/source-home-installation.json", receipt)
        return home, xdg, data / "receipts/source-home-installation.json", receipt

    def _run_mac(self, home):
        return subprocess.run(
            [str(self.repo / "scripts/mac-source-home-restart.sh"),
             "--test-home", str(home), "--addr", "127.0.0.1:9", "--dry-run"],
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20)

    def _run_linux(self, home, xdg):
        return subprocess.run(
            [str(self.repo / "scripts/linux-source-home-restart.sh"),
             "--home", str(home), "--xdg-data-home", str(xdg),
             "--addr", "127.0.0.1:9", "--dry-run"],
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20)

    def _assert_shapes(self, receipt_path, receipt, runner, runtime_code, profile_code):
        old = runner()
        self.assertEqual(old.returncode, 0, old.stderr)
        for profile in ("release", "dev"):
            receipt["runtime"]["cargo_profile"] = profile
            _write_receipt(receipt_path, receipt)
            accepted = runner()
            self.assertEqual(accepted.returncode, 0, accepted.stderr)
        receipt["runtime"]["cargo_profile"] = "debug"
        _write_receipt(receipt_path, receipt)
        refused = runner()
        self.assertNotEqual(refused.returncode, 0)
        self.assertTrue(refused.stderr.strip().endswith(profile_code), refused.stderr)
        receipt["runtime"]["cargo_profile"] = "Release"
        _write_receipt(receipt_path, receipt)
        mixed = runner()
        self.assertNotEqual(mixed.returncode, 0)
        self.assertTrue(mixed.stderr.strip().endswith(profile_code), mixed.stderr)
        receipt["runtime"]["cargo_profile"] = "release"
        receipt["runtime"]["extra"] = True
        _write_receipt(receipt_path, receipt)
        extra = runner()
        self.assertNotEqual(extra.returncode, 0)
        self.assertTrue(extra.stderr.strip().endswith(runtime_code), extra.stderr)

    def test_restart_accepts_old_and_cargo_profile_receipts(self):
        linux_home, linux_xdg, linux_receipt, linux_value = self._linux_fixture()
        self._assert_shapes(
            linux_receipt, linux_value,
            lambda: self._run_linux(linux_home, linux_xdg),
            "installation_receipt_runtime",
            "installation_receipt_runtime_profile")
        mac_home, mac_receipt, mac_value = self._mac_fixture()
        self._assert_shapes(
            mac_receipt, mac_value,
            lambda: self._run_mac(mac_home),
            "installation receipt rejected: runtime",
            "installation receipt rejected: runtime_profile")


if __name__ == "__main__":
    unittest.main()
