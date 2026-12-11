#!/usr/bin/env python3
"""Run CORE-1 installed admission checks for the pinned booking candidate.

Use a stopped, disposable installed Home with dev_mode = false on the first
line of config.toml and an empty bundle store. The runner leaves the clean
accepted slot in that Home for inspection. Supply an unused receipt directory.

Fixture directory: clean/ is the inert web-app fixture with no requirements,
and unpinned/ is an otherwise identical copy with one unpinned requirement.
Supply clean.sig.json and unpinned.sig.json from the trusted test publisher,
and wrong-publisher.sig.json for clean/ from a different test publisher.
Keep publisher keys outside the fixture directory. Only test keys are needed.

Rows 6 and VM run pinned Rust tests with isolated fixtures. These tests do not
prove behavior on the installed Home. Use --dry-run --output DIR to write the
census without running commands or touching a Home.
"""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

CANDIDATE = "53c1d8354fb555463998748b10bdc022a200d0c3"
TREE = "fee1a31a9aa534a76de8de2c8b479bc25a851c7d"
ROWS = (
    ("1", "CLI run, data and MicroVM", "#2089"),
    ("2", "CLI serve", "#2089"),
    ("3", "Shared folder", "#2089"),
    ("4", "Local/HTTP folder start", "#2089"),
    ("5", "Store staging", "#2085"),
    ("6", "Installed release launch, staging and refresh", "#2081"),
    ("7", "Supervisor VM", "#2094"),
    ("8", "Browser assets and Home package", "PR unconfirmed (slice 5)"),
    ("9", "Approved provider", "#2093"),
    ("10", "Explicit rollback", "PR unconfirmed (rollback follow-up)"),
    ("11", "Installed native provider and renderer", "PR unconfirmed (slice 7)"),
    ("12", "Web shell", "#2089 and PR unconfirmed (slice 7)"),
    ("13", "Carrier supervisor", "#2094"),
    ("VM", "Browser VM image", "separate image verification gate"),
)
REFUSALS = {
    "changed-byte": "bundle_signature_names_another_cid:",
    "wrong-publisher": "bundle_signature_not_accepted:",
    "unpinned": "bundle_requirement_unpinned:",
}

REGRESSIONS = {
    "6": (
        "release_without_records_is_refused_at_both_launch_entries",
        "installed_component_start_admits_claimed_update_restart_only_with_signed_bytes",
        "a_staged_update_refuses_a_wrong_record_bundle_cid",
        "a_cli_update_refuses_a_kept_root_whose_cid_pin_changed",
    ),
    "VM": (
        "signed_image_install_refuses_changed_bytes_and_missing_entry",
        "malformed_signed_entry_is_an_invalid_artifact_even_with_dev_mode_config",
    ),
}
INSTALLED_GAPS = {
    "6": "Requires a separate disposable Home and signed release fixtures "
         "for launch, staging and refresh with and without capsule records.",
    "VM": "Requires a separate disposable Home and signed Browser VM image "
          "fixtures for this platform.",
}


def sha256(path):
    # Same streaming hash as the existing installed journey controller.
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def snapshot(root):
    """Observe files, directories and modes. Refuse links and special files."""
    if root.is_symlink():
        raise ValueError(f"unexpected symlink: {root}")
    if not root.exists():
        return None
    result = {}
    for path in [root, *sorted(root.rglob("*"))]:
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise ValueError(f"unexpected entry: {path}")
        result[str(path.relative_to(root))] = [
            path.stat().st_mode, sha256(path) if path.is_file() else None,
        ]
    return result


def command(argv, env, home, timeout=30):
    argv = list(map(str, argv))
    try:
        proc = subprocess.run(argv, cwd=home, env=env, capture_output=True,
                              text=True, errors="replace", timeout=timeout)
        return dict(command=argv, returncode=proc.returncode,
                    stdout=proc.stdout, stderr=proc.stderr)
    except (OSError, subprocess.TimeoutExpired) as error:
        return dict(command=argv, returncode=None, error=type(error).__name__)


def json_stdout(observation):
    if observation["returncode"] == 0:
        try:
            result = json.loads(observation["stdout"])
            return result if isinstance(result, dict) else {}
        except ValueError:
            pass
    return {}


