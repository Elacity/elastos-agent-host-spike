#!/usr/bin/env python3
"""The elastos workspace shard split: fixture lists, and the CI job that runs them.

No cargo test of the workspace. The falsifier drops one name from a shard list
and checks that the union check fails.
"""
from __future__ import annotations

import hashlib
import importlib.util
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


if __name__ == "__main__":
    unittest.main()
