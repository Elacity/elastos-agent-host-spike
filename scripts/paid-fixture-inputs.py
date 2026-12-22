#!/usr/bin/env python3
"""The record of the committed bus-v2-paid test app: SHA-256 of its main inputs and of the built app.

scripts/check-bus-v2-fixture-drift.sh compares this output with built-from.txt.
"""
import hashlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "elastos"
APP = "tests/fixtures/components/bus-v2-paid"
print("""\
# These files were committed together. A change to one of them without a new record fails the drift check.
# Limit: this does not prove that the app was built from these sources. Its bytes differ by build machine, so
# nobody can check that by rebuilding it. Other code it links, such as the rest of elastos-common, is not listed.
# The installed test, scripts/v3-acceptance/path-05-paid-content.py, builds the app from source instead.""")
for name in (f"{APP}/src/lib.rs", f"{APP}/Cargo.toml", f"{APP}/Cargo.lock", f"{APP}/bus-v2-paid.component.wasm",
             "wit-bus-v2/elastos-bus-v2.wit", "wit-access/elastos-access-v0-1.wit",
             "crates/elastos-common/src/access_proof.rs"):
    print(hashlib.sha256((ROOT / name).read_bytes()).hexdigest(), name)
