#!/usr/bin/env bash
set -euo pipefail
# The Runtime's media-provider validators require every data-root directory
# to be owner-only; the default umask (022) stages this smoke's ephemeral
# tree world-readable and setup fails with "Runtime data root must be
# owner-only".
umask 077
# This fixture proves the default unconfigured installation independently of operator inputs.
unset ELASTOS_WALLETCONNECT_PROJECT_FILE ELASTOS_WALLETCONNECT_PROJECT_ID


REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ELASTOS_ROOT="${REPO_ROOT}/elastos"
if [[ -n "${CARGO_TARGET_DIR:-}" && "$CARGO_TARGET_DIR" != /* ]]; then
    export CARGO_TARGET_DIR="${REPO_ROOT}/${CARGO_TARGET_DIR}"
fi
cargo_release_binary() {
    local workspace="$1" name="$2"
    printf '%s/release/%s\n' "${CARGO_TARGET_DIR:-${REPO_ROOT}/${workspace}/target}" "$name"
}

ELASTOS_BIN="$(cargo_release_binary elastos elastos)"

if [[ "$(uname -s)" != "Linux" ]]; then
    echo "local-carrier-setup-smoke currently supports Linux only." >&2
    exit 1
fi

case "$(uname -m)" in
    x86_64) SETUP_PLATFORM="linux-amd64" ;;
    aarch64|arm64) SETUP_PLATFORM="linux-arm64" ;;
    *)
        echo "Unsupported machine architecture: $(uname -m)" >&2
        exit 1
        ;;
esac

if [[ "${SETUP_PLATFORM}" == linux-arm64 || "${SETUP_PLATFORM}" == linux-amd64 ]]; then
    if [[ "${SETUP_PLATFORM}" == linux-arm64 ]]; then
        ENGINE_BUNDLE="${ELASTOS_LLAMA_ARM64_BUNDLE:-}"
    else
        ENGINE_BUNDLE="${ELASTOS_LLAMA_AMD64_BUNDLE:-}"
    fi
    [[ -n "$ENGINE_BUNDLE" ]] || {
        echo "A reviewed ${SETUP_PLATFORM} engine bundle is required for the Carrier smoke." >&2
        exit 1
    }
    python3 - "${REPO_ROOT}/scripts/release-upstream-recipes.json" "$ENGINE_BUNDLE" "$SETUP_PLATFORM" <<'PY'
import hashlib, json, pathlib, sys
info = next(recipe['source'] for recipe in json.loads(pathlib.Path(sys.argv[1]).read_text())['recipes']
            if recipe['component'] == 'llama-server' and recipe['platform'] == sys.argv[3])
source = pathlib.Path(sys.argv[2])
if not source.is_file() or source.is_symlink() or not 0 < source.stat().st_size <= info["max_bytes"]:
    raise SystemExit("Carrier smoke engine archive is missing or exceeds its recipe bound")
if "sha256:" + hashlib.sha256(source.read_bytes()).hexdigest() != info["checksum"]:
    raise SystemExit("Carrier smoke engine archive checksum differs from its build recipe")
PY
    python3 "$REPO_ROOT/scripts/verify-linux-engine.py" --platform "$SETUP_PLATFORM" \
        --archive "$ENGINE_BUNDLE"
fi

SMOKE_TEMP_BASE="${RUNNER_TEMP:-${CARGO_TARGET_DIR:-${REPO_ROOT}/target-build}}"
mkdir -p "$SMOKE_TEMP_BASE"
TEST_ROOT="${ELASTOS_LOCAL_TEST_ROOT:-$(mktemp -d "${SMOKE_TEMP_BASE}/elastos-local-carrier-setup.XXXXXX")}"
XDG_DATA_HOME="${TEST_ROOT}/xdg-data"
DATA_DIR="${XDG_DATA_HOME}/elastos"
PUBLISHER_ROOT="${DATA_DIR}/ElastOS/SystemServices/Publisher"
ARTIFACTS_DIR="${PUBLISHER_ROOT}/artifacts"
LOG_PATH="${TEST_ROOT}/serve.log"
API_PORT="$(python3 "${REPO_ROOT}/scripts/fixture_port.py")"

stop_source_runtime() {
    if [[ -z "${SERVE_PID:-}" ]]; then
        rm -f "${RUNTIME_COORDS:-}"
        return 0
    fi

    if ! kill -0 "${SERVE_PID}" 2>/dev/null; then
        wait "${SERVE_PID}" 2>/dev/null || true
        rm -f "${RUNTIME_COORDS:-}"
        unset SERVE_PID
        return 0
    fi

    kill -- "-${SERVE_PID}" 2>/dev/null || kill "${SERVE_PID}" 2>/dev/null || true
    for _ in $(seq 1 20); do
        if ! kill -0 "${SERVE_PID}" 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if kill -0 "${SERVE_PID}" 2>/dev/null; then
        kill -KILL -- "-${SERVE_PID}" 2>/dev/null || kill -KILL "${SERVE_PID}" 2>/dev/null || true
    fi
    rm -f "${RUNTIME_COORDS:-}"
    unset SERVE_PID
}

kill_temp_processes() {
    local root="$1"
    local skip_pid="${2:-}"
    mapfile -t pids < <(pgrep -f "$root" || true)
    for pid in "${pids[@]}"; do
        [[ "$pid" == "$$" ]] && continue
        [[ -n "${skip_pid}" && "$pid" == "${skip_pid}" ]] && continue
        kill "$pid" 2>/dev/null || true
    done
    sleep 0.2
    for pid in "${pids[@]}"; do
        [[ "$pid" == "$$" ]] && continue
        [[ -n "${skip_pid}" && "$pid" == "${skip_pid}" ]] && continue
        if kill -0 "$pid" 2>/dev/null; then
            kill -9 "$pid" 2>/dev/null || true
        fi
    done
    return 0
}

cleanup() {
    stop_source_runtime
    kill_temp_processes "${TEST_ROOT}"
    return 0
}
trap cleanup EXIT

echo "[local-carrier-setup] test root: ${TEST_ROOT}"
echo "[local-carrier-setup] building current binary and first-party Home core assets"

(cd "${ELASTOS_ROOT}" && cargo build --locked --release -p elastos-server)
(cd "${REPO_ROOT}/elastos" && cargo build --locked --release -p elastos-component-worker -p elastos-home-icon)
export COMPONENT_WORKER_BIN="$(cargo_release_binary elastos elastos-component-worker)"
export HOME_ICON_BIN="$(cargo_release_binary elastos elastos-home-icon)"
(cd "${REPO_ROOT}/elastos/capsules/localhost-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/did-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/chain-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/net-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/exit-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/ipfs-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/media-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/model-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/protected-content-protect-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/protected-content-decrypt-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/browser-engine-adapter" && cargo build --release)
(cd "${REPO_ROOT}/elastos/tools/browser-local-exit" && cargo build --release)
(cd "${REPO_ROOT}/capsules/webspace-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/wallet-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/object-provider" && cargo build --release)
(cd "${REPO_ROOT}/capsules/content-block-graph-provider" && cargo build --release)
HOME_CLI_RENDERER=$(cargo build --locked --manifest-path "${REPO_ROOT}/capsules/home-cli/Cargo.toml" --release --bin home-cli --message-format=json | python3 -c '
import json, sys
artifacts = [json.loads(line) for line in sys.stdin]
paths = [item["executable"] for item in artifacts if item.get("reason") == "compiler-artifact"
         and item.get("target", {}).get("name") == "home-cli" and item.get("executable")]
if len(paths) != 1:
    raise SystemExit("expected one built Home CLI renderer")
print(paths[0])')
export HOME_CLI_RENDERER
MEDIA_TOOLS_ARCHIVE=$(
    cd "${REPO_ROOT}"
    source scripts/publish-release.sh
    TMPDIR="${TEST_ROOT}/media-package"
    mkdir -p "$TMPDIR"
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${TEST_ROOT}/media-target}" \
        build_packaged_media_tools_archive "${SETUP_PLATFORM}"
)
export MEDIA_TOOLS_ARCHIVE
rustup target add wasm32-unknown-unknown
for sealed in documents helper _next/people archive-manager media-viewer gba-emulator home-cli home-desk agent-host system chat-room/app inbox/sealed library/sealed marketplace/sealed assistant/sealed browser/sealed _next/wallet wallet-walletconnect/sealed; do
    "${REPO_ROOT}/scripts/build-component-capsule.sh" "${REPO_ROOT}/capsules/${sealed}"
    test ! -e "${REPO_ROOT}/capsules/${sealed}/browser"
done

for capsule in \
    home \
    creator \
    custody \
    elacity-player \
    elacity-reader \
    file-viewer
do
    test -f "${REPO_ROOT}/capsules/${capsule}/browser/index.html"
done

mkdir -p "${ARTIFACTS_DIR}"
mkdir -p "${DATA_DIR}/bin"

# The publisher owns this build-only Kubo prerequisite. The separate consumer
# starts without Kubo and receives the licensed release capsule through Carrier.
"${REPO_ROOT}/scripts/seed-kubo-cache.sh" \
    "${KUBO_CACHE_DIR:-${TEST_ROOT}/kubo-cache}" "${DATA_DIR}" "${SETUP_PLATFORM}"

# `elastos serve` now fails closed unless localhost-provider is already
# installed. Seed the one required host provider before starting the local
# source runtime; the rest of the setup still proves Carrier-backed install.
install -m 755 \
    "$(cargo_release_binary elastos localhost-provider)" \
    "${DATA_DIR}/bin/localhost-provider"

COMPONENTS_SRC="${REPO_ROOT}/components.json" \
COMPONENTS_DEST="${DATA_DIR}/components.json" \
DATA_DIR="${DATA_DIR}" \
PUBLISHER_ROOT="${PUBLISHER_ROOT}" \
SETUP_PLATFORM="${SETUP_PLATFORM}" \
LOCALHOST_PROVIDER_BIN="$(cargo_release_binary elastos localhost-provider)" \
DID_PROVIDER_BIN="$(cargo_release_binary capsules/did-provider did-provider)" \
CHAIN_PROVIDER_BIN="$(cargo_release_binary capsules/chain-provider chain-provider)" \
NET_PROVIDER_BIN="$(cargo_release_binary capsules/net-provider net-provider)" \
EXIT_PROVIDER_BIN="$(cargo_release_binary capsules/exit-provider exit-provider)" \
IPFS_PROVIDER_BIN="$(cargo_release_binary capsules/ipfs-provider ipfs-provider)" \
MEDIA_PROVIDER_BIN="$(cargo_release_binary capsules/media-provider media-provider)" \
MODEL_PROVIDER_BIN="$(cargo_release_binary capsules/model-provider model-provider)" \
PROTECTED_CONTENT_PROTECT_PROVIDER_BIN="$(cargo_release_binary capsules/protected-content-protect-provider protected-content-protect-provider)" \
PROTECTED_CONTENT_DECRYPT_PROVIDER_BIN="$(cargo_release_binary capsules/protected-content-decrypt-provider protected-content-decrypt-provider)" \
BROWSER_ENGINE_ADAPTER_BIN="$(cargo_release_binary capsules/browser-engine-adapter browser-engine-adapter)" \
BROWSER_LOCAL_EXIT_BIN="$(cargo_release_binary elastos/tools/browser-local-exit browser-local-exit)" \
WEBSPACE_PROVIDER_BIN="$(cargo_release_binary capsules/webspace-provider webspace-provider)" \
WALLET_PROVIDER_BIN="$(cargo_release_binary capsules/wallet-provider wallet-provider)" \
OBJECT_PROVIDER_BIN="$(cargo_release_binary capsules/object-provider object-provider)" \
CONTENT_BLOCK_GRAPH_PROVIDER_BIN="$(cargo_release_binary capsules/content-block-graph-provider content-block-graph-provider)" \
HOME_CLI_DIR="${REPO_ROOT}/capsules/home-cli" \
HOME_CAPSULE_DIR="${REPO_ROOT}/capsules/home" \
SYSTEM_CAPSULE_DIR="${REPO_ROOT}/capsules/system" \
PEOPLE_CAPSULE_DIR="${REPO_ROOT}/capsules/_next/people" \
BROWSER_CAPSULE_DIR="${REPO_ROOT}/capsules/browser/sealed" \
DOCUMENTS_CAPSULE_DIR="${REPO_ROOT}/capsules/documents" \
LIBRARY_CAPSULE_DIR="${REPO_ROOT}/capsules/library/sealed" \
CREATOR_CAPSULE_DIR="${REPO_ROOT}/capsules/creator" \
CUSTODY_CAPSULE_DIR="${REPO_ROOT}/capsules/custody" \
MARKETPLACE_CAPSULE_DIR="${REPO_ROOT}/capsules/marketplace/sealed" \
ARCHIVE_MANAGER_CAPSULE_DIR="${REPO_ROOT}/capsules/archive-manager" \
ASSISTANT_CAPSULE_DIR="${REPO_ROOT}/capsules/assistant/sealed" \
ELACITY_PLAYER_CAPSULE_DIR="${REPO_ROOT}/capsules/elacity-player" \
ELACITY_READER_CAPSULE_DIR="${REPO_ROOT}/capsules/elacity-reader" \
FILE_VIEWER_CAPSULE_DIR="${REPO_ROOT}/capsules/file-viewer" \
CHAT_ROOM_CAPSULE_DIR="${REPO_ROOT}/capsules/chat-room/app" \
INBOX_CAPSULE_DIR="${REPO_ROOT}/capsules/inbox/sealed" \
WALLET_CAPSULE_DIR="${REPO_ROOT}/capsules/_next/wallet" \
WALLET_WALLETCONNECT_CAPSULE_DIR="${REPO_ROOT}/capsules/wallet-walletconnect/sealed" \
python3 - <<'PY'
import hashlib
import importlib.util
import json
import os
import pathlib
import shutil
import tarfile
import subprocess
import tempfile

components_src = pathlib.Path(os.environ["COMPONENTS_SRC"])
components_dest = pathlib.Path(os.environ["COMPONENTS_DEST"])
data_dir = pathlib.Path(os.environ["DATA_DIR"])
publisher_root = pathlib.Path(os.environ["PUBLISHER_ROOT"])
artifacts_dir = publisher_root / "artifacts"
artifacts_dir.mkdir(parents=True, exist_ok=True)
platform = os.environ["SETUP_PLATFORM"]
root = components_src.parent
spec = importlib.util.spec_from_file_location('release_upstream', root / 'scripts/release-upstream-input.py')
upstream = importlib.util.module_from_spec(spec)
spec.loader.exec_module(upstream)

manifest = json.loads(components_src.read_text())

def platform_info(name):
    platforms = manifest["external"][name].get("platforms") or {}
    info = platforms.get(platform) or platforms.get("*")
    if not info:
        raise SystemExit(f"{name} missing release metadata for {platform}")
    return info

mapping = {
    "elastos-component-worker": pathlib.Path(os.environ["COMPONENT_WORKER_BIN"]),
    "elastos-home-icon": pathlib.Path(os.environ["HOME_ICON_BIN"]),
    "localhost-provider": pathlib.Path(os.environ["LOCALHOST_PROVIDER_BIN"]),
    "did-provider": pathlib.Path(os.environ["DID_PROVIDER_BIN"]),
    "chain-provider": pathlib.Path(os.environ["CHAIN_PROVIDER_BIN"]),
    "net-provider": pathlib.Path(os.environ["NET_PROVIDER_BIN"]),
    "exit-provider": pathlib.Path(os.environ["EXIT_PROVIDER_BIN"]),
    "ipfs-provider": pathlib.Path(os.environ["IPFS_PROVIDER_BIN"]),
    "media-provider": pathlib.Path(os.environ["MEDIA_PROVIDER_BIN"]),
    "model-provider": pathlib.Path(os.environ["MODEL_PROVIDER_BIN"]),
    "protected-content-protect-provider": pathlib.Path(
        os.environ["PROTECTED_CONTENT_PROTECT_PROVIDER_BIN"]
    ),
    "protected-content-decrypt-provider": pathlib.Path(
        os.environ["PROTECTED_CONTENT_DECRYPT_PROVIDER_BIN"]
    ),
    "browser-engine-adapter": pathlib.Path(os.environ["BROWSER_ENGINE_ADAPTER_BIN"]),
    "browser-local-exit": pathlib.Path(os.environ["BROWSER_LOCAL_EXIT_BIN"]),
    "webspace-provider": pathlib.Path(os.environ["WEBSPACE_PROVIDER_BIN"]),
    "wallet-provider": pathlib.Path(os.environ["WALLET_PROVIDER_BIN"]),
    "object-provider": pathlib.Path(os.environ["OBJECT_PROVIDER_BIN"]),
    "content-block-graph-provider": pathlib.Path(os.environ["CONTENT_BLOCK_GRAPH_PROVIDER_BIN"]),
}

for name, src in mapping.items():
    if not src.is_file():
        raise SystemExit(f"missing built artifact for {name}: {src}")
    info = platform_info(name)
    release_path = info.get("release_path")
    if not release_path:
        raise SystemExit(f"{name} missing release_path for {platform}")
    dest = artifacts_dir / release_path
    shutil.copy2(src, dest)
    data = dest.read_bytes()
    info["checksum"] = "sha256:" + hashlib.sha256(data).hexdigest()
    info["size"] = len(data)

media_info = platform_info("media-tools")
media_archive = artifacts_dir / media_info["release_path"]
shutil.copyfile(os.environ["MEDIA_TOOLS_ARCHIVE"], media_archive)
media_info["checksum"] = "sha256:" + hashlib.sha256(media_archive.read_bytes()).hexdigest()
media_info["size"] = media_archive.stat().st_size

cache = pathlib.Path(os.environ.get('KUBO_CACHE_DIR', str(data_dir.parent.parent / 'kubo-cache')))
receipt = json.loads((data_dir / 'receipts/kubo-build.json').read_bytes())
kubo_archive = artifacts_dir / receipt['release_path']
shutil.copyfile(cache / 'capsules' / receipt['release_path'], kubo_archive)
if upstream.digest(kubo_archive) != receipt['checksum'][7:]:
    raise SystemExit('Kubo capsule differs from its build receipt')
kubo_info = platform_info('kubo')
kubo_info.update({key: receipt[key] for key in ('checksum', 'size', 'release_path', 'extract_path', 'install_path')})
kubo_info.pop('strategy', None)
manifest['external']['kubo']['capsule_metadata'] = {
    'role': 'content', 'type': 'data', 'install_path': 'capsules/kubo',
    'platforms': {platform: receipt['capsule_metadata']}}
# This local source runs no ipfs-provider, so it serves by name only and its
# descriptors carry no CID (signed releases fetch by CID; #287).

if platform in ("linux-arm64", "linux-amd64"):
    recipe = next(recipe for recipe in json.loads((root / 'scripts/release-upstream-recipes.json').read_bytes())['recipes']
                  if recipe['component'] == 'llama-server' and recipe['platform'] == platform)
    key = 'ELASTOS_LLAMA_ARM64_BUNDLE' if platform == 'linux-arm64' else 'ELASTOS_LLAMA_AMD64_BUNDLE'
    recipe['source']['path'] = str(pathlib.Path(os.environ[key]).absolute())
    with tempfile.TemporaryDirectory(prefix='.llama-package-', dir=upstream.directory(cache)) as temporary:
        engine = upstream.package(recipe, cache, pathlib.Path(temporary))
        shutil.copyfile(pathlib.Path(temporary) / engine['release_path'], artifacts_dir / engine['release_path'])
    platform_info('llama-server').update({key: engine[key] for key in
                                         ('checksum', 'size', 'release_path', 'extract_path', 'install_path', 'binary_path')})
    platform_info('llama-server').pop('strategy', None)
    manifest['external']['llama-server']['capsule_metadata'] = {
        'role': 'content', 'type': 'data', 'install_path': 'capsules/llama-server',
        'platforms': {platform: engine['capsule_metadata']}}

def write_capsule_archive(name, capsule_dir):
    capsule_manifest = json.loads((capsule_dir / "capsule.json").read_text())
    entrypoint = capsule_manifest.get("entrypoint")
    if not entrypoint:
        raise SystemExit(f"{name} manifest missing entrypoint")
    entrypoint_path = capsule_dir / entrypoint
    if not entrypoint_path.is_file():
        raise SystemExit(f"{name} entrypoint missing: {entrypoint_path}")
    info = platform_info(name)
    release_path = info.get("release_path")
    if not release_path:
        raise SystemExit(f"{name} missing release_path for {platform}")
    archive = artifacts_dir / release_path
    with tarfile.open(archive, "w:gz") as tar:
        tar.add(capsule_dir / "capsule.json", arcname=f"{name}/capsule.json")
        tar.add(entrypoint_path, arcname=f"{name}/{entrypoint}")
        if capsule_manifest.get("icon") == "icons":
            tar.add(capsule_dir / "icons", arcname=f"{name}/icons")
        if name == "gba-nonogram":
            for notice in ("LICENSE", "ATTRIBUTION.md"):
                tar.add(capsule_dir / notice, arcname=f"{name}/{notice}")
        if name == "gba-emulator":
            for notice in ("UPSTREAM.md", "MPL-2.0.txt"):
                tar.add(capsule_dir / "engine" / notice, arcname=f"{name}/{notice}")
        if name == "chat-room":
            tar.add(capsule_dir / "guest", arcname=f"{name}/guest")
        browser_dir = capsule_dir / "browser"
        if browser_dir.is_dir():
            tar.add(browser_dir, arcname=f"{name}/browser")
        if name == "home-cli":
            renderer = pathlib.Path(os.environ["HOME_CLI_RENDERER"])
            if not renderer.is_file() or renderer.is_symlink() or not os.access(renderer, os.X_OK):
                raise SystemExit(f"missing built Home CLI renderer: {renderer}")
            tar.add(renderer, arcname="home-cli/bin/home-cli")
    data = archive.read_bytes()
    info["checksum"] = "sha256:" + hashlib.sha256(data).hexdigest()
    info["size"] = len(data)

write_capsule_archive("home-cli", pathlib.Path(os.environ["HOME_CLI_DIR"]))

browser_capsules = {
    "home": pathlib.Path(os.environ["HOME_CAPSULE_DIR"]),
    "system": pathlib.Path(os.environ["SYSTEM_CAPSULE_DIR"]),
    "people": pathlib.Path(os.environ["PEOPLE_CAPSULE_DIR"]),
    "browser": pathlib.Path(os.environ["BROWSER_CAPSULE_DIR"]),
    "documents": pathlib.Path(os.environ["DOCUMENTS_CAPSULE_DIR"]),
    "inbox": pathlib.Path(os.environ["INBOX_CAPSULE_DIR"]),
    "library": pathlib.Path(os.environ["LIBRARY_CAPSULE_DIR"]),
    "creator": pathlib.Path(os.environ["CREATOR_CAPSULE_DIR"]),
    "custody": pathlib.Path(os.environ["CUSTODY_CAPSULE_DIR"]),
    "marketplace": pathlib.Path(os.environ["MARKETPLACE_CAPSULE_DIR"]),
    "archive-manager": pathlib.Path(os.environ["ARCHIVE_MANAGER_CAPSULE_DIR"]),
    "assistant": pathlib.Path(os.environ["ASSISTANT_CAPSULE_DIR"]),
    "helper": components_src.parent / "capsules/helper",
    "media-viewer": components_src.parent / "capsules/media-viewer",
    "gba-emulator": components_src.parent / "capsules/gba-emulator",
    "gba-nonogram": components_src.parent / "capsules/gba-nonogram",
    "home-desk": components_src.parent / "capsules/home-desk",
    "agent-host": components_src.parent / "capsules/agent-host",
    "elacity-player": pathlib.Path(os.environ["ELACITY_PLAYER_CAPSULE_DIR"]),
    "elacity-reader": pathlib.Path(os.environ["ELACITY_READER_CAPSULE_DIR"]),
    "file-viewer": pathlib.Path(os.environ["FILE_VIEWER_CAPSULE_DIR"]),
    "chat-room": pathlib.Path(os.environ["CHAT_ROOM_CAPSULE_DIR"]),
    "wallet": pathlib.Path(os.environ["WALLET_CAPSULE_DIR"]),
    "wallet-walletconnect": pathlib.Path(os.environ["WALLET_WALLETCONNECT_CAPSULE_DIR"]),
}
for name, capsule_dir in browser_capsules.items():
    write_capsule_archive(name, capsule_dir)

# Keep this fixture aligned with the actual default profile, without a second list.
for name in manifest["profiles"]["home"]["components"]:
    info = platform_info(name)
    archive = artifacts_dir / info["release_path"]
    if not archive.is_file() or info.get("size", 0) != archive.stat().st_size:
        raise SystemExit(f"default Home fixture artifact missing or stale: {name}")
    if info.get("checksum") != "sha256:" + hashlib.sha256(archive.read_bytes()).hexdigest():
        raise SystemExit(f"default Home fixture checksum differs: {name}")

components_dest.parent.mkdir(parents=True, exist_ok=True)
components_dest.write_text(json.dumps(manifest, indent=2) + "\n")
PY

echo "[local-carrier-setup] staged local artifacts into ${ARTIFACTS_DIR}"

PUBLISHED_COMPONENTS="${TEST_ROOT}/published-components.json"
cp "${DATA_DIR}/components.json" "${PUBLISHED_COMPONENTS}"
# This publisher starts with only its localhost provider. Keep the complete
# catalogue for the consumer's Carrier setup, and sign the installed launch set.
python3 "${REPO_ROOT}/scripts/holder-canary-fixture.py" restrict-components \
    "${DATA_DIR}" "${PUBLISHED_COMPONENTS}" localhost-provider
install -m 700 "${ELASTOS_BIN}" "${DATA_DIR}/bin/elastos"
python3 "${REPO_ROOT}/scripts/holder-canary-fixture.py" sign-install \
    "${TEST_ROOT}" "${DATA_DIR}" "${DATA_DIR}/bin/elastos"
ELASTOS_BIN="${DATA_DIR}/bin/elastos"

SERVE_PID="$(
    ELASTOS_ROOT="${ELASTOS_ROOT}" \
    ELASTOS_BIN="${ELASTOS_BIN}" \
    XDG_DATA_HOME="${XDG_DATA_HOME}" \
    API_PORT="${API_PORT}" \
    LOG_PATH="${LOG_PATH}" \
    python3 - <<'PY'
import os
import subprocess

env = os.environ.copy()
with open(os.environ["LOG_PATH"], "ab") as log:
    proc = subprocess.Popen(
        [
            os.environ["ELASTOS_BIN"],
            "serve",
            "--addr",
            f'127.0.0.1:{os.environ["API_PORT"]}',
        ],
        cwd=os.environ["ELASTOS_ROOT"],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=log,
        stderr=log,
        start_new_session=True,
        close_fds=True,
    )
print(proc.pid)
PY
)"

RUNTIME_COORDS="${DATA_DIR}/runtime-coords.json"
for _ in $(seq 1 60); do
    if [[ -f "${RUNTIME_COORDS}" ]]; then
        break
    fi
    sleep 0.5
done

if [[ ! -f "${RUNTIME_COORDS}" ]]; then
    echo "runtime-coords.json was not created. Last 80 lines of ${LOG_PATH}:" >&2
    if [[ -f "${LOG_PATH}" ]]; then
        # redact-tail-start
        tail -n 80 "${LOG_PATH}" | python3 -c '
import sys
text = sys.stdin.read()
marks = ("BEGIN PRIVATE KEY", "BEGIN OPENSSH PRIVATE KEY", "BEGIN RSA PRIVATE KEY", "END PRIVATE KEY", "END OPENSSH PRIVATE KEY", "END RSA PRIVATE KEY", "attach_secret")
if any(mark in text for mark in marks):
    sys.stderr.write("[redacted]\n")
else:
    sys.stderr.write(text)
'
        # redact-tail-end
    fi
    exit 1
fi

SOURCE_BOOTSTRAP_FILE="${TEST_ROOT}/source-bootstrap.txt"
for _ in $(seq 1 60); do
    if RUNTIME_COORDS="${RUNTIME_COORDS}" SOURCE_BOOTSTRAP_FILE="${SOURCE_BOOTSTRAP_FILE}" python3 - <<'PY'
import json
import os
import urllib.request
import urllib.error

coords = json.loads(open(os.environ["RUNTIME_COORDS"]).read())
api_url = coords["api_url"]
secret = coords["attach_secret"]

try:
    with urllib.request.urlopen(api_url + "/api/health", timeout=2) as resp:
        if resp.status != 200:
            raise RuntimeError("runtime not healthy yet")

    attach_req = urllib.request.Request(
        api_url + "/api/auth/attach",
        data=json.dumps({"secret": secret, "scope": "shell"}).encode("utf-8"),
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(attach_req, timeout=5) as resp:
        token = json.loads(resp.read().decode("utf-8"))["token"]

    ticket_req = urllib.request.Request(
        api_url + "/api/provider/peer/get_ticket",
        data=b"{}",
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {token}",
        },
    )
    with urllib.request.urlopen(ticket_req, timeout=5) as resp:
        body = json.loads(resp.read().decode("utf-8"))

    with open(os.environ["SOURCE_BOOTSTRAP_FILE"], "w", encoding="utf-8") as f:
        f.write(body["data"]["ticket"] + "\n")
        f.write(body["data"]["node_id"] + "\n")
except Exception:
    raise SystemExit(1)
PY
    then
        break
    fi
    sleep 0.5
done

if [[ ! -f "${SOURCE_BOOTSTRAP_FILE}" ]]; then
    echo "failed to obtain local Carrier bootstrap details. See ${LOG_PATH}" >&2
    exit 1
fi

readarray -t SOURCE_BOOTSTRAP < "${SOURCE_BOOTSTRAP_FILE}"
CONNECT_TICKET="${SOURCE_BOOTSTRAP[0]:-}"
NODE_ID="${SOURCE_BOOTSTRAP[1]:-}"

if [[ -z "${CONNECT_TICKET}" || -z "${NODE_ID}" ]]; then
    echo "failed to obtain local Carrier bootstrap details. See ${LOG_PATH}" >&2
    exit 1
fi

# The holder keeps its own data and build prerequisite. Only localhost-provider
# is a fixture startup prerequisite in the consumer; Kubo starts absent.
PUBLISHER_DATA_DIR="${DATA_DIR}"
XDG_DATA_HOME="${TEST_ROOT}/consumer-data"
DATA_DIR="${XDG_DATA_HOME}/elastos"
[[ ! -e "$DATA_DIR" && ! -L "$DATA_DIR" ]]
mkdir -p "${DATA_DIR}/bin"
# A source Home has no signed release, so it starts installed components (the
# Home CLI renderer below) only with its owner's explicit dev_mode opt-in, as
# setup-source-home.sh sets it.
printf 'dev_mode = true\n' > "${DATA_DIR}/config.toml"
cp "${PUBLISHED_COMPONENTS:-${PUBLISHER_DATA_DIR}/components.json}" "${DATA_DIR}/components.json"
# A source setup reads the pinned signed model catalogue beside its manifest.
if [[ -f "${REPO_ROOT}/model-catalog.json" ]]; then
    install -m 600 "${REPO_ROOT}/model-catalog.json" "${DATA_DIR}/model-catalog.json"
fi
install -m 700 "$(cargo_release_binary elastos localhost-provider)" \
    "${DATA_DIR}/bin/localhost-provider"
[[ ! -e "${DATA_DIR}/bin/kubo" && ! -e "${DATA_DIR}/capsules/kubo" ]]

# This fixture has an unsigned local publisher, so it is a source-checkout
# setup, not an installed signed release: it sets no install_path. Setup then
# reads ELASTOS_COMPONENTS_MANIFEST and still fetches every part over Carrier.
# Installed releases admit their private signed pair first (setup.rs tests).
SOURCES_PATH="${DATA_DIR}/sources.json"
CONNECT_TICKET="${CONNECT_TICKET}" \
NODE_ID="${NODE_ID}" \
SOURCES_PATH="${SOURCES_PATH}" \
python3 - <<'PY'
import json
import os

sources = {
    "schema": "elastos.trusted-sources/v1",
    "default_source": "default",
    "sources": [
        {
            "name": "default",
            "publisher_dids": ["did:key:local-carrier-test"],
            "channel": "stable",
            "discovery_uri": "elastos://source/stable/local-carrier-test",
            "connect_ticket": os.environ["CONNECT_TICKET"],
            "publisher_node_id": os.environ["NODE_ID"],
            "ipns_name": "",
            "gateways": [],
            "install_path": "",
            "installed_version": "",
            "head_cid": "",
        }
    ],
}

with open(os.environ["SOURCES_PATH"], "w", encoding="utf-8") as f:
    json.dump(sources, f, indent=2)
    f.write("\n")
PY

echo "[local-carrier-setup] running Carrier-only setup smoke"
(
    cd "${ELASTOS_ROOT}"
    XDG_DATA_HOME="${XDG_DATA_HOME}" \
    ELASTOS_COLLABORATION_STARTUP_MODE=isolated \
    ELASTOS_COMPONENTS_MANIFEST="${DATA_DIR}/components.json" \
    "${ELASTOS_BIN}" setup
)

stop_source_runtime

# Setup has installed the consumer's final catalogue and native providers.
# Keep its Carrier source while binding those bytes to a disposable release.
python3 "${REPO_ROOT}/scripts/holder-canary-fixture.py" sign-install \
    "${TEST_ROOT}" "${DATA_DIR}" "${ELASTOS_BIN}" --preserve-source

test ! -e "${DATA_DIR}/bin/shell"
test -x "${DATA_DIR}/bin/elastos-component-worker"
cmp "$COMPONENT_WORKER_BIN" "${DATA_DIR}/bin/elastos-component-worker"
test ! -e "${DATA_DIR}/capsules/services"
test ! -e "${DATA_DIR}/capsules/gba-ucity"
for app in library marketplace assistant browser wallet wallet-walletconnect; do
    installed="${DATA_DIR}/capsules/$app"
    sealed="$REPO_ROOT/capsules/$app/sealed"
    [[ "$app" != wallet ]] || sealed="$REPO_ROOT/capsules/_next/wallet"
    test ! -e "$installed/browser"
    cmp "$sealed/$app.component.wasm" "$installed/$app.component.wasm"
    cmp "$sealed/capsule.json" "$installed/capsule.json"
    for size in 32 64 128 256; do
        cmp "$sealed/icons/icon-$size.png" "$installed/icons/icon-$size.png"
    done
done
for installed in \
    "${DATA_DIR}/bin/kubo" \
    "${DATA_DIR}/capsules/kubo/capsule.json" \
    "${DATA_DIR}/capsules/kubo/LICENSE" \
    "${DATA_DIR}/bin/localhost-provider" \
    "${DATA_DIR}/bin/did-provider" \
    "${DATA_DIR}/bin/chain-provider" \
    "${DATA_DIR}/bin/net-provider" \
    "${DATA_DIR}/bin/exit-provider" \
    "${DATA_DIR}/bin/browser-engine-adapter" \
    "${DATA_DIR}/bin/browser-local-exit" \
    "${DATA_DIR}/bin/webspace-provider" \
    "${DATA_DIR}/bin/wallet-provider" \
    "${DATA_DIR}/bin/object-provider" \
    "${DATA_DIR}/bin/media-provider" \
    "${DATA_DIR}/bin/protected-content-protect-provider" \
    "${DATA_DIR}/bin/protected-content-decrypt-provider" \
    "${DATA_DIR}/tools/media-tools/bin/ffmpeg" \
    "${DATA_DIR}/tools/media-tools/bin/ffprobe" \
    "${DATA_DIR}/capsules/home-cli/capsule.json" \
    "${DATA_DIR}/capsules/home/browser/index.html" \
    "${DATA_DIR}/capsules/home-cli/home-cli.component.wasm" \
    "${DATA_DIR}/capsules/home/browser/gui/desk/here.js" \
    "${DATA_DIR}/capsules/home/browser/gui/desk/markup.js" \
    "${DATA_DIR}/capsules/home/browser/gui/style.css" \
    "${DATA_DIR}/capsules/home/browser/settings/index.html" \
    "${DATA_DIR}/capsules/people/people.component.wasm" \
    "${DATA_DIR}/capsules/documents/documents.component.wasm" \
    "${DATA_DIR}/capsules/helper/helper.component.wasm" \
    "${DATA_DIR}/capsules/agent-host/agent-host.component.wasm" \
    "${DATA_DIR}/capsules/system/system.component.wasm" \
    "${DATA_DIR}/capsules/inbox/inbox.component.wasm" \
    "${DATA_DIR}/capsules/chat-room/guest/index.html" \
    "${DATA_DIR}/capsules/chat-room/chat-room.component.wasm" \
    "${DATA_DIR}/capsules/elacity-player/browser/index.html" \
    "${DATA_DIR}/capsules/archive-manager/archive-manager.component.wasm" \
    "${DATA_DIR}/capsules/media-viewer/media-viewer.component.wasm" \
    "${DATA_DIR}/capsules/gba-emulator/gba-emulator.component.wasm" \
    "${DATA_DIR}/capsules/gba-emulator/MPL-2.0.txt" \
    "${DATA_DIR}/capsules/gba-nonogram/nonogram.gba" \
    "${DATA_DIR}/capsules/gba-nonogram/LICENSE"
do
    if [[ ! -f "${installed}" ]]; then
        echo "expected installed file missing: ${installed}" >&2
        exit 1
    fi
done
# Optional components are installed through `setup --with`.
for absent in \
    "${DATA_DIR}/capsules/gba-ucity" \
    "${DATA_DIR}/bin/content-block-graph-provider"
do
    if [[ -e "${absent}" ]]; then
        echo "hidden component installed by the Home profile: ${absent}" >&2
        exit 1
    fi
done

# Prove the web Home before the CLI starts its own managed Runtime.
node "${REPO_ROOT}/scripts/walletconnect-installed-policy-smoke.mjs" "${ELASTOS_BIN}" "${DATA_DIR}" "${TEST_ROOT}"

STATUS_OUT="${TEST_ROOT}/home-status.txt"
test -x "${DATA_DIR}/capsules/home-cli/bin/home-cli"
cmp "$HOME_CLI_RENDERER" "${DATA_DIR}/capsules/home-cli/bin/home-cli"
(
    cd "${ELASTOS_ROOT}"
    XDG_DATA_HOME="${XDG_DATA_HOME}" \
    "${ELASTOS_BIN}" home --status >"${STATUS_OUT}"
)
grep -q "ElastOS Home" "${STATUS_OUT}" || {
    echo "expected home status output missing from ${STATUS_OUT}" >&2
    exit 1
}

HOME_OUT="${TEST_ROOT}/home.txt"
(
    cd "${ELASTOS_ROOT}"
    printf 'q\n' | XDG_DATA_HOME="${XDG_DATA_HOME}" \
    "${ELASTOS_BIN}" >"${HOME_OUT}"
)
grep -q "Home CLI /" "${HOME_OUT}" || {
    echo "expected home output missing from ${HOME_OUT}" >&2
    exit 1
}

echo "[local-carrier-setup] OK"
echo "[local-carrier-setup] temp data dir: ${DATA_DIR}"
echo "[local-carrier-setup] runtime log:   ${LOG_PATH}"
echo "[local-carrier-setup] inspect with:"
echo "  XDG_DATA_HOME=\"${XDG_DATA_HOME}\" \"${ELASTOS_BIN}\""
