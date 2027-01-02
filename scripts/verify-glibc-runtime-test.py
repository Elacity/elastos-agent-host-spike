#!/usr/bin/env python3
"""Compile-free programs for the check of the Runtime that uses the system's C library."""
import importlib.util
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("verify-glibc-runtime.py")
spec = importlib.util.spec_from_file_location("glibc_runtime", SCRIPT)
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


def glibc_program(platform="x86_64-linux", versions=("GLIBC_2.17", "GLIBC_2.34"), loader=None,
                  needed=("libgcc_s.so.1", "libm.so.6", "libc.so.6"), symbols=("dlsym", "dlopen"),
                  defined=("main",), extra=(), trailer=b""):
    """The smallest file with what a dynamically linked program tells its system."""
    machine, own_loader = gate.MACHINES[platform]
    loader = own_loader if loader is None else loader
    names = bytearray(b"\0")

    def name(value):
        names.extend(value.encode() + b"\0")
        return len(names) - len(value) - 1

    dynamic = b"".join(struct.pack("<QQ", gate.DT_NEEDED, name(library)) for library in needed)
    dynamic += b"".join(struct.pack("<QQ", tag, name("$ORIGIN")) for tag in extra) + bytes(16)
    dynsym = bytes(24)
    for section, group in ((0, symbols), (1, defined)):
        for symbol in group:
            dynsym += struct.pack("<IBBHQQ", name(symbol), 0x12, 0, section, 0, 0)
    verneed = b""
    if versions:
        verneed = struct.pack("<HHIII", 1, len(versions), name("libc.so.6"), 16, 0)
        for index, version in enumerate(versions):
            following = 16 if index + 1 < len(versions) else 0
            verneed += struct.pack("<IHHII", 0, 0, index + 2, name(version), following)
    interpreter = loader.encode() + b"\0" if loader else b""
    body, sections = bytearray(), [bytes(64)]
    base = 64 + 56
    for kind, data, link, info, entry in ((3, bytes(names), 0, 0, 0), (gate.SHT_DYNAMIC, dynamic, 1, 0, 16),
                                          (gate.SHT_DYNSYM, dynsym, 1, 1, 24),
                                          (0x6FFFFFFE, verneed, 1, 1 if versions else 0, 0), (1, interpreter, 0, 0, 0)):
        if not data:
            continue
        sections.append(struct.pack("<IIQQQQIIQQ", 0, kind, 0, 0, base + len(body), len(data), link, info, 8, entry))
        body += data
    header = bytearray(64)
    header[:7] = b"\x7fELF\x02\x01\x01"
    struct.pack_into("<HHI", header, 16, 3, machine, 1)
    struct.pack_into("<QQ", header, 32, 64, base + len(body))
    struct.pack_into("<HHHHHH", header, 52, 64, 56, 1, 64, len(sections), 0)
    at = base + len(body) - len(interpreter)
    segment = struct.pack("<IIQQQQQQ", gate.PT_INTERP if loader else 1, 4, at, at, at, len(interpreter),
                          len(interpreter), 1)
    return bytes(header) + segment + bytes(body) + b"".join(sections) + trailer


class GlibcRuntimeTests(unittest.TestCase):
    def test_a_program_for_the_baseline_is_accepted_on_both_processors(self):
        for platform, (_, loader) in gate.MACHINES.items():
            with self.subTest(platform=platform):
                self.assertEqual(gate.check(glibc_program(platform), platform), ["GLIBC_2.17", "GLIBC_2.34"])
                named = glibc_program(platform, needed=("libc.so.6", Path(loader).name), versions=("GLIBC_2.35",))
                self.assertEqual(gate.check(named, platform), ["GLIBC_2.35"])

    def test_the_newest_version_it_asks_for_is_the_oldest_system_it_starts_on(self):
        blob = glibc_program(versions=("GLIBC_2.34", "GLIBC_2.9", "GLIBC_2.2.5"))
        self.assertEqual(gate.check(blob, "x86_64-linux"), ["GLIBC_2.2.5", "GLIBC_2.9", "GLIBC_2.34"])
        self.assertEqual(gate.oldest_system(blob, "x86_64-linux"), "2.34")
        with self.assertRaisesRegex(ValueError, "2.2.5"):
            gate.oldest_system(glibc_program(versions=("GLIBC_2.2.5",)), "x86_64-linux")

    def test_every_other_program_is_refused_with_its_reason(self):
        for reason, blob in {
            "requires GLIBC_2.38; target supports GLIBC_2.35": glibc_program(versions=("GLIBC_2.38",)),
            "expected an x86-64 executable": glibc_program("aarch64-linux"),
            "expected the program loader": glibc_program(loader=""),
            "found /lib/ld-musl-x86_64.so.1": glibc_program(loader="/lib/ld-musl-x86_64.so.1"),
            "may not have: libssl.so.3": glibc_program(needed=("libc.so.6", "libssl.so.3")),
            "may not have: libstdc": glibc_program(needed=("libc.so.6", "libstdc++.so.6")),
            "does not use the system's C library": glibc_program(needed=("libm.so.6",)),
            "never asks for dlopen": glibc_program(symbols=("dlsym",)),
            "never asks for dlopen ": glibc_program(symbols=("dlsym",), defined=("dlopen",)),
            "names its own library folder": glibc_program(extra=(gate.DT_RUNPATH,)),
            "names its own library folder ": glibc_program(extra=(gate.DT_RPATH,)),
            "expected a little-endian ELF64 executable": b"#!/bin/sh\n" * 20,
        }.items():
            with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, reason.strip().replace("+", ".")):
                gate.check(blob, "x86_64-linux")
        self.assertRaisesRegex(ValueError, "does not use the system's C library",
                               gate.check, glibc_program(versions=()), "x86_64-linux")

    def test_a_damaged_file_is_refused_and_never_read_past_its_end(self):
        blob = glibc_program()
        for length in range(0, len(blob), 7):
            with self.subTest(length=length), self.assertRaises((ValueError, struct.error)):
                gate.check(blob[:length], "x86_64-linux")

    def test_the_command_answers_with_its_exit_code(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "elastos-x86_64-linux-glibc"
            for blob, code, words in ((glibc_program(), 0, "loads modules on x86_64-linux with glibc 2.34 or newer"),
                                      (glibc_program(loader=""), 1, "expected the program loader"),
                                      (b"", 1, "expected a little-endian ELF64 executable")):
                path.write_bytes(blob)
                result = subprocess.run([sys.executable, "-I", "-S", str(SCRIPT), "--platform", "x86_64-linux", str(path)],
                                        capture_output=True, text=True)
                self.assertEqual(result.returncode, code, result.stderr)
                self.assertIn(words, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
