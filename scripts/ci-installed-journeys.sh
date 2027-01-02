#!/usr/bin/env bash
set -euo pipefail
umask 077
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
CI_HOME="${CI_SOURCE_HOME:?Set CI_SOURCE_HOME to the receipt-bound source Home}"
EVIDENCE="${RUNNER_TEMP}/source-home-journeys"
DATA="${CI_HOME}/.local/share/elastos"
[[ "$(uname -s)" != Darwin ]] || DATA="${CI_HOME}/Library/Application Support/elastos"
export CI_MODEL_INPUTS="${CI_HOME}/model-inputs/inputs"
mkdir -p "$EVIDENCE"
# A journey can fail before it writes its first receipt.
case "${1:-}" in
    documents|home|home-repeat|model-repair|two-home-messages) touch "$EVIDENCE/.started" ;;
esac

# Check the original installation before a fixture copies it or writes new checksums.
if [[ "${1:-}" == app-worker || "${1:-}" == documents ]]; then
    python3 -I - "$DATA" "$1" <<'PY'
import json, os, sys
from pathlib import Path
from runpy import run_path

data = Path(sys.argv[1])
receipt = json.loads((data / "receipts/source-home-installation.json").read_text())
source = run_path("scripts/install-source-home-runtime.py")["source_identity"](Path.cwd())
if not source["clean"] or source != receipt["source"]:
    raise SystemExit("the current source differs from the installation receipt")
digest = run_path("scripts/ci-installed-journeys.py")["digest"]

def verify(path, checksum):
    if "sha256:" + digest(path) != checksum:
        raise SystemExit(f"{path.name} differs from the source installation")

verify(data / "components.json", receipt["components_sha256"])
manifest = json.loads((data / "components.json").read_text())
runtime = receipt["runtime"]
if runtime["parity"] is not True or runtime["built_sha256"] != runtime["installed_sha256"]:
    raise SystemExit("the installed runtime differs from the build")
verify(data / "bin/elastos", runtime["installed_sha256"])
worker = "elastos-component-worker"

def checksum(name):
    return manifest["external"][name]["platforms"][receipt["platform"]]["checksum"]

verify(data / "bin" / worker, checksum(worker))
if sys.argv[2] == "documents":
    verify(data / "capsules/documents/documents.component.wasm", manifest["capsules"]["documents"]["entrypoint_sha256"])
    helpers = set(run_path("scripts/helper-box-acceptance.py")["REQUIRED"]) | {"localhost-provider"}
    # Include optional helpers with direct binary checksums. The fixture supplies its own Kubo.
    for name, component in manifest["external"].items():
        info = component.get("platforms", {}).get(receipt["platform"], {})
        if name in (worker, "kubo") or info.get("extract_path"):
            continue
        if info.get("install_path") == f"bin/{name}" and (data / "bin" / name).is_file():
            helpers.add(name)
    for name in sorted(helpers):
        verify(data / "bin" / name, checksum(name))
else:
    for name in ("localhost-provider", "did-provider"):
        verify(data / "bin" / name, checksum(name))
    built = Path(os.environ.get("CARGO_TARGET_DIR", "elastos/target")) / "release"
    verify(built / "elastos", runtime["built_sha256"])
    verify(built / worker, checksum(worker))
PY
fi

case "${1:-}" in
    prepare)
        case "$(uname -s)-$(uname -m)" in
            Linux-x86_64) PLATFORM=linux-amd64 ;;
            Linux-aarch64|Linux-arm64) PLATFORM=linux-arm64 ;;
            Darwin-arm64) PLATFORM=darwin-arm64 ;;
            *) echo "Unsupported installed journey platform" >&2; exit 1 ;;
        esac
        # Source Homes prepare the engine through the current licensed recipe.
        # Kubo is installed before the source installation receipt is written.
        # Signed-release on-demand acquisition has a separate acceptance proof.
        python3 - "$DATA" "$PLATFORM" <<'PY'
