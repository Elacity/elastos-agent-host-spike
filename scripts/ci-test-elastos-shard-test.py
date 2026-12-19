#!/usr/bin/env python3
"""The elastos workspace shard split: fixture lists, and the CI job that runs them.

No cargo test of the workspace. The falsifier drops one name from a shard list
and checks that the union check fails.
"""
from __future__ import annotations

import contextlib
import hashlib
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("ci-test-elastos-shard.py")
WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml"


def load():
    spec = importlib.util.spec_from_file_location("ci_test_elastos_shard", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


shard = load()


def listed(harness, docs=()):
    lines = ["     Running unittests src/lib.rs (target/debug/deps/crate-hash)"]
    lines.extend(f"{name}: test" for name in harness)
    lines.append(f"{len(harness)} tests, 0 benchmarks")
    lines.append("   Doc-tests demo")
    lines.extend(f"{name}: test" for name in docs)
    lines.append(f"{len(docs)} tests, 0 benchmarks")
    return "\n".join(lines) + "\n"


VZ_UNIT = (
    "     Running unittests src/bin/browser-vz-engine-supervisor.rs "
    "(target/debug/deps/browser_vz_engine_supervisor-hash)"
)
VZ_LOCK = "tests::principal_profile_disk_rejects_a_second_vm_owner"
VZ_SPAWN = "tests::shared_owner_reacquires_profile_during_sibling_spawns_200_times"
VZ_SIBLING = "tests::kernel_lifetime_lock_releases_after_owner_process_death"
VZ_LINUX = "linux::tests::vm_release_waits_for_sibling_exec_before_closing_cloexec_leases"


def listed_vz(harness, docs=()):
    lines = [VZ_UNIT]
    lines.extend(f"{name}: test" for name in harness)
    lines.append(f"{len(harness)} tests, 0 benchmarks")
    lines.append("   Doc-tests demo")
    lines.extend(f"{name}: test" for name in docs)
    lines.append(f"{len(docs)} tests, 0 benchmarks")
    return "\n".join(lines) + "\n"


# Cargo writes section headers on stderr and `: test` rows on stdout. This
# shim does the same, so a capture that drops stderr fails the split.
LIST_SHIM = r"""
import json
import sys

SPEC = json.loads(sys.argv[1])
mode = sys.argv[2]
names = sys.argv[3:]


def err(line):
    sys.stderr.write(line + "\n")
    sys.stderr.flush()


def out(line):
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


def rows(chosen):
    for name in chosen:
        out(f"{name}: test")
    count = len(chosen)
    noun = "test" if count == 1 else "tests"
    if chosen:
        out("")
    out(f"{count} {noun}, 0 benchmarks")


if mode == "full":
    err("     Running unittests src/lib.rs (target/debug/deps/crate-hash)")
    rows(SPEC["harness"])
    err("   Doc-tests demo")
    rows(SPEC["docs"])
elif mode == "harness":
    err("     Running unittests src/lib.rs (target/debug/deps/crate-hash)")
    rows(names)
elif mode == "doc":
    err("   Doc-tests demo")
    rows(SPEC["docs"])
else:
    sys.stderr.write("unknown list mode\n")
    sys.exit(2)
"""

# Stdout rows flush before the matching stderr header, including the
# supervisor binary and a trailing Doc-tests section on every --exact batch.
REORDER_SHIM = r"""
import json
import sys

SPEC = json.loads(sys.argv[1])
mode = sys.argv[2]
names = sys.argv[3:]
VZ_UNIT = (
    "     Running unittests src/bin/browser-vz-engine-supervisor.rs "
    "(target/debug/deps/browser_vz_engine_supervisor-hash)"
)


def err(line):
    sys.stderr.write(line + "\n")
    sys.stderr.flush()


def out(line):
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


def rows(chosen):
    for name in chosen:
        out(f"{name}: test")
    count = len(chosen)
    noun = "test" if count == 1 else "tests"
    if chosen:
        out("")
    out(f"{count} {noun}, 0 benchmarks")


if mode == "full":
    rows(SPEC["harness"])
    err("     Running unittests src/lib.rs (target/debug/deps/crate-hash)")
    if SPEC.get("vz"):
        rows(SPEC["vz"])
        err(VZ_UNIT)
    rows(SPEC["docs"])
    err("   Doc-tests demo")
elif mode == "harness":
    rows(names)
    err("     Running unittests src/lib.rs (target/debug/deps/crate-hash)")
    rows([])
    err("   Doc-tests demo")
elif mode == "doc":
    rows(SPEC["docs"])
    err("   Doc-tests demo")
else:
    sys.stderr.write("unknown list mode\n")
    sys.exit(2)
"""


class ParseTests(unittest.TestCase):
    def test_sections_and_ansi_keep_harness_and_doctests_apart(self):
        text = (
            "\x1b[1m     Running unittests src/lib.rs (target/debug/deps/alpha-abc)\x1b[0m\n"
            "alpha::one: test\n"
            "alpha::two: test\n"
            "2 tests, 0 benchmarks\n"
            "   Doc-tests alpha\n"
            "src/lib.rs - f (line 1): test\n"
            "1 test, 0 benchmarks\n"
            "     Running tests/it.rs (target/debug/deps/it-def)\n"
            "it_works: test\n"
            "1 test, 0 benchmarks\n"
            "   Doc-tests beta\n"
            "0 tests, 0 benchmarks\n"
        )
        harness, docs = shard.parse_cargo_list(text)
        self.assertEqual(harness, ["alpha::one", "alpha::two", "it_works"])
        self.assertEqual(docs, ["src/lib.rs - f (line 1)"])

    def test_summary_lines_are_not_tests(self):
        harness, docs = shard.parse_cargo_list("1 test, 0 benchmarks\n0 tests, 0 benchmarks\n")
        self.assertEqual(harness, [])
        self.assertEqual(docs, [])

    def test_reordered_doctest_rows_before_header_stay_doctests(self):
        text = (
            "     Running unittests src/lib.rs (target/debug/deps/crate-hash)\n"
            "other::independent_1: test\n"
            "1 test, 0 benchmarks\n"
            "src/lib.rs - f (line 1): test\n"
            "1 test, 0 benchmarks\n"
            "   Doc-tests demo\n"
        )
        harness, docs = shard.parse_cargo_list(text)
        self.assertEqual(harness, ["other::independent_1"])
        self.assertEqual(docs, ["src/lib.rs - f (line 1)"])

    def test_doctest_rows_before_the_first_header_stay_doctests(self):
        text = (
            "src/lib.rs - f (line 1): test\n"
            "1 test, 0 benchmarks\n"
            "   Doc-tests demo\n"
        )
        harness, docs = shard.parse_cargo_list(text)
        self.assertEqual(harness, [])
        self.assertEqual(docs, ["src/lib.rs - f (line 1)"])

    def test_non_sgr_ansi_does_not_eat_the_test_name(self):
        text = "\x1b[2Ktests::kept_after_erase: test\n"
        harness, docs = shard.parse_cargo_list(text)
        self.assertEqual(harness, ["tests::kept_after_erase"])
        self.assertEqual(docs, [])


class SplitTests(unittest.TestCase):
    def test_hash_split_covers_every_name_once_and_both_shards(self):
        names = [f"case_{index:03d}" for index in range(40)]
        left, right = shard.partition(names)
        shard.assert_harness_union(names, left, right)
        self.assertGreaterEqual(len(left), 10)
        self.assertGreaterEqual(len(right), 10)
        self.assertEqual(sorted(left + right), sorted(names))

    def test_pin_overrides_the_hash_bit(self):
        name = "alpha"
        bit = hashlib.sha256(name.encode("utf-8")).digest()[0] & 1
        self.assertEqual(shard.assign(name, {}), bit)
        self.assertEqual(shard.assign(name, {name: 1 - bit}), 1 - bit)

    def test_empty_workspace_list_fails_the_union(self):
        with self.assertRaises(shard.ShardSplitError) as caught:
            shard.assert_harness_union([], [], [])
        self.assertIn("no harness tests", str(caught.exception))

    def test_vz_supervisor_lock_tests_stay_with_their_binary(self):
        names = [VZ_LOCK, VZ_SPAWN, VZ_SIBLING, VZ_LINUX, "other::independent_1"]
        vz_names = [VZ_LOCK, VZ_SPAWN, VZ_SIBLING, VZ_LINUX]
        hash_left, hash_right = shard.partition(vz_names)
        self.assertTrue(hash_left)
        self.assertTrue(hash_right)
        left, right = shard.partition(names, unsplit=set(vz_names))
        self.assertEqual(
            set(left) & {VZ_LOCK, VZ_SPAWN, VZ_SIBLING, VZ_LINUX},
            {VZ_LOCK, VZ_SPAWN, VZ_SIBLING, VZ_LINUX},
        )
        self.assertFalse(set(right) & {VZ_LOCK, VZ_SPAWN, VZ_SIBLING, VZ_LINUX})
        shard.assert_harness_union(names, left, right)

    def test_vz_supervisor_names_share_one_exact_batch(self):
        names = [VZ_LOCK, VZ_SPAWN, VZ_SIBLING, "other::independent_1"]
        held = {VZ_LOCK, VZ_SPAWN, VZ_SIBLING}
        batches = shard.harness_batches(names, keep_together=held)
        together = [batch for batch in batches if VZ_LOCK in batch]
        self.assertEqual(len(together), 1)
        self.assertEqual(set(together[0]), {VZ_LOCK, VZ_SPAWN, VZ_SIBLING})
        self.assertNotIn("other::independent_1", together[0])
        flat = [name for batch in batches for name in batch]
        self.assertEqual(sorted(flat), sorted(names))

    def test_unsplit_names_come_from_the_supervisor_running_line(self):
        text = listed(["other::independent_1"]) + listed_vz(
            [VZ_LOCK, VZ_SPAWN, VZ_LINUX]
        )
        self.assertEqual(
            shard.unsplit_names_from_list(text),
            {VZ_LOCK, VZ_SPAWN, VZ_LINUX},
        )
        self.assertNotIn("other::independent_1", shard.unsplit_names_from_list(text))

    def test_stdout_before_supervisor_running_header_keeps_unsplit_names(self):
        text = (
            "     Running unittests src/lib.rs (target/debug/deps/crate-hash)\n"
            "other::independent_1: test\n"
            "1 test, 0 benchmarks\n"
            + f"{VZ_LOCK}: test\n"
            + f"{VZ_SPAWN}: test\n"
            + "2 tests, 0 benchmarks\n"
            + VZ_UNIT
            + "\n"
        )
        self.assertEqual(
            shard.unsplit_names_from_list(text),
            {VZ_LOCK, VZ_SPAWN},
        )

    def test_stdout_row_after_supervisor_summary_is_not_unsplit(self):
        text = (
            VZ_UNIT
            + "\n"
            + f"{VZ_LOCK}: test\n"
            + f"{VZ_SPAWN}: test\n"
            + "2 tests, 0 benchmarks\n"
            + "missing_transport_exits_before_any_vz_or_path_effect: test\n"
            + "1 test, 0 benchmarks\n"
            + "     Running tests/browser_vz_engine_supervisor_process.rs "
            + "(target/debug/deps/browser_vz_engine_supervisor_process-hash)\n"
        )
        self.assertEqual(
            shard.unsplit_names_from_list(text),
            {VZ_LOCK, VZ_SPAWN},
        )

    def test_shard_0_planned_runs_keep_vz_supervisor_names_in_one_command(self):
        names = [VZ_LOCK, VZ_SPAWN, VZ_SIBLING, "other::independent_1"]
        held = {VZ_LOCK, VZ_SPAWN, VZ_SIBLING}
        commands = shard.planned_runs(0, names, keep_together=held)
        harness = [command for command in commands if "--doc" not in command]
        together = [command for command in harness if VZ_LOCK in command]
        self.assertEqual(len(together), 1)
        exact = together[0][together[0].index("--exact") + 1 :]
        self.assertEqual(set(exact) & held, held)
        self.assertNotIn("other::independent_1", exact)
        shard1 = shard.planned_runs(1, names, keep_together=held)
        mixed = [command for command in shard1 if VZ_LOCK in command]
        self.assertEqual(len(mixed), 1)
        mixed_exact = mixed[0][mixed[0].index("--exact") + 1 :]
        self.assertIn("other::independent_1", mixed_exact)

    def test_vz_supervisor_keep_together_over_budget_fails(self):
        huge = "tests::" + ("x" * shard.ARGV_BUDGET)
        with self.assertRaises(shard.ShardSplitError) as caught:
            shard.harness_batches([huge, "other::independent_1"], keep_together={huge})
        self.assertIn("argument budget", str(caught.exception))

    def test_production_pins_keep_the_named_steps_on_one_shard(self):
        self.assertEqual(
            shard.assign("provider::engine_owner::tests::stock_ubuntu_apparmor_refuses_engine_start"),
            0,
        )
        for name in (
            "resource_bridge::tests::b4r_read_grant_on_localhost_write_is_refused_before_effect",
            "resource_bridge::tests::b4r_write_grant_on_localhost_read_is_refused",
            "resource_bridge::tests::b4r_webspace_write_required_right_is_unchanged_from_base",
        ):
            self.assertEqual(shard.assign(name), 1)

    def test_one_empty_shard_fails_when_two_or_more_exist(self):
        with self.assertRaises(shard.ShardSplitError) as caught:
            shard.assert_harness_union(["a", "b"], ["a", "b"], [])
        self.assertIn("every harness", str(caught.exception))

    def test_dropped_name_fails_the_union(self):
        names = [f"case_{index:03d}" for index in range(40)]
        left, right = shard.partition(names)
        shard.assert_harness_union(names, left, right)
        with self.assertRaises(shard.ShardSplitError) as caught:
            shard.assert_harness_union(names, left[1:], right)
        self.assertIn("missing", str(caught.exception))

    def test_name_in_both_shards_fails_the_union(self):
        names = [f"case_{index:03d}" for index in range(40)]
        left, right = shard.partition(names)
        with self.assertRaises(shard.ShardSplitError) as caught:
            shard.assert_harness_union(names, left + right[:1], right)
        self.assertIn("both shards", str(caught.exception))

    def test_substring_names_stay_distinct_exact_arguments(self):
        command = shard.harness_run_command(["alpha", "alpha_extra"])
        self.assertEqual(command[:6], ["cargo", "test", "--workspace", "--no-fail-fast", "--", "--exact"])
        self.assertEqual(command[6:], ["alpha", "alpha_extra"])
        self.assertNotIn("--exclude", command)
        self.assertNotIn("-p", command)
        self.assertNotIn("--package", command)

    def test_batches_cover_each_name_once_under_the_byte_budget(self):
        names = [f"n{index:02d}_" + ("x" * 4000) for index in range(40)]
        batches = shard.harness_batches(names)
        self.assertGreater(len(batches), 1)
        flat = [name for batch in batches for name in batch]
        self.assertEqual(sorted(flat), sorted(names))
        self.assertEqual(len(flat), len(set(flat)))
        for batch in batches:
            size = sum(len(name.encode("utf-8")) + 1 for name in batch)
            self.assertLessEqual(size, shard.ARGV_BUDGET)

    def test_shard_0_runs_doctests_and_shard_1_does_not(self):
        harness = ["alpha::one"]
        shard0 = shard.planned_runs(0, harness)
        shard1 = shard.planned_runs(1, harness)
        self.assertEqual(shard0[-1], shard.doc_run_command())
        self.assertTrue(all("--doc" not in command for command in shard1))
        self.assertTrue(all(command[2] == "--workspace" for command in shard0 + shard1))

    def test_full_list_command_is_workspace_list(self):
        self.assertEqual(
            shard.full_list_command(),
            ["cargo", "test", "--workspace", "--color", "never", "--", "--list"],
        )
        self.assertEqual(
            shard.doc_list_command()[:4],
            ["cargo", "test", "--workspace", "--doc"],
        )


class CaptureTests(unittest.TestCase):
    def test_write_lists_keeps_doc_headers_cargo_writes_on_stderr(self):
        names = [f"case_{index:03d}" for index in range(40)]
        docs = ["src/lib.rs - f (line 1)"]
        left, _right = shard.partition(names)
        payload = json.dumps({"harness": names, "docs": docs})
        base = [sys.executable, "-c", LIST_SHIM, payload]
        originals = (
            shard.full_list_command,
            shard.harness_list_command,
            shard.doc_list_command,
        )
        shard.full_list_command = lambda: [*base, "full"]
        shard.harness_list_command = lambda batch: [*base, "harness", *batch]
        shard.doc_list_command = lambda: [*base, "doc"]
        try:
            with tempfile.TemporaryDirectory() as tmp:
                list_dir = Path(tmp) / "elastos-lists"
                full_h, owned = shard.write_lists(0, list_dir)
                full_text = (list_dir / shard.FULL_NAME).read_text(encoding="utf-8")
                doc_text = (list_dir / shard.DOC_NAME).read_text(encoding="utf-8")
        finally:
            (
                shard.full_list_command,
                shard.harness_list_command,
                shard.doc_list_command,
            ) = originals
        self.assertEqual(full_h, names)
        self.assertEqual(owned, left)
        self.assertIn("Running unittests", full_text)
        self.assertIn("Doc-tests demo", full_text)
        self.assertIn("Doc-tests demo", doc_text)
        harness, parsed = shard.parse_cargo_list(doc_text)
        self.assertEqual(harness, [])
        self.assertEqual(parsed, docs)

    def test_capture_keeps_supervisor_names_when_stdout_flushes_first(self):
        vz = [VZ_LOCK, VZ_SPAWN]
        payload = json.dumps(
            {"harness": ["other::independent_1"], "docs": [], "vz": vz}
        )
        command = [sys.executable, "-c", REORDER_SHIM, payload, "full"]
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "full-list.txt"
            shard._capture(command, dest, append=False)
            text = dest.read_text(encoding="utf-8")
        self.assertEqual(shard.unsplit_names_from_list(text), set(vz))
        harness, docs = shard.parse_cargo_list(text)
        self.assertEqual(harness, ["other::independent_1", *vz])
        self.assertEqual(docs, [])
        self.assertLess(text.index("browser-vz-engine-supervisor.rs"), text.index(VZ_LOCK))

    def test_capture_keeps_doctest_rows_when_stdout_flushes_first(self):
        docs = ["src/lib.rs - f (line 1)"]
        payload = json.dumps(
            {"harness": ["other::independent_1"], "docs": docs, "vz": []}
        )
        command = [sys.executable, "-c", REORDER_SHIM, payload, "full"]
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "full-list.txt"
            shard._capture(command, dest, append=False)
            text = dest.read_text(encoding="utf-8")
        harness, parsed = shard.parse_cargo_list(text)
        self.assertEqual(harness, ["other::independent_1"])
        self.assertEqual(parsed, docs)
        self.assertLess(text.index("Doc-tests demo"), text.index(docs[0]))

    def test_capture_accepts_headers_already_merged_on_stdout(self):
        command = [
            sys.executable,
            "-c",
            "print('     Running unittests src/lib.rs (crate-hash)'); "
            "print('other::independent_1: test'); "
            "print('1 test, 0 benchmarks'); "
            "print('   Doc-tests demo'); "
            "print('src/lib.rs - f (line 1): test'); "
            "print('1 test, 0 benchmarks')",
        ]
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "full-list.txt"
            shard._capture(command, dest, append=False)
            text = dest.read_text(encoding="utf-8")
        harness, docs = shard.parse_cargo_list(text)
        self.assertEqual(harness, ["other::independent_1"])
        self.assertEqual(docs, ["src/lib.rs - f (line 1)"])

    def test_capture_refuses_list_stdout_without_matching_headers(self):
        command = [
            sys.executable,
            "-c",
            "print('orphan: test'); print('1 test, 0 benchmarks')",
        ]
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "list.txt"
            with self.assertRaises(shard.ShardSplitError) as caught:
                shard._capture(command, dest, append=False)
            self.assertIn("headers", str(caught.exception))
            self.assertIn("stdout", str(caught.exception))

    def test_write_lists_keeps_reordered_exact_batches_apart(self):
        names = [f"n{index:03d}_" + ("x" * 8000) for index in range(40)]
        docs = ["src/lib.rs - f (line 1)"]
        left, _right = shard.partition(names)
        self.assertGreater(len(shard.harness_batches(left)), 1)
        payload = json.dumps({"harness": names, "docs": docs, "vz": []})
        base = [sys.executable, "-c", REORDER_SHIM, payload]
        originals = (
            shard.full_list_command,
            shard.harness_list_command,
            shard.doc_list_command,
        )
        shard.full_list_command = lambda: [*base, "full"]
        shard.harness_list_command = lambda batch: [*base, "harness", *batch]
        shard.doc_list_command = lambda: [*base, "doc"]
        try:
            with tempfile.TemporaryDirectory() as tmp:
                list_dir = Path(tmp) / "elastos-lists"
                full_h, owned = shard.write_lists(0, list_dir)
                shard_text = (list_dir / shard.SHARD_NAME).read_text(encoding="utf-8")
        finally:
            (
                shard.full_list_command,
                shard.harness_list_command,
                shard.doc_list_command,
            ) = originals
        self.assertEqual(full_h, names)
        self.assertEqual(owned, left)
        harness, parsed = shard.parse_cargo_list(shard_text)
        self.assertEqual(sorted(harness), sorted(left))
        self.assertEqual(parsed, [])

    def test_capture_keeps_a_failing_commands_stderr_in_the_list_file(self):
        fail = [
            sys.executable,
            "-c",
            "import sys; sys.stderr.write('rustc failed\\n'); sys.exit(1)",
        ]
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "list.txt"
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                with self.assertRaises(shard.ShardSplitError) as caught:
                    shard._capture(fail, dest, append=False)
            self.assertIn("exited 1", str(caught.exception))
            self.assertIn("rustc failed\n", dest.read_text(encoding="utf-8"))
            self.assertIn("rustc failed\n", stderr.getvalue())

            dest.write_text("already listed\n", encoding="utf-8")
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                with self.assertRaises(shard.ShardSplitError):
                    shard._capture(fail, dest, append=True)
            saved = dest.read_text(encoding="utf-8")
            self.assertTrue(saved.startswith("already listed\n"))
            self.assertIn("rustc failed\n", saved)
            shown = stderr.getvalue()
            self.assertIn("rustc failed\n", shown)
            self.assertNotIn("already listed", shown)


class UnionFileTests(unittest.TestCase):
    def setUp(self):
        self.names = [f"case_{index:03d}" for index in range(40)]
        self.docs = ["src/lib.rs - f (line 1)"]
        self.left, self.right = shard.partition(self.names)
        self.full = listed(self.names, self.docs)

    def write_tree(self, root: Path, left, right, docs0, docs1, full0=None, full1=None):
        for index, harness, docs in ((0, left, docs0), (1, right, docs1)):
            directory = root / f"{shard.ARTIFACT}-{index}"
            directory.mkdir()
            chosen = self.full if (full0, full1)[index] is None else (full0, full1)[index]
            (directory / shard.FULL_NAME).write_text(chosen, encoding="utf-8")
            (directory / shard.SHARD_NAME).write_text(listed(harness, ()), encoding="utf-8")
            if index == 0:
                doc_text = listed([], docs)
            else:
                doc_text = "shard 1 runs no doctests\n" if not docs else listed([], docs)
            (directory / shard.DOC_NAME).write_text(doc_text, encoding="utf-8")

    def test_matching_lists_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.write_tree(root, self.left, self.right, self.docs, [])
            shard.check_union(root)

    def test_vz_supervisor_unit_lists_stay_on_shard_0(self):
        vz = [VZ_LOCK, VZ_SPAWN, VZ_SIBLING, VZ_LINUX]
        extra = [f"case_{index:03d}" for index in range(40)]
        names = extra + vz
        full = listed(extra) + listed_vz(vz, self.docs)
        unsplit = set(vz)
        left, right = shard.partition(names, unsplit=unsplit)
        self.assertTrue(unsplit <= set(left))
        self.assertFalse(unsplit & set(right))
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for index, harness, docs in ((0, left, self.docs), (1, right, [])):
                directory = root / f"{shard.ARTIFACT}-{index}"
                directory.mkdir()
                (directory / shard.FULL_NAME).write_text(full, encoding="utf-8")
                (directory / shard.SHARD_NAME).write_text(listed(harness, ()), encoding="utf-8")
                if index == 0:
                    doc_text = listed([], docs)
                else:
                    doc_text = "shard 1 runs no doctests\n"
                (directory / shard.DOC_NAME).write_text(doc_text, encoding="utf-8")
            shard.check_union(root)
            shard.verify_shard_lists(
                0,
                full,
                listed(left, ()),
                listed([], self.docs),
            )

    def test_supervisor_unit_without_unsplit_names_fails_closed(self):
        extra = [f"case_{index:03d}" for index in range(40)]
        full = listed(extra) + VZ_UNIT + "\n0 tests, 0 benchmarks\n" + listed([], self.docs)
        self.assertIn("browser-vz-engine-supervisor.rs", full)
        self.assertEqual(shard.unsplit_names_from_list(full), set())
        left, right = shard.partition(extra)
        with self.assertRaises(shard.ShardSplitError) as caught:
            shard.verify_shard_lists(0, full, listed(left, ()), listed([], self.docs))
        self.assertIn("browser-vz-engine-supervisor tests were not listed", str(caught.exception))
        with self.assertRaises(shard.ShardSplitError) as caught:
            shard.verify_shard_lists(
                1, full, listed(right, ()), "shard 1 runs no doctests\n"
            )
        self.assertIn("browser-vz-engine-supervisor tests were not listed", str(caught.exception))

    def test_shard_0_list_missing_a_vz_supervisor_name_fails(self):
        vz = [VZ_LOCK, VZ_SPAWN, VZ_SIBLING, VZ_LINUX]
        extra = [f"case_{index:03d}" for index in range(40)]
        names = extra + vz
        full = listed(extra) + listed_vz(vz, self.docs)
        unsplit = set(vz)
        left, _right = shard.partition(names, unsplit=unsplit)
        dropped = [name for name in left if name != VZ_LOCK]
        with self.assertRaises(shard.ShardSplitError) as caught:
            shard.verify_shard_lists(
                0,
                full,
                listed(dropped, ()),
                listed([], self.docs),
            )
        self.assertIn("must stay on shard 0", str(caught.exception))
        self.assertIn(VZ_LOCK, str(caught.exception))

    def test_shard_1_listing_a_vz_supervisor_name_fails(self):
        vz = [VZ_LOCK, VZ_SPAWN, VZ_SIBLING, VZ_LINUX]
        extra = [f"case_{index:03d}" for index in range(40)]
        names = extra + vz
        full = listed(extra) + listed_vz(vz, self.docs)
        unsplit = set(vz)
        left, right = shard.partition(names, unsplit=unsplit)
        moved = right + [VZ_LOCK]
        with self.assertRaises(shard.ShardSplitError) as caught:
            shard.verify_shard_lists(
                1,
                full,
                listed(moved, ()),
                "shard 1 runs no doctests\n",
            )
        message = str(caught.exception)
        self.assertIn("browser-vz-engine-supervisor", message)
        self.assertIn(VZ_LOCK, left)
        self.assertNotIn(VZ_LOCK, right)

    def test_a_dropped_harness_name_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.write_tree(root, self.left[1:], self.right, self.docs, [])
            with self.assertRaises(shard.ShardSplitError) as caught:
                shard.check_union(root)
            self.assertIn("differs", str(caught.exception))

    def test_a_dropped_doctest_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.write_tree(root, self.left, self.right, [], [])
            with self.assertRaises(shard.ShardSplitError) as caught:
                shard.check_union(root)
            self.assertIn("doctest", str(caught.exception))

    def test_shard_1_doctest_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.write_tree(root, self.left, self.right, self.docs, self.docs)
            with self.assertRaises(shard.ShardSplitError) as caught:
                shard.check_union(root)
            self.assertIn("shard 1", str(caught.exception))

    def test_show_missing_list_file_raises_shard_split_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            try:
                shard.show(0, root)
            except FileNotFoundError as error:
                self.fail(f"missing list escaped as FileNotFoundError: {error}")
            except shard.ShardSplitError as error:
                message = str(error)
            else:
                self.fail("show returned")
            self.assertIn(f"{root.name} is missing", message)
            self.assertIn(shard.FULL_NAME, message)
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                code = shard.main(["show", "--shard", "0", "--list-dir", str(root)])
            self.assertEqual(code, 1)
            self.assertIn("::error::ci-test-elastos-shard:", stderr.getvalue())
            self.assertNotIn("Traceback", stderr.getvalue())


class WorkflowTests(unittest.TestCase):
    def test_ci_keeps_test_elastos_as_the_aggregator(self):
        text = WORKFLOW.read_text(encoding="utf-8")
        shard_job = text.split("\n  test-elastos-shard:\n", 1)[1].split("\n  test-elastos:\n", 1)[0]
        aggregator = text.split("\n  test-elastos:\n", 1)[1].split("\n  test-capsules:\n", 1)[0]
        self.assertIn('shard: ["0", "1"]\n', shard_job)
        self.assertIn("fail-fast: false\n", shard_job)
        self.assertIn('name: test-elastos-shard (${{ matrix.shard }})\n', shard_job)
        self.assertIn("elastos-mq", shard_job)
        self.assertNotIn("elastos-mq", aggregator)
        self.assertNotIn("self-hosted", aggregator)
        self.assertIn("runs-on: ubuntu-24.04\n", aggregator)
        self.assertIn("needs: test-elastos-shard\n", aggregator)
        self.assertIn("name: test-elastos\n", aggregator)
        self.assertIn("!cancelled()", aggregator)
        self.assertIn(
            'python3 -I ../scripts/ci-test-elastos-shard.py run --shard "${{ matrix.shard }}"',
            shard_job,
        )
        self.assertIn("python3 -I scripts/ci-test-elastos-shard.py check-union", aggregator)
        self.assertIn(
            'test "${{ needs.test-elastos-shard.result }}" = success',
            aggregator,
        )
        self.assertIn("name: test-elastos-list-${{ matrix.shard }}\n", shard_job)
        self.assertIn("if: matrix.shard == '0'\n", shard_job)
        self.assertIn("if: matrix.shard == '1'\n", shard_job)
        proto = shard_job.split("name: cargo test with prototype-agents\n", 1)[1].split("\n      - ", 1)[0]
        custody = shard_job.split("name: cargo test custody without product-bundle\n", 1)[1].split("\n      - ", 1)[0]
        guest = shard_job.split("name: Agent Host real guest and joined planner rows\n", 1)[1].split("\n      - ", 1)[0]
        b4r = shard_job.split("name: B4-R named localhost decision tests\n", 1)[1].split("\n      - ", 1)[0]
        browser = shard_job.split("name: gateway content sandbox browser regression\n", 1)[1].split("\n      - ", 1)[0]
        self.assertIn("if: matrix.shard == '0'\n", proto)
        self.assertIn("if: matrix.shard == '0'\n", guest)
        self.assertIn("if: matrix.shard == '1'\n", custody)
        self.assertIn("if: matrix.shard == '1'\n", b4r)
        self.assertIn("if: matrix.shard == '1'\n", browser)
        apparmor = shard_job.split("name: prove stock Ubuntu AppArmor refusal then allow confined engine tests\n", 1)[1]
        apparmor = apparmor.split("\n      - ", 1)[0]
        self.assertLess(
            apparmor.index('if [ "${{ matrix.shard }}" = 0 ]; then'),
            apparmor.index("stock_ubuntu_apparmor_refuses_engine_start"),
        )
        self.assertLess(
            apparmor.index("stock_ubuntu_apparmor_refuses_engine_start"),
            apparmor.index("sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0"),
        )

    def test_upload_overwrites_the_shard_list_artifact_on_rerun(self):
        text = WORKFLOW.read_text(encoding="utf-8")
        shard_job = text.split("\n  test-elastos-shard:\n", 1)[1].split("\n  test-elastos:\n", 1)[0]
        upload = shard_job.split("\n      - name: upload workspace test lists\n", 1)[1]
        self.assertTrue(upload.startswith("        if: always()\n"), upload.splitlines()[0])
        self.assertIn("actions/upload-artifact@", upload)
        self.assertIn("\n          overwrite: true\n", upload)
        self.assertLess(
            upload.index("\n        with:\n"),
            upload.index("\n          overwrite: true\n"),
        )
        self.assertIn("name: test-elastos-list-${{ matrix.shard }}\n", upload)

    def test_studio_readme_names_the_shard_job_on_elastos_mq(self):
        readme = (Path(__file__).resolve().parents[1] / "ops/studio-runner/README.md").read_text(
            encoding="utf-8"
        )
        self.assertNotIn("`test-elastos`", readme)
        self.assertIn("CI's `test-elastos-shard` job runs on our own Mac Studio", readme)
        self.assertIn(
            "`test-elastos-shard` asks for `[self-hosted, linux, arm64, elastos-mq]`",
            readme,
        )


if __name__ == "__main__":
    unittest.main()
