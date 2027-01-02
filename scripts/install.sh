#!/usr/bin/env bash
#
# ElastOS Installer — signed web bootstrap, then Carrier-backed updates/setup
#
# Usage:
#   curl -fsSL https://<publisher-origin>/install.sh | bash
#   ./scripts/install.sh --publisher-gateway https://<publisher-origin> --maintainer-did did:key:z6Mk...
#   ./scripts/install.sh --help
#
# Required (stamped into published installers):
#   ELASTOS_PUBLISHER_GATEWAY env var   or   --publisher-gateway <url>
#   ELASTOS_MAINTAINER_DID env var   or   --maintainer-did <did:key:...>
#
# Trust anchors can be provided via env vars or CLI flags. In the canonical
# bootstrap flow, they should already be stamped into install.sh.
#
# Downloads the signed release head, release envelope, and Runtime binary.
# Runtime setup fetches component metadata over Carrier.
#
# After bootstrap, setup installs the Home profile and opens browser Home.
# Use --install-only for automated provisioning.
#
# Trust model:
#   1. Bootstrap over the stamped publisher URL
#   2. Verify Ed25519 signature against pinned MAINTAINER_DID
#   3. Follow latest_release_cid to release.json
#   4. Verify release signature
#   5. Download the Runtime binary and verify SHA-256
#   6. Runtime's installation writer admits and installs the Runtime, the verified
#      envelopes and the stamped Carrier source in one journaled transaction
#   7. Runtime setup fetches signed metadata and installs Home over Carrier
#
# Fails closed if trust anchors or signature verification fail.
#
# Dependencies: curl, python3 (stdlib only), sha256sum|shasum
#

if [[ "${BASH_SOURCE[0]:-$0}" == "$0" ]]; then
set -euo pipefail

# ── Trust anchors (baked in by publish-release.sh) ────────────────────
# These placeholders are replaced with real values at publish time.
# Override via env vars or CLI flags if needed.

MAINTAINER_DID="${ELASTOS_MAINTAINER_DID:-__MAINTAINER_DID__}"
MAINTAINER_DID_PLACEHOLDER="__MAINTAINER""_DID__"
if [[ "$MAINTAINER_DID" == "$MAINTAINER_DID_PLACEHOLDER" ]]; then
    MAINTAINER_DID=""
fi
HEAD_CID="${ELASTOS_HEAD_CID:-__HEAD_CID__}"
HEAD_CID_PLACEHOLDER="__HEAD""_CID__"
if [[ "$HEAD_CID" == "$HEAD_CID_PLACEHOLDER" ]]; then
    HEAD_CID=""
fi
SOURCE_CONNECT_TICKET="${ELASTOS_SOURCE_CONNECT_TICKET:-__SOURCE_CONNECT_TICKET__}"
SOURCE_CONNECT_TICKET_PLACEHOLDER="__SOURCE""_CONNECT_TICKET__"
if [[ "$SOURCE_CONNECT_TICKET" == "$SOURCE_CONNECT_TICKET_PLACEHOLDER" ]]; then
    SOURCE_CONNECT_TICKET=""
fi
SOURCE_CONNECT_TICKET_EXPLICIT=false
if [[ -n "${ELASTOS_SOURCE_CONNECT_TICKET:-}" && -n "$SOURCE_CONNECT_TICKET" ]]; then
    SOURCE_CONNECT_TICKET_EXPLICIT=true
fi
PUBLISHER_GATEWAY="${ELASTOS_PUBLISHER_GATEWAY:-__PUBLISHER_GATEWAY__}"
PUBLISHER_GATEWAY_PLACEHOLDER="__PUBLISHER""_GATEWAY__"
if [[ "$PUBLISHER_GATEWAY" == "$PUBLISHER_GATEWAY_PLACEHOLDER" ]]; then
    PUBLISHER_GATEWAY=""
fi
PUBLISHER_NODE_ID="${ELASTOS_PUBLISHER_NODE_ID:-__PUBLISHER_NODE_ID__}"
PUBLISHER_NODE_ID_PLACEHOLDER="__PUBLISHER""_NODE_ID__"
if [[ "$PUBLISHER_NODE_ID" == "$PUBLISHER_NODE_ID_PLACEHOLDER" ]]; then
    PUBLISHER_NODE_ID=""
fi
PUBLISHER_NODE_ID_EXPLICIT=false
if [[ -n "${ELASTOS_PUBLISHER_NODE_ID:-}" && -n "$PUBLISHER_NODE_ID" ]]; then
    PUBLISHER_NODE_ID_EXPLICIT=true
fi
IPNS_NAME="${ELASTOS_IPNS_NAME:-__IPNS_NAME__}"
IPNS_NAME_PLACEHOLDER="__IPNS""_NAME__"
if [[ "$IPNS_NAME" == "$IPNS_NAME_PLACEHOLDER" ]]; then
    IPNS_NAME=""
fi

ALLOWED_CHANNELS=("stable" "canary" "jetson-test")
BINARY_DOWNLOAD_RETRY_COUNT="${ELASTOS_BINARY_DOWNLOAD_RETRY_COUNT:-10}"
BINARY_DOWNLOAD_RETRY_DELAY="${ELASTOS_BINARY_DOWNLOAD_RETRY_DELAY:-2}"
BINARY_DOWNLOAD_CONNECT_TIMEOUT="${ELASTOS_BINARY_DOWNLOAD_CONNECT_TIMEOUT:-15}"
# curl has no pure idle timeout, so a download fails only when it stays below
# 1 KiB/s for 60 s (the closest rule); there is no total cap.
BINARY_DOWNLOAD_SPEED_LIMIT="${ELASTOS_BINARY_DOWNLOAD_SPEED_LIMIT:-1024}"
BINARY_DOWNLOAD_SPEED_TIME="${ELASTOS_BINARY_DOWNLOAD_SPEED_TIME:-60}"
# A Mac without Command Line Tools waits this long for Apple's installer.
COMMAND_LINE_TOOLS_WAIT_SECONDS="${ELASTOS_COMMAND_LINE_TOOLS_WAIT_SECONDS:-1200}"
COMMAND_LINE_TOOLS_POLL_SECONDS="${ELASTOS_COMMAND_LINE_TOOLS_POLL_SECONDS:-5}"
# Ends the one PATH line the installer adds to a login profile; uninstall removes it.
PATH_PROFILE_MARKER="# Added by the ElastOS installer"

# ── Colors ────────────────────────────────────────────────────────────

BOLD='\033[1m'
DIM='\033[2m'
GREEN='\033[0;32m'
YELLOW='\033[0;33m'
RED='\033[0;31m'
ACCENT='\033[38;5;208m'
NC='\033[0m'

# ── Help ──────────────────────────────────────────────────────────────

show_help() {
    echo ""
    echo -e "${BOLD}ElastOS Installer${NC}"
    echo "  Release lookup: Linux x86_64/aarch64 and macOS Apple silicon."
    echo "  The signed release determines which platforms have downloads."
    echo ""
    echo -e "${BOLD}Usage:${NC}"
    echo "  curl -fsSL https://<publisher-origin>/install.sh | bash"
    echo "  ./scripts/install.sh [options]"
    echo ""
    echo -e "${BOLD}Options:${NC}"
    echo "  --maintainer-did KEY Trust this maintainer key instead of the built-in one"
    echo "  --publisher-gateway URL  Bootstrap publisher URL (stamped for normal installs)"
    echo "  --install-dir PATH    Binary install directory (default: ~/.local/bin)"
    echo "  --install-only        Install Runtime without setup or opening Home"
    echo "  --isolated            Keep this Home out of the shared Community room"
    echo "  --static              Linux: install the program that runs on every system. It cannot load"
    echo "                        connection modules. Without this option a system that is new enough"
    echo "                        gets the program that can; updates keep the program you have."
    echo "  --uninstall           Remove the Runtime and its components; keep your data"
    echo "  --remove-data         With --uninstall, also delete your identity, wallets, publisher key and files"
    echo "  --help                Show this help"
    echo ""
    echo -e "${BOLD}What gets installed:${NC}"
    echo "  ~/.local/bin/elastos                     Runtime binary"
    echo "  Verified release metadata and the trusted release source in the Runtime data directory"
    echo ""
    echo -e "${BOLD}After installation:${NC}"
    echo "  Runtime setup fetches signed metadata and Home components from that source."
    echo "  Setup then opens Home in your browser."
    echo "  Keep the terminal open while using Home; Ctrl+C stops it."
    echo "  Without an interactive terminal, the installer prints the launch command."
    echo ""
    echo -e "${BOLD}Trust model:${NC}"
    echo "  All artifacts signed with Ed25519. install.sh is the explicit"
    echo "  web bootstrap. After install, first-party setup/update use the"
    echo "  trusted release source by default."
    echo "  Fails closed if signatures can't be verified."
    echo ""
    echo -e "${BOLD}Release channels:${NC}"
    echo "  stable, canary, jetson-test"
    echo ""
    exit 0
}
fi

# ── Helpers ───────────────────────────────────────────────────────────

die()  { echo -e "${RED:-}Error:${NC:-} $*" >&2; exit 1; }
# For messages holding %q-quoted paths: print them byte for byte.
die_exact() { printf '%bError:%b %s\n' "${RED:-}" "${NC:-}" "$*" >&2; exit 1; }

# Colour, the banner and the step layout are for a person at a terminal.
# Pipes, CI, NO_COLOR and dumb terminals get plain [OK] and [WARN] lines.
installer_rich_output() {
    [[ -t 1 && -z "${NO_COLOR:-}" && -z "${CI:-}" && "${TERM:-dumb}" != dumb ]]
}

installer_select_output() {
    if installer_rich_output; then
        INSTALLER_RICH=true
    else
        INSTALLER_RICH=false
        BOLD='' DIM='' GREEN='' YELLOW='' RED='' NC='' ACCENT=''
    fi
}

INSTALLER_STEPS=5

show_banner() {
    if [[ "${INSTALLER_RICH:-false}" != true ]]; then
        echo "ElastOS Installer"
        return 0
    fi
    local line
    echo ""
    # shellcheck disable=SC1003  # the art's trailing backslashes are literal
    for line in \
        '    _____ _           _    ___  ____' \
        '   | ____| | __ _ ___| |_ / _ \/ ___|' \
        '   |  _| | |/ _` / __| __| | | \___ \' \
        '   | |___| | (_| \__ \ |_| |_| |___) |' \
        '   |_____|_|\__,_|___/\__|\___/|____/'; do
        printf '%b%s%b\n' "${ACCENT:-}" "$line" "${NC:-}"
    done
    echo ""
    echo -e "   ${BOLD:-}ElastOS Installer${NC:-}  ${DIM:-}signed release · verified before anything changes${NC:-}"
}

step() {
    if [[ "${INSTALLER_RICH:-false}" == true ]]; then
        echo ""
        echo -e "  ${ACCENT:-}[$1/${INSTALLER_STEPS}]${NC:-} ${BOLD:-}$2${NC:-}"
    else
        echo "[$1/${INSTALLER_STEPS}] $2"
    fi
}

info() {
    if [[ "${INSTALLER_RICH:-false}" == true ]]; then
        echo -e "        ${DIM:-}$*${NC:-}"
    else
        echo -e "  ... $*"
    fi
}

ok() {
    if [[ "${INSTALLER_RICH:-false}" == true ]]; then
        echo -e "        ${GREEN:-}✓${NC:-} $*"
    else
        echo -e "  [OK] $*"
    fi
}

warn() {
    if [[ "${INSTALLER_RICH:-false}" == true ]]; then
        echo -e "        ${YELLOW:-}!${NC:-} $*"
    else
        echo -e "  [WARN] $*"
    fi
}

format_elapsed() {
    local seconds="$1"
    if (( seconds < 60 )); then
        printf '%s s\n' "$seconds"
    else
        printf '%s min %s s\n' "$((seconds / 60))" "$((seconds % 60))"
    fi
}

# Free space, in MB, on the volume that holds a path's nearest existing parent.
free_space_mb() {
    local path="$1"
    while [[ ! -e "$path" && "$path" != / ]]; do
        path="$(dirname "$path")"
    done
    df -Pk "$path" 2>/dev/null | awk 'NR == 2 { print int($4 / 1024) }'
}

platform_label() {
    case "$1" in
        aarch64-darwin)
            local version
            version="$(sw_vers -productVersion 2>/dev/null || true)"
            printf 'macOS%s on Apple silicon\n' "${version:+ $version}"
            ;;
        x86_64-linux) printf 'Linux on x86-64\n' ;;
        aarch64-linux) printf 'Linux on ARM64\n' ;;
        *) printf '%s\n' "$1" ;;
    esac
}

# Reads the installed version from the trusted source record without running
# the installed binary. Empty when this computer has no ElastOS installation.
installed_version() {
    local sources="$1/sources.json" version
    [[ -f "$sources" ]] || return 0
    version="$(json_get "$sources" \
        '(lambda v: v if isinstance(v, str) else None)(d["sources"][0]["installed_version"])' \
        2>/dev/null || true)"
    if [[ "$version" =~ ^[0-9A-Za-z.+-]{1,64}$ ]]; then
        printf '%s\n' "$version"
    fi
}

