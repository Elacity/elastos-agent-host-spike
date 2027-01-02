"""Bounded subprocess waits for isolated, stdlib-only test fixtures."""

import math
import os
import signal
import subprocess
import time

SCALE_ENV = "ELASTOS_TEST_SUBPROCESS_TIMEOUT_SCALE"
MAX_SCALE = 20.0


def timeout_scale(environ=None):
    value = (os.environ if environ is None else environ).get(SCALE_ENV, "")
    try:
        scale = float(value) if value else 1.0
    except ValueError:
        raise ValueError(f"{SCALE_ENV} must be a finite number from 1 to {MAX_SCALE}") from None
    if not math.isfinite(scale) or not 1 <= scale <= MAX_SCALE:
        raise ValueError(f"{SCALE_ENV} must be a finite number from 1 to {MAX_SCALE}")
    return scale


def scaled_timeout(base, environ=None):
    if not math.isfinite(base) or base <= 0:
        raise ValueError("base timeout must be finite and positive")
    return base * timeout_scale(environ)


class SubprocessTimeoutError(subprocess.TimeoutExpired):
    def __init__(self, cmd, base_timeout, scale, elapsed, label=None, output=None, stderr=None):
        super().__init__(cmd, base_timeout * scale, output=output, stderr=stderr)
        self.label = label or str(cmd[0] if isinstance(cmd, (list, tuple)) else cmd)
        self.elapsed = elapsed
        self.base_timeout = base_timeout
        self.scale = scale

    def __str__(self):
        message = (f"{self.label}: command {self.cmd!r} timed out after {self.elapsed:.2f}s; "
                   f"ceiling {self.timeout:.2f}s ({self.base_timeout:g} * {self.scale:g})")
        for name, data in (("stdout", self.output), ("stderr", self.stderr)):
            if data:
                if isinstance(data, bytes):
                    data = data.decode(errors="replace")
                message += f"\n{name} (tail):\n" + "\n".join(data.splitlines()[-20:])[-4000:]
        return message


def stop_subprocess(proc):
    """Kill the fixture group and bound drainage even if an escaped writer lives."""
    try:
        if os.name == "posix":
            os.killpg(proc.pid, signal.SIGKILL)
        else:
            proc.kill()
    except (ProcessLookupError, PermissionError):  # macOS says the second when only ended programs are left in the group
        pass
    try:
        return proc.communicate(timeout=5)
    except subprocess.TimeoutExpired as error:
        for stream in (proc.stdin, proc.stdout, proc.stderr):
            if stream is not None:
                stream.close()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass
        return error.output, error.stderr


def wait_process_stopped(pid, timeout=5):
    """Wait for exit or a stopped orphan, including Linux reaping races."""
    deadline = time.monotonic() + scaled_timeout(timeout)
    has_proc = os.path.isdir("/proc/self")
    while True:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        if has_proc:
            try:
                with open(f"/proc/{pid}/stat", encoding="utf-8", errors="replace") as stat:
                    text = stat.read()
            except (FileNotFoundError, ProcessLookupError):
                return True
            _, separator, state = text.rpartition(") ")
            if separator and state[:1] in ("Z", "X", "x"):
                return True
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return False
        time.sleep(min(0.05, remaining))


def run_subprocess(cmd, *, timeout, label=None, **kwargs):
    ceiling = scaled_timeout(timeout)
    scale = ceiling / timeout
    data = kwargs.pop("input", None)
    check = kwargs.pop("check", False)
    if data is not None:
        if "stdin" in kwargs:
            raise ValueError("stdin and input arguments may not both be used")
        kwargs["stdin"] = subprocess.PIPE
    if kwargs.pop("capture_output", False):
        if "stdout" in kwargs or "stderr" in kwargs:
            raise ValueError("stdout and stderr may not be used with capture_output")
        kwargs.update(stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    started = time.monotonic()
    proc = subprocess.Popen(cmd, start_new_session=(os.name == "posix"), **kwargs)
    try:
        stdout, stderr = proc.communicate(input=data, timeout=ceiling)
    except subprocess.TimeoutExpired as error:
        stdout, stderr = stop_subprocess(proc)
        raise SubprocessTimeoutError(cmd, timeout, scale, time.monotonic() - started,
                                     label, stdout or error.output, stderr or error.stderr) from None
    except BaseException:
        stop_subprocess(proc)
        raise
    result = subprocess.CompletedProcess(cmd, proc.returncode, stdout, stderr)
    if check:
        result.check_returncode()
    return result


def wait_subprocess(proc, *, timeout, label=None):
    """Wait for an existing child; its owner retains the cleanup policy."""
    ceiling = scaled_timeout(timeout)
    started = time.monotonic()
    try:
        return proc.wait(timeout=ceiling)
    except subprocess.TimeoutExpired:
        raise SubprocessTimeoutError(proc.args, timeout, ceiling / timeout,
                                     time.monotonic() - started, label) from None
