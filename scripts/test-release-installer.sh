# What the installer of a test release does beside scripts/install.sh. scripts/test-release.py writes these
# functions into its copy of the installer; the installer of the official release stays as it is.
# shellcheck shell=bash

test_release_notice() {
    echo ""
    echo "  This is a TEST version of ElastOS from Elacity. It is not the official release."
    echo "  Keep nothing in this Home that you have nowhere else."
    echo "  __LEFT_OUT__"
    echo ""
}

# A Home belongs to the publisher that it was installed from. A test version neither takes over nor removes a Home
# of somebody else, its program or the data that it left: not of the official publisher, and not of one that cannot
# be read. Every mode asks this before it changes anything, and again when nobody else can write here any more. No
# option names another publisher. sources.json is the only record: it comes first and goes last. While the program that
# it names is there, this Home is changed only together with it. A new Home that was stopped while it wrote its record
# has sources.json.part and no other file: that is nobody's Home yet. Nor is the empty lock file of a removal.
test_release_refuse_other_home() {
    local data_dir="$1" binary="$2" record="$1/sources.json" publisher program files
    publisher="$(json_get "$record" '" ".join(d["sources"][0]["publisher_dids"])' 2>/dev/null || true)"
    program="$(json_get "$record" 'd["sources"][0]["install_path"]' 2>/dev/null || true)"
    if [[ ! -e "$binary" && ! -L "$binary" ]]; then
        if [[ "$publisher" == "__MAINTAINER_DID__" ]]; then
            [[ -e "$program" ]] || return 0
            program="$(display_path "$(dirname -- "$program")")"
            die_exact "This test Home was installed in ${program}. Nothing was changed. Run the command again with that place: write --install-dir ${program} after \"bash -s --\"."
        fi
        [[ -e "$data_dir" || -L "$data_dir" ]] || return 0
        files="$(find "$data_dir/" ! -type d ! -name .elastos.install.lock ! -name sources.json.part \
            ! \( -type f -path '*/update-controller/owner-action.lock' -size 0 \))" && [[ -z "$files" ]] && return 0
    elif [[ "$publisher" == "__MAINTAINER_DID__" && "$program" -ef "$binary" ]]; then
        return 0
    fi
    die "This account has an ElastOS Home, or files of one in $(display_path "$data_dir"), that is not known to be this test Home. Nothing was changed. To remove it, use the installer that it came from. To try the test version, use another account on this computer, or another computer."
}

# One install or removal of a test Home at a time in this account, from before its first look until Home is set up.
# Each step has the lock of all installers, but not the time between two steps: a removal in another window took away
# there what the next step needs. The system lets go when this run ends, also when it is stopped.
test_release_take_turn() {
    local why
    exec 9<"$HOME" || die "Your home folder cannot be read. Nothing was changed."
    why="$(python3 -c '
import fcntl, sys
try:
    fcntl.flock(9, fcntl.LOCK_EX | fcntl.LOCK_NB)
except BlockingIOError:
    sys.exit("Another install or removal is running in this account. Wait until it has ended")
except OSError as error:
    sys.exit(f"It cannot be seen whether another install is running ({error}). Repair that")
' 2>&1)" || die "${why}, then run the command again. Nothing was changed."
}