from pathlib import Path
from runpy import run_path
import sys
journey = run_path("scripts/ci-installed-journeys.py")
data = Path(sys.argv[1]).resolve()
journey["require_disk_space"](data)
assert journey["engine_receipt"](data)["platform"] == sys.argv[2]
PY
        # The existing verifier owns the pinned weight and license identities.
        scripts/pinned-model-consumer-proof.sh "${CI_HOME}/model-inputs" --fetch --check-inputs
        if [[ "${CI_MODEL_REPAIR_JOURNEY:-false}" == true ]]; then
            timeout --kill-after=30 1200 node scripts/ci-model-package.mjs repair-inputs "${CI_HOME}/model-inputs/qwen-inputs"
        fi
        ;;
    documents)
        # The installed program and its installed helpers, on a fresh Home.
        python3 -I scripts/helper-box-acceptance.py "$DATA/bin/elastos" "$DATA/bin"
        python3 -I - "$CI_HOME" "$DATA" "$EVIDENCE/documents" <<'PYDOCS'
import json, os, subprocess, sys
from pathlib import Path
from runpy import run_path
journey = run_path("scripts/ci-installed-journeys.py")
home, data, evidence = map(Path, sys.argv[1:])
evidence.mkdir(parents=True, exist_ok=True)
journey["require_disk_space"](data)
receipt = json.loads((data / "receipts/source-home-installation.json").read_text())
assert receipt["source"]["clean"] is True
assert receipt["source"]["commit"] == subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
assert receipt["source"]["tree"] == subprocess.check_output(["git", "rev-parse", "HEAD^{tree}"], text=True).strip()
assert receipt["runtime"]["installed_sha256"] == "sha256:" + journey["digest"](data / "bin/elastos")
destination = evidence.parent.parent / "source-home-documents-fixture"
data = journey["prepare_documents_fixture"](home, data, destination)
home = destination
# Bind the numeric loopback, but browse by name: WebAuthn refuses an IP address as the passkey site (main's home journey does the same).
number = journey['free_port']()
address = f"localhost:{number}"
environment = dict(os.environ, HOME=str(home), XDG_DATA_HOME=str(data.parent))
with (home / "documents-runtime.private.log").open("wb") as log:
    child = subprocess.Popen([str(data / "bin/elastos"), "gateway", "--addr", f"127.0.0.1:{number}"], env=environment, stdout=log, stderr=log, start_new_session=True)
    try:
        journey["wait_healthy"](child, address, "Documents", log=home / "documents-runtime.private.log")
        subprocess.run(["node", "scripts/documents-typed-frame-installed-smoke.mjs", f"http://{address}", str(data), str(evidence)], env=environment, check=True, timeout=240)
    finally:
        cleanup = journey["cleanup_runtime"](child, data)
        (evidence / "cleanup.json").write_text(json.dumps(cleanup) + "\n")
        assert cleanup["status"] == "passed", "Documents test process cleanup"
