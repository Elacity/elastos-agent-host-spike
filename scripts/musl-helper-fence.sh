#!/usr/bin/env bash
# Start the release musl localhost, object, chain, did and wallet helpers under
# the real fence. Run this after scripts/check-release-musl.sh on the same
# target. The step fails when a helper cannot be started.
#
# cargo waits forever for a target-directory lock, and rustc has no deadline.
# Bound every cargo. A stall prints which command and which deadline, then
# exits. The host test process has a shorter bound: its launch and reap calls
# are synchronous, and a Tokio timer does not interrupt them.
#
# There is no outer timeout re-exec. The wall clock is MUSL_FENCE_LIMIT
# (99m on ARM64, 64m otherwise). Each command gets min(its cap, remaining
# wall clock). A deadline signals the command's whole session: the leader's
# process group plus every process whose session id is the leader's pid, so a
# child that called setpgid cannot survive. Output goes to a file rather than
# a pipe: a stalled rustc or build script cannot outlive cargo and hold the
# step's output open.
set -euo pipefail

# Python exits 124, like GNU `timeout`, after SIGTERM and then SIGKILL reach
# the command's whole session. The message names the command. Cargo does not
# use exit 124, so that code means the deadline fired. MUSL_FENCE_GRACE_SECS
# shortens the SIGTERM grace for the self-test only; CI uses 15.
run_bounded() {
  local limit="$1"
  local what="$2"
  shift 2
  local status=0
  python3 - "$limit" "$@" << 'PY' || status=$?
import os, signal, subprocess, sys, time
limit = sys.argv[1]
scale = {"s": 1, "m": 60, "h": 3600}
if not limit[:-1].isdigit() or limit[-1:] not in scale:
    sys.stderr.write("musl helper fence: bad deadline %s\n" % limit)
    raise SystemExit(2)
seconds = int(limit[:-1]) * scale[limit[-1]]
try:
    grace = float(os.environ.get("MUSL_FENCE_GRACE_SECS", "15"))
except ValueError:
    sys.stderr.write("musl helper fence: bad grace %s\n" % os.environ["MUSL_FENCE_GRACE_SECS"])
    raise SystemExit(2)
if grace < 0:
    sys.stderr.write("musl helper fence: bad grace %s\n" % grace)
    raise SystemExit(2)
proc = subprocess.Popen(sys.argv[2:], start_new_session=True, stdin=subprocess.DEVNULL)
# macOS ps reports sess 0, so a setpgid child cannot be found by session id
# after its parent exits. Remember descendants, and the start time, before
# signalling. Linux reads session id from /proc (field after comm: state,
# ppid, pgrp, session).
known = set()
stamps = {}

def read_proc_stat(pid_text):
    try:
        with open("/proc/%s/stat" % pid_text, "rb") as stat_file:
            data = stat_file.read()
    except OSError:
        return None
    end = data.rfind(b")")
    if end < 0:
        return None
    fields = data[end + 2:].split()
    if len(fields) < 4:
        return None
    return fields

def check_session_parser():
    if not os.path.isdir("/proc"):
        return
    fields = read_proc_stat("self")
    if fields is None:
        sys.stderr.write("musl helper fence: cannot read /proc/self/stat\n")
        raise SystemExit(2)
    try:
        sid = os.getsid(0)
    except AttributeError:
        return
    if int(fields[3]) != sid:
        sys.stderr.write(
            "musl helper fence: session field %s is not sid %s\n" % (fields[3], sid)
        )
        raise SystemExit(2)

def proc_session_pids():
    try:
        entries = os.listdir("/proc")
    except OSError:
        return None
    leader = str(proc.pid).encode()
    found = []
    for entry in entries:
        if not entry.isdigit():
            continue
        fields = read_proc_stat(entry)
        if fields is not None and fields[3] == leader:
            found.append(int(entry))
    return found

def start_stamp(pid):
    try:
        out = subprocess.check_output(
            ["ps", "-p", str(pid), "-o", "lstart="],
            stderr=subprocess.DEVNULL,
        )
    except (OSError, subprocess.CalledProcessError):
        return None
    stamp = out.strip()
    return stamp or None

def remember(pid):
    known.add(pid)
    if pid not in stamps:
        stamp = start_stamp(pid)
        if stamp is not None:
            stamps[pid] = stamp

def parent_children():
    children = {}
    try:
        out = subprocess.check_output(
            ["ps", "-ax", "-o", "pid=,ppid="],
            stderr=subprocess.DEVNULL,
        )
    except (OSError, subprocess.CalledProcessError):
        return children
    for line in out.splitlines():
        parts = line.split()
        if len(parts) < 2:
            continue
        try:
            pid = int(parts[0])
            ppid = int(parts[1])
        except ValueError:
            continue
        children.setdefault(ppid, []).append(pid)
    return children

def remembered_pids():
    remember(proc.pid)
    children = parent_children()
    stack = list(known)
    seen = set()
    while stack:
        pid = stack.pop()
        if pid in seen or pid <= 1:
            continue
        seen.add(pid)
        for child in children.get(pid, ()):
            remember(child)
            stack.append(child)
    return list(known)

def session_pids():
    found = proc_session_pids()
    if found is not None:
        return found
    return remembered_pids()

def still_same_process(pid):
    # Re-read the session. A pid recycled after the snapshot belongs to a
    # different session and must not be signalled.
    if os.path.isdir("/proc"):
        fields = read_proc_stat(str(pid))
        if fields is None:
            return False
        return fields[3] == str(proc.pid).encode()
    recorded = stamps.get(pid)
    if recorded is None:
        return True
    return start_stamp(pid) == recorded

def is_zombie(pid):
    if os.path.isdir("/proc"):
        fields = read_proc_stat(str(pid))
        return fields is not None and fields[0] == b"Z"
    try:
        out = subprocess.check_output(
            ["ps", "-p", str(pid), "-o", "state="],
            stderr=subprocess.DEVNULL,
        )
    except (OSError, subprocess.CalledProcessError):
        return False
    state = out.strip()
    return state[:1] in (b"Z", b"z")

def survivors():
    alive = []
    leader_done = proc.poll() is not None
    for pid in session_pids():
        if pid <= 1 or pid == os.getpid():
            continue
        if pid == proc.pid and leader_done:
            continue
        if not still_same_process(pid):
            continue
        if is_zombie(pid):
            continue
        try:
            os.kill(pid, 0)
        except OSError:
            continue
        alive.append(pid)
    return alive

def signal_session(sig):
    # Snapshot first. killpg makes the leader exit, and a setpgid child is
    # then reparented; macOS cannot find it by session id after that.
    pids = list(session_pids())
    try:
        os.killpg(proc.pid, sig)
    except OSError:
        pass
    me = os.getpid()
    for pid in pids:
        if pid <= 1 or pid == me:
            continue
        if not still_same_process(pid):
            continue
        try:
            os.kill(pid, sig)
        except OSError:
            pass

def settle(deadline):
    while time.monotonic() < deadline:
        if not survivors():
            return True
        time.sleep(0.05)
    return not survivors()

check_session_parser()
try:
    code = proc.wait(seconds)
except subprocess.TimeoutExpired:
    signal_session(signal.SIGTERM)
    if not settle(time.monotonic() + grace):
        signal_session(signal.SIGKILL)
        settle(time.monotonic() + 5)
    if proc.poll() is None:
        try:
            proc.wait(1)
        except subprocess.TimeoutExpired:
            pass
    raise SystemExit(124)
raise SystemExit(code)
PY
  if [[ "$status" -eq 124 ]]; then
    echo "musl helper fence: $what did not finish within $limit" >&2
    return 123
  fi
  return "$status"
}

