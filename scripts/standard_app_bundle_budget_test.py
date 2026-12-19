#!/usr/bin/env python3
"""Failing-first proofs for the PERF-1 standard app bundle budget helper."""

from __future__ import annotations

import json
import os
import pathlib
import shutil
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import standard_app_bundle_budget as budget  # noqa: E402


class StandardAppBundleBudgetTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.mkdtemp(prefix="standard-app-bundle-budget-")
        self.root = pathlib.Path(self.temp)
        (self.root / "elastos").mkdir()
        shutil.copy(
            ROOT / "elastos" / "perf-budgets.json",
            self.root / "elastos" / "perf-budgets.json",
        )
        self.capsule = self.root / "capsules" / "documents"
        self.capsule.mkdir(parents=True)
        shutil.copy(ROOT / "capsules" / "documents" / "capsule.json", self.capsule / "capsule.json")
        icons = self.capsule / "icons"
        icons.mkdir()
        for size in (32, 64, 128, 256):
            shutil.copy(
                ROOT / "capsules" / "documents" / "icons" / f"icon-{size}.png",
                icons / f"icon-{size}.png",
            )

    def tearDown(self) -> None:
        shutil.rmtree(self.temp, ignore_errors=True)

    def test_build_component_capsule_refuses_standard_app_over_2_mib(self) -> None:
        entry = self.capsule / "documents.component.wasm"
        entry.write_bytes(b"\0" * (2 * 1024 * 1024 + 1))
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(self.capsule, self.root, entry)
        self.assertIn("2 MiB", str(raised.exception))

    def test_build_component_capsule_refuses_cumulative_standard_app_over_2_mib(self) -> None:
        manifest_path = self.capsule / "capsule.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        self.assertEqual(manifest["role"], "viewer")
        limit = 2 * 1024 * 1024
        manifest_bytes = manifest_path.stat().st_size
        icon_bytes = sum(
            (self.capsule / manifest["icon"] / f"icon-{size}.png").stat().st_size
            for size in (32, 64, 128, 256)
        )
        component_bytes = limit - manifest_bytes - icon_bytes + 1
        self.assertGreater(component_bytes, 0)
        self.assertLess(component_bytes, limit)
        self.assertGreater(manifest_bytes + component_bytes + icon_bytes, limit)
        entry = self.capsule / manifest["entrypoint"]
        entry.write_bytes(b"\0" * component_bytes)
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(self.capsule, self.root, entry)
        self.assertIn("2 MiB", str(raised.exception))

    def test_build_component_capsule_refuses_symlinked_entrypoint(self) -> None:
        target = self.capsule / "outside.wasm"
        target.write_bytes(b"ok")
        entry = self.capsule / "documents.component.wasm"
        os.symlink(target, entry)
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(self.capsule, self.root, entry)
        self.assertIn("must not be a symlink", str(raised.exception))

    def test_build_component_capsule_accepts_budget_fit(self) -> None:
        entry = self.capsule / "documents.component.wasm"
        entry.write_bytes(b"ok")
        budget.check_capsule(self.capsule, self.root, entry)

    def test_build_component_capsule_accepts_out_of_tree_entrypoint(self) -> None:
        out_dir = self.root / "component-out"
        out_dir.mkdir()
        entry = out_dir / "documents.component.wasm"
        entry.write_bytes(b"ok")
        budget.check_capsule(self.capsule, self.root, entry, out_dir)

    def test_build_component_capsule_refuses_non_string_icon(self) -> None:
        manifest_path = self.capsule / "capsule.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        manifest["icon"] = ["icons"]
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        entry = self.capsule / "documents.component.wasm"
        entry.write_bytes(b"ok")
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(self.capsule, self.root, entry)
        self.assertIn("icon must be a string", str(raised.exception))


if __name__ == "__main__":
    unittest.main()