PYDOCS
        ;;
    app-worker)
        # Install, spoil and restore the worker with the built programs. Then,
        # in Homes of their own, the installed programs run apps: every app
        # process is the key-free worker, and no worker means no app.
        python3 scripts/component-worker-install-smoke.py -v
        ELASTOS_ACCEPTANCE_BIN="$DATA/bin" python3 scripts/app-worker-acceptance.py -v
        ;;
    model-repair)
        python3 scripts/ci-installed-journeys.py "$CI_HOME" "$DATA" "$EVIDENCE/model-repair" --model-repair
        ;;
    two-home-messages)
        if [[ "${CI_TWO_HOME_NETWORK_MATRIX:-false}" == true ]]; then
            bash scripts/ci-two-home-namespace-preflight.sh
            scripts/test-behaviour.sh inputs
            inputs="${BEHAVIOUR_INPUTS:-${RUNNER_TEMP:-${HOME}/.cache/elastos-runtime}/behaviour}"
            if [[ "${PLAYWRIGHT_SYSTEM_DEPS:-}" == installed ]]; then
                python3 -I scripts/ci-playwright-deps-check.py "$inputs/browser/node_modules/.bin/playwright" chromium
                python3 -I scripts/ci-playwright-deps-check.py --node "$inputs/core/node_modules/node/bin/node" "$inputs/core/node_modules/playwright-core/cli.js" chromium
            fi
            export NODE_PATH="$inputs/browser/node_modules"
            export BROWSER_OPERATOR_PLAYWRIGHT_CORE="$inputs/core/node_modules/playwright-core"
            python3 scripts/ci-installed-journeys.py --two-home-matrix --evidence-dir "$EVIDENCE/two-home-messages"
        else
            python3 scripts/ci-installed-journeys.py "$CI_HOME" "$DATA" "$EVIDENCE/two-home-messages" --two-home-messages
        fi
        ;;
    home)
        python3 scripts/ci-installed-journeys.py "$CI_HOME" "$DATA" "$EVIDENCE/engine-absent-home" --home-only
        if [[ "${CI_FINITE_MEMORY:-false}" == true ]]; then
            python3 scripts/ci-installed-journeys.py "$CI_HOME" "$DATA" "$EVIDENCE/memory-refusal-home" --finite-memory 1
        fi
        # The workflow names the one job whose reply Get crosses Carrier from a holder Home.
        if [[ "${CI_CARRIER_GET:-false}" == true ]]; then
            if [[ "${CI_FINITE_MEMORY:-false}" == true ]]; then
                python3 scripts/ci-installed-journeys.py "$CI_HOME" "$DATA" "$EVIDENCE" --carrier-get --finite-memory 4
            else
                python3 scripts/ci-installed-journeys.py "$CI_HOME" "$DATA" "$EVIDENCE" --carrier-get
            fi
        elif [[ "${CI_FINITE_MEMORY:-false}" == true ]]; then
            python3 scripts/ci-installed-journeys.py "$CI_HOME" "$DATA" "$EVIDENCE" --finite-memory 4
        else
            python3 scripts/ci-installed-journeys.py "$CI_HOME" "$DATA" "$EVIDENCE"
        fi
        ;;
    engine-box)
        # The source Home's own binaries, engine and model, in a throwaway Home.
        case "$(uname -s)-$(uname -m)" in
            Linux-x86_64) engine="${ELASTOS_LLAMA_AMD64_BUNDLE:?}" ;;
            Linux-*) engine="${ELASTOS_LLAMA_ARM64_BUNDLE:?}" ;;
            *) engine="$(python3 -c 'import json; print(next(r["source"]["checksum"].replace(":", "-") for r in json.load(open("scripts/release-upstream-recipes.json"))["recipes"] if (r["component"], r["platform"]) == ("llama-server", "darwin-arm64")))')"
               engine="${SETUP_SOURCE_HOME_UPSTREAM_CACHE:-target-build/upstream-cache}/$engine" ;;
        esac
        bash scripts/ci-engine-box.sh "$DATA/bin" "$engine" \
            "$CI_MODEL_INPUTS/SmolLM2-135M-Instruct-Q8_0.gguf" "$EVIDENCE/engine-box"
        ;;
    home-repeat)
        python3 scripts/ci-installed-journeys.py "$CI_HOME" "$DATA" "$EVIDENCE/engine-absent-home" --home-only
        python3 scripts/ci-installed-journeys.py "$CI_HOME" "$DATA" "$EVIDENCE" --repeat 3
        ;;
    summary)
        python3 - "$EVIDENCE" "$DATA" <<'PY'
