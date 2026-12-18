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
BINARY_CHUNK = 1024 * 1024
ROLE = re.compile(r"[a-z0-9_]{1,32}")
PLATFORM = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")
# Cargo's dev profile keeps overflow checks and debug assertions when
# profile.dev sets debug = false, so the binary has no DWARF to consult.
# Those compiler strings are in a dev build and absent from a release build.
DEBUG_MARKERS = (
    b"ELASTOS_HOME_LOW_SPACE_FAULT",
    b"ELASTOS_MODEL_PROVIDER_TEST_FREE_MEMORY",
    b"attempt to add with overflow",
    b"attempt to subtract with overflow",
    b"attempt to multiply with overflow",
    b"attempt to negate with overflow",
    b"unsafe precondition(s) violated",
)
_LIB = None


class MeasurementError(RuntimeError):
    """A memory sample or budget cannot be trusted."""


def default_budget_path():
    return Path(__file__).resolve().parents[1] / "elastos" / "perf-budgets.json"


def home_idle_budget_bytes(path=None):
    source = Path(path) if path is not None else default_budget_path()
    try:
        parsed = json.loads(source.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError) as error:
        raise MeasurementError("performance budget file is unreadable") from error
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


def evaluate_idle_sample(total_bytes, budgets_path=None):
    if type(total_bytes) is not int or total_bytes < 0:
        raise MeasurementError("idle memory sample is not a byte count")
    budget = home_idle_budget_bytes(budgets_path)
    exceeded = over_budget(total_bytes, budget)
    return _receipt({"schema": "perf-idle-ram/v1", "total_bytes": total_bytes, "total_mib": total_bytes / MIB}, exceeded, budget)


def _kilobytes(text, name, cause):
    match = re.search(rf"^{re.escape(name)}:\s+(\d+)\s+kB\s*$", text, re.MULTILINE)
    if not match:
        raise MeasurementError(cause)
    return int(match.group(1)) * 1024


def read_linux_pid(pid, proc_root):
    """Read Pss and Rss. Use VmRSS only when the rollup file is absent."""
    base = Path(proc_root) / str(pid)
    try:
        text = (base / "smaps_rollup").read_text(encoding="utf-8")
    except FileNotFoundError:
        text = None
    except (OSError, UnicodeError) as error:
        raise MeasurementError("process memory map is unreadable") from error
    if text is None:
        try:
            text = (base / "status").read_text(encoding="utf-8")
        except FileNotFoundError as error:
            raise MeasurementError("process memory sample is missing") from error
        except (OSError, UnicodeError) as error:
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
    if result.returncode != 0 or not text.isdecimal():
        raise MeasurementError("resident memory sample failed")
    return int(text) * 1024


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


def sample_process(pid, proc_root=None, platform=None):
    host = sys.platform if platform is None else platform
    if host == "linux":
        row = read_linux_pid(pid, Path(proc_root) if proc_root else Path("/proc"))
        checked = row["pss_bytes"] if row["source"] == "smaps_rollup" else row["rss_bytes"]
        return {"checked_bytes": checked, "rss_bytes": row["rss_bytes"]}
    if host == "darwin":
        row = read_macos_footprint(pid)
        return {"checked_bytes": row["footprint_bytes"], "rss_bytes": row["rss_bytes"]}
    raise MeasurementError("process memory sample is unavailable")


def sum_owned_memory(owned, readings):
    """Add every owned pid. Skipping a child provider changes the total."""
    if not isinstance(owned, dict) or not owned:
        raise MeasurementError("owned process list is empty")
    total, processes = 0, []
    for pid, row in owned.items():
        role = row.get("role") if isinstance(row, dict) else None
        amount = readings.get(pid)
        if not ROLE.fullmatch(role or "") or type(amount) is not int or amount < 0:
            raise MeasurementError("owned process memory sample is missing")
        total += amount
        processes.append({"role": role, "bytes": amount})
    return total, processes


def collect_sample(owned, read_pid, cgroup_bytes=None):
    if cgroup_bytes is not None and (type(cgroup_bytes) is not int or cgroup_bytes < 0):
        raise MeasurementError("cgroup memory sample is unreadable")
    readings, rss_total = {}, 0
    for pid in owned:
        sample = read_pid(pid)
        if not isinstance(sample, dict):
            raise MeasurementError("owned process memory sample is missing")
        checked, rss = sample.get("checked_bytes"), sample.get("rss_bytes")
        if type(checked) is not int or checked < 0 or type(rss) is not int or rss < 0:
            raise MeasurementError("owned process memory sample is missing")
        readings[pid] = checked
        rss_total += rss
    total, processes = sum_owned_memory(owned, readings)
    checked = total if cgroup_bytes is None else max(total, cgroup_bytes)
    return {"checked_bytes": checked, "process_bytes": total, "processes": processes, "cgroup_bytes": cgroup_bytes, "rss_bytes": rss_total}


def read_cgroup_memory(directory):
    current_path, peak_path = Path(directory) / "memory.current", Path(directory) / "memory.peak"
    try:
        if not current_path.is_file() and not peak_path.is_file():
            return None
        current = int(current_path.read_text(encoding="utf-8").strip())
        peak = int(peak_path.read_text(encoding="utf-8").strip())
    except (OSError, UnicodeError, ValueError) as error:
        raise MeasurementError("cgroup memory sample is unreadable") from error
    if current < 0 or peak < 0:
        raise MeasurementError("cgroup memory sample is unreadable")
    return {"current_bytes": current, "peak_bytes": peak}


