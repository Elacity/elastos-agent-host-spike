#!/usr/bin/env python3
"""Build the image of a computer that runs only ElastOS (docs/ONLY_ELASTOS.md).

It takes an installed Home that nobody has started yet, the first program
(elastos-fixed-host-init), a Linux kernel with its drivers, and the start
program GRUB. It writes to the folder --out:

  elastos-VERSION-MACHINE.upd   the whole system as one signed file. This is also
                                the update for a computer that runs an earlier one
  elastos-VERSION-MACHINE.img   a disk with that system (only with --disk)
  elastos-VERSION-MACHINE.stick a small disk that carries the update (with --stick)

The disk has four parts: elastos-start (GRUB and its start words), elastos-a and
elastos-b (one system each, read-only) and elastos-people (people's files).

Everything happens in files: it needs no administrator, mounts nothing and
never writes to a disk of this computer. Needs Linux with squashfs-tools,
e2fsprogs, zstd and GRUB's modules for the machine. Standard library only.
"""
import argparse
import gzip
import hashlib
import importlib.util
import json
import os
import re
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import uuid
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
DOMAIN = "elastos.fixed-host.image.v1"
MARK = b"ELASTOS1"
BLOCK, SECTOR, MIB = 4096, 512, 1 << 20
START, SLOT = 64 * MIB, 1024 * MIB
UPDATE_NAME = "ELASTOS.UPD"
MACHINES = {"aarch64": ("arm64-efi", "BOOTAA64.EFI", 183), "x86_64": ("x86_64-efi", "BOOTX64.EFI", 62)}
# What a release brings. Everything else in Home's folder belongs to people.
RELEASE = ("libexec", "tools", "scripts", "components.json", "model-catalog.json", "sources.json",
           "ElastOS/SystemServices/Publisher/release.json", "ElastOS/SystemServices/Publisher/release-head.json")
DATA = "/people/elastos"  # Home's folder on the box, as the first program lays it out
GRUB_MODULES = ("part_gpt fat squash4 gzio linux loadenv regexp probe normal test echo configfile "
                "minicmd reboot halt all_video").split()
# GRUB reads this at every start, from the disk that it came from. "try" counts once: it is cleared before that system
# starts.
WORDS = """set timeout=0
regexp --set=1:disk '^([^,]+),' "$root"
set state="($disk,gpt1)/elastos/state"
probe --set=part --part-uuid ($disk,gpt1)
load_env --file "$state" good try other
function start {
  if [ "$1" = b ]; then set from="($disk,gpt3)"; else set from="($disk,gpt2)"; fi
  if linux "$from/boot/kernel" elastos.slot=$1 elastos.trying=$2 elastos.part=$part %(kernel)s; then
    if initrd "$from/boot/start"; then boot; fi
  fi
}
if [ "$try" = a -o "$try" = b ]; then
  set now="$try"
  set try=
  save_env --file "$state" try
  start "$now" 1
fi
start "$good" 0
if [ "$other" = good ]; then
  if [ "$good" = b ]; then start a 0; else start b 0; fi
fi
echo "This computer finds no system that it can start."
"""
KERNEL = "panic=10 quiet loglevel=3 console=tty0 console=ttyS0 console=ttyAMA0 console=hvc0"


class Stop(Exception):
    pass


def run(*words, **options):
    done = subprocess.run([str(word) for word in words], capture_output=True, **options)
    if done.returncode:
        raise Stop(f"{words[0]} failed: {done.stderr.decode(errors='replace').strip()[-600:]}")
    return done.stdout