import json, os, subprocess, sys
from pathlib import Path
from runpy import run_path
journey = run_path("scripts/ci-installed-journeys.py")
digest = journey["digest"]
root, data = map(Path, sys.argv[1:])
# The summary runs even when setup failed. Ignore its own output on a rerun.
journeys_started = any(path.name != "core-summary.json" for path in root.iterdir())
commit = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
tree = subprocess.check_output(["git", "rev-parse", "HEAD^{tree}"], text=True).strip()
runtime = data / "bin/elastos"
# The two-Home matrix installs a Runtime of its own; its shard has no source Home.
sha = (digest(runtime) if runtime.is_file() else "not installed: this row ran only the two-Home matrix"
       if os.environ.get("CI_CORE_JOURNEYS") == "false" and os.environ.get("CI_TWO_HOME_NETWORK_MATRIX") == "true"
       else "unavailable: installation did not complete")
provider = data / "bin/model-provider"
provider_sha = digest(provider) if provider.is_file() else "unavailable: provider installation did not complete"
source_manifest_sha = digest(data / "components.json") if (data / "components.json").is_file() else "unavailable"
try:
    engine = journey["engine_receipt"](data)
except (OSError, ValueError, AssertionError, KeyError, RuntimeError):
    engine = None
carrier = os.environ.get("CI_CARRIER_GET") == "true"
finite = os.environ.get("CI_FINITE_MEMORY") == "true"
repair = os.environ.get("CI_MODEL_REPAIR_JOURNEY") == "true"
# A sharded workflow row that ran only the two-Home journey says so with the
# exact word false; anything else requires the core journeys as before.
core = os.environ.get("CI_CORE_JOURNEYS") != "false"
messages_path = root / "two-home-messages/installed-journeys.json"
messages = json.loads(messages_path.read_text()) if messages_path.exists() else {}
matrix_path = root / "two-home-messages/matrix.json"
matrix = json.loads(matrix_path.read_text()) if matrix_path.exists() else None
messages_required = os.environ.get("CI_TWO_HOME_MESSAGES") == "true"
matrix_required = os.environ.get("CI_TWO_HOME_NETWORK_MATRIX") == "true"
if not core and (carrier or finite or repair):
    raise SystemExit("carrier Get, finite-memory and model-repair results belong to the core journeys")
if not (core or messages_required):
    raise SystemExit("installed journey summary was given no journey to require")
results = {name: "failed or not run" for name in (
    "home_screenshots", "model_package_admission", *(["carrier_get"] if carrier else []),
    "installed_runtime_reply", "engine_box", "model_timing_observer", "process_cleanup", "disk_reserve")} if core else {}
elapsed = 0
records = []
paths = sorted(root.glob("run-*/installed-journeys.json")) or [root / "installed-journeys.json"]
for path in paths:
    if path.exists():
        row = json.loads(path.read_text())
        records.append(row)
        elapsed += row.get("elapsed_seconds", 0) + row.get("fixture_preparation_seconds", 0)
expected_runs = 3 if sys.platform == "darwin" else 1
for name in results:
    if len(records) == expected_runs and all(row.get("results", {}).get(name) == "passed" for row in records):
        results[name] = "passed"
spread = (journey["TIMING"]["timing_spread"](records, expected_runs) if sys.platform == "darwin" else
          {"status": "unavailable_with_confined_provider_stderr", "expected_runs": expected_runs, "recorded_runs": len(records)})
current = lambda row: (row.get("candidate") == commit and row.get("source_tree") == tree
                       and row.get("installed_runtime_sha256") == sha
                       and row.get("installed_model_provider_sha256") == provider_sha
                       and row.get("source_components_sha256") == source_manifest_sha)
if len(records) != expected_runs or engine is None or any(not current(row) or row.get("installed_engine") != engine for row in records):
    spread = {"status": "incomplete", "expected_runs": expected_runs, "recorded_runs": len(records)}
if not core:
    spread = {"status": "not_required_two_home_only", "expected_runs": 0, "recorded_runs": len(records)}
