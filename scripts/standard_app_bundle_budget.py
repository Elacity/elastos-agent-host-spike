#!/usr/bin/env python3
"""Refuse Bus v2 app/viewer capsule bundles over the PERF-1 standard_app_bundle_mib budget."""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import stat
import sys
import tarfile


BYTES_PER_MIB = 1024 * 1024
BUNDLE_WALK_MAX_TOTAL_BYTES = 64 * BYTES_PER_MIB
MAX_U64 = (1 << 64) - 1
MAX_ARCHIVE_MEMBERS = 4096
MAX_MANIFEST_BYTES = BUNDLE_WALK_MAX_TOTAL_BYTES
MAX_SMALL_FILE_BYTES = 1 * BYTES_PER_MIB
MAX_ICON_BYTES = BUNDLE_WALK_MAX_TOTAL_BYTES
MAX_ARCHIVE_BYTES = BUNDLE_WALK_MAX_TOTAL_BYTES
MAX_ARCHIVE_MANIFEST_BYTES = BUNDLE_WALK_MAX_TOTAL_BYTES
VALID_ROLES = ("shell", "app", "viewer", "provider", "content")
VALID_COMPONENT_ROLES = ("shell", "app", "viewer", "provider")
VALID_BUS_CONTRACTS = ("elastos:bus@v1", "elastos:bus@2.0.0")
PROJECTION_CONTRACT = "elastos.runtime-projection/v1"
VALID_EXECUTIONS = (
    "web-projection",
    "component",
    "native-provider",
    "native-host",
    "microvm",
    "data",
)
VALID_RUNTIME_ABIS = (
    PROJECTION_CONTRACT,
    "elastos.component/v1",
    "elastos.provider-stdio/v1",
    "elastos.carrier-library/v1",
    "native-host",
    "microvm-linux",
    "data",
)
BUS_WIT_FILES = {
    "elastos:bus@v1": ("elastos", "wit", "elastos-bus-v1.wit"),
    "elastos:bus@2.0.0": ("elastos", "wit-bus-v2", "elastos-bus-v2.wit"),
}
REQUIRED_BUDGET_KEYS = (
    "capsule_cold_start_ms",
    "confined_worker_rss_overhead_mib",
    "standard_app_bundle_mib",
    "home_idle_ram_mib",
)
ASCII_TRIM_CHARS = " \t\n\r"
FORBIDDEN_PATH_CHARS = set(
    [chr(code) for code in range(0x20)]
    + ["\x7f", "\\", ":", "\0", "\u0085", "\u00a0", "\u2028", "\u2029", "\ufeff"]
)
PLATFORM_ALIASES = {
    "linux-amd64": ("x86_64-linux",),
    "linux-arm64": ("aarch64-linux",),
    "darwin-arm64": ("aarch64-darwin",),
}


def ascii_trim(value: str) -> str:
    return value.strip(ASCII_TRIM_CHARS)


def _open_flags(*, directory: bool = False) -> int:
    flags = os.O_RDONLY | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_BINARY", 0)
    flags |= getattr(os, "O_NONBLOCK", 0)
    flags |= getattr(os, "O_NOFOLLOW", 0)
    if directory:
        flags |= getattr(os, "O_DIRECTORY", 0)
    return flags


def _refuse_reparse(path: pathlib.Path, label: str) -> os.stat_result:
    try:
        meta = path.lstat()
    except FileNotFoundError as err:
        raise SystemExit(f"{label}: {path} must be a regular file") from err
    except OSError as err:
        raise SystemExit(f"{label}: cannot read {path}: {err}") from err
    if stat.S_ISLNK(meta.st_mode):
        raise SystemExit(f"{label}: {path} must not be a symlink; must be a regular file")
    if os.name == "nt" and getattr(meta, "st_file_attributes", 0) & 0x400:
        raise SystemExit(f"{label}: {path} must not be a symlink")
    return meta


def read_regular_file(
    path: pathlib.Path, label: str, *, max_bytes: int = MAX_MANIFEST_BYTES
) -> bytes:
    """Read a gate input only after checking it is a regular file.

    The path is inspected without following a link, then opened non-blocking
    (and without following a link) and checked again on the handle. A FIFO
    must not block the gate and a device must not stream into it. The read
    stops at max_bytes + 1 so an oversized file cannot exhaust memory.
    """
    meta = _refuse_reparse(path, label)
    if not stat.S_ISREG(meta.st_mode):
        raise SystemExit(f"{label}: {path} must be a regular file")
    if meta.st_size > max_bytes:
        raise SystemExit(f"{label}: {path} exceeds {max_bytes} bytes")
    try:
        fd = os.open(path, _open_flags())
    except OSError as err:
        raise SystemExit(f"{label}: cannot read {path}: {err}") from err
    with os.fdopen(fd, "rb") as handle:
        opened = os.fstat(handle.fileno())
        if not stat.S_ISREG(opened.st_mode):
            raise SystemExit(f"{label}: {path} must be a regular file")
        if opened.st_size > max_bytes:
            raise SystemExit(f"{label}: {path} exceeds {max_bytes} bytes")
        try:
            data = handle.read(max_bytes + 1)
        except OSError as err:
            raise SystemExit(f"{label}: cannot read {path}: {err}") from err
    if len(data) > max_bytes:
        raise SystemExit(f"{label}: {path} exceeds {max_bytes} bytes")
    return data


def open_regular_file_fd(root: pathlib.Path, parts: list[str], label: str) -> int:
    """Open a confined regular file by walking each parent without following links."""
    if not parts:
        raise SystemExit(f"{label}: standard app bundle path must stay in its capsule")
    if os.name == "nt" or not hasattr(os, "O_DIRECTORY"):
        cursor = root
        _refuse_reparse(root, label)
        if not root.is_dir():
            raise SystemExit(f"{label}: {root} must be a directory")
        for index, part in enumerate(parts):
            cursor = cursor / part
            meta = _refuse_reparse(cursor, label)
            last = index == len(parts) - 1
            if last:
                if not stat.S_ISREG(meta.st_mode):
                    raise SystemExit(f"{label}: {cursor} must be a regular file")
            elif not stat.S_ISDIR(meta.st_mode):
                raise SystemExit(f"{label}: {cursor} has a non-directory parent")
        try:
            return os.open(cursor, _open_flags())
        except OSError as err:
            raise SystemExit(f"{label}: cannot read {cursor}: {err}") from err

    try:
        # Follow a caller-chosen repository-root alias. Links inside the tree
        # stay refused by the O_NOFOLLOW walk below.
        root_flags = os.O_RDONLY | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_DIRECTORY", 0)
        root_flags |= getattr(os, "O_NONBLOCK", 0)
        dir_fd = os.open(root, root_flags)
    except OSError as err:
        raise SystemExit(f"{label}: cannot read {root}: {err}") from err
    try:
        for part in parts[:-1]:
            try:
                meta = os.stat(part, dir_fd=dir_fd, follow_symlinks=False)
            except FileNotFoundError as err:
                raise SystemExit(
                    f"{label}: missing standard app bundle file {part}"
                ) from err
            except OSError as err:
                raise SystemExit(f"{label}: cannot read {part}: {err}") from err
            if stat.S_ISLNK(meta.st_mode):
                raise SystemExit(f"{label}: {part} must not be a symlink")
            try:
                next_fd = os.open(part, _open_flags(directory=True), dir_fd=dir_fd)
            except OSError as err:
                raise SystemExit(f"{label}: cannot read {part}: {err}") from err
            os.close(dir_fd)
            dir_fd = next_fd
            if not stat.S_ISDIR(os.fstat(dir_fd).st_mode):
                raise SystemExit(f"{label}: {part} has a non-directory parent")
        try:
            meta = os.stat(parts[-1], dir_fd=dir_fd, follow_symlinks=False)
        except FileNotFoundError as err:
            raise SystemExit(
                f"{label}: missing standard app bundle file {'/'.join(parts)}"
            ) from err
        except OSError as err:
            raise SystemExit(f"{label}: cannot read {parts[-1]}: {err}") from err
        if stat.S_ISLNK(meta.st_mode):
            raise SystemExit(f"{label}: {parts[-1]} must not be a symlink")
        try:
            fd = os.open(parts[-1], _open_flags(), dir_fd=dir_fd)
        except OSError as err:
            raise SystemExit(f"{label}: cannot read {parts[-1]}: {err}") from err
    finally:
        os.close(dir_fd)
    opened = os.fstat(fd)
    if not stat.S_ISREG(opened.st_mode):
        os.close(fd)
        raise SystemExit(f"{label}: {'/'.join(parts)} must be a regular file")
    return fd


