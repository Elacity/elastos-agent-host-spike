#!/usr/bin/env python3
"""The record of a committed paid test app: SHA-256 of its main inputs and of the built app.

Give its folder: bus-v2-paid, which believes its Home, or bus-v2-witnessed, which believes other nodes.

scripts/check-bus-v2-fixture-drift.sh compares this output with built-from.txt.
"""
import hashlib
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "elastos"
NAME = sys.argv[1] if len(sys.argv) > 1 else "bus-v2-paid"
APP = f"tests/fixtures/components/{NAME}"
print("""\
# These files were committed together. A change to one of them without a new record fails the drift check.
# Limit: this does not prove that the app was built from these sources. Its bytes differ by build machine, so
# nobody can check that by rebuilding it. Other code it links, such as the rest of elastos-common, is not listed.
# The installed test, scripts/v3-acceptance/path-05-paid-content.py, builds the app from source instead.""")
for name in (f"{APP}/src/lib.rs", f"{APP}/Cargo.toml", f"{APP}/Cargo.lock", f"{APP}/{NAME}.component.wasm",
             *(f"wit/packages-earlier/{name}/package.wit" for name in ("access-0.1", "core-0.1", "ui-0.2")),
             "crates/elastos-common/src/access_proof.rs",
             *(("crates/elastos-common/src/access_witness.rs", f"{APP}/capsule.json") if NAME == "bus-v2-witnessed" else ())):
    print(hashlib.sha256((ROOT / name).read_bytes()).hexdigest(), name)
