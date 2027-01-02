#!/usr/bin/env python3
"""Makes the downloads of ElastOS Home, the program with an icon.

  package.py mac   --program FILE --installer install.sh --version X.Y.Z --output DIR
  package.py linux --program FILE --installer install.sh --version X.Y.Z --output DIR --arch amd64|arm64
  package.py index --version X.Y.Z --output DIR [--tell-me ADDRESS]

`mac` (on a Mac) makes "ElastOS Home.app". sign-mac.sh signs it and makes the
disk image. `linux` (on any computer) makes a .deb and a .tar.gz, the same bytes
each time. `index` writes home.json and a script with the same list for the
website to show the finished downloads of DIR. --tell-me is the
mail address where people with Windows can ask to be told; without it the website
only says that Windows is not ready.

--installer is the publisher's own install.sh, with its values stamped in. The
download takes the maker's name and address from it, so both ways of getting
Home trust the same maker.
"""
import argparse
import gzip
import hashlib
import io
import json
import os
import plistlib
import re
import shutil
import stat
import struct
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "elastos/crates/elastos-home-icon"
NAME = "ElastOS Home"
ID = "com.elacitylabs.elastos.home"
PROGRAM = "elastos-home-icon"
PACKAGE = "elastos-home"
FOLDER = "usr/lib/elastos-home"
MAC_FLOOR = "11.0"
# Debian wants a name and an address in every package.
CONTACT = "Elacity Labs <noreply@elacitylabs.com>"
VERSION = re.compile(r"(\d+\.\d+\.\d+)(?:-(alpha|beta|rc)\.\d+)?\Z")
# Home itself asks for this when it looks for the other Homes nearby.
NEARBY = "Home looks for your other Homes and your friends' Homes nearby, so that they can reach each other directly."


def stamped(installer):
    """The two values that install.sh trusts, as its publisher wrote them."""
    text = Path(installer).read_text(encoding="utf-8")

    def value(name):
        found = re.search(rf'^{name}="\$\{{ELASTOS_{name}:-([^"$`\\}}]*)\}}"$', text, re.M)
        if not found or found[1] in ("", f"__{name}__"):
            raise ValueError(f"{installer} has no {name}: use the publisher's finished install.sh")
        return found[1]

    maker = {"maintainer_did": value("MAINTAINER_DID"),
             "publisher_gateway": value("PUBLISHER_GATEWAY").rstrip("/")}
    if not re.fullmatch(r"did:key:z[1-9A-HJ-NP-Za-km-z]{1,128}", maker["maintainer_did"]):
        raise ValueError("MAINTAINER_DID is not a did:key")
    if not maker["publisher_gateway"].startswith("https://"):
        raise ValueError("PUBLISHER_GATEWAY is not HTTPS")
    return (json.dumps(maker, indent=2, sort_keys=True) + "\n").encode()


def program_bytes(path, wanted):
    """The program, when it is made for the computer that the package names."""
    data = Path(path).read_bytes()
    if data[:4] == b"\x7fELF":
        kind = {62: "amd64", 183: "arm64"}.get(struct.unpack_from("<H", data, 18)[0])
        # A program that needs no library of the system has no interpreter.
        count, = struct.unpack_from("<H", data, 56)
        start, = struct.unpack_from("<Q", data, 32)
        size, = struct.unpack_from("<H", data, 54)
        needs = any(struct.unpack_from("<I", data, start + at * size)[0] == 3 for at in range(count))
        if needs:
            raise ValueError(f"{path} needs libraries of the system: build it for musl")
    elif data[:4] == b"\xcf\xfa\xed\xfe" and struct.unpack_from("<I", data, 4)[0] == 0x0100000C:
        kind = "mac"
    else:
        kind = "unknown"
    if kind != wanted:
        raise ValueError(f"{path} is made for {kind}, not for {wanted}")
    return data


def new_folder(path):
    if path.exists():
        shutil.rmtree(path)
    path.mkdir(parents=True)
    return path


