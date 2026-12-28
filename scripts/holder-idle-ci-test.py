#!/usr/bin/env python3
"""Exercise both holder censuses with provider-owned process groups."""

import ast
import errno
import importlib.util
import json
import sys
from pathlib import Path
from types import SimpleNamespace
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True


def load(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


observer = load("observer", "update-hop-compare.py")
fixture = load("fixture", "holder-canary-fixture.py")
idle = load("idle", "holder-idle-ci.py")


class ProviderCensusTests(unittest.TestCase):
    def matchers(self):
        yield "idle", lambda: idle.provider_identity(observer, fixture, SimpleNamespace(pid=100), Path("/fixture/provider"))
        # Execute the workflow's actual matcher without starting its CI journey.
        workflow = Path(__file__).resolve().parents[1] / ".github/workflows/canary-holder-linux.yml"
        lines = workflow.read_text().splitlines()
        start = next(i for i, line in enumerate(lines) if line.strip() == "def provider_identity(host, provider):")
        end = next(i for i in range(start + 1, len(lines)) if lines[i].startswith("          def "))
        source = "\n".join(line[10:] for line in lines[start:end])
        namespace = {"observer": observer, "holder_fixture": fixture, "child_identity": lambda pid: {"pid": pid}}
        exec(compile(ast.parse(source), str(workflow), "exec"), namespace)
        yield "canary", lambda: namespace["provider_identity"](SimpleNamespace(pid=100), Path("/fixture/provider"))

    def rows(self):
        return [{"pid": 101, "parent": 100, "group": 101, "command": "/fixture/provider"},
                {"pid": 102, "parent": 101, "group": 102, "command": "/fixture/helper"},
                {"pid": 201, "parent": 1, "group": 100, "command": "/fixture/provider"}]

    def test_each_matcher_selects_owned_provider_and_excludes_unrelated(self):
        for name, match in self.matchers():
            for descendant in (False, True):
                rows = self.rows()
                if descendant:
                    rows[0]["parent"], rows[1]["parent"] = 102, 100
                with self.subTest(matcher=name, descendant=descendant), \
                     patch.object(observer, "cli_census", return_value=rows), \
                     patch.object(fixture.os, "readlink", side_effect=FileNotFoundError(errno.ENOENT, "gone")), \
                     patch.object(idle, "identity", side_effect=lambda pid: {"pid": pid}):
                    self.assertEqual(match(), {"pid": 101})

    def test_each_matcher_keeps_exact_single_generation_assertion(self):
        for name, match in self.matchers():
            for count in (0, 2):
                rows = self.rows()[2:]
                rows += [{"pid": 101 + i, "parent": 100, "group": 101 + i,
                          "command": "/fixture/provider"} for i in range(count)]
                with self.subTest(matcher=name, count=count), patch.object(observer, "cli_census", return_value=rows):
                    with self.assertRaisesRegex(AssertionError, "exact single native provider generation required"):
                        match()


class IdleRecordTests(unittest.TestCase):
    def test_only_the_record_of_this_provider_role_and_limit_counts(self):
        good = {"provider_pid": 101, "runtime_host_role": "user", "idle_stop_after_seconds": 600, "idle_stop_attempts": 2}
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp)
            read = lambda: fixture.idle_stop_attempts(data, {"pid": 101}, "user", 600)
            with self.assertRaises(FileNotFoundError):
                read()
            (data / "ipfs-coord").mkdir()
            path = data / "ipfs-coord/idle.json"
            path.write_text(json.dumps(good))
            self.assertEqual(read(), 2)
            for change in ({"provider_pid": 102}, {"runtime_host_role": "gateway"}, {"idle_stop_after_seconds": None},
                           {"idle_stop_after_seconds": 2}, {"idle_stop_attempts": True}, {"idle_stop_attempts": None}, {"path": "/home"}):
                path.write_text(json.dumps({**good, **change}))
                with self.subTest(change=change), self.assertRaises(AssertionError):
                    read()

    def test_no_check_looks_for_a_helpers_words_in_homes_output(self):
        # On Linux Home hands them to nobody: looking for them is red for ever, or green for nothing.
        # The one text read here is that of a command which starts no helper.
        scripts = Path(__file__).resolve().parent
        lines = (scripts.parent / ".github/workflows/canary-holder-linux.yml").read_text().splitlines()
        first = next(i for i, line in enumerate(lines) if line.strip() == "python3 - <<'PY'") + 1
        last = next(i for i in range(first, len(lines)) if lines[i].strip() == "PY")
        for source, expected in (("\n".join(line[10:] for line in lines[first:last]), []),
                                 ((scripts / "holder-idle-ci.py").read_text(),
                                  ["processes.text('always-on-fetched-version', 'stderr')"])):
            read = [ast.unparse(node) for node in ast.walk(ast.parse(source)) if isinstance(node, ast.Call)
                    and isinstance(node.func, ast.Attribute) and node.func.attr == "text" and len(node.args) + len(node.keywords) > 1]
            self.assertEqual(read, expected)