def read_confined_file(
    root: pathlib.Path, parts: list[str], label: str, *, max_bytes: int
) -> bytes:
    fd = open_regular_file_fd(root, parts, label)
    with os.fdopen(fd, "rb") as handle:
        opened = os.fstat(handle.fileno())
        if opened.st_size > max_bytes:
            raise SystemExit(f"{label}: {'/'.join(parts)} exceeds {max_bytes} bytes")
        data = handle.read(max_bytes + 1)
    if len(data) > max_bytes:
        raise SystemExit(f"{label}: {'/'.join(parts)} exceeds {max_bytes} bytes")
    return data


def parse_json_object_strict(text: str, label: str) -> dict:
    def reject_duplicates(pairs: list[tuple[str, object]]) -> dict[str, object]:
        result: dict[str, object] = {}
        for key, value in pairs:
            if key in result:
                raise SystemExit(f"{label}: duplicate JSON key {key!r}")
            result[key] = value
        return result

    def reject_constants(name: str) -> object:
        raise SystemExit(f"{label}: invalid JSON constant {name}")

    try:
        parsed = json.loads(
            text,
            object_pairs_hook=reject_duplicates,
            parse_constant=reject_constants,
        )
    except json.JSONDecodeError as err:
        raise SystemExit(f"{label}: cannot parse JSON: {err}") from err
    if not isinstance(parsed, dict):
        raise SystemExit(f"{label}: must be a JSON object")
    return parsed


def reject_non_integer_numbers(value: object, label: str) -> None:
    if isinstance(value, dict):
        for nested in value.values():
            reject_non_integer_numbers(nested, label)
        return
    if isinstance(value, list):
        for nested in value:
            reject_non_integer_numbers(nested, label)
        return
    if type(value) is float:
        raise SystemExit(f"{label}: JSON numbers must be integers")
    if type(value) is int and value < 0:
        raise SystemExit(f"{label}: JSON numbers must be positive integers")
    if type(value) is int and value > MAX_U64:
        raise SystemExit(f"{label}: JSON numbers must be integers in 0..=u64::MAX")


def decode_utf8(raw: bytes, label: str) -> str:
    if raw.startswith(b"\xef\xbb\xbf"):
        raise SystemExit(f"{label}: UTF-8 BOM is not allowed")
    try:
        return raw.decode("utf-8")
    except UnicodeDecodeError as err:
        raise SystemExit(f"{label}: cannot read: {err}") from err


def load_budget(root: pathlib.Path) -> tuple[int, int]:
    path = root / "elastos" / "perf-budgets.json"
    raw = read_confined_file(
        root,
        ["elastos", "perf-budgets.json"],
        f"{path}: perf-budgets.json",
        max_bytes=MAX_SMALL_FILE_BYTES,
    )
    budgets = parse_json_object_strict(decode_utf8(raw, str(path)), str(path))
    reject_non_integer_numbers(budgets, str(path))
    parsed: dict[str, int] = {}
    for key in REQUIRED_BUDGET_KEYS:
        value = budgets.get(key)
        if type(value) is not int or value <= 0 or value > MAX_U64:
            raise SystemExit(f"{path}: {key} must be a positive integer")
        parsed[key] = value
    mib = parsed["standard_app_bundle_mib"]
    if mib > MAX_U64 // BYTES_PER_MIB:
        raise SystemExit(f"{path}: standard_app_bundle_mib overflows a byte budget")
    bytes_limit = mib * BYTES_PER_MIB
    if bytes_limit > BUNDLE_WALK_MAX_TOTAL_BYTES:
        raise SystemExit(
            f"{path}: standard_app_bundle_mib ({mib} MiB) exceeds bundle walk byte budget "
            f"({BUNDLE_WALK_MAX_TOTAL_BYTES} bytes)"
        )
    return mib, bytes_limit