# Room for everything, before the first download. What lies on one disk counts together: the download, the parts that
# are kept and unpacked, and the program beside the one that it replaces.
test_release_require_space() {
    local parts places=() disks=() bytes=() place sum i j
    parts="$(printf '%s\n' "__HOME_PARTS_SIZES__" | awk -v here="$PLATFORM" '$1 == here { print $2 }')"
    [[ -n "$parts" ]] || die "No release available for platform: ${PLATFORM}"
    for place in "$INSTALL_SCRATCH" "$DATA_DIR" "$INSTALL_DIR"; do
        while [[ ! -e "$place" && "$place" != / ]]; do place="$(dirname -- "$place")"; done
        places+=("$place")
        disks+=("$(df -Pk "$place" | awk 'NR == 2 { $1 = $2 = $3 = $4 = $5 = ""; print }')")
    done
    bytes=("$((parts + BINARY_SIZE))" "$((parts * 3))" "$((BINARY_SIZE * 2))")
    for i in 0 1 2; do
        sum=0
        for j in 0 1 2; do
            [[ "${disks[i]}" != "${disks[j]}" ]] || sum=$((sum + bytes[j]))
        done
        ( require_install_space "${places[i]}" "$sum" ) && continue
        # Apple's mktemp has a place of its own, whatever TMPDIR says.
        [[ "$i" != 0 || "${disks[0]}" == "${disks[1]}" || "$(uname -s)" != Linux ]] \
            || die_exact "That is the room for the download, in $(display_path "${places[0]}"). Nothing was downloaded or changed. To download to another disk, write TMPDIR=FOLDER before \"bash\"."
        die_exact "That is the room on the disk of $(display_path "${places[i]}"). Nothing was downloaded or changed. Make room, then run the command again."
    done
}

# The command that brings this Home its next version, also when it has a place of its own.
test_release_command() {
    printf 'curl -fsSL %s/install.sh | bash' "$PG"
    [[ "$INSTALL_DIR" == "${HOME}/.local/bin" ]] || printf ' -s -- --install-dir %q' "$INSTALL_DIR"
}

# The parts of Home for this computer, in one file: all that the signed release names for this computer, and nothing
# else. They are checked beside the Home. Their list goes where the installation check looks for it. Setup checks each
# part again.
test_release_fetch_parts() {
    local file="${INSTALL_SCRATCH}/home-parts.tar" flags=(-fL)
    step 4 "Download the parts of Home"
    if [[ -t 2 ]]; then flags+=(--progress-bar); else flags+=(-sS); fi
    fetch_url "${flags[@]}" \
        --retry "${BINARY_DOWNLOAD_RETRY_COUNT}" \
        --retry-all-errors \
        --retry-delay "${BINARY_DOWNLOAD_RETRY_DELAY}" \
        --connect-timeout "${BINARY_DOWNLOAD_CONNECT_TIMEOUT}" \
        --speed-limit "${BINARY_DOWNLOAD_SPEED_LIMIT}" \
        --speed-time "${BINARY_DOWNLOAD_SPEED_TIME}" \
        -o "$file" "${PG}/home-parts-${PLATFORM}.tar" \
        || die "Failed to download the parts of Home. This installation was not changed; run the command again."
    require_install_space "$DATA_DIR" "$(( $(wc -c < "$file") * 3 ))"
    python3 - "$file" "${INSTALL_SCRATCH}/release.json" "$PLATFORM" "$INSTALL_SCRATCH" <<'PY_PARTS' \
        || die "The parts of Home differ from the signed release. This installation was not changed; run the command again."
import hashlib
import json
import os
import re
import sys
import tarfile

LIST_LIMIT = 4 << 20


def check(archive, release, platform, scratch):
    def signed(member, size, digest, path=os.devnull):
        if member is None or not member.isreg() or member.size != size:
            raise ValueError("a part is no file of the signed size")
        source, seen = archive.extractfile(member), hashlib.sha256()
        with open(path, "wb") as output:
            for chunk in iter(lambda: source.read(1 << 20), b""):
                seen.update(chunk)
                output.write(chunk)
        if seen.hexdigest() != digest:
            raise ValueError("a part has other bytes than the signed ones")

    with open(release, encoding="utf-8") as source:
        listed = json.load(source)["payload"]["platforms"][platform]["components"]
    first = archive.next()
    if first is None or first.name != "components.json" or not 0 < listed["size"] <= LIST_LIMIT:
        raise ValueError("the list of parts is missing")
    folder = os.path.join(scratch, "capsules", ".archives")
    os.makedirs(folder)
    path = os.path.join(folder, listed["sha256"])
    signed(first, listed["size"], listed["sha256"], path)
    with open(path, encoding="utf-8") as source:
        components = json.load(source)["external"]
    wanted, (machine, system) = {}, platform.split("-")
    here = system + "-" + {"x86_64": "amd64", "aarch64": "arm64"}[machine]
    for component in components.values():
        for entry in (component, component.get("capsule_metadata") or {}):
            for name in (here, "*"):
                row = entry.get("platforms", {}).get(name) or {}
                if row.get("release_path"):
                    wanted[re.fullmatch(r"sha256:([0-9a-f]{64})", row["checksum"])[1]] = row["size"]
    for member in iter(archive.next, None):
        if member.name not in wanted:
            raise ValueError("the signed release names no part " + repr(member.name)[:80])
        signed(member, wanted.pop(member.name), member.name)
    if wanted:
        raise ValueError(f"{len(wanted)} parts of the signed release did not arrive")


try:
    with tarfile.open(sys.argv[1], "r|") as parts:
        check(parts, *sys.argv[2:])
except (OSError, ValueError, KeyError, TypeError, AttributeError, tarfile.TarError) as error:
    print("  " + str(error), file=sys.stderr)
    sys.exit(1)
PY_PARTS
    ok "All parts match the signed release"
}