def outcome(case, observation, before, after, cid, signature_hash, source=None):
    expected = REFUSALS.get(case)
    code = observation["returncode"]
    if expected:
        # An unrelated failure, signal, timeout, or success with refusal text
        # does not prove that the admission gate refused the request.
        stderr = observation.get("stderr", "")
        refused = any(line.startswith((expected, "Error: " + expected))
                      for line in stderr.splitlines())
        passed = code is not None and code > 0 and refused and before == after
    else:
        accepted = json_stdout(observation)
        passed = (accepted.get("cid") == cid and accepted.get("files_written") is True
                  and (before is None or set(before) == {"."})
                  and after is not None and cid in after
                  and after.get(cid + ".sig.json", [None, None])[1] == signature_hash)
        if passed:
            files = {name[len(cid) + 1:]: entry[1] for name, entry in after.items()
                     if name.startswith(cid + "/") and entry[1] is not None}
            passed = files == source and set(after) == (
                {".", cid, cid + ".sig.json"} |
                {f"{cid}/{prefix}" for name in files
                 for prefix in (name, *map(str, Path(name).parents)) if prefix != "."}
            )
    return dict(case=case, expected_refusal=expected, actual=observation,
                store_before=before, store_after=after,
                status="NOT RUN" if code is None else "PASS" if passed else "FAIL")


def stage(runtime, home, data, fixtures, work, env, row):
    clean = fixtures / "clean"
    unpinned = fixtures / "unpinned"
    clean_file = clean / "browser/index.html"
    for folder in (clean, unpinned):
        snapshot(folder)
        if not folder.is_dir():
            raise ValueError("both fixture directories are required")
    clean_manifest = json.loads((clean / "capsule.json").read_text())
    unpinned_manifest = json.loads((unpinned / "capsule.json").read_text())
    requires = unpinned_manifest.pop("requires", [])
    if (not isinstance(requires, list) or len(requires) != 1
            or not isinstance(requires[0], dict)
            or set(requires[0]) != {"kind", "name"}
            or requires[0]["kind"] != "capsule"
            or clean_manifest.get("requires")
            or unpinned_manifest != {k: v for k, v in clean_manifest.items() if k != "requires"}
            or clean_manifest.get("type") != "web-projection"):
        raise ValueError("expected identical passive manifests except for one unpinned requirement")
    other_files = lambda folder: {k: v[1] for k, v in snapshot(folder).items()
                                  if k != "capsule.json"}
    if other_files(clean) != other_files(unpinned):
        raise ValueError("unpinned fixture changes files other than the manifest")
    if not clean_file.is_file() or not clean_file.stat().st_size:
        raise ValueError("fixture must contain a nonempty browser/index.html")
    changed = work / "changed-byte"
    shutil.copytree(clean, changed)
    target = changed / "browser/index.html"
    raw = target.read_bytes()
    target.chmod(0o600)
    target.write_bytes(bytes([raw[0] ^ 1]) + raw[1:])

    store = data / "capsules/by-cid"
    if store.exists() and any(store.iterdir()):
        raise ValueError("bundle store must be empty before booking")
    if any(p.is_symlink() for p in (store, store.parent)):
        raise ValueError("bundle store path must stay inside the disposable Home")
    cases = (("changed-byte", changed, "clean"),
             ("wrong-publisher", clean, "wrong-publisher"),
             ("unpinned", unpinned, "unpinned"),
             ("clean", clean, "clean"))
    row.update(cases=[], fixture_cids={}, cid_commands=[])
    signatures = {}
    signer_dids = {}
    for case, folder, signature in cases:
        observation = command([runtime, "stage-bundle", folder], env, home)
        row["cid_commands"].append(observation)
        cid = json_stdout(observation).get("cid", "")
        if not isinstance(cid, str) or not re.fullmatch(r"b[a-z2-7]+", cid):
            raise ValueError("installed Runtime did not report a fixture CID")
        row["fixture_cids"][case] = cid
        path = fixtures / (signature + ".sig.json")
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"missing regular signature file: {path}")
        signing = json.loads(path.read_text())
        signed_cid = cid if case != "changed-byte" else None
        if not isinstance(signing, dict) or (
                signed_cid is not None and signing.get("cid") != signed_cid):
            raise ValueError("fixture signature does not name its intended CID")
        did = signing.get("signer_did")
        if not isinstance(did, str) or not did.startswith("did:key:"):
            raise ValueError("fixture signature must name its test publisher")
        signer_dids[case] = did
        signatures[case] = path
    cids = row["fixture_cids"]
    if cids["clean"] != cids["wrong-publisher"] or len(set(cids.values())) != 3:
        raise ValueError("fixture CID relationships differ from the booking cases")

    if (signer_dids["clean"] != signer_dids["unpinned"]
            or signer_dids["clean"] == signer_dids["wrong-publisher"]):
        raise ValueError("expected one trusted fixture publisher and one distinct publisher")

    for case, folder, _ in cases:
        signature = signatures[case]
        before = snapshot(store)
        source = {name: entry[1] for name, entry in snapshot(folder).items()
                  if entry[1] is not None}
        signature_hash = sha256(signature)
        observation = command([runtime, "stage-bundle", folder, "--signature", signature], env, home)
        check = outcome(case, observation, before, snapshot(store), cids[case],
                        signature_hash, source)
        row["cases"].append(check)
        if check["status"] != "PASS":
            # A partial write could invalidate all subsequent comparisons.
            break
    row["status"] = row["cases"][-1]["status"]
    if row["status"] == "NOT RUN":
        row["reason"] = "The staging command did not return a result. See cases."


