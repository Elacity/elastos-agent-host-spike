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
INSTALL_RUNTIME_KEYS = frozenset({"built_sha256", "installed_sha256", "parity"})
SHA256_RE = re.compile(r"sha256:[0-9a-f]{64}")
ROLE = re.compile(r"[a-z0-9_]{1,32}")
PLATFORM = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")
_LIB = None


class MeasurementError(RuntimeError):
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


def default_budget_path():
    return Path(__file__).resolve().parents[1] / "elastos" / "perf-budgets.json"


def home_idle_budget_bytes(path=None, text=None):
    if text is None:
        source = Path(path) if path is not None else default_budget_path()
        try:
            text = source.read_text(encoding="utf-8")
        except (OSError, UnicodeError) as error:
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
        entry = {"role": role, "bytes": amount}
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
        if not current_path.is_file() and not peak_path.is_file():
            return None
        current = int(current_path.read_text(encoding="utf-8").strip())
        peak = int(peak_path.read_text(encoding="utf-8").strip())
    except (OSError, UnicodeError, ValueError) as error:
        raise MeasurementError("cgroup memory sample is unreadable") from error
    if current < 0 or peak < 0:
        raise MeasurementError("cgroup memory sample is unreadable")
    return {"current_bytes": current, "peak_bytes": peak}


def judge_samples(samples, *, candidate, platform, binary_sha256, require_cgroup, budgets_path=None, budgets_text=None):
    if not isinstance(platform, str) or not PLATFORM.fullmatch(platform):
        raise MeasurementError("idle memory sample names no platform")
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
        if process_rss_total != rss or process_total != process_bytes:
            raise MeasurementError("idle memory sample is incomplete")
        if require_cgroup and (type(cgroup) is not int or cgroup < 0):
            raise MeasurementError("cgroup memory sample is unreadable")
        if not require_cgroup and cgroup is not None:
            raise MeasurementError("cgroup memory sample is unexpected")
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
            "processes": processes,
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


SAFE_BINARY_NAME = re.compile(r"[a-z0-9]+(?:-[a-z0-9]+)*")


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
    names = set()
    try:
        manifest = strict_json_loads(source.read_text(encoding="utf-8"), "component manifest")
    except (OSError, UnicodeError, MeasurementError):
        manifest = None
    if isinstance(manifest, dict):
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
        path.lstat()
    except FileNotFoundError as error:
        raise MeasurementError("build provenance receipt is missing") from error
    except OSError as error:
        raise MeasurementError("build provenance receipt is unreadable") from error
    descriptor, size = _open_regular_file(path, MAX_PROVENANCE_BYTES, "build provenance receipt")
    try:
        raw = b"".join(_read_bounded(descriptor, size, BINARY_CHUNK, "build provenance receipt"))
    finally:
        os.close(descriptor)
    try:
        text = raw.decode("utf-8")
    except UnicodeError as error:
        raise MeasurementError("build provenance receipt is unreadable") from error
    parsed = strict_json_loads(text, "build provenance receipt")
    if (not isinstance(parsed, dict)
            or parsed.get("schema") != PROVENANCE_SCHEMA
            or not isinstance(parsed.get("binaries"), dict)
            or not parsed["binaries"]):
        raise MeasurementError("build provenance receipt is invalid")
    return parsed["binaries"]


def _check_installation_receipt_conflict(root, runtime_digest):
    """Refuse an installation receipt that declares conflicting or unexpected runtime metadata."""
    path = Path(root) / "receipts" / "source-home-installation.json"
    try:
        path.lstat()
    except FileNotFoundError:
        return
    except OSError as error:
        raise MeasurementError("installation receipt is unreadable") from error
    descriptor, size = _open_regular_file(path, MAX_PROVENANCE_BYTES, "installation receipt")
    try:
        raw = b"".join(_read_bounded(descriptor, size, BINARY_CHUNK, "installation receipt"))
    finally:
        os.close(descriptor)
    try:
        text = raw.decode("utf-8")
    except UnicodeError as error:
        raise MeasurementError("installation receipt is unreadable") from error
    parsed = strict_json_loads(text, "installation receipt")
    if not isinstance(parsed, dict) or not set(parsed).issubset(INSTALL_KEYS):
        raise MeasurementError("installation receipt conflicts with release build provenance")
    if "schema" in parsed and parsed.get("schema") != INSTALL_SCHEMA:
        raise MeasurementError("installation receipt conflicts with release build provenance")
    runtime = parsed.get("runtime")
    if (not isinstance(runtime, dict)
            or set(runtime) != INSTALL_RUNTIME_KEYS
            or runtime.get("parity") is not True
            or runtime.get("built_sha256") != runtime_digest
            or runtime.get("installed_sha256") != runtime_digest):
        raise MeasurementError("installation receipt conflicts with release build provenance")


EXECUTABLE_PATH = re.compile(r"capsules/[a-z0-9]+(?:-[a-z0-9]+)*(?:/[A-Za-z0-9._-]+)+")


def _executable_path(relative):
    return (isinstance(relative, str) and len(relative) <= 512 and EXECUTABLE_PATH.fullmatch(relative) is not None
            and not any(part in (".", "..") for part in relative.split("/")))


def assert_release_binaries(data, required_binaries=None, executables=None):
    """Refuse any binary missing shipped release provenance, or any link in place of one.

    `executables` maps each native executable found inside an installed capsule
    (a path under capsules/) to its component name. Each is held to the same
    release record as a bin/ binary; its record is keyed by that path.
    """
    root = Path(data)
    executables = dict(executables or {})
    if not all(_executable_path(path) and isinstance(name, str) for path, name in executables.items()):
        raise MeasurementError("installed binary is unreadable")
    try:
        entries = sorted((root / "bin").iterdir(), key=lambda item: item.name)
    except OSError as error:
        raise MeasurementError("installed binary is unreadable") from error
    binaries = {path.name: path for path in entries if _release_binary_name(path.name)}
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
    display = executables
    provenance = _read_build_provenance(root)
    for name, actual in sorted(digests.items()):
        entry = provenance.get(name)
        if not isinstance(entry, dict):
            raise MeasurementError(_binary_provenance_error(name, "has no build provenance", display))
        expected = entry.get("sha256")
        if not isinstance(expected, str) or not SHA256_RE.fullmatch(expected) or expected != actual:
            raise MeasurementError(_binary_provenance_error(name, "does not match its build provenance", display))
        profile = entry.get("cargo_profile")
        if profile == "dev":
            raise MeasurementError(_binary_provenance_error(name, "is a debug build", display))
        if profile != "release":
            raise MeasurementError(_binary_provenance_error(name, "is not a release build", display))
        if entry.get("release_settings") != "shipped" or entry.get("profile_overrides") != []:
            raise MeasurementError(_binary_provenance_error(name, "did not use shipped release settings", display))
    missing_recorded = []
    for name in provenance:
        if not isinstance(name, str) or not name or name in (".", ".."):
            raise MeasurementError("build provenance receipt is invalid")
        if "/" in name and not _executable_path(name):
            raise MeasurementError("build provenance receipt is invalid")
        if name not in digests:
            missing_recorded.append(display.get(name, name))
    if missing_recorded:
        raise MeasurementError(_missing_release_binaries(sorted(missing_recorded)))
    extra_recorded = sorted(name for name in digests if name not in provenance)
    if extra_recorded:
        raise MeasurementError(_binary_provenance_error(extra_recorded[0], "has no build provenance", display))
    _check_installation_receipt_conflict(root, digests["elastos"])
