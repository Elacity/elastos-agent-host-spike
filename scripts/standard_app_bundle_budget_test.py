#!/usr/bin/env python3
"""Failing-first proofs for the PERF-1 standard app bundle budget helper."""

from __future__ import annotations

import hashlib
import io
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import standard_app_bundle_budget as budget  # noqa: E402

HAS_POSIX_BASH = os.name != "nt" and pathlib.Path("/bin/bash").is_file()
HAS_MKFIFO = hasattr(os, "mkfifo")
PYTHON_BIN = sys.executable


def can_create_symlinks() -> bool:
    probe = pathlib.Path(tempfile.mkdtemp(prefix="symlink-probe-"))
    try:
        target = probe / "target"
        target.write_text("x", encoding="utf-8")
        link = probe / "link"
        os.symlink(target, link)
        return True
    except OSError:
        return False
    finally:
        shutil.rmtree(probe, ignore_errors=True)


HAS_SYMLINKS = can_create_symlinks()
FOUR_KEY_BUDGET = {
    "capsule_cold_start_ms": 500,
    "confined_worker_rss_overhead_mib": 24,
    "standard_app_bundle_mib": 2,
    "home_idle_ram_mib": 250,
}


class StandardAppBundleBudgetTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.mkdtemp(prefix="standard-app-bundle-budget-")
        self.root = pathlib.Path(self.temp)
        (self.root / "elastos").mkdir()
        shutil.copy(
            ROOT / "elastos" / "perf-budgets.json",
            self.root / "elastos" / "perf-budgets.json",
        )
        (self.root / "elastos" / "wit").mkdir()
        (self.root / "elastos" / "wit-bus-v2").mkdir()
        shutil.copy(
            ROOT / "elastos" / "wit" / "elastos-bus-v1.wit",
            self.root / "elastos" / "wit" / "elastos-bus-v1.wit",
        )
        shutil.copy(
            ROOT / "elastos" / "wit-bus-v2" / "elastos-bus-v2.wit",
            self.root / "elastos" / "wit-bus-v2" / "elastos-bus-v2.wit",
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
        self._require_symlinks()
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

    def test_refuses_role_app_over_2_mib_and_accepts_exact_boundary(self) -> None:
        manifest_path = self.capsule / "capsule.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        manifest["role"] = "app"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        limit = 2 * 1024 * 1024
        manifest_bytes = manifest_path.stat().st_size
        icon_bytes = sum(
            (self.capsule / manifest["icon"] / f"icon-{size}.png").stat().st_size
            for size in (32, 64, 128, 256)
        )
        exact_component = limit - manifest_bytes - icon_bytes
        entry = self.capsule / manifest["entrypoint"]
        entry.write_bytes(b"\0" * exact_component)
        budget.check_capsule(self.capsule, self.root, entry)
        entry.write_bytes(b"\0" * (exact_component + 1))
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(self.capsule, self.root, entry)
        self.assertIn("2 MiB", str(raised.exception))

    def test_accepts_exact_2_mib_boundary_for_viewer(self) -> None:
        manifest_path = self.capsule / "capsule.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        self.assertEqual(manifest["role"], "viewer")
        limit = 2 * 1024 * 1024
        manifest_bytes = manifest_path.stat().st_size
        icon_bytes = sum(
            (self.capsule / manifest["icon"] / f"icon-{size}.png").stat().st_size
            for size in (32, 64, 128, 256)
        )
        entry = self.capsule / manifest["entrypoint"]
        entry.write_bytes(b"\0" * (limit - manifest_bytes - icon_bytes))
        budget.check_capsule(self.capsule, self.root, entry)

    def test_load_budget_and_manifest_refuse_invalid_zero_bool_non_object(self) -> None:
        budget_path = self.root / "elastos" / "perf-budgets.json"
        for payload in (
            "{",
            "null",
            "[]",
            "{}",
            json.dumps({"standard_app_bundle_mib": 0}),
            json.dumps({"standard_app_bundle_mib": -1}),
            json.dumps({"standard_app_bundle_mib": True}),
            json.dumps({"standard_app_bundle_mib": 2.5}),
            json.dumps({"standard_app_bundle_mib": "2"}),
        ):
            budget_path.write_text(payload, encoding="utf-8")
            with self.assertRaises(SystemExit):
                budget.load_budget(self.root)
        over = dict(FOUR_KEY_BUDGET)
        over["standard_app_bundle_mib"] = 65
        budget_path.write_text(json.dumps(over), encoding="utf-8")
        with self.assertRaises(SystemExit) as raised:
            budget.load_budget(self.root)
        self.assertIn("exceeds bundle walk byte budget", str(raised.exception))
        overflow = dict(FOUR_KEY_BUDGET)
        overflow["standard_app_bundle_mib"] = (1 << 64) - 1
        budget_path.write_text(json.dumps(overflow), encoding="utf-8")
        with self.assertRaises(SystemExit) as raised:
            budget.load_budget(self.root)
        self.assertIn("overflows a byte budget", str(raised.exception))
        at_cap = dict(FOUR_KEY_BUDGET)
        at_cap["standard_app_bundle_mib"] = 64
        budget_path.write_text(json.dumps(at_cap), encoding="utf-8")
        self.assertEqual(budget.load_budget(self.root), (64, 64 * 1024 * 1024))
        for payload in (
            '{"capsule_cold_start_ms":500,"confined_worker_rss_overhead_mib":24,'
            '"standard_app_bundle_mib":2.9999999999999999999,"home_idle_ram_mib":250}',
            '{"capsule_cold_start_ms":500,"confined_worker_rss_overhead_mib":24,'
            '"standard_app_bundle_mib":2.0,"home_idle_ram_mib":250}',
            '{"capsule_cold_start_ms":500,"confined_worker_rss_overhead_mib":24,'
            '"standard_app_bundle_mib":2e0,"home_idle_ram_mib":250}',
            '{"capsule_cold_start_ms":500,"confined_worker_rss_overhead_mib":24,'
            '"standard_app_bundle_mib":2,"home_idle_ram_mib":NaN}',
            '{"capsule_cold_start_ms":500,"confined_worker_rss_overhead_mib":24,'
            '"standard_app_bundle_mib":2,"home_idle_ram_mib":Infinity}',
        ):
            budget_path.write_text(payload, encoding="utf-8")
            with self.assertRaises(SystemExit) as raised:
                budget.load_budget(self.root)
            message = str(raised.exception)
            if "NaN" in payload or "Infinity" in payload:
                self.assertIn("invalid JSON constant", message, payload)
            else:
                self.assertIn("JSON numbers must be integers", message, payload)
        budget_path.write_text(
            (ROOT / "elastos" / "perf-budgets.json").read_text(encoding="utf-8"),
            encoding="utf-8",
        )
        self.assertEqual(budget.load_budget(self.root), (2, 2 * 1024 * 1024))
        budget_path.unlink()
        with self.assertRaises(SystemExit):
            budget.load_budget(self.root)

        shutil.copy(ROOT / "elastos" / "perf-budgets.json", budget_path)
        manifest_path = self.capsule / "capsule.json"
        for bad_manifest in ("{", "[]"):
            manifest_path.write_text(bad_manifest, encoding="utf-8")
            with self.assertRaises(SystemExit):
                budget.check_capsule(self.capsule, self.root)

    def test_refuses_in_capsule_directory_symlinks(self) -> None:
        self._require_symlinks()
        manifest_path = self.capsule / "capsule.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        manifest["entrypoint"] = "nested/documents.component.wasm"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        real_nested = self.capsule / "real_nested"
        real_nested.mkdir()
        (real_nested / "documents.component.wasm").write_bytes(b"ok")
        os.symlink(real_nested, self.capsule / "nested", target_is_directory=True)
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(
                self.capsule, self.root, self.capsule / "nested" / "documents.component.wasm"
            )
        self.assertIn("must not be a symlink", str(raised.exception))

        # Replace symlinked nested with a real dir, then symlink icons inside the capsule.
        (self.capsule / "nested").unlink()
        real_nested.rename(self.capsule / "nested")
        budget.check_capsule(
            self.capsule, self.root, self.capsule / "nested" / "documents.component.wasm"
        )
        real_icons = self.capsule / "real_icons"
        (self.capsule / "icons").rename(real_icons)
        os.symlink(real_icons, self.capsule / "icons", target_is_directory=True)
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(
                self.capsule, self.root, self.capsule / "nested" / "documents.component.wasm"
            )
        self.assertIn("must not be a symlink", str(raised.exception))

    def test_icon_trimming_and_path_segment_validation(self) -> None:
        entry = self.capsule / "documents.component.wasm"
        entry.write_bytes(b"ok")
        manifest_path = self.capsule / "capsule.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))

        # Trimmed icon and ordinary spaces in directory name must still pass.
        manifest["icon"] = "  icons  "
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        budget.check_capsule(self.capsule, self.root, entry)

        spaced = self.capsule / "my icons"
        shutil.copytree(self.capsule / "icons", spaced)
        manifest["icon"] = "my icons"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        budget.check_capsule(self.capsule, self.root, entry)

        for good_icon in ("icons", "icons/", "./icons", "icons/."):
            manifest["icon"] = good_icon
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            budget.check_capsule(self.capsule, self.root, entry)

        for bad_icon in ("", "   ", ".", "..", "../icons", "/abs", "icons\\..\\x", "icons//x", "icons?"):
            manifest["icon"] = bad_icon
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            with self.assertRaises(SystemExit):
                budget.check_capsule(self.capsule, self.root, entry)
        manifest["icon"] = "ICONS"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        mixed_icons = self.capsule / "ICONS"
        try:
            same_dir = os.path.samefile(mixed_icons, self.capsule / "icons")
        except OSError:
            same_dir = False
        if same_dir:
            budget.check_capsule(self.capsule, self.root, entry)
        else:
            with self.assertRaises(SystemExit):
                budget.check_capsule(self.capsule, self.root, entry)

        # Closed ASCII grammar: U+FEFF is refused even when that directory exists.
        manifest["icon"] = "\uFEFFicons"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(self.capsule, self.root, entry)
        self.assertIn("whitespace, control, or non-ASCII", str(raised.exception))
        bom_icons = self.capsule / "\uFEFFicons"
        shutil.copytree(self.capsule / "icons", bom_icons)
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(self.capsule, self.root, entry)
        self.assertIn("whitespace, control, or non-ASCII", str(raised.exception))
        shutil.rmtree(bom_icons)

        manifest["icon"] = "icons"
        manifest["entrypoint"] = "./documents.component.wasm"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        budget.check_capsule(self.capsule, self.root)
        for bad_entry in (
            "nested/../documents.component.wasm",
            "../documents.component.wasm",
            "documents.component.wasm?",
            "documents.component.wasm#",
        ):
            manifest["entrypoint"] = bad_entry
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            with self.assertRaises(SystemExit):
                budget.check_capsule(self.capsule, self.root)

    def test_refuses_backslash_in_declared_bundle_paths(self) -> None:
        entry = self.capsule / "documents.component.wasm"
        entry.write_bytes(b"ok")
        manifest_path = self.capsule / "capsule.json"
        original = json.loads(manifest_path.read_text(encoding="utf-8"))
        budget.check_capsule(self.capsule, self.root, entry)

        for field, value in (
            ("icon", "icons\\"),
            ("icon", "icons\\."),
            ("icon", ".\\icons"),
            ("icon", "icons\\..\\icons"),
            ("entrypoint", ".\\documents.component.wasm"),
            ("entrypoint", "nested\\documents.component.wasm"),
        ):
            mutated = dict(original)
            mutated[field] = value
            manifest_path.write_text(json.dumps(mutated), encoding="utf-8")
            with self.assertRaises(SystemExit) as raised:
                budget.check_capsule(self.capsule, self.root)
            self.assertIn(
                f"standard app bundle {field} must not contain a backslash",
                str(raised.exception),
                f"{field}={value!r}",
            )

        manifest_path.write_text(json.dumps(original), encoding="utf-8")
        budget.check_capsule(self.capsule, self.root, entry)

    def test_cli_3arg_confines_to_capsule_dir_and_4arg_confines_to_out_dir(self) -> None:
        self._require_symlinks()
        script = str(ROOT / "scripts" / "standard_app_bundle_budget.py")
        outside = self.root / "outside.wasm"
        outside.write_bytes(b"ok")

        # 3-arg CLI mode must refuse both relative and absolute paths outside capsule_dir.
        rel_escape = subprocess.run(
            [sys.executable, "-I", script, str(self.capsule), str(self.root), "../outside.wasm"],
            cwd=str(self.capsule),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(rel_escape.returncode, 0)
        self.assertIn("must stay in its capsule", rel_escape.stderr)

        abs_escape = subprocess.run(
            [sys.executable, "-I", script, str(self.capsule), str(self.root), str(outside)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(abs_escape.returncode, 0)
        self.assertIn("must stay in its capsule", abs_escape.stderr)

        # 3-arg CLI mode measures the declared entrypoint, not another in-capsule file.
        readme = self.capsule / "README.md"
        readme.write_text("not a component\n", encoding="utf-8")
        wrong = subprocess.run(
            [sys.executable, "-I", script, str(self.capsule), str(self.root), str(readme)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(wrong.returncode, 0)
        self.assertIn("declared", wrong.stderr)
        self.assertIn("documents.component.wasm", wrong.stderr)

        missing_declared = subprocess.run(
            [sys.executable, "-I", script, str(self.capsule), str(self.root), "README.md"],
            cwd=str(self.capsule),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(missing_declared.returncode, 0)
        self.assertIn("declared", missing_declared.stderr)

        # 2-arg and 3-arg CLI modes accept an in-capsule entrypoint within budget.
        in_capsule = self.capsule / "documents.component.wasm"
        in_capsule.write_bytes(b"ok")
        for args in (
            [str(self.capsule), str(self.root)],
            [str(self.capsule), str(self.root), str(in_capsule)],
        ):
            ok = subprocess.run(
                [sys.executable, "-I", script, *args],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(ok.returncode, 0, ok.stderr)
        dotted = subprocess.run(
            [
                sys.executable,
                "-I",
                script,
                str(self.capsule),
                str(self.root),
                "./documents.component.wasm",
            ],
            cwd=str(self.capsule),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(dotted.returncode, 0, dotted.stderr)

        # 4-arg CLI mode confines entrypoint to out_dir and enforces budget and symlinks.
        out_dir = self.root / "component-out"
        out_dir.mkdir()
        out_entry = out_dir / "documents.component.wasm"
        out_entry.write_bytes(b"ok")
        ok_out = subprocess.run(
            [sys.executable, "-I", script, str(self.capsule), str(self.root), str(out_entry), str(out_dir)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(ok_out.returncode, 0, ok_out.stderr)

        out_entry.write_bytes(b"\0" * (2 * 1024 * 1024 + 1))
        over_out = subprocess.run(
            [sys.executable, "-I", script, str(self.capsule), str(self.root), str(out_entry), str(out_dir)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(over_out.returncode, 0)
        self.assertIn("2 MiB", over_out.stderr)

        readme_out = out_dir / "README.md"
        readme_out.write_text("not a component\n", encoding="utf-8")
        wrong_stage = subprocess.run(
            [
                sys.executable,
                "-I",
                script,
                str(self.capsule),
                str(self.root),
                str(readme_out),
                str(out_dir),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(wrong_stage.returncode, 0)
        self.assertIn(".component.wasm", wrong_stage.stderr)

        real_dir = out_dir / "real_dir"
        real_dir.mkdir()
        (real_dir / "documents.component.wasm").write_bytes(b"ok")
        os.symlink(real_dir, out_dir / "link_dir", target_is_directory=True)
        link_out = subprocess.run(
            [
                sys.executable,
                "-I",
                script,
                str(self.capsule),
                str(self.root),
                str(out_dir / "link_dir" / "documents.component.wasm"),
                str(out_dir),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(link_out.returncode, 0)
        self.assertIn("must not be a symlink", link_out.stderr)

    def _require_symlinks(self) -> None:
        if not HAS_SYMLINKS:
            self.skipTest("symlinks are unavailable")

    def _run_build_script(
        self,
        *,
        capsule_dir: pathlib.Path | None = None,
        crate_name: str = "documents",
        component_size: int | None = None,
        component_text: str | None = None,
        out_dir: pathlib.Path | None = None,
        plant_symlink: tuple[pathlib.Path, pathlib.Path] | None = None,
        rewrite_manifest: str | None = None,
    ) -> subprocess.CompletedProcess[str]:
        if not HAS_POSIX_BASH:
            self.skipTest("POSIX bash is required")
        target_capsule = capsule_dir if capsule_dir is not None else self.capsule
        (target_capsule / "Cargo.toml").write_text(
            f'[package]\nname = "{crate_name}"\nversion = "0.1.0"\n', encoding="utf-8"
        )
        bin_dir = self.root / "fake-bin"
        bin_dir.mkdir(exist_ok=True)
        cargo_py = bin_dir / "fake_cargo.py"
        cargo_py.write_text(
            "\n".join(
                [
                    "import json, os, pathlib, sys",
                    "args = sys.argv[1:]",
                    "cmd = args[0]",
                    "crate_name = os.environ['FAKE_CRATE_NAME']",
                    "if cmd == 'metadata':",
                    "    manifest = pathlib.Path(args[args.index('--manifest-path') + 1]).resolve()",
                    "    print(json.dumps({'packages': [{'manifest_path': str(manifest), 'targets': [{'name': crate_name, 'crate_types': ['cdylib']}]}]}))",
                    "elif cmd == 'build':",
                    "    target_dir = pathlib.Path(os.environ['CARGO_TARGET_DIR'])",
                    "    core = target_dir / 'wasm32-unknown-unknown' / 'release' / (crate_name.replace('-', '_') + '.wasm')",
                    "    core.parent.mkdir(parents=True, exist_ok=True)",
                    "    core.write_bytes(b'fake-core')",
                    "    rewrite = os.environ.get('FAKE_REWRITE_MANIFEST')",
                    "    if rewrite:",
                    "        manifest = pathlib.Path(args[args.index('--manifest-path') + 1]).resolve().parent / 'capsule.json'",
                    "        manifest.write_text(rewrite, encoding='utf-8')",
                    "elif cmd == 'run':",
                    "    sep = args.index('--')",
                    "    out_path = pathlib.Path(args[sep + 2])",
                    "    out_path.parent.mkdir(parents=True, exist_ok=True)",
                    "    size = os.environ.get('FAKE_COMPONENT_SIZE')",
                    "    if size is not None:",
                    "        out_path.write_bytes(b'\\0' * int(size))",
                    "    else:",
                    "        out_path.write_bytes(os.environ['FAKE_COMPONENT_TEXT'].encode('utf-8'))",
                    "    plant = os.environ.get('FAKE_PLANT_SYMLINK')",
                    "    if plant:",
                    "        target, link = plant.split('=', 1)",
                    "        os.symlink(target, link)",
                    "else:",
                    "    raise SystemExit(f'unexpected cargo command: {cmd}')",
                ]
            )
            + "\n",
            encoding="utf-8",
        )
        cargo_sh = bin_dir / "cargo"
        cargo_sh.write_text('#!/bin/sh\nexec "$FAKE_PYTHON" "$FAKE_CARGO_PY" "$@"\n', encoding="utf-8")
        os.chmod(cargo_sh, 0o755)
        rustc_sh = bin_dir / "rustc"
        rustc_sh.write_text("#!/bin/sh\necho /fake/sysroot\n", encoding="utf-8")
        os.chmod(rustc_sh, 0o755)

        fake_home = self.root / "fake-home"
        fake_home.mkdir(exist_ok=True)
        env = os.environ.copy()
        env.pop("CARGO_TARGET_DIR", None)
        env.pop("COMPONENT_CAPSULE_OUT_DIR", None)
        env.pop("FAKE_COMPONENT_SIZE", None)
        env.pop("FAKE_COMPONENT_TEXT", None)
        env.pop("FAKE_PLANT_SYMLINK", None)
        env.pop("FAKE_REWRITE_MANIFEST", None)
        env["CARGO_BIN"] = str(cargo_sh)
        env["RUSTC_BIN"] = str(rustc_sh)
        env["FAKE_PYTHON"] = sys.executable
        env["FAKE_CARGO_PY"] = str(cargo_py)
        env["FAKE_CRATE_NAME"] = crate_name
        env["HOME"] = str(fake_home)
        if component_size is not None:
            env["FAKE_COMPONENT_SIZE"] = str(component_size)
        if component_text is not None:
            env["FAKE_COMPONENT_TEXT"] = component_text
        if out_dir is not None:
            env["COMPONENT_CAPSULE_OUT_DIR"] = str(out_dir)
        if plant_symlink is not None:
            env["FAKE_PLANT_SYMLINK"] = f"{plant_symlink[0]}={plant_symlink[1]}"
        if rewrite_manifest is not None:
            env["FAKE_REWRITE_MANIFEST"] = rewrite_manifest

        return subprocess.run(
            ["/bin/bash", str(ROOT / "scripts" / "build-component-capsule.sh"), str(target_capsule)],
            env=env,
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )

    def test_refuses_missing_unknown_role_and_incomplete_component_metadata(self) -> None:
        manifest_path = self.capsule / "capsule.json"
        original = json.loads(manifest_path.read_text(encoding="utf-8"))
        entry = self.capsule / original["entrypoint"]
        entry.write_bytes(b"\0" * (2 * 1024 * 1024 + 1))

        # Missing and unknown roles must fail closed rather than bypassing the budget.
        for bad_role in (None, "", "unknown", "App", "viewer ", 123):
            mutated = dict(original)
            if bad_role is None:
                mutated.pop("role", None)
            else:
                mutated["role"] = bad_role
            manifest_path.write_text(json.dumps(mutated), encoding="utf-8")
            with self.assertRaises(SystemExit) as raised:
                budget.check_capsule(self.capsule, self.root, entry)
            self.assertIn("unknown or missing capsule role", str(raised.exception))

        # Incomplete or contradictory component metadata must fail closed.
        incomplete_cases = [
            ("missing bus_contract", lambda m: m.pop("bus_contract"), "bus_contract"),
            ("missing execution", lambda m: m.pop("execution"), "execution"),
            ("missing runtime_abi", lambda m: m.pop("runtime_abi"), "runtime_abi"),
            ("missing wit_world_sha256", lambda m: m.pop("wit_world_sha256"), "wit_world_sha256"),
            ("unknown bus_contract", lambda m: m.__setitem__("bus_contract", "elastos:bus@2.0"), "unknown capsule bus_contract"),
            ("unknown execution", lambda m: m.__setitem__("execution", "comp"), "unknown capsule execution"),
            ("unknown runtime_abi", lambda m: m.__setitem__("runtime_abi", "elastos.component/v2"), "unknown capsule runtime_abi"),
            ("wrong type", lambda m: m.__setitem__("type", "microvm"), "type='wasm'"),
            ("content role", lambda m: m.__setitem__("role", "content"), "not allowed"),
            (
                "all component metadata stripped",
                lambda m: [m.pop(k, None) for k in ("bus_contract", "execution", "runtime_abi", "wit_world_sha256")],
                "execution='component'",
            ),
        ]
        for label, mutate, expected in incomplete_cases:
            mutated = dict(original)
            mutate(mutated)
            manifest_path.write_text(json.dumps(mutated), encoding="utf-8")
            with self.assertRaises(SystemExit, msg=label) as raised:
                budget.check_capsule(self.capsule, self.root, entry)
            self.assertIn(expected, str(raised.exception), label)

    def test_preserves_exemptions_for_valid_non_standard_roles_bus_v1_and_web_projection(self) -> None:
        manifest_path = self.capsule / "capsule.json"
        original = json.loads(manifest_path.read_text(encoding="utf-8"))
        entry = self.capsule / original["entrypoint"]
        entry.write_bytes(b"\0" * (2 * 1024 * 1024 + 1))

        for role in ("shell", "provider"):
            mutated = dict(original)
            mutated["role"] = role
            manifest_path.write_text(json.dumps(mutated), encoding="utf-8")
            budget.check_capsule(self.capsule, self.root, entry)

        bus_v1_dir = self.root / "bus-v1"
        bus_v1_dir.mkdir()
        shutil.copy(
            ROOT / "elastos" / "tests" / "fixtures" / "components" / "bus-v1" / "capsule.json",
            bus_v1_dir / "capsule.json",
        )
        bus_v1_entry = bus_v1_dir / "bus-v1-conformance.component.wasm"
        bus_v1_entry.write_bytes(b"\0" * (2 * 1024 * 1024 + 1))
        budget.check_capsule(bus_v1_dir, self.root, bus_v1_entry)

        web_dir = self.root / "archive-manager"
        web_dir.mkdir()
        shutil.copy(
            ROOT / "capsules" / "archive-manager" / "capsule.json",
            web_dir / "capsule.json",
        )
        budget.check_capsule(web_dir, self.root)

    def test_refuses_bus_contract_wit_hash_mismatch(self) -> None:
        manifest_path = self.capsule / "capsule.json"
        original = json.loads(manifest_path.read_text(encoding="utf-8"))
        entry = self.capsule / original["entrypoint"]
        entry.write_bytes(b"ok")
        mutated = dict(original)
        mutated["bus_contract"] = "elastos:bus@v1"
        manifest_path.write_text(json.dumps(mutated), encoding="utf-8")
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(self.capsule, self.root, entry)
        self.assertIn("wit_world_sha256", str(raised.exception))
        self.assertIn("elastos:bus@v1", str(raised.exception))

        mutated["wit_world_sha256"] = original["wit_world_sha256"].upper()
        mutated["bus_contract"] = original["bus_contract"]
        manifest_path.write_text(json.dumps(mutated), encoding="utf-8")
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(self.capsule, self.root, entry)
        self.assertIn("wit_world_sha256", str(raised.exception))

        manifest_path.write_text(json.dumps(original), encoding="utf-8")
        budget.check_capsule(self.capsule, self.root, entry)

    def test_refuses_duplicate_json_keys_in_budget_and_manifest(self) -> None:
        budget_path = self.root / "elastos" / "perf-budgets.json"
        for payload in (
            '{"standard_app_bundle_mib":2,"standard_app_bundle_mib":64}',
            '{"standard_app_bundle_mib":2,"standard_app_bundle_\\u006dib":64}',
            '{"home_idle_ram_mib":250,"home_idle_ram_mib":500,"standard_app_bundle_mib":2}',
            '{"nested":{"a":1,"a":2},"standard_app_bundle_mib":2}',
        ):
            budget_path.write_text(payload, encoding="utf-8")
            with self.assertRaises(SystemExit) as raised:
                budget.load_budget(self.root)
            self.assertIn("duplicate JSON key", str(raised.exception))

        shutil.copy(ROOT / "elastos" / "perf-budgets.json", budget_path)
        manifest_path = self.capsule / "capsule.json"
        original_text = manifest_path.read_text(encoding="utf-8")
        duplicated = original_text.replace(
            '"role": "viewer",',
            '"role": "viewer",\n  "role": "shell",',
        )
        self.assertNotEqual(duplicated, original_text)
        manifest_path.write_text(duplicated, encoding="utf-8")
        entry = self.capsule / "documents.component.wasm"
        entry.write_bytes(b"ok")
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(self.capsule, self.root, entry)
        self.assertIn("duplicate JSON key", str(raised.exception))

    def test_build_component_capsule_script_preserves_bus_v1_dot_slash_entrypoint(self) -> None:
        bus_v1_dir = self.root / "bus-v1-fixture"
        bus_v1_dir.mkdir()
        manifest_path = bus_v1_dir / "capsule.json"
        manifest = json.loads(
            (ROOT / "elastos" / "tests" / "fixtures" / "components" / "bus-v1" / "capsule.json")
            .read_text(encoding="utf-8")
        )
        manifest["entrypoint"] = "./bus-v1-conformance.component.wasm"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")

        out_dir = self.root / "out-bus-v1"
        payload = "valid-bus-v1-component-bytes"
        result = self._run_build_script(
            capsule_dir=bus_v1_dir,
            crate_name="bus-v1-conformance",
            component_text=payload,
            out_dir=out_dir,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        dest = out_dir / "bus-v1-conformance.component.wasm"
        self.assertEqual(dest.read_bytes(), payload.encode("utf-8"))
        expected_sha = hashlib.sha256(payload.encode("utf-8")).hexdigest()
        self.assertEqual(result.stdout.strip(), f"{expected_sha}  {dest}")

        # Bus v1 remains exempt from the 2 MiB Bus v2 standard app budget.
        out_large = self.root / "out-bus-v1-large"
        large_result = self._run_build_script(
            capsule_dir=bus_v1_dir,
            crate_name="bus-v1-conformance",
            component_size=2 * 1024 * 1024 + 1,
            out_dir=out_large,
        )
        self.assertEqual(large_result.returncode, 0, large_result.stderr)
        self.assertEqual((out_large / "bus-v1-conformance.component.wasm").stat().st_size, 2 * 1024 * 1024 + 1)

        # Nested dot-segment Bus v1 paths also remain valid, while parent traversal is refused.
        manifest["entrypoint"] = "nested/./bus-v1-conformance.component.wasm"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        out_nested = self.root / "out-bus-v1-nested"
        nested_result = self._run_build_script(
            capsule_dir=bus_v1_dir,
            crate_name="bus-v1-conformance",
            component_text=payload,
            out_dir=out_nested,
        )
        self.assertEqual(nested_result.returncode, 0, nested_result.stderr)
        self.assertEqual((out_nested / "nested" / "bus-v1-conformance.component.wasm").read_bytes(), payload.encode("utf-8"))

        manifest["entrypoint"] = "../escape.component.wasm"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        escape_result = self._run_build_script(
            capsule_dir=bus_v1_dir,
            crate_name="bus-v1-conformance",
            component_text=payload,
            out_dir=self.root / "out-bus-v1-escape",
        )
        self.assertNotEqual(escape_result.returncode, 0)
        self.assertIn("must stay within the capsule directory", escape_result.stderr)

        # Bus v2 standard apps accept a safe ./ entrypoint and still refuse missing roles.
        docs_manifest_path = self.capsule / "capsule.json"
        docs_manifest = json.loads(docs_manifest_path.read_text(encoding="utf-8"))
        docs_manifest["entrypoint"] = "./documents.component.wasm"
        docs_manifest_path.write_text(json.dumps(docs_manifest), encoding="utf-8")
        v2_dot_out = self.root / "out-v2-dot"
        v2_dot_result = self._run_build_script(
            component_text=payload,
            out_dir=v2_dot_out,
        )
        self.assertEqual(v2_dot_result.returncode, 0, v2_dot_result.stderr)
        self.assertEqual((v2_dot_out / "documents.component.wasm").read_bytes(), payload.encode("utf-8"))

        docs_manifest["entrypoint"] = "../escape.component.wasm"
        docs_manifest_path.write_text(json.dumps(docs_manifest), encoding="utf-8")
        v2_escape_result = self._run_build_script(
            component_text=payload,
            out_dir=self.root / "out-v2-escape",
        )
        self.assertNotEqual(v2_escape_result.returncode, 0)
        self.assertIn("must stay within the capsule directory", v2_escape_result.stderr)

        docs_manifest["entrypoint"] = "documents.component.wasm"
        docs_manifest.pop("role")
        docs_manifest_path.write_text(json.dumps(docs_manifest), encoding="utf-8")
        v2_missing_role = self._run_build_script(
            component_text=payload,
            out_dir=self.root / "out-v2-no-role",
        )
        self.assertNotEqual(v2_missing_role.returncode, 0)
        self.assertIn("manifest role", v2_missing_role.stderr)

    def test_build_component_capsule_script_refuses_oversize_without_writing_or_printing_digest(self) -> None:
        entry = self.capsule / "documents.component.wasm"
        result = self._run_build_script(component_size=2 * 1024 * 1024 + 1)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("2 MiB", result.stderr)
        self.assertEqual(result.stdout, "")
        self.assertFalse(entry.exists(), "oversized build must not leave an artifact on disk")

        # A failed oversized build must not clobber a prior good artifact either.
        entry.write_bytes(b"prior-good")
        result = self._run_build_script(component_size=2 * 1024 * 1024 + 1)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("2 MiB", result.stderr)
        self.assertEqual(result.stdout, "")
        self.assertEqual(entry.read_bytes(), b"prior-good")

    def test_build_component_capsule_script_refuses_symlink_without_clobbering_target(self) -> None:
        self._require_symlinks()
        outside = self.root / "outside"
        outside.mkdir()
        victim = outside / "victim.wasm"
        victim.write_bytes(b"keep-victim-bytes")
        entry = self.capsule / "documents.component.wasm"
        os.symlink(victim, entry)

        result = self._run_build_script(component_text="overwrite-attempt")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("must not be a symlink", result.stderr)
        self.assertEqual(result.stdout, "")
        self.assertEqual(victim.read_bytes(), b"keep-victim-bytes")
        self.assertTrue(entry.is_symlink())

        # A symlink planted after the pre-build check must also be refused at promotion.
        entry.unlink()
        result = self._run_build_script(
            component_text="overwrite-attempt",
            plant_symlink=(victim, entry),
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("must not be a symlink", result.stderr)
        self.assertEqual(result.stdout, "")
        self.assertEqual(victim.read_bytes(), b"keep-victim-bytes")
        self.assertTrue(entry.is_symlink())

        # A symlinked parent directory under OUT_DIR must also be refused.
        entry.unlink()
        manifest_path = self.capsule / "capsule.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        manifest["entrypoint"] = "nested/documents.component.wasm"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        os.symlink(outside, self.capsule / "nested", target_is_directory=True)

        result = self._run_build_script(component_text="overwrite-attempt")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("must not be a symlink", result.stderr)
        self.assertEqual(result.stdout, "")
        self.assertFalse((outside / "documents.component.wasm").exists())

    def _write_documents_archive(self, archive: pathlib.Path, component: bytes) -> None:
        entry = self.capsule / "documents.component.wasm"
        entry.write_bytes(component)
        with tarfile.open(archive, "w:gz", format=tarfile.PAX_FORMAT) as tar:
            tar.add(self.capsule, arcname="documents")

    def _run_archive(self, archive: pathlib.Path) -> subprocess.CompletedProcess[str]:
        script = str(pathlib.Path(__file__).resolve().parent / "standard_app_bundle_budget.py")
        return subprocess.run(
            [sys.executable, "-I", script, "--archive", str(archive), str(self.root), "documents"],
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )

    def _add_archive_file(
        self, tar: tarfile.TarFile, name: str, payload: bytes = b"x"
    ) -> None:
        info = tarfile.TarInfo(name)
        info.size = len(payload)
        tar.addfile(info, io.BytesIO(payload))

    def test_cli_archive_measures_selected_release_capsule_bytes(self) -> None:
        archive = self.root / "documents.tar.gz"
        self._write_documents_archive(archive, b"ok")
        ok = self._run_archive(archive)
        self.assertEqual(ok.returncode, 0, ok.stderr)

        self._write_documents_archive(archive, b"\0" * (2 * 1024 * 1024 + 1))
        over = self._run_archive(archive)
        self.assertNotEqual(over.returncode, 0)
        self.assertIn("2 MiB", over.stderr)

        missing = self._run_archive(self.root / "missing-documents.tar.gz")
        self.assertNotEqual(missing.returncode, 0)
        self.assertIn("regular file", missing.stderr)

        traversal = self.root / "traversal-documents.tar.gz"
        with tarfile.open(traversal, "w:gz") as tar:
            self._add_archive_file(tar, "../escape.txt", b"nope")
        escaped = self._run_archive(traversal)
        self.assertNotEqual(escaped.returncode, 0)
        self.assertIn("must stay in its capsule", escaped.stderr)

        too_many = self.root / "many-documents.tar.gz"
        with tarfile.open(too_many, "w:gz") as tar:
            for index in range(budget.MAX_ARCHIVE_MEMBERS + 1):
                self._add_archive_file(tar, f"documents/extra-{index}.txt")
        crowded = self._run_archive(too_many)
        self.assertNotEqual(crowded.returncode, 0)
        self.assertIn("too many members", crowded.stderr)

        oversized_unpack = self.root / "unpack-documents.tar.gz"
        with tarfile.open(oversized_unpack, "w:gz") as tar:
            self._add_archive_file(tar, "documents/blob.bin", b"\0" * (64 * 1024 * 1024 + 1))
        too_big = self._run_archive(oversized_unpack)
        self.assertNotEqual(too_big.returncode, 0)
        self.assertIn("bundle walk byte budget", too_big.stderr)

    def test_cli_archive_refuses_unsafe_member_paths_and_keeps_ordinary_names(self) -> None:
        self._require_symlinks()
        self._write_documents_archive(self.root / "documents.tar.gz", b"ok")
        ordinary = self.root / "ordinary-documents.tar.gz"
        self._write_documents_archive(ordinary, b"ok")
        with tarfile.open(ordinary, "w:gz", format=tarfile.PAX_FORMAT) as tar:
            tar.add(self.capsule, arcname="documents")
            self._add_archive_file(tar, "documents/Read Me.txt", b"ok")
            self._add_archive_file(tar, "documents/file#1.txt", b"ok")
            self._add_archive_file(tar, "documents/emoji-file.txt", b"ok")
        ordinary_ok = self._run_archive(ordinary)
        self.assertEqual(ordinary_ok.returncode, 0, ordinary_ok.stderr)
        colon = self.root / "colon-documents.tar.gz"
        self._write_documents_archive(colon, b"ok")
        with tarfile.open(colon, "w:gz", format=tarfile.PAX_FORMAT) as tar:
            tar.add(self.capsule, arcname="documents")
            self._add_archive_file(tar, "documents/Notes:draft.txt", b"ok")
        colon_refused = self._run_archive(colon)
        self.assertNotEqual(colon_refused.returncode, 0)
        self.assertIn("must stay in its capsule", colon_refused.stderr)

        with self.assertRaises(SystemExit) as empty_name:
            budget.archive_member_parts("", "documents.tar.gz")
        self.assertIn("must stay in its capsule", str(empty_name.exception))

        refused = {
            "dot-documents.tar.gz": "documents/./capsule.json",
            "dotdot-documents.tar.gz": "documents/../escape.txt",
            "absolute-documents.tar.gz": "/documents/capsule.json",
            "backslash-documents.tar.gz": "documents\\capsule.json",
            "drive-documents.tar.gz": "C:/documents/capsule.json",
            "mixed-roots-documents.tar.gz": "other/capsule.json",
        }
        for name, member in refused.items():
            archive = self.root / name
            with tarfile.open(archive, "w:gz") as tar:
                self._add_archive_file(tar, member, b"{}")
                if name.startswith("mixed-roots"):
                    self._add_archive_file(tar, "documents/capsule.json", b"{}")
            result = self._run_archive(archive)
            self.assertNotEqual(result.returncode, 0, name)
            if name.startswith("mixed-roots"):
                self.assertTrue(
                    "must stay in its capsule" in result.stderr
                    or "missing" in result.stderr
                    or "capsule.json" in result.stderr,
                    result.stderr,
                )
            else:
                self.assertIn("must stay in its capsule", result.stderr, name)

        empty_archive = self.root / "empty-documents.tar.gz"
        with tarfile.open(empty_archive, "w:gz"):
            pass
        empty_result = self._run_archive(empty_archive)
        self.assertNotEqual(empty_result.returncode, 0)
        self.assertIn("release capsule archive is empty", empty_result.stderr)

        linked = self.root / "symlink-member-documents.tar.gz"
        with tarfile.open(linked, "w:gz") as tar:
            info = tarfile.TarInfo("documents/capsule.json")
            info.type = tarfile.SYMTYPE
            info.linkname = "/tmp/escape-capsule.json"
            tar.addfile(info)
        symlink_member = self._run_archive(linked)
        self.assertNotEqual(symlink_member.returncode, 0)
        self.assertIn("must be a regular file", symlink_member.stderr)

        archive_link = self.root / "symlink-archive-documents.tar.gz"
        os.symlink(self.root / "documents.tar.gz", archive_link)
        symlink_archive = self._run_archive(archive_link)
        self.assertNotEqual(symlink_archive.returncode, 0)
        self.assertIn("regular file", symlink_archive.stderr)

        corrupt = self.root / "corrupt-documents.tar.gz"
        corrupt.write_bytes(b"not-a-gzip-archive")
        unread = self._run_archive(corrupt)
        self.assertNotEqual(unread.returncode, 0)
        self.assertIn("cannot read release capsule archive", unread.stderr)

        over_sixty_four = self.root / "over-sixty-four-documents.tar.gz"
        self._write_documents_archive(over_sixty_four, b"ok")
        with tarfile.open(over_sixty_four, "r:gz") as existing:
            packed = len(existing.getmembers())
        with tarfile.open(over_sixty_four, "w:gz", format=tarfile.PAX_FORMAT) as tar:
            tar.add(self.capsule, arcname="documents")
            for index in range(max(0, 65 - packed)):
                self._add_archive_file(tar, f"documents/pad-{index}.txt")
        over_limit_ok = self._run_archive(over_sixty_four)
        self.assertEqual(over_limit_ok.returncode, 0, over_limit_ok.stderr)

    @unittest.skipUnless(HAS_MKFIFO, "Windows has no mkfifo FIFOs")
    def test_refuses_fifo_capsule_json_before_reading_manifest(self) -> None:
        manifest = self.capsule / "capsule.json"
        original = manifest.read_bytes()
        (self.capsule / "documents.component.wasm").write_bytes(b"ok")
        accepted = self._run_check(str(self.capsule), str(self.root))
        self.assertEqual(accepted.returncode, 0, accepted.stderr)
        manifest.unlink()
        os.mkfifo(manifest)
        try:
            refused = self._run_check(str(self.capsule), str(self.root))
        finally:
            manifest.unlink()
            manifest.write_bytes(original)
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("must be a regular file", refused.stderr)
        restored = self._run_check(str(self.capsule), str(self.root))
        self.assertEqual(restored.returncode, 0, restored.stderr)

    def test_build_component_capsule_script_promotes_valid_build_and_prints_digest(self) -> None:
        out_dir = self.root / "out-valid"
        payload = "valid-component-bytes"
        result = self._run_build_script(component_text=payload, out_dir=out_dir)
        self.assertEqual(result.returncode, 0, result.stderr)
        dest = out_dir / "documents.component.wasm"
        self.assertEqual(dest.read_bytes(), payload.encode("utf-8"))
        expected_sha = hashlib.sha256(payload.encode("utf-8")).hexdigest()
        self.assertEqual(result.stdout.strip(), f"{expected_sha}  {dest}")


    def _write_archive_manifest(self, archive: pathlib.Path, manifest: dict) -> None:
        with tarfile.open(archive, "w:gz", format=tarfile.PAX_FORMAT) as tar:
            self._add_archive_file(
                tar, "documents/capsule.json", json.dumps(manifest).encode("utf-8")
            )

    def test_cli_archive_requires_bus_v2_standard_app_metadata(self) -> None:
        # perf1u1-r11 finding 2: an incomplete manifest must not exempt the
        # selected Documents release archive from measurement.
        incomplete = self.root / "incomplete-documents.tar.gz"
        self._write_archive_manifest(
            incomplete, {"role": "viewer", "name": "documents", "type": "wasm"}
        )
        result = self._run_archive(incomplete)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unknown capsule schema", result.stderr)

        projection = self.root / "projection-documents.tar.gz"
        self._write_archive_manifest(projection, {
            "schema": "elastos.capsule/v1", "version": "0.1.0",
            "name": "documents", "role": "viewer", "type": "wasm",
            "execution": "web-projection",
            "runtime_abi": "elastos.runtime-projection/v1",
            "projections": ["web"],
            "entrypoint": "browser/index.html",
        })
        result = self._run_archive(projection)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("must be a Bus v2 standard app bundle", result.stderr)

        provider = self.root / "provider-documents.tar.gz"
        manifest = json.loads((self.capsule / "capsule.json").read_text(encoding="utf-8"))
        manifest["role"] = "provider"
        self._write_archive_manifest(provider, manifest)
        result = self._run_archive(provider)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("must be a Bus v2 standard app bundle", result.stderr)

        # A valid Bus v2 manifest without its built entrypoint is not measured
        # as manifest-only: the declared entrypoint is required.
        unbuilt = self.root / "unbuilt-documents.tar.gz"
        entry = self.capsule / "documents.component.wasm"
        if entry.exists():
            entry.unlink()
        with tarfile.open(unbuilt, "w:gz", format=tarfile.PAX_FORMAT) as tar:
            tar.add(self.capsule, arcname="documents")
        result = self._run_archive(unbuilt)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing standard app bundle file documents.component.wasm", result.stderr)

        # The directory mode keeps its exemption for valid non-standard capsules.
        web_dir = self.root / "projection"
        web_dir.mkdir()
        (web_dir / "capsule.json").write_text(json.dumps({
            "schema": "elastos.capsule/v1", "version": "0.1.0",
            "name": "projection", "role": "viewer", "type": "wasm",
            "execution": "web-projection",
            "runtime_abi": "elastos.runtime-projection/v1",
            "projections": ["web"],
            "entrypoint": "browser/index.html",
        }))
        budget.check_capsule(web_dir, self.root)

    def _run_check(self, *args: str) -> subprocess.CompletedProcess[str]:
        script = str(pathlib.Path(__file__).resolve().parent / "standard_app_bundle_budget.py")
        # The timeout bounds a regression that blocks on a FIFO.
        return subprocess.run(
            [sys.executable, "-I", script, *args],
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )

    @unittest.skipUnless(HAS_MKFIFO, "Windows has no mkfifo FIFOs")
    def test_gate_reads_refuse_fifo_inputs_without_blocking(self) -> None:
        # perf1u1-r10 finding 2 class: every gate read checks the file type
        # before reading. A FIFO must be refused, not block the gate.
        (self.capsule / "documents.component.wasm").write_bytes(b"ok")
        accepted = self._run_check("--repo-root", str(self.root))
        self.assertEqual(accepted.returncode, 0, accepted.stderr)
        for relative in (
            ("elastos", "perf-budgets.json"),
            ("elastos", "wit", "elastos-bus-v1.wit"),
            ("elastos", "wit-bus-v2", "elastos-bus-v2.wit"),
            ("capsules", "documents", "capsule.json"),
            ("capsules", "documents", "icons", "icon-32.png"),
        ):
            with self.subTest(path="/".join(relative)):
                target = self.root.joinpath(*relative)
                saved = target.read_bytes()
                target.unlink()
                os.mkfifo(target)
                try:
                    result = self._run_check("--repo-root", str(self.root))
                finally:
                    target.unlink()
                    target.write_bytes(saved)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("must be a regular file", result.stderr)

    def test_read_regular_file_refuses_symlink_and_directory(self) -> None:
        self._require_symlinks()
        budget_path = self.root / "elastos" / "perf-budgets.json"
        link = self.root / "elastos" / "linked-budgets.json"
        os.symlink(budget_path, link)
        with self.assertRaises(SystemExit) as linked:
            budget.read_regular_file(link, "budget")
        self.assertIn("must not be a symlink", str(linked.exception))
        with self.assertRaises(SystemExit) as directory:
            budget.read_regular_file(self.root / "elastos", "budget")
        self.assertIn("must be a regular file", str(directory.exception))
        self.assertEqual(
            budget.read_regular_file(budget_path, "budget"), budget_path.read_bytes()
        )

    def test_declared_paths_refuse_colon_like_node_and_rust(self) -> None:
        # The three gates share one path rule: ':' is refused in a declared
        # entrypoint or icon (a Windows drive or stream, a Unix literal).
        for field, raw in (
            ("entrypoint", "documents:stream.component.wasm"),
            ("entrypoint", "dir/c:documents.component.wasm"),
            ("icon", "icons:alt"),
        ):
            with self.subTest(raw=raw):
                with self.assertRaises(SystemExit) as raised:
                    budget.safe_relative_parts(raw, field, "label", trim=field == "icon")
                self.assertIn("must not contain ':'", str(raised.exception))
        manifest_path = self.capsule / "capsule.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        manifest["entrypoint"] = "documents:stream.component.wasm"
        manifest_path.write_text(json.dumps(manifest))
        result = self._run_check(str(self.capsule), str(self.root))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("must not contain ':'", result.stderr)


    def _release_staging(self, extra: dict[str, bytes]) -> pathlib.Path:
        """Stage documents plus extra capsule archives with an inventory."""
        staging = self.root / "release-staging"
        artifacts = staging / "artifacts"
        artifacts.mkdir(parents=True, exist_ok=True)
        (self.capsule / "documents.component.wasm").write_bytes(b"ok")
        with tarfile.open(artifacts / "documents.tar.gz", "w:gz", format=tarfile.PAX_FORMAT) as tar:
            tar.add(self.capsule, arcname="documents")
        external = {"documents": {"install_path": "capsules/documents",
                                  "platforms": {"*": {"release_path": "documents.tar.gz",
                                                      "extract_path": "documents"}}}}
        for name, component in extra.items():
            folder = self.root / "packing" / name
            (folder / "icons").mkdir(parents=True, exist_ok=True)
            manifest = json.loads((self.capsule / "capsule.json").read_text(encoding="utf-8"))
            manifest["name"] = name
            manifest["entrypoint"] = f"{name}.component.wasm"
            (folder / "capsule.json").write_text(json.dumps(manifest))
            for size in (32, 64, 128, 256):
                shutil.copy(self.capsule / "icons" / f"icon-{size}.png", folder / "icons")
            (folder / f"{name}.component.wasm").write_bytes(component)
            with tarfile.open(artifacts / f"{name}.tar.gz", "w:gz", format=tarfile.PAX_FORMAT) as tar:
                tar.add(folder, arcname=name)
            external[name] = {"install_path": f"capsules/{name}",
                              "platforms": {"*": {"release_path": f"{name}.tar.gz",
                                                  "extract_path": name}}}
        projection = self.root / "packing" / "web"
        (projection / "browser").mkdir(parents=True, exist_ok=True)
        (projection / "browser" / "index.html").write_bytes(b"\0" * (3 * 1024 * 1024))
        (projection / "capsule.json").write_text(json.dumps({
            "schema": "elastos.capsule/v1", "version": "0.1.0",
            "name": "web", "role": "app", "type": "wasm", "execution": "web-projection",
            "runtime_abi": "elastos.runtime-projection/v1", "projections": ["web"],
            "entrypoint": "browser/index.html"}))
        with tarfile.open(artifacts / "web.tar.gz", "w:gz", format=tarfile.PAX_FORMAT) as tar:
            tar.add(projection, arcname="web")
        external["web"] = {"install_path": "capsules/web",
                           "platforms": {"*": {"release_path": "web.tar.gz",
                                               "extract_path": "web"}}}
        (staging / "components.json").write_text(json.dumps({"external": external}))
        return staging

    def test_release_root_measures_every_standard_app_archive_by_metadata(self) -> None:
        # perf1u1-r12 finding 2: a second standard app in the release inputs
        # (here not named in the source at all) is selected by its manifest
        # metadata and measured; a web projection is not a standard app.
        staging = self._release_staging({"notes": b"ok"})
        ok = self._run_check("--release-root", str(staging), str(self.root))
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertIn("measured standard app archive documents.tar.gz", ok.stdout)
        self.assertIn("measured standard app archive notes.tar.gz", ok.stdout)
        self.assertNotIn("web.tar.gz", ok.stdout)

        staging = self._release_staging({"notes": b"\0" * (2 * 1024 * 1024 + 1)})
        over = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(over.returncode, 0)
        self.assertIn("notes", over.stderr)
        self.assertIn("2 MiB", over.stderr)

    def test_release_root_refuses_a_source_standard_app_without_a_measured_archive(self) -> None:
        staging = self._release_staging({})
        (staging / "artifacts" / "documents.tar.gz").unlink()
        missing = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(missing.returncode, 0)
        self.assertIn("standard app documents release archive is missing", missing.stderr)

        inventory = json.loads((staging / "components.json").read_text())
        del inventory["external"]["documents"]
        (staging / "components.json").write_text(json.dumps(inventory))
        unlisted = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(unlisted.returncode, 0)
        self.assertIn("no measured archive for standard app(s): documents", unlisted.stderr)

    def test_build_component_capsule_refuses_a_manifest_changed_during_build(self) -> None:
        # perf1u1-r13 finding 1: the shell captures the entrypoint before Cargo
        # runs. A rewrite of capsule.json during the build must refuse before
        # the staged component is measured or promoted.
        manifest_path = self.capsule / "capsule.json"
        original = json.loads(manifest_path.read_text(encoding="utf-8"))
        rewritten = dict(original)
        rewritten["entrypoint"] = "other.component.wasm"
        prior = self.capsule / original["entrypoint"]
        prior.write_bytes(b"prior-good")
        result = self._run_build_script(
            component_text="drift-attempt",
            rewrite_manifest=json.dumps(rewritten),
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("capsule.json changed during the build", result.stderr)
        self.assertIn(original["entrypoint"], result.stderr)
        self.assertEqual(result.stdout, "")
        self.assertEqual(prior.read_bytes(), b"prior-good")
        self.assertFalse((self.capsule / "other.component.wasm").exists())
        self.assertEqual(
            json.loads(manifest_path.read_text(encoding="utf-8"))["entrypoint"],
            "other.component.wasm",
        )

    def _pack_named_archive(
        self,
        staging: pathlib.Path,
        name: str,
        folder: pathlib.Path,
    ) -> None:
        artifacts = staging / "artifacts"
        artifacts.mkdir(parents=True, exist_ok=True)
        with tarfile.open(artifacts / f"{name}.tar.gz", "w:gz", format=tarfile.PAX_FORMAT) as tar:
            tar.add(folder, arcname=name)
        inventory_path = staging / "components.json"
        inventory = json.loads(inventory_path.read_text(encoding="utf-8"))
        inventory["external"][name] = {
            "install_path": f"capsules/{name}",
            "platforms": {"*": {"release_path": f"{name}.tar.gz", "extract_path": name}},
        }
        inventory_path.write_text(json.dumps(inventory), encoding="utf-8")

    def test_release_root_keeps_the_bus_v1_exemption(self) -> None:
        # perf1u1-r13 finding 2: a valid Bus v1 app is exempt from the 2 MiB
        # Bus v2 budget in the directory gates, so release preparation must
        # keep that exemption. Source-declared Bus v2 apps stay mandatory.
        staging = self._release_staging({})
        bus_v1 = self.root / "capsules" / "hello"
        bus_v1.mkdir()
        fixture = ROOT / "elastos" / "tests" / "fixtures" / "components" / "bus-v1"
        shutil.copy(fixture / "capsule.json", bus_v1 / "capsule.json")
        manifest = json.loads((bus_v1 / "capsule.json").read_text(encoding="utf-8"))
        manifest["name"] = "hello"
        (bus_v1 / "capsule.json").write_text(json.dumps(manifest), encoding="utf-8")
        (bus_v1 / manifest["entrypoint"]).write_bytes(b"\0" * (2 * 1024 * 1024 + 1))
        self._pack_named_archive(staging, "hello", bus_v1)

        ok = self._run_check("--release-root", str(staging), str(self.root))
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertIn("measured standard app archive documents.tar.gz", ok.stdout)
        self.assertNotIn("hello.tar.gz", ok.stdout)

        mixed = dict(manifest)
        mixed["bus_contract"] = "Elastos:bus@v1"
        (bus_v1 / "capsule.json").write_text(json.dumps(mixed), encoding="utf-8")
        self._pack_named_archive(staging, "hello", bus_v1)
        refused_case = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(refused_case.returncode, 0)
        self.assertIn("bus_contract", refused_case.stderr)

        spoofed = dict(manifest)
        spoofed["wit_world_sha256"] = json.loads(
            (self.capsule / "capsule.json").read_text(encoding="utf-8")
        )["wit_world_sha256"]
        (bus_v1 / "capsule.json").write_text(json.dumps(spoofed), encoding="utf-8")
        self._pack_named_archive(staging, "hello", bus_v1)
        refused_hash = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(refused_hash.returncode, 0)
        self.assertIn("wit_world_sha256", refused_hash.stderr)

        (bus_v1 / "capsule.json").write_text(json.dumps(manifest), encoding="utf-8")
        self._pack_named_archive(staging, "hello", bus_v1)
        restored = self._run_check("--release-root", str(staging), str(self.root))
        self.assertEqual(restored.returncode, 0, restored.stderr)

        incomplete = self.root / "packing" / "notes"
        incomplete.mkdir(parents=True)
        (incomplete / "capsule.json").write_text(
            json.dumps({"role": "app", "name": "notes", "type": "wasm"}),
            encoding="utf-8",
        )
        self._pack_named_archive(staging, "notes", incomplete)
        refused_incomplete = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(refused_incomplete.returncode, 0)
        self.assertIn("unknown capsule schema", refused_incomplete.stderr)

    def test_release_root_accepts_an_in_budget_manifest_over_1_mib(self) -> None:
        # perf1u1-r14 finding 2: archive_manifest must use the existing 64 MiB
        # capsule.json admission limit, then apply the 2 MiB bundle budget to
        # the combined bytes. A padded in-budget Documents manifest is valid.
        self.assertEqual(budget.MAX_ARCHIVE_MANIFEST_BYTES, 64 * 1024 * 1024)
        manifest_path = self.capsule / "capsule.json"
        original = manifest_path.read_bytes()
        padded = original + (b" " * (1024 * 1024 + 1))
        self.assertGreater(len(padded), 1024 * 1024)
        manifest_path.write_bytes(padded)
        entry = self.capsule / "documents.component.wasm"
        entry.write_bytes(b"ok")
        total = (
            manifest_path.stat().st_size
            + entry.stat().st_size
            + sum(
                (self.capsule / "icons" / f"icon-{size}.png").stat().st_size
                for size in (32, 64, 128, 256)
            )
        )
        self.assertLessEqual(total, 2 * 1024 * 1024)
        staging = self._release_staging({})
        archive = staging / "artifacts" / "documents.tar.gz"
        self._write_documents_archive(archive, b"ok")
        ok = self._run_check("--release-root", str(staging), str(self.root))
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertIn("measured standard app archive documents.tar.gz", ok.stdout)

        over_limit = original + (b" " * (64 * 1024 * 1024 + 1 - len(original)))
        self.assertEqual(len(over_limit), 64 * 1024 * 1024 + 1)
        manifest_path.write_bytes(over_limit)
        self._write_documents_archive(archive, b"ok")
        refused = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("capsule.json", refused.stderr)

    def test_prepare_build_and_promote_build_refuse_manifest_drift(self) -> None:
        build_root = self.root / "build-root"
        prepared = self._run_check(
            "--prepare-build", str(self.capsule), str(self.root), str(build_root)
        )
        self.assertEqual(prepared.returncode, 0, prepared.stderr)
        entrypoint, contract, digest = prepared.stdout.strip().split("\t")
        self.assertEqual(entrypoint, "documents.component.wasm")
        self.assertEqual(contract, "elastos:bus@2.0.0")
        self.assertRegex(digest, r"^[0-9a-f]{64}$")
        staged = self.root / "staged.component.wasm"
        staged.write_bytes(b"ok")
        (self.capsule / "capsule.json").write_text(
            (self.capsule / "capsule.json").read_text(encoding="utf-8") + "\n",
            encoding="utf-8",
        )
        refused = self._run_check(
            "--promote-build",
            str(self.capsule),
            str(self.root),
            str(build_root),
            str(staged),
            str(self.capsule),
        )
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("capsule.json changed during the build", refused.stderr)
        self.assertFalse((self.capsule / "documents.component.wasm").exists())

    def test_build_component_capsule_refuses_a_non_hex_manifest_digest(self) -> None:
        if not HAS_POSIX_BASH:
            self.skipTest("POSIX bash is required")
        script = (ROOT / "scripts" / "build-component-capsule.sh").read_text(encoding="utf-8")
        start = script.index('ENTRYPOINT="${BUILD_META%%')
        end = script.index("# Production builds write beside the sources.")
        block = script[start:end]
        refused = subprocess.run(
            [
                "/bin/bash",
                "-c",
                "set -euo pipefail\n"
                "BUILD_META=$'documents.component.wasm\\telastos:bus@2.0.0\\tnot-a-digest'\n"
                + block,
            ],
            capture_output=True,
            text=True,
            check=False,
            timeout=10,
        )
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn(
            "capsule.json digest from the component builder is not a SHA-256 hex digest",
            refused.stderr,
        )
        digest = "a" * 64
        accepted = subprocess.run(
            [
                "/bin/bash",
                "-c",
                "set -euo pipefail\n"
                f"BUILD_META=$'documents.component.wasm\\telastos:bus@2.0.0\\t{digest}'\n"
                + block
                + 'printf \'%s\\n\' "$MANIFEST_SHA256"\n',
            ],
            capture_output=True,
            text=True,
            check=False,
            timeout=10,
        )
        self.assertEqual(accepted.returncode, 0, accepted.stderr)
        self.assertEqual(accepted.stdout.strip(), "a" * 64)


class DesignPassClosureTests(unittest.TestCase):
    def setUp(self) -> None:
        StandardAppBundleBudgetTests.setUp(self)

    def tearDown(self) -> None:
        StandardAppBundleBudgetTests.tearDown(self)

    def _run_check(self, *args: str) -> subprocess.CompletedProcess[str]:
        return StandardAppBundleBudgetTests._run_check(self, *args)

    def _require_symlinks(self) -> None:
        StandardAppBundleBudgetTests._require_symlinks(self)

    def _release_staging(self, extra: dict[str, bytes]) -> pathlib.Path:
        return StandardAppBundleBudgetTests._release_staging(self, extra)

    def _pack_named_archive(
        self, staging: pathlib.Path, name: str, folder: pathlib.Path
    ) -> None:
        StandardAppBundleBudgetTests._pack_named_archive(self, staging, name, folder)

    def _write_documents_archive(self, archive: pathlib.Path, component: bytes) -> None:
        StandardAppBundleBudgetTests._write_documents_archive(self, archive, component)

    def _run_archive(self, archive: pathlib.Path) -> subprocess.CompletedProcess[str]:
        return StandardAppBundleBudgetTests._run_archive(self, archive)

    def _add_archive_file(
        self, tar: tarfile.TarFile, name: str, payload: bytes = b"x"
    ) -> None:
        StandardAppBundleBudgetTests._add_archive_file(self, tar, name, payload)

    def test_shared_vectors_match_python_path_and_budget_decisions(self) -> None:
        vectors = json.loads(
            (ROOT / "elastos" / "tests" / "fixtures" / "standard-app-bundle-vectors.json").read_text(
                encoding="utf-8"
            )
        )
        for row in vectors["paths"]:
            with self.subTest(path=row):
                if row["accept"]:
                    budget.safe_relative_parts(
                        row["raw"], row["field"], "vector", trim=row["trim"]
                    )
                else:
                    with self.assertRaises(SystemExit):
                        budget.safe_relative_parts(
                            row["raw"], row["field"], "vector", trim=row["trim"]
                        )
        budget_path = self.root / "elastos" / "perf-budgets.json"
        for row in vectors["budgets"]:
            with self.subTest(budget=row["json"]):
                budget_path.write_text(row["json"], encoding="utf-8")
                if row["accept"]:
                    self.assertEqual(budget.load_budget(self.root)[0], row["mib"])
                else:
                    with self.assertRaises(SystemExit):
                        budget.load_budget(self.root)

    def test_path_whitespace_and_character_vectors_refuse_on_icon_and_entrypoint(self) -> None:
        for raw in (
            "\u0085icons",
            "\u001cicons",
            "\u001dicons",
            "\u001eicons",
            "\u001ficons",
            "\u00a0icons",
            "\u2028icons",
            "\u2029icons",
            "\ufefficons",
            "icons\\x",
            "icons:alt",
            "a\tb",
            "a\nb",
            "a\rb",
            "a//b",
            "../icons",
            "/icons",
            "C:icons",
        ):
            with self.subTest(raw=raw):
                with self.assertRaises(SystemExit):
                    budget.safe_relative_parts(raw, "icon", "label", trim=True)
                with self.assertRaises(SystemExit):
                    budget.safe_relative_parts(raw + ".component.wasm", "entrypoint", "label")

    def test_budget_requires_four_positive_u64_keys(self) -> None:
        budget_path = self.root / "elastos" / "perf-budgets.json"
        budget_path.write_text(json.dumps({"standard_app_bundle_mib": 2}), encoding="utf-8")
        with self.assertRaises(SystemExit):
            budget.load_budget(self.root)
        payload = dict(FOUR_KEY_BUDGET)
        payload["home_idle_ram_mib"] = 1 << 64
        budget_path.write_text(json.dumps(payload), encoding="utf-8")
        with self.assertRaises(SystemExit):
            budget.load_budget(self.root)

    def test_manifest_json_strictness_refuses_bom_duplicates_and_invalid_utf8(self) -> None:
        manifest_path = self.capsule / "capsule.json"
        original = manifest_path.read_bytes()
        (self.capsule / "documents.component.wasm").write_bytes(b"ok")
        for payload in (
            b"\xef\xbb\xbf" + original,
            original.replace(b'"role": "viewer"', b'"role": "viewer", "role": "app"', 1),
            original.replace(b'"documents"', b'"doc\xffuments"', 1),
            b'{"schema":"elastos.capsule/v1","name":"documents","version":"0.2.0","role":"viewer","type":"wasm","execution":"component","runtime_abi":"elastos.component/v1","bus_contract":"elastos:bus@2.0.0","entrypoint":"documents.component.wasm","wit_world_sha256":"'
            + json.loads(original)["wit_world_sha256"].encode()
            + b'","providers":{"a":1,"a":2}}',
        ):
            manifest_path.write_bytes(payload)
            with self.assertRaises(SystemExit):
                budget.check_capsule(self.capsule, self.root)

    def test_check_capsule_accounts_manifest_bytes_from_the_parsed_buffer(self) -> None:
        entry = self.capsule / "documents.component.wasm"
        entry.write_bytes(b"ok")
        manifest_path = self.capsule / "capsule.json"
        original = manifest_path.read_bytes()
        reads = {"count": 0}
        real_read = budget.read_confined_file

        def hooked(root, parts, label, *, max_bytes):
            data = real_read(root, parts, label, max_bytes=max_bytes)
            if parts == ["capsule.json"]:
                reads["count"] += 1
                manifest_path.write_bytes(original + b" " * 100)
            return data

        budget.read_confined_file = hooked
        try:
            snapshot = budget.check_capsule(self.capsule, self.root, entry)
        finally:
            budget.read_confined_file = real_read
            manifest_path.write_bytes(original)
        self.assertEqual(reads["count"], 1)
        self.assertEqual(len(snapshot.manifest_bytes), len(original))

    def test_prepare_and_promote_refuse_icon_inflation_during_cargo(self) -> None:
        build_root = self.root / "build-root"
        prepared = self._run_check(
            "--prepare-build", str(self.capsule), str(self.root), str(build_root)
        )
        self.assertEqual(prepared.returncode, 0, prepared.stderr)
        icon = self.capsule / "icons" / "icon-32.png"
        icon.write_bytes(icon.read_bytes() + b"\0" * (2 * 1024 * 1024))
        staged = self.root / "staged.component.wasm"
        staged.write_bytes(b"ok")
        refused = self._run_check(
            "--promote-build",
            str(self.capsule),
            str(self.root),
            str(build_root),
            str(staged),
            str(self.capsule),
        )
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("changed during the build", refused.stderr)
        self.assertFalse((self.capsule / "documents.component.wasm").exists())

    def test_release_root_opens_each_archive_once(self) -> None:
        staging = self._release_staging({})
        opens = {"count": 0}
        real_open = budget._open_archive_handle

        def counted(archive):
            opens["count"] += 1
            return real_open(archive)

        budget._open_archive_handle = counted
        try:
            budget.check_release_root(staging, self.root)
        finally:
            budget._open_archive_handle = real_open
        self.assertEqual(opens["count"], 2)

    def test_installed_capsules_dir_measures_the_installed_tree(self) -> None:
        installed = self.root / "installed" / "capsules"
        installed.mkdir(parents=True)
        shutil.copytree(self.capsule, installed / "documents")
        (installed / "documents" / "documents.component.wasm").write_bytes(b"ok")
        ok = self._run_check("--installed-capsules-dir", str(installed), str(self.root))
        self.assertEqual(ok.returncode, 0, ok.stderr)
        (installed / "documents" / "documents.component.wasm").write_bytes(
            b"\0" * (2 * 1024 * 1024 + 1)
        )
        over = self._run_check("--installed-capsules-dir", str(installed), str(self.root))
        self.assertNotEqual(over.returncode, 0)
        self.assertIn("2 MiB", over.stderr)

    def test_read_regular_file_refuses_oversized_inputs(self) -> None:
        path = self.root / "elastos" / "perf-budgets.json"
        path.write_bytes(b"{" + b" " * (1024 * 1024) + b"}")
        with self.assertRaises(SystemExit) as raised:
            budget.read_regular_file(path, "budget", max_bytes=1024 * 1024)
        self.assertIn("exceeds", str(raised.exception))

    def test_symlinked_capsule_directory_is_refused(self) -> None:
        self._require_symlinks()
        outside = self.root / "outside-documents"
        shutil.copytree(self.capsule, outside)
        linked = self.root / "capsules" / "linked"
        os.symlink(outside, linked, target_is_directory=True)
        with self.assertRaises(SystemExit) as raised:
            budget.source_standard_apps(self.root)
        self.assertIn("must not be a symlink", str(raised.exception))

    def test_regular_file_beside_capsule_folders_is_skipped(self) -> None:
        (self.root / "capsules" / ".DS_Store").write_text("Finder metadata", encoding="utf-8")
        (self.capsule / "documents.component.wasm").write_bytes(b"ok")
        found = budget.source_standard_apps(self.root)
        self.assertIn("documents", found)

    def test_archive_descriptor_refuses_symlink_and_fifo_swap(self) -> None:
        archive = self.root / "documents.tar.gz"
        self._write_documents_archive(archive, b"ok")
        if HAS_SYMLINKS:
            link = self.root / "linked-documents.tar.gz"
            os.symlink(archive, link)
            with self.assertRaises(SystemExit):
                budget.inspect_release_archive(link, "documents", self.root, require_standard_app=True)
        if HAS_MKFIFO:
            fifo = self.root / "fifo-documents.tar.gz"
            os.mkfifo(fifo)
            result = self._run_check("--archive", str(fifo), str(self.root), "documents")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("regular file", result.stderr)

    def test_archive_manifest_length_check_refuses_oversize_and_negative_size(self) -> None:
        archive = self.root / "huge-manifest.tar.gz"
        payload = b"{" + b" " * (64 * 1024 * 1024) + b"}"
        with tarfile.open(archive, "w:gz") as tar:
            self._add_archive_file(tar, "documents/capsule.json", payload)
        result = self._run_archive(archive)
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(
            "capsule.json" in result.stderr or "bundle walk byte budget" in result.stderr,
            result.stderr,
        )

    def test_release_root_measures_nested_extract_path(self) -> None:
        staging = self._release_staging({})
        notes = self.root / "packing" / "notes"
        (notes / "icons").mkdir(parents=True)
        manifest = json.loads((self.capsule / "capsule.json").read_text(encoding="utf-8"))
        manifest["name"] = "notes"
        manifest["entrypoint"] = "notes.component.wasm"
        (notes / "capsule.json").write_text(json.dumps(manifest), encoding="utf-8")
        for size in (32, 64, 128, 256):
            shutil.copy(self.capsule / "icons" / f"icon-{size}.png", notes / "icons")
        (notes / "notes.component.wasm").write_bytes(b"\0" * (2 * 1024 * 1024 + 1))
        archive = staging / "artifacts" / "notes.tar.gz"
        with tarfile.open(archive, "w:gz", format=tarfile.PAX_FORMAT) as tar:
            tar.add(notes, arcname="apps/notes")
        inventory = json.loads((staging / "components.json").read_text(encoding="utf-8"))
        inventory["external"]["notes"] = {
            "install_path": "capsules/notes",
            "platforms": {
                "*": {
                    "release_path": "notes.tar.gz",
                    "extract_path": "apps/notes",
                    "install_path": "capsules/notes",
                }
            },
        }
        (staging / "components.json").write_text(json.dumps(inventory), encoding="utf-8")
        refused = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("2 MiB", refused.stderr)

    def test_leading_stray_member_still_resolves_extract_path(self) -> None:
        archive = self.root / "stray-documents.tar.gz"
        self._write_documents_archive(archive, b"ok")
        with tarfile.open(archive, "w:gz", format=tarfile.PAX_FORMAT) as tar:
            self._add_archive_file(tar, "meta/readme.txt", b"meta")
            tar.add(self.capsule, arcname="documents")
        ok = self._run_check("--archive", str(archive), str(self.root), "documents")
        self.assertEqual(ok.returncode, 0, ok.stderr)

    def test_duplicate_tar_members_are_refused(self) -> None:
        archive = self.root / "dup-documents.tar.gz"
        with tarfile.open(archive, "w:gz", format=tarfile.PAX_FORMAT) as tar:
            self._add_archive_file(tar, "documents/capsule.json", b'{"role":"viewer"}')
            tar.add(self.capsule, arcname="documents")
            (self.capsule / "documents.component.wasm").write_bytes(b"ok")
            tar.add(self.capsule / "documents.component.wasm", arcname="documents/documents.component.wasm")
        result = self._run_archive(archive)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("duplicate member", result.stderr)

    def test_release_root_fails_closed_on_malformed_and_missing_archives(self) -> None:
        staging = self._release_staging({})
        contradictory = self.root / "packing" / "odd"
        contradictory.mkdir(parents=True)
        (contradictory / "capsule.json").write_text(
            json.dumps(
                {
                    "schema": "elastos.capsule/v1",
                    "version": "0.1.0",
                    "name": "odd",
                    "role": "app",
                    "type": "wasm",
                    "execution": "web-projection",
                    "runtime_abi": "elastos.runtime-projection/v1",
                    "bus_contract": "elastos:bus@2.0.0",
                    "entrypoint": "browser/index.html",
                }
            ),
            encoding="utf-8",
        )
        self._pack_named_archive(staging, "odd", contradictory)
        refused = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(refused.returncode, 0)

        missing_manifest = staging / "artifacts" / "emptycap.tar.gz"
        with tarfile.open(missing_manifest, "w:gz") as tar:
            self._add_archive_file(tar, "emptycap/readme.txt", b"x")
        inventory = json.loads((staging / "components.json").read_text(encoding="utf-8"))
        inventory["external"]["emptycap"] = {
            "install_path": "capsules/emptycap",
            "platforms": {"*": {"release_path": "emptycap.tar.gz", "extract_path": "emptycap"}},
        }
        (staging / "components.json").write_text(json.dumps(inventory), encoding="utf-8")
        refused_missing_manifest = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(refused_missing_manifest.returncode, 0)

        (staging / "artifacts" / "documents.tar.gz").unlink()
        missing = self._run_check("--release-root", str(staging), str(self.root), "--platform", "darwin-arm64")
        self.assertNotEqual(missing.returncode, 0)
        self.assertIn("missing", missing.stderr)

    def test_release_root_platform_scopes_inventory_and_capsules_section(self) -> None:
        staging = self._release_staging({"notes": b"ok"})
        inventory = json.loads((staging / "components.json").read_text(encoding="utf-8"))
        inventory["capsules"] = {
            "notes": {
                "install_path": "capsules/notes",
                "platforms": {
                    "linux-amd64": {
                        "release_path": "notes-linux.tar.gz",
                        "extract_path": "notes",
                    }
                },
            }
        }
        inventory["external"]["notes"]["platforms"] = {
            "darwin-arm64": {"release_path": "notes.tar.gz", "extract_path": "notes"}
        }
        (staging / "components.json").write_text(json.dumps(inventory), encoding="utf-8")
        ok = self._run_check(
            "--release-root", str(staging), str(self.root), "--platform", "darwin-arm64"
        )
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertIn("notes.tar.gz", ok.stdout)
        self.assertNotIn("notes-linux.tar.gz", ok.stdout)

    def test_source_standard_apps_fail_closed_on_duplicate_names(self) -> None:
        clone = self.root / "elastos" / "capsules" / "documents"
        shutil.copytree(self.capsule, clone)
        with self.assertRaises(SystemExit) as raised:
            budget.source_standard_apps(self.root)
        self.assertIn("duplicate capsule name", str(raised.exception))

    def test_archive_refuses_empty_member_segments(self) -> None:
        with self.assertRaises(SystemExit) as raised:
            budget.archive_member_parts("documents//capsule.json", "documents.tar.gz")
        self.assertIn("must stay in its capsule", str(raised.exception))

    def test_release_root_exempts_valid_bus_v1_and_refuses_spoofed_hash(self) -> None:
        staging = self._release_staging({})
        bus_v1 = self.root / "packing" / "legacy"
        bus_v1.mkdir(parents=True)
        manifest = json.loads((self.capsule / "capsule.json").read_text(encoding="utf-8"))
        manifest["name"] = "legacy"
        manifest["entrypoint"] = "legacy.component.wasm"
        manifest["bus_contract"] = "elastos:bus@v1"
        wit = (self.root / "elastos" / "wit" / "elastos-bus-v1.wit").read_bytes()
        manifest["wit_world_sha256"] = hashlib.sha256(wit).hexdigest()
        (bus_v1 / "capsule.json").write_text(json.dumps(manifest), encoding="utf-8")
        (bus_v1 / "legacy.component.wasm").write_bytes(b"\0" * (3 * 1024 * 1024))
        self._pack_named_archive(staging, "legacy", bus_v1)
        inventory = json.loads((staging / "components.json").read_text(encoding="utf-8"))
        inventory["external"]["legacy"] = {
            "install_path": "capsules/legacy",
            "platforms": {"*": {"release_path": "legacy.tar.gz", "extract_path": "legacy"}},
        }
        (staging / "components.json").write_text(json.dumps(inventory), encoding="utf-8")
        ok = self._run_check("--release-root", str(staging), str(self.root))
        self.assertEqual(ok.returncode, 0, ok.stderr)
        manifest["wit_world_sha256"] = "0" * 64
        (bus_v1 / "capsule.json").write_text(json.dumps(manifest), encoding="utf-8")
        self._pack_named_archive(staging, "legacy", bus_v1)
        refused = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("wit_world_sha256", refused.stderr)

    def test_second_standard_app_is_measured_by_repo_and_release_gates(self) -> None:
        notes = self.root / "capsules" / "notes"
        shutil.copytree(self.capsule, notes)
        manifest = json.loads((notes / "capsule.json").read_text(encoding="utf-8"))
        manifest["name"] = "notes"
        manifest["entrypoint"] = "notes.component.wasm"
        (notes / "capsule.json").write_text(json.dumps(manifest), encoding="utf-8")
        (self.capsule / "documents.component.wasm").write_bytes(b"ok")
        (notes / "notes.component.wasm").write_bytes(b"ok")
        repo_ok = self._run_check("--repo-root", str(self.root), "--require-built-components")
        self.assertEqual(repo_ok.returncode, 0, repo_ok.stderr)
        staging = self._release_staging({"notes": b"ok"})
        release_ok = self._run_check("--release-root", str(staging), str(self.root))
        self.assertEqual(release_ok.returncode, 0, release_ok.stderr)
        self.assertIn("notes.tar.gz", release_ok.stdout)
        (notes / "notes.component.wasm").write_bytes(b"\0" * (2 * 1024 * 1024 + 1))
        repo_over = self._run_check("--repo-root", str(self.root), "--require-built-components")
        self.assertNotEqual(repo_over.returncode, 0)
        self.assertIn("2 MiB", repo_over.stderr)

    def test_repo_root_cli_matches_directory_budget_gate(self) -> None:
        (self.capsule / "documents.component.wasm").write_bytes(b"ok")
        ok = self._run_check("--repo-root", str(self.root))
        self.assertEqual(ok.returncode, 0, ok.stderr)
        (self.capsule / "documents.component.wasm").write_bytes(b"\0" * (2 * 1024 * 1024 + 1))
        over = self._run_check("--repo-root", str(self.root), "--require-built-components")
        self.assertNotEqual(over.returncode, 0)
        self.assertIn("2 MiB", over.stderr)

    def test_release_root_requires_declared_extract_path(self) -> None:
        staging = self._release_staging({})
        inventory = json.loads((staging / "components.json").read_text(encoding="utf-8"))
        del inventory["external"]["documents"]["platforms"]["*"]["extract_path"]
        (staging / "components.json").write_text(json.dumps(inventory), encoding="utf-8")
        refused = self._run_check("--release-root", str(staging), str(self.root))
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("extract_path", refused.stderr)

    def test_archive_cli_requires_extract_path(self) -> None:
        archive = self.root / "documents.tar.gz"
        self._write_documents_archive(archive, b"ok")
        refused = subprocess.run(
            [
                sys.executable,
                "-I",
                str(pathlib.Path(__file__).resolve().parent / "standard_app_bundle_budget.py"),
                "--archive",
                str(archive),
                str(self.root),
            ],
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("extract_path", refused.stderr)

    def test_builder_scan_refuses_fifo_and_oversized_staged_component(self) -> None:
        staged = self.root / "staged.component.wasm"
        staged.write_bytes(b"ok")
        ok = self._run_check("--scan-staged", str(staged), str(self.root), str(self.root / "home"))
        self.assertEqual(ok.returncode, 0, ok.stderr)
        oversized = self.root / "huge.component.wasm"
        oversized.write_bytes(b"\0" * (64 * 1024 * 1024 + 1))
        over = self._run_check(
            "--scan-staged", str(oversized), str(self.root), str(self.root / "home")
        )
        self.assertNotEqual(over.returncode, 0)
        self.assertIn("exceeds", over.stderr)
        if HAS_MKFIFO:
            fifo = self.root / "fifo.component.wasm"
            os.mkfifo(fifo)
            blocked = self._run_check(
                "--scan-staged", str(fifo), str(self.root), str(self.root / "home")
            )
            self.assertNotEqual(blocked.returncode, 0)
            self.assertIn("regular file", blocked.stderr)

    def test_smoke_scripts_pack_every_source_standard_app(self) -> None:
        for relative in (
            "scripts/local-carrier-setup-smoke.sh",
            "scripts/home-frontdoor-smoke.sh",
        ):
            source = (ROOT / relative).read_text(encoding="utf-8")
            self.assertIn("source_standard_apps", source, relative)
            pack_at = source.index("def write_capsule_archive")
            packed = source[pack_at:]
            self.assertIn(
                "source_standard_apps",
                packed,
                f"{relative} must pack every source standard app, not a static documents list",
            )
            self.assertIn('"capsules"', packed, relative)
            for needle in ("source_standard_apps", '"capsules"'):
                self.assertIn(needle, packed, relative)
                self.assertNotIn(
                    needle,
                    packed.replace(needle, ""),
                    f"{relative} source-scan self-test: {needle} must fire",
                )

    def test_archive_inspect_streams_entrypoint_and_icon_bytes(self) -> None:
        archive = self.root / "documents.tar.gz"
        self._write_documents_archive(archive, b"ok")
        extracted: list[str] = []
        real_extract = tarfile.TarFile.extractfile

        def hooked(package: tarfile.TarFile, member: tarfile.TarInfo):
            extracted.append(member.name.replace("\\", "/"))
            return real_extract(package, member)

        tarfile.TarFile.extractfile = hooked
        try:
            budget.inspect_release_archive(
                archive, "documents", self.root, require_standard_app=True
            )
        finally:
            tarfile.TarFile.extractfile = real_extract
        self.assertTrue(
            any(
                name.endswith("documents/capsule.json") or name == "documents/capsule.json"
                for name in extracted
            ),
            extracted,
        )
        self.assertTrue(
            any(name.endswith("documents.component.wasm") for name in extracted),
            extracted,
        )
        self.assertTrue(
            any(name.endswith("icons/icon-32.png") for name in extracted),
            extracted,
        )

    def test_archive_with_more_than_64_members_still_measures(self) -> None:
        archive = self.root / "many-small-documents.tar.gz"
        self._write_documents_archive(archive, b"ok")
        with tarfile.open(archive, "w:gz", format=tarfile.PAX_FORMAT) as tar:
            tar.add(self.capsule, arcname="documents")
            for index in range(70):
                self._add_archive_file(tar, f"documents/extra-{index}.txt", b"x")
        ok = self._run_archive(archive)
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self._write_documents_archive(archive, b"\0" * (2 * 1024 * 1024 + 1))
        with tarfile.open(archive, "w:gz", format=tarfile.PAX_FORMAT) as tar:
            tar.add(self.capsule, arcname="documents")
            for index in range(70):
                self._add_archive_file(tar, f"documents/extra-{index}.txt", b"x")
        over = self._run_archive(archive)
        self.assertNotEqual(over.returncode, 0)
        self.assertIn("2 MiB", over.stderr)

    def test_archive_refuses_negative_member_size(self) -> None:
        archive = self.root / "negative-size-documents.tar.gz"
        self._write_documents_archive(archive, b"ok")
        real_open = tarfile.open

        class NegativeSize:
            def __init__(self, package: tarfile.TarFile) -> None:
                self._package = package

            def __iter__(self):
                for member in self._package:
                    if member.isfile() and member.name.endswith("capsule.json"):
                        member.size = -1
                    yield member

            def extractfile(self, member):
                return self._package.extractfile(member)

            def __enter__(self):
                self._package.__enter__()
                return self

            def __exit__(self, *args):
                return self._package.__exit__(*args)

        def hooked(*args, **kwargs):
            return NegativeSize(real_open(*args, **kwargs))

        tarfile.open = hooked
        try:
            with self.assertRaises(SystemExit) as raised:
                budget.inspect_release_archive(
                    archive, "documents", self.root, require_standard_app=True
                )
        finally:
            tarfile.open = real_open
        self.assertIn("invalid size", str(raised.exception))

    def test_installed_capsules_dir_refuses_symlink_root(self) -> None:
        self._require_symlinks()
        installed = self.root / "installed-capsules"
        real = self.root / "real-installed"
        real.mkdir()
        shutil.copytree(self.capsule, real / "documents")
        (real / "documents" / "documents.component.wasm").write_bytes(b"ok")
        os.symlink(real, installed, target_is_directory=True)
        refused = self._run_check(
            "--installed-capsules-dir", str(installed), str(self.root)
        )
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("must not be a symlink", refused.stderr)

    def test_helper_refuses_symlink_invocation(self) -> None:
        self._require_symlinks()
        helper = pathlib.Path(__file__).resolve().parent / "standard_app_bundle_budget.py"
        link = self.root / "linked-budget-helper.py"
        os.symlink(helper, link)
        (self.capsule / "documents.component.wasm").write_bytes(b"ok")
        result = subprocess.run(
            [sys.executable, "-I", str(link), "--repo-root", str(self.root)],
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertIn("must not be a symlink", result.stderr)

    def test_web_projection_requires_projections_list(self) -> None:
        web_dir = self.root / "web-missing-projections"
        web_dir.mkdir()
        (web_dir / "capsule.json").write_text(
            json.dumps(
                {
                    "schema": "elastos.capsule/v1",
                    "version": "0.1.0",
                    "name": "web-missing-projections",
                    "role": "app",
                    "type": "wasm",
                    "execution": "web-projection",
                    "runtime_abi": "elastos.runtime-projection/v1",
                    "entrypoint": "browser/index.html",
                }
            ),
            encoding="utf-8",
        )
        with self.assertRaises(SystemExit) as raised:
            budget.check_capsule(web_dir, self.root)
        self.assertIn("web projection", str(raised.exception))

if __name__ == "__main__":
    unittest.main()