def regression_status(test, observation):
    matches = re.findall(
        rf"^test (?:[\w]+::)*{re.escape(test)} \.\.\. (ok|FAILED)$",
        observation.get("stdout", ""), re.MULTILINE,
    )
    code = observation["returncode"]
    if matches == ["FAILED"] and code is not None and code > 0:
        return "FAIL"
    if matches == ["ok"] and code == 0:
        return "PASS"
    return "NOT RUN"


def run_regression_rows(rows, workspace, env):
    for row in rows:
        tests = REGRESSIONS.get(row["row"])
        if tests is None:
            continue
        row.pop("reason", None)
        row["cases"] = []
        for test in tests:
            actual = command(
                ["cargo", "test", "--locked", "--offline", "-p", "elastos-server",
                 "--lib", test, "--", "--test-threads=1"], env, workspace, timeout=1800,
            )
            status = regression_status(test, actual)
            case = dict(case=test, status=status, actual=actual)
            if status == "NOT RUN":
                case["reason"] = "Cargo did not report a completed result for this test."
            row["cases"].append(case)
        statuses = {case["status"] for case in row["cases"]}
        row["status"] = ("FAIL" if "FAIL" in statuses else
                         "PASS" if statuses == {"PASS"} else "NOT RUN")
        if row["status"] == "NOT RUN":
            row["reason"] = "One or more fixture tests did not report a result. See cases."


def source_regressions(rows):
    repo = Path(__file__).resolve().parent.parent
    env = os.environ.copy()

    def git(*args):
        result = command(["git", *args], env, repo)
        if result["returncode"] != 0:
            raise ValueError("Could not verify pinned regression sources and build lease.")
        return result["stdout"].strip()

    try:
        if (git("rev-parse", CANDIDATE + "^{tree}") != TREE
                or git("diff", "--name-only", CANDIDATE, "--", "elastos",
                       ".cargo", "rust-toolchain.toml")
                or git("ls-files", "--others", "--exclude-standard", "--", "elastos",
                       ".cargo", "rust-toolchain.toml")):
            raise ValueError("Regression sources differ from the pinned candidate.")
        if sys.platform not in ("darwin", "linux"):
            raise ValueError("The selected Browser VM fixture tests require macOS or Linux.")
        git_dir = Path(git("rev-parse", "--path-format=absolute", "--git-common-dir"))
        # Allow 20 GiB for a cold debug build, plus the required 2 GiB reserve.
        if shutil.disk_usage(tempfile.gettempdir()).free < 22 * 1024**3:
            raise ValueError("A cold fixture build needs 22 GiB of free scratch capacity.")
        with (git_dir / "local-ai-heavy-build.lock").open("a+") as lease:
            try:
                fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise ValueError("Another local build owns the shared build lease.") from None
            with tempfile.TemporaryDirectory(prefix="core1-booking-tests-") as folder:
                env.update(CARGO_TARGET_DIR=folder, CARGO_BUILD_BUILD_DIR=folder,
                           CARGO_TERM_COLOR="never")
                for name in tuple(env):
                    if name.startswith("ELASTOS_"):
                        env.pop(name)
                run_regression_rows(rows, repo / "elastos", env)
    except (OSError, ValueError) as error:
        for row in rows:
            if row["row"] in REGRESSIONS and "cases" not in row:
                row["reason"] = str(error)


def census():
    rows = []
    for number, name, pr in ROWS:
        available = number == "5" or number in REGRESSIONS
        row = dict(row=number, name=name, pr=pr,
                   status="NOT RUN", in_candidate=available,
                   reason=("Check has not started." if available else
                           "Required change is absent from the pinned booking candidate."))
        if number in REGRESSIONS:
            row.update(scope="source fixtures", installed_proof={
                "status": "NOT RUN", "reason": INSTALLED_GAPS[number],
            })
        if number in ("6", "10", "VM"):
            row["expected_refusal"] = ("BrowserVmImageInvalid" if number == "VM"
                                       else "UpdateRequired")
        rows.append(row)
    return rows


