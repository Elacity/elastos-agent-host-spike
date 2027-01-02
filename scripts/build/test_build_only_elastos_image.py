"""Tests of build-only-elastos-image.py that need no Linux and no built program. Run:
python3 -m unittest scripts/build/test_build_only_elastos_image.py"""
import importlib.util
import json
import re
import struct
import tempfile
import unittest
import uuid
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("image", HERE / "build-only-elastos-image.py")
image = importlib.util.module_from_spec(spec)
spec.loader.exec_module(image)
INIT = HERE.parent.parent / "examples/only-elastos/first-program/src"


def read_fat(disk):
    """{path: bytes} as a reader finds it who knows only the format."""
    sector, per, kept, copies, root, small, _, table, *_, large = struct.unpack_from("<HBHBHHBHHHII", disk, 11)
    first = kept + copies * table
    data = first + root * 32 // sector
    links = struct.unpack_from(f"<{table * sector // 2}H", disk, kept * sector)
    assert disk[kept * sector:][:table * sector] == disk[(kept + table) * sector:][:table * sector], "two tables"
    assert len(disk) == (small or large) * sector and disk[510:512] == b"\x55\xaa"

    def content(place):
        out = b""
        while place < 0xFFF8:
            out += disk[(data + (place - 2) * per) * sector:][:per * sector]
            place = links[place]
        return out

    def folder(rows, path):
        found = {}
        for at in range(0, len(rows), 32):
            row = rows[at:at + 32]
            if row[0] == 0:
                break
            name = row[:8].decode().rstrip() + ("." + row[8:11].decode().rstrip() if row[8:11].strip() else "")
            start, length = struct.unpack_from("<HI", row, 26)
            if name in (".", ".."):
                continue
            if row[11] & 0x10:
                found |= folder(content(start), path + name + "/")
            else:
                found[path + name] = content(start)[:length]
        return found

    return folder(disk[first * sector:data * sector], "")


def written(size, pieces):
    disk = bytearray(size)
    for where, data in pieces:
        assert where + len(data) <= size
        disk[where:where + len(data)] = data
    return bytes(disk)


