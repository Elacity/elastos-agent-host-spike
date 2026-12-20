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
import tempfile


BYTES_PER_MIB = 1024 * 1024
BUNDLE_WALK_MAX_TOTAL_BYTES = 64 * BYTES_PER_MIB
MAX_U64 = (1 << 64) - 1
# Release archives are unpacked only far enough to measure the declared bundle.
MAX_ARCHIVE_MEMBERS = 64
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


def read_regular_file(path: pathlib.Path, label: str) -> bytes:
    """Read a gate input only after checking it is a regular file.

    The path is inspected without following a link, then opened non-blocking
    (and without following a link) and checked again on the handle. A FIFO
    must not block the gate and a device must not stream into it.
    """
    try:
        meta = path.lstat()
    except OSError as err:
        raise SystemExit(f"{label}: cannot read {path}: {err}") from err
    if stat.S_ISLNK(meta.st_mode):
        raise SystemExit(f"{label}: {path} must not be a symlink")
    if not stat.S_ISREG(meta.st_mode):
        raise SystemExit(f"{label}: {path} must be a regular file")
    flags = (
        os.O_RDONLY
        | getattr(os, "O_NONBLOCK", 0)
        | getattr(os, "O_NOFOLLOW", 0)
        | getattr(os, "O_CLOEXEC", 0)
        | getattr(os, "O_BINARY", 0)
    )
    try:
        fd = os.open(path, flags)
    except OSError as err:
        raise SystemExit(f"{label}: cannot read {path}: {err}") from err
    with os.fdopen(fd, "rb") as handle:
        if not stat.S_ISREG(os.fstat(handle.fileno()).st_mode):
            raise SystemExit(f"{label}: {path} must be a regular file")
        try:
            return handle.read()
        except OSError as err:
            raise SystemExit(f"{label}: cannot read {path}: {err}") from err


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


def load_budget(root: pathlib.Path) -> tuple[int, int]:
    path = root / "elastos" / "perf-budgets.json"
    raw = read_regular_file(path, f"{path}: perf-budgets.json")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as err:
        raise SystemExit(f"{path}: cannot read perf-budgets.json: {err}") from err
    budgets = parse_json_object_strict(text, str(path))
    reject_non_integer_numbers(budgets, str(path))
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


def validate_manifest_metadata(manifest: dict, label: str) -> None:
    role = manifest.get("role")
    if not isinstance(role, str) or role not in VALID_ROLES:
        raise SystemExit(f"{label}: unknown or missing capsule role {role!r}")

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
    wit_path = root.joinpath(*wit_parts)
    wit_bytes = read_regular_file(wit_path, label)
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
    # Linux and macOS treat '\' as a literal filename character. Refuse it so
    # this gate measures the declared file, matching the Rust builder.
    if "\\" in value:
        raise SystemExit(
            f"{label}: standard app bundle {field_name} must not contain a backslash"
        )
    # A ':' names a drive or an NTFS stream on Windows and is a literal on Unix.
    # The Node and Rust gates refuse it too, so all three measure one file.
    if ":" in value:
        raise SystemExit(f"{label}: standard app bundle {field_name} must not contain ':'")
    parts = value.split("/")
    # Accept the same safe relative forms the base and Rust builder already open:
    # a trailing slash and '.' segments stay inside the capsule. Empty middle
    # segments and '..' still refuse.
    if len(parts) > 1 and parts[-1] == "":
        parts = parts[:-1]
    parts = [part for part in parts if part != "."]
    if not parts or any(part in ("", ".", "..") for part in parts):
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
    declared_parts = safe_relative_parts(manifest.get("entrypoint"), "entrypoint", label)
    declared_display = "/".join(declared_parts)
    if entrypoint is None:
        entry_root = capsule_dir
        entry_parts = declared_parts
    elif out_dir is None:
        # Three-argument mode measures the declared entrypoint. A different
        # in-capsule file such as README.md must not stand in for it.
        entry_root = capsule_dir
        given_parts = relative_parts_under(entrypoint, capsule_dir, label)
        if given_parts != declared_parts:
            raise SystemExit(
                f"{label}: standard app bundle 3-argument entrypoint must be the declared "
                f"{declared_display}"
            )
        entry_parts = declared_parts
    else:
        # Four-argument mode is the build command's staging override.
        if not entrypoint.name.endswith(".component.wasm"):
            raise SystemExit(
                f"{label}: standard app bundle staging entrypoint must be a .component.wasm file"
            )
        entry_root = out_dir
        entry_parts = relative_parts_under(entrypoint, entry_root, label)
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
    *,
    require_standard_app: bool = False,
) -> None:
    manifest_path = capsule_dir / "capsule.json"
    label = str(capsule_dir.resolve())
    regular_file_size_parts(capsule_dir, ["capsule.json"], label)
    raw = read_regular_file(manifest_path, f"{manifest_path}: capsule.json")
    try:
        manifest_text = raw.decode("utf-8")
    except UnicodeDecodeError as err:
        raise SystemExit(f"{manifest_path}: cannot read capsule.json: {err}") from err
    manifest = parse_json_object_strict(manifest_text, str(manifest_path))
    validate_manifest_metadata(manifest, str(manifest_path))
    verify_component_wit_hash(manifest, root, str(manifest_path))
    if not is_standard_app_bundle(manifest):
        if require_standard_app:
            # A release archive selected as a standard app must be measured; an
            # incomplete manifest must not exempt it from the budget.
            raise SystemExit(
                f"{manifest_path}: release capsule must be a Bus v2 standard app bundle "
                "(role app or viewer, type wasm, execution component, "
                "runtime_abi elastos.component/v1, bus_contract elastos:bus@2.0.0)"
            )
        return
    mib, limit = load_budget(root)
    total = bundle_total(capsule_dir, manifest, entrypoint, out_dir)
    if total > limit:
        raise SystemExit(
            f"{manifest_path}: standard app bundle is {total} bytes; "
            f"the limit is {limit} bytes ({mib} MiB)"
        )