short_did() {
    local did="$1"
    if (( ${#did} > 24 )); then
        printf '%s…%s\n' "${did:0:14}" "${did: -6}"
    else
        printf '%s\n' "$did"
    fi
}

# User-facing writes keep this much free on top of their own bytes, so a disk is
# never filled to zero. A Runtime test keeps it equal to FREE_SPACE_RESERVE_BYTES.
FREE_SPACE_RESERVE_BYTES=2147483648

require_install_space() {
    local dir="$1"
    # A release that omits the size still keeps the reserve; the Runtime's
    # installation writer checks the exact bytes again before writing.
    local bytes="${2:-0}"
    [[ "$bytes" =~ ^[0-9]+$ ]] || die "Release states an invalid binary size"
    local available_kib
    available_kib="$(df -Pk "$dir" | awk 'NR == 2 { print $4 }')"
    [[ "$available_kib" =~ ^[0-9]+$ ]] || die "Cannot read free space for ${dir}"
    if (( available_kib * 1024 < bytes + FREE_SPACE_RESERVE_BYTES )); then
        # Same wording and rounding (up to a tenth of a GB) as the Runtime.
        local gib=1073741824 tenths needed
        tenths=$(( (bytes * 10 + gib - 1) / gib ))
        needed="$(( tenths / 10 ))"
        (( tenths % 10 == 0 )) || needed="${needed}.$(( tenths % 10 ))"
        die "not enough free space: this needs ${needed} GB plus $(( FREE_SPACE_RESERVE_BYTES / gib )) GB kept free"
    fi
}

installer_data_dir() {
    local home_dir="$1"
    local xdg_data_home="${2:-}"
    [[ "$home_dir" == /* ]] || die "Home directory must be an absolute path"
    case "$(uname -s)" in
        Darwin) printf '%s\n' "${home_dir%/}/Library/Application Support/elastos" ;;
        Linux)
            if [[ "$xdg_data_home" == /* ]]; then
                printf '%s\n' "${xdg_data_home%/}/elastos"
            else
                printf '%s\n' "${home_dir%/}/.local/share/elastos"
            fi
            ;;
        *) die "Unsupported OS: $(uname -s)" ;;
    esac
}

# Where Home keeps what it can get again, as `Place` of the icon names it.
installer_cache_dir() {
    local cache="${1%/}/.cache"
    case "$(uname -s)" in
        Darwin) cache="${1%/}/Library/Caches" ;;
        *) [[ "$2" != /* ]] || cache="${2%/}" ;;
    esac
    printf '%s\n' "$cache/elastos"
}

detect_platform() {
    OS=$(uname -s | tr '[:upper:]' '[:lower:]')
    ARCH=$(uname -m)

    case "${ARCH}" in
        x86_64)  ARCH="x86_64" ;;
        aarch64) ARCH="aarch64" ;;
        arm64)   ARCH="aarch64" ;;
        *) die "Unsupported architecture: ${ARCH}" ;;
    esac

    case "${OS}" in
        linux)  PLATFORM="${ARCH}-linux" ;;
        darwin)
            [[ "$ARCH" == aarch64 ]] || die "macOS release lookup requires Apple silicon"
            PLATFORM="aarch64-darwin"
            ;;
        *) die "Unsupported OS: ${OS}" ;;
    esac
}

# Home's helpers start only on Linux 6.2 or newer (Landlock version 3) with Landlock on.
require_linux_version() {
    [[ "$OS" == linux ]] || return 0
    local version
    version="$(uname -r)"
    [[ "$version" =~ ^([0-9]+)\.([0-9]+) ]] || die "Cannot read the Linux version of this computer"
    if (( 10#${BASH_REMATCH[1]} * 1000 + 10#${BASH_REMATCH[2]} < 6002 )); then
        die "ElastOS needs Linux 6.2 or newer, and this computer has Linux ${BASH_REMATCH[0]}. Nothing was changed. Update Linux on this computer, then run the installer again."
    fi
    # The parts that this Linux started with. A list that cannot be read says nothing.
    local parts
    parts="$(cat /sys/kernel/security/lsm 2>/dev/null)" || return 0
    [[ -z "$parts" || ",${parts}," == *,landlock,* ]] ||
        die "ElastOS needs Landlock, and Linux on this computer started without it. Nothing was changed. Add landlock to the lsm= list in the start options of Linux and restart this computer, then run the installer again."
}

validate_explicit_source_bootstrap_pair() {
    if [[ "$SOURCE_CONNECT_TICKET_EXPLICIT" == true && "$PUBLISHER_NODE_ID_EXPLICIT" != true ]] ||
       [[ "$SOURCE_CONNECT_TICKET_EXPLICIT" != true && "$PUBLISHER_NODE_ID_EXPLICIT" == true ]]; then
        die "trusted-source Carrier bootstrap overrides are atomic; set both ELASTOS_SOURCE_CONNECT_TICKET and ELASTOS_PUBLISHER_NODE_ID, or neither"
    fi
}

is_allowed_channel() {
    local needle="$1"
    local channel
    for channel in "${ALLOWED_CHANNELS[@]}"; do
        if [[ "$needle" == "$channel" ]]; then
            return 0
        fi
    done
    return 1
}

sha256_check() {
    local file="$1"
    local expected="$2"
    local actual
    actual=$(sha256_file "$file")
    if [[ "$actual" != "$expected" ]]; then
        die "SHA-256 mismatch!\n  Expected: ${expected}\n  Got:      ${actual}"
    fi
}

sha256_file() {
    local file="$1"
    if command -v sha256sum &>/dev/null; then
        sha256sum "$file" | cut -d' ' -f1
    elif command -v shasum &>/dev/null; then
        shasum -a 256 "$file" | cut -d' ' -f1
    else
        die "Neither sha256sum nor shasum found"
    fi
}

installer_physical_root() {
    local root="$1" suffix=""
    # A fresh install can have missing directories below a relocated ancestor.
    while [[ ! -e "$root" && ! -L "$root" && "$root" != "/" ]]; do
        suffix="/$(basename -- "$root")${suffix}"
        root="$(dirname -- "$root")"
    done
    root="$(cd -P -- "$root" && pwd -P)" || return 1
    printf '%s\n' "${root%/}${suffix:-/}"
}

installer_repair_existing_permissions() {
    local home_root data_root bin_root
    home_root="$(installer_physical_root "$HOME")" || return 1
    data_root="$(installer_physical_root "$(dirname -- "$DATA_DIR")")" || return 1
    bin_root="$(installer_physical_root "$INSTALL_DIR")" || return 1
    # Resolve storage roots only. The managed elastos entries remain literal,
    # so descriptor traversal still refuses links inside the installation.
    installer_repair_permissions "$home_root" "${data_root%/}/elastos" "${bin_root%/}/elastos" "$DATA_DIR"
}

installer_repair_permissions() {
    python3 - "$@" <<'PY_INSTALL_PERMISSIONS'
import os
import pwd
import shlex
import stat
import sys


def repair_permissions(home, data, binary, logical_data=None):
    home, data, binary = map(os.path.abspath, (home, data, binary))
    logical_data = data if logical_data is None else os.path.abspath(logical_data)
    targets = [(os.path.dirname(binary), True, 0), (data, True, 0),
               (binary, False, 0o022),
               (os.path.join(os.path.dirname(binary), ".elastos.install.lock"), False, 0o077),
               (os.path.join(os.path.dirname(binary), ".elastos.update-journal.json"), False, 0o077)]
    for name in ("components.json", "sources.json", "runtime-coords.json",
                 "home-runtime-coords.json", "gateway-runtime-coords.json"):
        targets.append((os.path.join(data, name), False, 0o077 if "coords" in name else 0o022))
    for directory in ("bin", "capsules", "installation", "ElastOS", "ElastOS/SystemServices", "ElastOS/SystemServices/Publisher"):
        targets.append((os.path.join(data, directory), True, 0o077 if directory == "installation" else 0o022))
    for directory in ("installation", "ElastOS/SystemServices/Publisher"):
        for name in ("release-head.json", "release.json"):
            targets.append((os.path.join(data, directory, name), False,
                            0o077 if directory == "installation" else 0o022))
    target_paths = {path for path, _, _ in targets}
    descriptors, bindings, repairs, root_owned = {}, [], [], set()

    def identity(metadata):
        return (metadata.st_dev, metadata.st_ino, metadata.st_uid, metadata.st_mode, metadata.st_nlink)

    def open_path(path, directory):
        if path in descriptors:
            expected = stat.S_ISDIR if directory else stat.S_ISREG
            if not expected(os.fstat(descriptors[path]).st_mode):
                raise ValueError("Unsafe installation path: " + shlex.quote(path) + "; use a regular file or directory without symlinks")
            return descriptors[path]
        parent, name = os.path.split(path)
        parent_fd = open_path(parent, True)
        if parent_fd is None:
            return None
        try:
            before = os.stat(name, dir_fd=parent_fd, follow_symlinks=False)
        except FileNotFoundError:
            return None
        expected = stat.S_ISDIR if directory else stat.S_ISREG
        if not expected(before.st_mode):
            raise ValueError("Unsafe installation path: " + shlex.quote(path) + "; use a regular file or directory without symlinks")
        if before.st_uid == 0 and os.geteuid() != 0 and os.path.commonpath((home, path)) == home:
            root_owned.add(data if os.path.commonpath((data, path)) == data else path)
            return None
        if path in target_paths and before.st_uid != os.geteuid():
            raise ValueError("Unsafe installation path: " + shlex.quote(path) + " is not owned by you. Choose a location you own")
        flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | (os.O_DIRECTORY if directory else 0)
        descriptor = os.open(name, flags, dir_fd=parent_fd)
        descriptors[path] = descriptor
        if identity(before) != identity(os.fstat(descriptor)):
            raise ValueError("Installation path changed: " + shlex.quote(path))
        bindings.append((parent_fd, name, before, path))
        return descriptor

    try:
        descriptors["/"] = os.open("/", os.O_RDONLY | os.O_DIRECTORY)
        component_root = os.path.join(data, "bin")
        component_fd = open_path(component_root, True)
        if component_fd is not None:
            bundle_roots = (os.path.join(data, "libexec"),
                            os.path.join(data, "browser-vm", "image-set"))
            logical_ok = logical_data != data and os.path.realpath(logical_data) == data
            bundle_prefixes = []
            for root in bundle_roots:
                bundle_prefixes.append((root + "/", root))
                if logical_ok:
                    bundle_prefixes.append((os.path.join(logical_data, os.path.relpath(root, data)) + "/", root))

            def bundle_target(raw):
                if "\0" in raw or not os.path.isabs(raw):
                    return None
                if any(part in ("", ".", "..") for part in raw.split("/")[1:]):
                    return None
                for prefix, root in bundle_prefixes:
                    if raw.startswith(prefix):
                        rel = raw[len(prefix):]
                        if rel:
                            expected = os.path.join(root, rel)
                            if os.path.commonpath((root, expected)) == root:
                                return expected
                return None

            for name in sorted(os.listdir(component_fd)):
                path = os.path.join(component_root, name)
                before = os.stat(name, dir_fd=component_fd, follow_symlinks=False)
                if stat.S_ISLNK(before.st_mode):
                    if (before.st_uid == 0 and os.geteuid() != 0
                            and os.path.commonpath((home, path)) == home):
                        # Root owns this link under Home. Recover the data root
                        # and do not accept the link.
                        root_owned.add(data)
                        continue
                    if before.st_uid != os.geteuid():
                        raise ValueError("Unsafe installation path: " + shlex.quote(path) + "; use a regular file or directory without symlinks")
                    raw = os.readlink(name, dir_fd=component_fd)
                    expected = bundle_target(raw)
                    if expected is None:
                        raise ValueError("Unsafe installation path: " + shlex.quote(path) + "; use a regular file or directory without symlinks")
                    bindings.append((component_fd, name, before, path, raw))
                    # Register every bundle directory before the descriptor walk
                    # so each owner and mode receives the normal target checks.
                    directory = data
                    for part in os.path.relpath(os.path.dirname(expected), data).split("/"):
                        directory = os.path.join(directory, part)
                        if directory not in target_paths:
                            targets.append((directory, True, 0o022))
                            target_paths.add(directory)
                    if expected not in target_paths:
                        targets.append((expected, False, 0o022))
                        target_paths.add(expected)
                    if open_path(expected, False) is None:
                        if data in root_owned:
                            # Keep the existing Home ownership recovery message.
                            # The root_owned report stops all permission repairs.
                            continue
                        raise ValueError("Unsafe installation path: " + shlex.quote(path) + "; use a regular file or directory without symlinks")
                    continue
                if path not in target_paths:
                    targets.append((path, False, 0o022))
                    target_paths.add(path)
        for path, directory, refused in targets:
            if not os.path.lexists(path):
                continue
            descriptor = open_path(path, directory)
            if descriptor is None:
                continue
            metadata = os.fstat(descriptor)
            if metadata.st_uid != os.geteuid():
                raise ValueError("Unsafe installation path: " + shlex.quote(path) + " is not owned by you. Choose a location you own")
            if metadata.st_mode & 0o002:
                raise ValueError("Unsafe installation path: " + shlex.quote(path) + " is world-writable; fix with: chmod o-w " + shlex.quote(path))
            if not directory and (metadata.st_nlink != 1 or metadata.st_mode & 0o6000):
                raise ValueError("Unsafe installation file: " + shlex.quote(path))
            if metadata.st_mode & 0o020 and refused:
                repairs.append((descriptor, stat.S_IMODE(metadata.st_mode) & ~refused, path))
        if root_owned:
            command = "sudo chown -R " + shlex.quote(pwd.getpwuid(os.geteuid()).pw_name + ":")
            command += " " + " ".join(shlex.quote(path) for path in sorted(root_owned))
            raise ValueError("Restore ownership of this Home, then run the installer again: " + command)
        # Validate the complete set before the first change. Keep every parent
        # open, compare device and inode, and apply modes through descriptors.
        # Symlink entries also repeat the readlink text stored at validation.
        for entry in bindings:
            parent, name, before, path = entry[:4]
            raw = entry[4] if len(entry) == 5 else None
            if identity(os.stat(name, dir_fd=parent, follow_symlinks=False)) != identity(before):
                raise ValueError("Installation path changed: " + shlex.quote(path))
            if raw is not None and os.readlink(name, dir_fd=parent) != raw:
                raise ValueError("Installation path changed: " + shlex.quote(path))
        for descriptor, mode, path in repairs:
            os.fchmod(descriptor, mode)
            print("Repaired permissions: " + shlex.quote(path) + " (" + format(mode, "04o") + ")")
    finally:
        for descriptor in descriptors.values():
            os.close(descriptor)


if __name__ == "__main__":
    try:
        repair_permissions(*sys.argv[1:])
    except (ValueError, OSError) as error:
        print("Error: " + str(error), file=sys.stderr)
        sys.exit(1)
PY_INSTALL_PERMISSIONS
}

installer_runtime_control() {
    # All callers stop verified processes before changing the selected install.
    # Smoke cleanup can disable the binary scan when using a shared branch binary.
    python3 - "$@" <<'PY_RUNTIME_CONTROL'
import json
import os
from pathlib import Path
import re
import signal
import stat
import subprocess
import sys
import time

PREFIXES = ("serve", "gateway", "room open", "home")


class NothingToClose(ValueError):
    """Home does not run any more. The message says what helps."""


class HelpersCloseStill(NothingToClose):
    """Home has ended. A program that it started was still there at the last look."""

    def __init__(self, reason):
        super().__init__("Home has ended, but one of its helpers may still be closing. "
                         "Wait a minute, then run this again. (" + reason + ")")


class HomeGone(NothingToClose):
    """The process number in this Home's record belongs to another program."""

    def __init__(self, reason):
        super().__init__("Another program now has the number of the Home that ran here. "
                         "Restart the computer, then run this again. (" + reason + ")")


def process_snapshot(pid, recorded_at=None):
    # Only a record that Home wrote says that the number was a Home's.
    refuse = ValueError if recorded_at is None else HomeGone
    if type(pid) is not int or not 1 < pid < 2**31:
        raise ValueError("Runtime PID must be a positive process ID greater than one")
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return None
    except PermissionError:
        raise refuse("Runtime process belongs to another owner")
    observed_at = time.time()
    result = subprocess.run(
        ["ps", "-ww", "-p", str(pid), "-o", "uid=", "-o", "lstart=", "-o", "etime=", "-o", "stat=", "-o", "command="],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        env=dict(os.environ, LC_ALL="C"), text=True, check=False,
    )
    if result.returncode:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return None
        raise ValueError("Runtime process identity is unavailable")
    parts = result.stdout.strip().split(None, 8)
    if len(parts) != 9 or not parts[0].isdigit():
        raise ValueError("Runtime process identity is ambiguous")
    if int(parts[0]) != os.geteuid():
        raise refuse("Runtime process belongs to another owner")
    if parts[7].startswith("Z"):
        return None
    if recorded_at is not None:
        # etime is numeric on Linux and macOS: [[days-]hours:]minutes:seconds.
        # Sample the clock before ps; elapsed seconds are rounded down, so
        # this lower bound rejects definite PID reuse without parsing dates.
        elapsed = re.fullmatch(r"(?:(\d+)-)?(?:(\d+):)?(\d+):(\d+)", parts[6])
        if elapsed is None:
            raise ValueError("Runtime process elapsed time is ambiguous")
        days, hours, minutes, seconds = (int(field or 0) for field in elapsed.groups())
        if minutes >= 60 or seconds >= 60 or (days and hours >= 24):
            raise ValueError("Runtime process elapsed time is ambiguous")
        age = ((days * 24 + hours) * 60 + minutes) * 60 + seconds
        if observed_at - age - 1 >= recorded_at:
            raise refuse("Runtime process started after its ownership record; preserved its process and state")
    # Keep the raw birth string for identity checks, independent of elapsed age.
    # On Linux ps works it out from the clock, and it moves each time the clock
    # is put right. The kernel counts it from the start of the computer.
    birth = " ".join(parts[1:6])
    if sys.platform == "linux":
        try:
            with open("/proc/" + str(pid) + "/stat", encoding="utf-8", errors="replace") as stat:
                birth = stat.read().rpartition(")")[2].split()[19]
        except (FileNotFoundError, ProcessLookupError):
            # It ended after ps had seen it.
            return None
    return (birth, parts[8])


def matches_command(snapshot, binary, prefixes=PREFIXES):
    binaries = (binary, os.path.realpath(binary)) if os.path.isabs(binary) else (binary,)
    for executable in binaries:
        for prefix in prefixes:
            command = executable + " " + prefix
            if snapshot[1] == command or snapshot[1].startswith(command + " "):
                return True
    return False


def home_controller(pid, data_dir):
    """The update controller that owns this installation's Home host, if any."""
    result = subprocess.run(
        ["ps", "-p", str(pid), "-o", "ppid="],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        env=dict(os.environ, LC_ALL="C"), text=True, check=False,
    )
    parent = result.stdout.strip()
    if result.returncode or not parent.isdigit() or int(parent) <= 1:
        return None
    directory = os.path.join(os.path.realpath(data_dir), "update-controller")
    command = (os.path.join(directory, "runtime"),
               ("__update-controller --receipt " + os.path.join(directory, "receipt.json"),))
    snapshot = process_snapshot(int(parent))
    if snapshot is None or not matches_command(snapshot, *command):
        return None
    return int(parent), snapshot, command



def same_process(current, expected):
    # From its exit until it is gone, a Mac shows a program as "(name)" without
    # its command. A large one takes a while. Its start stays the same.
    return current == expected or (
        current[0] == expected[0] and re.fullmatch(r"\(.*\)|<exiting>", current[1]) is not None)


def stop_owned_process(pid, expected, binary, prefixes=PREFIXES):
    if not matches_command(expected, binary, prefixes):
        raise ValueError("Runtime process does not match the selected binary and command")
    # Home closes its keys, its files and its helpers in order, which can take a
    # controller 12 seconds. Ending it by force before that skips the closing.
    for sig, tenths in ((signal.SIGTERM, 200), (signal.SIGKILL, 20)):
        current = process_snapshot(pid)
        if current is None:
            return
        if not same_process(current, expected):
            raise ValueError("Runtime process identity changed; preserved the new process")
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            return
        for _ in range(tenths):
            current = process_snapshot(pid)
            if current is None:
                return
            if not same_process(current, expected):
                raise ValueError("Runtime process identity changed; preserved the new process")
            time.sleep(0.1)
    raise ValueError("Runtime process did not stop; preserved its state")


def read_coords(path):
    try:
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return None
    with os.fdopen(descriptor, "rb") as source:
        metadata = os.fstat(source.fileno())
        if (not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.geteuid()
                or metadata.st_mode & 0o077):
            raise ValueError("Runtime coordinates require an owner-only regular file")
        data = source.read(65537)
    if len(data) > 65536:
        raise ValueError("Runtime coordinates exceed the size limit")
    value = json.loads(data)
    pid = value.get("pid")
    if type(pid) is not int or not 1 < pid < 2**31:
        raise ValueError("Runtime coordinates contain an invalid PID")
    return (pid, data, metadata.st_dev, metadata.st_ino, metadata.st_mtime)


def remove_dead_coords(path, recorded):
    current = read_coords(path)
    if current is None:
        return
    if current != recorded or process_snapshot(recorded[0]) is not None:
        raise ValueError("Runtime coordinates changed; preserved the new state")
    path.unlink()


def selected_processes(binary):
    result = subprocess.run(
        ["ps", "-ww", "-u", str(os.geteuid()), "-o", "pid=", "-o", "command="],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        env=dict(os.environ, LC_ALL="C"), text=True, check=False,
    )
    if result.returncode:
        raise ValueError("Cannot inspect processes for the selected installation")
    found = {}
    for line in result.stdout.splitlines():
        fields = line.strip().split(None, 1)
        if len(fields) != 2 or not fields[0].isdigit():
            continue
        if not matches_command(("", fields[1]), binary):
            if matches_command(("", fields[1]), os.path.basename(binary)):
                raise ValueError("A Runtime command has an ambiguous binary path; close it and retry")
            continue
        pid = int(fields[0])
        snapshot = process_snapshot(pid)
        if snapshot is not None:
            if not matches_command(snapshot, binary):
                raise ValueError("Runtime process changed during inspection")
            found[pid] = snapshot
    return found


def descendant_processes(parents):
    if not parents:
        return {}
    result = subprocess.run(
        ["ps", "-axo", "pid=", "-o", "ppid="],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        env=dict(os.environ, LC_ALL="C"), text=True, check=False,
    )
    if result.returncode:
        raise ValueError("Cannot inspect Runtime child processes")
    relationships = []
    for line in result.stdout.splitlines():
        fields = line.split()
        if len(fields) != 2 or not all(field.isdigit() for field in fields):
            raise ValueError("Runtime child process ownership is ambiguous")
        relationships.append(tuple(map(int, fields)))
    found = {}
    family = set(parents)
    while True:
        children = {pid for pid, parent in relationships if parent in family and pid not in family}
        if not children:
            return found
        for pid in children:
            snapshot = process_snapshot(pid)
            if snapshot is not None:
                found[pid] = snapshot
        family.update(children)


def wait_for_descendants(children):
    # One overall deadline, independent of the number of captured children.
    deadline = time.monotonic() + 2
    pending = dict(children)
    while pending:
        for pid, expected in list(pending.items()):
            current = process_snapshot(pid)
            if current is None:
                del pending[pid]
            elif not same_process(current, expected):
                raise HelpersCloseStill("Runtime child identity changed; preserved its state")
        if not pending:
            return
        if time.monotonic() >= deadline:
            raise HelpersCloseStill("Runtime child remains active; preserved its state")
        time.sleep(0.1)


def stop_installation(data_dir, binary, scan_binary):
    binary = os.path.abspath(binary)
    data_dir = Path(data_dir)
    records = []
    selected = {}
    # Validate every recorded owner before sending the first signal.
    for name in ("runtime-coords.json", "home-runtime-coords.json", "gateway-runtime-coords.json"):
        path = data_dir / name
        recorded = read_coords(path)
        if recorded is None:
            continue
        records.append((path, recorded))
        pid = recorded[0]
        snapshot = process_snapshot(pid, recorded_at=recorded[4])
        if snapshot is not None:
            if not matches_command(snapshot, binary):
                raise ValueError("Recorded Runtime is foreign or ambiguous; preserved its process and state")
            selected[pid] = snapshot
    if scan_binary:
        for pid, snapshot in selected_processes(binary).items():
            if pid not in selected:
                raise ValueError("A process using this binary has no ownership record in the selected data directory; close it and retry")
            if selected[pid] != snapshot:
                raise ValueError("Runtime process identity changed during inspection")
    # Home runs under its update controller; stopping the controller first
    # stops Home without the controller restarting it.
    controllers = {}
    for pid, snapshot in selected.items():
        if matches_command(snapshot, binary, ("home",)):
            controller = home_controller(pid, data_dir)
            if controller is not None:
                controllers[controller[0]] = controller[1:]
    children = descendant_processes([*selected, *controllers])
    for pid, (snapshot, command) in controllers.items():
        stop_owned_process(pid, snapshot, *command)
    for pid, snapshot in selected.items():
        stop_owned_process(pid, snapshot, binary)
    wait_for_descendants(children)
    if scan_binary and selected_processes(binary):
        raise ValueError("A new Runtime started during cleanup; preserved its state")
    for path, recorded in records:
        remove_dead_coords(path, recorded)


if __name__ == "__main__":
    try:
        if len(sys.argv) != 4 or sys.argv[3] not in ("true", "false"):
            raise ValueError("Expected data directory, Runtime binary and binary-scan flag")
        stop_installation(sys.argv[1], sys.argv[2], sys.argv[3] == "true")
    except (ValueError, OSError, TypeError, AttributeError) as error:
        print("Runtime cleanup stopped: " + str(error), file=sys.stderr)
        sys.exit(3 if isinstance(error, NothingToClose) else 1)
PY_RUNTIME_CONTROL
}

# For somebody who does not know what a process is. A restart also ends what Home left running.
export HOW_TO_STOP_HOME="Press Ctrl+C in the terminal window where you started it, or restart this computer. Then run this command again"

# Status 3 of the function above: Home does not run any more, so there is nothing
# that a person could close, and the line before this one says what helps.
die_runtime_not_stopped() {
    if (( $1 == 3 )); then
        die "$2"
    fi
    die "Home still runs. $HOW_TO_STOP_HOME; $2"
}

# curl for release data: HTTPS only, redirects included. Plain HTTP is
# accepted only for an exact loopback origin, which test fixtures use, and
# never follows a redirect. The URL is the last argument.
FETCH_LOOPBACK_URL='^http://(127\.0\.0\.1|localhost|\[::1\])(:[0-9]+)?(/[^@\\]*)?$'
fetch_url() {
    local url="${!#}" status=0
    if [[ "$url" =~ $FETCH_LOOPBACK_URL ]]; then
        curl --proto '=http' --max-redirs 0 "$@" || status=$?
    else
        curl --proto '=https' --proto-redir '=https' --tlsv1.2 "$@" || status=$?
    fi
    # curl exits 1 only for a refused protocol.
    if (( status == 1 )); then
        echo -e "${RED:-}Error:${NC:-} ${url} or a redirect from it is not HTTPS; release data is fetched over HTTPS only" >&2
    fi
    return "$status"
}

# A Linux release can have two programs that differ in one thing. The static one
# needs nothing from the system and cannot load a library. The other uses the
# system's own C library (glibc), at least version $1, and can load the signed
# connection module its owner chose. Run it only where that version is present.
system_has_glibc() {
    local needed="$1" own
    [[ "$needed" =~ ^[0-9]+\.[0-9]+$ ]] || return 1
    own="$(getconf GNU_LIBC_VERSION 2>/dev/null)" || return 1
    [[ "$own" =~ ^glibc\ ([0-9]+)\.([0-9]+)(\.[0-9]+)*$ ]] || return 1
    (( 10#${BASH_REMATCH[1]} > 10#${needed%.*}
        || ( 10#${BASH_REMATCH[1]} == 10#${needed%.*} && 10#${BASH_REMATCH[2]} >= 10#${needed#*.} ) ))
}

# Extract a value from a JSON file using python3 (replaces jq dependency).
# Usage: json_get <file> <python-expression>
#   json_get release.json 'd["payload"]["schema"]'
#   json_get release.json 'd["payload"]["platforms"]["aarch64-linux"]["binary"]["cid"]'
json_get() {
    local file="$1"
    local expr="$2"
    python3 - "$file" "$expr" <<'PY'
import json, sys
with open(sys.argv[1], 'r', encoding='utf-8') as f:
    d = json.load(f)
try:
    v = eval(sys.argv[2], {"d": d})
    if v is None:
        sys.exit(0)
    print(v)
except (KeyError, TypeError, IndexError):
    sys.exit(0)
PY
}

# ── Ed25519 verification ─────────────────────────────────────────────

verify_signature() {
    local json_file="$1"
    local domain="$2"
    local expected_did="$3"

    if ! python3 - "$json_file" "$domain" "$expected_did" <<'PY_ED25519'
# RFC 8032 sections 5.1.3, 5.1.4 and 5.1.7:
# https://www.rfc-editor.org/rfc/rfc8032.html#section-5.1
# Verification only: all curve operations below use public data.
import hashlib
import json
import re
import sys

FIELD = 2**255 - 19
ORDER = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, FIELD - 2, FIELD) % FIELD
SQRT_MINUS_ONE = pow(2, (FIELD - 1) // 4, FIELD)
IDENTITY = (0, 1, 1, 0)


def point_add(left, right):
    x1, y1, z1, t1 = left
    x2, y2, z2, t2 = right
    a = (y1 - x1) * (y2 - x2) % FIELD
    b = (y1 + x1) * (y2 + x2) % FIELD
    c = 2 * D * t1 * t2 % FIELD
    d = 2 * z1 * z2 % FIELD
    e, f, g, h = b - a, d - c, d + c, b + a
    return (e * f % FIELD, g * h % FIELD, f * g % FIELD, e * h % FIELD)


def point_mul(scalar, point):
    result = IDENTITY
    while scalar:
        if scalar & 1:
            result = point_add(result, point)
        point = point_add(point, point)
        scalar >>= 1
    return result


def point_equal(left, right):
    return ((left[0] * right[2] - right[0] * left[2]) % FIELD == 0
            and (left[1] * right[2] - right[1] * left[2]) % FIELD == 0)


def decode_point(encoded):
    if len(encoded) != 32:
        raise ValueError("Ed25519 point must contain 32 bytes")
    packed = int.from_bytes(encoded, "little")
    y, sign = packed & (2**255 - 1), packed >> 255
    if y >= FIELD:
        raise ValueError("Noncanonical Ed25519 point")
    y_squared = y * y % FIELD
    x_squared = (y_squared - 1) * pow(D * y_squared + 1, FIELD - 2, FIELD) % FIELD
    x = pow(x_squared, (FIELD + 3) // 8, FIELD)
    if (x * x - x_squared) % FIELD:
        x = x * SQRT_MINUS_ONE % FIELD
    if (x * x - x_squared) % FIELD or (x == 0 and sign):
        raise ValueError("Invalid Ed25519 point")
    if x & 1 != sign:
        x = FIELD - x
    return (x, y, 1, x * y % FIELD)


BASE = decode_point(bytes.fromhex("58" + "66" * 31))


def verify_ed25519(public_key, message, signature):
    if len(signature) != 64:
        raise ValueError("Ed25519 signature must contain 64 bytes")
    public = decode_point(public_key)
    r_point = decode_point(signature[:32])
    scalar = int.from_bytes(signature[32:], "little")
    if scalar >= ORDER:
        raise ValueError("Noncanonical Ed25519 scalar")
    # The installer accepts canonical points and the strict verification
    # equation. Reject small-order keys and R values, including the identity.
    if any(point_equal(point_mul(8, point), IDENTITY) for point in (public, r_point)):
        raise ValueError("Small-order Ed25519 point")
    challenge = int.from_bytes(
        hashlib.sha512(signature[:32] + public_key + message).digest(), "little"
    ) % ORDER
    if not point_equal(point_mul(scalar, BASE), point_add(r_point, point_mul(challenge, public))):
        raise ValueError("Ed25519 signature does not match")


def decode_did_key(did):
    if not isinstance(did, str) or not did.startswith("did:key:z"):
        raise ValueError("Expected an Ed25519 did:key with base58btc encoding")
    encoded = did[len("did:key:z"):]
    if not 1 <= len(encoded) <= 64:
        raise ValueError("Invalid DID key length")
    alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
    number = 0
    for char in encoded:
        number = number * 58 + alphabet.index(char)
    raw = (b"\0" * (len(encoded) - len(encoded.lstrip("1")))
           + number.to_bytes((number.bit_length() + 7) // 8, "big"))
    if len(raw) != 34 or raw[:2] != b"\xed\x01":
        raise ValueError("DID key must use the Ed25519 multicodec")
    return raw[2:]


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("Duplicate JSON field: " + key)
        result[key] = value
    return result


def verify_envelope(json_file, domain, expected_did):
    with open(json_file, "r", encoding="utf-8") as source:
        envelope = json.load(source, object_pairs_hook=unique_object)
    signer = envelope["signer_did"]
    if not expected_did or signer != expected_did:
        raise ValueError("Envelope signer differs from the pinned maintainer DID")
    payload = envelope["payload"]
    if not isinstance(payload, dict):
        raise ValueError("Release payload must be a JSON object")
    if "signer_did" in payload and payload["signer_did"] != signer:
        raise ValueError("Payload and envelope signer differ")
    signature = envelope["signature"]
    if not isinstance(signature, str) or not re.fullmatch(r"[0-9a-fA-F]{128}", signature):
        raise ValueError("Signature must contain 64 hex-encoded bytes")
    # Matches the publisher's compact sorted UTF-8 JSON and Runtime's
    # SHA256(domain + NUL + payload), signed with ordinary Ed25519.
    canonical = json.dumps(payload, separators=(",", ":"), sort_keys=True,
                           ensure_ascii=False, allow_nan=False).encode("utf-8")
    digest = hashlib.sha256(domain.encode("utf-8") + b"\0" + canonical).digest()
    verify_ed25519(decode_did_key(signer), digest, bytes.fromhex(signature))


if __name__ == "__main__":
    try:
        verify_envelope(*sys.argv[1:])
    except (ValueError, TypeError, KeyError, OSError, AttributeError) as error:
        print("Signature verification failed: " + str(error), file=sys.stderr)
        sys.exit(1)
PY_ED25519
    then
        die "Signature verification FAILED"
    fi
    ok "Signature verified"
}

validate_release_identity() {
    # Both envelopes are verified before this check, on every transport.
    # The signed digest binds exact envelope bytes; the CID stays content identity.
    if ! python3 - "$1" "$2" <<'PY_RELEASE_IDENTITY'
import hashlib
import json
import re
import sys

try:
    with open(sys.argv[1], encoding="utf-8") as source:
        head = json.load(source)["payload"]
    with open(sys.argv[2], "rb") as source:
        release_bytes = source.read()
    release = json.loads(release_bytes)["payload"]
    if head.get("schema") != "elastos.release.head/v1" or release.get("schema") != "elastos.release/v1":
        raise ValueError("Unexpected release schema")
    expected = head.get("release_sha256")
    if not isinstance(expected, str) or not re.fullmatch(r"[0-9a-f]{64}", expected):
        raise ValueError("Release head requires a lowercase SHA-256 envelope binding; ask the publisher to update its metadata")
    if hashlib.sha256(release_bytes).hexdigest() != expected:
        raise ValueError("Release envelope differs from the signed head")
    core = r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    if not re.fullmatch(core + r"(-(alpha|beta|rc)\.(0|[1-9][0-9]*))?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?", str(head.get("version", ""))):
        raise ValueError("Invalid signed release version; expected X.Y.Z or X.Y.Z-{alpha|beta|rc}.N")
    for field in ("version", "channel"):
        value = head.get(field)
        if not isinstance(value, str) or not value or release.get(field) != value:
            raise ValueError("Release head and release " + field + " must match")
except (ValueError, TypeError, KeyError, OSError, AttributeError) as error:
    print("Release identity check failed: " + str(error), file=sys.stderr)
    sys.exit(1)
PY_RELEASE_IDENTITY
    then
        die "Release binding or metadata mismatch; retry after the publisher finishes updating"
    fi
}

# A path a person can paste into a shell: ~/... under HOME, quoted elsewhere.
display_path() {
    local path="$1" quoted
    quoted="$(printf '%q' "$path")"
    if [[ "$quoted" == "$path" && -n "${HOME:-}" && "$path" == "${HOME%/}"/* ]]; then
        printf '%s/%s' '~' "${path#"${HOME%/}"/}"
    else
        printf '%s' "$quoted"
    fi
}

runtime_command() {
    local runtime_bin="$1"
    if [[ "$(command -v elastos 2>/dev/null || true)" == "$runtime_bin" ]]; then
        printf 'elastos'
    else
        display_path "$runtime_bin"
    fi
}

# The command that runs this installer again with the same options.
rerun_command() {
    printf 'curl -fsSL %q | bash' "${PG}/install.sh"
    if (( ${#INSTALLER_ARGS[@]} > 0 )); then
        printf ' -s --'
        printf ' %q' "${INSTALLER_ARGS[@]}"
    fi
}

# Apple's python3 is a stub until the Command Line Tools are installed. Start
# Apple's installer and wait for a python3 that runs. `xcode-select -p` is the
# probe because running the stub can open Apple's window again.
wait_for_command_line_tools() {
    xcode-select --install >/dev/null 2>&1 || true
    info "This Mac needs Apple's Command Line Tools once, for python3."
    info "Click Install in Apple's window. This installer continues by itself when they are installed. Press Ctrl+C to stop."
    local waited=0 next_note=60
    while (( waited < COMMAND_LINE_TOOLS_WAIT_SECONDS )); do
        sleep "$COMMAND_LINE_TOOLS_POLL_SECONDS"
        waited=$((waited + COMMAND_LINE_TOOLS_POLL_SECONDS))
        if xcode-select -p >/dev/null 2>&1 && python3 -c '' </dev/null >/dev/null 2>&1; then
            ok "Apple's Command Line Tools are installed"
            return 0
        fi
        if (( waited >= next_note )); then
            info "Still waiting for Apple's Command Line Tools ($(format_elapsed "$waited"))..."
            next_note=$((next_note + 60))
        fi
    done
    return 1
}

# An install directory (default INSTALL_DIR) as a PATH line for a shell profile:
# "$HOME/..." under HOME, quoted elsewhere.
path_export_line() {
    local dir="${1:-$INSTALL_DIR}" quoted
    quoted="$(printf '%q' "$dir")"
    if [[ "$quoted" == "$dir" && -n "${HOME:-}" && "$dir" == "${HOME%/}"/* ]]; then
        printf 'export PATH="$HOME/%s:$PATH"' "${dir#"${HOME%/}"/}"
    else
        printf 'export PATH=%s:"$PATH"' "$quoted"
    fi
}

# The file the login shell reads at sign-in: zsh reads ~/.zprofile; bash reads the
# first of ~/.bash_profile, ~/.bash_login and ~/.profile, so a new file must not
# hide an existing one. Other shells: ~/.zprofile on macOS, ~/.profile on Linux.
login_profile() {
    local name
    case "${SHELL##*/}" in
        zsh) printf '%s/.zprofile' "$HOME" ;;
        bash)
            for name in .bash_profile .bash_login .profile; do
                if [[ -f "$HOME/$name" ]]; then
                    printf '%s/%s' "$HOME" "$name"
                    return 0
                fi
            done
            printf '%s/.profile' "$HOME" ;;
        *)
            if [[ "${PLATFORM:-}" == *-darwin ]]; then
                printf '%s/.zprofile' "$HOME"
            else
                printf '%s/.profile' "$HOME"
            fi ;;
    esac
}

# `append_login_profile_line PROFILE LINE` appends LINE to a login profile
# through one opened file. The profile is opened without following a link (a
# missing one is created exclusively) and must be this user's regular file with
# a single name, so the line cannot land in another file such as Runtime data.
# Only new bytes are written, at the end, in one write; its inode, mode, owner,
# ACL and existing content stay. Returns 0 when the line was added, 1 when the
# profile is unchanged (a failed or short write is cut back to the original
# size), and 2 when the result is uncertain (the cut back or the close after a
# write failed), so the profile may end in all or part of the line.
append_login_profile_line() {
    python3 -I - "$@" <<'PY_LOGIN_PROFILE'
import os
import stat
import sys

path, line = sys.argv[1], os.fsencode(sys.argv[2])
flags = os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK
outcome = 1
wrote = False
try:
    try:
        fd = os.open(path, flags)
    except FileNotFoundError:
        fd = os.open(path, flags | os.O_CREAT | os.O_EXCL, 0o666)
    try:
        found = os.fstat(fd)
        if stat.S_ISREG(found.st_mode) and found.st_uid == os.geteuid() and found.st_nlink == 1:
            size = os.lseek(fd, 0, os.SEEK_END)
            # A last line without a newline would otherwise join this one.
            new = (b"\n" if size and os.pread(fd, 1, size - 1) != b"\n" else b"") + line + b"\n"
            wrote = True
            try:
                written = os.write(fd, new)
            except OSError:
                written = -1
            if written == len(new):
                outcome = 0
            else:
                try:
                    os.ftruncate(fd, size)
                except OSError:
                    outcome = 2
    finally:
        try:
            os.close(fd)
        except OSError:
            if wrote:
                outcome = 2
except OSError:
    if wrote:
        outcome = 2
sys.exit(outcome)
PY_LOGIN_PROFILE
}

# One marked line in the login profile, so `elastos` is found after a restart
# (as rustup, uv and bun do). Skipped when INSTALL_DIR is already on PATH, when
# the line is present, and with ELASTOS_NO_MODIFY_PATH=1.
PATH_PROFILE_UPDATED=false
add_install_dir_to_login_profile() {
    [[ "${ELASTOS_NO_MODIFY_PATH:-}" != 1 ]] || return 0
    case ":${PATH}:" in *":${INSTALL_DIR}:"*) return 0 ;; esac
    local profile line
    profile="$(login_profile)"
    line="$(path_export_line) ${PATH_PROFILE_MARKER}"
    if [[ -f "$profile" ]] && grep -qxF -- "$line" "$profile"; then
        return 0
    fi
    local status=0
    append_login_profile_line "$profile" "$line" || status=$?
    if [[ "$status" -eq 2 ]]; then
        warn "Could not confirm the change to $(display_path "$profile"); open it and make sure its last line is exactly: $(path_export_line)"
        return 0
    elif [[ "$status" -ne 0 ]]; then
        warn "Left $(display_path "$profile") unchanged because it is linked to another file, is not your own plain file or could not be changed; so new terminals find elastos, add this line to it yourself: $(path_export_line)"
        return 0
    fi
    PATH_PROFILE_UPDATED=true
    ok "Added $(display_path "$INSTALL_DIR") to PATH in $(display_path "$profile"), so new terminals find elastos"
    info "To undo, delete the line ending in '${PATH_PROFILE_MARKER}' from that file."
}