limit_to_seconds() {
  local limit="$1"
  local value="${limit%?}"
  local unit="${limit#"$value"}"
  if [[ ! "$value" =~ ^[0-9]+$ ]]; then
    echo "musl helper fence: bad deadline $limit" >&2
    return 2
  fi
  case "$unit" in
    s) echo "$value" ;;
    m) echo $((value * 60)) ;;
    h) echo $((value * 3600)) ;;
    *)
      echo "musl helper fence: bad deadline $limit" >&2
      return 2
      ;;
  esac
}

# One timeout owns the child. The wall clock is FENCE_DEADLINE_SECS from
# SECONDS=0 at the start of the fence body. Cap is the command's own max.
run_with_budget() {
  local cap="$1"
  local what="$2"
  shift 2
  local cap_secs left use
  cap_secs="$(limit_to_seconds "$cap")" || return $?
  left=$((FENCE_DEADLINE_SECS - SECONDS))
  if (( left <= 0 )); then
    echo "musl helper fence: $what missed the ${FENCE_LIMIT} step deadline" >&2
    return 123
  fi
  use=$cap_secs
  if (( left < use )); then
    use=$left
  fi
  run_bounded "${use}s" "$what" "$@"
}

# The host test start runs under GNU `timeout` inside run_with_budget. `timeout`
# exits 124 (TERM) or 137 (KILL after --kill-after) when the start limit fires,
# and run_bounded reads 124 as the step deadline. Report the start limit as 122
# so the two deadlines stay apart. Call as: bash -c "$start_under" <secs> <cmd>...
START_TIMEOUT_STATUS=122
start_under='timeout --kill-after=20s "$0" "$@" || { s=$?; case "$s" in 124|137) exit 122 ;; esac; exit "$s"; }'