def validate_manifest_metadata(manifest: dict, label: str) -> None:
    role = manifest.get("role")
    if not isinstance(role, str) or role not in VALID_ROLES:
        raise SystemExit(f"{label}: unknown or missing capsule role {role!r}; manifest role is required")

    schema = manifest.get("schema")
    if schema != "elastos.capsule/v1":
        raise SystemExit(f"{label}: unknown capsule schema {schema!r}")
    name = manifest.get("name")
    if not isinstance(name, str) or not ascii_trim(name):
        raise SystemExit(f"{label}: capsule name must be a nonempty string")
    version = manifest.get("version")
    if not isinstance(version, str) or not ascii_trim(version):
        raise SystemExit(f"{label}: capsule version must be a nonempty string")

    execution = manifest.get("execution")
    if execution is not None and (
        not isinstance(execution, str) or execution not in VALID_EXECUTIONS
    ):
        raise SystemExit(f"{label}: unknown capsule execution {execution!r}")

    runtime_abi = manifest.get("runtime_abi")
    if runtime_abi is not None and (
        not isinstance(runtime_abi, str) or runtime_abi not in VALID_RUNTIME_ABIS
    ):
        raise SystemExit(f"{label}: unknown capsule runtime_abi {runtime_abi!r}")

    bus_contract = manifest.get("bus_contract")
    if bus_contract is not None and (
        not isinstance(bus_contract, str)
        or bus_contract not in (*VALID_BUS_CONTRACTS, PROJECTION_CONTRACT)
    ):
        raise SystemExit(f"{label}: unknown capsule bus_contract {bus_contract!r}")

    wit_world_sha256 = manifest.get("wit_world_sha256")
    entrypoint = manifest.get("entrypoint")
    is_projection = (
        manifest.get("type") == "web-projection"
        or execution == "web-projection"
        or runtime_abi == PROJECTION_CONTRACT
        or bus_contract == PROJECTION_CONTRACT
    )
    if is_projection:
        if execution != "web-projection" or runtime_abi != PROJECTION_CONTRACT:
            raise SystemExit(f"{label}: contradictory web-projection metadata")
        if bus_contract not in (None, PROJECTION_CONTRACT):
            raise SystemExit(f"{label}: contradictory web-projection metadata")
        if wit_world_sha256 is not None or manifest.get("microvm") is not None:
            raise SystemExit(f"{label}: contradictory web-projection metadata")
        if isinstance(entrypoint, str) and entrypoint.endswith(".component.wasm"):
            raise SystemExit(f"{label}: contradictory web-projection metadata")
        projections = manifest.get("projections")
        if not isinstance(projections, list) or "web" not in projections:
            raise SystemExit(f"{label}: web projection is missing")
    is_component_like = (
        execution == "component"
        or runtime_abi == "elastos.component/v1"
        or (bus_contract is not None and not is_projection)
        or wit_world_sha256 is not None
        or (isinstance(entrypoint, str) and entrypoint.endswith(".component.wasm"))
    )
    if is_component_like:
        if manifest.get("type") != "wasm":
            raise SystemExit(f"{label}: component capsule must declare type='wasm'")
        if role not in VALID_COMPONENT_ROLES:
            raise SystemExit(f"{label}: component capsule role {role!r} is not allowed")
        if execution != "component":
            raise SystemExit(f"{label}: component capsule must declare execution='component'")
        if runtime_abi != "elastos.component/v1":
            raise SystemExit(
                f"{label}: component capsule must declare runtime_abi='elastos.component/v1'"
            )
        if bus_contract not in VALID_BUS_CONTRACTS:
            raise SystemExit(
                f"{label}: component capsule must declare bus_contract in {VALID_BUS_CONTRACTS!r}"
            )
        if (
            not isinstance(wit_world_sha256, str)
            or len(wit_world_sha256) != 64
            or not all(ch in "0123456789abcdef" for ch in wit_world_sha256)
        ):
            raise SystemExit(
                f"{label}: component capsule must declare a 64-character lowercase hex wit_world_sha256"
            )
        if manifest.get("microvm") is not None:
            raise SystemExit(f"{label}: component capsule cannot declare microvm metadata")
        if not isinstance(entrypoint, str) or not entrypoint.endswith(".component.wasm"):
            raise SystemExit(
                f"{label}: component capsule must declare a .component.wasm entrypoint"
            )
        safe_relative_parts(entrypoint, "entrypoint", label)
        icon = manifest.get("icon")
        if icon is not None:
            safe_relative_parts(icon, "icon", label, trim=True)


def read_bus_wit_files(root: pathlib.Path) -> None:
    """Open both Bus WIT files so a FIFO or oversized contract cannot hide."""
    for parts in BUS_WIT_FILES.values():
        read_confined_file(root, list(parts), str(root.joinpath(*parts)), max_bytes=MAX_SMALL_FILE_BYTES)


def verify_component_wit_hash(manifest: dict, root: pathlib.Path, label: str) -> None:
    bus_contract = manifest.get("bus_contract")
    wit_world_sha256 = manifest.get("wit_world_sha256")
    entrypoint = manifest.get("entrypoint")
    is_component_like = (
        manifest.get("execution") == "component"
        or manifest.get("runtime_abi") == "elastos.component/v1"
        or (bus_contract is not None and bus_contract != PROJECTION_CONTRACT)
        or wit_world_sha256 is not None
        or (isinstance(entrypoint, str) and entrypoint.endswith(".component.wasm"))
    )
    if not is_component_like:
        return
    wit_parts = BUS_WIT_FILES.get(bus_contract) if isinstance(bus_contract, str) else None
    if wit_parts is None:
        raise SystemExit(f"{label}: component capsule must declare bus_contract in {VALID_BUS_CONTRACTS!r}")
    wit_bytes = read_confined_file(
        root, list(wit_parts), label, max_bytes=MAX_SMALL_FILE_BYTES
    )
    expected = hashlib.sha256(wit_bytes).hexdigest()
    if wit_world_sha256 != expected:
        raise SystemExit(
            f"{label}: wit_world_sha256 {wit_world_sha256!r} does not match {expected} for {bus_contract}"
        )


def is_standard_app_bundle(manifest: dict) -> bool:
    return (
        manifest.get("role") in ("app", "viewer")
        and manifest.get("execution") == "component"
        and manifest.get("bus_contract") == "elastos:bus@2.0.0"
    )


def is_bus_v1_app_bundle(manifest: dict) -> bool:
    return (
        manifest.get("role") in ("app", "viewer")
        and manifest.get("execution") == "component"
        and manifest.get("bus_contract") == "elastos:bus@v1"
    )


def is_projection(manifest: dict) -> bool:
    return (
        manifest.get("execution") == "web-projection"
        and manifest.get("runtime_abi") == PROJECTION_CONTRACT
        and manifest.get("bus_contract") in (None, PROJECTION_CONTRACT)
        and manifest.get("wit_world_sha256") is None
        and manifest.get("microvm") is None
    )


def safe_relative_parts(
    raw: object, field_name: str, label: str, *, trim: bool = False
) -> list[str]:
    if not isinstance(raw, str):
        raise SystemExit(f"{label}: standard app bundle {field_name} must be a string path")
    if any(ch in FORBIDDEN_PATH_CHARS for ch in raw):
        if "\0" in raw:
            raise SystemExit(f"{label}: standard app bundle {field_name} contains a NUL byte")
        if "\\" in raw:
            raise SystemExit(
                f"{label}: standard app bundle {field_name} must not contain a backslash"
            )
        if ":" in raw:
            raise SystemExit(f"{label}: standard app bundle {field_name} must not contain ':'")
        raise SystemExit(
            f"{label}: standard app bundle {field_name} must not contain whitespace, "
            "control, or non-ASCII path characters"
        )
    if not trim and ascii_trim(raw) != raw:
        raise SystemExit(
            f"{label}: standard app bundle {field_name} must not contain surrounding whitespace"
        )
    value = ascii_trim(raw) if trim else raw
    if not value:
        raise SystemExit(f"{label}: standard app bundle {field_name} must not be empty")
    if (
        value.startswith("/")
        or value.startswith("\\")
        or (len(value) >= 2 and value[1] == ":" and value[0].isalpha())
    ):
        raise SystemExit(f"{label}: standard app bundle {field_name} must be a relative path")
    parts = value.split("/")
    if len(parts) > 1 and parts[-1] == "":
        parts = parts[:-1]
    parts = [part for part in parts if part != "."]
    if not parts or any(part in ("", ".", "..") for part in parts):
        raise SystemExit(
            f"{label}: standard app bundle {field_name} must not contain empty, '.' or '..' segments; "
            "must stay within the capsule directory"
        )
    return parts


def relative_parts_under(
    path: pathlib.Path, confine_root: pathlib.Path, label: str
) -> list[str]:
    # Compare absolute paths without resolving untrusted capsule roots.
    root_abs = pathlib.Path(os.path.abspath(confine_root))
    path_abs = pathlib.Path(os.path.abspath(path))
    rel = None
    candidates = [path_abs]
    candidates.append(pathlib.Path(os.path.realpath(path_abs.parent)) / path_abs.name)
    for base in (root_abs, pathlib.Path(os.path.realpath(confine_root))):
        for candidate in candidates:
            try:
                rel = candidate.relative_to(base)
                break
            except ValueError:
                continue
        if rel is not None:
            break
    if rel is None:
        raise SystemExit(
            f"{label}: standard app bundle file {path.name} must stay in its capsule"
        )
    if ".." in rel.parts:
        raise SystemExit(
            f"{label}: standard app bundle file {path.name} must stay in its capsule"
        )
    return safe_relative_parts(rel.as_posix(), "entrypoint", label)