# Uninstall never edits a profile: it names each profile that still holds the
# exact line the installer added for this install directory.
show_login_profile_lines() {
    local line profile
    line="$(path_export_line "$1") ${PATH_PROFILE_MARKER}"
    for profile in "$HOME/.zprofile" "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
        [[ -f "$profile" ]] && grep -qxF -- "$line" "$profile" || continue
        warn "To finish, delete this line from $(display_path "$profile"): $line"
    done
}

# The program with an icon (docs/HOME_ICON.md) removes Home and itself. This
# uninstall removes Home only, so it names the icon where one stands.
show_home_icon() {
    local place
    for place in "/Applications/ElastOS Home.app" "$HOME/Applications/ElastOS Home.app" \
        /usr/lib/elastos-home "$(dirname -- "$1")/elastos-home-icon"; do
        [[ -e "$place" ]] || continue
        info "The icon ElastOS Home is still here and starts nothing now: $(display_path "$place")"
    done
}

# Browser's one-time setup grants a per-user device ACL. Other open failures
# (for example a host/container restriction) need host support, not that ACL.
browser_kvm_access_available() {
    [[ -c /dev/kvm ]] || return 1
    python3 - <<'PY_BROWSER_KVM'
import errno, os
try:
    device = os.open('/dev/kvm', os.O_RDWR | os.O_CLOEXEC)
except OSError as error:
    raise SystemExit(0 if error.errno == errno.EACCES else 1)
else:
    os.close(device)
PY_BROWSER_KVM
}