class ProviderRegistrationTests(unittest.TestCase):
    def test_the_workflow_uses_only_what_the_shared_tool_has(self):
        scripts = Path(__file__).resolve().parent
        lines = (scripts.parent / ".github/workflows/canary-holder-linux.yml").read_text().splitlines()
        first = next(i for i, line in enumerate(lines) if line.strip() == "python3 - <<'PY'") + 1
        last = next(i for i in range(first, len(lines)) if lines[i].strip() == "PY")
        tool = observer.CliProcesses(Path("/unused"))
        for source in ("\n".join(line[10:] for line in lines[first:last]), (scripts / "holder-idle-ci.py").read_text()):
            used = {node.attr for node in ast.walk(ast.parse(source)) if isinstance(node, ast.Attribute)
                    and isinstance(node.value, ast.Name) and node.value.id == "processes"}
            self.assertTrue(used)
            self.assertEqual({name for name in used if not hasattr(tool, name)}, set())

    def test_every_ready_host_registers_providers_for_dead_host_cleanup(self):
        scripts = Path(__file__).resolve().parent
        workflow = scripts.parent / ".github/workflows/canary-holder-linux.yml"
        lines = workflow.read_text().splitlines()
        first = next(i for i, line in enumerate(lines) if line.strip() == "python3 - <<'PY'") + 1
        last = next(i for i in range(first, len(lines)) if lines[i].strip() == "PY")
        sources = [(scripts / "update-hop-compare.py", (scripts / "update-hop-compare.py").read_text(),
                    ['host_identity["pid"]', 'child["pid"]', 'published_host["pid"]', 'host["pid"]', 'host.pid',
                     'home.pid', 'home.pid']),  # the contact's Home: when it is ready and before it stops
                   (scripts / "holder-idle-ci.py", (scripts / "holder-idle-ci.py").read_text(),
                    ['holder.pid', 'consumer.pid']),
                   (workflow, "\n".join(line[10:] for line in lines[first:last]),
                    ['holder.pid', 'consumer.pid', 'gateway.pid'])]
        for path, source, expected in sources:
            calls = [node for node in ast.walk(ast.parse(source)) if isinstance(node, ast.Call)
                     and isinstance(node.func, ast.Attribute) and node.func.attr == "observe_providers"]
            self.assertCountEqual([ast.dump(node.args[0]) for node in calls],
                                  [ast.dump(ast.parse(value, mode="eval").body) for value in expected])
            for call in calls:
                with self.subTest(script=path.name, host=ast.unparse(call.args[0])):
                    # Execute the actual registration expression, then lose the
                    # host and all ancestry before cleanup sees its fd-exec child.
                    manager = observer.CliProcesses(Path("/unused"))
                    rows = [{"pid": 101, "parent": 100, "group": 101, "command": "/proc/self/fd/9"}]
                    identities = {100: {"start": "host", "group": 100},
                                  101: {"start": "provider", "group": 101}}
                    class Host(dict):
                        pid = 100
                    host = Host(pid=100)
                    namespace = {"processes": manager, "holder": host, "consumer": host, "child": host,
                                 "gateway": host, "host": host, "host_identity": host, "published_host": host, "home": host}
                    def kill(pid, sig):
                        rows.clear()
                    with patch.object(observer, "cli_census", side_effect=lambda: list(rows)), \
                         patch.object(observer, "cli_process_identity", side_effect=identities.get), \
                         patch.object(observer.os, "killpg") as groups, \
                         patch.object(observer.os, "kill", side_effect=kill), \
                         patch.object(observer.time, "sleep"):
                        exec(compile(ast.Expression(call), str(path), "eval"), namespace)
                        self.assertEqual(manager.providers, {101: "provider"})
                        del identities[100]
                        rows[0]["parent"] = 1
                        result = manager.cleanup()
                    self.assertFalse(result["errors"])
                    self.assertEqual(result["remaining_pids"], [])
                    groups.assert_called_once_with(101, observer.signal.SIGTERM)


class HolderIdleResultTests(unittest.TestCase):
    def test_result_payload_json_serializes_with_native_provider_identity(self):
        # The CI finally-block writes json.dumps(result, indent=2); the native
        # provider identity must be the recorded dict, never the census function.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data = root / "data"
            (data / "bin").mkdir(parents=True)
            runtime = root / "elastos"
            runtime.write_bytes(b"runtime")
            (data / "bin/ipfs-provider").write_bytes(b"provider")
            (data / "bin/kubo").write_bytes(b"kubo")
            (data / "components.json").write_text("{}")
            fetched = root / "carrier-fetched-elastos"
            fetched.write_bytes(b"carrier payload")
            holder, native, kubo = {"pid": 34000}, {"pid": 34001}, {"pid": 34002}
            payload = idle.result_payload(fetched, runtime, data, "bafyrelease", "2.0.1",
                                          1.25, 665.0, "before", "after", holder, native, kubo)
            (root / "holder-always-on.json").write_text(json.dumps(payload, indent=2) + "\n")
            self.assertEqual(payload["provider"], native)
            self.assertEqual(payload["holder"], holder)
            self.assertEqual(payload["kubo"], kubo)
            self.assertEqual(payload["carrier_read"]["size"], fetched.stat().st_size)
            self.assertTrue(payload["passed"])


if __name__ == "__main__":
    unittest.main()