def regular_file_size_parts(
    confine_root: pathlib.Path, parts: list[str], label: str
) -> int:
    fd = open_regular_file_fd(confine_root, parts, label)
    try:
        return os.fstat(fd).st_size
    finally:
        os.close(fd)


class LoadedCapsule:
    def __init__(
        self,
        capsule_dir: pathlib.Path,
        manifest_bytes: bytes,
        manifest: dict,
        icon_bytes: dict[int, bytes],
    ) -> None:
        self.capsule_dir = capsule_dir
        self.manifest_bytes = manifest_bytes
        self.manifest = manifest
        self.manifest_sha256 = hashlib.sha256(manifest_bytes).hexdigest()
        self.icon_bytes = icon_bytes
        self.icon_sizes = {size: len(data) for size, data in icon_bytes.items()}


def load_capsule_snapshot(
    capsule_dir: pathlib.Path, root: pathlib.Path, *, require_icons: bool
) -> LoadedCapsule:
    label = str(capsule_dir)
    try:
        dir_meta = capsule_dir.lstat()
    except OSError as err:
        raise SystemExit(f"{label}: cannot inspect capsule directory: {err}") from err
    if stat.S_ISLNK(dir_meta.st_mode) or (
        os.name == "nt" and getattr(dir_meta, "st_file_attributes", 0) & 0x400
    ):
        raise SystemExit(f"{label}: capsule directory must not be a symlink")
    if not stat.S_ISDIR(dir_meta.st_mode):
        raise SystemExit(f"{label}: capsule directory must be a directory")
    raw = read_confined_file(
        capsule_dir, ["capsule.json"], f"{label}: capsule.json", max_bytes=MAX_MANIFEST_BYTES
    )
    manifest = parse_json_object_strict(decode_utf8(raw, f"{label}: capsule.json"), f"{label}: capsule.json")
    validate_manifest_metadata(manifest, f"{label}: capsule.json")
    verify_component_wit_hash(manifest, root, f"{label}: capsule.json")
    icon_bytes: dict[int, bytes] = {}
    icon = manifest.get("icon")
    if icon is not None and (require_icons or is_standard_app_bundle(manifest)):
        icon_parts = safe_relative_parts(icon, "icon", label, trim=True)
        for size in (32, 64, 128, 256):
            data = read_confined_file(
                capsule_dir,
                [*icon_parts, f"icon-{size}.png"],
                label,
                max_bytes=MAX_ICON_BYTES,
            )
            _check_png(data, size, f"{label}: {size}px icon")
            icon_bytes[size] = data
    return LoadedCapsule(capsule_dir, raw, manifest, icon_bytes)


def _check_png(data: bytes, size: int, label: str) -> None:
    if len(data) < 24 or data[:8] != b"\x89PNG\r\n\x1a\n":
        raise SystemExit(f"{label}: PNG signature")
    width = int.from_bytes(data[16:20], "big")
    height = int.from_bytes(data[20:24], "big")
    if (width, height) != (size, size):
        raise SystemExit(f"{label}: PNG dimensions")


def bundle_total(
    capsule_dir: pathlib.Path,
    manifest: dict,
    entrypoint: pathlib.Path | None = None,
    out_dir: pathlib.Path | None = None,
    *,
    snapshot: LoadedCapsule | None = None,
    entry_bytes: bytes | None = None,
) -> int:
    label = str(capsule_dir)
    if snapshot is None:
        snapshot = load_capsule_snapshot(capsule_dir, capsule_dir, require_icons=True)
    total = len(snapshot.manifest_bytes)
    declared_parts = safe_relative_parts(manifest.get("entrypoint"), "entrypoint", label)
    declared_display = "/".join(declared_parts)
    if entry_bytes is not None:
        total += len(entry_bytes)
    elif entrypoint is None:
        total += len(
            read_confined_file(
                capsule_dir, declared_parts, label, max_bytes=BUNDLE_WALK_MAX_TOTAL_BYTES
            )
        )
    elif out_dir is None:
        entry_root = capsule_dir
        given_parts = relative_parts_under(entrypoint, capsule_dir, label)
        if given_parts != declared_parts:
            raise SystemExit(
                f"{label}: standard app bundle 3-argument entrypoint must be the declared "
                f"{declared_display}"
            )
        total += len(
            read_confined_file(
                entry_root, declared_parts, label, max_bytes=BUNDLE_WALK_MAX_TOTAL_BYTES
            )
        )
    else:
        if not entrypoint.name.endswith(".component.wasm"):
            raise SystemExit(
                f"{label}: standard app bundle staging entrypoint must be a .component.wasm file"
            )
        entry_parts = relative_parts_under(entrypoint, out_dir, label)
        total += len(
            read_confined_file(
                out_dir, entry_parts, label, max_bytes=BUNDLE_WALK_MAX_TOTAL_BYTES
            )
        )
    if snapshot.icon_sizes:
        total += sum(snapshot.icon_sizes.values())
    elif manifest.get("icon") is not None:
        icon_parts = safe_relative_parts(manifest.get("icon"), "icon", label, trim=True)
        for size in (32, 64, 128, 256):
            total += len(
                read_confined_file(
                    capsule_dir,
                    [*icon_parts, f"icon-{size}.png"],
                    label,
                    max_bytes=MAX_ICON_BYTES,
                )
            )
    return total


def check_capsule(
    capsule_dir: pathlib.Path,
    root: pathlib.Path,
    entrypoint: pathlib.Path | None = None,
    out_dir: pathlib.Path | None = None,
    *,
    require_standard_app: bool = False,
    allow_missing_entrypoint: bool = False,
) -> LoadedCapsule | None:
    snapshot = load_capsule_snapshot(
        capsule_dir, root, require_icons=require_standard_app
    )
    manifest = snapshot.manifest
    manifest_path = capsule_dir / "capsule.json"
    if not is_standard_app_bundle(manifest):
        if require_standard_app:
            raise SystemExit(
                f"{manifest_path}: release capsule must be a Bus v2 standard app bundle "
                "(role app or viewer, type wasm, execution component, "
                "runtime_abi elastos.component/v1, bus_contract elastos:bus@2.0.0)"
            )
        return snapshot
    declared_parts = safe_relative_parts(
        manifest.get("entrypoint"), "entrypoint", str(capsule_dir)
    )
    if allow_missing_entrypoint and entrypoint is None:
        try:
            read_confined_file(
                capsule_dir,
                declared_parts,
                str(capsule_dir),
                max_bytes=BUNDLE_WALK_MAX_TOTAL_BYTES,
            )
        except SystemExit as err:
            if "cannot read" in str(err) or "missing" in str(err):
                mib, limit = load_budget(root)
                total = len(snapshot.manifest_bytes) + sum(snapshot.icon_sizes.values())
                if total > limit:
                    raise SystemExit(
                        f"{manifest_path}: standard app bundle is {total} bytes; "
                        f"the limit is {limit} bytes ({mib} MiB)"
                    )
                return snapshot
            raise
    mib, limit = load_budget(root)
    total = bundle_total(
        capsule_dir, manifest, entrypoint, out_dir, snapshot=snapshot
    )
    if total > limit:
        raise SystemExit(
            f"{manifest_path}: standard app bundle is {total} bytes; "
            f"the limit is {limit} bytes ({mib} MiB)"
        )
    return snapshot