# The first step that writes into the Home: everything is checked by now, and the Runtime is stopped. Under the lock of
# all installers it puts the parts where Home keeps those of its release. When it cannot finish, it takes back what it added.
test_release_place_parts() {
    export -f test_release_refuse_other_home json_get die die_exact display_path
    python3 - "$INSTALL_SCRATCH" "$DATA_DIR" "${INSTALL_DIR}/elastos" "$SOURCES_PATH" <<'PY_PLACE' \
        || die "ElastOS ${RELEASE_VERSION} was not installed. Your files and the version that was here are as they were; run the command again."
import fcntl
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile


def place(scratch, data, program, sources):
    home = os.path.realpath(os.path.dirname(program))
    lock = os.open(os.path.join(home, ".elastos.install.lock"), os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        raise OSError("another install or update is running") from None
    if os.path.lexists(os.path.join(home, ".elastos.update-journal.json")):
        raise OSError("another install or update was interrupted")
    if subprocess.run(["bash", "-c", 'test_release_refuse_other_home "$1" "$2"', "whose", data, program], check=False).returncode:
        raise OSError("this Home changed during the download")
    folder, added = data, []

    def keep(source, path):
        if not os.path.lexists(path):
            added.append(path)
        added.append(path + ".part")
        with os.fdopen(os.open(added[-1], os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600), "wb") as output:
            shutil.copyfileobj(source, output, 1 << 20)
            output.flush()
            os.fsync(output.fileno())
        os.replace(added[-1], path)
        added.pop()

    def keep_record():
        # Without a program here, no version is installed yet. The record names the place where the program will be.
        if not os.path.lexists(program):
            with open(sources, encoding="utf-8") as source:
                record = json.load(source)
            record["sources"][0]["installed_version"] = ""
            keep(io.BytesIO(json.dumps(record).encode()), os.path.join(data, "sources.json"))

    try:
        for name in ("capsules", ".archives"):
            folder = os.path.join(folder, name)
            if os.path.islink(folder):
                raise OSError("the folder of the parts is a link")
            os.makedirs(folder, mode=0o700, exist_ok=True)
        # A new Home has its record before anything else. One that stays from before changes last.
        new = not os.path.lexists(os.path.join(data, "sources.json"))
        if new:
            keep_record()
        listed = os.listdir(os.path.join(scratch, "capsules", ".archives"))
        with tarfile.open(os.path.join(scratch, "home-parts.tar"), "r:") as parts:
            for part in parts:
                name = listed[0] if part.name == "components.json" else part.name
                keep(parts.extractfile(part), os.path.join(folder, name))
        if not new:
            keep_record()
    except BaseException:
        for path in reversed(added):
            if os.path.lexists(path):
                os.unlink(path)
        raise


try:
    place(*sys.argv[1:])
except (OSError, ValueError, tarfile.TarError) as error:
    print("  " + str(error), file=sys.stderr)
    sys.exit(1)
PY_PLACE
    rm -f "${INSTALL_SCRATCH}/home-parts.tar"
}
