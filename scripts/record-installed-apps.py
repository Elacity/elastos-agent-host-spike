#!/usr/bin/env python3
"""Write down which app folders an installation from this source has just put into a Home.

record-installed-apps.py DATA_DIR BUNDLE_CID

Home starts the program of an app from a folder only when the folder still is what an installation put there: its own
record (capsules/install-cids.json) names each folder and the CID of its content. `elastos setup` writes that record for
what it unpacks from a release. An installation from source copies the folders itself, so it writes the record here, as
its last step. A copied Home needs this again, because the record names each folder with its whole path.
"""
import fcntl
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

LEDGER, LOCK = "install-cids.json", ".install-cids.lock"
CID = re.compile(r"bafybei[a-z2-7]{52}")


def is_program(folder):
    """Whether Home starts this folder as a program of its own."""
    manifest = folder / "capsule.json"
    if folder.is_symlink() or not folder.is_dir() or not manifest.is_file():
        return False
    return json.loads(manifest.read_text()).get("runtime_abi") == "elastos.component/v1"


def content_name(program, folder):
    """The name of what is in this folder, or None when it is no bundle that can have one."""
    done = subprocess.run([str(program), str(folder)], capture_output=True, text=True, timeout=600)
    names = CID.findall(done.stdout)
    if done.returncode == 0 and len(names) == 1:
        return names[0]
    print(f"[record-installed-apps] {folder.name} has no record: {(done.stderr or done.stdout).strip()[-300:]}", file=sys.stderr)
    return None


def record(data, program):
    """Records every app of this Home and returns their names. A folder that has no name of its content loses its row."""
    capsules = (Path(data) / "capsules").resolve(strict=True)
    named = {str(folder): content_name(program, folder) for folder in sorted(capsules.iterdir())
             if not folder.name.startswith(".") and is_program(folder)}
    with os.fdopen(os.open(capsules / LOCK, os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW, 0o600), "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        ledger = capsules / LEDGER
        rows = json.loads(ledger.read_text()) if ledger.is_file() and not ledger.is_symlink() else {}
        rows = {folder: cid for folder, cid in {**rows, **named}.items() if cid}
        # mkstemp gives the file to its owner only. The rename replaces a link and does not follow it.
        handle, scratch = tempfile.mkstemp(prefix=LEDGER, dir=capsules)
        with os.fdopen(handle, "w") as output:
            json.dump(rows, output, indent=2, sort_keys=True)
            output.flush()
            os.fsync(output.fileno())
        os.replace(scratch, ledger)
    return sorted(Path(folder).name for folder, cid in named.items() if cid)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    print(f"[record-installed-apps] {len(record(sys.argv[1], sys.argv[2]))} apps recorded")
