#!/usr/bin/env python3
"""Run CORE-1 installed admission checks for the pinned booking candidate.

Use a stopped, disposable installed Home with dev_mode = false on the first
line of config.toml and an empty bundle store. The runner leaves the member
slot in that Home for inspection. Supply an unused receipt directory.

Fixture directory: clean/ and unpinned/ are foreign roots. clean/ is the inert
web-app fixture with no requirements, and unpinned/ is an otherwise identical
copy with one name-only requirement. member/ is the exact installed passive
web member, including its signed name-only dependency. Supply clean.sig.json,
unpinned.sig.json and member.sig.json from the trusted test publisher, and
wrong-publisher.sig.json for clean/ from a different test publisher.
Keep publisher keys outside the fixture directory. Only test keys are needed.

Rows 6 and VM run pinned Rust tests with isolated fixtures. These tests do not
prove behavior on the installed Home. Omit all installed inputs to run only
the source fixtures and record row 5 as NOT RUN. Use --dry-run --output DIR to write the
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

CANDIDATE = "21fe7c160307f48c84521cfdd9887d0e4c3150f7"
TREE = "ba8b3c4348e965a49302d7f596cd80f9ffe74bca"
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
    "unpinned": "bundle_not_release_row:",
    "clean": "bundle_not_release_row:",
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
    "6": "No installed release fixture input: --fixtures only supplies staged bundles. "
         "This check needs a candidate Home and signed releases with and without capsule records.",
    "VM": "No installed Browser VM image fixture input: --fixtures only supplies staged bundles. "
          "This check needs a trusted platform image manifest and matching image bytes.",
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
    except subprocess.TimeoutExpired as error:
        return dict(command=argv, returncode=None, error=f"Timed out after {timeout}s.",
                    stdout=(error.stdout or b"").decode(errors="replace"),
                    stderr=(error.stderr or b"").decode(errors="replace"))
    except OSError as error:
        return dict(command=argv, returncode=None, start_error=str(error))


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
    result = dict(case=case, expected_refusal=expected, actual=observation,
                  store_before=before, store_after=after,
                  status="PASS" if passed else "FAIL")
    if "start_error" in observation and before == after:
        result.update(status="NOT RUN", reason=observation["start_error"])
    return result


def stage(runtime, home, data, fixtures, work, env, row):
    clean = fixtures / "clean"
    unpinned = fixtures / "unpinned"
    member = fixtures / "member"
    clean_file = clean / "browser/index.html"
    for folder in (clean, unpinned, member):
        snapshot(folder)
        if not folder.is_dir():
            raise ValueError("clean, unpinned and member fixture directories are required")
    clean_manifest = json.loads((clean / "capsule.json").read_text())
    unpinned_manifest = json.loads((unpinned / "capsule.json").read_text())
    if not isinstance(clean_manifest, dict) or not isinstance(unpinned_manifest, dict):
        raise ValueError("fixture manifests must be JSON objects")
    requires = unpinned_manifest.pop("requires", [])
    if (not isinstance(requires, list) or len(requires) != 1
            or not isinstance(requires[0], dict)
            or set(requires[0]) != {"kind", "name"}
            or requires[0]["kind"] != "capsule"
            or clean_manifest.get("requires")
            or unpinned_manifest != {k: v for k, v in clean_manifest.items() if k != "requires"}
            or clean_manifest.get("type") != "web-projection"):
        raise ValueError("expected identical passive manifests except for one unpinned requirement")
    member_manifest = json.loads((member / "capsule.json").read_text())
    member_requires = None
    if isinstance(member_manifest, dict):
        member_requires = member_manifest.get("requires")
    member_dep = None
    if isinstance(member_requires, list) and len(member_requires) == 1:
        member_dep = member_requires[0]
    if (not isinstance(member_manifest, dict)
            or member_manifest.get("type") != "web-projection"
            or not isinstance(member_dep, dict)
            or set(member_dep) != {"kind", "name"}
            or member_dep.get("kind") != "capsule"
            or not isinstance(member_dep.get("name"), str)
            or not member_dep["name"]):
        raise ValueError(
            "member fixture must be a passive web manifest with one name-only dependency")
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
             ("clean", clean, "clean"),
             ("member", member, "member"))
    row.update(cases=[], fixture_cids={}, cid_commands=[])
    signatures = {}
    signer_dids = {}
    signed_cids = {}
    for case, _, signature in cases:
        path = fixtures / (signature + ".sig.json")
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"missing regular signature file: {path}")
        signing = json.loads(path.read_text())
        signed_cid = signing.get("cid") if isinstance(signing, dict) else None
        if not isinstance(signed_cid, str) or not re.fullmatch(r"b[a-z2-7]+", signed_cid):
            raise ValueError("fixture signature must name a CID")
        signed_cids[case] = signed_cid
        did = signing.get("signer_did")
        if not isinstance(did, str) or not did.startswith("did:key:"):
            raise ValueError("fixture signature must name its test publisher")
        signer_dids[case] = did
        signatures[case] = path
    if (len({signer_dids["clean"], signer_dids["unpinned"], signer_dids["member"]}) != 1
            or signer_dids["clean"] == signer_dids["wrong-publisher"]):
        raise ValueError("expected one trusted fixture publisher and one distinct publisher")
    if (signed_cids["clean"] != signed_cids["wrong-publisher"]
            or signed_cids["clean"] == signed_cids["unpinned"]
            or signed_cids["member"] in {signed_cids["clean"], signed_cids["unpinned"]}):
        raise ValueError("fixture signature CIDs do not match the booking cases")

    cids = row["fixture_cids"]
    for case, folder, _ in cases:
        observation = command([runtime, "stage-bundle", folder], env, home)
        row["cid_commands"].append(observation)
        if "start_error" in observation:
            raise ValueError(observation["start_error"])
        # The Runtime started. Fail unless the remaining checks prove success.
        row["status"] = "FAIL"
        cid = json_stdout(observation).get("cid", "")
        if not isinstance(cid, str) or not re.fullmatch(r"b[a-z2-7]+", cid):
            raise ValueError("installed Runtime did not report a fixture CID")
        cids[case] = cid
    if cids["clean"] != cids["wrong-publisher"] or len(set(cids.values())) != 4:
        raise ValueError("fixture CID relationships differ from the booking cases")
    if any(cids[case] != signed_cids[case] for case in cids if case != "changed-byte"):
        raise ValueError("Runtime fixture CID differs from its signature")

    store_changed = False
    for case, folder, _ in cases:
        if store_changed:
            row["cases"].append(dict(
                case=case, status="NOT RUN",
                reason="A previous refusal check changed the store. A fresh store is required."))
            continue
        signature = signatures[case]
        before = snapshot(store)
        source = {name: entry[1] for name, entry in snapshot(folder).items()
                  if entry[1] is not None}
        signature_hash = sha256(signature)
        observation = command([runtime, "stage-bundle", folder, "--signature", signature], env, home)
        check = outcome(case, observation, before, snapshot(store), cids[case],
                        signature_hash, source)
        row["cases"].append(check)
        store_changed = check["store_after"] != before
    summarize_cases(row)


def regression_status(test, observation):
    matches = re.findall(
        rf"^test (?:[\w]+::)*{re.escape(test)} \.\.\. (ok|FAILED)$",
        observation.get("stdout", ""), re.MULTILINE,
    )
    code = observation["returncode"]
    if matches == ["ok"] and code == 0:
        return "PASS"
    if matches or (code != 0 and re.search(r"^running [1-9][0-9]* tests?$",
                                          observation.get("stdout", ""), re.MULTILINE)):
        return "FAIL"
    return "NOT RUN"


def summarize_cases(row):
    statuses = {case["status"] for case in row["cases"]}
    row["status"] = ("FAIL" if "FAIL" in statuses else
                     "PASS" if statuses == {"PASS"} else "NOT RUN")
    if row["status"] == "NOT RUN":
        row["reason"] = next(case["reason"] for case in row["cases"]
                             if case["status"] == "NOT RUN")
    else:
        row.pop("reason", None)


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
                diagnostics = actual.get("stderr", "").splitlines()
                diagnostic = next((line for line in diagnostics if line.startswith("error")), None)
                case["reason"] = (actual.get("start_error") or actual.get("error") or diagnostic
                                  or "Cargo did not select and execute the named test.")
            row["cases"].append(case)
        summarize_cases(row)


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
        lock = git_dir / "local-ai-heavy-build.lock"
        # An existing flock needs no write access on the local filesystem.
        with lock.open("r" if lock.exists() else "a+") as lease:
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
                   status="NOT RUN" if available else "SKIP", in_candidate=available,
                   reason=("Check has not started." if available else
                           "Required change is absent from the pinned booking candidate."))
        if number in REGRESSIONS:
            row.update(scope="source fixtures", installed_proof={
                "status": "NOT RUN", "reason": INSTALLED_GAPS[number],
            })
        if number in ("6", "VM"):
            row["installed_proof"]["expected_refusal"] = (
                "BrowserVmImageInvalid" if number == "VM" else "UpdateRequired")
        if number == "10":
            row["expected_refusal"] = "UpdateRequired"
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
    if any(sha256(home / path) != digest for path, digest in binaries.items()):
        raise ValueError("installed binary changed during booking")


def write_receipts(output, receipt):
    output.mkdir(mode=0o700, parents=False, exist_ok=False)
    (output / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    lines = ["Row | Result | PR | Path | Installed proof", "--- | --- | --- | --- | ---"]
    for row in receipt["rows"]:
        installed = row.get("installed_proof", {}).get("status", "—")
        lines.append("{row} | {status} | {pr} | {name}".format(**row) + f" | {installed}")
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
                        help="Confirm that this stopped test Home can retain the member slot")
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
    inputs = ("home", "data_dir", "runtime", "fixtures", "runtime_sha256", "disposable_home")
    if any(getattr(args, name) for name in inputs):
        for name in inputs:
            if not getattr(args, name):
                parser.error("--" + name.replace("_", "-") + " is required with installed inputs")
        try:
            run(args, receipt)
        except (OSError, ValueError) as error:
            row = next(row for row in receipt["rows"] if row["row"] == "5")
            if row["status"] == "NOT RUN":
                row["reason"] = str(error)
            else:
                receipt["error"] = str(error)
    else:
        receipt["rows"][4]["reason"] = (
            "No candidate Runtime, disposable Home or signed staging fixtures supplied.")
    source_regressions(receipt["rows"])
    write_receipts(args.output, receipt)
    if "error" in receipt or any(row["status"] == "FAIL" for row in receipt["rows"]):
        return 1
    return 2 if any(row["status"] == "NOT RUN"
                    or row.get("installed_proof", {}).get("status") == "NOT RUN"
                    for row in receipt["rows"]) else 0


if __name__ == "__main__":
    sys.exit(main())
