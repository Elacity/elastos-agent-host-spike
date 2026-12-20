#!/usr/bin/env python3
"""Live memory samples for an installed Home, checked against one budget file."""
import ctypes
import hashlib
import json
import os
import re
import stat
import subprocess
import sys
from pathlib import Path

MIB = 1024 * 1024
RUSAGE_INFO_V4 = 4
RUSAGE_V4_BYTES = 296
PHYS_FOOTPRINT_OFFSET = 72
MAX_BINARY_BYTES = 2 * 1024 * 1024 * 1024
MAX_PROVENANCE_BYTES = 256 * 1024
MAX_BUDGET_BYTES = 64 * 1024
MAX_MANIFEST_BYTES = 16 * 1024 * 1024
MAX_PROC_BYTES = 1024 * 1024
BINARY_CHUNK = 1024 * 1024
PROVENANCE_SCHEMA = "elastos.source-home.build-provenance/v1"
INSTALL_SCHEMA = "elastos.source-home.installation-receipt/v1"
INSTALL_KEYS = frozenset({
    "schema",
    "source",
    "runtime",
    "components_sha256",
    "source_home_capsule_metadata_receipt_sha256",
    "platform",
    "installation_time_utc",
})
INSTALL_SOURCE_KEYS = frozenset({"commit", "tree", "clean"})
INSTALL_RUNTIME_KEYS = frozenset({"built_sha256", "installed_sha256", "parity"})
PROVENANCE_TOP_KEYS = frozenset({"schema", "binaries"})
PROVENANCE_ENTRY_KEYS = frozenset({
    "sha256", "cargo_profile", "release_settings", "profile_overrides"})
SHA256_RE = re.compile(r"sha256:[0-9a-f]{64}")
CANDIDATE_RE = re.compile(r"^[0-9a-f]{40,64}$")
ROLE = re.compile(r"[a-z0-9_]{1,32}")
PLATFORM = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")
SAFE_BINARY_NAME = re.compile(r"[a-z0-9]+(?:-[a-z0-9]+)*")
PUBLIC_FIXED_ROLES = frozenset({"runtime", "guard", "other"})
PUBLIC_FAILURE_GENERIC = "idle memory journey failed"
PUBLIC_FAILURE_EXACT = frozenset({
    PUBLIC_FAILURE_GENERIC,
    "Mac timing series requires three fresh journeys",
    "build provenance receipt is invalid",
    "build provenance receipt is missing",
    "build provenance receipt is not a regular file",
    "build provenance receipt is unreadable",
    "cgroup memory sample is unexpected",
    "cgroup memory sample is unreadable",
    "component manifest is unreadable",
    "finite installed journey requires Linux pidfds",
    "finite journey kernel limits differ",
    "finite journey process census differs",
    "the browser process could not be checked",
    "performance budget file is unreadable",
    "fixture signing failed",
    "idle memory cgroup census is unreadable",
    "idle memory cgroup isolation failed",
    "idle memory evidence path is a directory",
    "idle memory journey candidate is unreadable",
    "idle memory journey did not stop cleanly",
    "idle memory journey is unavailable on this operating system",
    "idle memory journey is unavailable on this platform",
    "idle memory journey lost its process accounting",
    "idle memory journey needs an installed Home",
    "idle memory journey requires a fresh Home",
    "idle memory sample is incomplete",
    "idle memory sample is not a byte count",
    "idle memory sample names no binary",
    "idle memory sample names no candidate",
    "idle memory sample names no platform",
    "installation receipt conflicts with build provenance",
    "installation receipt conflicts with release build provenance",
    "installation receipt does not match this candidate",
    "installation receipt is not a regular file",
    "installation receipt is unreadable",
    "installation receipt names no binary",
    "installation receipt names no platform",
    "installed Home component has no release check",
    "installed Home component holds a link",
    "installed Home component is missing",
    "installed Home component is unreadable",
    "installed Home did not become healthy",
    "installed Home health deadline",
    "installed Home holds an unclassified binary",
    "installed binary does not match its receipt",
    "installed binary is not a regular file",
    "installed binary is unreadable",
    "installed component manifest has no Home profile",
    "installed component manifest is invalid",
    "installed component manifest is unreadable",
    "installed journey requires a 2 GiB free disk reserve",
    "installed release binary is missing",
    "owned process list disagrees with the Home cgroup",
    "owned process list is empty",
    "owned process list is missing the runtime",
    "owned process memory sample is missing",
    "passkey registration failed",
    "performance budget does not match this candidate",
    "performance budget file is unreadable",
    "performance budget has no home idle memory limit",
    "performance budget is unreadable",
    "physical footprint sample failed",
    "physical footprint sample is empty",
    "physical footprint sample is truncated",
    "physical footprint sample is unavailable",
    "process census is unreadable",
    "process identity is unreadable",
    "process memory map is unreadable",
    "process memory sample has no proportional total",
    "process memory sample has no resident total",
    "process memory sample is missing",
    "process memory sample is unavailable",
    "process memory status is unreadable",
    "resident memory sample failed",
    "resident memory sample is empty",
    "the browser process could not be checked",
    "the browser process is still running",
})
PUBLIC_FAILURE_PATTERNS = (
    re.compile(r"[A-Za-z0-9 ._-]+ repeats a key"),
    re.compile(r"[A-Za-z0-9 ._-]+ is unreadable"),
    re.compile(r"installed provider is missing: [a-z0-9, -]+"),
    re.compile(r"installed provider did not start: [a-z0-9, -]+"),
    re.compile(r"installed Home component is missing: [a-z0-9, -]+"),
    re.compile(r"installed Home component has no release check: [a-z0-9-]+"),
    re.compile(r"installed Home component holds a link: [a-z0-9-]+"),
    re.compile(r"installed release binary is missing: [a-z0-9, ./_-]+"),
    re.compile(
        r"installed binary(?: [A-Za-z0-9._/-]+)? "
        r"(?:does not match its receipt|does not match its build provenance|"
        r"has no build provenance|is a debug build|is not a release build|"
        r"did not use shipped release settings)"),
    re.compile(r"idle memory is over the [0-9]+ MiB home budget"),
    re.compile(
        r"installation receipt platform [a-z0-9-]+ does not match host [a-z0-9-]+"),
    re.compile(
        r"installed Home did not become healthy \((?:exit -?[0-9]+|signal [0-9]+)\)"),
    re.compile(r"finite journey [a-z0-9][a-z0-9 ,'-]{0,80}"),
)
_LIB = None