# The default wall clock (MUSL_FENCE_LIMIT overrides it). Keep it under the
# workflow step's timeout-minutes, so this script names the command that ran
# out before GitHub kills the step.
FENCE_DEFAULT_LIMIT=64m
host_compile_limit=39m
if [[ "${1:-}" == aarch64-unknown-linux-musl ]]; then
  # A cold compile exceeded 39m. The 70m cap leaves 25% spare through
  # 52m30s. The other 29m cover helpers, statistics and the bounded start.
  FENCE_DEFAULT_LIMIT=99m
  host_compile_limit=70m
fi

# A failing command inside $(...) does not stop the script under set -e.
# Return the build's own status so a timeout or a cargo error cannot fall
# through to a binary left by an earlier step.
build_one() {
  local manifest_dir="$1"
  local package="$2"
  local name="$3"
  local base="${CARGO_TARGET_DIR:-$manifest_dir/target}"
  local status=0
  local out
  out="$(mktemp)"
  (
    cd "$manifest_dir"
    run_with_budget 35m "release build of $name for $target" \
      cargo build --locked --release --target "$target" -p "$package" --bin "$name"
  ) >"$out" 2>&1 || status=$?
  # A regular file, not the runner's pipe: a rustc or build script that
  # outlives cargo cannot hold the step open after the deadline.
  cat "$out" >&2
  rm -f "$out"
  if [[ "$status" -ne 0 ]]; then
    return "$status"
  fi
  echo "$base/$target/release/$name"
}

# 123 is this fence's deadline. The runner's timeout is a non-zero cargo
# status plus GNU timeout's "timeout: sending signal" line. A zero status
# that only mentions that line is a passing run.
host_test_result() {
  local status="$1"
  local log="$2"
  local limit="$3"
  local target_name="$4"
  if [[ "$status" -eq 123 ]]; then
    return 123
  fi
  if [[ "$status" -ne 0 ]] && grep -q "timeout: sending signal" "$log"; then
    echo "musl helper fence: $target_name test timed out after $limit" >&2
    return 124
  fi
  if [[ "$status" -ne 0 ]]; then
    return "$status"
  fi
  grep -q "musl helper fence: started" "$log"
}

# SECONDS counts whole seconds of the wall clock. A one-second budget that starts just before
# the next tick is used up at once, and the check then reads "missed" for "did not finish".
at_second_start() {
  local tick=$SECONDS
  while [[ "$SECONDS" -eq "$tick" ]]; do sleep 0.01; done
}

