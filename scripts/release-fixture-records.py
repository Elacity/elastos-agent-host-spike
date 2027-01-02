"""Signed capsule records for isolated CI Homes, using the production signer."""
import atexit
import importlib.util
import io
import json
import os
import re
import shutil
import tempfile
from pathlib import Path
import subprocess
import stat
import sys
import tarfile


def signer():
    spec = importlib.util.spec_from_file_location("fixture_release_signer", Path(__file__).with_name("release-signer.py"))
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def complete_helper(name, component, data):
    """Give an installed helper of this source what a release ships beside its program: its manifest, and the icons that the
    manifest names. A real release cannot leave them out (publish-release.sh, release-platform-input.py) and Home refuses
    a helper without them, so no release of a test has less. What is installed stays as it is."""
    runtime = component.get("provider_runtime")
    if not isinstance(runtime, dict) or runtime.get("runtime_only") is True:
        return
    root = Path(__file__).resolve().parent.parent
    spec = importlib.util.spec_from_file_location("fixture_integrity", Path(__file__).with_name("components-release-integrity-check.py"))
    integrity = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(integrity)
    source, folder = integrity.source_capsule_root(root, name), data / "capsules" / name
    if source is None or not ((data / "bin" / name).is_file() or (folder / "capsule.json").is_file()):
        return  # a helper of the test itself, or one that this Home does not have
    folder.mkdir(parents=True, exist_ok=True)
    if not (folder / "capsule.json").exists():
        shutil.copyfile(source / "capsule.json", folder / "capsule.json")
    icons = json.loads((source / "capsule.json").read_bytes())["icon"]
    (folder / icons).mkdir(parents=True, exist_ok=True)
    for size in integrity.PROVIDER_ICON_SIZES:
        icon = f"{icons}/icon-{size}.png"
        if not (folder / icon).exists():
            shutil.copyfile(source / icon, folder / icon)


def stage_bundle_helper(source, cleanup=None, *, parent=None):
    """Give Cargo output private ownership and modes before signer admission."""
    source = Path(source).resolve(strict=True)
    if not source.is_file():
        raise ValueError("bundle CID helper must be a regular file")
    module = signer()
    candidates = [parent] if parent is not None else (
        os.environ.get("TMPDIR"), os.environ.get("XDG_RUNTIME_DIR"),
        os.environ.get("HOME"), str(Path(__file__).resolve().parent.parent))
    for candidate in candidates:
        if not candidate:
            continue
        try:
            parent = Path(candidate).resolve(strict=True)
            fd = module.directory_fd(parent, trusted=True)
            try:
                info = os.fstat(fd)
                if info.st_uid != os.getuid() or info.st_mode & 0o022:
                    continue
            finally:
                os.close(fd)
            break
        except (OSError, ValueError):
            continue
    else:
        raise ValueError("owned, signer-protected helper parent required")
    folder = Path(tempfile.mkdtemp(prefix="elastos-bundle-cid-", dir=parent)).resolve()
    try:
        os.chmod(folder, 0o700)
        os.close(module.directory_fd(folder, trusted=True))
        dest = folder / "bundle-cid"
        fd = os.open(dest, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o700)
        with os.fdopen(fd, "wb") as output, source.open("rb") as input_file:
            shutil.copyfileobj(input_file, output)
            output.flush()
            os.fchmod(output.fileno(), 0o500)
        if cleanup:
            cleanup(shutil.rmtree, folder, True)
        else:
            atexit.register(shutil.rmtree, folder, True)
        return dest
    except Exception:
        shutil.rmtree(folder, ignore_errors=True)
        raise


def bundle_helper(cleanup=None, *, parent=None):
    """Compile the source helper, including when only Runtime was built by CI."""
    root = Path(__file__).resolve().parent.parent
    result = subprocess.run(["cargo", "build", "--offline", "--locked", "-p", "elastos-bundle-identity",
                    "--bin", "bundle-cid", "--message-format=json"], cwd=root / "elastos",
                    check=True, stdout=subprocess.PIPE, text=True)
    # A builder can forward Cargo's final progress line to stdout. All other
    # lines are records, including ones with leading whitespace.
    finished = re.compile(r"\s*Finished `[^`]+` profile \[[^\]]+\] target\(s\) in (?:\d+m )?\d+(?:\.\d+)?s")
    artifacts = [json.loads(line) for line in result.stdout.splitlines()
                 if not finished.fullmatch(line)]
    binary, = [item["executable"] for item in artifacts if item.get("reason") == "compiler-artifact"
               and item.get("target", {}).get("name") == "bundle-cid" and item.get("executable")]
    return stage_bundle_helper(binary, cleanup=cleanup, parent=parent)