def archive_member_parts(name: str, label: str) -> list[str]:
    if (
        not name
        or name.startswith("/")
        or "\\" in name
        or "\0" in name
        or (len(name) >= 2 and name[1] == ":" and name[0].isalpha())
    ):
        raise SystemExit(f"{label}: release capsule archive path must stay in its capsule")
    parts = [part for part in name.split("/") if part != ""]
    if not parts or any(part in (".", "..") for part in parts):
        raise SystemExit(f"{label}: release capsule archive path must stay in its capsule")
    if any(len(part) >= 2 and part[1] == ":" and part[0].isalpha() for part in parts):
        raise SystemExit(f"{label}: release capsule archive path must stay in its capsule")
    return parts


def check_archive(archive: pathlib.Path, root: pathlib.Path) -> None:
    """Measure a release capsule archive that must hold a standard app bundle.

    Release preparation selects this archive as a Bus v2 app/viewer bundle, so
    the generic exemption for non-standard capsules does not apply here: a
    manifest without full Bus v2 component metadata is refused, and the
    declared entrypoint is always measured.
    """
    label = str(archive)
    try:
        meta = archive.lstat()
    except OSError as err:
        raise SystemExit(f"{label}: release capsule archive must be a regular file") from err
    if stat.S_ISLNK(meta.st_mode) or not stat.S_ISREG(meta.st_mode):
        raise SystemExit(f"{label}: release capsule archive must be a regular file")
    try:
        package = tarfile.open(archive, "r:gz")
    except (tarfile.TarError, OSError) as err:
        raise SystemExit(f"{label}: cannot read release capsule archive: {err}") from err
    with package:
        members: list[tarfile.TarInfo] = []
        for member in package:
            members.append(member)
            if len(members) > MAX_ARCHIVE_MEMBERS:
                raise SystemExit(
                    f"{label}: release capsule archive has too many members "
                    f"({len(members)} > {MAX_ARCHIVE_MEMBERS})"
                )
        capsule_name: str | None = None
        unpacked = 0
        for member in members:
            parts = archive_member_parts(member.name, label)
            if capsule_name is None:
                capsule_name = parts[0]
            elif parts[0] != capsule_name:
                raise SystemExit(
                    f"{label}: release capsule archive path must stay in its capsule"
                )
            if member.issym() or member.islnk() or not (member.isfile() or member.isdir()):
                raise SystemExit(
                    f"{label}: release capsule archive member {member.name} must be a regular file"
                )
            if member.isfile():
                if member.size < 0:
                    raise SystemExit(
                        f"{label}: release capsule archive member {member.name} has an invalid size"
                    )
                unpacked += member.size
                if unpacked > BUNDLE_WALK_MAX_TOTAL_BYTES:
                    raise SystemExit(
                        f"{label}: release capsule archive exceeds bundle walk byte budget "
                        f"({BUNDLE_WALK_MAX_TOTAL_BYTES} bytes)"
                    )
        if capsule_name is None:
            raise SystemExit(f"{label}: release capsule archive is empty")
        with tempfile.TemporaryDirectory(prefix="standard-app-bundle-archive-") as scratch:
            dest_root = pathlib.Path(scratch)
            written = 0
            for member in members:
                parts = archive_member_parts(member.name, label)
                target = dest_root.joinpath(*parts)
                if member.isdir():
                    target.mkdir(parents=True, exist_ok=True)
                    continue
                target.parent.mkdir(parents=True, exist_ok=True)
                extracted = package.extractfile(member)
                if extracted is None:
                    raise SystemExit(
                        f"{label}: cannot read release capsule archive member {member.name}"
                    )
                remaining = member.size
                with target.open("wb") as output:
                    while remaining > 0:
                        chunk = extracted.read(min(1024 * 1024, remaining))
                        if not chunk:
                            raise SystemExit(
                                f"{label}: truncated release capsule archive member {member.name}"
                            )
                        remaining -= len(chunk)
                        written += len(chunk)
                        if written > BUNDLE_WALK_MAX_TOTAL_BYTES:
                            raise SystemExit(
                                f"{label}: release capsule archive exceeds bundle walk byte budget "
                                f"({BUNDLE_WALK_MAX_TOTAL_BYTES} bytes)"
                            )
                        output.write(chunk)
            check_capsule(dest_root / capsule_name, root, require_standard_app=True)


