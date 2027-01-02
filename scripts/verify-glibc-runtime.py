#!/usr/bin/env python3
"""Check the Linux Runtime that uses the system's own C library.

Beside its static Runtime, which runs on every Linux system, a release can have
a second one: only a program that uses the system's C library can load a signed
connection module. It is linked with glibc 2.35 and starts with every version
that has the symbols it asks for. This check reads the ELF file itself, so that
the build host, CI and the operator's Mac give one answer.
"""
import argparse
import importlib.util
from pathlib import Path
import struct

spec = importlib.util.spec_from_file_location(
    "linux_package", Path(__file__).with_name("verify-linux-arm64-package.py"))
linux_package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(linux_package)

BASELINE = ".".join(map(str, linux_package.GLIBC_MAX))
MACHINES = {"x86_64-linux": (62, "/lib64/ld-linux-x86-64.so.2"),
            "aarch64-linux": (183, "/lib/ld-linux-aarch64.so.1")}
# Every one of them comes with glibc itself or with its packages' own needs.
SYSTEM_LIBRARIES = {"libc.so.6", "libm.so.6", "libgcc_s.so.1", "libdl.so.2", "libpthread.so.0", "librt.so.1"}
PT_INTERP, SHT_DYNAMIC, SHT_DYNSYM = 3, 6, 11
DT_NEEDED, DT_RPATH, DT_RUNPATH = 1, 15, 29


def table(blob, offset, size, count, form):
    if size != struct.calcsize(form) or not count or offset + size * count > len(blob):
        raise ValueError("invalid ELF table")
    return [struct.unpack_from(form, blob, offset + index * size) for index in range(count)]


def text(data, offset):
    end = data.find(b"\0", offset)
    if end < 0:
        raise ValueError("unterminated ELF name")
    return data[offset:end].decode("ascii")


def check(blob, platform):
    """The glibc versions this Runtime asks for; ValueError when it is not that program."""
    machine, loader = MACHINES[platform]
    versions = linux_package.glibc_requirements(blob, machine)
    segments = table(blob, *struct.unpack_from("<Q", blob, 32), *struct.unpack_from("<HH", blob, 54), "<IIQQQQQQ")
    loaders = [text(blob, segment[2]) for segment in segments if segment[0] == PT_INTERP]
    if loaders != [loader]:
        raise ValueError(f"expected the program loader {loader}, found {', '.join(loaders) or 'none'}")
    sections = table(blob, *struct.unpack_from("<Q", blob, 40), *struct.unpack_from("<HH", blob, 58), "<IIQQQQIIQQ")

    def rows(kind, form):
        """The rows of the one section of this kind, and the names they point into."""
        section, = [entry for entry in sections if entry[1] == kind] or [None]
        if section is None or section[6] >= len(sections):
            raise ValueError("missing ELF dynamic section")
        names = sections[section[6]]
        return (table(blob, section[4], struct.calcsize(form), section[5] // struct.calcsize(form), form),
                blob[names[4]:names[4] + names[5]])

    entries, names = rows(SHT_DYNAMIC, "<QQ")
    needed = {text(names, value) for tag, value in entries if tag == DT_NEEDED}
    foreign = needed - SYSTEM_LIBRARIES - {Path(loader).name}
    if foreign:
        raise ValueError("needs a library that a system may not have: " + ", ".join(sorted(foreign)))
    if "libc.so.6" not in needed or not versions:
        raise ValueError("does not use the system's C library")
    if any(tag in (DT_RPATH, DT_RUNPATH) for tag, _ in entries):
        raise ValueError("names its own library folder")
    symbols, names = rows(SHT_DYNSYM, "<IBBHQQ")
    if not any(section == 0 and text(names, name) == "dlopen" for name, _, _, section, _, _ in symbols):
        raise ValueError("cannot load a connection module: it never asks for dlopen")
    return versions


def oldest_system(blob, platform):
    """The oldest glibc this Runtime starts with, as a release names it: `major.minor`."""
    newest = check(blob, platform)[-1].removeprefix("GLIBC_")
    if newest.count(".") != 1:
        raise ValueError(f"unexpected newest glibc version {newest}")
    return newest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", choices=MACHINES, required=True)
    parser.add_argument("program", type=Path)
    args = parser.parse_args()
    try:
        oldest = oldest_system(args.program.read_bytes(), args.platform)
    except (OSError, ValueError, struct.error) as error:
        parser.exit(1, f"{args.program.name}: {error}\n")
    print(f"{args.program.name}: loads modules on {args.platform} with glibc {oldest} or newer")


if __name__ == "__main__":
    main()