def archive_member_parts(name: str, label: str) -> list[str]:
    if (
        not name
        or name.startswith("/")
        or "\\" in name
        or "\0" in name
        or ":" in name
        or (len(name) >= 2 and name[1] == ":" and name[0].isalpha())
    ):
        raise SystemExit(f"{label}: release capsule archive path must stay in its capsule")
    if any(ch in FORBIDDEN_PATH_CHARS for ch in name):
        raise SystemExit(f"{label}: release capsule archive path must stay in its capsule")
    parts = name.split("/")
    if parts and parts[-1] == "":
        parts = parts[:-1]
    if not parts or any(part in ("", ".", "..") for part in parts):
        raise SystemExit(f"{label}: release capsule archive path must stay in its capsule")
    return parts


def _open_archive_handle(archive: pathlib.Path):
    label = str(archive)
    meta = _refuse_reparse(archive, label)
    if not stat.S_ISREG(meta.st_mode):
        raise SystemExit(f"{label}: release capsule archive must be a regular file")
    if meta.st_size > MAX_ARCHIVE_BYTES:
        raise SystemExit(
            f"{label}: release capsule archive exceeds bundle walk byte budget "
            f"({BUNDLE_WALK_MAX_TOTAL_BYTES} bytes)"
        )
    try:
        fd = os.open(archive, _open_flags())
    except OSError as err:
        raise SystemExit(f"{label}: cannot read release capsule archive: {err}") from err
    opened = os.fstat(fd)
    if not stat.S_ISREG(opened.st_mode):
        os.close(fd)
        raise SystemExit(f"{label}: release capsule archive must be a regular file")
    return os.fdopen(fd, "rb")


def inspect_release_archive(
    archive: pathlib.Path,
    extract_path: str | None,
    root: pathlib.Path,
    *,
    require_standard_app: bool,
) -> dict:
    """Measure one release archive in a single descriptor-anchored pass."""
    label = str(archive)
    if not extract_path:
        raise SystemExit(f"{label}: release capsule archive is missing extract_path")
    extract_parts = safe_relative_parts(extract_path, "extract_path", label)
    handle = _open_archive_handle(archive)
    try:
        package = tarfile.open(fileobj=handle, mode="r:gz")
    except (tarfile.TarError, OSError) as err:
        handle.close()
        raise SystemExit(f"{label}: cannot read release capsule archive: {err}") from err
    seen: set[str] = set()
    seen_case: set[str] = set()
    sizes: dict[str, int] = {}
    manifest_bytes: bytes | None = None
    members = 0
    unpacked = 0
    recorded: list[tuple[list[str], tarfile.TarInfo, bytes | int | None]] = []
    try:
        with package:
            for member in package:
                members += 1
                if members > MAX_ARCHIVE_MEMBERS:
                    raise SystemExit(
                        f"{label}: release capsule archive has too many members "
                        f"({members} > {MAX_ARCHIVE_MEMBERS})"
                    )
                parts = archive_member_parts(member.name, label)
                normalised = "/".join(parts)
                folded = normalised.casefold()
                if normalised in seen or folded in seen_case:
                    raise SystemExit(
                        f"{label}: release capsule archive has duplicate member {member.name}"
                    )
                seen.add(normalised)
                seen_case.add(folded)
                if member.issym() or member.islnk() or not (member.isfile() or member.isdir()):
                    raise SystemExit(
                        f"{label}: release capsule archive member {member.name} must be a regular file"
                    )
                payload = None
                if member.isfile():
                    if member.size < 0:
                        raise SystemExit(
                            f"{label}: release capsule archive member {member.name} has an invalid size"
                        )
                    extracted = package.extractfile(member)
                    if extracted is None:
                        raise SystemExit(
                            f"{label}: cannot read release capsule archive member {member.name}"
                        )
                    keep = (
                        parts[-1] == "capsule.json"
                        and parts[: len(extract_parts)] == extract_parts
                        and parts[len(extract_parts) :] == ["capsule.json"]
                    )
                    chunks: list[bytes] = []
                    actual = 0
                    while True:
                        chunk = extracted.read(1024 * 1024)
                        if not chunk:
                            break
                        actual += len(chunk)
                        if keep and actual > MAX_ARCHIVE_MANIFEST_BYTES:
                            raise SystemExit(
                                f"{label}: release capsule archive capsule.json exceeds "
                                f"{MAX_ARCHIVE_MANIFEST_BYTES} bytes"
                            )
                        if unpacked + actual > BUNDLE_WALK_MAX_TOTAL_BYTES:
                            raise SystemExit(
                                f"{label}: release capsule archive exceeds bundle walk byte budget "
                                f"({BUNDLE_WALK_MAX_TOTAL_BYTES} bytes)"
                            )
                        if keep:
                            chunks.append(chunk)
                    unpacked += actual
                    if unpacked > BUNDLE_WALK_MAX_TOTAL_BYTES:
                        raise SystemExit(
                            f"{label}: release capsule archive exceeds bundle walk byte budget "
                            f"({BUNDLE_WALK_MAX_TOTAL_BYTES} bytes)"
                        )
                    if keep:
                        payload = b"".join(chunks)
                    elif parts[: len(extract_parts)] == extract_parts:
                        payload = actual
                recorded.append((parts, member, payload))
    except (tarfile.TarError, OSError) as err:
        raise SystemExit(f"{label}: cannot read release capsule archive: {err}") from err
    finally:
        handle.close()
    if members == 0:
        raise SystemExit(f"{label}: release capsule archive is empty")
    for parts, member, payload in recorded:
        under = parts[: len(extract_parts)] == extract_parts
        if not under:
            continue
        relative = parts[len(extract_parts) :]
        if member.isdir() or not relative:
            continue
        rel_name = "/".join(relative)
        if rel_name == "capsule.json":
            if not isinstance(payload, (bytes, bytearray)):
                raise SystemExit(f"{label}: cannot read release capsule archive capsule.json")
            manifest_bytes = bytes(payload)
            sizes[rel_name] = len(manifest_bytes)
        else:
            if not isinstance(payload, int):
                raise SystemExit(
                    f"{label}: cannot read release capsule archive member {member.name}"
                )
            sizes[rel_name] = payload
    if manifest_bytes is None:
        raise SystemExit(f"{label}: release capsule archive is missing {extract_path}/capsule.json")
    manifest = parse_json_object_strict(
        decode_utf8(manifest_bytes, f"{label}: capsule.json"), f"{label}: capsule.json"
    )
    validate_manifest_metadata(manifest, f"{label}: capsule.json")
    verify_component_wit_hash(manifest, root, f"{label}: capsule.json")
    if is_standard_app_bundle(manifest):
        declared = safe_relative_parts(manifest.get("entrypoint"), "entrypoint", label)
        entry_name = "/".join(declared)
        if entry_name not in sizes:
            raise SystemExit(
                f"{label}: missing standard app bundle file {manifest.get('entrypoint')}"
            )
        total = len(manifest_bytes) + sizes[entry_name]
        icon = manifest.get("icon")
        if icon is not None:
            icon_parts = safe_relative_parts(icon, "icon", label, trim=True)
            for size in (32, 64, 128, 256):
                icon_name = "/".join([*icon_parts, f"icon-{size}.png"])
                if icon_name not in sizes:
                    raise SystemExit(f"{label}: missing standard app bundle file {icon_name}")
                total += sizes[icon_name]
        mib, limit = load_budget(root)
        if total > limit:
            raise SystemExit(
                f"{label}: capsule.json: standard app bundle is {total} bytes; "
                f"the limit is {limit} bytes ({mib} MiB)"
            )
        return manifest
    if require_standard_app:
        raise SystemExit(
            f"{label}: capsule.json: release capsule must be a Bus v2 standard app bundle "
            "(role app or viewer, type wasm, execution component, "
            "runtime_abi elastos.component/v1, bus_contract elastos:bus@2.0.0)"
        )
    return manifest