# Same admission limit as elastos_common::capsule_manifest_file::MAX_CAPSULE_MANIFEST_BYTES.
# The 2 MiB standard app bundle budget then applies to the combined bytes.
MAX_ARCHIVE_MANIFEST_BYTES = BUNDLE_WALK_MAX_TOTAL_BYTES


def archive_manifest(archive: pathlib.Path) -> dict | None:
    """Read only <root>/capsule.json from a release archive, bounded in size."""
    label = str(archive)
    try:
        meta = archive.lstat()
    except OSError as err:
        raise SystemExit(f"{label}: release capsule archive must be a regular file") from err
    if stat.S_ISLNK(meta.st_mode) or not stat.S_ISREG(meta.st_mode):
        raise SystemExit(f"{label}: release capsule archive must be a regular file")
    try:
        with tarfile.open(archive, "r:gz") as package:
            capsule_root: str | None = None
            for member in package:
                parts = [part for part in member.name.split("/") if part not in ("", ".")]
                if not parts:
                    continue
                if capsule_root is None:
                    capsule_root = parts[0]
                if parts != [capsule_root, "capsule.json"]:
                    continue
                if not member.isfile() or member.size > MAX_ARCHIVE_MANIFEST_BYTES:
                    raise SystemExit(
                        f"{label}: release capsule archive capsule.json must be a regular file "
                        f"of at most {MAX_ARCHIVE_MANIFEST_BYTES} bytes"
                    )
                extracted = package.extractfile(member)
                if extracted is None:
                    raise SystemExit(f"{label}: cannot read release capsule archive capsule.json")
                raw = extracted.read(MAX_ARCHIVE_MANIFEST_BYTES + 1)
                try:
                    text = raw.decode("utf-8")
                except UnicodeDecodeError as err:
                    raise SystemExit(f"{label}: cannot read capsule.json: {err}") from err
                return parse_json_object_strict(text, f"{label}: capsule.json")
    except (tarfile.TarError, OSError) as err:
        raise SystemExit(f"{label}: cannot read release capsule archive: {err}") from err
    return None


def is_projection(manifest: dict) -> bool:
    return (
        manifest.get("execution") == "web-projection"
        and manifest.get("runtime_abi") == PROJECTION_CONTRACT
    )


