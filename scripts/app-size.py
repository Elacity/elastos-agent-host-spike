#!/usr/bin/env python3
"""Refuse an app of Home that is larger than the limit in elastos/perf-budgets.json.

  app-size.py DIR                  a finished app: every file in DIR counts, as Home installs it
  app-size.py --built PROGRAM DIR  an app's source folder: its capsule.json, icons and ready parts count, and PROGRAM

`elastos capsule build` holds the app of a maker to the same line, and the speed gate every installed one.
"""
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]


def limit():
    return json.loads((ROOT / "elastos/perf-budgets.json").read_text())["standard_app_package_mib"] * 1024 * 1024


def files(folder, program=None):
    """{name: bytes} of everything that Home would install."""
    if not (folder / "capsule.json").is_file():
        raise SystemExit(f"{folder} is not an app: it has no capsule.json, so nobody can say how large it is")
    if program is None:
        found = {path.relative_to(folder).as_posix(): path for path in folder.rglob("*") if not path.is_dir()}
    else:
        manifest = json.loads((folder / "capsule.json").read_text())
        found = {"capsule.json": folder / "capsule.json", manifest["entrypoint"]: program}
        if manifest.get("name") == "gba-emulator":
            for notice in ("UPSTREAM.md", "MPL-2.0.txt"):
                found[notice] = folder / "engine" / notice
        for path in (*(folder / (manifest.get("icon") or "").strip()).glob("icon-*.png"), *folder.glob("modules/*.wasm")):
            found[path.relative_to(folder).as_posix()] = path
    return {name: path.lstat().st_size for name, path in found.items()}


def refusal(name, sizes, most):
    """Why this app is too large, or None."""
    whole = sum(sizes.values())
    if whole <= most:
        return None
    largest = sorted(sizes.items(), key=lambda row: -row[1])[:5]
    return (f"{name} is too large: its files have {whole:,} bytes together, {whole - most:,} more than the "
            f"{most:,} bytes that an app may have. The largest: "
            + ", ".join(f"{file} {size:,}" for file, size in largest))


def main(words):
    program = Path(words[1]) if words[:1] == ["--built"] and len(words) == 3 else None
    if len(words) != (3 if program else 1):
        raise SystemExit(__doc__)
    folder = Path(words[-1]).resolve()
    why = refusal(folder.name, files(folder, program), limit())
    if why:
        raise SystemExit(why)


if __name__ == "__main__":
    main(sys.argv[1:])