show_ready() {
    local runtime_bin="$1" command elapsed
    command="$(runtime_command "$runtime_bin")"
    elapsed="$(format_elapsed $((SECONDS - ${INSTALL_STARTED_AT:-0})))"
    echo ""
    echo -e "  ${GREEN}${BOLD}ElastOS ${RELEASE_VERSION:-} is ready${NC} ${DIM}(took ${elapsed})${NC}"
    printf '    %b%-12s%b %s\n' "$DIM" "Open Home" "$NC" "${command} home --browser"
    printf '    %b%-12s%b %s\n' "$DIM" "Update" "$NC" "${command} update"
    if [[ "${EXISTING_INSTALL:-false}" == false && "$(uname -s)" == Linux && "$(uname -m)" =~ ^(aarch64|arm64)$ ]] && browser_kvm_access_available; then
        printf '    Browser is available on this computer. To turn it on, run: %s setup --browser\n' "$command"
    fi
    if [[ "$command" != elastos ]]; then
        local label="Add to PATH"
        # New terminals already read the profile line; only this one needs it.
        [[ "$PATH_PROFILE_UPDATED" != true ]] || label="This terminal"
        printf '    %b%-12s%b %s\n' "$DIM" "$label" "$NC" "$(path_export_line)"
    fi
    echo ""
}