def source_standard_apps(root: pathlib.Path) -> dict[str, str]:
    """Source capsules that declare a standard app: manifest name -> folder name."""
    found: dict[str, str] = {}
    for base in ("capsules", os.path.join("elastos", "capsules")):
        folder = root / base
        if not folder.is_dir():
            continue
        for entry in sorted(folder.iterdir()):
            manifest_path = entry / "capsule.json"
            try:
                meta = manifest_path.lstat()
            except (FileNotFoundError, NotADirectoryError):
                continue
            except OSError as err:
                raise SystemExit(f"{manifest_path}: cannot inspect capsule.json: {err}") from err
            if not stat.S_ISREG(meta.st_mode):
                raise SystemExit(f"{manifest_path}: capsule.json must be a regular file")
            raw = read_regular_file(manifest_path, f"{manifest_path}: capsule.json")
            try:
                text = raw.decode("utf-8")
            except UnicodeDecodeError as err:
                raise SystemExit(f"{manifest_path}: cannot read capsule.json: {err}") from err
            manifest = parse_json_object_strict(text, str(manifest_path))
            if is_standard_app_bundle(manifest):
                found[str(manifest.get("name", entry.name))] = entry.name
    return found


def check_release_root(staging: pathlib.Path, root: pathlib.Path) -> list[str]:
    """Measure every standard app archive the release inventory ships.

    Archives are chosen by inventory and manifest metadata, never by product
    name. Validated Bus v2 standard apps are measured. Validated Bus v1 apps
    keep the same exemption as the directory gates. An app or viewer that is
    neither a declared web projection nor a validated Bus v1 bundle must be a
    measured Bus v2 standard app, and every standard app the source declares
    must ship a measured archive.
    """
    raw = read_regular_file(staging / "components.json", "release components.json")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as err:
        raise SystemExit(f"release components.json: cannot read: {err}") from err
    inventory = parse_json_object_strict(text, "release components.json")
    external = inventory.get("external")
    if not isinstance(external, dict):
        raise SystemExit("release components.json: external must be an object")
    artifacts = staging / "artifacts"
    measured: list[str] = []
    measured_names: set[str] = set()
    expected = source_standard_apps(root)
    for name, component in sorted(external.items()):
        if not isinstance(component, dict):
            continue
        platforms = component.get("platforms")
        if not isinstance(platforms, dict):
            continue
        for info in platforms.values():
            if not isinstance(info, dict):
                continue
            install_path = info.get("install_path", component.get("install_path"))
            release_path = info.get("release_path")
            if not (
                isinstance(install_path, str)
                and install_path.startswith("capsules/")
                and isinstance(release_path, str)
                and release_path.endswith(".tar.gz")
            ):
                continue
            safe_relative_parts(release_path, "release_path", "release components.json")
            archive = artifacts / release_path
            declared = name in expected or install_path.split("/", 1)[1] in expected.values()
            if not os.path.lexists(archive):
                if declared:
                    raise SystemExit(
                        f"{archive}: standard app {name} release archive is missing"
                    )
                continue
            manifest = archive_manifest(archive)
            if declared or (manifest is not None and is_standard_app_bundle(manifest)):
                # Guarded by test_release_root_measures_every_standard_app_archive_by_metadata
                # and test_release_root_refuses_a_source_standard_app_without_a_measured_archive.
                check_archive(archive, root)
                measured.append(release_path)
                measured_names.add(name)
                measured_names.add(install_path.split("/", 1)[1])
                continue
            if manifest is None or is_projection(manifest):
                continue
            if manifest.get("role") not in ("app", "viewer"):
                continue
            # Guarded by test_release_root_keeps_the_bus_v1_exemption.
            label = f"{archive}: capsule.json"
            validate_manifest_metadata(manifest, label)
            verify_component_wit_hash(manifest, root, label)
            if is_bus_v1_app_bundle(manifest):
                continue
            raise SystemExit(
                f"{archive}: release capsule must be a Bus v2 standard app bundle "
                "(role app or viewer, type wasm, execution component, "
                "runtime_abi elastos.component/v1, bus_contract elastos:bus@2.0.0)"
            )
    missing = sorted(
        name for name, folder in expected.items()
        if name not in measured_names and folder not in measured_names
    )
    if missing:
        raise SystemExit(
            "release inventory has no measured archive for standard app(s): " + ", ".join(missing)
        )
    return measured


def main(argv: list[str]) -> int:
    if len(argv) == 4 and argv[1] == "--archive":
        check_archive(pathlib.Path(argv[2]), pathlib.Path(argv[3]))
        return 0
    if len(argv) == 4 and argv[1] == "--release-root":
        for release_path in check_release_root(pathlib.Path(argv[2]), pathlib.Path(argv[3])):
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
