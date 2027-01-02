#!/usr/bin/env python3
"""The downloads of ElastOS Home: what is inside, and what is refused."""
import hashlib
import json
import plistlib
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
DID = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK"


def elf(machine, interpreter=False):
    """The head of a 64-bit program for Linux with one entry."""
    head = b"\x7fELF\x02\x01\x01" + bytes(9)
    head += struct.pack("<HHIQQQIHHHHHH", 3, machine, 1, 0, 64, 0, 0, 64, 56, 1, 0, 0, 0)
    return head + struct.pack("<IIQQQQQQ", 3 if interpreter else 1, 5, 0, 0, 0, 0, 0, 0)


MAC = b"\xcf\xfa\xed\xfe" + struct.pack("<I", 0x0100000C) + bytes(24)


class Packages(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        script = (ROOT / "scripts/install.sh").read_text()
        self.installer = self.folder / "install.sh"
        self.installer.write_text(script.replace(":-__MAINTAINER_DID__}", f":-{DID}}}")
                                  .replace(":-__PUBLISHER_GATEWAY__}", ":-https://maker.example/}"))

    def run_it(self, what, *more, program=b"", ok=True, installer=None, version="3.1.0-rc.2", out="out"):
        file = self.folder / "program"
        file.write_bytes(program)
        command = [sys.executable, "-I", str(HERE / "package.py"), what, "--version", version,
                   "--output", str(self.folder / out)]
        if what != "index":
            command += ["--program", str(file), "--installer", str(installer or self.installer)]
        done = subprocess.run([*command, *more], capture_output=True, text=True)
        self.assertEqual(done.returncode == 0, ok, done.stdout + done.stderr)
        return done.stderr if not ok else [Path(line) for line in done.stdout.splitlines()]

    def test_the_linux_package_holds_the_program_its_maker_and_its_entry(self):
        program = elf(183)
        deb, single = self.run_it("linux", "--arch", "arm64", program=program)
        self.assertEqual(deb.name, "elastos-home-3.1.0-rc.2-linux-arm64.deb")
        parts, data, at = {}, deb.read_bytes(), 8
        self.assertEqual(data[:8], b"!<arch>\n")
        while at < len(data):
            name, size = data[at:at + 16].decode().strip(), int(data[at + 48:at + 58])
            parts[name] = data[at + 60:at + 60 + size]
            at += 60 + size + size % 2
        self.assertEqual(list(parts), ["debian-binary", "control.tar.gz", "data.tar.gz"])

        def inside(blob):
            path = self.folder / "part.tar.gz"
            path.write_bytes(blob)
            with tarfile.open(path) as tar:
                return {one.name: (one, tar.extractfile(one).read()) for one in tar if one.isfile()}
        files = inside(parts["data.tar.gz"])
        one, found = files["./usr/lib/elastos-home/elastos-home-icon"]
        self.assertEqual((found, one.mode, one.uid), (program, 0o755, 0))
        maker = json.loads(files["./usr/lib/elastos-home/maker.json"][1])
        self.assertEqual(maker, {"maintainer_did": DID, "publisher_gateway": "https://maker.example"})
        control = inside(parts["control.tar.gz"])["./control"][1].decode()
        self.assertIn("\nVersion: 3.1.0~rc.2\n", control)
        self.assertIn("\nArchitecture: arm64\n", control)
        entry = files["./usr/share/applications/com.elacitylabs.elastos.home.desktop"][1].decode()
        self.assertIn('\nExec="/usr/lib/elastos-home/elastos-home-icon"\n', entry)
        self.assertNotIn("Terminal=true", entry)
        self.assertIn("./usr/share/icons/hicolor/scalable/apps/com.elacitylabs.elastos.home.svg", files)
        with tarfile.open(single) as tar:
            self.assertEqual({one.name for one in tar if one.isfile()},
                             {"./ElastOS Home/elastos-home-icon", "./ElastOS Home/maker.json"})
        again = self.run_it("linux", "--arch", "arm64", program=program, out="again")
        self.assertEqual([path.read_bytes() for path in again], [deb.read_bytes(), single.read_bytes()])
        if shutil.which("dpkg-deb"):
            shown = subprocess.run(["dpkg-deb", "--info", deb], capture_output=True, text=True, check=True).stdout
            self.assertIn("Package: elastos-home", shown)
            subprocess.run(["dpkg-deb", "-x", deb, self.folder / "root"], check=True)
            self.assertTrue((self.folder / "root/usr/lib/elastos-home/elastos-home-icon").is_file())
            subprocess.run(["md5sum", "--quiet", "-c", "-"], cwd=self.folder / "root", check=True,
                           input=inside(parts["control.tar.gz"])["./md5sums"][1])

    def test_the_mac_app_names_itself_and_stays_out_of_the_dock(self):
        app, = self.run_it("mac", program=MAC)
        info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
        self.assertEqual(info["CFBundleShortVersionString"], "3.1.0")
        self.assertEqual(info["ElastOSVersion"], "3.1.0-rc.2")
        self.assertTrue(info["LSUIElement"])
        program = app / "Contents/MacOS" / info["CFBundleExecutable"]
        self.assertEqual((program.read_bytes(), program.stat().st_mode & 0o777), (MAC, 0o755))
        self.assertTrue((app / "Contents/Resources" / (info["CFBundleIconFile"] + ".icns")).is_file())
        for word in ("network", "internet", "carrier"):
            self.assertNotIn(word, info["NSLocalNetworkUsageDescription"].lower())
        # A second time over the first one, as after a repair.
        self.run_it("mac", program=MAC)

    def test_the_names_are_those_of_the_program(self):
        place = (ROOT / "elastos/crates/elastos-home-icon/src/place.rs").read_text()
        remove = (ROOT / "elastos/crates/elastos-home-icon/src/remove.rs").read_text()
        mine = (HERE / "package.py").read_text()
        for name, ours in (("NAME", "NAME"), ("ID", "ID"), ("PART", "PROGRAM")):
            theirs = re.search(rf'pub const {name}: &str = "([^"]+)"', place)[1]
            self.assertIn(f'\n{ours} = "{theirs}"\n', mine)
        self.assertIn('PACKAGE: &str = "elastos-home"', remove)
        self.assertIn('PACKAGE_FOLDER: &str = "/usr/lib/elastos-home"', remove)

    def test_a_wrong_program_and_an_unfinished_installer_are_refused(self):
        for what, more, program in (("linux", ["--arch", "amd64"], elf(183)), ("linux", ["--arch", "arm64"], MAC),
                                    ("mac", [], elf(183)), ("linux", ["--arch", "amd64"], b"#!/bin/sh\n")):
            self.assertIn("is made for", self.run_it(what, *more, program=program, ok=False))
        self.assertIn("libraries", self.run_it("linux", "--arch", "amd64", program=elf(62, True), ok=False))
        raw = ROOT / "scripts/install.sh"
        self.assertIn("MAINTAINER_DID", self.run_it("mac", program=MAC, installer=raw, ok=False))
        plain = self.folder / "plain.sh"
        plain.write_text(self.installer.read_text().replace("https://maker.example", "http://maker.example"))
        self.assertIn("HTTPS", self.run_it("mac", program=MAC, installer=plain, ok=False))
        self.assertIn("X.Y.Z", self.run_it("mac", program=MAC, version="3.1", ok=False))
        self.assertFalse((self.folder / "out").exists() and any((self.folder / "out").iterdir()))

    def test_the_website_gets_only_files_that_are_there(self):
        self.assertIn("no downloads", self.run_it("index", ok=False))
        deb, single = self.run_it("linux", "--arch", "amd64", program=elf(62))
        path, script = self.run_it("index")
        self.assertEqual((path.name, script), ("home.json", path.with_suffix(".js")))
        self.assertEqual(script.read_text(), f"offer({path.read_text().strip()});\n")
        found = json.loads(path.read_text())
        self.assertEqual(found["version"], "3.1.0-rc.2")
        self.assertEqual(set(found["files"]), {"linux-amd64-deb", "linux-amd64-tar.gz"})
        row = found["files"]["linux-amd64-deb"]
        self.assertEqual((row["name"], row["sha256"]), (deb.name, hashlib.sha256(deb.read_bytes()).hexdigest()))
        self.assertTrue(single.is_file())
        self.assertNotIn("tell_me", found)
        self.assertEqual(self.run_it("index", "--tell-me", "home@maker.example"), [path, script])
        self.assertEqual(json.loads(path.read_text())["tell_me"], "home@maker.example")
        self.assertEqual(script.read_text(), f"offer({path.read_text().strip()});\n")
        self.assertIn("mail", self.run_it("index", "--tell-me", "a@b?cc=c", ok=False))


if __name__ == "__main__":
    unittest.main()
