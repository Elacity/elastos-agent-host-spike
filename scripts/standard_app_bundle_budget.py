#!/usr/bin/env python3
"""Refuse Bus v2 app/viewer capsule bundles over the PERF-1 standard_app_bundle_mib budget."""

from __future__ import annotations

import json
import os
import pathlib
import stat
import sys


BYTES_PER_MIB = 1024 * 1024
BUNDLE_WALK_MAX_TOTAL_BYTES = 64 * BYTES_PER_MIB
MAX_U64 = (1 << 64) - 1


def load_budget(root: pathlib.Path) -> tuple[int, int]:
    path = root / "elastos" / "perf-budgets.json"
    try:
        budgets = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as err:
        raise SystemExit(f"{path}: cannot read perf-budgets.json: {err}") from err
    if not isinstance(budgets, dict):
        raise SystemExit(f"{path}: perf-budgets.json must be a JSON object")
    mib = budgets.get("standard_app_bundle_mib")
    if type(mib) is not int or mib <= 0:
        raise SystemExit(f"{path}: standard_app_bundle_mib must be a positive integer")
    if mib > MAX_U64 // BYTES_PER_MIB:
        raise SystemExit(f"{path}: standard_app_bundle_mib overflows a byte budget")
    bytes_limit = mib * BYTES_PER_MIB
    if bytes_limit > BUNDLE_WALK_MAX_TOTAL_BYTES:
        raise SystemExit(
            f"{path}: standard_app_bundle_mib ({mib} MiB) exceeds bundle walk byte budget "
            f"({BUNDLE_WALK_MAX_TOTAL_BYTES} bytes)"
        )
    return mib, bytes_limit


def is_standard_app_bundle(manifest: dict) -> bool:
    return (
        manifest.get("role") in ("app", "viewer")
        and manifest.get("execution") == "component"
        and manifest.get("bus_contract") == "elastos:bus@2.0.0"
    )


def safe_relative_parts(
    raw: object, field_name: str, label: str, *, trim: bool = False
) -> list[str]:
    if not isinstance(raw, str):
        raise SystemExit(f"{label}: standard app bundle {field_name} must be a string path")
    value = raw.strip() if trim else raw
    if not value or not value.strip():
        raise SystemExit(f"{label}: standard app bundle {field_name} must not be empty")
    if "\0" in value:
        raise SystemExit(f"{label}: standard app bundle {field_name} contains a NUL byte")
    if (
        value.startswith("/")
        or value.startswith("\\")
        or (len(value) >= 2 and value[1] == ":" and value[0].isalpha())
    ):
        raise SystemExit(f"{label}: standard app bundle {field_name} must be a relative path")
    parts = value.replace("\\", "/").split("/")
    if any(part in ("", ".", "..") for part in parts):
        raise SystemExit(
            f"{label}: standard app bundle {field_name} must not contain empty, '.' or '..' segments"
        )
    return parts


def relative_parts_under(
    path: pathlib.Path, confine_root: pathlib.Path, label: str
) -> list[str]:
    if ".." in path.parts:
        try:
            rel_direct = path.relative_to(confine_root)
        except ValueError as err:
            raise SystemExit(
                f"{label}: standard app bundle file {path.name} must stay in its capsule"
            ) from err
        if ".." in rel_direct.parts:
            raise SystemExit(
                f"{label}: standard app bundle file {path.name} must stay in its capsule"
            )
        return safe_relative_parts(rel_direct.as_posix(), "entrypoint", label)
    root_abs = pathlib.Path(os.path.abspath(confine_root))
    root_resolved = confine_root.resolve()
    path_abs = pathlib.Path(os.path.abspath(path))
    rel: pathlib.Path | None = None
    for base in (root_abs, root_resolved):
        try:
            rel = path_abs.relative_to(base)
            break
        except ValueError:
            continue
    if rel is None:
        raise SystemExit(
            f"{label}: standard app bundle file {path.name} must stay in its capsule"
        )
    return safe_relative_parts(rel.as_posix(), "entrypoint", label)


def regular_file_size_parts(
    confine_root: pathlib.Path, parts: list[str], label: str
) -> int:
    root = confine_root.resolve()
    cursor = root
    rel_display = "/".join(parts)
    meta = None
    for index, part in enumerate(parts):
        cursor = cursor / part
        is_leaf = index == len(parts) - 1
        try:
            meta = cursor.lstat()
        except FileNotFoundError as err:
            raise SystemExit(
                f"{label}: missing standard app bundle file {rel_display}"
            ) from err
        except OSError as err:
            raise SystemExit(
                f"{label}: cannot inspect standard app bundle file {rel_display}: {err}"
            ) from err
        if stat.S_ISLNK(meta.st_mode):
            raise SystemExit(
                f"{label}: standard app bundle file {rel_display} must not be a symlink"
            )
        if is_leaf:
            if not stat.S_ISREG(meta.st_mode):
                raise SystemExit(
                    f"{label}: standard app bundle file {rel_display} must be a regular file"
                )
        elif not stat.S_ISDIR(meta.st_mode):
            raise SystemExit(
                f"{label}: standard app bundle path {rel_display} has a non-directory parent"
            )
    resolved = cursor.resolve()
    if resolved != root and not str(resolved).startswith(str(root) + os.sep):
        raise SystemExit(
            f"{label}: standard app bundle file {rel_display} must stay in its capsule"
        )
    assert meta is not None
    return meta.st_size


def bundle_total(
    capsule_dir: pathlib.Path,
    manifest: dict,
    entrypoint: pathlib.Path | None = None,
    out_dir: pathlib.Path | None = None,
) -> int:
    label = str(capsule_dir.resolve())
    total = regular_file_size_parts(capsule_dir, ["capsule.json"], label)
    entry_root = out_dir if out_dir is not None else capsule_dir
    if entrypoint is not None:
        entry_parts = relative_parts_under(entrypoint, entry_root, label)
    else:
        entry_parts = safe_relative_parts(manifest.get("entrypoint"), "entrypoint", label)
    total += regular_file_size_parts(entry_root, entry_parts, label)
    icon = manifest.get("icon")
    if icon is not None:
        icon_parts = safe_relative_parts(icon, "icon", label, trim=True)
        for size in (32, 64, 128, 256):
            total += regular_file_size_parts(
                capsule_dir, [*icon_parts, f"icon-{size}.png"], label
            )
    return total


def check_capsule(
    capsule_dir: pathlib.Path,
    root: pathlib.Path,
    entrypoint: pathlib.Path | None = None,
    out_dir: pathlib.Path | None = None,
) -> None:
    manifest_path = capsule_dir / "capsule.json"
    label = str(capsule_dir.resolve())
    regular_file_size_parts(capsule_dir, ["capsule.json"], label)
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as err:
        raise SystemExit(f"{manifest_path}: cannot read capsule.json: {err}") from err
    if not isinstance(manifest, dict):
        raise SystemExit(f"{manifest_path}: capsule.json must be a JSON object")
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