memory_path = root / "memory-refusal-home/installed-journeys.json"
memory = json.loads(memory_path.read_text()) if memory_path.exists() else {}
if finite:
    results["finite_1gib_refusal"] = ("passed" if current(memory) and memory.get("installed_engine") == engine
                                     and journey["finite_receipt_valid"](memory, 1)
                                     and all(memory.get("results", {}).get(name) == "passed" for name in
                                             ("home_screenshots", "model_package_admission", "process_cleanup", "disk_reserve"))
                                     else "failed or not run")
    results["finite_4gib_lifecycle"] = ("passed" if len(records) == 1 and current(records[0])
                                      and records[0].get("installed_engine") == engine
                                      and journey["finite_receipt_valid"](records[0], 4) else "failed or not run")
    elapsed += memory.get("elapsed_seconds", 0) + memory.get("fixture_preparation_seconds", 0)
absence_path = root / "engine-absent-home/installed-journeys.json"
absence = json.loads(absence_path.read_text()) if absence_path.exists() else {}
if core:
    results["engine_absent_home"] = ("passed" if current(absence) and absence.get("engine_absent") is True
                                    and absence.get("dispatch_unavailable_reason") == "source_engine_required"
                                    and absence.get("process_cleanup", {}).get("before", {}).get("llama_server") == 0
                                    and all(absence.get("results", {}).get(name) == "passed" for name in
                                            ("engine_absent_home", "engine_absent_refusal", "home_screenshots", "process_cleanup", "disk_reserve"))
                                    else "failed or not run")
elapsed += absence.get("elapsed_seconds", 0) + absence.get("fixture_preparation_seconds", 0)
if messages_required:
    try:
        if matrix_required:
            message_current = (matrix is not None and set(matrix["arrangements"]) == set(journey["MESSAGE_NETWORKS"])
                and matrix["identity"]["candidate"] == commit and matrix["identity"]["source_tree"] == tree
                and all(journey["two_home_receipt_valid"](row, matrix["identity"], arrangement)
                        for arrangement, row in matrix["arrangements"].items()))
            messages = matrix or {}
        else:
            message_current = journey["two_home_receipt_valid"](messages, journey["installed_message_identity"](data))
    except (OSError, ValueError, KeyError, AssertionError):
        message_current = False
    for name in ("community_post", "direct_received", "sender_delivered", "offline_pending", "restart_delivery"):
        results["two_home_" + name] = "passed" if message_current else "failed or not run"
elapsed += messages.get("elapsed_seconds", 0)
repair_path = root / "model-repair/installed-journeys.json"
repair_record = json.loads(repair_path.read_text()) if repair and repair_path.exists() else {}
if repair:
    repair_current = (current(repair_record) and engine is not None
                      and repair_record.get("installed_engine") == engine
                      and all(repair_record.get("results", {}).get(name) == "passed" for name in
                              ("home_screenshots", "model_package_admission", "carrier_get", "installed_runtime_reply", "engine_box",
                               "model_timing_observer", "process_cleanup", "disk_reserve")))
    for name in ("model_stop_get_different", "model_interrupted_get_retry", "model_remaining_fetch"):
        results[name] = ("passed" if repair_current and repair_record.get("results", {}).get(name) == "passed"
                         else "failed or not run")
    elapsed += repair_record.get("elapsed_seconds", 0) + repair_record.get("fixture_preparation_seconds", 0)