def public_failure_text(sentence):
    """Return a publishable sentence. Paths and unknown text become the generic cause."""
    if not isinstance(sentence, str):
        return PUBLIC_FAILURE_GENERIC
    text = sentence.strip()
    if not text or "/" in text or "\\" in text or ".." in text:
        return PUBLIC_FAILURE_GENERIC
    if text in PUBLIC_FAILURE_EXACT:
        return text
    if any(pattern.fullmatch(text) for pattern in PUBLIC_FAILURE_PATTERNS):
        return text
    return PUBLIC_FAILURE_GENERIC


def canonical_start(value):
    """Collapse ps lstart padding so census and sampler share one Darwin identity."""
    if not isinstance(value, str) or not value.strip():
        raise MeasurementError("owned process memory sample is missing")
    return " ".join(value.split())


def canonical_pid_identity(uid, start, start_ticks=None, platform=None):
    """Linux identity is (uid, start ticks). Darwin identity is (uid, canonical lstart)."""
    host = sys.platform if platform is None else platform
    if type(uid) is not int or uid < 0:
        raise MeasurementError("owned process memory sample is missing")
    if host == "linux" or (isinstance(host, str) and host.startswith("linux")):
        if type(start_ticks) is not int or start_ticks < 0:
            raise MeasurementError("owned process memory sample is missing")
        return uid, start_ticks
    return uid, canonical_start(start)


class PublicFailure(RuntimeError):
    """A journey failure whose sentence is safe to publish."""

    @classmethod
    def fixed(cls, sentence):
        return cls(public_failure_text(sentence))

    @classmethod
    def for_components(cls, template, names):
        listed = [name for name in names] if names is not None else []
        public = public_component_names()
        if listed and all(isinstance(name, str) and name in public for name in listed):
            if "{names}" in template:
                return cls(template.format(names=", ".join(listed)))
            if template.endswith(": "):
                return cls(template + ", ".join(listed))
            return cls(template + ": " + ", ".join(listed))
        generic = template.split(":", 1)[0].strip()
        return cls(generic or "idle memory journey failed")

    @classmethod
    def for_budget(cls, mib):
        if type(mib) is not int or mib <= 0:
            return cls("idle memory journey failed")
        return cls(f"idle memory is over the {mib} MiB home budget")

    @classmethod
    def for_platform_mismatch(cls, got, expected):
        allowed = {"darwin-arm64", "linux-amd64", "linux-arm64"}
        if got in allowed and expected in allowed:
            return cls(
                f"installation receipt platform {got} does not match host {expected}")
        return cls("installation receipt names no platform")

    @classmethod
    def for_health(cls, status):
        if isinstance(status, str) and re.fullmatch(
                r"(?:exit -?[0-9]+|signal [0-9]+)", status or ""):
            return cls(f"installed Home did not become healthy ({status})")
        return cls("installed Home did not become healthy")


class MeasurementError(PublicFailure):
    """A memory sample or budget cannot be trusted."""


class _RepeatedKey(ValueError):
    """A JSON object names one key twice."""


def _unique_object(pairs):
    seen = {}
    for key, value in pairs:
        if key in seen:
            raise _RepeatedKey(key)
        seen[key] = value
    return seen


def _refuse_constant(_name):
    raise ValueError("non-finite number")


def strict_json_loads(text, subject):
    """Parse a receipt or budget. A repeated key or NaN is refused, never resolved."""
    try:
        return json.loads(text, object_pairs_hook=_unique_object, parse_constant=_refuse_constant)
    except _RepeatedKey as error:
        raise MeasurementError(f"{subject} repeats a key") from error
    except (TypeError, ValueError, RecursionError) as error:
        raise MeasurementError(f"{subject} is unreadable") from error


def parse_ascii_uint(text, subject):
    """Parse an unsigned ASCII decimal. Signs, underscores, and Unicode digits fail."""
    if not isinstance(text, str) or not text.isascii() or not text.isdigit():
        raise MeasurementError(subject)
    return int(text)


def read_regular_bytes(path, limit, subject):
    """Read a regular file through one O_NOFOLLOW descriptor. A symlink is refused."""
    path = Path(path)
    flags = os.O_RDONLY
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    if hasattr(os, "O_CLOEXEC"):
        flags |= os.O_CLOEXEC
    try:
        descriptor = os.open(path, flags)
    except OSError as error:
        raise MeasurementError(f"{subject} is unreadable") from error
    try:
        info = os.fstat(descriptor)
        if not stat.S_ISREG(info.st_mode) or info.st_size > limit:
            raise MeasurementError(f"{subject} is unreadable")
        if info.st_size > 0:
            chunks = []
            remaining = info.st_size
            while remaining:
                chunk = os.read(descriptor, min(BINARY_CHUNK, remaining))
                if not chunk:
                    raise MeasurementError(f"{subject} is unreadable")
                chunks.append(chunk)
                remaining -= len(chunk)
            return b"".join(chunks)
        # /proc files report size 0; read until EOF or the bound.
        data = bytearray()
        while True:
            chunk = os.read(descriptor, min(BINARY_CHUNK, limit + 1 - len(data)))
            if not chunk:
                break
            data.extend(chunk)
            if len(data) > limit:
                raise MeasurementError(f"{subject} is unreadable")
        if not data:
            raise MeasurementError(f"{subject} is unreadable")
        return bytes(data)
    except MeasurementError:
        raise
    except OSError as error:
        raise MeasurementError(f"{subject} is unreadable") from error
    finally:
        os.close(descriptor)


