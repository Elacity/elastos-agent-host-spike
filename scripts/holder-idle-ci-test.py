#!/usr/bin/env python3
"""Exercise both holder censuses with provider-owned process groups."""

import ast
import errno
import importlib.util
import json
from pathlib import Path
from types import SimpleNamespace
import tempfile
import unittest
from unittest.mock import patch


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