if [[ "${1:-}" == "--self-test" ]]; then
  # Bash 3.2 rejects a negative substring offset. The removal form is what
  # both that bash and a current bash accept.
  parser="$(awk '/^limit_to_seconds\(\)/,/^}/' "$0")"
  # A pipe into grep -q exits early. Under pipefail that fails the self-test
  # when the function is clean. Match the text in the shell instead.
  case "$parser" in
    *': -'*)
      echo "musl helper fence: self-test limit parser uses a negative substring" >&2
      exit 1
      ;;
  esac
  # The default outside ARM64 stays a minute under the 65m step.
  got="$(limit_to_seconds "$FENCE_DEFAULT_LIMIT")" || exit 1
  if [[ "$got" -ne 3840 ]]; then
    echo "musl helper fence: self-test default ${FENCE_DEFAULT_LIMIT} was ${got}s, not 3840s" >&2
    exit 1
  fi
  got="$(limit_to_seconds 180s)" || exit 1
  if [[ "$got" -ne 180 ]]; then
    echo "musl helper fence: self-test 180s was ${got}s" >&2
    exit 1
  fi
  got="$(limit_to_seconds 2h)" || exit 1
  if [[ "$got" -ne 7200 ]]; then
    echo "musl helper fence: self-test 2h was ${got}s" >&2
    exit 1
  fi
  log="$(mktemp)"
  if limit_to_seconds 39 >"$log" 2>&1; then
    echo "musl helper fence: self-test accepted a deadline with no unit" >&2
    cat "$log" >&2
    rm -f "$log"
    exit 1
  fi
  if ! grep -q "musl helper fence: bad deadline 39" "$log"; then
    echo "musl helper fence: self-test hid a bad deadline" >&2
    cat "$log" >&2
    rm -f "$log"
    exit 1
  fi
  rm -f "$log"
  FENCE_LIMIT=5s
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  SECONDS=0
  if ! run_with_budget 5s "self-test true" true; then
    echo "musl helper fence: self-test failed on a command that finishes" >&2
    exit 1
  fi
  log="$(mktemp)"
  status=0
  FENCE_LIMIT=1s
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  at_second_start
  SECONDS=0
  run_with_budget 30s "self-test sleep" sleep 30 >"$log" 2>&1 || status=$?
  if [[ "$status" -ne 123 ]] ||
    ! grep -q "musl helper fence: self-test sleep did not finish within 1s" "$log"; then
    echo "musl helper fence: self-test failed (status $status)" >&2
    cat "$log" >&2
    rm -f "$log"
    exit 1
  fi
  rm -f "$log"
  # Remaining budget must shrink: with 1s already spent of a 2s wall, a long
  # sleep is killed by the leftover second, not by its 30s cap. SECONDS is set
  # directly so the check does not depend on sleep wall-clock jitter.
  log="$(mktemp)"
  status=0
  FENCE_LIMIT=2s
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  at_second_start
  SECONDS=1
  run_with_budget 30s "self-test remaining" sleep 30 >"$log" 2>&1 || status=$?
  if [[ "$status" -ne 123 ]] ||
    ! grep -q "musl helper fence: self-test remaining did not finish within 1s" "$log"; then
    echo "musl helper fence: self-test remaining-budget failed (status $status)" >&2
    cat "$log" >&2
    rm -f "$log"
    exit 1
  fi
  rm -f "$log"
  # A deadline kills the whole session. A child that outlives its parent must
  # not keep the step open: `wait` holds the shell alive, and both it and the
  # sleep share the session, so one group kill ends both.
  log="$(mktemp)"
  status=0
  FENCE_LIMIT=1s
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  at_second_start
  SECONDS=0
  run_with_budget 30s "self-test group" bash -c 'sleep 30 & wait' >"$log" 2>&1 || status=$?
  elapsed=$SECONDS
  if [[ "$status" -ne 123 ]] || [[ "$elapsed" -ge 10 ]]; then
    echo "musl helper fence: self-test group failed (status $status elapsed ${elapsed}s)" >&2
    cat "$log" >&2
    rm -f "$log"
    exit 1
  fi
  rm -f "$log"
  # The leader exits on SIGTERM. One child ignores SIGTERM in the leader's
  # group; one calls setpgid and ignores SIGTERM. Both must be dead when the
  # deadline returns. A kill of the leader's group alone leaves them alive.
  survivor_dir="$(mktemp -d)"
  cat > "$survivor_dir/child.py" << 'PY'
import os, signal, sys, time
root = sys.argv[1]
signal.signal(signal.SIGTERM, lambda *_args: os._exit(0))
pids = []
for kind in ("ignore", "setpgid"):
    pid = os.fork()
    if pid == 0:
        if kind == "setpgid":
            os.setpgid(0, 0)
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        ready = open(os.path.join(root, kind + ".ready"), "w")
        ready.write("1\n")
        ready.close()
        time.sleep(120)
        os._exit(0)
    pids.append(pid)