# Home listens only on this computer (the Runtime's BROWSER_HOME_PORT, 8090). A
# Linux computer with no desktop session, such as a Jetson used over SSH, has
# no browser to open, so say how to reach Home from another computer.
show_remote_open_hint() {
    [[ "$(uname -s)" == Linux && -z "${DISPLAY:-}" && -z "${WAYLAND_DISPLAY:-}" ]] || return 0
    local host
    # SSH_CONNECTION is "client port server port": the address this session reached.
    host="$(printf '%s\n' "${SSH_CONNECTION:-}" | awk '{ print $3 }')"
    [[ -n "$host" ]] || host="$(uname -n)"
    info "No desktop is running on this computer, so no browser opens here."
    info "To use Home from another computer, run this there, then open http://localhost:8090/home/ in its browser:"
    printf '  ssh -L 8090:localhost:8090 %s@%s\n' "$(id -un)" "$host"
}

# Runtime treats the presence of this entry as managed, even without sources.json.
installer_is_managed() {
    [[ -e "$1/managed-install" || -L "$1/managed-install" ]]
}

# Only explicit installer enrollment creates the marker. Ordinary installs keep it.
installer_mark_managed() {
    [[ "$2" == true ]] || return 0
    local marker="$1/managed-install"
    (umask 077; mkdir -- "$marker" 2>/dev/null) || [[ -d "$marker" && ! -L "$marker" ]]
}

finish_install() {
    local runtime_bin="${INSTALL_DIR}/elastos"
    local setup_args=(setup) status=0
    if [[ "${ISOLATED:-false}" == true ]]; then
        setup_args+=(--isolated)
    fi
    if installer_is_managed "$DATA_DIR"; then
        info "Managed Runtime installed: ${runtime_bin}"
        info "This version cannot set up the ElastOS system service, so Home stays closed on this installation."
        info "To open Home without it, run:"
        printf '  rmdir %q && %q %s && %q home --browser\n' \
            "$DATA_DIR/managed-install" "$runtime_bin" "${setup_args[*]}" "$runtime_bin"
        return 0
    fi
    if [[ "$INSTALL_ONLY" == true || "$INSTALL_ONLY" == 1 ]]; then
        info "Runtime installed: ${runtime_bin}"
        return 0
    fi
    step 5 "Set up Home"
    info "Setting up Home..."
    "$runtime_bin" "${setup_args[@]}" </dev/null || status=$?
    if (( status != 0 )); then
        # The Runtime is installed; only setup needs to run again.
        warn "Home setup did not finish. ElastOS is installed, so you do not need to run the whole install again."
        warn "If the reason above is a place that blocks UDP port 4433 (some offices, schools and hotels do), use another connection, such as a phone hotspot."
        warn "Then run: $(runtime_command "$runtime_bin") ${setup_args[*]}"
        return "$status"
    fi
    show_ready "$runtime_bin"
    if ( : </dev/tty ) 2>/dev/null && [[ -t 1 ]]; then
        show_remote_open_hint
        info "Opening Home..."
        "$runtime_bin" home --browser </dev/tty || return $?
    else
        info "Home is installed. Open it from a terminal:"
        printf '  %q home --browser\n' "$runtime_bin"
    fi
}

# ── Uninstall ─────────────────────────────────────────────────────────

