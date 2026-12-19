#!/usr/bin/env python3
"""Refuse Bus v2 app/viewer capsule bundles over the PERF-1 standard_app_bundle_mib budget."""

from __future__ import annotations

import json
import os
import pathlib
import stat
import sys


def load_budget(root: pathlib.Path) -> tuple[int, int]:
    path = root / "elastos" / "perf-budgets.json"
    budgets = json.loads(path.read_text(encoding="utf-8"))
    mib = budgets.get("standard_app_bundle_mib")
    if type(mib) is not int or mib <= 0:
        raise SystemExit(f"{path}: standard_app_bundle_mib must be a positive integer")
    return mib, mib * 1024 * 1024


def is_standard_app_bundle(manifest: dict) -> bool:
    return (
        manifest.get("role") in ("app", "viewer")
        and manifest.get("execution") == "component"
        and manifest.get("bus_contract") == "elastos:bus@2.0.0"
    )


def regular_file_size(path: pathlib.Path, confine_root: pathlib.Path, label: str) -> int:
    try:
        meta = path.lstat()
    except FileNotFoundError as err:
        raise SystemExit(f"{label}: missing standard app bundle file {path.name}") from err
    if stat.S_ISLNK(meta.st_mode):
        raise SystemExit(f"{label}: standard app bundle file {path.name} must not be a symlink")
    if not stat.S_ISREG(meta.st_mode):
        raise SystemExit(f"{label}: standard app bundle file {path.name} must be a regular file")
    resolved = path.resolve()
    root = confine_root.resolve()
    if resolved != root and not str(resolved).startswith(str(root) + os.sep):
        raise SystemExit(
            f"{label}: standard app bundle file {path.name} must stay in its capsule"
        )
    return meta.st_size


def bundle_total(
    capsule_dir: pathlib.Path,
    manifest: dict,
    entrypoint: pathlib.Path | None = None,
    out_dir: pathlib.Path | None = None,
) -> int:
    capsule_dir = capsule_dir.resolve()
    label = str(capsule_dir)
    total = regular_file_size(capsule_dir / "capsule.json", capsule_dir, label)
    entry = entrypoint if entrypoint is not None else capsule_dir / manifest["entrypoint"]
    if entrypoint is not None:
        entry_root = out_dir if out_dir is not None else entrypoint.parent
    else:
        entry_root = capsule_dir
    total += regular_file_size(entry, entry_root, label)
    icon = manifest.get("icon")
    if icon is not None and not isinstance(icon, str):
        raise SystemExit(f"{label}: standard app bundle icon must be a string path")
    if isinstance(icon, str):
        for size in (32, 64, 128, 256):
            total += regular_file_size(
                capsule_dir / icon / f"icon-{size}.png", capsule_dir, label
            )
    return total


def check_capsule(
    capsule_dir: pathlib.Path,
    root: pathlib.Path,
    entrypoint: pathlib.Path | None = None,
    out_dir: pathlib.Path | None = None,
) -> None:
    manifest_path = capsule_dir / "capsule.json"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if not is_standard_app_bundle(manifest):
        return
    mib, limit = load_budget(root)
    total = bundle_total(capsule_dir, manifest, entrypoint, out_dir)
    if total > limit:
        raise SystemExit(
            f"{manifest_path}: standard app bundle is {total} bytes; "
            f"the limit is {limit} bytes ({mib} MiB)"
        )


def main(argv: list[str]) -> int:
    if len(argv) not in (3, 4, 5):
        raise SystemExit(
            "usage: standard_app_bundle_budget.py <capsule-dir> <repo-root> "
            "[entrypoint [out-dir]]"
        )
    capsule_dir = pathlib.Path(argv[1])
    root = pathlib.Path(argv[2])
    entrypoint = pathlib.Path(argv[3]) if len(argv) >= 4 else None
    out_dir = pathlib.Path(argv[4]) if len(argv) == 5 else None
    check_capsule(capsule_dir, root, entrypoint, out_dir)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
