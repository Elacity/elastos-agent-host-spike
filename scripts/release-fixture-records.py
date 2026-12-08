"""Signed capsule records for isolated CI Homes, using the production signer."""
import atexit
import importlib.util
import io
import json
import os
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


def stage_bundle_helper(source, cleanup=None):
    """Give Cargo output private ownership and modes before signer admission."""
    source = Path(source).resolve(strict=True)
    if not source.is_file():
        raise ValueError("bundle CID helper must be a regular file")
    module = signer()
    for candidate in (os.environ.get("TMPDIR"), os.environ.get("XDG_RUNTIME_DIR"),
                      os.environ.get("HOME"), str(Path(__file__).resolve().parent.parent)):
        if not candidate:
            continue
        try:
            parent = Path(candidate).resolve(strict=True)
            os.close(module.directory_fd(parent, trusted=True))
            if parent.stat().st_uid != os.getuid():
                continue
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


def bundle_helper(cleanup=None):
    """Compile the source helper, including when only Runtime was built by CI."""
    root = Path(__file__).resolve().parent.parent
    result = subprocess.run(["cargo", "build", "--offline", "--locked", "-p", "elastos-bundle-identity",
                    "--bin", "bundle-cid", "--message-format=json"], cwd=root / "elastos",
                    check=True, stdout=subprocess.PIPE, text=True)
    artifacts = [json.loads(line) for line in result.stdout.splitlines()]
    binary, = [item["executable"] for item in artifacts if item.get("reason") == "compiler-artifact"
               and item.get("target", {}).get("name") == "bundle-cid" and item.get("executable")]
    return stage_bundle_helper(binary, cleanup=cleanup)


def bind(manifest, read_artifact, helper):
    module = signer()
    # Pin the helper as the custodian does; never inherit a candidate helper.
    return module.bind_bundle_cids(manifest, read_artifact,
        helper_pin={"path": str(helper), "sha256": module.sha256(helper.read_bytes())},
        input_root=Path("/fixture-candidate-inputs"))


def records(manifest, version, sign):
    module = signer()
    if not any(info.get("release_path") for component in manifest["external"].values()
               for entry in (component, component.get("capsule_metadata", {}))
               for info in entry.get("platforms", {}).values()):
        return []
    did = sign({}, "elastos.release.v1")["signer_did"]
    return [sign(payload, module.CAPSULE_RECORD_DOMAIN)
            for payload in module.capsule_record_payloads(manifest, did, version)]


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
    for name, component in manifest["external"].items():
        metadata = component.get("capsule_metadata")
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
                            return None if Path(member.name).name in (
                                ".elastos-cid", ".elastos-artifact-sha256", ".elastos-executable-sha256") else member
                        archive.add(folder, arcname="pkg", filter=keep)
                    raw = output.getvalue()
                    release_path = name + "-fixture-capsule.tar.gz"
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
                        # An unbuilt source component is absent from this fixture release.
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
    for binary, metadata, extracted in companions:
        for field in ("release_path", "checksum", "size", "cid", "bundle_cid"):
            binary[field] = metadata[field]
        binary["extract_path"] = extracted
    if write_manifest:
        (data / "components.json").write_text(json.dumps(manifest, sort_keys=True) + "\n")
    return manifest