# Checks, then removes, the Runtime binary and every file a release installs.
# Refuses a data directory that is a link, belongs to someone else or holds
# HOME, and a release entry that is a link, so nothing outside is touched.
uninstall_files() {
    python3 - "$HOME" "$@" <<'PY_UNINSTALL'
import errno
import fcntl
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import stat
import subprocess
import sys

# What a release installs in the data directory: the Runtime writer's
# destinations, its support roots, the release scripts, the Browser image set
# and the Home update controller. Keep Browser profiles and managed enrollment
# with the retained data root.
RELEASE_FILES = ("bin", "capsules", "libexec", "tools", "scripts", "browser-vm/image-set",
                 "model-catalog.json", "components.json", "sources.json", "installation",
                 "update-controller", "release-archives")
# Apps of other publishers. The list of installed apps, which stays, names them.
KEPT_APPS = Path("capsules/by-cid")


def lstat(path):
    try:
        return os.lstat(path)
    except FileNotFoundError:
        return None


def data_root(home, data_dir):
    metadata = lstat(data_dir)
    if metadata is None:
        return False
    if not stat.S_ISDIR(metadata.st_mode):
        raise OSError(f"{data_dir} is a link or a file, not the data directory; remove it by hand")
    if metadata.st_uid != os.geteuid():
        raise OSError(f"{data_dir} belongs to another user")
    if os.path.basename(os.path.realpath(data_dir)) != "elastos":
        raise OSError(f"{data_dir} is not an ElastOS data directory")
    # Compare device and inode, not path text: aliases and case-insensitive
    # volumes can name HOME or one of its parents differently.
    identity = (metadata.st_dev, metadata.st_ino)
    home, real_home = Path(home), Path(os.path.realpath(home))
    for path in (home, *home.parents, real_home, *real_home.parents):
        found = os.stat(path)
        if (found.st_dev, found.st_ino) == identity:
            raise OSError(f"{data_dir} is or contains your home directory")
    return True


def release_entries(data_dir):
    entries = []
    for name in RELEASE_FILES:
        # Check every component, so a linked parent is never followed.
        path, metadata = data_dir, None
        for part in Path(name).parts:
            path = path / part
            metadata = lstat(path)
            if metadata is None:
                break
            if stat.S_ISLNK(metadata.st_mode):
                raise OSError(f"{path} is a link; remove it by hand")
        if metadata is None:
            continue
        entries.append((data_dir / name, stat.S_ISDIR(metadata.st_mode)))
    return entries


def forget_key_store(binary, data_dir):
    """Home may keep one entry in the key store of this computer. It opens nothing
    without the data directory, so a store that cannot be asked stops nothing."""
    if lstat(data_dir / "ElastOS/System/Auth/home-key-store.enc") is None:
        return
    import subprocess
    try:
        # The program obeys this name. In the shell it can stand for another Home.
        done = subprocess.run([str(binary), "security", "forget-key-store"], stdin=subprocess.DEVNULL,
                              env={**os.environ, "ELASTOS_DATA_DIR": str(data_dir)},
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60).returncode == 0
    except (OSError, subprocess.SubprocessError):
        done = False
    if not done:
        print("  The key store of this computer can still have an entry called ElastOS Home key. "
              "It opens nothing any more, and you can delete it there.")


def prepare_engine_removal(data_dir, everything):
    # The engine has sealed directories. Grant write access only to directories
    # opened below the real libexec root. Files and link targets keep their modes.
    # An update that failed can leave such an engine in any other folder, so all
    # of them are opened before everything goes.
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    def raise_error(error):
        raise error
    def unseal(top, parent):
        for _, names, _, directory in os.fwalk(top, dir_fd=parent, follow_symlinks=False,
                                               onerror=raise_error):
            # A link only goes. What it points to is not even opened.
            names[:] = [name for name in names
                        if not stat.S_ISLNK(os.lstat(name, dir_fd=directory).st_mode)]
            metadata = os.fstat(directory)
            if metadata.st_uid == os.geteuid() and not metadata.st_mode & stat.S_IWUSR:
                os.fchmod(directory, stat.S_IMODE(metadata.st_mode) | stat.S_IWUSR)
    data_fd = os.open(data_dir, flags)
    try:
        if everything:
            unseal(".", data_fd)
            return
        try:
            libexec = os.open("libexec", flags, dir_fd=data_fd)
        except FileNotFoundError:
            return
        try:
            # A removal that was cut off leaves the engine beside its own folder.
            unseal(".", libexec)
        finally:
            os.close(libexec)
    finally:
        os.close(data_fd)


def remove_tree_keeping_lock(path, lock):
    # A custom binary directory can be inside a release tree. Keep the one
    # inode shared with future installers and remove its other contents.
    canonical = Path(os.path.realpath(path))
    if canonical not in lock.parents:
        shutil.rmtree(path)
        return
    if not stat.S_ISDIR(os.lstat(path).st_mode):
        raise OSError(f"{path} changed during uninstall")
    for child in path.iterdir():
        if canonical / child.name == lock:
            continue
        if stat.S_ISDIR(os.lstat(child).st_mode):
            remove_tree_keeping_lock(child, lock)
        else:
            child.unlink()


def holds(folder, path):
    # Compare device and inode, not path text, as for the data directory.
    path, folder = Path(os.path.realpath(path)), os.stat(folder)
    return any(os.path.samestat(folder, os.stat(part)) for part in (path, *path.parents))


def remove_cache(home, data_dir, cache, lock):
    """Home can get the cache again, so one that does not go stops nothing. A shared
    XDG root can put personal files inside it, or it inside them. Then it stays."""
    try:
        found = lstat(cache)
        if found is None:
            return
        if not stat.S_ISDIR(found.st_mode):
            cache.unlink()
        elif not holds(cache, home) and (lstat(data_dir) is None or not (
                holds(cache, data_dir) or holds(data_dir, cache))):
            remove_tree_keeping_lock(cache, lock)
    except OSError as error:
        print(f"Warning: The cache at {cache} did not go completely: {error}. Home does not need it, and you can delete it.",
              file=sys.stderr)


def private_update_file(found):
    return (stat.S_ISREG(found.st_mode) and found.st_uid == os.geteuid()
            and found.st_nlink == 1 and stat.S_IMODE(found.st_mode) == 0o600)


def update_record(path, limit):
    # A short read is not EOF. Only a complete, stable file can be a legacy cut request.
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return None
    try:
        found = os.fstat(fd)
        if not private_update_file(found) or found.st_size > limit:
            raise OSError
        data = bytearray()
        while len(data) <= limit:
            part = os.read(fd, limit + 1 - len(data))
            if not part:
                break
            data.extend(part)
        end = os.fstat(fd)
        if len(data) != found.st_size or end.st_size != len(data) or end.st_mtime_ns != found.st_mtime_ns:
            raise OSError
        return data
    finally:
        os.close(fd)


# The icon reads these two JSON objects from this source at compile time.
# Check the queue first, then the name it moves to. Only the first can be
# an incomplete write from an older Home. Check the approval last.
# "journals": the records of an update that Home can finish. The second list is
# of those that plan a restart. No start and no installer goes on from another.
# "journal_files": what an update replaces. An installation leaves out the first.
# "restart_phases" and "plan_hashes": what the plan of a restart has to say.
UNINSTALL_RULE = {
    "requests": ["request.json", "active-request.json"],
    "approval": "owner-action.json",
    "status": "status.json",
    "lock": "owner-action.lock",
    "schema": "elastos.home-update-owner/v1",
    "journals": ["elastos.install-transaction/v1", "elastos.install-transaction/v3"],
    "restart_journals": ["elastos.install-transaction/v2", "elastos.install-transaction/v4"],
    "journal_phases": ["staging", "prepared", "committing", "committed", "recovering"],
    "journal_files": ["components", "release_head", "release_manifest", "runtime_binary", "sources"],
    "restart_phases": ["candidate_pending", "candidate_start_claimed", "candidate_running",
        "candidate_undecided", "candidate_ready", "restoring", "restored", "previous_start_claimed",
        "previous_running", "previous_ready"],
    "plan_hashes": ["controller_sha256", "launch_plan_sha256", "support_sha256", "previous_binary_sha256"],
    "record_limit": 262144,
    "journal_limit": 65536
}

# The standalone installer also runs when Home is gone. Keep these English
# messages here with the same keys and text as words/en/cli.json.
UNINSTALL_WORDS = {
    "cli.update_missing_program": "Home's program is missing. An update is waiting.",
    "cli.update_install_busy": "Wait while an install or update is running. Try again when Home has been installed or updated.",
    "cli.update_finish_first": "A Home update is already in progress. {open} and do what it says, then try again.",
    "cli.update_request_aside": "If Home cannot open or says it cannot read {path}, take these steps.",
    "cli.update_request_unreadable": "Home cannot read the whole update request at {path}.",
    "cli.update_journal_unreadable": "Home cannot read the whole update journal at {path}.",
    "cli.update_repair_pair": "Keep the request and the update journal together for repair. Ask for help at https://github.com/elastos/elastos-runtime/issues.",
    "cli.update_repair_files": "Keep all update files for repair. Ask for help at https://github.com/elastos/elastos-runtime/issues.",
    "cli.update_approval_busy": "Home is saving an update choice. Wait a moment, then try to remove Home again.",
    "cli.update_file_unreadable": "Home cannot check the update file at {path}.",
    "cli.update_approval_pending": "You approved a Home update. Home has not yet confirmed that it sent the request. To remove Home now, follow these steps for {path}.",
    "cli.update_keep_aside": "Close Home, or restart this computer and leave Home closed. Move that item to a new empty folder outside the program and data folders. Keep it there, then try to remove Home again."
}
KEEP_ASIDE = UNINSTALL_WORDS["cli.update_keep_aside"]


def update_problem(key, path):
    return OSError(UNINSTALL_WORDS[key].format(path=shlex.quote(str(path))) + " " + KEEP_ASIDE)


def disk_is_full(error):
    return error.errno in (errno.ENOSPC, errno.EDQUOT)


def reason(error):
    if disk_is_full(error):
        return "the disk is full. Delete something that you no longer need, then run uninstall again."
    return str(error)


def lock_owner_action(controller):
    path = owner_lock_path(controller)
    fd = None
    try:
        controller.mkdir(mode=0o700, exist_ok=True)
        parent = os.open(controller, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            fd = os.open(path.name, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK,
                         0o600, dir_fd=parent)
        finally:
            os.close(parent)
        if not private_update_file(os.fstat(fd)):
            raise OSError
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return fd
    except OSError as error:
        if fd is not None:
            os.close(fd)
        if isinstance(error, BlockingIOError):
            raise OSError(UNINSTALL_WORDS["cli.update_approval_busy"]) from None
        if disk_is_full(error):
            raise
        raise update_problem("cli.update_file_unreadable", path) from None


def version_of_now(data_dir):
    try:
        with open(os.open(data_dir / "sources.json", os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as file:
            found = json.loads(file.read(1 << 20))
        return next(source["installed_version"] for source in found["sources"]
                    if source["name"] == found["default_source"])
    except (OSError, ValueError, LookupError, TypeError, StopIteration, RecursionError):
        return None


def update_is_over(controller, request):
    # The updater can have dealt with a request before Home recorded that it was
    # sent. Home sends no request that was made for another version than the
    # installed one. The status, while there is one, names the last request too.
    before = request.get("current_version") if isinstance(request, dict) else None
    if not isinstance(before, str):
        return False
    now = version_of_now(controller.parent)
    if isinstance(now, str) and now and now != before:
        return True
    try:
        status = json.loads(update_record(controller / UNINSTALL_RULE["status"],
                                          UNINSTALL_RULE["record_limit"]) or b"null")
    except (OSError, ValueError, RecursionError):
        return False
    now = status.get("current_version") if isinstance(status, dict) else None
    return isinstance(now, str) and (
        now != before or isinstance(status.get("id"), str) and status["id"] == request.get("id"))


def check_approval(controller, was_over):
    # Return the approval when nothing waits for it. The updater takes its status
    # along when Home ends in order, so what held before the stop holds after it.
    def unique_fields(pairs):
        fields = dict(pairs)
        if len(fields) != len(pairs):
            raise ValueError
        return fields

    path = controller / UNINSTALL_RULE["approval"]
    try:
        data = update_record(path, UNINSTALL_RULE["record_limit"])
        if data is None:
            return None
        receipt = json.loads(data, object_pairs_hook=unique_fields)
        if (not isinstance(receipt, dict) or receipt.get("schema") != UNINSTALL_RULE["schema"]
                or not isinstance(receipt.get("queued"), bool)):
            raise ValueError
    except (OSError, ValueError, RecursionError):
        raise update_problem("cli.update_file_unreadable", path) from None
    # Publishing the request and recording that fact are separate writes.
    # Only advise moving the receipt once requests and journal are ruled out.
    if not receipt["queued"] and data != was_over and not update_is_over(controller, receipt.get("request")):
        raise update_problem("cli.update_approval_pending", path)
    return data


def cut_queue(data, error):
    # Only a complete read of zeros or a truncated JSON object is an old queue.
    if not any(data):
        return True
    if not data.lstrip().startswith(b"{"):
        return False
    if isinstance(error, UnicodeDecodeError):
        return error.reason == "unexpected end of data"
    return error.pos == len(error.doc) or error.msg.startswith("Unterminated string")


def is_hex(text, length):
    return isinstance(text, str) and len(text) == length and re.fullmatch("[0-9a-fA-F]*", text)


def is_or_was_at(place, data_dir):
    # What is gone of the data folder is where it was, in the last folder on the way that is there.
    # A link that leads nowhere is no such folder: this installer could not make it.
    while lstat(data_dir) is None:
        if place.name != data_dir.name:
            return False
        place, data_dir = place.parent, data_dir.parent
    return os.path.samefile(place, data_dir)


def can_be_finished(record, data_dir):
    # Home takes a record with these values only, and only one of this Home.
    files, place, restart = UNINSTALL_RULE["journal_files"], record["data_dir"], record.get("restart")

    def state(digest, mode):
        return is_hex(digest, 64) and type(mode) is int and mode & ~0o755 == 0

    def names_its_file(entry):
        before = entry.get("original_sha256"), entry.get("original_mode")
        # Only an update that restarts Home always has a file from before.
        return state(entry["staged_sha256"], entry["staged_mode"]) and (
            state(*before) or restart is None and before == (None, None))

    def is_a_plan():
        plan = restart["plan"]
        return (restart["phase"] in UNINSTALL_RULE["restart_phases"] and is_hex(plan["request_id"], 32)
                and all(is_hex(plan[name], 64) for name in UNINSTALL_RULE["plan_hashes"]))

    names = sorted(entry["id"] for entry in record["entries"])
    return (is_hex(record["transaction_id"], 32) and record["phase"] in UNINSTALL_RULE["journal_phases"]
            and (names == files or restart is None and names == files[1:])
            and all(map(names_its_file, record["entries"])) and (restart is None or is_a_plan())
            and record["binary_basename"] == "elastos" and os.path.realpath(place) == place
            and is_or_was_at(Path(place), data_dir))


def home_update_waits(journal, data_dir):
    # Return the actual blocker so a cut queue cannot hide the active name.
    # The controller renames the queued request to the active name. Look there last.
    controller = data_dir / "update-controller"
    for name in UNINSTALL_RULE["requests"]:
        path = controller / name
        try:
            data = update_record(path, UNINSTALL_RULE["record_limit"])
            if data is None:
                continue
            request = json.loads(data)
            if not isinstance(request, dict) or not isinstance(request.get("id"), str):
                raise ValueError
            return path
        except (OSError, ValueError, RecursionError) as error:
            # Older versions wrote the queue in place. A power cut could leave just a prefix.
            if (name == UNINSTALL_RULE["requests"][0] and isinstance(error, (json.JSONDecodeError, UnicodeDecodeError))
                    and cut_queue(data, error)):
                continue
            reason = UNINSTALL_WORDS["cli.update_request_unreadable"].format(path=shlex.quote(str(path))) + " "
            if name == UNINSTALL_RULE["requests"][1] and lstat(journal) is not None:
                raise OSError(reason + UNINSTALL_WORDS["cli.update_repair_pair"]) from None
            raise OSError(reason + KEEP_ASIDE) from None
    try:
        data = update_record(journal, UNINSTALL_RULE["journal_limit"])
        if data is None:
            return None
        record = json.loads(data)
        restarts = record.get("restart") is not None
        if (record.get("schema") not in UNINSTALL_RULE["restart_journals" if restarts else "journals"]
                or not can_be_finished(record, data_dir)):
            raise ValueError
        return journal if restarts else None
    except (OSError, ValueError, AttributeError, LookupError, TypeError, RecursionError):
        reason = UNINSTALL_WORDS["cli.update_journal_unreadable"].format(path=shlex.quote(str(journal))) + " "
        item = lstat(journal)
        if item and not stat.S_ISREG(item.st_mode):
            raise OSError(reason + KEEP_ASIDE) from None
        if (item and item.st_uid == os.geteuid() and item.st_nlink == 1
                and stat.S_IMODE(item.st_mode) != 0o600):
            raise OSError(reason + "Keep all update files. Set the journal permissions to 600, "
                          "then run install.sh again to restore it.") from None
        raise OSError(reason + UNINSTALL_WORDS["cli.update_repair_files"]) from None


def owner_lock_path(controller):
    found = lstat(controller)
    if found is not None and not stat.S_ISDIR(found.st_mode):
        raise update_problem("cli.update_file_unreadable", controller)
    return controller / UNINSTALL_RULE["lock"]


def uninstall(home, install_dir, data_dir, remove_data, cache=None):
    binary = install_dir / "elastos"
    metadata = lstat(binary)
    if metadata is not None and stat.S_ISDIR(metadata.st_mode):
        raise OSError(f"{binary} is a directory, not the Runtime")
    has_data = data_root(home, data_dir)
    if has_data:
        release_entries(data_dir)
    # An orphaned data root still shares its writer with a future installation.
    # Pin the real parent and keep the lock inode for the next writer.
    install_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
    install_dir = install_dir.resolve(strict=True)
    lock = install_dir / ".elastos.install.lock"
    journal = install_dir / ".elastos.update-journal.json"

    def check_updates(was_over=None):
        waiting = home_update_waits(journal, data_dir)
        if waiting is not None:
            missing = lstat(binary) is None
            if missing:
                message = UNINSTALL_WORDS["cli.update_missing_program"]
            else:
                message = UNINSTALL_WORDS["cli.update_finish_first"].format(
                    open="Run " + shlex.quote(str(binary)) + " home --browser")
            # Only Home knows the full request format of its release.
            if waiting != journal and lstat(journal) is None:
                message += " " + UNINSTALL_WORDS["cli.update_request_aside"].format(
                    path=shlex.quote(str(waiting))) + " " + KEEP_ASIDE
            elif missing:
                message += " " + UNINSTALL_WORDS["cli.update_repair_files"]
            raise OSError(message)
        if lstat(journal) is not None:
            raise OSError("an install or update was interrupted; run install.sh again to restore it")
        return check_approval(data_dir / "update-controller", was_over)

    parent = os.open(install_dir, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        directory = os.fstat(parent)
        if directory.st_uid != os.geteuid() or directory.st_mode & stat.S_IWOTH:
            raise OSError(f"{install_dir} must be a directory you own with world write disabled")
        descriptor = os.open(".elastos.install.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW,
                             0o600, dir_fd=parent)
    finally:
        os.close(parent)
    action = None
    try:
        owner = os.fstat(descriptor)
        if (not stat.S_ISREG(owner.st_mode) or owner.st_uid != os.geteuid()
                or owner.st_nlink != 1 or owner.st_mode & 0o022):
            raise OSError("unsafe installation lock")
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise OSError(UNINSTALL_WORDS["cli.update_install_busy"])
        # The data can come or go until this lock is held.
        has_data = data_root(home, data_dir)
        controller = data_dir / "update-controller"
        # Take an existing lock now. Only create the first one after a clean stop.
        if has_data and lstat(owner_lock_path(controller)) is not None:
            action = lock_owner_action(controller)
        was_over = check_updates()
        has_data = data_root(home, data_dir)
        if has_data:
            release_entries(data_dir)
        print("Stopping this installation's verified Runtime processes...", flush=True)
        stop = subprocess.run(
            ["bash", "-c", 'installer_runtime_control "$1" "$2" true', "uninstall-stop", str(data_dir), str(binary)],
            close_fds=True,
            check=False,
        )
        if stop.returncode == 3:
            # Home does not run any more. The line before this one says what helps.
            raise OSError("nothing was removed")
        if stop.returncode != 0:
            raise OSError("Home still runs. " + os.environ["HOW_TO_STOP_HOME"] + "; nothing was removed")
        has_data = data_root(home, data_dir)
        if has_data and action is None:
            # A late request can already rule out removal. Leave its folder alone.
            check_updates(was_over)
            action = lock_owner_action(controller)
        # A replacement lock would let another approval start beside us.
        if action is not None:
            current = lstat(owner_lock_path(controller))
            if current is None or not os.path.samestat(current, os.fstat(action)):
                raise OSError(UNINSTALL_WORDS["cli.update_approval_busy"])
        # Home can publish during stop. Check again under both locks.
        check_updates(was_over)
        # Taking the first lock may itself have added the controller folder.
        entries = release_entries(data_dir) if has_data else []
        if has_data:
            prepare_engine_removal(data_dir, remove_data)
        if has_data and remove_data:
            forget_key_store(install_dir / "elastos", data_dir)
        if cache is not None:
            remove_cache(home, data_dir, cache, lock)
        if remove_data:
            # The other half of a Home that opens by itself lies beside its folder,
            # also when somebody deleted that folder already.
            beside = Path(os.path.realpath(data_dir) + "-opens-by-itself")
            if beside.is_symlink():
                print(f"Warning: {beside} is a link. What it points to stays. If this Home put its key there, delete it.", file=sys.stderr)
            elif beside.is_dir():
                (beside / "key").unlink(missing_ok=True)
                try:
                    beside.rmdir()
                except OSError:
                    print(f"Warning: {beside} holds something that Home did not put there, so it stays.", file=sys.stderr)
        if has_data and remove_data:
            print(f"Warning: Deleting {data_dir}: your identity, wallets, recovery material and files", file=sys.stderr, flush=True)
            print("Warning: A Recovery Kit restores only the keys saved in that file, and the Profile if the file has one. It does not contain your files, nor the publisher key if you publish apps.", file=sys.stderr, flush=True)
            remove_tree_keeping_lock(data_dir, lock)
            entries = []
        (install_dir / "elastos").unlink(missing_ok=True)
        # rmtree removes links inside a tree without following them.
        kept = data_dir / KEPT_APPS
        for path, is_dir in entries:
            removed = [(path, is_dir)]
            if is_dir and path == kept.parent and lstat(kept) is not None:
                removed = [(item, stat.S_ISDIR(os.lstat(item).st_mode)) for item in path.iterdir() if item != kept]
            for item, item_is_dir in removed:
                if item_is_dir:
                    remove_tree_keeping_lock(item, lock)
                elif os.path.realpath(item) != str(lock):
                    item.unlink()
    finally:
        if action is not None:
            os.close(action)
        os.close(descriptor)


if __name__ == "__main__":
    try:
        uninstall(sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4] == "true",
                  *map(Path, sys.argv[5:]))
    except OSError as error:
        print("Uninstall stopped: " + reason(error), file=sys.stderr)
        sys.exit(1)
PY_UNINSTALL
}

# Home keeps 8 MB for a full disk (disk_reserve.rs). Uninstall needs some of it:
# bash writes the script above into a file, Home saves while it stops, and a lock
# file can be missing. This runs in bash for the first of these. Free space that
# cannot be read is not a full disk, and the file stays.
give_up_disk_reserve() {
    local data_dir="$1" reserve="$1/ElastOS/System/full-disk-reserve" path left
    for path in "$data_dir" "$data_dir/ElastOS" "$data_dir/ElastOS/System" "$reserve"; do
        [[ -O "$path" && ! -L "$path" ]] || return 0
    done
    # The name of a disk can have spaces, so the number stands before the percent.
    left="$(df -Pk "$data_dir" 2>/dev/null | awk 'NR == 2 {
        for (i = 2; i <= NF; i++) if ($i ~ /^[0-9]+%$/) { print $(i - 1); break }
    }')" || return 0
    [[ -f "$reserve" && "$left" =~ ^[0-9]+$ ]] || return 0
    if (( left < 8192 )); then
        rm -f "$reserve" || return 0
    fi
}

# The data directory (identity, wallets, recovery material, user files) stays
# unless removal is requested, so a later install continues with the same identity.
uninstall_installation() {
    local install_dir="$1" remove_data="$2" data_dir binary beside
    [[ "$install_dir" == /* ]] || install_dir="${PWD}/${install_dir}"
    data_dir="$(installer_data_dir "$HOME" "${XDG_DATA_HOME:-}")"
    binary="${install_dir}/elastos"
    # The key of a Home that opens by itself lies beside the data and can outlive all of it.
    beside="${data_dir}-opens-by-itself"
    if [[ ! -e "$binary" && ! -L "$binary" && ! -e "$data_dir" && ! -L "$data_dir" ]] \
        && ! [[ "$remove_data" == true && ( -d "$beside" || -L "$beside" ) ]]; then
        ok "No ElastOS installation found"
        show_login_profile_lines "$install_dir"
        return 0
    fi
    command -v python3 &>/dev/null || die "Required tool not found: python3"
    if [[ "$(uname -s)" == Linux ]]; then
        info "If you turned Browser on, close Browser and remove its host access before uninstalling:"
        printf '  sudo /usr/bin/python3 -I /usr/local/lib/elastos/browser-vm-linux-network.py remove --user %q\n' "$(id -un)"
    fi
    export -f installer_runtime_control
    give_up_disk_reserve "$data_dir"
    uninstall_files "$install_dir" "$data_dir" "$remove_data" \
        "$(installer_cache_dir "$HOME" "${XDG_CACHE_HOME:-}")" \
        || die "Fix the reported problem, then run uninstall again"
    ok "Removed the Runtime and its components"
    show_login_profile_lines "$install_dir"
    show_home_icon "$data_dir"
    if [[ "$remove_data" == true ]]; then
        if [[ -d "$data_dir" ]]; then
            ok "Deleted the installation data in $(display_path "$data_dir"), except one empty file"
        else
            ok "Deleted the data directory"
        fi
    else
        ok "Kept your data and the apps you installed in $(display_path "$data_dir")"
        info "Installing again continues with the same identity. To delete the data too, run the uninstall again with --remove-data."
    fi
    if [[ -e "$install_dir/.elastos.install.lock" ]]; then
        info "The empty file $(display_path "$install_dir/.elastos.install.lock") stays, so that an install and a removal never work at the same time. You can delete it if you do not want Home again."
    fi
}

# ── Main ──────────────────────────────────────────────────────────────

# Every action runs inside main, called on the last line, so `curl | bash`
# acts only after bash has read the whole script. Repo smoke/publisher
# helpers source this file for its definitions only.
main() {
ISOLATED=false
MANAGED_INSTALL=false
STATIC_PROGRAM=false
INSTALL_DIR="${HOME}/.local/bin"
INSTALL_ONLY="${ELASTOS_INSTALL_ONLY:-false}"
UNINSTALL=false
REMOVE_DATA=false
INSTALL_STARTED_AT=$SECONDS
INSTALLER_ARGS=("$@")
installer_select_output

while [[ $# -gt 0 ]]; do
    case "$1" in
        --help|-h) show_help ;;
        --maintainer-did)
            [[ -z "${2:-}" ]] && die "Usage: --maintainer-did did:key:z6Mk..."
            MAINTAINER_DID="$2"; shift 2 ;;
        --publisher-gateway)
            [[ -z "${2:-}" ]] && die "Usage: --publisher-gateway https://<url>"
            PUBLISHER_GATEWAY="${2%/}"; shift 2 ;;
        # No version has the system service yet, and a marked Home opens only
        # through it. Stop before the running Home or its folder is touched.
        --managed) die "--managed is not available: this version has no system service to open such a Home. Nothing was changed. Run the installer again without --managed." ;;
        --install-only) INSTALL_ONLY=true; shift ;;
        --isolated) ISOLATED=true; shift ;;
        --static) STATIC_PROGRAM=true; shift ;;
        --uninstall) UNINSTALL=true; shift ;;
        --remove-data) REMOVE_DATA=true; shift ;;
        --install-dir)
            [[ -z "${2:-}" ]] && die "Usage: --install-dir PATH"
            INSTALL_DIR="$2"; shift 2 ;;
        *) die "Unknown option: $1. Run --help for usage." ;;
    esac
done

if [[ "$REMOVE_DATA" == true && "$UNINSTALL" != true ]]; then
    die "--remove-data deletes your data and works only with --uninstall"
fi
if [[ "$UNINSTALL" == true ]]; then
    uninstall_installation "$INSTALL_DIR" "$REMOVE_DATA"
    exit 0
fi

if [[ "$INSTALL_ONLY" == true || "$INSTALL_ONLY" == 1 ]]; then
    # Setup joins Community unless it is told not to, and this run ends before setup.
    [[ "$ISOLATED" != true ]] ||
        die "--install-only stops before setup, so --isolated would be forgotten. Nothing was changed. Run the installer with --install-only alone, then: elastos setup --isolated"
    INSTALLER_STEPS=4
fi

show_banner
step 1 "Check this computer"
detect_platform
require_linux_version
ok "Platform: $(platform_label "$PLATFORM") (${PLATFORM})"

validate_explicit_source_bootstrap_pair

if [[ -z "$PUBLISHER_GATEWAY" ]]; then
    die "No bootstrap publisher URL configured. Use the canonical publisher install URL."
fi
PG="${PUBLISHER_GATEWAY%/}"

if [[ -z "$MAINTAINER_DID" ]]; then
    die "MAINTAINER_DID not set. Either:\n  1. Set ELASTOS_MAINTAINER_DID env var, or\n  2. Pass --maintainer-did <did:key:...>."
fi
# The DID reaches the terminal before its signature check, so only base58 did:key text passes.
if [[ ! "$MAINTAINER_DID" =~ ^did:key:z[1-9A-HJ-NP-Za-km-z]{1,128}$ ]]; then
    die "MAINTAINER_DID must be a did:key value (did:key:z6Mk...)."
fi

# ── Preflight ─────────────────────────────────────────────────────────

for cmd in curl python3; do
    command -v "$cmd" &>/dev/null || die "Required tool not found: $cmd"
done
# A Mac without Command Line Tools has only a python3 stub that cannot run.
if ! python3 -c '' </dev/null &>/dev/null; then
    if [[ "$PLATFORM" != *-darwin ]]; then
        die "python3 is installed but does not run. Repair python3, then run the installer again."
    fi
    # Only a person at a terminal can click Install in Apple's window.
    if [[ ! -t 1 ]]; then
        die_exact "This Mac needs Apple's Command Line Tools for python3. Run: xcode-select --install, and when it finishes run: $(rerun_command)"
    fi
    wait_for_command_line_tools \
        || die_exact "Apple's Command Line Tools are not installed yet. When Apple's installer finishes, run: $(rerun_command)"
fi

if ! command -v sha256sum &>/dev/null && ! command -v shasum &>/dev/null; then
    die "Neither sha256sum nor shasum found"
fi
ok "Tools: curl, python3 and SHA-256 are available"

DATA_DIR="$(installer_data_dir "$HOME" "${XDG_DATA_HOME:-}")"
PREVIOUS_VERSION="$(installed_version "$DATA_DIR")"
EXISTING_INSTALL=false
if [[ -n "$PREVIOUS_VERSION" ]]; then
    EXISTING_INSTALL=true
    ok "Existing installation: ElastOS ${PREVIOUS_VERSION}"
elif [[ -e "${INSTALL_DIR}/elastos" || -e "${DATA_DIR}/sources.json" ]]; then
    EXISTING_INSTALL=true
    ok "Existing installation found"
else
    ok "Fresh install: no ElastOS installation found"
fi

FREE_MB="$(free_space_mb "$DATA_DIR" || true)"
if [[ "$FREE_MB" =~ ^[0-9]+$ ]]; then
    if (( FREE_MB < 1024 )); then
        ok "Disk: ${FREE_MB} MB free"
    else
        ok "Disk: $((FREE_MB / 1024)) GB free"
    fi
fi

# ── Admit the installation directories before any download or write ──

[[ "$INSTALL_DIR" == /* ]] || INSTALL_DIR="${PWD}/${INSTALL_DIR}"

# Existing DATA/BIN roots keep their owner's group permissions. Check the real
# user-owned directory for world-write permission and leave its mode unchanged.
# File, lock and private staging checks retain their separate policies.
require_safe_existing_dir() {
    local dir="$1" real
    [[ -e "$dir" || -L "$dir" ]] || return 0
    [[ -d "$dir" ]] || die_exact "Unsafe installation directory: $(printf '%q' "$dir") is not a directory"
    if [[ ! -O "$dir" ]]; then
        installer_repair_existing_permissions || exit 1
        die_exact "Unsafe installation directory: $(printf '%q' "$dir") is not owned by you. Choose a location you own"
    fi
    real="$(cd -P -- "$dir" && pwd -P)" || die_exact "Cannot resolve installation directory: $(printf '%q' "$dir")"
    if [[ -n "$(find "$real" -maxdepth 0 -perm -o+w)" ]]; then
        die_exact "Unsafe installation directory: $(printf '%q' "$real") is world-writable; fix with: chmod o-w $(printf '%q' "$real")"
    fi
}
# Existing ancestors keep their group permissions. Require ownership by you
# or root and reject world-write permission before any download. Shared parents
# keep their modes; an unsafe parent requires a safe installation location.
dir_owner_mode() {
    # GNU stat -f reports the filesystem, so pick the syntax by what works.
    if stat -c '%u %a' / >/dev/null 2>&1; then
        stat -c '%u %a' -- "$1"
    else
        stat -f '%u %Lp' -- "$1"
    fi
}
require_safe_parent_chain() {
    local dir="$1" real owner mode quoted
    while [[ ! -e "$dir" && "$dir" != "/" ]]; do dir="$(dirname -- "$dir")"; done
    real="$(cd -P -- "$dir" && pwd -P)" || die_exact "Cannot resolve directory: $(printf '%q' "$dir")"
    while :; do
        read -r owner mode < <(dir_owner_mode "$real") || die_exact "Cannot inspect directory: $(printf '%q' "$real")"
        quoted="$(printf '%q' "$real")"
        if [[ "$owner" != 0 && "$owner" != "$(id -u)" ]]; then
            die_exact "Unsafe parent directory: $quoted is not owned by you or root. Choose a user-owned location with safe parents"
        fi
        if (( 8#$mode & 8#002 )); then
            die_exact "Unsafe parent directory: $quoted is world-writable. Choose a user-owned location with safe parents"
        fi
        [[ "$real" != "/" ]] || break
        real="$(dirname -- "$real")"
    done
}
require_safe_existing_dir "$INSTALL_DIR"
require_safe_existing_dir "$DATA_DIR"
require_safe_parent_chain "$DATA_DIR"
installer_repair_existing_permissions || exit 1

# ── Fetch + verify release head ──────────────────────────────────────

step 2 "Verify the release"
info "Maintainer key: ${MAINTAINER_DID}"

INSTALL_SCRATCH=$(mktemp -d)
trap 'rm -rf "$INSTALL_SCRATCH"' EXIT

info "Fetching release head from ${PG}"
fetch_url -fsSL --max-time 30 -o "${INSTALL_SCRATCH}/release-head.json" "${PG}/release-head.json" \
    || die "Publisher gateway unreachable: ${PG}/release-head.json"

HEAD_SCHEMA=$(json_get "${INSTALL_SCRATCH}/release-head.json" 'd["payload"]["schema"]') \
    || die "Invalid release-head.json format"
[[ "$HEAD_SCHEMA" != "elastos.release.head/v1" ]] && \
    die "Unexpected head schema: ${HEAD_SCHEMA}"

info "Verifying release head signature..."
verify_signature "${INSTALL_SCRATCH}/release-head.json" "elastos.release.head.v1" "$MAINTAINER_DID"

RELEASE_CID=$(json_get "${INSTALL_SCRATCH}/release-head.json" 'd["payload"]["latest_release_cid"]')
RELEASE_VERSION=$(json_get "${INSTALL_SCRATCH}/release-head.json" 'd["payload"]["version"]')
RELEASE_CHANNEL=$(json_get "${INSTALL_SCRATCH}/release-head.json" 'd["payload"].get("channel","stable")')
if ! is_allowed_channel "$RELEASE_CHANNEL"; then
    die "Unsupported release channel '${RELEASE_CHANNEL}' in release-head.json. Allowed channels: ${ALLOWED_CHANNELS[*]}"
fi
ok "Release: ElastOS ${RELEASE_VERSION} (${RELEASE_CHANNEL}), signed by $(short_did "$MAINTAINER_DID")"
if [[ "$PREVIOUS_VERSION" == "$RELEASE_VERSION" ]]; then
    info "Reinstalling the installed version"
elif [[ -n "$PREVIOUS_VERSION" ]]; then
    info "Update: ${PREVIOUS_VERSION} → ${RELEASE_VERSION}"
fi

# ── Fetch + verify release.json ──────────────────────────────────────

info "Fetching release bootstrap metadata from publisher URL"
fetch_url -fsSL --max-time 30 -o "${INSTALL_SCRATCH}/release.json" "${PG}/release.json" \
    || die "Publisher gateway unreachable: ${PG}/release.json"

RELEASE_SCHEMA=$(json_get "${INSTALL_SCRATCH}/release.json" 'd["payload"]["schema"]') \
    || die "Invalid release.json format"
[[ "$RELEASE_SCHEMA" != "elastos.release/v1" ]] && \
    die "Unexpected release schema: ${RELEASE_SCHEMA}"

info "Verifying release signature..."
verify_signature "${INSTALL_SCRATCH}/release.json" "elastos.release.v1" "$MAINTAINER_DID"
validate_release_identity "${INSTALL_SCRATCH}/release-head.json" "${INSTALL_SCRATCH}/release.json"

# ── Extract platform info ────────────────────────────────────────────

# Selects one signed program: the platform's own, or with "glibc" its second.
select_program() {
    local entry="d['payload']['platforms']['${PLATFORM}']"
    PROGRAM="${1:-}"
    [[ -z "$PROGRAM" ]] || entry+="['${PROGRAM}']"
    PROGRAM_FILE="elastos-${PLATFORM}${PROGRAM:+-${PROGRAM}}"
    BINARY_CID=$(json_get "${INSTALL_SCRATCH}/release.json" "${entry}['binary']['cid']")
    BINARY_SHA256=$(json_get "${INSTALL_SCRATCH}/release.json" "${entry}['binary']['sha256']")
    BINARY_SIZE=$(json_get "${INSTALL_SCRATCH}/release.json" "${entry}['binary']['size']")
}
select_program

if [[ -z "$BINARY_CID" ]]; then
    AVAILABLE=$(json_get "${INSTALL_SCRATCH}/release.json" "', '.join(d['payload'].get('platforms',{}).keys())")
    die "No release available for platform: ${PLATFORM}\n  Available: ${AVAILABLE:-none}"
fi

# ── Download + verify binary ─────────────────────────────────────────

step 3 "Download ElastOS Runtime"
download_program() {
    require_install_space "$INSTALL_SCRATCH" "$BINARY_SIZE"
    BINARY_SIZE_LABEL=""
    if [[ "$BINARY_SIZE" =~ ^[0-9]+$ ]] && (( BINARY_SIZE >= 1048576 )); then
        BINARY_SIZE_LABEL=" ($((BINARY_SIZE / 1048576)) MB)"
    fi

    info "Downloading binary${BINARY_SIZE_LABEL} from ${PG}"
    CURL_BINARY_FLAGS=(-fL)
    if [[ -t 2 ]]; then
        CURL_BINARY_FLAGS+=(--progress-bar)
    else
        CURL_BINARY_FLAGS+=(-sS)
    fi
    # The curl of older systems, such as Ubuntu 20.04, does not know this option and would refuse the
    # whole command. Without it curl still tries again after the errors that it calls transient.
    if curl --retry-all-errors --version >/dev/null 2>&1; then
        CURL_BINARY_FLAGS+=(--retry-all-errors)
    fi
    fetch_url "${CURL_BINARY_FLAGS[@]}" \
        --retry "${BINARY_DOWNLOAD_RETRY_COUNT}" \
        --retry-delay "${BINARY_DOWNLOAD_RETRY_DELAY}" \
        --connect-timeout "${BINARY_DOWNLOAD_CONNECT_TIMEOUT}" \
        --speed-limit "${BINARY_DOWNLOAD_SPEED_LIMIT}" \
        --speed-time "${BINARY_DOWNLOAD_SPEED_TIME}" \
        -o "${INSTALL_SCRATCH}/elastos" "${PG}/artifacts/${PROGRAM_FILE}" \
        || die "Failed to download binary from ${PG}/artifacts/${PROGRAM_FILE}"

    info "Verifying binary SHA-256..."
    sha256_check "${INSTALL_SCRATCH}/elastos" "$BINARY_SHA256"
}

NEEDED_GLIBC=$(json_get "${INSTALL_SCRATCH}/release.json" "d['payload']['platforms']['${PLATFORM}']['glibc']['min_version']")
if [[ -n "$NEEDED_GLIBC" && "$STATIC_PROGRAM" == false ]]; then
    if system_has_glibc "$NEEDED_GLIBC"; then
        select_program glibc
    else
        info "This system gets the program that runs on every Linux. It cannot load connection modules."
    fi
fi
download_program

# ── Admit the verified release with the shared installation writer ──

# Directories created here are 0755 whatever the caller's umask.
(umask 022; mkdir -p "$INSTALL_DIR")

# New Runtime data is private; preserve the mode of an existing installation.
# A folder without any file is new too. Setup refuses one that others can read.
(umask 077; mkdir -p "$DATA_DIR")
if [[ -z "$(find "$DATA_DIR/" ! -type d -print -quit || echo unreadable)" ]]; then
    chmod 700 "$DATA_DIR"
fi

require_install_space "$INSTALL_DIR" "$BINARY_SIZE"
TMP_INSTALL_BIN="$(mktemp "${INSTALL_DIR}/.elastos.install.XXXXXX")"
trap 'rm -rf "$INSTALL_SCRATCH" "$TMP_INSTALL_BIN"' EXIT

# The staged executable must report the exact release version on stdout with
# empty stderr before it can write this installation.
STAGED_VERSION_STDERR_PATH="${INSTALL_SCRATCH}/elastos-version.stderr"
stage_program() {
    cp "${INSTALL_SCRATCH}/elastos" "${TMP_INSTALL_BIN}"
    chmod +x "${TMP_INSTALL_BIN}"
    STAGED_VERSION_STATUS=0
    STAGED_VERSION_OUTPUT="$("${TMP_INSTALL_BIN}" --version 2>"${STAGED_VERSION_STDERR_PATH}")" || STAGED_VERSION_STATUS=$?
    STAGED_VERSION_ERROR="$(cat "${STAGED_VERSION_STDERR_PATH}")"
}
stage_program
# One that was stopped from outside (HUP, INT, KILL, TERM) told nothing about itself, and the installation ends below.
if [[ "$PROGRAM" == glibc && ! "$STAGED_VERSION_STATUS" =~ ^(129|130|137|143)$ && ( "$STAGED_VERSION_STATUS" -ne 0 || -n "$STAGED_VERSION_ERROR"
        || "$STAGED_VERSION_OUTPUT" != "elastos ${RELEASE_VERSION}" ) ]]; then
    # The version of the C library alone does not promise that the program starts.
    warn "The program that can load connection modules does not start on this system. Installing the one that runs on every Linux."
    select_program
    download_program
    stage_program
fi
if [[ "${STAGED_VERSION_STATUS}" -ne 0 ]]; then
    die "Downloaded binary failed its version check (exit ${STAGED_VERSION_STATUS}); the current installation was preserved\n  Output: ${STAGED_VERSION_OUTPUT:-<no output>}\n  Stderr: ${STAGED_VERSION_ERROR:-<no output>}"
fi
if [[ "${STAGED_VERSION_OUTPUT}" != "elastos ${RELEASE_VERSION}" || -s "${STAGED_VERSION_STDERR_PATH}" ]]; then
    die "Downloaded binary version mismatch; the current installation was preserved\n  Expected: ${RELEASE_VERSION}\n  Got:      ${STAGED_VERSION_OUTPUT:-<no output>}\n  Stderr: ${STAGED_VERSION_ERROR:-<no output>}"
fi
ok "Checksum and version match the signed release"

# ── Carrier contact + release metadata for `elastos update` ─────────

SIGNER_DID=$(json_get "${INSTALL_SCRATCH}/release-head.json" 'd["signer_did"]')

SOURCES_PATH="${INSTALL_SCRATCH}/sources.json"
PUBLISHER_DID="${SIGNER_DID}" \
PUBLISHER_GATEWAY="${PUBLISHER_GATEWAY}" \
INSTALLED_VERSION="${RELEASE_VERSION}" \
INSTALLED_HEAD_CID="${HEAD_CID}" \
INSTALLED_CHANNEL="${RELEASE_CHANNEL}" \
INSTALLED_BINARY_PATH="${INSTALL_DIR}/elastos" \
SOURCE_CONNECT_TICKET="${SOURCE_CONNECT_TICKET}" \
PUBLISHER_NODE_ID="${PUBLISHER_NODE_ID}" \
IPNS_NAME="${IPNS_NAME}" \
SOURCES_PATH="${SOURCES_PATH}" \
python3 - <<'PY'
import json
import os
import hashlib

publisher_gw = os.environ.get("PUBLISHER_GATEWAY", "").strip()
gateways = [publisher_gw] if publisher_gw else []
raw_channel = os.environ["INSTALLED_CHANNEL"] or "stable"
channel = "".join(
    ch if ch.isalnum() or ch in "-_" else "-"
    for ch in raw_channel
) or "stable"
publisher_did = os.environ["PUBLISHER_DID"]
publisher_hash = hashlib.sha256(publisher_did.encode("utf-8")).hexdigest()[:32]
discovery_uri = f"elastos://source/{channel}/{publisher_hash}"
connect_ticket = os.environ.get("SOURCE_CONNECT_TICKET", "")
publisher_node_id = os.environ.get("PUBLISHER_NODE_ID", "")
ipns_name = os.environ.get("IPNS_NAME", "")

sources = {
    "schema": "elastos.trusted-sources/v1",
    "default_source": "default",
    "sources": [
        {
            "name": "default",
            "publisher_dids": [publisher_did],
            "channel": channel,
            "discovery_uri": discovery_uri,
            "connect_ticket": connect_ticket,
            "publisher_node_id": publisher_node_id,
            "ipns_name": ipns_name,
            "gateways": gateways,
            "install_path": os.environ["INSTALLED_BINARY_PATH"],
            "installed_version": os.environ["INSTALLED_VERSION"],
            "head_cid": os.environ["INSTALLED_HEAD_CID"],
        }
    ],
}

with open(os.environ["SOURCES_PATH"], "w", encoding="utf-8") as f:
    json.dump(sources, f, indent=2)
    f.write("\n")
PY

# The writer refuses an older release, a channel a stable or canary Home does
# not follow, a pending Home update and a concurrent writer before this
# installer stops Runtime.
INSTALL_RELEASE=("${TMP_INSTALL_BIN}" install-release --data-dir "$DATA_DIR"
    --binary "${INSTALL_DIR}/elastos" --candidate "${TMP_INSTALL_BIN}" "$SOURCES_PATH"
    "${INSTALL_SCRATCH}/release-head.json" "${INSTALL_SCRATCH}/release.json")
step 4 "Install"
"${INSTALL_RELEASE[@]}" --check || die "This installation was not changed"

info "Stopping verified Runtime processes for this installation so the new version can be installed..."
installer_runtime_control "$DATA_DIR" "${INSTALL_DIR}/elastos" true \
    || die_runtime_not_stopped "$?" "its existing files were preserved"

# One journaled transaction replaces the Runtime, trusted sources and the
# verified release pair; an interrupted run restores the previous set.
info "Installing binary to $(display_path "${INSTALL_DIR}/elastos")..."
# Record managed intent before replacing the executable. If installation
# stops here, the root stays reserved for managed setup on the next retry.
installer_mark_managed "$DATA_DIR" "$MANAGED_INSTALL" \
    || die "Cannot mark this installation as managed. Check the Runtime data directory and retry."
if [[ "${EXISTING_INSTALL:-true}" == true ]] && ! installer_is_managed "$DATA_DIR"; then
    info "Open Home again after installation to reconnect."
fi
"${INSTALL_RELEASE[@]}" || die "The previous installation was preserved"
ok "Installed ElastOS ${RELEASE_VERSION} to $(display_path "${INSTALL_DIR}/elastos")"

PRINCIPAL_ROOT_BACKUP_DIR="${DATA_DIR}/backups/principal-root-upgrade-$(date -u +%s)-$$"
info "Verifying and upgrading configured protected roots while Runtime is stopped..."
# The receipt stays in the backup directory; the terminal gets one line.
"${INSTALL_DIR}/elastos" principal-root-upgrade \
    --data-dir "${DATA_DIR}" \
    --backup-dir "${PRINCIPAL_ROOT_BACKUP_DIR}" >/dev/null \
    || die "ElastOS ${RELEASE_VERSION} is installed, but the check of your protected files did not finish, so Home may not start yet. The reason is above. Your files were not deleted. Remove the reason, then run this installer again."
ok "Protected roots are ready"
ok "Saved trusted source config to $(display_path "${DATA_DIR}/sources.json")"
ok "Saved verified release inputs for Runtime setup and updates"
add_install_dir_to_login_profile

# ── Complete installation ─────────────────────────────────────────────

finish_install
}

if [[ "${BASH_SOURCE[0]:-$0}" == "$0" ]]; then main "$@"; fi