def mac(args, maker):
    data = program_bytes(args.program, "mac")
    app = new_folder(args.output / f"{NAME}.app")
    contents = app / "Contents"
    for folder in ("MacOS", "Resources"):
        (contents / folder).mkdir(parents=True)
    program = contents / "MacOS" / NAME
    program.write_bytes(data)
    program.chmod(0o755)
    (contents / "Resources/maker.json").write_bytes(maker)
    shutil.copyfile(CRATE / "pictures/home.icns", contents / "Resources/home.icns")
    number = VERSION.match(args.version)[1]
    info = {
        "CFBundleIdentifier": ID,
        "CFBundleName": NAME,
        "CFBundleDisplayName": NAME,
        "CFBundleExecutable": NAME,
        "CFBundleIconFile": "home",
        "CFBundlePackageType": "APPL",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleDevelopmentRegion": "en",
        "CFBundleShortVersionString": number,
        "CFBundleVersion": number,
        "ElastOSVersion": args.version,
        "LSApplicationCategoryType": "public.app-category.utilities",
        "LSMinimumSystemVersion": MAC_FLOOR,
        # In the menu bar only: no window and no place in the Dock.
        "LSUIElement": True,
        "NSHighResolutionCapable": True,
        "NSLocalNetworkUsageDescription": NEARBY,
        # Home puts everything away before this program ends.
        "NSSupportsAutomaticTermination": False,
        "NSSupportsSuddenTermination": False,
    }
    (contents / "Info.plist").write_bytes(plistlib.dumps(info))
    return [app]


