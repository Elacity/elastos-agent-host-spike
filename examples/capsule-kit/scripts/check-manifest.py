#!/usr/bin/env python3
"""Check a component capsule's manifest (kit item A3).

Usage: python3 -I check-manifest.py <capsule.json> <wit> <name>

The manifest must be a component app named <name>, with the entrypoint
<name>.component.wasm. An app that `elastos capsule init` writes names each
interface package by its digest. Pass the packages directory for these apps.
The Bus v1 conformance fixture has its own check in check-elastos-bus-wit.mjs.
Moved here from examples/photo-viewer/verify.sh.
"""
import hashlib
import json
import pathlib
import sys

manifest_path, wit_path, name = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), sys.argv[3]
manifest = json.loads(manifest_path.read_text(encoding="utf-8"))

expected = {
    "schema": "elastos.capsule/v1",
    "name": name,
    "role": "app",
    "type": "wasm",
    "runtime_abi": "elastos.component/v1",
    "execution": "component",
    "entrypoint": f"{name}.component.wasm",
}

for key, value in expected.items():
    actual = manifest.get(key)
    if actual != value:
        raise SystemExit(f"{manifest_path}: expected {key}={value!r}, got {actual!r}")

if not wit_path.is_dir():
    raise SystemExit(f"{manifest_path}: pass the packages directory")

pins = manifest.get("wit_interfaces")
if not isinstance(pins, dict):
    raise SystemExit(f"{manifest_path}: expected a wit_interfaces object")
if "bus_contract" in manifest or "wit_world_sha256" in manifest:
    raise SystemExit(f"{manifest_path}: names the whole interface beside its packages")
if "elastos:core@0.1" not in pins:
    raise SystemExit(f"{manifest_path}: wit_interfaces does not name elastos:core@0.1")
if "elastos:ui@0.2" in pins and "elastos:ui@0.3" in pins:
    raise SystemExit(f"{manifest_path}: an app has one screen")
if "elastos:access@0.1" in pins and not manifest.get("access"):
    raise SystemExit(f"{manifest_path}: the proof package requires an item")
folders = {
    "elastos:core@0.1": "core-0.1",
    "elastos:ui@0.2": "ui-0.2",
    "elastos:ui@0.3": "ui-0.3",
    "elastos:modules@0.1": "modules-0.1",
    "elastos:messaging@0.1": "messaging-0.1",
    "elastos:webspace@0.1": "webspace-0.1",
    "elastos:carrier@0.1": "carrier-0.1",
    "elastos:access@0.1": "access-0.1",
}
for pin, digest in pins.items():
    folder = folders.get(pin)
    if folder is None:
        raise SystemExit(f"{manifest_path}: unknown interface {pin}")
    package = wit_path / folder / "package.wit"
    if hashlib.sha256(package.read_bytes()).hexdigest() != digest:
        raise SystemExit(f"{manifest_path}: {pin} does not match {package}")