for kind in ("ignore", "setpgid"):
    ready = os.path.join(root, kind + ".ready")
    deadline = time.time() + 2
    while not os.path.exists(ready):
        if time.time() > deadline:
            os._exit(1)
        time.sleep(0.01)
listed = open(os.path.join(root, "pids"), "w")
for pid in pids:
    listed.write("%s\n" % pid)
listed.close()
while True:
    time.sleep(120)
PY
  log="$(mktemp)"
  status=0
  FENCE_LIMIT=2s
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  at_second_start
  SECONDS=0
  export MUSL_FENCE_GRACE_SECS=1
  run_with_budget 30s "self-test survivors" \
    python3 "$survivor_dir/child.py" "$survivor_dir" >"$log" 2>&1 || status=$?
  unset MUSL_FENCE_GRACE_SECS
  elapsed=$SECONDS
  alive=1
  rounds=0
  while [[ "$rounds" -lt 10 ]]; do
    alive=0
    if [[ -f "$survivor_dir/pids" ]]; then
      while IFS= read -r pid; do
        # A zombie is dead for this check. macOS keeps `kill -0` true until
        # the reaper collects it, which is not this fence's process.
        state="$(ps -p "$pid" -o state= 2>/dev/null | tr -d '[:space:]' || true)"
        if [[ -n "$pid" && "$state" != Z* ]] && kill -0 "$pid" 2>/dev/null; then
          alive=1
        fi
      done < "$survivor_dir/pids"
    else
      alive=1
    fi
    if [[ "$alive" -eq 0 ]]; then
      break
    fi
    rounds=$((rounds + 1))
    sleep 0.2
  done
  count=0
  if [[ -f "$survivor_dir/pids" ]]; then
    while IFS= read -r pid; do
      if [[ -n "$pid" ]]; then
        count=$((count + 1))
        kill -9 "$pid" 2>/dev/null || true
      fi
    done < "$survivor_dir/pids"
  fi
  if [[ "$status" -ne 123 || "$alive" -ne 0 || "$count" -ne 2 || "$elapsed" -ge 20 ]]; then
    echo "musl helper fence: self-test survivors failed (status $status alive $alive count $count elapsed ${elapsed}s)" >&2
    cat "$log" >&2
    rm -rf "$survivor_dir"
    rm -f "$log"
    exit 1
  fi
  rm -rf "$survivor_dir"
  rm -f "$log"
  # A cargo that exits must fail the build capture. The sleep case above does
  # not cover that path.
  fail_dir="$(mktemp -d)"
  printf '%s\n' '#!/bin/sh' 'exit 9' > "$fail_dir/cargo"
  chmod +x "$fail_dir/cargo"
  target="self-test"
  FENCE_LIMIT=35m
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  SECONDS=0
  status=0
  out="$(PATH="$fail_dir:$PATH" build_one "$fail_dir" pkg name)" || status=$?
  rm -rf "$fail_dir"
  if [[ "$status" -ne 9 ]]; then
    echo "musl helper fence: self-test swallowed a failed build (status $status out $out)" >&2
    exit 1
  fi
  # build_one must not leave cargo's stdout on the caller's stderr. A child
  # that calls setsid survives the session kill; if it inherited the pipe, the
  # reader never sees EOF while that child is alive.
  hold_dir="$(mktemp -d)"
  cat > "$hold_dir/hold.py" << 'PY'
import os, signal, sys, time
pidfile = sys.argv[1]
child = os.fork()
if child == 0:
    os.setsid()
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    handle = open(pidfile, "w")
    handle.write("%s\n" % os.getpid())
    handle.close()
    while True:
        for fd in (1, 2):
            try:
                os.write(fd, b"x\n")
            except OSError:
                pass
        time.sleep(0.05)
deadline = time.time() + 2
while time.time() < deadline:
    if os.path.isfile(pidfile) and os.path.getsize(pidfile) > 0:
        os._exit(0)
    time.sleep(0.01)
os._exit(1)
PY
  cat > "$hold_dir/cargo" << EOF
