#!/usr/bin/env python3
"""Run the path tests of scripts/v3-installed-binary-acceptance.sh and write the table.

Every check below always gets exactly one row. A test file that is missing, that says nothing about a
check, that stops, or that hangs can never turn into a PASS.

This repository is public, so the table says PASS, FAIL, NOT CONNECTED or NO RESULT with a neutral reason. What a
test saw goes only to the file named by --private, which CI may not use.
"""
import argparse
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
STATES = ("PASS", "FAIL", "NOT CONNECTED", "NO RESULT")
NEUTRAL = {"FAIL": "the acceptance test does not pass; its owner has the details",
           "NOT CONNECTED": "the installed program does not offer this yet, or no full test exists",
           "NO RESULT": "the test could not find out, for example on a busy machine; run it again"}
TIME_LIMIT = int(os.environ.get("V3_PATH_SECONDS", 3600))
# The 12 paths of the wiring map and the checks each one proves.
PATHS = {
    1: ("First start and Home startup", ["CORE-2", "SEC-CON-2"]),
    2: ("App install and admission", ["CORE-1", "BUS-1", "NS-1", "KIT-2"]),
    3: ("App launch in the key-free worker", ["CORE-3"]),
    4: ("App revocation and live stop", ["CC-4"]),
    5: ("Paid content", ["PAID-1"]),
    6: ("Agents", ["ID-1"]),
    7: ("Secure storage area", ["SEC-ENC"]),
    8: ("Lock, unlock and setup keys", ["SEC-NSU"]),
    9: ("Messages and web access", ["BUS-2", "WEB-1", "CARRIER-1"]),
    10: ("Signed updates and rollback", ["UPG-1"]),
    11: ("Developer tools", ["CC-1", "CC-2", "KIT-1"]),
    12: ("Security audit records", ["SEC-AUD"]),
}


def test_files(number, folder, tree):
    """The branch's own test for this path when it has one, else the shared one: ([files], whose)."""
    own = tree / "scripts/v3-acceptance"
    for place, whose in ((own, "branch"), (folder, "shared")):
        files = [file for file in sorted(place.glob(f"path-{number:02d}-*")) if file.suffix in (".py", ".sh")]
        if files:
            return files, whose if own.resolve() != folder.resolve() else "shared"
    return [], "none"


def run_path(number, files, work):
    """{check: (state, reason)} for one path."""
    title, checks = PATHS[number]
    rows = {}
    if len(files) != 1:
        why = "no acceptance test is plugged in for this path" if not files else "more than one test file for this path"
        return {check: ("NOT CONNECTED" if not files else "NO RESULT", why) for check in checks}
    command = [sys.executable if files[0].suffix == ".py" else "bash", str(files[0])]
    env = dict(os.environ, V3_WORK=str(work), PYTHONDONTWRITEBYTECODE="1", PYTHONPATH=str(HERE))
    with (work / "test.log").open("w+") as log:
        process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=log, env=env, cwd=work, text=True,
                                   start_new_session=True)
        try:
            output, _ = process.communicate(timeout=TIME_LIMIT)
            ended = process.returncode
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGTERM)
            try:
                output, _ = process.communicate(timeout=30)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                output, _ = process.communicate()
            ended = "timeout"
        log.seek(0)
        errors = [line.strip() for line in log if line.strip()]
    for line in output.splitlines():
        parts = line.split("\t", 3)
        if parts[0] != "RESULT":
            continue
        if len(parts) != 4 or parts[1] not in checks or parts[2] not in STATES or not parts[3].strip():
            return {check: ("NO RESULT", f"the test printed a result line that cannot be read: {line[:80]}") for check in checks}
        if parts[1] in rows:
            rows[parts[1]] = ("NO RESULT", "the test gave two results for this check")
        else:
            rows[parts[1]] = (parts[2], parts[3].strip())
    problem = None
    if ended == "timeout":
        problem = f"the test did not end within {TIME_LIMIT} seconds"
    elif ended != 0:
        problem = f"the test ended with code {ended}: {errors[-1][:160] if errors else 'no message'}"
    for check in checks:
        if problem and rows.get(check, ("PASS",))[0] == "PASS":
            rows[check] = ("NO RESULT", problem)
        rows.setdefault(check, ("NO RESULT", problem or "the test said nothing about this check"))
    return rows


def clear(work, base):
    """Delete a folder this run made. Refuse anything that is not directly inside our own base."""
    real, root = work.resolve(strict=True), base.resolve(strict=True)
    if work.is_symlink() or real.parent != root or root.name != "elastos-v3-acceptance" or not real.name.startswith("p"):
        raise SystemExit(f"refused to delete {real}: it is not a test folder directly inside {root}")
    shutil.rmtree(real, ignore_errors=True)


