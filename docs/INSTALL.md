# Installing ElastOS

This guide says how to install, update, repair and remove Home. What version 3
does, and what it does not do yet, is in the [release notes](RELEASE_3.0.md).
[SECURITY.md](../SECURITY.md) says what Home protects and what is still open.

**Updating from 2.0.2?** Once Home finishes the update to version 3, it cannot
go back to version 2. Stop Home with Ctrl+C. [Copy the whole data folder and
the program](UPGRADE_FROM_2.0.2.md#before-the-update) before you install.
Keep both copies private. You need both to restore 2.0.2.

## Home as a program with an icon

The website offers **ElastOS Home** for Mac (Apple chip) and Linux when the
publisher has put it there. You open the download and press **Install**. It
checks the same signed release as the command below, installs Home to the same
places, and starts it. From then on Home starts with your computer and needs no
terminal. A sign in the menu bar or tray says whether Home runs; its menu opens
Home, stops and starts it, and removes it. Home still starts locked.

The command below stays, and both ways can be used side by side: the icon finds
a Home that a command started, and stops it too. See
[Home as a program with an icon](HOME_ICON.md) for how it works, how it is
published and what its publisher needs.

## Install from the publisher

The installer looks up signed releases for Linux x86_64/aarch64 and macOS Apple silicon. Intel Mac and other OS families fail closed. The signed release determines which binaries exist for a given platform.

**Check the publisher's key.** Compare the installer's `Maintainer key:` line
with this full key. If they differ, press Ctrl+C to stop the installer.

`did:key:z6MkgwHd2BCWe1jHMXPiR6H1q1RFPcv1YzhMbK5G1kBarbfe`

This command installs Home, sets it up and opens it.

```bash
curl -fsSL https://elastos.elacitylabs.com/install.sh | bash
```

Developers can use the [Mac source guide](MAC.md) for source-home staging and
Browser VM work.

On Linux you need Linux 6.2 or newer, with Landlock switched on; `uname -r` shows
your version. Ubuntu 24.04 has a newer one. Debian 12 and the Jetson images with
Linux 5.10 or 5.15 do not. Home starts its helpers for files, Wallet and apps in
closed boxes, and an older Linux cannot make them. The installer checks this
before it changes anything.

The installer needs `curl` and a working `python3`. On a Mac without Apple's
Command Line Tools, the installer opens Apple's installer for them. Click
Install in Apple's window; the ElastOS installer continues by itself when the
tools are installed. It waits up to 20 minutes, and Ctrl+C stops it. If it
stops, or there is no terminal, run `xcode-select --install`, wait for it to
finish, then run the install command again.
Setup and updates need outgoing UDP to port 4433 for Carrier.

Carrier uses mDNS by default to find other Homes on the same local network.
It announces the Carrier node ID and local addresses. People Discovery controls
signed Profile advertisements separately. Runtime checks Profile and message
authority before it accepts Chat messages. Chat uses an encrypted Carrier
connection.

To turn mDNS off, set `ELASTOS_CARRIER_MDNS=0` in Runtime's environment before
starting it. Restart Runtime after changing this setting. Keep mDNS on for
automatic direct reconnection after a restart or local address change. Carrier
owns peer address resolution. See
[Community availability](COLLABORATION_NETWORK_PROFILE.md#availability) for
the bootstrap and connection contract.

On Linux a release has two programs. A system with a new enough C library, such as
Ubuntu 22.04, Debian 12, Red Hat Enterprise Linux 9 or later, gets the one that can
load a signed [connection module](CONNECTION_MODULE.md). Every other Linux gets the
program that needs nothing from the system and cannot load one. Everything else is
the same in both, and updates keep the program you have. To choose the program that
runs everywhere yourself:

```bash
curl -fsSL https://elastos.elacitylabs.com/install.sh | bash -s -- --static
```

Run the installer again without `--static` to change back.

The installer detects the platform (Linux `x86_64`/`aarch64` or
macOS Apple silicon), verifies the signed release, installs Runtime, and
fetches the Home profile from the trusted publisher. It
starts Home at `http://localhost:8090/home/` and opens your browser. Keep the
terminal open while you use Home; Ctrl+C stops it. With no interactive terminal,
setup completes and prints the full command for opening Home later. On a Linux
computer with no desktop, such as a Jetson used over SSH, it prints the SSH
tunnel command for opening Home from another computer.

An app that shows Home in its own window can start Runtime with:

```bash
elastos home --browser --no-open
```

`--no-open` starts the same Home and keeps the default browser closed. Runtime
keeps this choice for its controller's update, previous-release restoration and
interrupted-restart recovery. The starter still owns Home's foreground lifetime;
keep it open while Home runs. This option registers no background service.
Before every start, the app must check the option with the same executable that
will start Home:

```bash
elastos home --browser --no-open --help
```

This capability check starts no Home and requires no parsing of help text. Exit
code `0` means the executable supports `--no-open`; start it with
`elastos home --browser --no-open`. Exit code `2` means the older CLI refuses the
option; use `elastos home --browser` instead. Other failures need the app's
normal startup-error handling. On a fresh fallback start, the person gets Home
in the app window and one extra default-browser tab. Check capability rather
than comparing version strings, so source builds and release candidates work.

An executable without the option refuses it before starting Home or finishing
pending recovery. This affects every later start after an Undo
(`elastos update --rollback-to`) to such a release, including reopening the app
or restarting the computer.

Recovery uses the choice in the stored receipt, so a quiet command can open one
tab if the receipt came from a normal start or an older release; the reverse
can also happen once. The next fresh start uses its own command-line choice.

For machine-readable readiness, run `elastos home --json` in a separate process
with the same Home data directory. Wait for `runtime.running` to be `true`,
`runtime.kind` to be `gateway`, and `runtime.version` to contain the expected
release version; then wait for `http://localhost:8090/home/` to respond. The
probe writes JSON to stdout and starts no Home. `elastos home --status` gives a
human-readable probe. A source Home prints `Home: <url>` and the terminal-lifetime
notice to stderr. An installed controller prints those notices to stdout after
its readiness check and records child output in its private runtime log. Apps
should use the probe instead of parsing startup output.

So that `elastos` is found in new terminals and after a restart, the installer
adds one line ending in `# Added by the ElastOS installer` to your login profile
(`~/.zprofile` for zsh, the default on macOS; `~/.profile` for bash, the default
on Ubuntu, or `~/.bash_profile` if you have one). It does this only when the
install folder is not already on PATH and the line is not there yet, and it
prints the file it changed. Set `ELASTOS_NO_MODIFY_PATH=1` to skip it. To undo,
delete that line yourself. Uninstall does not edit your profile; it prints the
same line for you to delete.

For automated provisioning, use `--install-only`:

```bash
curl -fsSL https://elastos.elacitylabs.com/install.sh | bash -s -- --install-only
```

Setup is then a step of its own. To keep that Home out of Community, run
`elastos setup --isolated`: the installer refuses `--isolated` together with
`--install-only`, because it would be forgotten.

`ELASTOS_INSTALL_ONLY=1` also selects bootstrap only. Test scripts use this
setting to own setup, launch, and cleanup; older installers ignore it and already
stop after bootstrap.

The current default Home exposes Assistant, Chat (Community), System, People,
Wallet, Library, Marketplace, Creator, and Inbox. Documents has no icon: it
shows a text that you open in Library. On Apple Silicon Macs it also exposes
Browser. Linux x86-64 uses a remote Browser Engine. For Linux ARM64 with KVM see
[Jetson](#jetson). Archive and File Viewer also lack icons. People owns its state and authority.
On a new desktop, Home pins Chat, People, Browser (if available), Library, Wallet,
Marketplace and System beside Assistant and Apps in the Dock. On a phone, the Dock
shows Assistant and the first four available apps in that list. Creator starts unpinned.

Native Windows is not an accepted install target today. The current product
direction is a local Linux Runtime inside WSL2 with a small Windows launcher.
See [WINDOWS.md](WINDOWS.md) for the current Windows strategy and the later
native-adapter boundary.

The installer URL bootstraps trust once. Later first-party setup and update
operations use the trusted Carrier source by default. Users do not manage a
release-head CID or gateway on the normal path.

`elastos setup` installs Home: the Runtime, its providers and the Home Apps.
Components that only some people need, such as the local model engine, arrive
on demand from the same signed release. The same install also provides the
separate operator runtime used by `serve`, remote node control, WASM `run`, and
non-interactive capsule work. MicroVM capsules are not available in this
release: `elastos run` refuses them.

Data `run` needs no Runtime, and interactive packaged capsules use managed Home.
Only one live host may own an ElastOS data home at a time. Do not run Home and
the operator runtime against the same home at the same time. See the
[command matrix](COMMAND_MATRIX.md) for each command lane.

### Source checkout note

A clone contains source code and `components.json`. It does not create a
trusted source relationship. A binary built from the checkout can read it, but
it still needs a trusted source before fetching published components.

See [Getting started](GETTING_STARTED.md#source-built-trusted-source-example)
for an explicit `source add` example. Use the public installer when testing the
published install path.

## Read a book or play a game

Home includes Media Viewer, Nonogram Advance and GBA Emulator. In Library,
open an EPUB book, a CBZ comic or a 3D model (GLB, OBJ or STL) to see it in
Media Viewer.

Select Nonogram Advance in the launcher to play. GBA Emulator starts the
game and keeps your saved progress in your Home. An update adds any missing
apps and keeps saved games from an earlier installation.

## Optional components

The Home profile also includes Documents, Library, Kubo and the IPFS provider.
A published release uses its own signed manifest.

Add site-serving tools when operating a website. They are there for Linux only.
On a Mac, `setup` skips them and `elastos site serve` does not work:

```bash
# Local site preview
elastos setup --with site-provider

# Ephemeral public site edge
elastos setup --with site-provider --with tunnel-provider --with cloudflared
```

### Content commands for operators

The current `elastos share` and CID-backed site commands use the Runtime
content provider with a local IPFS backend. Kubo and the IPFS provider remain
dependencies of that CLI path. A reduced installation needs those components;
opening a shared document also needs Documents.

The release plan's Content/Carrier journey has separate acceptance checks.
Installing the CLI backend establishes its prerequisites; cross-Runtime content
delivery needs target proof. See [Sites](SITES.md) for the site commands and
[Content capsule distribution](CONTENT_CAPSULE_DISTRIBUTION.md) for the content
contract.

## Setup and content Get are different operations

`elastos setup` is an operator/bootstrap path for installing the selected
Runtime profile from a trusted release. It is not the product contract for a
Home content catalog.

Models already use Home `Get`. Open Marketplace → Models and choose Get: Runtime
checks the model against its signed catalog entry, downloads it and keeps it on
this device. Then open it in Assistant. Retry and Stop work on the same
row, and an interrupted download resumes by itself a few times first.

Apps of other publishers are in Marketplace too, under Apps. The owner approves an
app's publisher first; see [Apps from other people](RELEASE_3.0.md#apps-from-other-people).
Getting games and data this way is not available yet. Until it is, raw `url`
entries and setup-only downloads remain operator provisioning details, not Home
catalog items. See
[Content capsule distribution](CONTENT_CAPSULE_DISTRIBUTION.md).

## Models on Linux

A model that you get in Marketplace runs in a closed space of its own (a user
namespace). Ubuntu 24.04 and later keep ordinary programs from making one. The
model is then on this computer, but it does not start and gives no answer.
Marketplace and System say so before you get a model.

An admin of this computer can allow it once, for Home alone:

```bash
sudo tee /etc/apparmor.d/elastos >/dev/null <<'EOF'
abi <abi/4.0>,
include <tunables/global>

profile elastos @{HOME}/.local/bin/elastos flags=(unconfined) {
  userns,

  include if exists <local/elastos>
}
EOF
sudo apparmor_parser -r /etc/apparmor.d/elastos
```

Then stop Home and start it again. If you installed ElastOS in another folder,
name that program in the line that begins with `profile`. Ubuntu goes on
protecting every other program.

To allow it for all programs until the computer starts again, run
`sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0` instead.

## Jetson

The installer detects Linux `aarch64`:

```bash
curl -fsSL https://elastos.elacitylabs.com/install.sh | bash
```

The image needs [Linux 6.2 or newer](#install-from-the-publisher). Check it with
`uname -r` before you install or update.

Home and chat use the ordinary user account. Browser uses the local Engine's
virtual machine on Apple Silicon Macs and supported Linux ARM64 hosts with KVM.
On Linux ARM64, Marketplace lists Browser with its setup command. To turn it on, run
`elastos setup --browser` in a terminal as the user who installed Home. The
command installs the signed Browser helpers, shows the host access changes and
asks for administrator approval. It then downloads and verifies the image with
progress. Close Home and start it again with `elastos home --browser`.

The Linux ARM64 installer and ordinary `elastos setup` leave Browser preparation to
your choice until you enable it. Home lists Browser on supported Linux ARM64
computers; opening it before setup explains the command and restart. After you
enable Browser, ordinary setup refreshes its signed helpers and image during
updates. A later open repairs missing or changed helpers and prepares a missing
image on demand. Apple Silicon setup continues to prepare its helpers and image
before Home starts. The image
streams to disk with progress; a transfer stops after 30 seconds without data.
Runtime keeps the committed Browser profile separate from the image during
reopen and updates. On Linux x86-64 Home can open Browser with a remote engine.
Setup removes obsolete helpers and images and keeps Browser profiles. This
computer cannot run a local Browser Engine. Open Browser and choose **More**
then **Settings**. Under **Pages are shown by**, select a computer that offers
a remote engine. Under **Pages go out through**, select the connection to use.

To remove Browser host access, close Browser and run this before uninstalling:

```sh
sudo /usr/bin/python3 -I /usr/local/lib/elastos/browser-vm-linux-network.py remove --user "$(id -un)"
```

The [Browser VM target](BROWSER_VM_TARGET.md) documents the target contract and
maintenance boundary. [Scripts](../scripts/README.md) maps the executable proof
commands.

Browser VM target maintenance is an operator path.
Refresh-only is not sufficient for package/dependency changes: rebuild the target and run
`scripts/browser-vm-artifact-preflight.sh`, including the complete
PipeWire/WirePlumber/GStreamer dependency set, before installation.

## Set up Home on a board without a passkey

Home is created with a passkey, and the board needs none of its own. From a Mac
or Windows computer, open an SSH tunnel to the board and keep it open:

```sh
ssh -L 8090:localhost:8090 user@board
```

Open `http://localhost:8090/home/` on that computer and create the passkey there
(Touch ID or Windows Hello), or on a phone or security key. The passkey belongs
to this Home at `localhost`, so sign in later through a tunnel the same way;
using the same tunnel and address, `http://localhost:8090/home/`, is simplest.
Browser shows websites only on the computer that runs Home, so it shows none
through a tunnel. Use it in the board's own browser.

To use Home in the board's own browser, add a security key (USB) to your
account. It must be a FIDO2 key with a PIN or fingerprint. On the computer,
sign in through the tunnel, open This Home, choose Accounts and select Add passkey
(admins only). Confirm with your current passkey, then create the new passkey
on the security key. Then plug the key into the board, open
`http://localhost:8090/home/` in the board's browser and select Use passkey.
Use `localhost` there too: the key does not work at `127.0.0.1` or at the
board's network address.

## How updates reach your Home

Open Search and type **This Home**. In German, type **Dieses Home** or **This Home**.
Choose **About** to check for updates. You can also search for **Updates**,
**Passkeys** or **Recovery Kit** to go straight to that part of **This Home**.
The **System** app can stay open in a separate window.

Updates are pull only. Nothing is pushed to your Home. The publisher's seed
keeps the signed release, and your Home asks for it.

**When Home checks.** Home looks for updates by itself while it runs: first 3 to 6
minutes after it starts, then about every 6 to 7 hours. The update server can see
the address your Home connects from and when it checks. The check does not say
your name or installed version. The Community server belongs to the same
publisher and does get your name:
[Contact requests by DID](../SECURITY.md#contact-requests-by-did). When Home finds
an update, Inbox shows an admin "Update available". An admin can stop these checks with
**Check for updates automatically** in **This Home > About**.

Even with automatic checks off, This Home and System ask Runtime for update status.
The sealed System app refreshes Updates after 3 idle seconds during an update
or 30 seconds otherwise. Hiding the app stops its timer.

**Open updates**, **Update Home** and settings such as **Passkeys** open
**This Home**. While visible, this page asks every 5 seconds, every 1 second while
an update is queued, staged, downloaded or verified, and every 2 seconds during
a restart. It still asks every 30 seconds while the tab is hidden. Close the
page to stop these requests.

Runtime reuses a check for 30 seconds, or up to 10 minutes while
either window is open. After that, it can contact the update server again.

**What a check does.** The Runtime opens one Carrier connection to the trusted
source saved in `sources.json` during install. It asks for the latest signed
release head, fetches the head and the release by CID (a source that gives no
separate head CID sends the head file by name), and checks both signatures, the
release hash, the channel and the version order. An older
release is refused. The `discovery_uri` and `ipns_name` fields in
`sources.json` are shown but not used to find updates. If the Carrier
connection fails, the check fails.

**What This Home shows.** The Home update heading names the offered version. During
the download, This Home shows progress and keeps the signed release notes visible
under "What's new", above the update button. The Version row shows the installed
version.

**Local app files.** Home answers HTTP first; the file check runs in the background ("checking local app files"). The first start moves files under AppCapsules, ElastOS, Local, Users, and UsersAI onto a file key. The move is one way. This release opens them. An older release cannot open them afterwards. Copy the data folder before you upgrade if you want to run the older release again. Files that an app you wrote yourself for 2.0.2 saved stay on disk and encrypted until you give them to [the app with the same name](UPGRADE_FROM_2.0.2.md#if-you-made-an-app-for-202). While files still need moving and an update can roll back, nothing moves and local apps stay off with "Local apps come back on when the update finishes." When the update finishes, the next check moves the files and turns local apps on, with no restart. A Home whose files already moved is never held by an update. Until the move is done, Home is up and local apps are off with a sentence that says the files are moving. A crash in the middle of that move is finished by the next start. An old file that is cut off or damaged turns local apps off, and the sentence names it and says to move it aside, then restart. Home stops when identity/device.key beside credentials.json cannot be read, with that plain sentence.

**Approve and restart.** You approve the update with your passkey for that
exact release. The Runtime always downloads the new Runtime binary and
`components.json` by CID over Carrier. A capsule is downloaded only when its
signed record changed: the release lists one record per capsule archive
(name, capsule version, SHA-256, size, CID, signer), each signed on its own by
the publisher. Before any download the Runtime checks each record's signature
against the publisher DIDs in `sources.json` and that it matches the
capsule's entry in `components.json`; downloaded bytes must match the same
SHA-256 and size. The Runtime stages everything beside the running Home and
restarts Home. A download fails only after 30 seconds without data.

**If it fails.** If the new release does not start, the previous release is
restored. An update sets aside what the way back needs, and begins only when
that, its files and 2 GB more fit on the disk. So the previous release comes back and
starts when the disk has filled up meanwhile, and without a connection. If the
computer loses power while Home restarts, run `elastos home --browser` when
power returns and follow Home's instructions. If recovery stops, keep the
files in place. For help with your version, see
[Recover an interrupted update](#recover-an-interrupted-update).

**Terminal.** From a terminal, check or install in place:

```bash
elastos update --check
elastos update
```

A terminal update or Undo leaves Home stopped, even if it was running before.
Start it again with `elastos home --browser`. An update from This Home restarts
Home by itself. While This Home installs an update, `elastos update` and Undo say so
and change nothing: let that update finish, then run the command again.

After install, the web is used only to look up the publisher's current Carrier
address from the `gateways` in `sources.json`; that answer is accepted only when
it matches the trusted source. Releases and components come over Carrier and are
verified by signature and hash.

Runtime keeps the verified signed pair in `installation/release-head.json`
and `installation/release.json` within its data directory. Publisher owns its
separate publication files. For an older installation, Runtime migrates the
signed pair after it verifies the trusted source, binary, components and installed
support under the installation lock. An interrupted transaction completes its
original recovery before that migration. If the saved pair requires repair,
keep the files in place and ask for help at the address that Runtime names.

Running `install.sh` again uses the same installation lock and journal. Before it
stops Runtime, it restores an interrupted install and refuses an older release,
a channel a stable or canary Home does not follow (for example canary on a
stable Home), a pending Home update, a second writer and an installed Runtime
without a readable `sources.json`. A Home on another channel, such as the
retired `jetson-test`, can install a stable or canary release and then follows
that channel. When the release brings other components, it also asks the release
source for them once; without an answer, for example where UDP port 4433 is
blocked, the installed release stays and Home keeps working. Until an interrupted
install is restored, Home does not start and asks you to run `install.sh` again.

How releases get to the seed is in
[VERSIONING.md](VERSIONING.md#publishing-a-release).

### Before you update to 3.0

After the update to 3.0 has finished, no command brings 2.1, 2.0.2 or older back, and
those releases cannot open the app files that 3.0 has moved. Keep a copy if you
may want to run your present release again:

1. In This Home, choose **Download Recovery Kit** and keep the file outside Home.
2. Stop Home, and leave it stopped until the copy is complete.
3. Copy the whole data directory and the Runtime binary with their file rights,
   for example with `cp -a`. The table in [Installed files](#installed-files)
   says where they are.
4. Have at least 5 GB free, or 10 GB if you use Browser. Start Home and update.
   Keep the computer powered and do not close it until Home is back. Do not change
   Home's folders in that time.

**Did the version check time out?** The 2.0.2 updater gives the new program
5 seconds to report its version. On a slow or busy computer, the first start
can take longer. If you see `version check timed out`, the update stopped.
Home stays on 2.0.2. Try the update again.

The copy holds your keys, wallets and files, and opens them without a passphrase,
also after you set one in 3.0. Protect it as you protect Home.

To run the earlier release again, stop Home, move the present data directory and
binary aside, and put both copies back in the same places. That Home is as it was
when you copied it: what you did since then is only in the data directory that
you moved aside, so keep that one. Never run both at the same time.

If 3.0 works badly for you, you can also leave your data in place and wait for
the next 3.0 release. It installs as a normal update.

### A Home that ran 2.1

3.0 updates a Home on the test version 2.1 as it updates one on 2.0.2, and reads what
2.1 wrote: payments that are not finished, what you bought and what you publish, how
often apps used a right, the pools and shares in Custody, and your No to the public
list of channels. A Recovery Kit of 2.1 also brings back the keys of what you published
in Creator.

Undo cannot take a Home from 3.0 back to 2.1. It names both versions, gives the
reason and leaves your Home as it is. For example, on 3.0.0 the first line depends
on the release you select.

- "This Home cannot go back from 3.0.0 to 2.1.0-rc.4 with Undo."
- "This Home cannot go back from 3.0.0 to 2.1.0-rc.5 with Undo."

To run 2.1 again, [copy your data](#before-you-update-to-30) before the update.

If a Recovery Kit of a later version has a part that 3.0 does not know, Home restores
the rest and names that part. Keep that kit, and import it again when a later version
can use that part. If 3.0 cannot check the keys in the kit safely, it changes nothing
and says that a later version made the kit. Update Home first, then import the kit.

### Undo an update

Use Undo if an update causes a problem and you need the previous release. Undo
is in the terminal only. Before an update, run `elastos source show` and save
the full `Head CID:` value. That command shows the current head; after the
update, it shows the new head. If it shows `unknown`, get the previous signed
head CID from the publisher.

To restore the previous release, run:

```bash
elastos update --rollback-to <previous head CID>
```

Replace `<previous head CID>` with the saved CID. A plain update to an older
release is refused.

Undo goes back only to a release with signed app records. Version 3.0 is the
first that has them, so a Home on 3.0 or later can go back to 3.0.0 at the
earliest. It cannot go back to 2.1, 2.0.2 or older. For example, if you select
2.0.2 from 3.0.0, Undo says "This Home cannot go back from 3.0.0 to 2.0.2 with
Undo.", gives the reason and changes nothing.
This is not the case where an update does not start: then the previous release
comes back by itself. [Copy your data](#before-you-update-to-30) before the
update if you may want 2.0.2 again.

Undo needs the network because it fetches the changed parts of the
previous release again by CID from the trusted source, so the source must be
reachable. Undo keeps your identity, accounts, and user data, including data
written after the update. A Home that joined the release Community
network stays joined, with its accepted revision, contacts, and messages. An
older release with no network pin, or with an older pin for the same network,
keeps the joined configuration in place. Leaving Community is a separate
action. To keep a Home out of Community, choose that before its first start
with `elastos setup --isolated`.

For a legacy Home, the first update to a new publisher key uses the installer's
re-trust step. After that step, Undo accepts only heads signed by the current
trusted key. A head signed by the former key is refused and the installation
stays unchanged. Ask the publisher for a previous release signed by the current
key if you need to recover across that first update.

### Recover an interrupted update

If a downgrade stops after it installs the older Runtime, that Runtime may
be unable to finish cleanup or restore a file that changed during the update.
An error about an unknown `pending_capsule_records` field means the newer
Runtime needs to finish recording the installed capsule CIDs.
If the recovery command stops again, keep Home closed. Leave the installation,
the recovery journal and all support directories in place, including
`.elastos.update-support` and any copy with a transaction ID in its name.
Give the operator both release versions and the exact error. The operator
can use the verified Runtime that started the downgrade to resume recovery
with the same installation and data directory.

On 2.0.0 and its test releases from 0.8.0-alpha.25, an update that stops partway
keeps Home closed until it is recovered. Keep the installation files and data
in place, and stay connected to the network Home updates over.

1. Run `elastos home --browser` and follow Home's instructions. If it
   says to run `elastos update` again, the update was started with
   `elastos update`: run `elastos update`, then `elastos home --browser`. The
   command first finishes that update or puts the version from before back, and
   needs no connection for it. Without one it then says that it could not look for
   updates, and Home starts all the same. Use
   this order also when System and a Home start name different commands; each
   command names the other when the recovery is not its own.
2. After a failed `elastos update`, the next `elastos update` or Home start
   repairs this release's apps and providers from the publisher's seed. Without
   a connection to it, Home may not start until the connection is back.
3. Two cases are not repaired this way: an `elastos update` that stopped while
   it was finishing, and a System update that stopped while it was replacing an
   app. The command a message names then stops with the same message every
   time. Do not delete or move any files. Ask for help in
   [GitHub issues](https://github.com/elastos/elastos-runtime/issues) and
   include the output of `elastos --version` and the exact message. Everybody can
   read what you write there. Nobody from ElastOS ever asks for your Recovery Kit,
   its password, your passphrase or a Wallet key: send them to nobody. We are
   fixing this in a later update
   ([#108](https://github.com/elastos/elastos-runtime/issues/108)). The update to 3.0
   repairs both cases itself after a power cut, at the next sign-in to the computer;
   on a Linux without `systemd`, only once the program of 3.0 is installed.

A Home with an installed update controller keeps its controller Runtime and
private receipt in the data directory. The controller of the version that runs
the update owns its restart and recovery, so the steps below depend on that
version.

From 2.0.0 (and its test releases from 0.8.0-alpha.18), if a Home restart was
interrupted, run `elastos home --browser`. It
hands recovery to that retained controller, which verifies its signed Runtime,
retained launch settings and saved release before it starts Home. When the
start of the restored previous release failed, the controller starts that
release again, at most twice per run, and clears the recovery files once Home
is ready. It never starts the failed new release again. Keep this terminal
open. Every Home start, with or without `--browser`, first or after an update,
gives its newly started Runtime up to 120 seconds to become ready. Each start
through the update controller appends its output under a header to the private
`update-controller/runtime.log` file, so a failed update start stays readable
after the rollback; a startup failure names that file.

On 0.8.0-alpha.16 and 0.8.0-alpha.17 (including an update from one of them to
2.0.0), an update or rollback start has a 30-second limit, each start replaces
`update-controller/runtime.log`, and `elastos home --browser` refuses a pending
restart. Set `ELASTOS_RECOVERY_DATA` to the data directory shown in the local
message and run the retained controller:

```bash
"${ELASTOS_RECOVERY_DATA}/update-controller/runtime" __update-controller \
  --receipt "${ELASTOS_RECOVERY_DATA}/update-controller/receipt.json"
```

If it reports that the previous Home start was already attempted, the previous
release is already back in place. Stop every `elastos` process of this Home and
move these files out of the way. Several have the same name, so make a folder
of your own with the subfolders `bin`, `data` and `installation`, and move each
file into the subfolder named below (keep them; do not delete them):

- `bin`: from next to the installed `elastos` binary,
  `.elastos.update-journal.json`, `.elastos.update-stage` and
  `.elastos.update-rollback`
- `data`: from the data directory, `.elastos.update-stage`,
  `.elastos.update-rollback`, `.elastos.update-support` and
  `update-controller/active-request.json`
- `installation`: from the data directory's `installation` folder,
  `.elastos.update-stage` and `.elastos.update-rollback`

Then run the install command as the same user, with the same `HOME` (and on
Linux the same `XDG_DATA_HOME`) as this Home, and add
`-s -- --install-dir <folder>` when the `elastos` binary is not in
`~/.local/bin`:
`curl -fsSL https://elastos.elacitylabs.com/install.sh | bash`. The installer
finds the data directory from `HOME` and `XDG_DATA_HOME` (it ignores
`ELASTOS_RECOVERY_DATA`). It installs the current release and runs
`elastos setup`, and keeps that data directory and its identity. Start Home
with `elastos home --browser`.

The receipt keeps Home paths, locale, desktop opener settings and Runtime launch
bindings. It also retains the configured Wallet price API key, which Wallet reads
from the environment. Other provider and Browser settings stay in their installed
private configuration files. Keep the receipt's owner-only permissions and
share only a safe error summary.

Home reuses a verified controller when its signed Runtime already matches, and
then needs room for a few small files only. The first start after a terminal update, an Undo
or `install.sh` copies the new Runtime there. When that copy and 2 GB more do not
fit, Home does not start, changes nothing and says "Home needs more free disk
space. Free some disk space and run `elastos home --browser` again."
Free disk space before updating. An interrupted update or uncertain controller
ownership keeps its recovery step.

Operators can install one known signed release head with
`elastos update --head-cid CID`.

## Compare and change the release signer

The maintainer release DID is
`did:key:z6MkgwHd2BCWe1jHMXPiR6H1q1RFPcv1YzhMbK5G1kBarbfe`. Compare the
installer's `Maintainer key:` line with the complete DID in the repository
[README](../README.md#install-from-the-publisher).

The maintainer changed the release signing key because the previous key was
stored on the public server. An existing Home with the old source pin refuses a
release signed by the new maintainer. On the Runtimes that still trust the old key, `elastos update`
reports one line:

```text
Error: Signer DID mismatch: trusted set = ["<old DID>"], got did:key:z6MkgwHd2BCWe1jHMXPiR6H1q1RFPcv1YzhMbK5G1kBarbfe
```

Newer Runtimes add a second line: `This release is signed by a new publisher
key. Run the publisher's install.sh to trust it; this installation was not
changed.` From 3.0 the first line begins with `Signer key mismatch: trusted keys =`.

The trusted set shows your Home's current DID. To re-trust once, run the
publisher's installer over the existing installation, using the same command
as a fresh install:

```sh
curl -fsSL https://elastos.elacitylabs.com/install.sh | bash
```

The installer trusts the new DID, installs the release and keeps your existing
identity, accounts and user files. Later updates accept release signatures from
the new DID and refuse signatures from the former DID. Homes that already trust
this DID can use normal updates.
Until you re-trust, Home still trusts the old key and remains exposed if a copy
of that key exists.

## Installed files

| What | macOS | Linux |
| --- | --- | --- |
| Runtime binary | `~/.local/bin/elastos` | `~/.local/bin/elastos` |
| Data directory | `~/Library/Application Support/elastos` | `~/.local/share/elastos`, or `$XDG_DATA_HOME/elastos` when set |
| Components | `bin/`, `capsules/`, `tools/`, `libexec/`, `scripts/`, `browser-vm/image-set/`, `components.json`, `model-catalog.json` and `update-controller/` in the data directory | same |
| Trusted sources and verified release | `sources.json` and `installation/` in the data directory | same |

`--install-dir` moves only the binary. Everything else in the data directory is
yours: identity keys, wallets, recovery material and user files. With the install
command, ElastOS adds no login items, launch agents or desktop entries. Only
[Home as a program with an icon](HOME_ICON.md) starts Home with your computer, and
its switch turns that off. One exception does not stay and
does not start Home: while a version before 3.0 updates to 3.0, one entry finishes
the update at your next sign-in, should the power go. It is
`~/Library/LaunchAgents/org.elastos.first-update.plist` on a Mac and
`~/.config/systemd/user/elastos-first-update.service` on Linux. 3.0 removes it
when it runs, and otherwise the entry removes itself.

The installer adds one line to your login profile so new terminals find
`elastos`: `~/.zprofile` for zsh; for bash, the first of `~/.bash_profile`,
`~/.bash_login` or `~/.profile` that exists, else `~/.profile`; for other
shells, `~/.zprofile` on macOS and `~/.profile` on Linux. The line ends with
`# Added by the ElastOS installer`, and the installer prints which file it
changed. It adds nothing when the install folder is already on PATH or the line
is already there. To skip it, set `ELASTOS_NO_MODIFY_PATH=1` when you run the
install command. A profile that is a link, has a second hard link or is not
your own file stays unchanged, and the installer prints the line for you to
add yourself. Uninstall does not change your profile: it prints the line to
delete and the file that holds it.

The publisher's signed manifest controls what `elastos setup` installs. Run
`elastos setup --list` to inspect the selected manifest's current profiles and
components before installation. The installed `components.json` records what
the selected profile installed. Do not infer parity with this development tree
from the version label or a successful setup. [Install/update acceptance](https://github.com/elastos/elastos-runtime/issues/89)
owns exact public-manifest parity evidence.

## Remove ElastOS

```bash
curl -fsSL https://elastos.elacitylabs.com/install.sh | bash -s -- --uninstall
```

The installer stops this installation's Runtime the same way an install does:
it stops only processes whose ownership records and command match this
installation, and removes nothing if another process holds them. It then
removes the binary, the components (including the release scripts and the
Browser image), the trusted sources, the verified release, and Home's cache
(`~/.cache/elastos`, on a Mac `~/Library/Caches/elastos`), then prints the
PATH line the installer added so you can delete it from your login profile. Your data
directory stays, including Browser profiles and the apps you installed from other
publishers, so installing again continues with the same identity and the same
apps. Pass the same `--install-dir` you installed with. The empty file
`.elastos.install.lock` stays beside the place of the binary, so that an install
and a removal never work at the same time. You can delete it if you do not want
Home again.

If an install or update is running, wait for it to finish. If Home has a
queued or interrupted update, run `elastos home --browser` and follow Home's
instructions. If the installer asks you to run `install.sh` again, use the
install command without `--uninstall`. Retry removal after recovery. If
recovery stops, see [Recover an interrupted update](#recover-an-interrupted-update).

On Linux, the administrator helper owns Browser host access. If you enabled it,
close Browser and remove that access before uninstalling:

```sh
sudo /usr/bin/python3 -I /usr/local/lib/elastos/browser-vm-linux-network.py remove --user "$(id -un)"
```

To delete your data as well, add `--remove-data`:

```bash
curl -fsSL https://elastos.elacitylabs.com/install.sh | bash -s -- --uninstall --remove-data
```

This deletes the ElastOS data directory, including the identity, wallets, and
recovery material stored there. A Recovery Kit file saved outside that directory
remains. Delete that file yourself if you want it gone. Keep your Recovery Kit
and separate data backups first; check the
[storage table](../SECURITY.md#stored-keys-and-recovery) for coverage. If you
publish apps, copy the `publisher` folder of the data directory too: no Recovery
Kit contains its key, and without it you can never update or withdraw your apps.
On another computer the copy opens with the passphrase that this Home had when you
made it, so write that down with it.

## Current isolation and target boundary

Home draws sealed WebAssembly apps. Only Creator, Custody, Player, Reader and
File Viewer use separate tabs. Runtime checks each app's signed launch token and actor.
Home can currently obtain every app's capability, so a compromised Home can
reach those apps' authority. The target limits Home to delegation and gives each
app a separate, revocable capability. The WASM Component authoring path runs in
Wasmtime with memory and fuel limits and Runtime Bus hostcalls.

Providers run as native operating-system processes under the Runtime user's
account. On macOS, and on Linux x86_64 and aarch64, Runtime starts the
localhost, object, chain, DID, wallet and model providers and the local AI
engine inside an operating-system box. Each box holds only the rights compiled
into the signed Runtime. The other native providers, such as IPFS and WebSpace,
start in such a box too, or not at all. The Browser's virtual machine has a box
that hides Home's private folders and does not list every right. Terminal in the browser is a
sealed app without rights of its own; no page starts a program on this computer.

The [data, keys and backups](#data-keys-and-backups) section explains current
host access and the protection target for hosted and locked self-hosted Homes.

The [isolation plan](https://github.com/elastos/elastos-runtime/issues/173)
records the remaining gates. Source checks describe this source tree. Accepted
installed proof binds the exact Runtime, components and app assets to the
journeys tested on that device.

## Data, keys and backups

Runtime stores keys next to the data they protect in its data home. A complete
data-folder copy contains the keys needed to read the protected data. Once a Home
passphrase is set, these keys are encrypted with it, and a copy made since then
needs that passphrase to open the protected data. That includes your website
sign-ins in Browser, your keys for online AI and the publisher key. The
[storage table](../SECURITY.md#stored-keys-and-recovery) says which data stays
plain. Protect the backup with the same care as the running Home. After an update, or
after you set the passphrase, Home needs a moment to put your website sign-ins under
it. Make the copy when **System > Security** no longer says that something can be read.

You can change the passphrase in **System > Security**. A copy from before the change
still opens with the old passphrase, and a copy made later only with the new one. If
somebody else may know the old passphrase, delete the older copies. Your Recovery Kit
does not depend on the passphrase, so you need no new one.

Close Home before you copy the folder, and copy it when no update is open. A copy
opens in another place when its ElastOS program is where it was; if not, run the
installer there once. Its start changes nothing in the folder it came from. Two
Homes that use the same program file also share its updates, so give a copy its
own program if you keep both. **Download Recovery Kit** in **This Home**
saves one recovery file. Keep it under your own control, with its optional
password.
The [storage table](../SECURITY.md#stored-keys-and-recovery) lists its contents
and the data that needs separate backups.

### Copy the data folder

Stop Home first, and leave it stopped until the copy is complete. Then make one
archive of the whole folder. An archive keeps the access rights of the files,
also on a USB stick or a shared drive. On macOS:

```bash
tar -C "$HOME/Library/Application Support" -cpzf "$HOME/elastos-backup.tar.gz" elastos
```

On Linux, use `-C "$HOME/.local/share"`. To put the copy back, stop Home, move the
present data folder aside and unpack the archive in the same place:

```bash
tar -C "$HOME/Library/Application Support" -xpzf "$HOME/elastos-backup.tar.gz"
```

Files that were copied one by one to a disk without access rights come back with
the wrong ones. Home then does not start, names the folder and prints the command
that sets them.

### Move to a new computer

With a Recovery Kit and a saved copy of the `Users` folder, keep this order:

1. Install Home and leave its `Users` folder empty. A Home that has no owner yet
   and finds something there sets up no account, and says so. In that case stop
   Home and move the `Users` folder out of the data folder.
2. Start Home, choose **I already have a Home** and then your Recovery Kit.
3. Stop Home and copy back what is missing. Your folder has the same name as
   before, and `-n` keeps what the recovery has just written:

   ```bash
   cp -Rpn "$HOME/saved/Users/." "$HOME/Library/Application Support/elastos/Users/"
   ```

   On Linux, the last part is `"$HOME/.local/share/elastos/Users/"`.
4. Start Home. Your sign-ins to websites in Browser do not come along this way,
   because the lock of the old Home covers them. Only a copy of the whole data
   folder keeps them. If Browser says that they are under the lock of another Home,
   choose **Reset profile** in its Settings and sign in to the websites again.

Use hosted accounts only for public demos. Keep wallets, private data and
recovery material on your own device until
[hosted protection](https://github.com/elastos/elastos-runtime/issues/209) passes
its acceptance gate. The seed operator can read hosted data, wallet keys and
recovery phrases stored on the seed. Host-side encryption with keys stored
beside the data leaves those secrets accessible to that operator.

Passkeys control sign-in. Locking Home ends all apps and closes Wallet and private
files. The Runtime account and root can read the files on the
disk also while Home is locked. Once the owner has set a Home passphrase, the keys
to private files and to the Wallet accounts that Home made are encrypted with it;
until then, an updated Home keeps them readable beside the data.
[Stored keys and recovery](../SECURITY.md#stored-keys-and-recovery) says which
data stays plain. The protection target covers hosted
operators and root, and other software or OS users while a self-hosted Home is
locked. An unlocked self-hosted Home trusts its owner and their host software.
The Recovery Kit restores the same Profile signing seed and the same built-in
Wallet private keys that were in the export. A new passkey controls sign-in
only; it does not replace those keys. If your device or a Recovery Kit copy was
stolen, move funds to new wallet keys. In **This Home > Security**, exchange your identity key.
If you made and confirmed a **renewal file** before the theft, you need that
file now. If you never confirmed one, each contact must call you and enter
your 24 digits. [A stolen identity key](../SECURITY.md#a-stolen-identity-key)
says what that can and cannot do.

Each new or imported Wallet address has its own key. A Recovery Kit saved
before then does not hold it, so Home asks you to save a new one.

If you lose every passkey, use your Recovery Kit on the same Home, even when guest
accounts are off:

1. On the computer that runs Home, as the user who installed it, run
   the command shown on the sign-in screen, for example
   `elastos identity arm-owner-recovery --origin http://localhost:8090 --rp-id localhost`
   for the installed Home. It prints a
   code that works once and expires in 10 minutes.
2. On the Home sign-in screen, choose **Recover**. Enter the code, choose your
   Recovery Kit (and its password, if it has one), then create a new passkey.
3. Home accepts only the Recovery Kit this Home saved for its admin. The new
   passkey becomes the admin and the old passkey stops working. Any other Kit,
   an expired code or a used code changes nothing. After five wrong codes the
   code stops working; run the command again for a new one.
4. Confirm once more with the new passkey. Then Home brings the Kit in.
5. A Profile and contacts that this Home still has, and that the Kit is not newer
   than, stay as they are. Only what is missing or damaged comes from the Kit.

A guest who lost every passkey creates a new guest account. An admin then chooses
**Make admin** for it in This Home > Accounts. After that the guest imports the
Recovery Kit of the old account in This Home > Security. Only an admin can bring another
account into this Home. Until the admin chooses **Make guest** again, the new account
can do everything that an admin can.

### Restore or save a large Recovery Kit

The sign-in page and **This Home** normally open the Recovery Kit in the browser. If its contents
exceed 32 MiB, run this command on the destination Home as its operator. Use the
original plain or password-protected archive.

```sh
elastos recovery-kit stage --file "/path/to/recovery-kit.json"
```

The command preserves the input file and prints the path to a small private
reference. Select that reference on the sign-in page or in **This Home > Security**.
Use the original kit password when prompted and approve recovery with your
passkey. A reference works on the Home that prepared it. To restore on another
Home, take the original archive there and stage it again.

For a large export, run `elastos recovery-kit enable-export` on the Home. In
**This Home**, choose the option to save the Recovery Kit on this Home and approve the
export. **This Home** shows the archive filename inside `recovery-kit-transfer` in the
Home data directory and clearly notes when an unpassworded save is plain text.
Copy the archive to private offline storage and keep its password if set.
After you verify your offline copy, remove the saved local `.json` archive and
its `.reference.json` file in **This Home** (`Remove from Home computer`) or with
`elastos recovery-kit list` and `elastos recovery-kit remove --sha256 <digest>`
(or `--all`). Protect the reference like the kit itself. Operators who use a
custom Home data directory can add `--data-dir <directory>` to any recovery-kit
command.

Runtime admits one large archive operation per Home at a time and checks available
memory and disk space. If the Home has insufficient resources, free space or
memory and retry with the original archive on a Home with sufficient capacity.

## Trust model

The installer verifies:

1. the `release-head.json` signature against the maintainer DID
2. the `release.json` signature against the same DID
3. the binary's SHA-256 checksum

Runtime setup then verifies `components.json` and each component. The web and
Carrier only carry bytes; signatures, hashes and the maintainer DID establish
trust.

For release and target handoff commands, see the
[runtime user story checklist](RUNTIME_REPO_USER_STORY_CHECKLIST.md) and
[scripts index](../scripts/README.md). Those commands are outside the normal
install path.