class Image(unittest.TestCase):
    def test_a_reader_finds_every_file_on_the_small_disks(self):
        files = {"EFI/BOOT/BOOTAA64.EFI": bytes(range(256)) * 700, "EFI/BOOT/GRUB.CFG": b"words\n",
                 "ELASTOS/STATE": image.start_words(), "EMPTY": b""}
        for size in (32 * image.MIB, image.START, 200 * image.MIB):
            self.assertEqual(read_fat(written(size, image.fat(size, files))), files)

    def test_what_does_not_fit_is_refused(self):
        with self.assertRaises(image.Stop):
            list(image.fat(32 * image.MIB, {"A": b"\1" * (33 * image.MIB)}))
        for name in ("much-too-long.txt", "lower.cfg"):
            with self.assertRaises(image.Stop):
                list(image.fat(32 * image.MIB, {name: b""}))

    def test_the_table_of_parts_is_whole_at_both_ends(self):
        parts = [("elastos-start", "c12a7328-f81f-11d2-ba4b-00a0c93ec93b", image.MIB, image.MIB),
                 ("elastos-a", "0fc63daf-8483-4772-8e79-3d69d8477de4", 2 * image.MIB, 3 * image.MIB)]
        size, seed = 8 * image.MIB, "ab" * 32
        disk = written(size, image.table_of_parts(size // 512, parts, seed))
        for at, other in ((1, size // 512 - 1), (size // 512 - 1, 1)):
            head = disk[at * 512:][:92]
            mark, _, length, check, _, own, far, _, _, _, rows, count, one, sums = struct.unpack("<8sIIIIQQQQ16sQIII", head)
            self.assertEqual((mark, length, own, far, count, one), (b"EFI PART", 92, at, other, 128, 128))
            self.assertEqual(check, zlib.crc32(head[:16] + b"\0" * 4 + head[20:]))
            table = disk[rows * 512:][:128 * 128]
            self.assertEqual(sums, zlib.crc32(table))
            kind, _, first, last, _ = struct.unpack_from("<16s16sQQQ", table, 128)
            self.assertEqual(str(uuid.UUID(bytes_le=kind)), parts[1][1])
            self.assertEqual((first * 512, (last + 1) * 512), (2 * image.MIB, 5 * image.MIB))
            self.assertEqual(table[128 + 56:256].decode("utf-16-le").rstrip("\0"), "elastos-a")
        again = written(size, image.table_of_parts(size // 512, parts, seed))
        self.assertEqual(disk, again, "the same system gives the same disk")
        self.assertNotEqual(disk, written(size, image.table_of_parts(size // 512, parts, "cd" * 32)))

    def test_both_programs_and_the_start_program_use_the_same_words(self):
        """GRUB's words, the builder and the first program name the same things."""
        state, first = (INIT / "state.rs").read_text(), (INIT / "linux/mod.rs").read_text()
        self.assertEqual(len(image.start_words()), 1024)
        self.assertIn('const TITLE: &str = "# GRUB Environment Block\\n";', state)
        self.assertIn('"{TITLE}good={}\\ntry={}\\nother={other}\\n"', state)
        for word in ("elastos.slot", "elastos.trying", "elastos.part"):
            self.assertIn(f"{word}=$", image.WORDS)
            self.assertIn(f'word("{word}")', first)
        self.assertIn('"/run/start/elastos/state"', first)
        self.assertIn('state="($disk,gpt1)/elastos/state"', image.WORDS)
        statement = (INIT / "statement.rs").read_text()
        self.assertIn(f'DOMAIN: &str = "{image.DOMAIN}"', statement)
        self.assertIn(f'MARK: &[u8; 8] = b"{image.MARK.decode()}"', statement)
        self.assertIn(f'UPDATE: &str = "{image.UPDATE_NAME.lower()}"', (INIT / "linux/parts.rs").read_text())
        self.assertIn(f'DATA: &str = "{image.DATA}"', first)

    def test_a_system_is_tried_only_after_its_word_is_cleared(self):
        words = image.WORDS
        cleared, tried = words.index('save_env --file "$state" try'), words.index('start "$now" 1')
        self.assertLess(cleared, tried)
        self.assertLess(tried, words.index('start "$good" 0'))

    def test_a_makers_name_gives_the_key(self):
        name = "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw"
        self.assertEqual(image.raw_key(name).hex(), "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
        for wrong in ("did:key:z6Mk", "did:web:example.org"):
            with self.assertRaises((image.Stop, OverflowError, ValueError)):
                image.raw_key(wrong)

    def test_people_never_find_their_own_things_in_the_system(self):
        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder)
            for name in ("bin", "capsules/.archives", "capsules/home", "capsules/by-cid", "Users", "identity"):
                (home / name).mkdir(parents=True)
            for name in ("bin/elastos", "bin/.lock", "capsules/.archives/0a1b", "components.json", "sources.json", "config.toml"):
                (home / name).write_text("{}")
            self.assertEqual(image.release_parts(home),
                             ["bin/elastos", "capsules/.archives/0a1b", "components.json", "sources.json", "capsules/home"])
            rows = {f"{home.resolve()}/capsules/{name}": f"cid-{name}" for name in ("home", "a-persons-app", "by-cid")}
            (home / "capsules/install-cids.json").write_text(json.dumps(dict(rows, **{"/elsewhere/capsules/home": "no"})))
            parts = image.release_parts(home)
            self.assertNotIn("capsules/install-cids.json", parts, "people's own apps stand in it too")
            self.assertEqual(image.recorded_apps(home, parts), {"home": "cid-home"})
            (home / "sources.json").unlink()
            with self.assertRaises(image.Stop):
                image.release_parts(home)

    def test_the_list_has_every_driver_that_the_start_needs(self):
        """With a kernel that has all of them as files: what the first program mounts and what vm.swift connects."""
        source = "".join(path.read_text() for path in INIT.rglob("*.rs"))
        machine = (INIT.parent.parent / "vm.swift").read_text()
        devices = {"VZVirtioBlockDeviceConfiguration": "virtio_blk", "VZVirtioNetworkDeviceConfiguration": "virtio_net",
                   "VZVirtioConsoleDeviceSerialPortConfiguration": "virtio_console",
                   "VZVirtioEntropyDeviceConfiguration": "virtio_rng",
                   "VZVirtioSocketDeviceConfiguration": "vmw_vsock_virtio_transport"}
        self.assertEqual(set(re.findall(r"VZVirtio\w+DeviceConfiguration|VZVirtio\w+PortConfiguration", machine)), set(devices))
        forms = {"squashfs": ["squashfs"], "ext4": ["ext4", "crc32c_generic"], "exfat": ["exfat"],
                 "vfat": ["vfat", "nls_cp437", "nls_ascii"]}
        self.assertEqual(set(re.findall(r'"(\w+fs|\w*fat|ext\d)"', source)) - {"sysfs", "devtmpfs", "tmpfs"}, set(forms))
        needed = {"virtio_pci", *devices.values(), *sum(forms.values(), [])}
        self.assertEqual(needed - set(image.driver_names(image.ROOT / "examples/only-elastos/drivers.txt")), set())

    def test_the_first_program_follows_the_screen_and_gives_home_the_usual_names(self):
        """A screen whose driver comes later stays empty without the first, and Home's files stay closed without the
        second (seen with Debian's Linux 6.10)."""
        first = (INIT / "linux/mod.rs").read_text()
        self.assertIn("pub fn say(text: &str) {\n    super::sys::use_the_screen();", (INIT / "linux/screen.rs").read_text())
        self.assertIn('symlink("/proc/self/fd", "/dev/fd")', first.partition("fn run_the_system")[2])

    def test_a_kernel_with_which_home_does_not_open_is_refused(self):
        for release in ("6.2.0", "6.8.0-155-generic", "6.10.11+bpo-arm64"):
            image.right_kernel(f"/lib/modules/{release}")
        for release in ("6.1.0-50-arm64", "6.11.10+bpo-arm64", "6.12.117+deb13-arm64", "7.3.11-0-lts", "modules"):
            with self.assertRaises(image.Stop):
                image.right_kernel(f"/lib/modules/{release}")
        words = [f"--{word}=none" for word in ("home", "init", "kernel", "signer", "key", "out")]
        with self.assertRaisesRegex(image.Stop, "Linux 6.2 to 6.10"):
            image.main([*words, "--version=3.0.0", "--back-to=3.0.0", "--machine=aarch64", "--made=1",
                        "--modules=/lib/modules/6.12.117+deb13-arm64"])

    def test_a_driver_comes_after_what_it_needs(self):
        with tempfile.TemporaryDirectory() as folder:
            modules = Path(folder)
            for name in ("ext4", "jbd2", "virtio-rng"):
                (modules / f"{name}.ko").write_text(name)
            (modules / "modules.dep").write_text("ext4.ko: jbd2.ko\njbd2.ko:\nvirtio-rng.ko:\n")
            (modules / "modules.builtin").write_text("kernel/fs/fat/vfat.ko\n")
            files, missing = image.drivers(modules, ["virtio_rng", "vfat", "ext4", "igb"])
            self.assertEqual(files, [("virtio_rng.ko", b"virtio-rng"), ("jbd2.ko", b"jbd2"), ("ext4.ko", b"ext4")])
            self.assertEqual(missing, ["igb"])

    def test_every_word_that_people_see_is_plain(self):
        text = image.WORDS + "".join(path.read_text() for path in INIT.rglob("*.rs"))
        said = re.findall(r'"((?:[^"\\]|\\.)*)"', text)
        self.assertGreater(len(said), 50)
        for line in said:
            self.assertIsNone(re.search(r"\b([Ii]nternet|[Nn]etwork|[Cc]arrier|DID)\b", line), line)


if __name__ == "__main__":
    unittest.main()
