#!/usr/bin/env python3
"""Keep shipped authority declarations readable by the previous Stable updater,
and keep every program a capsule starts itself pinned by the Runtime.

A capsule names a release program it starts as an ``external`` requirement. The
Runtime starts the capsule's own program, not that one, so the server has to pin
it: PROVIDER_HOST_TOOLS in elastos-server/src/binaries.rs lists each pair, and
the provider start checks the program's signed release row. A declaration the
list does not hold would be an unchecked start.
"""
import json
from pathlib import Path
import re
import subprocess

# Stable 2.0.1 (bde18c7ba), elastos-common/src/manifest.rs:1011-1016.
# An action word may be declared one Stable release after the validator accepts it.
STABLE_VERSION = "2.0.1"
STABLE_ACTIONS = frozenset(("read", "write", "execute", "delete", "message", "admin"))

HOST_TOOLS_SOURCE = Path("elastos/crates/elastos-server/src/binaries.rs")
HOST_TOOLS = re.compile(
    r"^pub\(crate\) const PROVIDER_HOST_TOOLS: \[\(&str, &str\); \d+\] = \[(.*?)^\];",
    re.M | re.S)


def pinned_programs(source):
    """The (capsule, program) pairs the provider start pins."""
    found = HOST_TOOLS.findall(source)
    if len(found) != 1:
        raise SystemExit(f"{HOST_TOOLS_SOURCE}: PROVIDER_HOST_TOOLS is missing or repeated")
    return set(re.findall(r'\("([^"]+)", "([^"]+)"\)', found[0]))


def unpinned_programs(manifests, pinned):
    """One line for each declared program without a pin, and each stale pin."""
    declared = {}
    for name, manifest in manifests.items():
        for item in manifest.get("requires") or []:
            if item.get("kind") == "external":
                declared[(manifest.get("name"), item.get("name"))] = name
    return [f"{declared[pair]}: {pair[0]} starts {pair[1]!r} with no pin in PROVIDER_HOST_TOOLS"
            for pair in sorted(set(declared) - pinned)] + [
            f"{HOST_TOOLS_SOURCE}: {pair[0]} no longer declares {pair[1]!r}"
            for pair in sorted(pinned - set(declared))]


def main():
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "--", "**/capsule.json", "capsule.json"]
    ).decode().split("\0")
    failures = []
    count = 0
    manifests = {}
    for name in filter(None, paths):
        manifest = json.loads(Path(name).read_text())
        count += 1
        manifests[name] = manifest
        for capability in (manifest.get("authority") or {}).get("capabilities", []):
            for action in capability.get("actions", []):
                if action not in STABLE_ACTIONS:
                    failures.append(f"{name}: authority action {action!r} is unsupported by Stable {STABLE_VERSION}")
    if not count:
        raise SystemExit("No capsule manifests found")
    pinned = pinned_programs(HOST_TOOLS_SOURCE.read_text())
    failures.extend(unpinned_programs(manifests, pinned))
    if failures:
        raise SystemExit("\n".join(failures))
    print(f"PASS: {count} capsule manifests use authority actions accepted by Stable {STABLE_VERSION}; "
          f"{len(pinned)} programs that capsules start are pinned")


if __name__ == "__main__":
    main()