#!/bin/sh
exec python3 "$hold_dir/hold.py" "$hold_dir/writer"
EOF
  chmod +x "$hold_dir/cargo"
  mkfifo "$hold_dir/err"
  (
    cat "$hold_dir/err" >/dev/null
    echo closed > "$hold_dir/closed"
  ) &
  reader=$!
  status=0
  FENCE_LIMIT=35m
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  SECONDS=0
  out="$(PATH="$hold_dir:$PATH" build_one "$hold_dir" pkg name 2>"$hold_dir/err")" || status=$?
  closed=0
  rounds=0
  while [[ "$rounds" -lt 10 ]]; do
    if [[ -f "$hold_dir/closed" ]]; then
      closed=1
      break
    fi
    rounds=$((rounds + 1))
    sleep 0.2
  done
  writer=""
  if [[ -f "$hold_dir/writer" ]]; then
    writer="$(tr -d '[:space:]' < "$hold_dir/writer")"
  fi
  if [[ -n "$writer" ]]; then
    kill -9 "$writer" 2>/dev/null || true
  fi
  if [[ "$closed" -ne 1 ]]; then
    kill "$reader" 2>/dev/null || true
  fi
  wait "$reader" 2>/dev/null || true
  if [[ "$status" -ne 0 || "$closed" -ne 1 ]]; then
    echo "musl helper fence: self-test build output stayed on the caller pipe (status $status closed $closed)" >&2
    rm -rf "$hold_dir"
    exit 1
  fi
  rm -rf "$hold_dir"
  log="$(mktemp)"
  printf '%s\n' "timeout: sending signal" "musl helper fence: started" > "$log"
  status=0
  host_test_result 0 "$log" 180s self-test || status=$?
  if [[ "$status" -ne 0 ]]; then
    echo "musl helper fence: self-test treated a passing log as a runner timeout (status $status)" >&2
    rm -f "$log"
    exit 1
  fi
  note="$(mktemp)"
  status=0
  host_test_result 101 "$log" 180s self-test >"$note" 2>&1 || status=$?
  if [[ "$status" -ne 124 ]] ||
    ! grep -q "musl helper fence: self-test test timed out after 180s" "$note"; then
    echo "musl helper fence: self-test missed a runner timeout (status $status)" >&2
    cat "$note" >&2
    rm -f "$log" "$note"
    exit 1
  fi
  rm -f "$note"
  printf '%s\n' "boom" > "$log"
  status=0
  host_test_result 9 "$log" 180s self-test || status=$?
  if [[ "$status" -ne 9 ]]; then
    echo "musl helper fence: self-test changed a cargo failure (status $status)" >&2
    rm -f "$log"
    exit 1
  fi
  # The start limit is not the step deadline: a `timeout` that fires (124, or
  # 137 after --kill-after) is reported as 122, without the budget message.
  shims="$(mktemp -d)"
  printf '#!/bin/sh\nexit "$START_STATUS"\n' > "$shims/timeout"
  chmod 755 "$shims/timeout"
  FENCE_LIMIT=30s
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  for pair in 124:122 137:122 0:0 7:7; do
    status=0
    SECONDS=0
    START_STATUS="${pair%%:*}" PATH="$shims:$PATH" \
      run_with_budget 30s "self-test start" bash -c "$start_under" 600 true >"$log" 2>&1 || status=$?
    if [[ "$status" -ne "${pair#*:}" ]] || grep -q "did not finish within" "$log"; then
      echo "musl helper fence: self-test start limit $pair gave status $status" >&2
      cat "$log" >&2
      rm -rf "$shims" "$log"
      exit 1
    fi
  done
  rm -rf "$shims"
  rm -f "$log"
  exit 0
fi

# The self-test may export a shorter grace. The real fence keeps 15 seconds.
unset MUSL_FENCE_GRACE_SECS

target="${1:?usage: musl-helper-fence.sh <target>}"
root="$(cd "$(dirname "$0")/.." && pwd)"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"

# Under the workflow step timeout, so this message is printed before GitHub
# kills the step. Both defaults leave a minute for session cleanup.
FENCE_LIMIT="${MUSL_FENCE_LIMIT:-$FENCE_DEFAULT_LIMIT}"
FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
SECONDS=0

localhost="$(build_one "$root/elastos" localhost-provider localhost-provider)" || exit $?
object="$(build_one "$root/capsules/object-provider" object-provider object-provider)" || exit $?
chain="$(build_one "$root/capsules/chain-provider" chain-provider chain-provider)" || exit $?
did="$(build_one "$root/capsules/did-provider" did-provider did-provider)" || exit $?
wallet="$(build_one "$root/capsules/wallet-provider" wallet-provider wallet-provider)" || exit $?