def judge_samples(samples, *, candidate, platform, binary_sha256, require_cgroup, budgets_path=None):
    if not isinstance(platform, str) or not PLATFORM.fullmatch(platform):
        raise MeasurementError("idle memory sample names no platform")
    if not isinstance(samples, list) or len(samples) != 3:
        raise MeasurementError("idle memory sample is incomplete")
    budget, peaks, cgroups = home_idle_budget_bytes(budgets_path), [], []
    for sample in samples:
        checked = sample.get("checked_bytes") if isinstance(sample, dict) else None
        cgroup = sample.get("cgroup_bytes") if isinstance(sample, dict) else None
        if type(checked) is not int or checked < 0 or not isinstance(sample.get("processes"), list):
            raise MeasurementError("idle memory sample is incomplete")
        if require_cgroup and (type(cgroup) is not int or cgroup < 0):
            raise MeasurementError("cgroup memory sample is unreadable")
        if not require_cgroup and cgroup is not None:
            raise MeasurementError("cgroup memory sample is unexpected")
        peaks.append(checked)
        if type(cgroup) is int:
            cgroups.append(cgroup)
    peak = max(peaks)
    worst = samples[peaks.index(peak)]
    cgroup_peak = max(cgroups) if cgroups else None
    exceeded = over_budget(peak, budget)
    return _receipt({
        "schema": "perf-idle-ram/v1", "candidate": candidate, "platform": platform, "binary_sha256": binary_sha256,
        "processes": worst["processes"], "samples_bytes": peaks, "peak_bytes": peak, "rss_bytes": worst["rss_bytes"],
        "total_mib": peak / MIB, "cgroup_bytes": cgroup_peak, "cgroup_mib": None if cgroup_peak is None else cgroup_peak / MIB,
    }, exceeded, budget)


def _require_regular_binary(path):
    try:
        info = Path(path).lstat()
    except OSError as error:
        raise MeasurementError("installed binary is unreadable") from error
    if stat.S_ISLNK(info.st_mode) or not stat.S_ISREG(info.st_mode):
        raise MeasurementError("installed binary is not a regular file")
    return info


def _open_installed_binary(path, limit):
    """Read a regular file. A symlink is refused before it is followed."""
    _require_regular_binary(path)
    flags = os.O_RDONLY
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    try:
        descriptor = os.open(path, flags)
    except OSError as error:
        raise MeasurementError("installed binary is unreadable") from error
    try:
        info = os.fstat(descriptor)
        if not stat.S_ISREG(info.st_mode) or info.st_size <= 0 or info.st_size > limit:
            raise MeasurementError("installed binary is unreadable")
        return descriptor, info.st_size
    except Exception:
        os.close(descriptor)
        raise


def _read_bounded(descriptor, size, chunk_size):
    """Yield the file in chunks. A short read is not a trusted binary."""
    remaining = size
    while remaining:
        chunk = os.read(descriptor, min(chunk_size, remaining))
        if not chunk:
            raise MeasurementError("installed binary is unreadable")
        remaining -= len(chunk)
        yield chunk


def _contains_debug_marker(descriptor, size, chunk_size):
    overlap = max(len(marker) for marker in DEBUG_MARKERS) - 1
    previous = b""
    for chunk in _read_bounded(descriptor, size, chunk_size):
        window = previous + chunk
        if any(marker in window for marker in DEBUG_MARKERS):
            return True
        previous = window[-overlap:] if overlap else b""
    return False


def runtime_sha256(runtime_path, receipt, limit=MAX_BINARY_BYTES):
    runtime = receipt.get("runtime") if isinstance(receipt, dict) else None
    expected = runtime.get("installed_sha256") if isinstance(runtime, dict) else None
    if not isinstance(expected, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", expected):
        raise MeasurementError("installation receipt names no binary")
    descriptor, size = _open_installed_binary(runtime_path, limit)
    try:
        digest = hashlib.sha256()
        for chunk in _read_bounded(descriptor, size, BINARY_CHUNK):
            digest.update(chunk)
    finally:
        os.close(descriptor)
    actual = "sha256:" + digest.hexdigest()
    if actual != expected:
        raise MeasurementError("installed binary does not match its receipt")
    return actual


def file_has_debug_marker(path, limit=MAX_BINARY_BYTES, chunk_size=BINARY_CHUNK):
    descriptor, size = _open_installed_binary(path, limit)
    try:
        return _contains_debug_marker(descriptor, size, chunk_size)
    finally:
        os.close(descriptor)


def assert_release_binaries(data):
    """Refuse a debug build or a link presented to the release gate."""
    try:
        entries = sorted((Path(data) / "bin").iterdir(), key=lambda item: item.name)
    except OSError as error:
        raise MeasurementError("installed binary is unreadable") from error
    saw_runtime = False
    checked = 0
    for path in entries:
        try:
            info = path.lstat()
        except OSError as error:
            raise MeasurementError("installed binary is unreadable") from error
        is_runtime = path.name == "elastos"
        provider_name = path.name.endswith(("-provider", "-adapter", "-exit"))
        executable = bool(info.st_mode & 0o111)
        if not is_runtime and not executable and not provider_name:
            continue
        if stat.S_ISLNK(info.st_mode) or not stat.S_ISREG(info.st_mode):
            raise MeasurementError("installed binary is not a regular file")
        if is_runtime:
            saw_runtime = True
        if file_has_debug_marker(path):
            raise MeasurementError("installed binary is a debug build")
        checked += 1
    if not saw_runtime or checked == 0:
        raise MeasurementError("installation receipt names no binary")
