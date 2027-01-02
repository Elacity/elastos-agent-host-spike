# A computer that runs only ElastOS

A first version for review. It is off by default and no release contains the
image. Nothing here is delivered yet.

## The idea

ElastOS could be the only application on a PC² host. The owner could still
use the computer for other tasks through DigitCapsules. ElastOS would start
their WebAssembly sandboxes with a permanently fixed set of host system calls.

Putting the system in host firmware could reduce tampering and allow instant
startup. DigitCapsules and Carrier libraries would stay outside the firmware.
After setup the startup thread would discard the root password. One option
is to retain a privileged thread that exchanges messages with the owner.
Home itself can run with the rights of an ordinary user.

## What Home has today

- Home runs beside other programs on Linux and macOS. It may use every system
  call of the machine.
- Its helpers (files, wallet, identity, chain, models) and the worker for apps
  each have a short written list of system calls, and Linux refuses the rest.
- An update replaces Home's own files. The rest of the computer is not part of it.

## What this work adds

1. **The written list.** `elastos/crates/elastos-fixed-host/calls.txt` names about
   a hundred system calls, and `files.txt` every place on the disk that Home and
   all it starts need on Linux. They were measured, not guessed.
2. **The switch.** `ELASTOS_FIXED_HOST=1` in front of `elastos`. Home then binds
   itself and everything that it starts to the list before it does anything
   else. If Linux cannot do that, Home does not start and says why. Without the
   switch nothing changes.
3. **The test.** `scripts/fixed-host-watch.py check` installs Home on Linux, uses
   it as the acceptance paths do, watches it, and fails when Home used a system
   call or a place that is not on the list. The list also has a fixed length: a
   longer list needs a second, visible change.
4. **The image.** A disk image for a computer with an ARM processor that starts
   straight into Home. Its system is read-only. People's data has a part of the
   disk of its own. An update replaces the whole system, and the computer goes
   back to the earlier one by itself when the new one does not open Home.

How to try it: [examples/only-elastos](../examples/only-elastos/README.md).

## How this image works

- "Fixed" means here: fixed for one version of Home. A new version may change
  the list, but only in the open. The list is about numbers of calls, not about
  what is inside each call.
- "Firmware" means here: a read-only system on the disk, not in a chip.
- The first program of the image keeps the rights that starting, updating and
  switching off need. Home does not have them. The image has no root password,
  no shell and no way to sign in to the system.

## What the list does not do

- Home can still see the names of files on the whole computer, but open only
  what is on the list. Several parts of Home walk from the top of the disk down
  to their own folder, to be sure that no link leads them elsewhere.
- Home may write to the common folder for temporary files. On a computer with
  other programs these files are not only Home's.
- The list holds for Home and all its helpers together. Each helper has its own,
  much shorter list on top of it, as before.
- The numbers for Intel were taken over from the list for ARM. Nobody has
  measured them.
- Home does not open with the list on ARM with Linux 6.11 or newer. Linux gives
  the time there by a system call (`clock_gettime`) that is not on the list, and
  not on the shorter lists of several helpers. Nobody has looked at Intel.
- Home may start and read its own program wherever it was installed, but it may
  change it only inside its data folder. The installer puts the program in
  `~/.local/bin`, so start Home without the switch to update it.
- A Home that is updated while it runs with the switch keeps the list of the
  version that was started first. Close Home and start it again after an update.

## Open questions

1. May the list change with a version, or must it stay the same for ever?
2. A Carrier module is chosen by the owner and runs inside Home. Must it live
   with the same list? Here it would have to. Today's Home for Linux is one fixed
   file and cannot load such a module at all.
3. Does the box have a screen of its own, or is it opened only from a phone or
   another computer?
4. Should the system go into a chip, and who signs what the chip starts?
5. Creating and removing users by messages to the privileged program is not
   built. Is that part of the box or of Home?