(root / "core-summary.json").write_text(json.dumps({
    "candidate": commit, "source_tree": tree, "installed_runtime_sha256": sha,
    "results": results, "elapsed_seconds": elapsed, "model_timing_spread": spread,
    "fixture_policy": "fresh Home state and engine process per run; verified source engine prerequisite; same host with potentially warm OS file cache"
                      + ("; reply package only on a separate holder Home, fetched over Carrier" if carrier else ""),
    "core_journeys": core,
    "engine_absent_home": absence,
    **({"two_home_messages": messages} if messages_required else {}),
    **({"finite_memory_refusal": memory} if finite else {}),
    **({"model_repair": repair_record} if repair else {}),
}, indent=2) + "\n")
with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
    summary.write(f"### Installed journeys\n\nCandidate: `{commit}`\n\nSource tree: `{tree}`\n\nInstalled Runtime SHA-256: `{sha}`\n\n")
    if matrix_required and matrix:
        summary.write(f"Message-journey fixture Runtime SHA-256: `{matrix['identity']['installed_runtime_sha256']}`. Its compiled meeting point uses disposable test pins.\n\n")
    summary.write("| Journey | Result |\n| --- | --- |\n")
    for name, result in results.items():
        summary.write(f"| {name} | {result} |\n")
    if not journeys_started:
        reason = "Installed journeys did not run: setup failed before they started. See the earlier setup error."
        summary.write(f"\n{reason}\n")
        raise SystemExit(reason)
    summary.write("\nEach run uses fresh Home state and a new engine process on the same host. OS file cache can warm between runs.\n")
    if carrier:
        summary.write("\nThe reply package lives only in a separate holder Home's Kubo. The consumer Home knows that holder as one Carrier peer and holds no package, so Get reads every piece over Carrier.\n")
    if finite:
        summary.write("\nThe 1 GiB Home admits the signed model, then refuses Assistant Send before engine spawn. The 4 GiB Home proves Busy, Stop, idle closure and engine crash recovery. Runtime and its native children share each finite unit; the browser, holder and observer run outside it. Both units require an unchanged kernel limit without swap, zero OOM events, Home's own memory within the budget at every look and confirmed whole-process cleanup.\n")
    if repair:
        summary.write("\nA separate production Home proves Stop closes the engine, Get selects a different model and Assistant replies, then interrupted Get survives Home restart. Retry preserves the verified prefix and reads the remaining model bytes over Carrier.\n")
    if core:
        summary.write("\nThe reply fixture uses the verified source engine prerequisite. Signed-release engine acquisition has separate acceptance evidence. A separate fresh signed-fixture Home proves Get, controlled Use refusal, Retry and Home usability with the optional engine absent.\n")
    else:
        summary.write("\nThis row ran only the two-Home journey; its core journeys run and are required in the core shard.\n")
    summary.write(f"\nTiming receipts: {spread['status']} ({spread['recorded_runs']}/{expected_runs} runs).\n")
    if spread["status"] == "complete":
        summary.write("\nEngine readiness starts at endpoint entry; other times start at worker entry. Generation excludes delta Applied waits and includes HTTP/stream handling. Applied waits include coordinator queue, reconciliation and durable storage.\n")
        summary.write("\n| Duration (ms) | Each run | Min | Max | Spread |\n| --- | --- | --- | --- | --- |\n")
        for name, item in spread["durations_ms"].items():
            summary.write(f"| {name} | {', '.join(map(str, item['values']))} | {item['min']} | {item['max']} | {item['spread']} |\n")
        summary.write("\n| Run | Delta Applied count | Longest delta wait (ms) | Terminal Applied count |\n| --- | --- | --- | --- |\n")
        for index, row in enumerate(records, 1):
            item = row["model_timing"]["durations"]
            summary.write(f"| {index} | {item['delta_acknowledgement_count']} | {item['delta_acknowledgement_max_ms']} | {item['terminal_acknowledgement_count']} |\n")
    summary.write(f"\nRecorded journey execution time: {elapsed} seconds. Package identity and screenshots are in the journey artifact.\n")
if spread["status"] == "incomplete" or any(result != "passed" for result in results.values()):
    raise SystemExit("installed journey acceptance is incomplete")
PY
        ;;
    *) echo "Usage: $0 prepare|home|home-repeat|engine-box|documents|app-worker|model-repair|two-home-messages|summary" >&2; exit 2 ;;
esac