def read_strict_json(path, limit, subject):
    raw = read_regular_bytes(path, limit, subject)
    try:
        text = raw.decode("utf-8")
    except UnicodeError as error:
        raise MeasurementError(f"{subject} is unreadable") from error
    return strict_json_loads(text, subject)


def default_budget_path():
    return Path(__file__).resolve().parents[1] / "elastos" / "perf-budgets.json"


def home_idle_budget_bytes(path=None, text=None):
    if text is None:
        source = Path(path) if path is not None else default_budget_path()
        raw = read_regular_bytes(source, MAX_BUDGET_BYTES, "performance budget file")
        try:
            text = raw.decode("utf-8")
        except UnicodeError as error:
            raise MeasurementError("performance budget file is unreadable") from error
    parsed = strict_json_loads(text, "performance budget file")
    value = parsed.get("home_idle_ram_mib") if isinstance(parsed, dict) else None
    if type(value) is not int or value <= 0:
        raise MeasurementError("performance budget has no home idle memory limit")
    return value * MIB


def over_budget(total_bytes, budget_bytes):
    if type(total_bytes) is not int or type(budget_bytes) is not int or total_bytes < 0 or budget_bytes <= 0:
        raise MeasurementError("idle memory sample is not a byte count")
    return total_bytes > budget_bytes


def _idle_cause(budget):
    return f"idle memory is over the {budget // MIB} MiB home budget"