def other_script(path):
    spec = importlib.util.spec_from_file_location(path.stem.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# -- the drivers -------------------------------------------------------------------------------------------------------
def right_kernel(modules):
    """Home needs Linux 6.2 for the list of places. From 6.11 on, Linux for ARM gives the time to Home's programs only by
    a system call that is not on the list. Home does not open there."""
    release = Path(modules).resolve().name
    number = re.match(r"(\d+)\.(\d+)", release)
    if not number or not (6, 2) <= tuple(map(int, number.groups())) < (6, 11):
        raise Stop(f"Home on the box runs with Linux 6.2 to 6.10; these modules are for {release}")


def driver_names(path):
    rows = [row.split("#")[0].strip() for row in Path(path).read_text().splitlines()]
    return [row for row in rows if row]


def drivers(modules, names):
    """[(file name, bytes)] of these drivers and all they need, in the order to load. A driver inside the kernel
    needs nothing. One that this kernel does not have is named and left out."""
    needs, builtin, chosen, missing = {}, set(), {}, []
    key = lambda path: re.sub(r"\.ko(\.\w+)?$", "", os.path.basename(path)).replace("-", "_")
    for row in (modules / "modules.dep").read_text().splitlines():
        path, _, rest = row.partition(":")
        needs[key(path)] = (path, [key(one) for one in rest.split()])
    for row in (modules / "modules.builtin").read_text().splitlines():
        builtin.add(key(row))

    def take(name):
        if name in chosen or name in builtin:
            return
        if name not in needs:
            missing.append(name)
            return
        path, rest = needs[name]
        for one in rest:
            take(one)
        chosen[name] = modules / path

    for name in names:
        take(name.replace("-", "_"))
    files = []
    for name, path in chosen.items():
        data = path.read_bytes()
        if path.suffix == ".zst":
            data = run("zstd", "-dc", path)
        elif path.suffix != ".ko":
            raise Stop(f"{path}: this builder reads .ko and .ko.zst only")
        files.append((f"{name}.ko", data))
    return files, missing


def start_archive(init, files):
    """What the kernel unpacks into memory: the first program and the drivers that it needs to find the disk."""
    archive = other_script(HERE / "build-exec-initrd.py").Archive()
    for folder in (".", "dev", "proc", "sys", "system", "drivers"):
        archive.directory(folder)
    archive.char_device("dev/console", 5, 1, 0o600)
    archive.file("init", init, 0o755)
    archive.file("drivers/order", "".join(name + "\n" for name, _ in files).encode())
    for name, data in files:
        archive.file(f"drivers/{name}", data)
    return gzip.compress(archive.finish(), 9, mtime=0)


# -- the system --------------------------------------------------------------------------------------------------------
def raw_key(name):
    """The 32 bytes in a did:key name with an Ed25519 key."""
    letters, number = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz", 0
    for letter in name.removeprefix("did:key:z"):
        number = number * 58 + letters.index(letter)
    raw = number.to_bytes(34, "big")
    if raw[:2] != b"\xed\x01" or not name.startswith("did:key:z"):
        raise Stop(f"{name} is not the name of a maker")
    return raw[2:]


def static_program(path, machine):
    data = Path(path).read_bytes()
    if data[:5] != b"\x7fELF\x02" or struct.unpack_from("<H", data, 18)[0] != MACHINES[machine][2]:
        raise Stop(f"{path} is not a program for {machine}")
    first, size, count = struct.unpack_from("<Q", data, 32)[0], *struct.unpack_from("<HH", data, 54)
    if any(struct.unpack_from("<I", data, first + index * size)[0] == 3 for index in range(count)):
        raise Stop(f"{path} needs a loader, and the image has none")
    return data


def release_parts(home):
    """The parts that the box shows read-only in Home's folder. The programs and the signed archives of the apps stand
    there one by one: Home keeps files of its own beside them. Nothing that is written there can run."""
    parts = [f"{folder}/{one.name}" for folder in ("bin", "capsules/.archives")
             for one in sorted((home / folder).glob("[!.]*")) if one.is_file()]
    parts += [name for name in RELEASE if (home / name).exists()]
    parts += [f"capsules/{one.name}" for one in sorted((home / "capsules").iterdir())
              if one.is_dir() and one.name != "by-cid" and not one.name.startswith(".")]
    for name in ("bin/elastos", "components.json", "sources.json"):
        if name not in parts:
            raise Stop(f"{home} is not an installed Home: it has no {name}")
    return parts


def recorded_apps(home, parts):
    """{app: name of its content}, as the installer of this Home has recorded it. The first program writes these rows into
    Home's own list, because the folder has another place on the box."""
    rows = home / "capsules/install-cids.json"
    known = json.loads(rows.read_text()) if rows.is_file() else {}
    return {os.path.basename(folder): name for folder, name in sorted(known.items())
            if os.path.dirname(folder) == str((home / "capsules").resolve())
            and f"capsules/{os.path.basename(folder)}" in parts}


def lay_out(tree, options, image):
    """The files of the read-only system."""
    for folder in ("boot", "dev", "elastos", "etc", "people", "proc", "run", "sbin", "sys", "tmp"):
        (tree / folder).mkdir()
    init = static_program(options.init, options.machine)
    (tree / "sbin/elastos-fixed-host-init").write_bytes(init)
    (tree / "sbin/elastos-fixed-host-init").chmod(0o755)
    files, missing = drivers(Path(options.modules), driver_names(options.drivers))
    if missing:
        print(f"this kernel has no driver {' '.join(missing)}")
    (tree / "boot/start").write_bytes(start_archive(init, files))
    kernel = Path(options.kernel).read_bytes()
    kernel = gzip.decompress(kernel) if kernel[:2] == b"\x1f\x8b" else kernel
    if kernel[:2] != b"MZ":
        raise Stop(f"{options.kernel} is not a kernel that a computer can start by itself")
    (tree / "boot/kernel").write_bytes(kernel)
    home = Path(options.home)
    for part in image["parts"]:
        source, target = home / part, tree / "elastos" / part
        target.parent.mkdir(parents=True, exist_ok=True)
        if source.is_dir():
            shutil.copytree(source, target, symlinks=True)
        else:
            shutil.copy2(source, target)
    static_program(tree / "elastos/bin/elastos", options.machine)
    # The installer wrote where the program stands. On the box it stands elsewhere.
    sources = json.loads((tree / "elastos/sources.json").read_text())
    for source in sources["sources"]:
        if source.get("install_path"):
            source["install_path"] = f"{DATA}/bin/elastos"
    (tree / "elastos/sources.json").write_text(json.dumps(sources) + "\n")
    for name, text in {
        "passwd": "root:x:0:0::/:/none\nelastos:x:1000:1000::/people:/none\n",
        "group": "root:x:0:\nelastos:x:1000:\n",
        "hosts": "127.0.0.1 localhost\n::1 localhost\n",
        "hostname": "elastos\n",
        "elastos-image.json": json.dumps(image, indent=1, sort_keys=True) + "\n",
    }.items():
        (tree / "etc" / name).write_text(text)
    (tree / "etc/resolv.conf").symlink_to("/run/resolv.conf")


def owners(tree):
    """Home's own files belong to Home's user and are closed to writing by others, as an installer leaves them. All the
    rest belongs to the system. One row of mksquashfs for each file."""
    rows = []
    for path in [tree / "elastos", *sorted((tree / "elastos").rglob("*"))]:
        name, facts = path.relative_to(tree).as_posix(), path.lstat()
        if path.is_symlink():
            raise Stop(f"{name} is a link; the image has none")
        if not re.fullmatch(r"[A-Za-z0-9._/@+-]+", name):
            raise Stop(f"{name!r} has a name that this builder does not write")
        rows.append(f"{name} m {stat.S_IMODE(facts.st_mode) & 0o755:o} 1000 1000\n")
    return "".join(rows)


def make_system(options, work):
    signer, home = json.loads(sign(options, b"{}"))["signer_did"], Path(options.home)
    parts = release_parts(home)
    image = {"version": options.version, "machine": options.machine, "made": options.made, "parts": parts,
             "apps": recorded_apps(home, parts), "trust": {signer: raw_key(signer).hex()}}
    tree, disk = work / "tree", work / "system"
    tree.mkdir()
    lay_out(tree, options, image)
    (work / "owners").write_text(owners(tree))
    run("mksquashfs", tree, disk, "-noappend", "-no-progress", "-all-root", "-pseudo-override", "-pf", work / "owners",
        "-no-xattrs", "-comp", "gzip", "-b", "128K", "-mkfs-time", options.made, "-all-time", options.made,
        "-processors", 4)
    size = disk.stat().st_size
    with disk.open("ab") as out:
        out.write(b"\0" * (-size % BLOCK))
    size = disk.stat().st_size
    payload = {"schema": "elastos.fixed-host.image/v1", "version": options.version, "machine": options.machine,
               "back_to": options.back_to, "size": size, "sha256": sha(disk)}
    canonical = json.dumps(payload, sort_keys=True, separators=(",", ":")).encode()
    words = json.dumps({"payload": payload, **json.loads(sign(options, canonical))}, sort_keys=True).encode()
    with disk.open("ab") as out:
        out.write(MARK + struct.pack("<I", len(words)) + words)
    if disk.stat().st_size + 64 * 1024 > SLOT:
        raise Stop("the system does not fit into its part of the disk")
    # The code that the computer itself uses says whether it would take this file.
    (work / "trust").write_text(json.dumps(image["trust"]))
    if shutil.which(str(options.init)) and os.uname().machine == options.machine:
        print(run(options.init, "check", disk, work / "trust").decode().strip())
    else:
        print("not checked with the computer's own code: this computer has another processor")
    return disk


def sign(options, payload):
    """`elastos sign-payload`, as every other signature of a release."""
    return run(options.signer, "sign-payload", "--domain", DOMAIN, "--key", options.key, input=payload)


def sha(path):
    digest = hashlib.sha256()
    with path.open("rb") as source:
        while part := source.read(MIB):
            digest.update(part)
    return digest.hexdigest()


# -- the disk ----------------------------------------------------------------------------------------------------------
def fat(size, files):
    """A FAT16 disk with these files, for example {"EFI/BOOT/GRUB.CFG": b"..."}. Names in the old short form. Yields
    (where, bytes) and leaves out what is empty."""
    sectors = size // SECTOR
    per = next(count for count in (4, 8, 16, 32, 64, 128) if sectors // count < 65000)
    table = (sectors // per * 2 + 4 + SECTOR - 1) // SECTOR
    first, root = 1 + 2 * table, 32
    data, bunch, chain = first + root, per * SECTOR, {0: 0xFFF8, 1: 0xFFFF}
    if not 4085 <= (sectors - data) // per < 65525:
        raise Stop("this size is not for FAT16")
    pieces, following = [], [2]

    def put(content):
        count = max(1, -(-len(content) // bunch))
        start = following[0]
        following[0] += count
        if following[0] > (sectors - data) // per:
            raise Stop("the files do not fit on the disk")
        for index in range(count):
            chain[start + index] = 0xFFFF if index == count - 1 else start + index + 1
        return start

    def row(name, start, length, folder=False):
        base, _, end = name.partition(".")
        short = name.ljust(11) if name.strip(".") == "" else base.ljust(8) + end.ljust(3)
        if len(short) != 11 or short != short.upper():
            raise Stop(f"{name} is not a short name")
        return short.encode() + struct.pack("<B14xHI", 0x10 if folder else 0x20, start, 0 if folder else length)

    def folder(tree, own, parent):
        rows = b"" if own is None else row(".", own, 0, True) + row("..", parent or 0, 0, True)
        for name, content in sorted(tree.items()):
            if isinstance(content, dict):
                place = put(b"\0" * bunch)
                pieces.append((data + (place - 2) * per, folder(content, place, own)))
                rows += row(name, place, 0, True)
            else:
                place = put(content)
                pieces.append((data + (place - 2) * per, content))
                rows += row(name, place, len(content))
        if len(rows) > bunch and own is not None:
            raise Stop("too many files in one folder")
        return rows

    tree = {}
    for path, content in files.items():
        *folders, name = path.split("/")
        at = tree
        for one in folders:
            at = at.setdefault(one, {})
        at[name] = content
    rows = folder(tree, None, None)
    head = struct.pack("<3s8sHBHBHHBHHHII", b"\xeb\x3c\x90", b"ELASTOS ", SECTOR, per, 1, 2, root * 16,
                       sectors if sectors < 65536 else 0, 0xF8, table, 63, 255, 0, 0 if sectors < 65536 else sectors)
    head += struct.pack("<BBBI11s8s", 0x80, 0, 0x29, 0x454C4153, b"NO NAME    ", b"FAT16   ")
    yield 0, head.ljust(510, b"\0") + b"\x55\xaa"
    links = b"".join(struct.pack("<H", chain[index]) for index in range(following[0]))
    for copy in range(2):
        yield (1 + copy * table) * SECTOR, links
    yield first * SECTOR, rows
    for place, content in pieces:
        yield place * SECTOR, content


def table_of_parts(sectors, parts, seed):
    """The table (GPT) at both ends of the disk: [(where, bytes)]. The numbers follow from the system itself, so the
    same system gives the same disk."""
    number = lambda text: uuid.uuid5(uuid.UUID(seed[:32]), text)
    rows = b""
    for name, kind, start, size in parts:
        rows += uuid.UUID(kind).bytes_le + number(name).bytes_le
        rows += struct.pack("<QQQ", start // SECTOR, (start + size) // SECTOR - 1, 0)
        rows += name.encode("utf-16-le").ljust(72, b"\0")
    rows = rows.ljust(128 * 128, b"\0")

    def head(own, other, at):
        first = struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, own, other, 34, sectors - 34,
                            number("disk").bytes_le, at, 128, 128, zlib.crc32(rows))
        return (first[:16] + struct.pack("<I", zlib.crc32(first)) + first[20:]).ljust(SECTOR, b"\0")

    old = b"\0" * 446 + struct.pack("<B3sB3sII", 0, b"\0\2\0", 0xEE, b"\xff" * 3, 1, min(sectors - 1, 0xFFFFFFFF))
    return [(0, old.ljust(510, b"\0") + b"\x55\xaa"), (SECTOR, head(1, sectors - 1, 2)), (2 * SECTOR, rows),
            ((sectors - 33) * SECTOR, rows), ((sectors - 1) * SECTOR, head(sectors - 1, 1, sectors - 33))]


def start_words(good="a", other="empty"):
    """The same bytes as State::write in the first program."""
    return f"# GRUB Environment Block\ngood={good}\ntry=\nother={other}\n".encode().ljust(1024, b"#")


def make_disk(options, work, system, out):
    form, name, _ = MACHINES[options.machine]
    run("grub-mkimage", "-d", options.grub, "-O", form, "-o", work / name, "-p", "/EFI/BOOT", *GRUB_MODULES)
    files = {f"EFI/BOOT/{name}": (work / name).read_bytes(),
             "EFI/BOOT/GRUB.CFG": (WORDS % {"kernel": KERNEL}).encode(),
             "ELASTOS/STATE": start_words()}
    people = options.people * MIB
    begin = {"elastos-start": MIB}
    begin["elastos-a"] = begin["elastos-start"] + START
    begin["elastos-b"] = begin["elastos-a"] + SLOT
    begin["elastos-people"] = begin["elastos-b"] + SLOT
    total = begin["elastos-people"] + people + MIB
    linux, start = "0fc63daf-8483-4772-8e79-3d69d8477de4", "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
    parts = [("elastos-start", start, begin["elastos-start"], START), ("elastos-a", linux, begin["elastos-a"], SLOT),
             ("elastos-b", linux, begin["elastos-b"], SLOT), ("elastos-people", linux, begin["elastos-people"], people)]
    with out.open("xb") as disk:
        disk.truncate(total)
        for where, data in table_of_parts(total // SECTOR, parts, sha(system)):
            disk.seek(where)
            disk.write(data)
        for where, data in fat(START, files):
            disk.seek(begin["elastos-start"] + where)
            disk.write(data)
        disk.seek(begin["elastos-a"])
        with system.open("rb") as source:
            shutil.copyfileobj(source, disk, MIB)
    (work / "people").mkdir()
    run("mke2fs", "-q", "-t", "ext4", "-L", "elastos-people", "-E",
        f"offset={begin['elastos-people']},root_owner=0:0,lazy_itable_init=1,nodiscard", "-d", work / "people", out,
        f"{people // 1024}k")


def make_stick(system, out):
    """A disk without a table that holds the update, as a person copies it to a USB stick."""
    content = system.read_bytes()
    size = max(32 * MIB, (len(content) // MIB + 8) * MIB)
    with out.open("xb") as disk:
        disk.truncate(size)
        for where, data in fat(size, {UPDATE_NAME: content}):
            disk.seek(where)
            disk.write(data)


def main(words=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--home", required=True, help="the data folder of an installed Home that never ran")
    parser.add_argument("--version", required=True, help="three numbers, for example 3.0.0")
    parser.add_argument("--back-to", required=True, help="the oldest version that can read people's files after this one")
    parser.add_argument("--machine", required=True, choices=MACHINES)
    parser.add_argument("--init", required=True, help="elastos-fixed-host-init for that machine")
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--modules", required=True, help="lib/modules/<release> of the same kernel")
    parser.add_argument("--drivers", default=ROOT / "examples/only-elastos/drivers.txt")
    parser.add_argument("--grub", help="GRUB's modules, default /usr/lib/grub/<machine>-efi")
    parser.add_argument("--signer", required=True, help="an elastos program that runs here, for `sign-payload`")
    parser.add_argument("--key", required=True, help="the maker's key, as `elastos sign-payload --key` reads it")
    parser.add_argument("--made", type=int, required=True, help="when, in seconds since 1970")
    parser.add_argument("--people", type=int, default=4096, help="MiB for people's files on the disk")
    parser.add_argument("--disk", action="store_true")
    parser.add_argument("--stick", action="store_true")
    parser.add_argument("--out", required=True)
    options = parser.parse_args(words)
    options.grub = options.grub or f"/usr/lib/grub/{MACHINES[options.machine][0]}"
    for text in (options.version, options.back_to):
        if not re.fullmatch(r"(0|[1-9]\d*)(\.(0|[1-9]\d*)){2}", text):
            raise Stop(f"{text!r} is not a version such as 3.0.0")
    right_kernel(options.modules)
    out = Path(options.out)
    out.mkdir(parents=True, exist_ok=True)
    name = out / f"elastos-{options.version}-{options.machine}"
    os.umask(0o022)
    with tempfile.TemporaryDirectory(dir=out, prefix=".work-") as work:
        work = Path(work)
        system = make_system(options, work)
        if options.disk:
            make_disk(options, work, system, Path(f"{name}.img"))
        if options.stick:
            make_stick(system, Path(f"{name}.stick"))
        system.rename(f"{name}.upd")
    for made in sorted(out.glob(f"{name.name}.*")):
        print(f"{made}: {made.stat().st_size} bytes")


if __name__ == "__main__":
    try:
        main()
    except Stop as why:
        sys.exit(f"build-only-elastos-image: {why}")
