#!/usr/bin/env python3
"""SHA-256 of each file that decides what the bus-v2-paid test app does, and of the built app."""
import hashlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "elastos"
APP = "tests/fixtures/components/bus-v2-paid"
for name in (f"{APP}/src/lib.rs", f"{APP}/Cargo.toml", f"{APP}/Cargo.lock", f"{APP}/bus-v2-paid.component.wasm",
             "wit-bus-v2/elastos-bus-v2.wit", "wit-access/elastos-access-v0-1.wit",
             "crates/elastos-common/src/access_proof.rs"):
    print(hashlib.sha256((ROOT / name).read_bytes()).hexdigest(), name)
