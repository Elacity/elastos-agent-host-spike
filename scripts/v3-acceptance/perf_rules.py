"""Checks shared by the measurement and the independent reading of its rounds."""
import re


def compiled_during_open(steps):
    """A prepared start fails. A cold start needs a measured compile step."""
    compiled = None
    if not isinstance(steps, list):
        return None
    for step in steps:
        if not isinstance(step, dict):
            continue
        if step.get("name") == "runtime-prepared":
            return False
        ms = step.get("ms")
        if step.get("name") == "runtime-compiled" and type(ms) in (int, float) and 0 <= ms < float("inf"):
            compiled = True
    return compiled


def cold_start(row):
    """Both the recorded flag and the underlying timing must confirm a cold start."""
    flag, measured = row.get("compiled_during_open"), compiled_during_open(row.get("steps"))
    if flag is False or measured is False:
        return False
    return True if flag is True and measured is True else None


def runtime_for(system_glibc, minimum):
    """Follow install.sh system_has_glibc, comparing the major and minor as numbers."""
    def version(text):
        if not isinstance(text, str) or not re.fullmatch(r"[0-9]+[.][0-9]+", text):
            raise ValueError("missing or invalid glibc version")
        return tuple(map(int, text.split(".")))

    if minimum is None:
        return "primary"
    needed = version(minimum)
    return "glibc" if system_glibc != "" and version(system_glibc) >= needed else "primary"
