# Security

## Reporting

If you find a security vulnerability, please report it privately via [GitHub Security Advisories](https://github.com/elastos/elastos-runtime/security/advisories/new). Do not open a public issue.

Do not describe an unfixed issue in a public issue, pull request, commit message, or branch name.

## Open today

These points are open in this version. Each link says more.

- [No independent security review](#this-homes-audit-record) of the source
  exists yet.
- Home can currently obtain every app's capability, so a compromised Home can
  reach those apps' authority
  ([isolation](#current-isolation-and-target-boundary)).
- A passkey does not prove that the person saw the exact text that they approve:
  Home draws it, not a display of its own
  ([#178](https://github.com/elastos/elastos-runtime/issues/178)).
- The Runtime account, other software of that account, root and a hosting
  operator can read the files in the data folder, and an operator with access to
  the memory can read keys during use
  ([stored keys](#stored-keys-and-recovery)).
- Some data stays plain on the disk also with a passphrase, such as Community
  messages, notifications and the records of Wallet requests
  ([the table](#stored-keys-and-recovery)).
- Two findings are open:
  [Runtime owns Carrier admission](#runtime-owns-carrier-admission) (Medium) and
  [Contact requests by DID](#contact-requests-by-did) (Low).

## Current isolation and target boundary

Agents are off until an owner turns them on in System > Agents. Helper, the
agent that comes with Home, runs in a closed worker process like every Component
app (below), and each of its plans waits for the owner's approval.

Home draws sealed WebAssembly apps. Only Creator, Custody, Player, Reader and
File Viewer use separate tabs. Runtime checks each app's signed launch token and actor.
Home can currently obtain every app's capability, so a compromised Home can
reach those apps' authority. The target limits Home to delegation and gives each
app a separate, revocable capability.

Each WASM Component app runs in a closed worker process of its own, in Wasmtime
with memory and fuel limits. Another worker compiles it. The worker gets the app
and a channel for its Bus calls, which Runtime checks and answers. It gets none of
Home's keys, and it cannot read Home's files, open a connection or start another
program. This works on macOS and Linux; other systems refuse to start such an app.
An installed Home runs the capsules of its release, matched by signed CID receipts
or signed by the release publisher, and signed Component apps of publishers that
the owner approved.
The [World Computer plan](https://github.com/elastos/elastos-runtime/issues/285)
names what is still to come.

In an installed Home, a second Runtime process starts the apps and answers their
calls, and Home trusts that process to say which running app is calling when it
sends or reads messages: if it were taken over, it could use the apps that a person
has open and has already allowed to use messages, within their rate limit, but no
other app or person, and it gets no file through that connection. While Home is
unlocked, this process also holds the key that opens everybody's private files and
the Wallet accounts that Home made. The apps themselves do not get it.

Providers run as native operating-system processes with the Runtime user's
rights. The did provider and the wallet provider start through
`ProviderBridge::spawn_confined` in
`elastos/crates/elastos-server/src/server_infra.rs`, and that call enters
`os_entry::start_provider`. macOS starts them with `sandbox-exec` under a
Seatbelt profile whose first lines are `(deny default)` and `(deny network*)`,
using a verified copy of the binary. On Linux x86_64 and aarch64 the
child installs the admitted rights rows between fork and exec. Every other
operating system refuses that start. The localhost, object and chain providers
start through `ProviderBridge::spawn_path_allow` with a list of the paths they
may use. Of the `ElastOS` folder, localhost gets `Documents` only: not the
wallet, not the sign-in records, and nothing that is made there later. The other
native providers start through a `FencePlan`, which names the files, programs and
connections each may use (`elastos/crates/elastos-provider-fence`).
When a plan cannot be applied, that provider does not start. The Browser's
virtual machine is the exception to listing rights: its box hides Home's private
folders and keys, and the folder beside Home's own with one half of the key of a
Home that opens by itself, except the disks where Browser keeps people's sign-ins to websites,
and leaves the rest of the computer visible to it. On Linux that box covers what is
there when Home starts. What Home makes or replaces while it runs is covered from the
next start on. The files through which programs of this computer reach the running
Home stay outside its covers. On Linux the Browser's local-exit helper can listen on
an address, because the supported kernels cannot refuse that for a program that may
connect out.

An app that you wrote or fetched yourself could save files in the `ElastOS`
folder outside `Documents` under 2.0.2. After the upgrade those files stay on
disk and encrypted, and v3.0 opens them for no program. Before you
upgrade, let that app copy them to another folder it may use. Home names such a folder in its log at the start.

Runtime starts the
model provider and its separate `llama-server` child through `child::start`, using `model_plan.rs` and
`engine_plan.rs`. On macOS, both use Seatbelt profiles that begin with
`(deny default)` and `(deny network*)`, through a pinned Runtime watcher.
On Linux x86_64 and aarch64, both use Landlock and seccomp confinement.
The Linux engine also starts in its own user and network namespace, because
abstract Unix socket names belong to a network namespace and neither Landlock
nor the bind rule covers them. Runtime requires this private namespace for
Linux engine starts. If the host refuses it, Runtime refuses the start with
"engine network isolation unavailable on this host" before the engine payload
runs. Runtime also confirms the engine's private namespace in the parent
before it accepts the start. Runtime refuses engine start if it cannot create
and confirm this namespace. The refusal names an AppArmor user namespace
restriction when applicable and points to the operator remedies in
[Model provider](docs/MODEL_PROVIDER.md#linux-user-namespaces).
The Linux model provider starts in its own namespace too, where the host gives
one. It cannot open a connection of its own, there or anywhere: Runtime opens
those to its own private sockets, no others, and hands them over. One of these
sockets is the way to an online model. Runtime makes that connection itself, to
the address the owner approved, adds the key, and holds the limits on size, time
and requests in a day. The key never enters the provider's box.
[The way out for an online model](docs/MODEL_PROVIDER.md#the-way-out-for-an-online-model)
lists the limits and the computers where Home refuses it.
Runtime's `engine_owner` owns engine start, health, memory admission,
idle and pressure release, and reap. Runtime brokers private engine sockets;
the model provider owns journaling, token counting, protocol adaptation, and
cancel/release signaling. The rights of both come from the signed Runtime; a
changed manifest in the Home folder is ignored.
[What the engine's box holds](docs/MODEL_PROVIDER.md#what-the-engines-box-holds)
lists each limit and how it is checked. Terminal in the browser is a
sealed app without rights of its own; no page starts a program on this computer.

Home checks every program it starts on an installed release: apps, providers,
and the programs that providers start. The fingerprint and the publisher come
from the signed release, or from an app publisher the owner approved. The ffmpeg
and ffprobe that setup imported are held to a private record setup made of them,
because the release signs only their archive.
Browser's programs are checked at their installed path before the adapter
starts, before each readiness question and before each launch, and then start
from that path. So a process that already runs as the owner's own user could
replace one in between. For node, python3, turnserver, debugfs, crosvm and
vhost-device-vsock, every file unpacked with the program is compared, with a
list whose digest the release signs: a changed, a missing and an added file each
refuse Browser. Browser then names the part. Opening Browser again, or
`elastos setup`, fetches it anew.
One opening of Browser reads each of these files once. At its later checks Home
compares the names again, and reads a file again when it sees that the file is
another one or was changed. These checks find a damaged or exchanged file. They do
not protect Browser from another program of the owner's own account, so install
only what you trust there.

An admin of a Home decides about the Home and never acts as another person on it:
[what an admin can never do](docs/NO_SUPER_USER.md#what-an-admin-can-never-do) lists
what Home refuses, what an admin can do, and what this does not cover.

Stored data has a separate boundary. [Stored keys and recovery](#stored-keys-and-recovery)
explains host access while Home is locked and what the Recovery Kit contains.

An operator can run a Home for visitors with
`elastos setup --host-trust wci-operated --max-storage-bytes <bytes>`; the number
is the most that the hosting pools on it may store. On such a Home nothing that a guest
saves stays after the visit; the account records listed below do. This promise
covers operator-run Homes only. On an ordinary Home a guest is somebody the
owner let in: their apps save under `Users/` as anyone's do, and signing out
removes nothing. If the setting is damaged, Home treats its guests as visitors.

On an operator-run Home the web apps that ship with Home, such as Library and
Assistant, let a guest read but not save. Community chat keeps a record of each
reader, so a guest cannot join it. Home answers "Guests cannot save on this
Home." A changing request is refused unless its route is on a short list:
signing in and out, removing the own account with a fresh passkey, opening apps,
using an open Component app, and reads.

A guest's Component app can save, to scratch storage that ends with the visit.
Runtime encrypts each file with AES-256-GCM before it reaches the disk, under
`enclaves/` in the data folder of the Runtime that started the app. Each app
start gets a new random key, held in a memory page that is locked against
swapping and never written to disk. Opening an app of one window again ends its
earlier start, and the new one runs only after those files are gone. When the
app stops or crashes, the guest signs out, or the session is revoked or expires,
Runtime erases the key, overwrites the files with zeros, removes them and checks
that they are gone. If a wipe fails, stopping the app reports the failure. Home
tries again before the guest can open that app once more in the same visit, when
a guest opens any app, and at its next start. Until then the files stay
encrypted, without a key. If Home itself is killed, the key is lost with the
process, and the next Home start removes the encrypted files that were left. The
names of files and folders stay in memory: on the disk a file has a number, and
Runtime's audit records and logs do not name it, with one exception. When an app
asks for the right to use one exact file, Runtime keeps that request, with the
file's address, in its memory until later requests push it out or Home restarts,
also after the visit. The Home admin who answers sees the address, and an admin
can read it there later. If the app ends in the same moment in which the admin
answers, the record of that answer names the file too. None of this reaches the
disk. How many files there are, how large they are and when they
changed can be seen in that folder until the wipe. On a solid-state disk or a
copy-on-write filesystem, old encrypted blocks can outlast the overwrite;
without the key they stay unreadable.

Such an app can write only to this scratch storage. It cannot use files in
`Users/`, `UsersAI/` or `ElastOS/`, save to Library, publish content or start a
model run. Documents, which opens files from `Users/`, therefore cannot open or
save a guest's document there. The key stays in the Runtime process, and the app
runs in its own worker, as described above. So this protects files on disk and is
not isolation from a compromised Runtime. It works on macOS and Linux; other systems
refuse to start a guest's Component app on an operator-run Home.

A visit does leave account records, so the guest can come back. After sign-out
Home keeps, in its data folder:

- `ElastOS/System/Auth/auth-state.json`: the account name, its sign-in methods,
  ended sessions and audit records. The Runtime that started the app keeps audit
  records in a file of the same name. A crash can leave an unfinished copy beside
  either file.
- `identity/credentials.json`: the public half of the passkey, encrypted.
- `Users/<person>/.AppData/ElastOS/Profile/profile-authority.json`: the Profile.
- `ElastOS/System/Auth/passkey-step-up`: after a guest removed their account, a
  record that this passkey answer was used. It counts for minutes. Home keeps the
  latest 64 such records of everybody on this Home together for longer. Later
  passkey answers push it out.
- `capability_store`: random numbers of ended permissions. They name nobody.

Audit records say when an app used guest storage. They do not hold
their contents, and name a file only in the exception above. Opening a file in a shared space can also make Home keep its own
copy of that file; the copy does not name the reader.

Home runs a second, public IPFS node only on a Home that offers metadata
sharing, which is off by default, and only after the Home admin agrees in
Inbox with a passkey. That node holds only the metadata folders and covers of the assets
this Home mints, which the Runtime validates before import. It is a
Runtime-only target with no HTTP gateway, and capsules cannot reach it. The
IPFS network records this Home's network address with what it shares. Stop
sharing ends the Home's sharing and survives a restart; copies that other
nodes keep stay public. On macOS, "stopped" relies on the records of the public
node: without them a node that still runs is not noticed, and restarting the
computer ends it. On Linux Home also looks for a running node that was started
with this Home's public store, and for no other. Protected ciphertext stays in the private store, which
runs offline
([Public Metadata Store](docs/CONTENT_AVAILABILITY.md#public-metadata-store)).

The [isolation plan](https://github.com/elastos/elastos-runtime/issues/173)
records the remaining gates. Source checks describe this source tree. Accepted
installed proof binds the exact Runtime, components and app assets to the
journeys tested on that device.

## How other Homes reach this Home

Home listens for other Homes on UDP port 4433. It asks the router, by UPnP, PCP
or NAT-PMP, to pass that port on to it, so that they can reach it directly. If
you do not want this, turn off automatic port opening in the router.

A new Home joins Community, and the Homes connected there pass each other's
addresses on. **Leave Community** ends the messages, presence and Discovery, and
with the connection there also this exchange of addresses. A restart does not join
again. Who learned your address before still has it. The Homes that pass on news of
published apps are a second such meeting place, and your Home stays there after
Leave Community. A Home stays out of both only when you choose `--isolated` for the
installer or for `elastos setup` before its first start.

## Answers to apps

By default a person's yes to an app is a grant for the run of that app, and Home
keeps nothing of it. The owner of a Home can choose, with a passkey, that answers
last. Then Home keeps an answer about one folder or one file of the person who
answered, to read or to write, for one installation of one publisher's app. All
files, deleting, messages, identity, money and services are never kept.

The kept answer is no grant. When the app asks in a later run, Runtime reads the
list, issues a grant for that run, and records it as after a press in Inbox.
Every use is checked against that grant. The answer ends when the person takes it
back, when the app is removed, when an update asks for more, when nobody used it
for 90 days, and with `elastos emergency rotate` or a request to revoke all
grants. Taking it back removes the answer first and then the grants of the
running app.

Home keeps the list in `ElastOS/System/Auth/app-answers.json`, beside the list of
installed apps, readable by the Home user only. Home trusts the other programs of
that account with both lists, as with the rest of its data folder, so install only
what you trust there. When Home cannot read it, the person is asked, as without a
list. Taking back then ends the grants of the running app only, and the page says
that a kept answer can count again.

This Home > Permissions shows these answers, the grants of running apps, what
contacts may use, and the owner's permissions for Home's own apps. It reads each
from the record that decides about it, ends it there, and says so when a part
could not be read.

## Browser internet consent

A new or updated Home starts with Browser internet access off. The Home owner
allows this computer's internet connection for Browser with a passkey. The
request belongs to Inbox, whose own page Home shows over the Browser window. Runtime binds that approval to its request ID and expiry.
Browser Settings offers Manage in Inbox. Inbox confirms Turn Off. This Home >
Permissions can turn it off too. Both require a passkey, and a yes is given in
Inbox only. Runtime
stores the consent decision separately from the capability token; the decision,
Inbox and Browser responses contain no token bytes.

Runtime admits internet access only through VM Browser engines. This includes
remote VM engines. Hosted, native and test-only Playwright engines are refused
on the Runtime Browser path. The Browser frame uses the VM Open route; legacy
Net HTTP, connect, resolve and stream routes return 410. Runtime owns Exit and
Net resources. App capability requests and existing app tokens cannot access
them. Direct owner shell network writes require an explicit capability token.
Each Browser launch receives its own Runtime
instance binding. Runtime checks the current grant at provider dispatch and at
each Exit relay open. Stop writes the revoked decision before it invalidates the
grant generation, cancels Runtime-owned byte copies and acknowledges completion.
A provider fetch or Chain call accepted before Stop can still finish. A remote
engine can take longer to close, while Runtime has already stopped its copies.
An accepted Carrier invocation can keep Stop pending until its reply arrives.
Inbox keeps Turn Off available to retry until Runtime confirms cleanup.

The approval display still has the [trusted-display gap (#178)](https://github.com/elastos/elastos-runtime/issues/178).
Home renders the request and starts the passkey ceremony; WebAuthn does not prove
that the person saw that exact text on an independent trusted display. The target
is a trusted display that binds what the person sees to the approved effect.

## Connection to the publisher's server

From every start, and also while it is locked, an installed Home stays connected
to the meeting point of its release. This is the publisher's server,
`elastos.elacitylabs.com`. Other Homes find yours there and reach it when a
router stands between you. `elastos setup --isolated` and Leave Community do not
end this connection.

The meeting point learns the Carrier ID of your Home, the address it connects from
and the hours it runs. When two Homes cannot connect directly, their traffic goes
through it. Then it sees which two Homes talk, when and how much. It cannot read
the traffic, because that is encrypted from Home to Home.

The update service and the Community node run on the same server. So the publisher
can put together the address and hours of your Home with your name, with who asked
whom to be a contact, and with the Marketplace items that your Home asks it for.
[Contact requests by DID](#contact-requests-by-did) says when it gets your name.
Homes also pass on news of published apps. They meet for that through the Community
node, also after Leave Community, and see each other's Carrier ID and address.

To end the connection to the meeting point, set `ELASTOS_CARRIER_NETWORK=direct` in
Runtime's environment before starting it. Restart Runtime after changing this
setting. Then only Homes on your local network, and Homes at an address that yours
can reach directly, can connect. Most home routers stop everybody else: messages,
files, shared models and Community posts then do not arrive. Home still asks the
same server for updates, and for Community until you leave it.

## Stored keys and recovery

Paths below are relative to the Home
data folder; `<person>` is that person's folder name. The table describes
application encryption; file names and filesystem metadata stay readable.

Runtime creates a person's data key during Profile setup or, if the key is missing,
during Recovery Kit export. The person's recovery phrase protects that key.
Runtime keeps an internal recovery record, including the
phrase, encrypted in `ElastOS/System/Auth/auth-state.json`; the archive key is
wrapped as `recovery-archive.key.enc` beside it. The Home passphrase opens it
and Runtime writes no readable copy. Before a person's data key exists,
Assistant, direct messages, and People refuse saves. Documents, Library, and
Home settings can instead write plain data.

An owner can also let the key store of the computer that runs Home open it: the
login Keychain of a Mac or the Secret Service of a Linux desktop. Home then keeps
the key that the passphrase makes in `ElastOS/System/Auth/home-key-store.enc`,
wrapped by a random key that only the store has. Any later copy of the Home
folder, be it a backup or a moved folder, has the file without that key. In the
same account of this computer the key store opens the copy as it opens this Home,
for as long as it keeps that key. On another computer, or in another account, the
copy needs the passphrase. A copy of the whole disk can also hold the key store
itself, which the password of that account protects.
Home asks the store only after the owner has signed in with a passkey, and the
passphrase keeps working whatever the store does. On a Mac the Keychain gives the
key to the program that saved it, so an updated Home may need the passphrase
once. On Linux the key store trusts every program of the signed-in account. So
with this choice the lock does not protect Home from somebody who can use that
account while its key store is open. Turn it on only where nobody else uses your
account, and lock the computer when you leave it. It is off until the owner turns
it on, and turning it off removes both the file and the key.

An updated Home whose owner answers "Later" keeps working as before with its
existing `recovery-archive.key` and `wallet-key.hex`, without the protection of
a passphrase. Setting the passphrase wraps both keys and keeps only the wrapped
files.

The lock of a Home with a passphrase also covers three things that no file key
opens: the disk of each person's Browser with their sign-ins to websites, the
keys for online AI, and the keys that sign a person's apps and shared links. Each
kind has a key of its own, made with HKDF from the key in
`recovery-archive.key.enc`, so no other key file exists for them, and a new
passphrase leaves them as they are. The files keep their names. An earlier
ElastOS refuses them and makes no new key in their place.

- **Keys for online AI** are sealed with AES-256-GCM, each for its own file name.
  A key that an operator wrote into `config.json` is sealed there.
- **The publisher key and the key for shared links** are sealed twice in one
  file: with the key above and with the passphrase. The second is for a person's
  own copy of the folder, which has to open on another computer. A command such as
  `elastos capsule sign` asks the running Home for the key while Home is open.
  Otherwise it asks for the passphrase in the terminal, and without a terminal it
  refuses. Only programs of the account that runs Home can ask, and they could
  read the file itself before.
- **The disk of Browser** is encrypted by Linux inside Browser's machine, with
  dm-crypt (AES-256-XTS). The first MiB of the file holds a mark, a random salt and
  a check value. Runtime gives the machine the key at each start, on the private
  line that also brings its one-time password. The key is on no command line and in
  no file or log of this computer. Encryption of a disk keeps its content secret;
  it does not show that somebody changed it.

At each unlock Home looks for what an earlier version, or this Home before it had
a passphrase, left readable. It writes a sealed copy beside the old file, checks
it, puts it in the old file's place in one step and overwrites the old bytes. After
a stop at any moment the old file or the new one is whole, and the next unlock goes
on. The disk of Browser needs its size once more as free space for that, usually 2
GB. Without it Browser does not open and says what it needs. **System > Security**
names what the lock does not cover yet. On a solid-state disk, or on a file system
that copies on write, old blocks can outlast the overwriting.

The disk of Browser is sealed while Home already works, about 10 seconds for 2 GB on
a fast computer, and only when Browser is closed. A lock or a sign-out in that time
does not end it: Home closes Browser, goes on with a key that opens only these disks,
and forgets the key when it is done. Until then the locked Home says that your
sign-ins to websites can still be read, and asks to be left running. It says so too when it
cannot do it, for example without enough room. Then, and when Home is stopped before
it is done, the disk stays readable until the next unlock.

`identity/device.key` stays readable. A locked Home needs it to start, to answer
its owner and to sign its security record. It opens no file, no Wallet account and
nothing of the above.

So do the keys with which the program itself works from its start: `signing_key`
for the rights it gives to running apps, `ca.key` and `tls.key` for its certificate,
and the key in `ipfs-repo/config` that names its file store to others. Each Home
makes its own. They open nothing of a person's either, but whoever has them can pose
as this computer, so protect a backup of the folder.

After protection exists, Home encrypts a write only when the write goes through
principal-root protection. Document titles and names in
`ElastOS/Documents/<document>/document.json`, the Library publication index,
Community history, notifications, model run records, and Wallet account and
approval records stay plain. For existing plain files in scanned protected
folders, Home encrypts in place only when the file is 16 MiB or less and the
batch is at most 64 files and 64 MiB. Larger files stay plain until you move
them out and upload them again in Library, which encrypts uploads of up to 100
MiB.

While an upload over 512 KiB arrives, Home keeps its parts in
`Runtime/ObjectUploadSessions/<id>/payload.bin`, sealed with a key that is only
in Home's memory. An interrupted upload cannot be resumed. Home drops the key
and removes the parts when it locks. If they cannot be removed then, they stay
sealed until Home starts again. A later chunked upload removes parts that have
received no data for 24 hours. Older versions kept these parts readable. This version removes
what they left when it starts.

Library can encrypt a surviving plain file of 16 MiB or less when it reads
it. Migration and
Recovery Kit export scan Library folders under each person (Desktop,
Documents, Pictures, Videos, Downloads, Public, `.Trash`, and Library under
AppData) and also Assistant, Home, Profile, Home Agent, transaction effects,
GBA, and declared capsule storage roots. Chat and People folders are not in
that declared inventory; only their service writers use principal-root
protection for new saves, and a plain file copied into those folders stays
plain without blocking Kit export. A plain file over the size or batch
limits in any scanned root blocks Recovery Kit export until you fix it.

A Home with a passphrase that finds a plain file in a visible Library folder when it
starts, starts locked and encrypts the file when you unlock it. It does not start
beside a file over those limits or a plain file under `.AppData` or `.Trash`, and
names the file. A Home without a passphrase does not start beside a plain file and
prints the command that encrypts it. An encryption step that was stopped is
finished at the next start, or at the unlock.

System's **Download Recovery Kit** saves one recovery file for the signed-in
person, with optional password protection. If you leave the password empty, Home
writes plain JSON that includes Wallet private keys, the recovery phrase, and
the Profile signing seed when a Profile is present. Use a strong password and
keep the file offline. The Auth archive holds the person's data key. A page
cannot see whether the browser kept the file, so a kit counts as saved only
after the person chooses **I have the file** in System.

The Wallet provider starts locked. It accepts a 32-byte storage key from
Runtime through the private `unlock` request and clears the key on lock,
shutdown or a new initialization. Managed signing and recovery operations
require an unlocked provider. A locked Home answers no Wallet request at all.
The provider
neither reads nor creates `wallet-key.hex`. Runtime keeps the storage key wrapped
as `ElastOS/SystemServices/Wallet/wallet-key.enc` under the same Home passphrase.
Protect any other copy of an existing key file as a secret.

After the passphrase is set, an older version cannot open private files or
built-in Wallet accounts. If one ran anyway and left its own key files, Home
names the file to move away before it unlocks. While Home is open, its owner can
set another passphrase. That takes a fresh passkey approval and the present
passphrase. An owner who forgot it says so, and the passkey approval is enough.
Home looks at the confirmation first and counts each try together with the tries
at the lock. Both keys stay the same and are wrapped again: Runtime writes a
record with both new files first, and `recovery-archive.key.enc` decides, so
after a stop at any moment one of the two passphrases opens Home as a whole. A
copy from before the change still opens with the old passphrase, with the same
keys inside: a new passphrase does not help against somebody who has such a copy
and knows its passphrase, and a disk that is not encrypted can still hold the
blocks of a deleted file. Everybody stays signed in and Home stays open; the next
unlock takes the new passphrase from every owner. A Recovery Kit does not depend
on the passphrase.

The owner of a server can let Home open by itself after a restart, in **System >
Security**. It is off until they choose it, with the passphrase and a fresh
confirmation with the passkey. Home then keeps two halves: a random key in the
folder `<data folder>-opens-by-itself` beside its data folder, and the key that the
passphrase makes, sealed with it, in `ElastOS/System/Auth/opens-by-itself.enc`. One
half opens nothing, so a copy of the data folder alone still needs the passphrase.
Whoever has the whole disk, or a backup of all of it, has both and can open Home.
That is the price of the choice, and the page says so before the owner chooses.
While it is on, Home also stays open without a signed-in owner. **Lock Screen** of
an owner locks it for everybody, until an owner unlocks it or Home starts again;
a guest's does not. Each such start is in the security record. When the process
that keeps the keys ends in an open Home, Home locks and opens by itself again. A new
passphrase renews the half in the data folder. When the halves are missing, damaged
or older than the passphrase, Home stays locked, says why, and the passphrase opens
it. Turning the choice off removes both, and so does uninstalling with the data.

When Home is locked and the passphrase is lost, nobody can reset it. Stop Home
and give its data folder and the program `~/.local/bin/elastos` other names
([where they are](docs/INSTALL.md#installed-files)). Then run the install command
again and choose Recover account with a saved Recovery Kit. Home locks when its
last signed-in owner signs out or uses Lock Screen. While Home is locked, files
you share with your contacts wait until you unlock this Home.

| Data and storage path | Encrypted on disk? | Key location | Recovery Kit restores |
|---|---|---|---|
| Wallet sign-in authority: `ElastOS/System/Auth/wallet-signin.json` | Plain JSON | None | Wallet sign-in authority is cleared by account recovery; add the wallets again |
| Home recovery authority: `ElastOS/System/Auth/auth-state.json` | Recovery material only; other auth state is plain | `recovery-archive.key.enc` in the same Auth folder | Home recovery authority and data key (not passkeys or sessions) |
| Assistant conversations and drafts: `Users/<person>/.AppData/ElastOS/Assistant/workspace-v2.json` and legacy `workspace.json` | Yes; answers also appear in model run records | Person's data key | Data key; files separate |
| Direct messages: `Users/<person>/.AppData/ElastOS/Chat/direct-messages.json` and `direct-messages-newer.json`; which wait, are unread or deleted, and the quiet hours in `direct-notes.json`; their photos and files in the folder `files` beside them | Yes for a Chat service write. A copied plain file at this path stays plain, and Home still starts. | Person's data key | Data key; files separate |
| App messages: `Users/<person>/.AppData/ElastOS/Messages/app-messages.json`, until one of the person's apps is finished with them | Yes | Person's data key | Data key; files separate |
| Community history: `collaboration/default-conversation/history-v1.json` and plain message envelopes in `state-v1.json` | No | None | Omitted |
| Contacts and Profile: `Users/<person>/.AppData/ElastOS/People`, `Users/<person>/.AppData/ElastOS/Profile` | Yes for Home-written bodies; a copied plain file stays plain until re-written | Person's data key; Profile signing key inside the protected file | Profile identity and contacts present at export |
| Exchanged keys of others: `Users/<person>/.AppData/ElastOS/People/identity-key-state.json`, and for Community and rooms `collaboration/known-identity-keys.json` | The first as Contacts and Profile; the second no, it holds only signed public keys | Person's data key; none | The first, and from it the second for this person and their contacts; other people's omitted |
| Documents: `Users/<person>/Documents`; titles and file names in `ElastOS/Documents/<document>/document.json`; published bytes in `ipfs-repo` | Bodies Home writes after protection exists use principal-root protection; existing files stay plain if over 16 MiB or if the batch is over 64 files or 64 MiB until re-written; only plain files inside scanned roots for these reasons block Kit export; metadata and published bytes are plain | Person's data key for bodies | Data key; files separate |
| Library files and records under `Users/<person>`; publication index under `ElastOS/SystemServices/Library`; published bytes in `ipfs-repo` | Private files and records Library writes after protection exists use principal-root protection; an earlier plain file stays plain if it is over 16 MiB, if its batch is over 64 files or 64 MiB, or if it is outside the migration folders; only plain files inside scanned roots block Kit export; files outside those roots remain unchecked and may stay plain; published bytes and shared index are plain | Person's data key for private files/records | Data key; files separate |
| Spaces: `ElastOS/SystemServices/WebSpaces` | No | None | Omitted |
| List for Search, with file names and the words of text files: `Users/<person>/.AppData/LocalHost/.Runtime/Library/search-list.bin` | Yes; files without protection have no list | Person's data key | Omitted; Home makes it again from the files |
| Notifications: `Local/Shared/System/Notifications` | No | None | Omitted |
| Built-in Wallet: `ElastOS/SystemServices/Wallet/wallet-state.json` | Signing keys only; account and approval records are plain | Derived in memory from the storage key supplied by Runtime and the person's principal ID | Active built-in Wallet account keys at export; export a key before removing an account |
| Browser profile: `Users/<person>/BrowserProfiles/default/profile.ext4`; on Linux below `browser-profiles/`, with a link in the old place. The chosen display and way out are in `Users/<person>/BrowserProfiles/default/choice.json`, always plain | Yes, from the first unlock with a Home passphrase; until then plain, and until Home has sealed the disk that it finds | Made from the key in `recovery-archive.key.enc` and a salt in the disk's first MiB | Omitted |
| Model run records: `providers/model-provider/journal` | No; retains answers, events, and a hash of the input under its retention policy | None | Omitted |
| Model provider credentials: `providers/model-provider/secrets` | Yes, from the first unlock with a Home passphrase; until then plain in files restricted to the host account | Made from the key in `recovery-archive.key.enc` | Omitted |
| Publisher key and app catalog: `publisher/` | The key, from the first unlock with a Home passphrase; until then plain. The signed catalog is plain | `signing.key` in the same folder, sealed with a key made from the one in `recovery-archive.key.enc` and once more with the passphrase | Omitted; without this key you can never update or withdraw your apps. Copy the whole folder after each publish or withdrawal, and write down the passphrase of that day |
| Key for shared links: `shares/signing.key` | From the first unlock with a Home passphrase; until then plain | As the publisher key | Omitted |
| Home settings: `Users/<person>/.AppData/ElastOS/Home` | Settings Home writes after protection exists use principal-root protection, including `preferences.json`; same in-place limits as Documents; the Browser profile disk has a row of its own | Person's data key | Data key; files separate |

Community history, notifications, document metadata, Spaces, and the Wallet file
are shared Home files, outside each person's private folder. Everybody with an
account on this Home can open its Spaces in Library, and can change and delete
what is in a writable one.

The Runtime account, software running as that host account, root and the
hosting operator can read files in the Home data folder even while Home is
locked. This includes recovery material and, until the owner sets the Home
passphrase, the keys of an updated Home.
An operator with access to process memory can also read keys during use.
Passkeys and added wallets control sign-in; passkeys approve changes. An unlocked
self-hosted Home trusts its owner and
their host software. Protection against
hosted operators and root belongs to [hosted protection (#209)](https://github.com/elastos/elastos-runtime/issues/209);
protection against other software or OS users while a self-hosted Home is locked
belongs to [locked Home protection (#210)](https://github.com/elastos/elastos-runtime/issues/210).
The Recovery Kit restores the same Profile signing seed and the same built-in
Wallet private keys that were in the export. A new passkey controls sign-in
only; it does not replace those keys. If your device or a Recovery Kit copy was
stolen, move funds to new wallet keys and
exchange your identity key in This Home > Security.
If you made and confirmed a **renewal file** before the theft, you need that
file now. If you never confirmed one, each contact must call you and enter
your 24 digits. [A stolen identity key](#a-stolen-identity-key)
says what that can and cannot do.

A complete data-folder copy contains the keys needed to read the protected data.
Once a Home passphrase is set, these keys are encrypted with it, and a copy made
since then needs that passphrase to open the protected data. That includes your
website sign-ins in Browser, your keys for online AI and the publisher key. The
table above says which data stays plain. Protect that backup and your Recovery Kit as secrets. Use hosted accounts only for public
demos; keep wallets, private data, and recovery material on your own device until
hosted protection passes its acceptance gate. Independent review and installed
proof remain security gates.

The Recovery Kit is not a whole-Home backup. Keep separate backups as listed in
the table before the disk is lost. [Backup and recovery (#567)](https://github.com/elastos/elastos-runtime/issues/567),
[file backup (#603)](https://github.com/elastos/elastos-runtime/issues/603),
and [replicas on your own devices (#498)](https://github.com/elastos/elastos-runtime/issues/498)
own that work. The [target storage model](docs/STORAGE_AND_ACCESS.md) explains
working copies, revisions, heads, keys, and replicas.

### A stolen identity key

Your ID is the name of your first identity key and never changes. The Recovery
Kit holds the key itself, so whoever steals a Kit, or a device that is open, can
write as you. In This Home > Security you exchange the key for a new one. Contacts,
conversations, rooms, shares, wallet and apps stay with your ID.

What proves that it is you and not the thief is a **renewal file**. Home makes it
once, keeps no copy, and never puts it into a Kit; it counts only after you gave
it back once. From then on an exchange needs the present key and this file
together, so neither the Kit alone nor the file alone is enough. If you never
confirmed a file, you can still exchange the key, and each contact then has to
call you and type 24 digits. Each exchange names the file for the next one. An
exchange takes a passkey; a wallet sign-in is not enough.

| Who | What happens after an exchange |
| --- | --- |
| A contact whose Home knew your renewal file | takes the new key by itself |
| A contact whose Home did not | is on hold: nothing goes to or comes from either key until that person calls you and types the 24 digits your Home shows |
| A contact on an earlier version | keeps the old state until their Home is updated. On your same device you go on writing to each other; from a new device you do not until then. Call them: they should update, and until then not trust what arrives in your name |
| A Home that meets you in Community or a room | takes nothing signed with the old key once it has seen your exchange. So exchange the key as soon as you notice a theft. If that Home holds to another exchange in your name, an admin there can confirm yours for a contact |

Homes seal what they send you with the key that they know as yours. After an
exchange your Home opens only what is sealed for the new key. Until the other
Home has heard of the exchange, its messages do not arrive and it tries again.
They are still sealed for the old key, so call people who write to you about
private things, and ask them to wait until your new key has arrived.

A later exchange counts over an earlier key because of its number. No clock and
no revision changes that.

What it cannot do:

- Take back what the Kit or the device already held: messages, files, and the
  wallet keys. Move your money to a new wallet.
- Help when a thief has both the Kit and the renewal file. Keep them apart.
- Help with a contact whose Home heard of another renewal file before yours.
  That contact has to add you by your new ID. So make the file early, before
  anything is stolen.
- Shut out a copy of the device on which you make the exchange: whoever has its
  whole data folder has the key of the device too. Then exchange the key on
  another device: save a new Recovery Kit here, set up Home there with it, and
  use your newest renewal file. After that the earlier device signs nothing for
  you. A Kit from before your last exchange does not help: contacts refuse the
  key in it.
- Tell a false new ID of yours from the true one. So People asks that person to
  call you first. Who adds a false one all the same waits for a key that never
  comes, until they add your true ID. If you never exchanged your key, you have to
  do it then.
- Replace a lost renewal file. Contacts count on the first one.
- Reach people who have only your old ID and never met you. After an exchange
  the ID you hand out names the new key too, and nobody else can answer for it.
- Bring the present key back without a Kit saved after the exchange. Home asks
  for a new Kit until you saved one.

A Home that goes back to an earlier version after its own exchange cannot open
that Profile there, instead of going on with the stolen key. Community messages
of somebody with a new key reach Homes of an earlier version not at all, and
Homes that were away only live, not as part of the older messages they fetch.

An agent keeps its identity too. Its owner exchanges its key with a passkey; an
agent has no contacts outside this Home, so it needs no renewal file. Plans that
the old key signed and that still wait are closed.

## This Home's audit record

Home keeps a signed record of security events: sign-ins, passkey changes, owner
approvals, agent stops and key rotations. Each entry is signed with this Home's
device key and holds the hash of the entry before it. A separate signed end mark
says where the record ends. Home checks the record at every start, and
`elastos security verify-audit` checks it at any time without changing it.

The check refuses a record with a changed, removed, added or reordered entry, an
older copy of the record, and a missing end mark. Home keeps the newest 512
entries of everybody; a signed anchor ties them to the entries before. The
owner's entries that make room for newer ones go to a second signed list, which
keeps the newest 512 of them (without mere extensions of a sign-in, without
Library's work on files and without what pages in Browser read from a chain). The
check covers that list and prints how many there are, with the first and last
number; write these down too. A record from before there was such a list starts
one when the next entry makes room. Folders, properties and previews in Library
leave no entry. A file opened in an app, a download and a change to a file do.

A small signed file, `owner-audit-required.json`, says that there is a list and
which. When the list is missing, changed or older, the command fails and says so.
Home starts all the same. With its next entry Home writes into the record what
it found, and begins a new list when the old one is not whole; the command then
prints the date. A key rotation is such an entry too. When only the file cannot
be read or saved, Home goes on, notes it once, and the command goes on telling.
The command checks what is there. Compare the numbers it prints with the ones
you wrote down: they show you when a list is gone.

When the check refuses the record, Home does not start. It says at the terminal
what is wrong, in the same words as the command, and changes nothing in the
record. To use the Home again, put back a complete backup of its folder. Without
one, start a new Home and recover the account there with its Recovery Kit.

Home's own check at a start is the same with one exception. When only the end mark
is missing, a start takes that for a first save that was interrupted, for example
by a power cut, and writes a new end mark. Refusing there would lock the owner
out. After such a start the command cannot tell that the end mark was missing. So
run it before you start Home again when something looks wrong. A key rotation
adds nothing to a record that the command refuses.

The device key is on the same computer. Someone who can read that key can sign a
new record, and someone who puts back an older copy of both files gets an older
record that checks out. So write down the last record number and the check value
that the command prints, and keep them in another place.

This record is not an independent audit. The security review of the source is a
separate signed file, checked by the same command. No such signed review exists
yet. [Its scope](docs/security-audit/SCOPE.json) and
[its rules](docs/security-audit/PROTOCOL.md) are in this repository. A review
verifies only when no Critical or High finding is listed below, and when the
person who signed it accepted every listed finding by name. It covers six areas:
admission, confinement, the embedded loader, the secure storage area, paid
content, and sign-in with sessions, permissions and updates. It does not cover
messages between Homes. It also leaves out 206 trusted files that the scope lists
as `outside`, each with a reason; the largest group is what an app may do while
it runs. The command shows these reasons before a person signs.

## Open Findings

The following security-relevant findings remain open in the current runtime and are documented here for transparency.

### Runtime owns Carrier admission

**Severity:** Medium
**Files:** `elastos/crates/elastos-server/src/carrier.rs`, `elastos/crates/elastos-server/src/carrier_service.rs`
**Status:** Open (host-plane envelope)

Runtime identifies each Carrier peer by its endpoint key. A key alone gives no
authority. A Home serves a peer's `content/fetch` only for a CID that an active
publication on it lists, and a Library publication only to a peer whose
authenticated device belongs to an accepted contact of the person who
published it, as receiving Homes take files only from contacts. A file that a
person shares with one contact has a record and a stored copy of its own, and
only the authenticated device of that contact gets it. Everybody else, other
contacts included, gets the answer for content that this Home does not have.
Only Home's own sheet shares a file with one person, with Home's authority; an
app can ask Home to open that sheet and learns no contact. The plain index of
what is shared names such a contact only as a digest. Taking the file back
ends the record first, before Home looks after the stored copy. A person whom
the owner removes from their contacts gets nothing more. The check names the
contact's Home, so other people on that same Home are kept apart by that Home,
not by this one: share a file with one person only if you trust the Home that they
use. A Home that serves publisher content cannot share with one person, because
it serves without these checks. A protected
listing's sealed payload is served to any peer; opening it needs the key
release a purchase grants. A pin is only local storage: files received in
Chat and models stay pinned. A pin alone does not permit peer reads.
Unpublish withdraws the record, which stops new transfers of
that file at once, unless another file still shared on this Home (yours or
another person's) has the same contents. For new ordinary Library publications,
Unpublish releases that publication's stored copy and requests deletion of
its blocks. Other pins protect shared contents. Earlier copies and copies
left after interrupted cleanup can remain. Home has no separate control or
command to remove those copies.
A Home answers a peer's read in one message and checks again just before
sending it, so a read under way when the publication is withdrawn is refused
on the same terms. Bytes already sent can't be recalled.
Over HTTP, an ordinary Home's raw CID routes (`/content/<cid>`, `/ipfs/<cid>`,
`/s/<cid>`) answer only its own Home and app sessions; a seed keeps its public
CID gateway. A file that a person of this Home shares, or gets from a contact,
is there for that person alone: for everybody else on this Home it is not here,
also after the share has ended. Home notes that beside the index of what is
shared, and notes that cannot be read let nobody read. Covers, listings and models
are there for all people of this Home. So can files be that were shared or received
with an earlier version: give an account here only to people who may see those.
Only a node that serves publisher content (a seed) answers the raw
`content_fetch` byte operation or serves without these checks. In this
release a seed accepts no new replicas from other Homes; replicas it already holds
stay. A Home accepts a new replica from a peer only if the owner gave that peer
the `content.replica` permission; replicas it already holds stay. The owner
trusts such a peer like an own device: it can ask the Home to pin content,
import complete content and read storage status. An import pins only the CID
it was asked for and never removes an existing pin. No peer can publish,
remove or repair content on a Home or a seed. Peers cannot use the
availability provider. A Home signs an availability announcement only from its
own pin state. Peers cannot push or read gossip messages directly. Only topics
that a Home joins keep messages: at most 100 joined by name and 128 of single
items. When all 128 are taken, a new item takes the place of one that is not in
use, a fetched one before an announced one; if all are in use, it is refused.
A granted peer's `ensure` (once the pin succeeds) announces the CID and joins its
topic, so a granted peer shares the 128 places with the items of the Home and
takes none of the 100. A granted peer's
`import_exact`, `admission` and `status`, and any peer's `fetch`, join no
topic. No peer can push a whole object with `import_object`.

Host-process provider capsules use a raw operation and path envelope without a
capsule capability token. Runtime owns admission for this trusted provider
class. Manifests and audit output must show this boundary. The envelope does
not grant capsule authority.

### Contact requests by DID

**Severity:** Low
**Files:** `elastos/crates/elastos-server/src/collaboration_discovery_runtime.rs`, `elastos/crates/elastos-server/src/collaboration_contact_store.rs`
**Status:** Open ([#86](https://github.com/elastos/elastos-runtime/issues/86))

Anyone who has a Profile's DID can send it one contact request through the
seed's Community node, whether or not that Profile is visible in Discovery.
The node learns which Profile asked which and holds the requester's signed
Profile. It also learns who can be asked. While a person is signed in, their
Home asks the node for new requests every 30 seconds, and every 15 seconds while
Public is on. Each question carries that person's signed Profile, so the node
gets their name, handle and Profile DID, with the Carrier ID and the address of
their Home. This also happens when Public is off or they are hidden in Community.
Leave Community ends these questions. Only the device that signed a request, answer or mailbox
read may submit it, and the recipient's Home checks every request and answer
itself. The per-sender and per-device limits are for one identity. The node
keeps at most 16 requests for one person, each for at most 24 hours. When all
places are taken, other requests to that person wait. Leave Community stops all
requests.

## Resolved Findings

These findings are resolved in source but remain listed as security history because they shaped the runtime contract.

### Whole-object content replies

**Status:** Fixed in source ([#341](https://github.com/elastos/elastos-runtime/issues/341))

Home stages a file in chunks of at most 64 KiB with a 30-second idle limit.
It checks the size, end of stream and content ID before import. The sender
checks access before reading and again before sending. Local providers
still handle complete objects.

### Capability state and key rotation are not restart safe

**Severity:** High
**Status:** Fixed in source for rotation

`elastos emergency rotate` reports success after Runtime saves the key and
epoch. Runtime creates private temporary files beside each destination,
syncs their contents, then replaces the key and syncs its directory first.
If power fails before the epoch changes, the new key already rejects all
old signatures. Runtime restores the previous files on a write error and
keeps the active key and epoch until both directory syncs succeed.
The rotation starts only when Home can add it to its signed audit record; the
owner can decide otherwise with `--without-record`, and the command then says
that the record does not show it. Restart the running Home to load the new key; the
earlier permissions end then. A rotation signs nobody out. Home also refuses to start
when it cannot save its first key, or cannot read the saved one: it never
runs with a key that exists only in memory.

On Unix, the shell confirms a request to revoke all grants after Runtime
saves the new epoch. If the store is busy, retry when the other writer
finishes. On platforms without the required directory operations, Runtime
refuses key rotation and persistent epoch changes.

**Recovery for a damaged capability epoch**

Home accepts the existing decimal `capability_store/epoch` format. Older
Homes can have an empty or damaged file after an interrupted write. Home
stops at startup if the file is unreadable or invalid. Keep Home stopped
and restore the latest verified epoch for this Home. Use a copy that
includes every completed revocation for the current signing key. If you
cannot verify that value, keep Home offline and contact the operator for
recovery. Deleting the file or resetting it to zero can restore revoked
grants because a Home without an epoch file starts at zero.

Home also stops at startup if `capability_store/revoked_tokens` or
`capability_store/use_counts` holds a line it cannot read, or if one of these
files is a link, a pipe or a folder. Restore the file from a verified copy in
the same way.

A permission for a limited number of uses keeps its count in `use_counts`, and
Home reads it at every start. A use whose count cannot be saved is refused. The
last use is written to `revoked_tokens` first, because a Home of an older
version reads only that list
(`a_permission_for_one_use_stays_used_after_a_restart`,
`test_try_use_token_fails_closed_when_use_counts_target_is_directory`).

Two processes can have the same store open. One with an older epoch cannot save
its state over the newer one. A save of the revocation list keeps every
revocation that another process saved before it
(`separate_stores_only_move_the_epoch_forward`), and both count the uses of one
permission together (`separate_stores_count_the_uses_of_one_token_together`).
Such a permission has no more uses in either once one of them saved its end
(`a_use_is_refused_once_any_store_has_saved_its_end`).

`startup_refuses_damaged_epoch_until_restored` checks refusal and recovery.
`revoke_all_refuses_busy_store_before_changing_grants` checks the shell
response and retry. The capability manager tests cover failed writes
(`rotation_write_failure_preserves_authority`, `rotation_rolls_back_after_rename`),
restart (`rotation_survives_restart`), links (`rotation_refuses_key_symlink`)
and file permissions (`rotation_replaces_inode_with_private_file`).
`a_key_that_cannot_be_read_or_saved_is_refused_and_left_alone` covers the
first key.

### I/O bridge parse-size check

**Severity:** Low (reduced from Medium)
**Files:** `elastos/crates/elastos-runtime/src/handler/io_bridge.rs`
**Status:** Fixed (2026-03-28)

The I/O bridge rejects complete request lines above 1 MiB before parsing. The
old `carrier_bridge.rs` has been removed.

### I/O bridge line reads are bounded while reading

**Files:** `elastos/crates/elastos-server/src/resource_bridge.rs`, `elastos/crates/elastos-server/src/carrier_service.rs`, `elastos/crates/elastos-runtime/src/handler/io_bridge.rs`
**Status:** Fixed

Each of these readers uses one `FramePolicy` from `elastos_common::bounded_line`.
The owned 8 KiB buffer stamps the instant of the OS read that produced each
chunk. A follow-on frame keeps that chunk time, including bytes first seen
during a later refill. A complete frame already in the buffer is accepted
even when handling the previous request took longer than the frame timeout.
A read that finishes after the deadline is refused.

The microVM resource bridge (`WireIncludingNewline`, `WaitWithoutDeadline`,
`FailImmediately`, 10 seconds, 1 MiB of wire bytes including the newline)
answers an oversized, late or unterminated frame with an error and closes the
connection. A frame must be complete within 10 seconds of the moment the bridge
first sees one of its bytes, whether it sees it while reading, while handling
the previous request or while writing that request's reply. The bridge accepts
one connection for each VM launch, so restart the VM to restore provider access.
Only a guest with nothing buffered between frames is left to wait
without a deadline; the bridge then holds its 8 KiB read buffer but no frame
buffer.

An incomplete host-process service reply (`WireIncludingNewline`,
`UseFrameDeadline`, `FailImmediately`, 15 seconds, 1 MiB of wire bytes)
times out after 15 seconds, and Runtime then kills and reaps that child.
Stdin writes use the same 15 second bound. That service runs only on macOS
and Linux; other platforms refuse it.

The runtime-control I/O bridge (`CapsuleIoBridge`) is built only in tests
today (`PayloadExcludingCrlf`, `WaitWithoutDeadline`, `FailImmediately`,
15 seconds, 1 MiB of payload). Its sync and async readers wait without a
deadline until the first byte of a frame, then time out an incomplete frame
after 15 seconds. Async reply writes stop after 15 seconds. A follow-on
frame already buffered with the previous request keeps that first
observation time.

### Carrier and operator peer reads

**Files:** `elastos/crates/elastos-server/src/carrier.rs`, `elastos/crates/elastos-server/src/operator_control.rs`
**Status:** Fixed

Lines from peers are read with a size cap and a deadline, and longer lines are
refused before they are buffered. An incoming Carrier request has 10 seconds
and brings at most 64 KiB of content, a line of 90 KiB with its base64 form and
its envelope. A line of up to 1 MiB plus 64 KiB is read only from an accepted
contact of a person on this Home, or from a Home that its owner gave a
permission with `elastos node peer add`. A Home with protected content switched
on takes such a line for its buyers too. Operator
requests, read before their signature is checked, allow 64 KiB within 10
seconds.

A Home works on at most 100 Carrier requests and 32 operator requests of one
sender at once, over all of its connections. It drops a further one unread; a
Carrier request is told that the Home is busy. A Browser stream counts until it
is admitted; from then on it has limits of its own. An answer has 30 seconds
for each 64 KiB that the peer takes, and Home waits at most 30 seconds until
the peer confirms it. A seed keeps the whole content of a `content_fetch` in
memory for one request of each sender; the others wait. A peer that opens a
one-way stream beside gossip loses its connection. Once a Home works on 1,024
Carrier requests of all senders together, each sender has one at a time.

Replies are capped by what the request can return: a full gossip
topic for a pull, one importable object for a provider call, update metadata
for an operator answer. Provider replies share a 256 MiB in-flight budget.
Single-line content replies have a 128 KiB limit.
Relays close after five minutes without bytes
in either direction, and stream acknowledgements have deadlines.

### Connections of everybody together

**Files:** `elastos/crates/elastos-server/src/connection_places.rs`, `elastos/crates/elastos-server/src/api/browser_door.rs`, `elastos/crates/elastos-server/src/carrier/peer_door.rs`

Home holds at most 2,048 connections of browsers open, and 2,048 of other
Homes; a Community meeting point holds 8,192 of these. When Home may open fewer
than 8,192 files, browsers get a quarter of that number. A quarter of the places
is for connections that have not said yet who they are, a quarter for strangers,
three eighths for people Home knows and an eighth for the owner. Nobody gets a
place that belongs to another of these groups, so strangers cannot take the
places of the others.

- A browser belongs to somebody Home knows, or to the owner, when a request on
  its connection carries a live sign-in. Guests of a Home that is run for
  visitors are strangers. The browser front learns the rank from Home and a name
  that says nothing about the person.
- Another Home belongs to the owner when it has a permission from
  `elastos node peer add`, and it is known when it is a contact of somebody here
  or a Community meeting point. A handshake has 10 seconds. When many are under
  way, a Home must first show that it is at the address it writes. When strangers
  crowd in from one address, Home lets them in one after the other, and contacts
  elsewhere need not wait for them. A contact who shares that address can wait
  longer.
- When a group is full, the newcomer comes in and another connection ends: of
  those who hold most places in the group, the one not used for longest. An
  address counts as one holder, and so does a whole IPv6 network of 64 bits.
- What comes in over a connection module, over a second connection beside the
  built-in one or through the pipe on the same computer is counted with the rest.
- Connections that Home opens itself are not counted. While Home is locked it
  cannot read its contacts and goes by those it knew before. After a restart it
  knows them again when it is unlocked, so unlock it soon.
- Behind a proxy on the same computer Home cannot tell the connections of
  strangers apart by their address. Let the proxy limit how many connections one
  visitor may open. A connection carries one request at a time, also with HTTP/2.

These limits keep Home reachable. They do not help when the line itself is full.

## Architecture

Runtime validates signed capability tokens against the caller, action,
resource, epoch, revocation and token constraints. It checks principal and
session authority separately. Carrier authenticates transport endpoints;
Runtime verifies product identity and signed message authority before exposing
typed app projections. These checks complement the current browser boundary
and do not establish provider process confinement or a separate Home authority.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the full trust model.