def verify_staged_bundle_helper(path):
    """Admit a helper staged before entering the journey's mapped-root namespace.

    Host root may be unmapped on ancestors. The private staging directory and
    executable remain owned by the mapped runner, with the original protection.
    This fixture verifier does not change the production signer's trust rule.
    """
    path = Path(path)
    if not path.is_absolute() or path != path.resolve(strict=True):
        raise ValueError("canonical absolute helper path required")
    overflow = None
    if sys.platform == "linux" and os.getuid() == 0:
        mappings = [tuple(map(int, row.split()))
                    for row in Path("/proc/self/uid_map").read_text().splitlines()]
        if (mappings and all(len(row) == 3 and row[2] > 0 for row in mappings)
                and not any(host == 0 for _, host, _ in mappings)):
            overflow = int(Path("/proc/sys/kernel/overflowuid").read_text())
    fd = os.open("/", os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        current = Path("/")
        for part in (*path.parent.parts[1:], None):
            info = os.fstat(fd)
            private = current == path.parent
            owners = (os.getuid(),) if private else (0, os.getuid(), overflow)
            if (info.st_uid not in owners or info.st_mode & 0o022
                    or (private and stat.S_IMODE(info.st_mode) != 0o700)):
                raise ValueError("protected staged helper directory required")
            if part is not None:
                child = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
                os.close(fd)
                fd = child
                current /= part
        helper_fd = os.open(path.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd)
        try:
            info = os.fstat(helper_fd)
            if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                    or info.st_uid != os.getuid() or info.st_mode & 0o022
                    or not info.st_mode & 0o100):
                raise ValueError("owned, protected executable helper required")
        finally:
            os.close(helper_fd)
    finally:
        os.close(fd)
    return path


def bind(manifest, read_artifact, helper):
    module = signer()
    # Pin the helper as the custodian does; never inherit a candidate helper.
    return module.bind_bundle_cids(manifest, read_artifact,
        helper_pin={"path": str(helper), "sha256": module.sha256(helper.read_bytes())},
        input_root=Path("/fixture-candidate-inputs"))


def release_fields(manifest, version, sign):
    module = signer()
    if not any(info.get("release_path") for component in manifest["external"].values()
               for entry in (component, component.get("capsule_metadata", {}))
               for info in entry.get("platforms", {}).values()):
        return {"capsule_records": [], "capsule_records_v2": []}
    did = sign({}, "elastos.release.v1")["signer_did"]
    payloads = module.capsule_record_payloads(manifest, did, version)
    apps = [sign(payload, module.AGENT_APP_DOMAIN) for payload in module.agent_app_payloads(manifest, payloads, did)]
    return {**({"agent_apps": apps} if apps else {}), "capsule_records": [sign(module.v1_capsule_record_payload(payload), module.CAPSULE_RECORD_DOMAIN)
                                for payload in payloads],
            "capsule_records_v2": [sign(payload, module.CAPSULE_RECORD_V2_DOMAIN) for payload in payloads]}


