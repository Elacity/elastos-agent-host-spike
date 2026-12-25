"""What the operating system says about the memory that a running Home has locked, so that it never goes to swap."""
import contextlib
import ctypes
import mmap
import re
import subprocess
import sys
import time
from pathlib import Path

from v3home import NoResult

PAGE, MAC = mmap.PAGESIZE, sys.platform == "darwin"
SYSTEM = ctypes.CDLL("/usr/lib/libSystem.B.dylib") if MAC else None


class Region(ctypes.Structure):
    """struct proc_regioninfo of macOS (sys/proc_info.h)."""
    _fields_ = [(name, ctypes.c_uint32) for name in ("protection", "max_protection", "inheritance", "flags")] + [
        ("offset", ctypes.c_uint64)] + [(name, ctypes.c_uint32) for name in (
            "behavior", "locks", "tag", "resident", "now_private", "swapped", "dirtied", "references", "depth", "share",
            "private", "shared", "object", "level")] + [("address", ctypes.c_uint64), ("size", ctypes.c_uint64)]


def locked(pid):
    """[(address, size, whether a child process gets it, whether a crash file gets it)] of the memory this process has
    locked. macOS has no answer to the last question: None. A process that has ended has none."""
    return locked_on_a_mac(pid) if MAC else locked_on_linux(pid)


def locked_on_a_mac(pid):
    at, found = 0, []
    while True:
        region = Region()
        size = SYSTEM.proc_pidinfo(pid, 7, ctypes.c_uint64(at), ctypes.byref(region), ctypes.sizeof(region))
        if size != ctypes.sizeof(region):  # PROC_PIDREGIONINFO: behind the last one
            return found
        if region.locks:
            found.append((region.address, region.size, region.inheritance != 2, None))  # 2: VM_INHERIT_NONE
        at = region.address + region.size


def locked_on_linux(pid):
    """Linux tells it twice, as one sum and region by region. The two have to agree. A process that lets nobody look at it,
    as the worker of an app does, still tells the sum."""
    for _ in range(20):
        try:
            found = regions_on_linux(pid)
            total = re.search(r"^VmLck:\s*(\d+) kB$", Path(f"/proc/{pid}/status").read_text(), re.M)
        except (FileNotFoundError, ProcessLookupError):
            return []
        if int(total[1] if total else 0) * 1024 == sum(size for _, size, _, _ in found or ()):
            return found or []
        time.sleep(0.1)  # it locked or released a page between the two answers
    raise NoResult(f"process {pid}: Linux says {total and total[1]} kB are locked, and lists {found}")


def regions_on_linux(pid):
    """The locked regions, or None when this test may not see them."""
    found, place = [], None
    try:
        lines = Path(f"/proc/{pid}/smaps").read_text().splitlines()
    except PermissionError:
        return None
    for line in lines:
        if line.startswith("VmFlags:"):
            flags = line.split()[1:]
            if "lo" in flags:
                found.append((*place, "dc" not in flags, "dd" not in flags))
        elif re.match(r"[0-9a-f]+-[0-9a-f]+ ", line):
            start, end = (int(part, 16) for part in line.split()[0].split("-"))
            place = start, end - start
    return found


def held(pid, address, size):
    """These bytes of the memory of a process that this test started. Linux only: macOS lets nobody look."""
    with open(f"/proc/{pid}/mem", "rb") as memory:
        memory.seek(address)
        return memory.read(size)


def copies(pid, secret):
    """Where else in the memory of such a process these bytes are: [the region's name]. Linux only."""
    found = []
    for line in Path(f"/proc/{pid}/maps").read_text().splitlines():
        place, rights, *_, name = (line + " -").split()[:7]
        start, end = (int(part, 16) for part in place.split("-"))
        if not rights.startswith("rw") or "[v" in line:
            continue
        with contextlib.suppress(OSError):  # it went away while we looked
            found += [name] * held(pid, start, end - start).count(secret)
    return found


def opens(stored, begins):
    """right() for on_disk.windows(): whether these 32 bytes are the key of this stored file, whose text begins so.
    The file is ELENCF01, a 1, a nonce of 12 bytes and AES-256-GCM: its first 16 bytes are the text plus one AES block."""
    assert stored[:9] == b"ELENCF01\x01" and len(begins) >= 16, "this is not a stored file as the test knows it"
    counter = stored[9:21] + (2).to_bytes(4, "big")
    block = bytes(a ^ b for a, b in zip(stored[21:37], begins))
    return lambda key: aes(key, counter) == block


def aes(key, block):
    """One block of AES-256."""
    if MAC:
        out, moved = ctypes.create_string_buffer(16), ctypes.c_size_t()
        code = SYSTEM.CCCrypt(
            0, 0, 2, key, ctypes.c_size_t(32), None, block, ctypes.c_size_t(16), out, ctypes.c_size_t(16), ctypes.byref(moved))
        assert code == 0 and moved.value == 16, f"macOS did not encrypt: {code}"
        return out.raw
    return subprocess.run(["openssl", "enc", "-aes-256-ecb", "-nopad", "-K", key.hex()], input=block,
                          capture_output=True, check=True).stdout