for binary in "$localhost" "$object" "$chain" "$did" "$wallet"; do
  if [ ! -f "$binary" ]; then
    echo "musl helper fence: missing $binary" >&2
    exit 1
  fi
done

# Compile under the remaining wall clock, then bound the start. `send_raw`
# waits forever when a helper never answers. Nested deadlines, inner first:
# the host-test runner is 180s with --kill-after=5s; the start timeout is
# 600s with --kill-after=20s inside the 39m start command cap.
# Compile / script / step / job: ARM64 70/99/100/140m, x86 39/64/65/90m.
# `timeout` signals the cargo process group, and a deadline here also kills
# the command's whole session, so a wedged test cannot outlive this bound.
log="$(mktemp)"
stats=""
stats_err=""
trap 'rm -f "$log" "$stats" "$stats_err"' EXIT
if [[ "${RUSTC_WRAPPER:-}" == sccache ]]; then
  stats="$(mktemp)" || stats=""
  stats_err="$(mktemp)" || stats_err=""
fi
limit=180s
status=0
(
  set -euo pipefail
  cd "$root/elastos"
  export ELASTOS_MUSL_HELPER_FENCE=1 ELASTOS_MUSL_LOCALHOST="$localhost"
  export ELASTOS_MUSL_OBJECT="$object" ELASTOS_MUSL_CHAIN="$chain"
  export ELASTOS_MUSL_DID="$did" ELASTOS_MUSL_WALLET="$wallet"
  # Cargo builds the host test here. The runner bounds only the test process,
  # including synchronous launch and reap calls a Tokio timer cannot interrupt.
  host="$(rustc -vV | awk '/^host: / {print $2}' | tr '[:lower:]-' '[:upper:]_')"
  export "CARGO_TARGET_${host:?missing Rust host}_RUNNER=timeout --verbose --kill-after=5s $limit"
  # The test profile inherits opt-level 1 for dependencies from profile.dev.
  # On ARM64, skip that work even on a cache miss. Both host calls need
  # identical options so the bounded start reuses the just-built test.
  set --
  if [[ "$target" == aarch64-unknown-linux-musl ]]; then
    set -- --config 'profile.test.package."*".opt-level=0'
  fi
  echo "musl helper fence: building host test ($limit execution limit, fence budget $FENCE_LIMIT)"
  # The caller captures this subshell's status with ||, so errexit is inactive.
  compile_started=$SECONDS
  compile_status=0
  run_with_budget "$host_compile_limit" "host test compile for $target" \
    cargo test --locked -p elastos-server --lib "$@" --no-run || compile_status=$?
  elapsed=$((SECONDS - compile_started))
  # Keep query diagnostics out of the runner timeout parser and keep
  # both streams on regular files so a child cannot hold the step open.
  rate=""
  if [[ -n "$stats" && -n "$stats_err" ]] &&
    run_with_budget 5s "Rust cache statistics" sccache --show-stats >"$stats" 2>"$stats_err"; then
    rate="$(awk '/^Cache hits rate \(Rust\) +[0-9]+[.][0-9]+ +%$/ && $5 <= 100 {print $5 "%"; exit}' "$stats")"
  fi
  echo "musl helper fence: host test compile took ${elapsed}s (status $compile_status) job Rust cache hit rate ${rate:-unavailable}"
  if (( compile_status != 0 )); then
    exit "$compile_status"
  fi
  echo "musl helper fence: bounding the start at 600s" >&2
  run_with_budget 39m "host test compile and run for $target" \
    bash -c "$start_under" 600 \
    cargo test --locked -p elastos-server --lib "$@" -- --exact --nocapture confine_helper_tests::musl_release_helpers_start_under_the_fence
) >"$log" 2>&1 || status=$?
if [[ -s "$stats_err" ]]; then cat "$stats_err" >&2 || true; fi
# A regular file, not a pipe: a rustc or helper left behind by a killed cargo
# cannot hold this step open after its deadline. Show what was written.
cat "$log"
if [ "$status" -eq "$START_TIMEOUT_STATUS" ]; then
  echo "musl helper fence: the start exceeded 600s and was killed" >&2
fi
host_test_result "$status" "$log" "$limit" "$target"
