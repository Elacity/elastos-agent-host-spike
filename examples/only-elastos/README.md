# Show a computer that runs only ElastOS

A first version for review. No release contains it. What it is and what is
open: [docs/ONLY_ELASTOS.md](../../docs/ONLY_ELASTOS.md).

## 1. Home with the written list (any Linux computer, 1 minute)

Close Home, then start it with the switch in front:

```bash
ELASTOS_FIXED_HOST=1 elastos home --browser
```

Home opens as always. Say: "Linux now gives Home only the system calls and the
places on the disk that are on the written list. Everything that Home starts has
the same limits, and nobody can take them off while it runs." Show the list:
[calls.txt](../../elastos/crates/elastos-fixed-host/calls.txt) and
[files.txt](../../elastos/crates/elastos-fixed-host/files.txt).

Home does not open the browser by itself then, because a browser cannot live
with this list. Open the address that Home prints. It needs Linux 6.2 to 6.10.
On an older one Home says so and does not start. On ARM with 6.11 or newer it
ends at once, because Linux gives the time there by a system call that is not on
the list. Start it without the switch then.

Check that Linux reports `Seccomp: 2`. This means the filter is active.

```bash
grep Seccomp: /proc/$(pgrep -nx elastos)/status
```

To show that the test guards the list, take one row out of `calls.txt`, for
example `flock`, and run it on Linux with programs that are already built. It
needs `strace`:

```bash
python3 scripts/fixed-host-watch.py check --bin DIR --path 12
```

It installs Home, uses it for a minute, and ends with `NOT ON THE LIST flock`
and the names of the programs that need it. With the row back it finds nothing.

## 2. The computer (a Mac with Apple silicon, 5 minutes)

You need the two files that the builder wrote, for example
`elastos-3.0.0-aarch64.img` and `elastos-3.0.1-aarch64.stick`.

```bash
examples/only-elastos/start.sh elastos-3.0.0-aarch64.img elastos-3.0.1-aarch64.stick
```

This is a virtual machine. It starts like a computer: firmware, disk, Home. It
installs nothing on the Mac. Home opens about ten seconds after the start.

| Do | Say |
| --- | --- |
| Wait for "Home is open" | There is no other program, no shell and no password of an administrator |
| Open `http://localhost:8090/home/` and make an account | This is the same Home as everywhere |
| Type `update` | The whole system is replaced by the one on the "stick". Its maker signed it, and all of it is checked before anything changes |
| Look at the same page again | The account is still there. The files have a part of the disk of their own |
| Type `back` | The earlier system is still on the disk |
| Type `off` | |

Close a Home that runs on the Mac first: both use the address with 8090. To
start from the beginning, delete the `.img` and the `.img.firmware` file and
build the image again.

## Build the image (Linux)

It needs an installed Home that never ran, a kernel (Linux 6.2 to 6.10) with its
modules (`.ko` or `.ko.zst`) for the same processor, `squashfs-tools`,
`e2fsprogs`, `zstd` and GRUB's modules. It needs no administrator and writes only
to `--out`. The first program of the box stands in
[first-program](first-program); it is not part of Home's workspace, because no
release contains it.

```bash
cd examples/only-elastos/first-program
cargo test --locked
cargo build --locked --release --target aarch64-unknown-linux-musl
cd ../../..
scripts/build/build-only-elastos-image.py --help
```

## What a real box still needs

This image was started in a virtual machine only, never on a computer of its
own. For a box on a table:

- **A way in.** Home listens inside the box only. A phone or another computer
  needs a safe door to it, or the box needs a screen with a browser.
- **The AI engine.** It needs the C library of a computer, and the image has
  none. Models do not run on the box yet.
- **One way to update.** The box is updated from a stick. Home's own page for
  updates does not know that, and nobody has tried it there.
- **A newer Linux.** From 6.11 on, Linux for ARM gives the time by a system call
  that is not on Home's list. The builder refuses such a kernel.
- **The right drivers.** [drivers.txt](drivers.txt) has what the virtual machine
  needs, and a few for real computers that nobody has tried on one. Wireless
  needs firmware files too.
- **A lock from the first step.** The firmware does not check GRUB, and GRUB does
  not check the system. The signature is checked when an update is copied, not at
  each start. A person who can open the box can change it.
- **Closed files.** People's part of the disk is as open as Home leaves it. The
  disk as a whole is not encrypted.
- **Its real size.** People's part does not grow to the size of the disk.
- **The time.** The box takes the time from its own clock and asks nobody.
- **A watchdog.** A system that hangs before Home starts waits until somebody
  switches the box off and on. Then the earlier system starts.
- **An Intel computer.** The builder and the first program are written for it.
  The list for it was derived from the one for ARM, not measured, and no Intel
  image has been built.
