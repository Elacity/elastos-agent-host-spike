#!/usr/bin/env python3
import importlib.util
from pathlib import Path
import re
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("initrd_modules", HERE / "browser-vm-initrd-modules.py")
modules = importlib.util.module_from_spec(spec)
spec.loader.exec_module(modules)
BUILDER = (HERE / "build-browser-vm-rootfs.sh").read_text()


class InitrdModulesTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.kernel, self.disk = Path(folder.name, "kernel"), Path(folder.name, "disk")
        self.kernel.mkdir()
        (self.kernel / "modules.dep").write_text(
            "kernel/fs/ext4/ext4.ko: kernel/fs/jbd2/jbd2.ko kernel/lib/crc16.ko\n"
            "kernel/fs/jbd2/jbd2.ko:\n"
            "kernel/lib/crc16.ko:\n"
            "kernel/drivers/char/hw_random/virtio-rng.ko.xz:\n"
            "kernel/drivers/media/camera.ko: kernel/drivers/media/video.ko\n"
            "kernel/drivers/media/video.ko:\n")
        (self.kernel / "modules.builtin").write_text("kernel/drivers/virtio/virtio_ring.ko\n")
        for line in (self.kernel / "modules.dep").read_text().splitlines():
            path = self.kernel / line.partition(":")[0]
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(path.name)

    def test_only_what_the_start_loads_goes_in_with_what_it_needs(self):
        modules.copy(self.kernel, self.disk, ["ext4", "virtio_ring", "virtio_rng"])
        self.assertEqual(sorted(p.name for p in self.disk.rglob("*") if p.is_file()),
                         ["crc16.ko", "ext4.ko", "jbd2.ko", "modules.builtin", "modules.dep", "virtio-rng.ko.xz"])
        self.assertEqual((self.disk / "kernel/fs/jbd2/jbd2.ko").read_text(), "jbd2.ko")

    def test_a_module_that_the_kernel_does_not_have_ends_the_build(self):
        with self.assertRaisesRegex(ValueError, "no module virtio_blk"):
            modules.copy(self.kernel, self.disk, ["ext4", "virtio_blk"])
        self.assertFalse(self.disk.exists())

    def test_the_start_disk_loads_the_list_it_was_made_from_and_takes_no_whole_folder(self):
        listed = re.search(r"^initrd_modules=\((.*?)\)$", BUILDER, re.S | re.M).group(1).split()
        for needed in ("ext4", "virtio_pci", "virtio_blk", "vmw_vsock_virtio_transport"):
            self.assertIn(needed, listed)
        self.assertIn('"$initrd_dir/lib/modules/$kernel_version" "${initrd_modules[@]}"', BUILDER)
        self.assertIn('printf \'%s\\n\' "${initrd_modules[@]}" > "$initrd_dir/lib/modules/load"', BUILDER)
        self.assertIn("for module in $(cat /lib/modules/load); do\n  modprobe", BUILDER)
        self.assertNotRegex(BUILDER, r'cp -a "\$rootfs_dir/lib/modules')


if __name__ == "__main__":
    unittest.main()