def check_archive(
    archive: pathlib.Path, root: pathlib.Path, extract_path: str | None = None
) -> None:
    inspect_release_archive(archive, extract_path, root, require_standard_app=True)


def _iter_capsule_dirs(root: pathlib.Path) -> list[pathlib.Path]:
    found: list[pathlib.Path] = []
    for base in ("capsules", os.path.join("elastos", "capsules")):
        folder = root / base
        try:
            folder_meta = folder.lstat()
        except FileNotFoundError:
            continue
        except OSError as err:
            raise SystemExit(f"{folder}: cannot list capsules: {err}") from err
        if stat.S_ISLNK(folder_meta.st_mode) or (
            os.name == "nt" and getattr(folder_meta, "st_file_attributes", 0) & 0x400
        ):
            raise SystemExit(f"{folder}: capsule directory must not be a symlink")
        if not stat.S_ISDIR(folder_meta.st_mode):
            continue
        try:
            entries = sorted(folder.iterdir())
        except OSError as err:
            raise SystemExit(f"{folder}: cannot list capsules: {err}") from err
        for entry in entries:
            try:
                meta = entry.lstat()
            except OSError as err:
                raise SystemExit(f"{entry}: cannot inspect capsule directory: {err}") from err
            if stat.S_ISLNK(meta.st_mode) or (
                os.name == "nt" and getattr(meta, "st_file_attributes", 0) & 0x400
            ):
                raise SystemExit(f"{entry}: capsule directory must not be a symlink")
            if not stat.S_ISDIR(meta.st_mode):
                continue
            found.append(entry)
    return found


def source_standard_apps(root: pathlib.Path) -> dict[str, str]:
    """Source capsules that declare a standard app: manifest name -> folder name."""
    found: dict[str, str] = {}
    seen_folders: set[str] = set()
    for entry in _iter_capsule_dirs(root):
        manifest_path = entry / "capsule.json"
        try:
            manifest_path.lstat()
        except FileNotFoundError:
            continue
        except OSError as err:
            raise SystemExit(f"{manifest_path}: cannot inspect capsule.json: {err}") from err
        snapshot = load_capsule_snapshot(entry, root, require_icons=False)
        name = str(snapshot.manifest.get("name", entry.name))
        if name in found or entry.name in seen_folders:
            raise SystemExit(f"{manifest_path}: duplicate capsule name {name}")
        seen_folders.add(entry.name)
        if is_standard_app_bundle(snapshot.manifest):
            found[name] = entry.name
    return found


def resolve_platform_info(component: dict, platform: str | None) -> dict | None:
    platforms = component.get("platforms")
    if not isinstance(platforms, dict):
        return None
    if platform is None:
        for info in platforms.values():
            if isinstance(info, dict):
                return info
        return None
    keys = (platform, *PLATFORM_ALIASES.get(platform, ()), "*")
    for key in keys:
        info = platforms.get(key)
        if isinstance(info, dict):
            return info
    return None


def _inventory_entries(inventory: dict) -> list[tuple[str, dict]]:
    entries: list[tuple[str, dict]] = []
    for section in ("external", "capsules"):
        block = inventory.get(section)
        if block is None:
            continue
        if not isinstance(block, dict):
            raise SystemExit(f"release components.json: {section} must be an object")
        for name, component in block.items():
            if isinstance(component, dict):
                entries.append((name, component))
    return entries


def check_release_root(
    staging: pathlib.Path, root: pathlib.Path, platform: str | None = None
) -> list[str]:
    """Measure every standard app archive the release inventory ships."""
    raw = read_confined_file(
        staging,
        ["components.json"],
        "release components.json",
        max_bytes=MAX_MANIFEST_BYTES,
    )
    inventory = parse_json_object_strict(
        decode_utf8(raw, "release components.json"), "release components.json"
    )
    read_bus_wit_files(root)
    artifacts = staging / "artifacts"
    measured: list[str] = []
    measured_names: set[str] = set()
    expected = source_standard_apps(root)
    for name, component in sorted(_inventory_entries(inventory), key=lambda item: item[0]):
        info = resolve_platform_info(component, platform)
        if info is None:
            continue
        install_path = info.get("install_path", component.get("install_path"))
        release_path = info.get("release_path")
        extract_path = info.get("extract_path", component.get("extract_path"))
        if not (
            isinstance(install_path, str)
            and isinstance(release_path, str)
            and release_path.endswith(".tar.gz")
        ):
            continue
        install_parts = [part for part in install_path.split("/") if part not in ("", ".")]
        if not install_parts or install_parts[0] != "capsules":
            continue
        if not isinstance(extract_path, str) or not extract_path:
            raise SystemExit(
                f"release components.json: {name} is missing extract_path"
            )
        safe_relative_parts(release_path, "release_path", "release components.json")
        safe_relative_parts(extract_path, "extract_path", "release components.json")
        archive = artifacts / release_path
        declared = name in expected or install_parts[-1] in expected.values()
        try:
            archive.lstat()
        except FileNotFoundError:
            raise SystemExit(
                f"{archive}: standard app {name} release archive is missing"
            )
        except OSError as err:
            raise SystemExit(f"{archive}: cannot inspect release archive: {err}") from err
        manifest = inspect_release_archive(
            archive,
            extract_path,
            root,
            require_standard_app=declared,
        )
        if is_standard_app_bundle(manifest) or declared:
            measured.append(release_path)
            measured_names.add(name)
            measured_names.add(install_parts[-1])
            continue
        if is_projection(manifest) or is_bus_v1_app_bundle(manifest):
            continue
        if manifest.get("role") in ("app", "viewer") and not is_bus_v1_app_bundle(manifest):
            raise SystemExit(
                f"{archive}: release capsule must be a Bus v2 standard app bundle "
                "(role app or viewer, type wasm, execution component, "
                "runtime_abi elastos.component/v1, bus_contract elastos:bus@2.0.0)"
            )
    missing = sorted(
        name
        for name, folder in expected.items()
        if name not in measured_names and folder not in measured_names
    )
    if missing:
        raise SystemExit(
            "release inventory has no measured archive for standard app(s): " + ", ".join(missing)
        )
    return measured