def tar_bytes(files):
    """A tar of (path, bytes, mode) that is the same each time."""
    out = io.BytesIO()
    folders = sorted({str(up) for path, _, _ in files for up in Path(path).parents if str(up) != "."})
    with tarfile.open(fileobj=out, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for path, data, mode in ([(folder, None, 0o755) for folder in folders]
                                 + sorted(files, key=lambda one: one[0])):
            info = tarfile.TarInfo("./" + path)
            info.mode, info.mtime = mode, 0
            info.uname = info.gname = "root"
            if data is None:
                info.type = tarfile.DIRTYPE
                tar.addfile(info)
            else:
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
    return gzip.compress(out.getvalue(), 9, mtime=0)


def desktop_entry(exe, icon):
    """The same entry as `app_entry` in system.rs writes for a single file."""
    more = "".join(f"\n[Desktop Action {name}]\nName={title}\nExec=\"{exe}\" {word}\n" for name, title, word in (
        ("page", "Is Home running?", "--page"), ("stop", "Stop Home", "--stop"),
        ("remove", "Remove Home…", "--remove")))
    return (f"[Desktop Entry]\nType=Application\nName={NAME}\nComment=Your own Home, on your own computer\n"
            f"Exec=\"{exe}\"\nIcon={icon}\nTerminal=false\nCategories=Utility;\nStartupNotify=false\n"
            f"Actions=page;stop;remove;\n{more}").encode()


def linux(args, maker):
    data = program_bytes(args.program, args.arch)
    mark = (CRATE / "pictures/home.svg").read_bytes()
    files = [
        (f"{FOLDER}/{PROGRAM}", data, 0o755),
        (f"{FOLDER}/maker.json", maker, 0o644),
        (f"usr/share/applications/{ID}.desktop", desktop_entry(f"/{FOLDER}/{PROGRAM}", ID), 0o644),
        (f"usr/share/icons/hicolor/scalable/apps/{ID}.svg", mark, 0o644),
        (f"usr/share/icons/hicolor/512x512/apps/{ID}.png", (CRATE / "pictures/home-512.png").read_bytes(), 0o644),
        (f"usr/share/doc/{PACKAGE}/copyright", (ROOT / "LICENSE").read_bytes(), 0o644),
    ]
    # Debian orders 3.1.0~rc.1 before 3.1.0.
    version = args.version.replace("-", "~", 1)
    size = sum(len(content) for _, content, _ in files) // 1024 + 1
    control = (f"Package: {PACKAGE}\nVersion: {version}\nArchitecture: {args.arch}\n"
               f"Maintainer: {CONTACT}\nInstalled-Size: {size}\nSection: utils\nPriority: optional\n"
               "Recommends: xdg-utils, pkexec | policykit-1\nHomepage: https://elastos.elacitylabs.com\n"
               "Description: Your own Home, on your own computer\n"
               " Gets Home, starts it with the computer, shows whether it runs, stops it and\n"
               " removes it. Home itself is installed for the person who opens this program.\n").encode()
    sums = "".join(f"{hashlib.md5(content).hexdigest()}  {path}\n" for path, content, _ in files).encode()
    parts = [("debian-binary", b"2.0\n"),
             ("control.tar.gz", tar_bytes([("control", control, 0o644), ("md5sums", sums, 0o644)])),
             ("data.tar.gz", tar_bytes(files))]
    deb = bytearray(b"!<arch>\n")
    for name, content in parts:
        deb += f"{name:<16}{0:<12}{0:<6}{0:<6}{'100644':<8}{len(content):<10}`\n".encode()
        deb += content + b"\n" * (len(content) % 2)
    base = f"{PACKAGE}-{args.version}-linux-{args.arch}"
    package = args.output / f"{base}.deb"
    package.write_bytes(deb)
    # For every other Linux: one folder to unpack, one program to open.
    single = args.output / f"{base}.tar.gz"
    single.write_bytes(tar_bytes([(f"{NAME}/{PROGRAM}", data, 0o755), (f"{NAME}/maker.json", maker, 0o644)]))
    return [package, single]


def index(args, _maker):
    """What the website offers: only finished files that lie here."""
    names = {"mac": f"{PACKAGE}-{args.version}-mac.dmg"}
    for arch in ("amd64", "arm64"):
        for end in ("deb", "tar.gz"):
            names[f"linux-{arch}-{end}"] = f"{PACKAGE}-{args.version}-linux-{arch}.{end}"
    files = {}
    for kind, name in names.items():
        path = args.output / name
        if path.is_file():
            data = path.read_bytes()
            files[kind] = {"name": name, "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
    if not files:
        raise ValueError(f"no downloads of {args.version} in {args.output}")
    path = args.output / "home.json"
    found = {"schema": "elastos.home-downloads/v1", "version": args.version, "files": files}
    if args.tell_me:
        if not re.fullmatch(r"[^\s@?&]+@[^\s@?&]+", args.tell_me):
            raise ValueError("--tell-me is not a mail address")
        found["tell_me"] = args.tell_me
    listing = json.dumps(found, indent=2, sort_keys=True)
    path.write_text(listing + "\n")
    # The gateway page can load a local script but cannot fetch JSON.
    script = args.output / "home.js"
    script.write_text(f"offer({listing});\n")
    return [path, script]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", choices=("mac", "linux", "index"))
    parser.add_argument("--program", type=Path)
    parser.add_argument("--installer", type=Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--tell-me")
    parser.add_argument("--arch", choices=("amd64", "arm64"))
    args = parser.parse_args()
    try:
        if not VERSION.match(args.version):
            raise ValueError("--version is X.Y.Z or X.Y.Z-{alpha|beta|rc}.N")
        if args.what != "index" and not (args.program and args.installer):
            raise ValueError("--program and --installer are needed")
        if args.what == "linux" and not args.arch:
            raise ValueError("--arch is needed")
        args.output.mkdir(parents=True, exist_ok=True)
        maker = stamped(args.installer) if args.installer else None
        for path in {"mac": mac, "linux": linux, "index": index}[args.what](args, maker):
            print(path)
    except (ValueError, OSError, struct.error) as error:
        sys.exit(f"Error: {error}")


if __name__ == "__main__":
    main()