def digest(path):
    import hashlib
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--path", type=int, action="append", choices=sorted(PATHS))
    parser.add_argument("--require-all", action="store_true")
    parser.add_argument("--tests", type=Path, default=HERE, help=argparse.SUPPRESS)
    parser.add_argument("--private", type=Path, help="also write what the tests saw to this file")
    options = parser.parse_args()
    if options.private and (os.environ.get("CI") or os.environ.get("GITHUB_ACTIONS")):
        raise SystemExit("--private is refused in CI: its logs and uploads are public")
    tree = Path(os.environ.get("V3_TREE") or ROOT)
    options.out.mkdir(parents=True, exist_ok=True)
    program = Path(os.environ["V3_BIN"]) / "elastos"
    commit = os.environ.get("V3_COMMIT") or subprocess.run(["git", "-C", str(tree), "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
    rows, private, chosen = [], [], options.path or sorted(PATHS)
    # The signer's helper must not sit in /tmp: the signer refuses a folder that other users can write above.
    safe = Path(os.environ.get("RUNNER_TEMP") or Path.home() / ".cache") / "elastos-v3-acceptance"
    base = Path(os.environ["V3_WORK_ROOT"]) / "elastos-v3-acceptance" if os.environ.get("V3_WORK_ROOT") else safe
    for folder in (safe, base):
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    os.environ["V3_SAFE"] = str(safe)
    for number, (title, checks) in PATHS.items():
        if number not in chosen:
            rows += [dict(check=check, path=number, title=title, state="NOT CONNECTED", ran=False, test="none",
                          reason="not run this time (--path)") for check in checks]
            continue
        began = time.monotonic()
        work = Path(tempfile.mkdtemp(prefix=f"p{number}-", dir=base))
        files, whose = test_files(number, options.tests, tree)
        found = run_path(number, files, work)
        if options.private and (work / "test.log").is_file():
            private.append(f"--- path {number} log, last lines\n" + "\n".join(
                (work / "test.log").read_text(errors="replace").splitlines()[-40:]))
        clear(work, base)
        for check in checks:
            state, reason = found[check]
            private.insert(sum(row["ran"] for row in rows), f"{check:<10} {state:<14} {reason}")
            rows.append(dict(check=check, path=number, title=title, state=state, ran=True, test=whose,
                             reason=NEUTRAL.get(state, reason)))
        print(f"path {number:2d} {time.monotonic() - began:5.0f} s  " +
              ", ".join(f"{check} {found[check][0]}" for check in checks), file=sys.stderr, flush=True)
    ran = [row for row in rows if row["ran"]]
    count = {state: sum(row["state"] == state for row in ran) for state in STATES}
    result = {"schema": "elastos.v3-acceptance/v1", "commit": commit or "unknown",
              "program_sha256": digest(program), "platform": f"{os.uname().sysname}-{os.uname().machine}",
              "count": count, "closed": sorted(row["check"] for row in rows if row["state"] == "PASS"), "rows": rows}
    (options.out / "v3-acceptance.json").write_text(json.dumps(result, indent=2) + "\n")
    lines = [f"{'check':<10} {'path':<38} {'state':<14} reason"]
    lines += [f"{row['check']:<10} {row['path']:>2} {row['title']:<35} {row['state']:<14} {row['reason']}" for row in rows]
    lines.append(f"{count['PASS']} of the {len(ran)} checks tried work in the installed program; {count['FAIL']} fail, "
                 f"{count['NOT CONNECTED']} not connected, {count['NO RESULT']} no result. {len(rows) - len(ran)} not tried. Commit {result['commit'][:12]}.")
    (options.out / "v3-acceptance.txt").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))
    if options.private:
        options.private.parent.mkdir(parents=True, exist_ok=True)
        with os.fdopen(os.open(options.private, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as file:
            file.write("PRIVATE: may describe unfixed faults. Do not commit, post or upload.\n" + "\n".join(private) + "\n")
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a") as page:
            page.write("### v3 checks in the installed program\n\n| check | path | state | reason |\n|---|---|---|---|\n")
            page.writelines(f"| {row['check']} | {row['path']} {row['title']} | {row['state']} | "
                            f"{row['reason'].replace('|', '/')} |\n" for row in rows)
    return 1 if options.require_all and any(row["state"] != "PASS" for row in ran) else 0


if __name__ == "__main__":
    sys.exit(main())