def check_repo_root(root: pathlib.Path, *, require_built: bool) -> dict:
    read_bus_wit_files(root)
    expected = source_standard_apps(root)
    standard_apps: list[str] = []
    unbuilt: list[str] = []
    for entry in _iter_capsule_dirs(root):
        manifest_path = entry / "capsule.json"
        try:
            manifest_path.lstat()
        except FileNotFoundError:
            continue
        snapshot = load_capsule_snapshot(entry, root, require_icons=False)
        if not is_standard_app_bundle(snapshot.manifest):
            continue
        name = str(snapshot.manifest.get("name", entry.name))
        standard_apps.append(name)
        declared = safe_relative_parts(
            snapshot.manifest.get("entrypoint"), "entrypoint", str(entry)
        )
        missing = False
        entry_bytes = b""
        try:
            entry_bytes = read_confined_file(
                entry, declared, str(entry), max_bytes=BUNDLE_WALK_MAX_TOTAL_BYTES
            )
        except SystemExit as err:
            if "cannot read" in str(err) or "missing" in str(err):
                missing = True
            else:
                raise
        if missing:
            if require_built:
                raise SystemExit(
                    f"{entry}: missing standard app bundle file {snapshot.manifest.get('entrypoint')}"
                )
            unbuilt.append(name)
        mib, limit = load_budget(root)
        total = (
            len(snapshot.manifest_bytes)
            + (0 if missing else len(entry_bytes))
            + sum(snapshot.icon_sizes.values())
        )
        if total > limit:
            raise SystemExit(
                f"{manifest_path}: standard app bundle is {total} bytes; "
                f"the limit is {limit} bytes ({mib} MiB)"
            )
    missing_source = sorted(name for name in expected if name not in standard_apps)
    if missing_source:
        raise SystemExit(
            "source inventory dropped standard app(s): " + ", ".join(missing_source)
        )
    if not require_built and unbuilt and len(unbuilt) < len(standard_apps):
        raise SystemExit(f"{', '.join(unbuilt)}: missing standard app bundle file")
    return {
        "standard_apps": standard_apps,
        "unbuilt_standard_apps": unbuilt,
    }


def check_installed_capsules(installed: pathlib.Path, root: pathlib.Path) -> None:
    expected = source_standard_apps(root)
    installed_names: set[str] = set()
    try:
        installed_meta = installed.lstat()
    except OSError as err:
        raise SystemExit(f"{installed}: installed capsules directory is missing") from err
    if stat.S_ISLNK(installed_meta.st_mode) or (
        os.name == "nt" and getattr(installed_meta, "st_file_attributes", 0) & 0x400
    ):
        raise SystemExit(f"{installed}: capsule directory must not be a symlink")
    if not stat.S_ISDIR(installed_meta.st_mode):
        raise SystemExit(f"{installed}: installed capsules directory is missing")
    for entry in sorted(installed.iterdir()):
        meta = entry.lstat()
        if stat.S_ISLNK(meta.st_mode):
            raise SystemExit(f"{entry}: capsule directory must not be a symlink")
        if not stat.S_ISDIR(meta.st_mode):
            continue
        manifest_path = entry / "capsule.json"
        try:
            manifest_path.lstat()
        except FileNotFoundError:
            continue
        snapshot = load_capsule_snapshot(entry, root, require_icons=False)
        installed_names.add(entry.name)
        installed_names.add(str(snapshot.manifest.get("name", entry.name)))
        if is_standard_app_bundle(snapshot.manifest):
            check_capsule(entry, root)
    missing = sorted(
        name
        for name, folder in expected.items()
        if name not in installed_names and folder not in installed_names
    )
    if missing:
        raise SystemExit(
            "installed capsules are missing standard app(s): " + ", ".join(missing)
        )


def prepare_build(capsule_dir: pathlib.Path, root: pathlib.Path, build_root: pathlib.Path) -> None:
    snapshot = load_capsule_snapshot(capsule_dir, root, require_icons=True)
    manifest = snapshot.manifest
    role = manifest.get("role")
    if role not in VALID_COMPONENT_ROLES:
        raise SystemExit(f"manifest role {role!r} must be one of: app, provider, shell, viewer")
    if manifest.get("type") != "wasm":
        raise SystemExit("manifest type must be wasm")
    contract = manifest.get("bus_contract")
    if contract not in VALID_BUS_CONTRACTS:
        raise SystemExit(
            f"manifest bus_contract {contract!r} must be one of: {', '.join(sorted(VALID_BUS_CONTRACTS))}"
        )
    entry_parts = safe_relative_parts(manifest.get("entrypoint"), "entrypoint", str(capsule_dir))
    if not str(manifest.get("entrypoint")).endswith(".component.wasm"):
        raise SystemExit("component manifest must name a .component.wasm entrypoint")
    build_root.mkdir(parents=True, exist_ok=True)
    (build_root / "manifest.snapshot.json").write_bytes(snapshot.manifest_bytes)
    meta = {
        "digest": snapshot.manifest_sha256,
        "entrypoint": "/".join(entry_parts),
        "contract": contract,
        "icons": {
            str(size): hashlib.sha256(data).hexdigest()
            for size, data in snapshot.icon_bytes.items()
        },
        "icon_sizes": {str(size): len(data) for size, data in snapshot.icon_bytes.items()},
    }
    (build_root / "snapshot.meta.json").write_text(json.dumps(meta), encoding="utf-8")
    print(f"{meta['entrypoint']}\t{contract}\t{snapshot.manifest_sha256}")


def _promote_component(staged: pathlib.Path, out_dir: pathlib.Path, entrypoint: str) -> str:
    parts = safe_relative_parts(entrypoint, "entrypoint", str(out_dir))
    data = read_regular_file(staged, str(staged), max_bytes=BUNDLE_WALK_MAX_TOTAL_BYTES)
    out_dir.mkdir(parents=True, exist_ok=True)
    cursor = out_dir
    for part in parts[:-1]:
        cursor = cursor / part
        try:
            meta = cursor.lstat()
        except FileNotFoundError:
            os.mkdir(cursor, 0o755)
            meta = cursor.lstat()
        if stat.S_ISLNK(meta.st_mode) or not stat.S_ISDIR(meta.st_mode):
            raise SystemExit(f"{out_dir}: entrypoint {entrypoint} has a non-directory parent")
    dest = cursor / parts[-1]
    try:
        dest_meta = dest.lstat()
    except FileNotFoundError:
        dest_meta = None
    if dest_meta is not None:
        if stat.S_ISLNK(dest_meta.st_mode):
            raise SystemExit(f"{out_dir}: entrypoint {entrypoint} must not be a symlink")
        if not stat.S_ISREG(dest_meta.st_mode):
            raise SystemExit(f"{out_dir}: entrypoint {entrypoint} must be a regular file")
    tmp_path = cursor / f".component-stage-{os.getpid()}-{os.urandom(6).hex()}.tmp"
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(tmp_path, flags, 0o644)
    promoted = False
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
        os.replace(tmp_path, dest)
        promoted = True
    finally:
        if not promoted:
            try:
                os.unlink(tmp_path)
            except FileNotFoundError:
                pass
    return hashlib.sha256(data).hexdigest()


