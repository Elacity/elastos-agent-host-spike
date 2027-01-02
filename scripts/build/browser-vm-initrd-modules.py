#!/usr/bin/env python3
"""Copy into a start disk only the kernel modules that its init loads.

    browser-vm-initrd-modules.py KERNEL_MODULES START_DISK_MODULES NAME...

KERNEL_MODULES is lib/modules/VERSION of the guest. Each NAME goes in with all
the modules it needs. A name that this kernel neither has nor carries built in
ends the build: a start disk without its disk driver would start nothing.
"""
from pathlib import Path
import shutil
import sys


def plain(path):
    """The name that modprobe uses: virtio-rng.ko.xz is virtio_rng."""
    return Path(path).name.split(".ko")[0].replace("-", "_")


def needed(modules, names):
    rows = (line.partition(":") for line in (modules / "modules.dep").read_text().splitlines())
    needs = {path: more.split() for path, _, more in rows}
    files = {plain(path): path for path in needs}
    built_in = {plain(line) for line in (modules / "modules.builtin").read_text().splitlines()}
    wanted = set()
    for name in names:
        if name in files:
            wanted.update([files[name], *needs[files[name]]])
        elif name not in built_in:
            raise ValueError("this kernel has no module " + name)
    return sorted(wanted)


def copy(modules, output, names):
    paths = needed(modules, names)
    for path in (*paths, "modules.dep", "modules.builtin"):
        (output / path).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(modules / path, output / path)
    return paths


if __name__ == "__main__":
    try:
        for path in copy(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3:]):
            print("[browser-vm-rootfs] start disk module " + path)
    except (OSError, ValueError) as error:
        sys.exit("Error: " + str(error))