def run(args, receipt):
    home = args.home.resolve(strict=True)
    data = args.data_dir.resolve(strict=True)
    runtime = args.runtime.resolve(strict=True)
    expected_data = (home / ("Library/Application Support" if sys.platform == "darwin"
                             else ".local/share") / "elastos")
    if data != expected_data or not runtime.is_relative_to(home):
        raise ValueError("use the installed binary and platform data directory of the disposable Home")
    if not runtime.is_file() or not os.access(runtime, os.X_OK):
        raise ValueError("installed Runtime must be executable")
    if sha256(runtime) != args.runtime_sha256:
        raise ValueError("installed Runtime differs from the candidate install receipt")
    config = data / "config.toml"
    if config.is_symlink() or (not config.read_text().startswith("dev_mode = false\n")):
        raise ValueError("disposable Home config.toml must start with dev_mode = false")
    components = data / "components.json"
    if not components.is_file():
        raise ValueError("installed components.json is required")
    receipt["components_sha256"] = sha256(components)
    receipt["config_sha256"] = sha256(config)
    receipt["dev_mode"] = False
    binaries = {str(runtime.relative_to(home)): sha256(runtime)}
    bin_dir = data / "bin"
    if bin_dir.is_symlink():
        raise ValueError("installed bin directory must stay inside the Home")
    for path in sorted(bin_dir.iterdir()) if bin_dir.is_dir() else ():
        if path.is_file() and path.stat().st_mode & 0o111:
            if not path.resolve(strict=True).is_relative_to(home):
                raise ValueError("installed binary link leaves the Home")
            binaries[str(path.relative_to(home))] = sha256(path)
    receipt["installed_binary_sha256"] = binaries
    env = {"HOME": str(home), "XDG_DATA_HOME": str(data.parent),
           "PATH": os.defpath, "LANG": "C", "NO_COLOR": "1"}
    row = receipt["rows"][4]
    try:
        with tempfile.TemporaryDirectory(prefix="core1-booking-fixture-") as folder:
            stage(runtime, home, data, args.fixtures.resolve(strict=True), Path(folder), env, row)
    except (OSError, ValueError) as error:
        row["reason"] = str(error)
    if row["status"] != "NOT RUN":
        row.pop("reason", None)
    if any(sha256(home / path) != digest for path, digest in binaries.items()):
        raise ValueError("installed binary changed during booking")


def write_receipts(output, receipt):
    output.mkdir(mode=0o700, parents=False, exist_ok=False)
    (output / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    lines = ["Row | Result | PR | Path", "--- | --- | --- | ---"]
    for row in receipt["rows"]:
        lines.append("{row} | {status} | {pr} | {name}".format(**row))
    for row in receipt["rows"]:
        if "reason" in row:
            lines.append(f'{row["row"]} {row["status"]} — {row["reason"]}')
        if "installed_proof" in row:
            proof = row["installed_proof"]
            lines.append(f'{row["row"]} result scope — {row["scope"]}')
            lines.append(f'{row["row"]} installed proof {proof["status"]} — {proof["reason"]}')
    if "error" in receipt:
        lines.extend(["", receipt["error"]])
    (output / "receipt.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--output", type=Path, required=True)
    for name in ("home", "data-dir", "runtime", "fixtures"):
        parser.add_argument("--" + name, type=Path)
    parser.add_argument("--runtime-sha256",
                        help="Runtime SHA-256 from the install receipt for " + CANDIDATE)
    parser.add_argument("--disposable-home", action="store_true",
                        help="Confirm that this stopped test Home can retain the clean slot")
    args = parser.parse_args()
    if args.output.exists() or args.output.is_symlink():
        parser.error("output directory already exists")
    receipt = dict(schema="elastos.core1.booking/v1", commit=CANDIDATE,
                   tree=TREE, rows=census())
    if args.dry_run:
        for row in receipt["rows"]:
            if row["in_candidate"]:
                row["reason"] = "Dry run. No checks were executed."
        write_receipts(args.output, receipt)
        return 0
    for name in ("home", "data_dir", "runtime", "fixtures", "runtime_sha256", "disposable_home"):
        if not getattr(args, name):
            parser.error("--" + name.replace("_", "-") + " is required outside dry mode")
    try:
        run(args, receipt)
    except (OSError, ValueError) as error:
        receipt["error"] = str(error)
        for row in receipt["rows"]:
            if row["row"] == "5" and row["status"] == "NOT RUN":
                row["reason"] = str(error)
    source_regressions(receipt["rows"])
    write_receipts(args.output, receipt)
    if "error" in receipt or any(row["status"] == "FAIL" for row in receipt["rows"]):
        return 1
    return 2 if any(row["status"] == "NOT RUN"
                    or row.get("installed_proof", {}).get("status") == "NOT RUN"
                    for row in receipt["rows"]) else 0


if __name__ == "__main__":
    sys.exit(main())