def promote_build(
    capsule_dir: pathlib.Path,
    root: pathlib.Path,
    build_root: pathlib.Path,
    staged: pathlib.Path,
    out_dir: pathlib.Path,
) -> None:
    meta_path = build_root / "snapshot.meta.json"
    snapshot_path = build_root / "manifest.snapshot.json"
    meta = parse_json_object_strict(
        decode_utf8(
            read_regular_file(meta_path, str(meta_path), max_bytes=MAX_SMALL_FILE_BYTES),
            str(meta_path),
        ),
        str(meta_path),
    )
    expected = read_regular_file(
        snapshot_path, str(snapshot_path), max_bytes=MAX_MANIFEST_BYTES
    )
    current = read_confined_file(
        capsule_dir, ["capsule.json"], f"{capsule_dir}: capsule.json", max_bytes=MAX_MANIFEST_BYTES
    )
    entrypoint = str(meta.get("entrypoint"))
    if current != expected or hashlib.sha256(current).hexdigest() != meta.get("digest"):
        raise SystemExit(
            f"{capsule_dir / 'capsule.json'}: capsule.json changed during the build; "
            f"refusing to write {entrypoint}"
        )
    snapshot = load_capsule_snapshot(capsule_dir, root, require_icons=True)
    for size, digest in (meta.get("icons") or {}).items():
        data = snapshot.icon_bytes.get(int(size))
        if data is None or hashlib.sha256(data).hexdigest() != digest:
            raise SystemExit(
                f"{capsule_dir}: icon-{size}.png changed during the build; "
                f"refusing to write {entrypoint}"
            )
    staged_bytes = read_regular_file(
        staged, str(staged), max_bytes=BUNDLE_WALK_MAX_TOTAL_BYTES
    )
    if is_standard_app_bundle(snapshot.manifest):
        mib, limit = load_budget(root)
        total = len(snapshot.manifest_bytes) + len(staged_bytes) + sum(snapshot.icon_sizes.values())
        if total > limit:
            raise SystemExit(
                f"{capsule_dir / 'capsule.json'}: standard app bundle is {total} bytes; "
                f"the limit is {limit} bytes ({mib} MiB)"
            )
    digest = _promote_component(staged, out_dir, entrypoint)
    after = read_confined_file(
        capsule_dir, ["capsule.json"], f"{capsule_dir}: capsule.json", max_bytes=MAX_MANIFEST_BYTES
    )
    if after != expected:
        raise SystemExit(
            f"{capsule_dir / 'capsule.json'}: capsule.json changed during the build; "
            f"refusing to write {entrypoint}"
        )
    after_icons = load_capsule_snapshot(capsule_dir, root, require_icons=True)
    for size, digest_hex in (meta.get("icons") or {}).items():
        data = after_icons.icon_bytes.get(int(size))
        if data is None or hashlib.sha256(data).hexdigest() != digest_hex:
            raise SystemExit(
                f"{capsule_dir}: icon-{size}.png changed during the build; "
                f"refusing to write {entrypoint}"
            )
    print(f"{digest}  {out_dir / entrypoint}")


def scan_staged_component(staged: pathlib.Path, forbidden: list[str]) -> None:
    data = read_regular_file(
        staged, str(staged), max_bytes=BUNDLE_WALK_MAX_TOTAL_BYTES
    )
    for path in forbidden:
        encoded = path.encode("utf-8")
        if encoded and encoded in data:
            raise SystemExit(f"{staged} contains an unremapped host path")


def _refuse_helper_symlink() -> None:
    helper = pathlib.Path(__file__)
    try:
        meta = helper.lstat()
    except OSError as err:
        raise SystemExit(f"{helper}: cannot inspect budget helper: {err}") from err
    if stat.S_ISLNK(meta.st_mode) or (
        os.name == "nt" and getattr(meta, "st_file_attributes", 0) & 0x400
    ):
        raise SystemExit(f"{helper}: standard app bundle budget helper must not be a symlink")
    if not stat.S_ISREG(meta.st_mode):
        raise SystemExit(f"{helper}: standard app bundle budget helper must be a regular file")


def main(argv: list[str]) -> int:
    _refuse_helper_symlink()
    if len(argv) >= 2 and argv[1] == "--scan-staged":
        if len(argv) < 4:
            raise SystemExit(
                "usage: standard_app_bundle_budget.py --scan-staged <staged-component> "
                "<forbidden-path>..."
            )
        scan_staged_component(pathlib.Path(argv[2]), argv[3:])
        return 0
    if len(argv) >= 2 and argv[1] == "--prepare-build":
        if len(argv) != 5:
            raise SystemExit(
                "usage: standard_app_bundle_budget.py --prepare-build <capsule-dir> <repo-root> <build-root>"
            )
        prepare_build(pathlib.Path(argv[2]), pathlib.Path(argv[3]), pathlib.Path(argv[4]))
        return 0
    if len(argv) >= 2 and argv[1] == "--promote-build":
        if len(argv) != 7:
            raise SystemExit(
                "usage: standard_app_bundle_budget.py --promote-build <capsule-dir> <repo-root> "
                "<build-root> <staged-component> <out-dir>"
            )
        promote_build(
            pathlib.Path(argv[2]),
            pathlib.Path(argv[3]),
            pathlib.Path(argv[4]),
            pathlib.Path(argv[5]),
            pathlib.Path(argv[6]),
        )
        return 0
    if len(argv) >= 2 and argv[1] == "--repo-root":
        require_built = "--require-built-components" in argv
        roots = [arg for arg in argv[2:] if arg != "--require-built-components"]
        if len(roots) != 1:
            raise SystemExit(
                "usage: standard_app_bundle_budget.py --repo-root <dir> [--require-built-components]"
            )
        print(json.dumps(check_repo_root(pathlib.Path(roots[0]), require_built=require_built)))
        return 0
    if len(argv) >= 2 and argv[1] == "--installed-capsules-dir":
        if len(argv) != 4:
            raise SystemExit(
                "usage: standard_app_bundle_budget.py --installed-capsules-dir <dir> <repo-root>"
            )
        check_installed_capsules(pathlib.Path(argv[2]), pathlib.Path(argv[3]))
        return 0
    if len(argv) == 5 and argv[1] == "--archive":
        check_archive(pathlib.Path(argv[2]), pathlib.Path(argv[3]), argv[4])
        return 0
    if len(argv) == 4 and argv[1] == "--archive":
        raise SystemExit(
            "usage: standard_app_bundle_budget.py --archive <archive.tar.gz> "
            "<repo-root> <extract_path>"
        )
    if len(argv) >= 4 and argv[1] == "--release-root":
        platform = None
        args = argv[2:]
        if "--platform" in args:
            index = args.index("--platform")
            if index + 1 >= len(args):
                raise SystemExit("--platform requires a value")
            platform = args[index + 1]
            args = args[:index] + args[index + 2 :]
        if len(args) != 2:
            raise SystemExit(
                "usage: standard_app_bundle_budget.py --release-root <prepared-release-dir> "
                "<repo-root> [--platform <platform>]"
            )
        for release_path in check_release_root(
            pathlib.Path(args[0]), pathlib.Path(args[1]), platform
        ):
            print(f"measured standard app archive {release_path}")
        return 0
    if len(argv) not in (3, 4, 5):
        raise SystemExit(
            "usage: standard_app_bundle_budget.py <capsule-dir> <repo-root> "
            "[entrypoint [out-dir]] | --archive <archive.tar.gz> <repo-root> "
            "| --release-root <prepared-release-dir> <repo-root>"
        )
    capsule_dir = pathlib.Path(argv[1])
    root = pathlib.Path(argv[2])
    entrypoint = pathlib.Path(argv[3]) if len(argv) >= 4 else None
    out_dir = pathlib.Path(argv[4]) if len(argv) == 5 else None
    check_capsule(capsule_dir, root, entrypoint, out_dir)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