def installed(data, platform, helper, *, write_manifest=True):
    """Freeze installed source folders as fixture archives and cache their bytes.

    Source Homes may have unpublished capsule rows. The disposable release owns
    the packaged installed bytes, its receipts, and the empty release registry.
    write_manifest=False prepares native rows in memory and refuses folder writes.
    """
    module = signer()
    manifest = json.loads((data / "components.json").read_bytes())
    manifest["capsules"] = {}
    artifacts = {}
    folders = []
    companions = []
    extracted_files = []
    for name, component in manifest["external"].items():
        if write_manifest:
            complete_helper(name, component, data)
        metadata = component.get("capsule_metadata")
        contract_path = f"capsules/{name}"
        contract = data / contract_path / "capsule.json"
        if (metadata is None and isinstance(component.get("provider_runtime"), dict)
                and contract.is_file()):
            # Source setup installs the provider contract separately from its
            # executable. Signed capsule dependencies resolve the contract row.
            metadata = {"install_path": contract_path, "platforms": {platform: {}}}
            component["capsule_metadata"] = metadata
        for entry in (component, metadata):
            if not isinstance(entry, dict):
                continue
            platforms = entry.get("platforms", {})
            selected = platform if platform in platforms else "*"
            entry["platforms"] = {selected: platforms[selected]} if selected in platforms else {}
            for info in entry["platforms"].values():
                relative = info.get("install_path") or entry.get("install_path") or component.get("install_path")
                folder = data / relative if relative else None
                if folder is not None and module.capsule_install(relative) and folder.is_dir():
                    output = io.BytesIO()
                    with tarfile.open(fileobj=output, mode="w:gz") as archive:
                        def keep(member):
                            if Path(member.name).name in (
                                    ".elastos-cid", ".elastos-artifact-sha256", ".elastos-executable-sha256"):
                                return None
                            # The release reader accepts PAX paths, not
                            # fractional filesystem timestamps.
                            member.mtime = int(member.mtime)
                            return member
                        archive.add(folder, arcname="pkg", filter=keep)
                    raw = output.getvalue()
                    kind = "metadata" if entry is metadata else "capsule"
                    release_path = f"{name}-fixture-{kind}.tar.gz"
                    old_extract = info.get("extract_path", "")
                    old_release = info.get("release_path")
                    if entry is metadata:
                        for binary in component.get("platforms", {}).values():
                            if binary.get("release_path") == old_release and old_release and not binary.get("binary_path"):
                                extracted = binary.get("extract_path", "")
                                if extracted == old_extract:
                                    new_extract = "pkg"
                                else:
                                    assert extracted.startswith(old_extract + "/"), "fixture executable differs from metadata"
                                    new_extract = "pkg/" + extracted[len(old_extract) + 1:]
                                companions.append((binary, info, new_extract))
                        # Both selectors of this fixture archive name this host.
                        entry["platforms"] = {platform: info}
                    info.update(release_path=release_path, extract_path="pkg", install_path=relative,
                                checksum="sha256:" + module.sha256(raw), size=len(raw), cid=module.raw_cid(raw))
                    artifacts[release_path] = raw
                    folders.append((folder, info))
                elif info.get("release_path"):
                    if folder is not None and folder.is_file() and not info.get("extract_path"):
                        raw = folder.read_bytes()
                        info.update(checksum="sha256:" + module.sha256(raw), size=len(raw), cid=module.raw_cid(raw))
                        walked = module.walk_installed_folder(helper, raw, info, relative, name, entry, component, False)
                        info["bundle_cid"] = info["cid"] if walked is module.PAST_WALK_BUDGET or walked is None else walked
                        continue
                    elif not (info.get("cid") and info.get("size") and info.get("checksum")):
                        # Keep the original path until metadata can match an
                        # extracted executable (Kubo) to its fixture archive.
                        if folder is not None and folder.is_file() and not folder.is_symlink():
                            extracted_files.append(info)
                        else:
                            info.pop("release_path", None)
                        continue
                    info["bundle_cid"] = info["cid"]
    if not write_manifest and folders:
        raise ValueError("write_manifest=False cannot mutate capsule folders")
    # Name only the archives this fixture owns; retained host archives keep
    # their signed archive identity and are outside capsule-store admission.
    for folder, info in folders:
        # setup seals upstream metadata folders. Only this disposable fixture
        # owns these replacement receipts; keep its sealed modes after writing.
        mode = stat.S_IMODE(folder.stat().st_mode)
        folder.chmod(mode | 0o700)
        try:
            receipts = {".elastos-cid": info["cid"], ".elastos-artifact-sha256": info["checksum"][7:]}
            if folder.name == "home-cli":
                receipts[".elastos-executable-sha256"] = module.sha256((folder / "bin/home-cli").read_bytes())
            for name, value in receipts.items():
                path = folder / name
                prior_mode = stat.S_IMODE(path.stat().st_mode) if path.exists() else 0o400
                if path.exists():
                    path.chmod(prior_mode | 0o600)
                try:
                    path.write_text(value + "\n")
                finally:
                    path.chmod(prior_mode)
        finally:
            folder.chmod(mode)
        value = subprocess.run([str(helper), str(folder)], capture_output=True, text=True, check=False, timeout=60)
        if value.returncode == 2:
            info["bundle_cid"] = info["cid"]
        else:
            assert value.returncode == 0, value.stderr
            info["bundle_cid"] = value.stdout.strip()
        cache = data / "capsules/.archives" / info["checksum"][7:]
        cache.parent.mkdir(parents=True, exist_ok=True)
        cache.write_bytes(artifacts[info["release_path"]])
    # Only matched executables get the archive's signed path below.
    for info in extracted_files:
        info.pop("release_path", None)
    for binary, metadata, extracted in companions:
        for field in ("release_path", "checksum", "size", "cid", "bundle_cid"):
            binary[field] = metadata[field]
        binary["extract_path"] = extracted
    if write_manifest:
        (data / "components.json").write_text(json.dumps(manifest, sort_keys=True) + "\n")
    return manifest