def _receipt(fields, exceeded, budget):
    fields.update({"budget_mib": budget // MIB, "budget_bytes": budget, "pass": not exceeded})
    if exceeded:
        fields["cause"] = _idle_cause(budget)
    return fields


def evaluate_idle_sample(total_bytes, budgets_path=None, budgets_text=None):
    if type(total_bytes) is not int or total_bytes < 0:
        raise MeasurementError("idle memory sample is not a byte count")
    budget = home_idle_budget_bytes(budgets_path, text=budgets_text)
    exceeded = over_budget(total_bytes, budget)
    return _receipt({"schema": "perf-idle-ram/v1", "total_bytes": total_bytes, "total_mib": total_bytes / MIB}, exceeded, budget)


def _kilobytes(text, name, cause):
    match = re.search(rf"^{re.escape(name)}:\s+(\d+)\s+kB\s*$", text, re.MULTILINE | re.ASCII)
    if not match:
        raise MeasurementError(cause)
    return parse_ascii_uint(match.group(1), cause) * 1024


def _decode_regular(path, limit, subject):
    raw = read_regular_bytes(path, limit, subject)
    try:
        return raw.decode("utf-8")
    except UnicodeError as error:
        raise MeasurementError(f"{subject} is unreadable") from error


def read_linux_pid(pid, proc_root):
    """Read Pss and Rss. Use VmRSS only when the rollup file is absent."""
    base = Path(proc_root) / str(pid)
    rollup = base / "smaps_rollup"
    try:
        text = _decode_regular(rollup, MAX_PROC_BYTES, "process memory map")
    except MeasurementError as error:
        if rollup.exists() or rollup.is_symlink():
            raise MeasurementError("process memory map is unreadable") from error
        text = None
    if text is None:
        status = base / "status"
        try:
            text = _decode_regular(status, MAX_PROC_BYTES, "process memory status")
        except MeasurementError as error:
            if not status.exists() and not status.is_symlink():
                raise MeasurementError("process memory sample is missing") from error
            raise MeasurementError("process memory status is unreadable") from error
        rss = _kilobytes(text, "VmRSS", "process memory sample has no resident total")
        return {"rss_bytes": rss, "pss_bytes": None, "source": "status"}
    return {
        "rss_bytes": _kilobytes(text, "Rss", "process memory sample has no resident total"),
        "pss_bytes": _kilobytes(text, "Pss", "process memory sample has no proportional total"),
        "source": "smaps_rollup",
    }


def phys_footprint_from_rusage_v4(blob):
    if not isinstance(blob, (bytes, bytearray)) or len(blob) < PHYS_FOOTPRINT_OFFSET + 8:
        raise MeasurementError("physical footprint sample is truncated")
    return int.from_bytes(blob[PHYS_FOOTPRINT_OFFSET:PHYS_FOOTPRINT_OFFSET + 8], "little")


def _libsystem():
    global _LIB
    if _LIB is None:
        library = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
        library.proc_pid_rusage.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_void_p]
        library.proc_pid_rusage.restype = ctypes.c_int
        _LIB = library
    return _LIB


def read_ps_rss(pid):
    try:
        result = subprocess.run(["ps", "-o", "rss=", "-p", str(int(pid))], check=False, capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.TimeoutExpired, ValueError) as error:
        raise MeasurementError("resident memory sample failed") from error
    text = result.stdout.strip()
    if result.returncode != 0:
        raise MeasurementError("resident memory sample failed")
    return parse_ascii_uint(text, "resident memory sample failed") * 1024


def cross_check_footprint(footprint, rss):
    """A zero footprint beside a live RSS is not a sample."""
    if type(footprint) is not int or type(rss) is not int or footprint < 0 or rss < 0:
        raise MeasurementError("physical footprint sample failed")
    if footprint == 0 and rss > 0:
        raise MeasurementError("physical footprint sample is empty")
    if footprint > 0 and rss == 0:
        raise MeasurementError("resident memory sample is empty")


def read_macos_footprint(pid):
    if sys.platform != "darwin":
        raise MeasurementError("physical footprint sample is unavailable")
    buffer = ctypes.create_string_buffer(RUSAGE_V4_BYTES)
    try:
        code = _libsystem().proc_pid_rusage(int(pid), RUSAGE_INFO_V4, buffer)
    except (OSError, ValueError) as error:
        raise MeasurementError("physical footprint sample failed") from error
    if code != 0:
        raise MeasurementError("physical footprint sample failed")
    footprint, rss = phys_footprint_from_rusage_v4(buffer.raw), read_ps_rss(pid)
    cross_check_footprint(footprint, rss)
    return {"footprint_bytes": footprint, "rss_bytes": rss}


def _pid_identity(pid, proc_root=None):
    """Return (uid, start) for a live pid. A missing process is refused."""
    pid = int(pid)
    proc = Path(proc_root) if proc_root else Path("/proc")
    status = proc / str(pid) / "status"
    stat_path = proc / str(pid) / "stat"
    if status.exists() or stat_path.exists():
        try:
            text = _decode_regular(status, MAX_PROC_BYTES, "process identity")
        except MeasurementError as error:
            raise MeasurementError("owned process memory sample is missing") from error
        uid = None
        for line in text.splitlines():
            if line.startswith("Uid:"):
                parts = line.split()
                if len(parts) >= 2:
                    uid = parse_ascii_uint(parts[1], "owned process memory sample is missing")
                break
        try:
            stat_text = _decode_regular(stat_path, MAX_PROC_BYTES, "process identity")
        except MeasurementError as error:
            raise MeasurementError("owned process memory sample is missing") from error
        close = stat_text.rfind(")")
        fields = stat_text[close + 2:].split() if close >= 0 else []
        if uid is None or len(fields) < 20:
            raise MeasurementError("owned process memory sample is missing")
        start = parse_ascii_uint(fields[19], "owned process memory sample is missing")
        return uid, start
    try:
        result = subprocess.run(
            ["ps", "-o", "uid=,lstart=", "-p", str(pid)],
            check=False, capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.TimeoutExpired, ValueError) as error:
        raise MeasurementError("owned process memory sample is missing") from error
    line = result.stdout.strip()
    if result.returncode != 0 or not line:
        raise MeasurementError("owned process memory sample is missing")
    parts = line.split(None, 1)
    if len(parts) != 2:
        raise MeasurementError("owned process memory sample is missing")
    return (parse_ascii_uint(parts[0], "owned process memory sample is missing"),
            canonical_start(parts[1]))


def _assert_pid_identity(pid, identity, proc_root=None):
    if identity is None:
        return
    uid, start = identity
    observed = _pid_identity(pid, proc_root)
    if isinstance(start, str):
        start = canonical_start(start)
    if observed != (uid, start):
        raise MeasurementError("owned process memory sample is missing")


def sample_process(pid, proc_root=None, platform=None, identity=None):
    host = sys.platform if platform is None else platform
    _assert_pid_identity(pid, identity, proc_root)
    if host == "linux":
        row = read_linux_pid(pid, Path(proc_root) if proc_root else Path("/proc"))
        checked = row["pss_bytes"] if row["source"] == "smaps_rollup" else row["rss_bytes"]
        sample = {"checked_bytes": checked, "rss_bytes": row["rss_bytes"]}
    elif host == "darwin":
        row = read_macos_footprint(pid)
        sample = {"checked_bytes": row["footprint_bytes"], "rss_bytes": row["rss_bytes"]}
    else:
        raise MeasurementError("process memory sample is unavailable")
    _assert_pid_identity(pid, identity, proc_root)
    return sample


def public_role(role):
    """A receipt role is a public component name or runtime/guard/other."""
    if not isinstance(role, str) or not ROLE.fullmatch(role):
        return "other"
    allowed = PUBLIC_FIXED_ROLES | {
        name.replace("-", "_") for name in public_component_names()}
    if role in allowed:
        return role
    return "other"


def sum_owned_memory(owned, readings, rss_readings=None):
    """Add every owned pid. Skipping a child provider changes the total."""
    if not isinstance(owned, dict) or not owned:
        raise MeasurementError("owned process list is empty")
    total, processes = 0, []
    for pid, row in owned.items():
        role = row.get("role") if isinstance(row, dict) else None
        amount = readings.get(pid)
        if not ROLE.fullmatch(role or "") or type(amount) is not int or amount < 0:
            raise MeasurementError("owned process memory sample is missing")
        entry = {"role": public_role(role), "bytes": amount}
        if rss_readings is not None:
            rss = rss_readings.get(pid)
            if type(rss) is not int or rss < 0:
                raise MeasurementError("owned process memory sample is missing")
            entry["rss_bytes"] = rss
        total += amount
        processes.append(entry)
    return total, processes


def collect_sample(owned, read_pid, cgroup_bytes=None):
    if cgroup_bytes is not None and (type(cgroup_bytes) is not int or cgroup_bytes < 0):
        raise MeasurementError("cgroup memory sample is unreadable")
    readings, rss_readings, rss_total = {}, {}, 0
    for pid in owned:
        sample = read_pid(pid)
        if not isinstance(sample, dict):
            raise MeasurementError("owned process memory sample is missing")
        checked, rss = sample.get("checked_bytes"), sample.get("rss_bytes")
        if type(checked) is not int or checked < 0 or type(rss) is not int or rss < 0:
            raise MeasurementError("owned process memory sample is missing")
        readings[pid] = checked
        rss_readings[pid] = rss
        rss_total += rss
    total, processes = sum_owned_memory(owned, readings, rss_readings)
    checked = max(total, rss_total) if cgroup_bytes is None else max(total, rss_total, cgroup_bytes)
    return {"checked_bytes": checked, "process_bytes": total, "processes": processes, "cgroup_bytes": cgroup_bytes, "rss_bytes": rss_total}


def read_cgroup_memory(directory):
    current_path, peak_path = Path(directory) / "memory.current", Path(directory) / "memory.peak"
    try:
        current_info = current_path.lstat()
        peak_info = peak_path.lstat()
    except FileNotFoundError:
        if not current_path.exists() and not peak_path.exists():
            return None
        raise MeasurementError("cgroup memory sample is unreadable")
    except OSError as error:
        raise MeasurementError("cgroup memory sample is unreadable") from error
    if (stat.S_ISLNK(current_info.st_mode) or stat.S_ISLNK(peak_info.st_mode)
            or not stat.S_ISREG(current_info.st_mode) or not stat.S_ISREG(peak_info.st_mode)):
        raise MeasurementError("cgroup memory sample is unreadable")
    try:
        current = parse_ascii_uint(
            _decode_regular(current_path, 64, "cgroup memory sample").strip(),
            "cgroup memory sample is unreadable")
        peak = parse_ascii_uint(
            _decode_regular(peak_path, 64, "cgroup memory sample").strip(),
            "cgroup memory sample is unreadable")
    except MeasurementError as error:
        raise MeasurementError("cgroup memory sample is unreadable") from error
    if current < 0 or peak < 0:
        raise MeasurementError("cgroup memory sample is unreadable")
    return {"current_bytes": current, "peak_bytes": peak}


def judge_samples(samples, *, candidate, platform, binary_sha256, require_cgroup, budgets_path=None, budgets_text=None):
    if not isinstance(platform, str) or not PLATFORM.fullmatch(platform):
        raise MeasurementError("idle memory sample names no platform")
    if not isinstance(candidate, str) or not CANDIDATE_RE.fullmatch(candidate):
        raise MeasurementError("idle memory sample names no candidate")
    if not isinstance(binary_sha256, str) or not SHA256_RE.fullmatch(binary_sha256):
        raise MeasurementError("idle memory sample names no binary")
    if not isinstance(samples, list) or len(samples) != 3:
        raise MeasurementError("idle memory sample is incomplete")
    budget, peaks, rss_peaks, process_peaks, cgroups = (
        home_idle_budget_bytes(budgets_path, text=budgets_text), [], [], [], [])
    recorded = []
    for sample in samples:
        checked = sample.get("checked_bytes") if isinstance(sample, dict) else None
        rss = sample.get("rss_bytes") if isinstance(sample, dict) else None
        process_bytes = sample.get("process_bytes") if isinstance(sample, dict) else None
        cgroup = sample.get("cgroup_bytes") if isinstance(sample, dict) else None
        processes = sample.get("processes") if isinstance(sample, dict) else None
        if (type(checked) is not int or checked < 0
                or type(rss) is not int or rss < 0
                or type(process_bytes) is not int or process_bytes < 0
                or not isinstance(processes, list) or not processes):
            raise MeasurementError("idle memory sample is incomplete")
        process_total = 0
        process_rss_total = 0
        public_processes = []
        for row in processes:
            if not isinstance(row, dict):
                raise MeasurementError("idle memory sample is incomplete")
            role, proc_bytes, proc_rss = row.get("role"), row.get("bytes"), row.get("rss_bytes")
            if (not ROLE.fullmatch(role or "")
                    or type(proc_bytes) is not int or proc_bytes < 0
                    or type(proc_rss) is not int or proc_rss < 0):
                raise MeasurementError("idle memory sample is incomplete")
            process_total += proc_bytes
            process_rss_total += proc_rss
            public_processes.append(
                {"role": public_role(role), "bytes": proc_bytes, "rss_bytes": proc_rss})
        if process_rss_total != rss or process_total != process_bytes:
            raise MeasurementError("idle memory sample is incomplete")
        if require_cgroup and (type(cgroup) is not int or cgroup < 0):
            raise MeasurementError("cgroup memory sample is unreadable")
        if not require_cgroup and cgroup is not None:
            raise MeasurementError("cgroup memory sample is unexpected")
        floor = max(process_bytes, rss, cgroup or 0)
        if checked < floor:
            raise MeasurementError("idle memory sample is incomplete")
        effective = max(checked, rss)
        if type(cgroup) is int:
            effective = max(effective, cgroup)
            cgroups.append(cgroup)
        peaks.append(effective)
        rss_peaks.append(rss)
        process_peaks.append(process_bytes)
        recorded.append({
            "checked_bytes": checked,
            "process_bytes": process_bytes,
            "rss_bytes": rss,
            "cgroup_bytes": cgroup,
            "processes": public_processes,
        })
    peak = max(peaks)
    peak_worst = recorded[peaks.index(peak)]
    rss_peak = max(rss_peaks)
    rss_worst = recorded[rss_peaks.index(rss_peak)]
    process_peak = max(process_peaks)
    process_worst = recorded[process_peaks.index(process_peak)]
    cgroup_peak = max(cgroups) if cgroups else None
    exceeded = over_budget(peak, budget) or over_budget(rss_peak, budget) or over_budget(process_peak, budget)
    return _receipt({
        "schema": "perf-idle-ram/v1", "candidate": candidate, "platform": platform, "binary_sha256": binary_sha256,
        "processes": rss_worst["processes"], "peak_processes": peak_worst["processes"],
        "process_peak_processes": process_worst["processes"], "samples": recorded, "samples_bytes": peaks,
        "peak_bytes": peak, "process_bytes": process_peak, "rss_bytes": rss_peak, "rss_peak_bytes": rss_peak,
        "total_mib": peak / MIB, "cgroup_bytes": cgroup_peak, "cgroup_mib": None if cgroup_peak is None else cgroup_peak / MIB,
    }, exceeded, budget)


def _require_regular_file(path, subject="installed binary"):
    try:
        info = Path(path).lstat()
    except OSError as error:
        raise MeasurementError(f"{subject} is unreadable") from error
    if stat.S_ISLNK(info.st_mode) or not stat.S_ISREG(info.st_mode):
        raise MeasurementError(f"{subject} is not a regular file")
    return info


def _open_regular_file(path, limit, subject="installed binary"):
    """Read a regular file. A symlink is refused before it is followed."""
    _require_regular_file(path, subject)
    flags = os.O_RDONLY
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    try:
        descriptor = os.open(path, flags)
    except OSError as error:
        raise MeasurementError(f"{subject} is unreadable") from error
    try:
        info = os.fstat(descriptor)
        if not stat.S_ISREG(info.st_mode) or info.st_size <= 0 or info.st_size > limit:
            raise MeasurementError(f"{subject} is unreadable")
        return descriptor, info.st_size
    except Exception:
        os.close(descriptor)
        raise


def _read_bounded(descriptor, size, chunk_size, subject="installed binary"):
    """Yield the file in chunks. A short read is not a trusted artifact."""
    remaining = size
    while remaining:
        chunk = os.read(descriptor, min(chunk_size, remaining))
        if not chunk:
            raise MeasurementError(f"{subject} is unreadable")
        remaining -= len(chunk)
        yield chunk


def _file_sha256(path, limit=MAX_BINARY_BYTES):
    descriptor, size = _open_regular_file(path, limit, "installed binary")
    try:
        digest = hashlib.sha256()
        for chunk in _read_bounded(descriptor, size, BINARY_CHUNK, "installed binary"):
            digest.update(chunk)
    finally:
        os.close(descriptor)
    return "sha256:" + digest.hexdigest()


def runtime_sha256(runtime_path, receipt, limit=MAX_BINARY_BYTES):
    runtime = receipt.get("runtime") if isinstance(receipt, dict) else None
    expected = runtime.get("installed_sha256") if isinstance(runtime, dict) else None
    if not isinstance(expected, str) or not SHA256_RE.fullmatch(expected):
        raise MeasurementError("installation receipt names no binary")
    actual = _file_sha256(runtime_path, limit=limit)
    if actual != expected:
        raise MeasurementError("installed binary does not match its receipt")
    return actual


def _release_binary_name(name):
    """elastos, shell, and the native provider binaries the release gate checks."""
    return (
        name in ("elastos", "shell", "browser-vz-engine-supervisor")
        or name.endswith(("-provider", "-adapter", "-exit"))
    )


_PUBLIC_NAMES = None


def public_component_names(manifest_path=None):
    """Names the public component manifest declares, plus the Runtime itself.

    A receipt names a component only when this list holds it. Any other name,
    even one shaped like a provider, could be a private label and stays out.
    """
    global _PUBLIC_NAMES
    if manifest_path is None and _PUBLIC_NAMES is not None:
        return _PUBLIC_NAMES
    source = Path(manifest_path) if manifest_path is not None else Path(__file__).resolve().parents[1] / "components.json"
    try:
        manifest = read_strict_json(source, MAX_MANIFEST_BYTES, "component manifest")
    except MeasurementError:
        raise
    except (OSError, UnicodeError) as error:
        raise MeasurementError("component manifest is unreadable") from error
    names = set()
    if not isinstance(manifest, dict):
        raise MeasurementError("component manifest is unreadable")
    for section in ("external", "capsules"):
        table = manifest.get(section)
        if isinstance(table, dict):
            names.update(name for name in table
                         if isinstance(name, str) and len(name) <= 64 and SAFE_BINARY_NAME.fullmatch(name))
    result = frozenset(names | {"elastos"})
    if manifest_path is None:
        _PUBLIC_NAMES = result
    return result


def _public_binary_name(name):
    """A receipt or error may name a binary only when the public manifest names it."""
    return isinstance(name, str) and name in public_component_names()


def _missing_release_binaries(names):
    public = [name for name in names if _public_binary_name(name)]
    if public and len(public) == len(names):
        return "installed release binary is missing: " + ", ".join(public)
    return "installed release binary is missing"


def _binary_provenance_error(name, suffix, display=None):
    name = (display or {}).get(name, name)
    if _public_binary_name(name):
        return f"installed binary {name} {suffix}"
    return f"installed binary {suffix}"


def _read_build_provenance(root):
    """Per-binary build provenance written by the Home installer (its own review unit)."""
    path = Path(root) / "receipts" / "source-home-build-provenance.json"
    try:
        info = path.lstat()
    except FileNotFoundError as error:
        raise MeasurementError("build provenance receipt is missing") from error
    except OSError as error:
        raise MeasurementError("build provenance receipt is unreadable") from error
    if stat.S_ISLNK(info.st_mode) or not stat.S_ISREG(info.st_mode):
        raise MeasurementError("build provenance receipt is not a regular file")
    parsed = read_strict_json(path, MAX_PROVENANCE_BYTES, "build provenance receipt")
    if (not isinstance(parsed, dict)
            or set(parsed) != PROVENANCE_TOP_KEYS
            or parsed.get("schema") != PROVENANCE_SCHEMA
            or not isinstance(parsed.get("binaries"), dict)
            or not parsed["binaries"]):
        raise MeasurementError("build provenance receipt is invalid")
    for name, entry in parsed["binaries"].items():
        if not isinstance(name, str) or not isinstance(entry, dict):
            raise MeasurementError("build provenance receipt is invalid")
        keys = set(entry)
        if _kubo_digest_only_name(name) and keys == {"sha256"}:
            digest = entry.get("sha256")
            if not isinstance(digest, str) or not SHA256_RE.fullmatch(digest):
                raise MeasurementError("build provenance receipt is invalid")
            continue
        if keys != PROVENANCE_ENTRY_KEYS:
            raise MeasurementError("build provenance receipt is invalid")
    return parsed["binaries"]


def validate_installation_receipt(parsed, *, candidate=None, tree=None,
                                  components_sha256=None, capsules_sha256=None,
                                  runtime_digest=None, expected_platform=None):
    """Require the exact installation receipt key set and matching identity."""
    if isinstance(parsed, dict) and (
            "cargo_profile" in parsed
            or (isinstance(parsed.get("runtime"), dict) and "cargo_profile" in parsed["runtime"])):
        raise MeasurementError("installation receipt conflicts with build provenance")
    if not isinstance(parsed, dict) or set(parsed) != INSTALL_KEYS:
        raise MeasurementError("installation receipt does not match this candidate")
    if parsed.get("schema") != INSTALL_SCHEMA:
        raise MeasurementError("installation receipt does not match this candidate")
    source = parsed.get("source")
    runtime = parsed.get("runtime")
    if (not isinstance(source, dict) or set(source) != INSTALL_SOURCE_KEYS
            or not isinstance(runtime, dict) or set(runtime) != INSTALL_RUNTIME_KEYS):
        raise MeasurementError("installation receipt does not match this candidate")
    platform = parsed.get("platform")
    if not isinstance(platform, str) or not PLATFORM.fullmatch(platform):
        raise MeasurementError("installation receipt names no platform")
    stamp = parsed.get("installation_time_utc")
    if not isinstance(stamp, str) or not stamp or len(stamp) > 64:
        raise MeasurementError("installation receipt does not match this candidate")
    for key in ("components_sha256", "source_home_capsule_metadata_receipt_sha256"):
        value = parsed.get(key)
        if not isinstance(value, str) or not SHA256_RE.fullmatch(value):
            raise MeasurementError("installation receipt does not match this candidate")
    if candidate is not None and source.get("commit") != candidate:
        raise MeasurementError("installation receipt does not match this candidate")
    if tree is not None and source.get("tree") != tree:
        raise MeasurementError("installation receipt does not match this candidate")
    if source.get("clean") is not True or runtime.get("parity") is not True:
        raise MeasurementError("installation receipt does not match this candidate")
    if runtime.get("built_sha256") != runtime.get("installed_sha256"):
        raise MeasurementError("installation receipt does not match this candidate")
    if components_sha256 is not None and parsed.get("components_sha256") != components_sha256:
        raise MeasurementError("installation receipt does not match this candidate")
    if capsules_sha256 is not None and parsed.get("source_home_capsule_metadata_receipt_sha256") != capsules_sha256:
        raise MeasurementError("installation receipt does not match this candidate")
    if runtime_digest is not None and (
            runtime.get("built_sha256") != runtime_digest
            or runtime.get("installed_sha256") != runtime_digest):
        raise MeasurementError("installation receipt conflicts with release build provenance")
    if expected_platform is not None and platform != expected_platform:
        raise PublicFailure.for_platform_mismatch(platform, expected_platform)
    return platform


def _check_installation_receipt_conflict(root, runtime_digest):
    """Refuse an installation receipt that declares conflicting or unexpected runtime metadata."""
    path = Path(root) / "receipts" / "source-home-installation.json"
    try:
        info = path.lstat()
    except FileNotFoundError as error:
        raise MeasurementError("installation receipt is unreadable") from error
    except OSError as error:
        raise MeasurementError("installation receipt is unreadable") from error
    if stat.S_ISLNK(info.st_mode) or not stat.S_ISREG(info.st_mode):
        raise MeasurementError("installation receipt is not a regular file")
    parsed = read_strict_json(path, MAX_PROVENANCE_BYTES, "installation receipt")
    try:
        validate_installation_receipt(parsed, runtime_digest=runtime_digest)
    except PublicFailure as error:
        text = str(error)
        if "repeats a key" in text or "unreadable" in text or "not a regular file" in text:
            raise
        raise MeasurementError("installation receipt conflicts with release build provenance") from error


EXECUTABLE_PATH = re.compile(r"capsules/[a-z0-9]+(?:-[a-z0-9]+)*(?:/[A-Za-z0-9._-]+)+")


def _executable_path(relative):
    return (isinstance(relative, str) and len(relative) <= 512 and EXECUTABLE_PATH.fullmatch(relative) is not None
            and not any(part in (".", "..") for part in relative.split("/")))


SOURCE_HOME_BROWSER_BIN = frozenset({
    "browser-vm-engine-supervisor",
    "browser-vm-engine-supervisor.mjs",
    "browser-vm-control-service",
    "browser-vm-control-service.mjs",
    "browser-vm-remote-vz-launcher",
    "browser-vm-remote-vz-launcher.mjs",
    "browser-vm-local-crosvm-launcher",
    "browser-vm-local-crosvm-launcher.mjs",
    "browser-vm-prepare-rootfs-pool",
    "browser-vm-prepare-rootfs-pool.mjs",
})


def _classified_bin_name(name):
    return (
        _release_binary_name(name)
        or name in ("kubo",)
        or name in SOURCE_HOME_BROWSER_BIN
    )


def _cargo_provenance_name(name):
    """Browser helper scripts are checksummed separately from Cargo provenance."""
    return name not in SOURCE_HOME_BROWSER_BIN


def _kubo_digest_only_name(name):
    """Kubo is a Go build. Both the bin copy and the capsule ipfs binary qualify."""
    return name in ("kubo", "capsules/kubo/ipfs")


def assert_release_binaries(data, required_binaries=None, executables=None, artifacts=None):
    """Refuse any binary missing shipped release provenance, or any link in place of one.

    `executables` maps each native executable found inside an installed capsule
    (a path under capsules/) to its component name. Each is held to the same
    release record as a bin/ binary; its record is keyed by that path.
    `artifacts` is the verified digest map from the Home verifier. When it is
    given, provenance keys must match it exactly.
    """
    root = Path(data)
    executables = dict(executables or {})
    if not all(_executable_path(path) and isinstance(name, str) for path, name in executables.items()):
        raise MeasurementError("installed binary is unreadable")
    try:
        entries = sorted((root / "bin").iterdir(), key=lambda item: item.name)
    except OSError as error:
        raise MeasurementError("installed binary is unreadable") from error
    binaries = {}
    for path in entries:
        if path.is_symlink():
            if _classified_bin_name(path.name) or path.name in (required_binaries or ()):
                raise MeasurementError("installed binary is not a regular file")
            continue
        if not path.is_file():
            continue
        if artifacts is not None:
            if path.name in SOURCE_HOME_BROWSER_BIN:
                continue
            if path.name in artifacts or _classified_bin_name(path.name):
                binaries[path.name] = path
            else:
                raise MeasurementError("installed Home holds an unclassified binary")
            continue
        if path.name in SOURCE_HOME_BROWSER_BIN:
            continue
        if _classified_bin_name(path.name) or _release_binary_name(path.name):
            binaries[path.name] = path
        else:
            raise MeasurementError("installed Home holds an unclassified binary")
    required = {"elastos"}
    if required_binaries is not None:
        required.update(required_binaries)
    missing = sorted(name for name in required if name not in binaries)
    if missing:
        raise MeasurementError(_missing_release_binaries(missing))
    digests = {}
    for name, path in sorted(binaries.items()):
        digests[name] = _file_sha256(path)
    for relative in sorted(executables):
        digests[relative] = _file_sha256(root / relative)
    cargo_artifacts = None
    if artifacts is not None:
        cargo_artifacts = {
            name: digest for name, digest in artifacts.items()
            if _cargo_provenance_name(name)
        }
        if set(cargo_artifacts) != set(digests):
            raise MeasurementError("installed release binary is missing")
        for name, digest in cargo_artifacts.items():
            if digests.get(name) != digest:
                raise MeasurementError(_binary_provenance_error(name, "does not match its receipt"))
    display = executables
    provenance = _read_build_provenance(root)
    cargo_provenance = {
        name: entry for name, entry in provenance.items()
        if _cargo_provenance_name(name)
    }
    if artifacts is not None and set(cargo_provenance) != set(digests):
        raise MeasurementError("build provenance receipt is invalid")
    for name, actual in sorted(digests.items()):
        entry = provenance.get(name)
        if not isinstance(entry, dict):
            raise MeasurementError(_binary_provenance_error(name, "has no build provenance", display))
        expected = entry.get("sha256")
        if not isinstance(expected, str) or not SHA256_RE.fullmatch(expected) or expected != actual:
            raise MeasurementError(_binary_provenance_error(name, "does not match its build provenance", display))
        if _kubo_digest_only_name(name) and set(entry) == {"sha256"}:
            continue
        profile = entry.get("cargo_profile")
        if profile == "dev":
            raise MeasurementError(_binary_provenance_error(name, "is a debug build", display))
        if profile != "release":
            raise MeasurementError(_binary_provenance_error(name, "is not a release build", display))
        if entry.get("release_settings") != "shipped" or entry.get("profile_overrides") != []:
            raise MeasurementError(_binary_provenance_error(name, "did not use shipped release settings", display))
    missing_recorded = []
    for name in cargo_provenance:
        if not isinstance(name, str) or not name or name in (".", ".."):
            raise MeasurementError("build provenance receipt is invalid")
        if "/" in name and not _executable_path(name):
            raise MeasurementError("build provenance receipt is invalid")
        if name not in digests:
            missing_recorded.append(display.get(name, name))
    if missing_recorded:
        raise MeasurementError(_missing_release_binaries(sorted(missing_recorded)))
    _check_installation_receipt_conflict(root, digests["elastos"])


def build_idle_receipt(*, sample_receipt, release_gate, release_verified, cleanup_result,
                       failure, candidate, platform, binary_sha256):
    """One receipt shape for every idle-RAM outcome."""
    cleanup_passed = bool(getattr(cleanup_result, "passed", False) if cleanup_result is not None
                          else False)
    if isinstance(cleanup_result, dict):
        cleanup_passed = cleanup_result.get("passed") is True
    receipt = dict(sample_receipt) if isinstance(sample_receipt, dict) else {
        "schema": "perf-idle-ram/v1",
    }
    receipt["release_gate"] = bool(release_gate)
    receipt["release_verified"] = bool(release_verified)
    receipt["cleanup_passed"] = cleanup_passed
    sample_passed = bool(receipt.get("pass")) if sample_receipt is not None else False
    cause = None
    if failure is not None:
        cause = (public_failure_text(str(failure)) if isinstance(failure, PublicFailure)
                 else PUBLIC_FAILURE_GENERIC)
    elif not cleanup_passed:
        cause = "idle memory journey did not stop cleanly"
    elif sample_receipt is not None and not sample_passed:
        cause = receipt.get("cause") or "idle memory journey failed"
    passed = (sample_passed and cleanup_passed and failure is None
              and (not release_gate or release_verified))
    receipt["pass"] = bool(passed)
    if cause:
        receipt["cause"] = cause
    elif "cause" in receipt and passed:
        receipt.pop("cause", None)
    if isinstance(candidate, str) and candidate:
        receipt["candidate"] = candidate
    if isinstance(platform, str) and platform:
        receipt["platform"] = platform
    if isinstance(binary_sha256, str) and binary_sha256:
        receipt["binary_sha256"] = binary_sha256
    return receipt
