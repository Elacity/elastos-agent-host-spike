# Command runtime matrix

This file classifies the documented `elastos` CLI command families by runtime
behavior. See
[Interactive runtime contract](INTERACTIVE_RUNTIME_CONTRACT.md) for terminal
input, exit, and return behavior. CLI help remains the source of truth for the
complete command and flag inventory.

Operator commands work but are hidden from `elastos --help`: `serve`,
`publish-release`, `content`, `collaboration-config`,
`protected-content-config`, `node`, `gateway`, `sign-payload`, `keys`, `tls`
and `emergency`. `elastos <command> --help` still shows their help.

## Runtime classes

| Class | Meaning |
| --- | --- |
| Self-contained | Does not attach to an existing local Runtime host. It may still read local state, use Carrier, spawn a verified provider, or start an embedded preview. |
| Managed user lane | Reuses only the Runtime kinds named for that command, or starts the named managed Runtime with a bounded policy. The user does not start `elastos serve`. |
| Operator lane | Requires a live operator runtime started with `elastos serve`. The command fails if that runtime is absent or incompatible and never widens a managed policy. |
| Service | Starts a long-lived server or gateway and remains active until stopped. |

One ElastOS data home has one live host owner. `elastos serve` and
`elastos gateway` acquire that ownership directly. A managed user runtime owns
it when it starts. A command must not silently start a competing host.

## Front doors and execution

| Command | Class | Actual behavior |
| --- | --- | --- |
| `elastos`, `elastos home` | Managed user lane | Opens Home, only on a Home without a passphrase (see the next row). `elastos home` starts or reuses the managed Home runtime. It does not attach to an operator runtime that already owns the same home. When you leave Home, the runtime that it started ends too, unless another terminal still uses it. |
| `elastos home`, `elastos chat`, `elastos capsule` with `--interactive` or `--lifecycle interactive`, `elastos serve` with `--capsule` or `--cid`, `elastos open` of shared content, `elastos run` with `--cid`, of a data folder or of a provider, on a Home with a passphrase | Refused | Only Home itself takes the passphrase, so these commands start nothing, whether Home is stopped, locked or open. They say to open Home with `elastos home --browser`, or, when it already runs, where its page is. Beside a Home of `elastos serve` they say to stop that one first. An app that this Home already has runs with `elastos run --bundle <cid>`. The rows below for these commands are about a Home without a passphrase. |
| `elastos home --browser [--no-open]` | Service | Starts the local browser Home in the foreground. `--no-open` keeps the default browser closed; the installed controller retains this choice for update and restart recovery. The starter stays open while Home runs. See [app-window startup](INSTALL.md#install-from-the-publisher) for readiness and Undo. |
| `elastos security status`, `lock`, `unlock`, `wrap-keys`, `change-passphrase`, `key-store` | Managed user lane | Uses the running Home gateway. Start Home and sign in as an owner. For each change, match the request code in Home and approve it with your passkey. Enter the passphrase in the terminal for `wrap-keys` and `unlock`. `wrap-keys` asks for it twice, and changes nothing when the two differ. |
| `elastos home --status`, `elastos home --json` | Self-contained | Reads runtime coordinates to see whether a runtime is live, and prints that Home-state probe. The first line of `--status` says whether Home is stopped, locked or unlocked, and where it is. A coordinate file that fails the live check is removed. It does not start Home and creates no file. |
| `elastos run <path>` or `elastos run --cid <cid>`, `type=data` | Self-contained | Admits the signed passive capsule and its installed or signed viewer. For Documents, the preview server renders the declared document as a read-only page. The server remains active until stopped. |
| `elastos run <path>` or `elastos run --cid <cid>`, Component | Self-contained start; operator Bus | Accepts only `type=wasm` with `runtime_abi="elastos.component/v1"`. The folder selects a CID; Runtime starts the checked bundle from this Home's staged store after CID, publisher signature, and pinned closure checks. A missing bundle requires `elastos stage-bundle <folder> --signature <file>`. It captures terminal size and raw input while the guest runs. A guest Bus call attaches to this Home's operator Runtime and uses the admitted manifest ceiling; it fails if that Runtime is unavailable. |
| `elastos run --dev-unsigned-component <path>` | Operator lane | Requires a live operator runtime started with `elastos serve`, checked first. Starts an unsigned local Component only in a source or CI Home with `dev_mode=true`. An installed signed release refuses this path even when its config enables dev mode. A guest Bus call attaches to this Home's operator Runtime and uses the active manifest ceiling. |
| `elastos run <path>` or `elastos run --cid <cid>`, microVM | Operator lane | Not available in this release: the guest kernel is published for no computer. The operator runtime refuses the start and says so. |
| `elastos run`, other manifest types or no manifest | Self-contained | Falls through to the local runner. This is outside the supported capsule-authoring contract. A non-Component WASM manifest is rejected. |
| `elastos run` of an app, on a Home with a passphrase | Running Home | Asks the running Home whether it is open, before the start. A locked Home, or one that does not run, starts nothing, and the command says how to unlock it. While the app runs, the command asks Home every few seconds and ends the app when Home is locked or gone. An app of `elastos capsule` ends the same way. A Home without a passphrase is not asked. |
| `elastos capsule init <name>` | Self-contained | Creates a Bus v2 app project with the app library in `lib/`, and names any tool that is missing. `--paid` makes an app that opens only for whoever holds its pass. `--with-part` adds a part that the app runs. `--language c` writes an app in C, a [first version](CAPSULE_LANGUAGES.md) that is refused until `elastos config set c_apps true`. |
| `elastos capsule build [dir]` | Self-contained | Compiles the project with its locked dependencies and writes a clean bundle to `dist/bundle`. `--replace` builds over an earlier build of the same app. Compiles the parts in `parts/` too, and signs an app with parts with this person's publisher key. |
| `elastos capsule pass [dir]` | Home data on this computer | Writes the item of the app's pass into `capsule.json`, once the owner has put the pass up for sale in Marketplace under **Paid apps**. Refuses a project that names another item already. For another Home name its data folder with `--data-dir` or `ELASTOS_DATA_DIR` |
| `elastos capsule renew [dir]` | Self-contained | Replaces the project's copy of the app library and the interface with the ones of this elastos. Refuses a copy that was changed by hand or that a newer elastos wrote, and a project whose source uses the whole Bus v2 file itself. |
| `elastos capsule sign [folder]` | Self-contained | Signs the bundle's CID with this person's publisher key, made at first use, and writes the signature beside the folder. Unavailable on Windows. |
| `elastos capsule edition [folder]`, `elastos capsule editions` | Self-contained; off by default | A trial with a test register and test coins, for review. Names an edition of numbered copies in `capsule.json` and enters it, or lists this publisher's editions. Refused until `elastos config set owned_copies true`. See [OWNED_COPIES.md](OWNED_COPIES.md). |
| `elastos capsule dev [bundle]` | Needs the installed app worker | Admits the signed bundle into a temporary store, runs it in that worker and shows it on a loopback address until Ctrl-C. Says why the app ended when it ends with an error. Trusts only the key saved by `capsule sign` on this computer. Attaches to no Home and gives the app no providers. Unavailable on Windows. |
| `elastos capsule remove-service <cid>` | Managed user lane | Removes one service that the owner approved in Inbox: the running Home stops it and deletes its approval and its program. An approved update and the version it replaces go together. Its saved data stays. The owner approves exactly this removal in Home with a passkey. |
| `elastos capsule <name>` with `--lifecycle interactive` or `--interactive` | Managed user lane | Reuses an active operator, managed Home, or managed Chat runtime recorded for the same data home. If none is recorded, it starts the managed Home runtime. Either option selects the interactive runtime path; `--interactive` also sets the capsule launch flag. |
| `elastos capsule <name>` without an interactive option, Component | Operator lane | Resolves and installs through the operator runtime, then executes the Component locally with Runtime Bus authorization and waits for it. |
| `elastos capsule <name>` without an interactive option, other supported types | Operator lane | Resolves, installs, launches, and waits through the operator supervisor. |
| `elastos service init <name>` | Self-contained | Creates the project of a small service for the apps on other Homes. It needs no package. |
| `elastos service build [dir]` | Self-contained | Compiles the project for this computer and writes its bundle to `dist/<version>`, with this person's publisher key in the service's name. `--add` puts in the program of a bundle that was built on another kind of computer. |
| `elastos service list` | Self-contained | Lists the services of other publishers on this Home, whether each waits for a yes or was withdrawn, and the apps that use it. |
| `elastos service remove <name>` | Running Home | Asks the running Home to remove the service and the apps that use it. Its owner approves exactly that with a passkey. `--delete-files` also deletes what the service saved. |
| `elastos serve` | Service | Starts the operator runtime and writes operator runtime coordinates. `--capsule` and `--cid` add an initial capsule launch. |
| `elastos gateway` | Service | Starts the direct gateway host. It does not reuse `elastos serve`; it fails if another host owns the same home. `--public` also starts the public tunnel path. |

### Home key custody

Setup of a new Home ends with a Home passphrase of 12 to 128 characters. Runtime
then creates the Home keys and stores them only wrapped:
`recovery-archive.key.enc` and `wallet-key.enc`. Runtime does not store the
passphrase, so nobody can open a locked Home without it, unless the owner also
chose the key store described below.

The owner changes the passphrase of an open Home in **Home keys** or with
`elastos security change-passphrase`. Both wrapped files change together. A
power cut on the way leaves a Home that one of the two passphrases opens as a
whole. An owner who no longer knows the passphrase confirms a new one with the
passkey while Home is open; in a terminal that is `--forgotten`. Backups from
before the change still open with the old passphrase.

The lock also covers the disk of Browser, the keys for online AI and the keys that
sign apps and shared links. `elastos keys publisher`, `capsule sign`, `sign-bundle`,
`build`, `publish`, `catalog`, `share`, `shares`, `site`, `sign` and `attest` ask the
running Home for the signing key while it is open. When Home is locked or does not
run, they ask for the passphrase in the terminal and leave Home as it is; without a
terminal they refuse. A copy of the `publisher` folder from another Home asks once for
the passphrase which that Home had.

An updated Home works as before with the keys it has until its owner sets a
passphrase. The owner can answer "Later", and Inbox then reminds them at most
once a week. Before the passphrase is set, Home names the people with private
files here and asks about their Recovery Kits. In a terminal, answer with
`--recovery-kit-saved` when everybody has the file, or `--without-recovery-kit`
to go on without one. Home wraps both keys and reads them back before it removes
the old files. If a step fails, Home goes on as before and says why. No key moves
while an update is unfinished, or when Home cannot check for one. An update
refuses when the wrapped key file is broken, because Home would not start after it.

The owner locks and unlocks Home from **Home keys** in the ElastOS menu or with
`elastos security lock` and `unlock`. While Home is locked, only signing in,
unlocking and approving a command from this computer work. Running apps are
stopped. Open terminals, live updates and Browser pages end. A Wallet that is
stopped or damaged stays closed, `wallet_closed` says why, and the rest of Home
still opens. A Home with a passphrase starts locked, and locks when the last owner signs out or the session
ends. After a restart or power cut, start Home on its computer; it then waits
until the owner unlocks it. An owner can choose in **System > Security** that it opens
by itself then. Home does not start by itself, and
`elastos home --browser` answers only on its own computer. Another one reaches it
through an [SSH tunnel](INSTALL.md#set-up-home-on-a-board-without-a-passkey).
`elastos security wrap-keys` sets the passphrase from a terminal and leaves Home
locked.

A passkey approves each of these commands once the Home has an owner. Home shows
the owner what that one command does, for example that it sets a new passphrase
without the present one, and the yes counts for nothing else. A yes to
`elastos home --cli-launch-token` starts apps and does none of this. Before
an owner is there, and for a Home started with `elastos serve`, the command talks to the
running process directly and `wrap-keys` leaves Home open.

An owner can also let the key store of the computer that runs Home open it: the
login Keychain on a Mac, the Secret Service (GNOME Keyring, KWallet) on a Linux
desktop. It is off until the owner turns it on in **Home keys** or with
`elastos security key-store on`, and both ask for the passphrase. Home then opens
after the owner signs in with a passkey, wherever they do that, or with
`elastos security unlock --key-store`. A page or an approval from before the last
lock does not count. Nothing opens Home before its owner signs in.

The passphrase always opens Home as well. Home keeps the passphrase's key once
more in `home-key-store.enc`, wrapped by a random key that only the key store
has. A store that is locked, missing or silent changes nothing: Home says why,
and the owner types the passphrase. After an update macOS can refuse the new
program, and after a new passphrase the store can have an older key; the next
passphrase repairs both. A Home on another computer opens with the passphrase,
and its owner turns the key store of that computer on again. `elastos security
key-store status` says whether it is on and why it did not open Home the last
time, and `key-store off` ends it. Set `ELASTOS_HOME_KEY_STORE=off` on the
program that runs Home to keep it from using any key store.

Home offers the Custody app once this Home has a custody pool or serves one. An
owner who wants to see it before that starts Home with `ELASTOS_CUSTODY_UI=1`.

Home locks when the last owner session ends. A browser has one session: signing
in there again, with a passkey or a wallet, signs out the one it had. Set
`ELASTOS_HOME_LOCK_IDLE_SECS` on the gateway to lock Home sooner after an owner's
last open page. Home cannot see whether somebody is there: an open page renews its
session every 10 minutes by itself, and each renewal restarts the timer. With a
longer time, Home stays open while an owner's page is open and locks that long
after the last renewal. With a shorter time, Home can lock while an owner works,
and that stops the running apps. Use at least 1200 (20 minutes), and lock Home
yourself when you leave a page open. Anything but a number from 1 to 43200 (12
hours) counts as 12 hours. A successful unlock restarts the idle timer for the
approving session. The session keeps its original expiry time. When the
clock is put back by more than one minute, an owner signs in again, and the
earlier sign-in no longer keeps Home open.

All devices share one limit for everything that takes the passphrase of the same
Home: `unlock`, `wrap-keys`, `change-passphrase` and `key-store on` or `off`.
The gateway accepts up to four attempts in one minute and eight in five
minutes. If you reach either limit, wait for the time shown before you retry.

## Local administration and release

All commands in this table are self-contained unless the note names a remote
target.

| Command family | Included commands | Notes |
| --- | --- | --- |
| CLI information | `elastos --help`, `elastos --version`, `elastos version` | Reads no runtime coordinates. |
| Speed and memory | `elastos speed`, `elastos speed --json` | Asks the running Home on this computer how fast its apps open and how much memory it holds, beside the limits in `elastos/perf-budgets.json`. It only reads. Exit code 0: every limit holds. 1: one is lost. 2: one could not be read, for example because no app was opened since Home started, or because an app has run ever since. |
| Setup | `elastos setup`, `elastos setup --list`; hidden developer flags `--profile`, `--with`, and `--without` | Installs Home or lists components and external dependencies. |
| Project creation | `elastos init <name>`, `elastos init <name> --type content` | Creates files in the current directory. Without `--type` it makes the same project as `elastos capsule init <name>`. |
| Configuration | `elastos config show`, `elastos config set` | Reads or writes local configuration. `set` refuses a name that Home does not know and shows the names it knows. |
| Household | `elastos household start`, `elastos household open-file` | A first version, off by default. `elastos config set household true` turns it on. `start` runs several people's Homes on this computer. `open-file` opens the file of somebody who left, into a new folder. See [A computer without a super user](NO_SUPER_USER.md). |
| Parts that explain themselves | hidden `elastos abilities list`, `add`, `here`, `connect`, `allow`, `take-back`, `use`, `remove`, `record`, `show`, `helper` | A first version for review, off until `elastos config set abilities true`. Works on this Home's own list of parts. With a passphrase, a part runs only while Home is open. `here`, `connect`, and the use of a part of another Home, need the running Home. See [the page](SELF_DESCRIBING_PARTS.md). |
| Recovery Kit | `elastos recovery-kit stage --file <archive>`, `elastos recovery-kit enable-export`, `elastos recovery-kit list`, `elastos recovery-kit remove (--sha256 <digest> \| --all)` | Stages a private large archive for recovery, enables local archive export in This Home, lists local saved kits (marking plain-text exports), or removes them after copying offline. |
| Identity | `elastos identity show`, `elastos identity nickname get`, `elastos identity nickname set`, `elastos identity arm-owner`, `elastos identity arm-owner-recovery` | Reads or updates the local DID-backed profile. `nickname set` prompts only when no value is supplied and a TTY is available. `arm-owner` admits one first-owner passkey at an exact public HTTPS Home address. `arm-owner-recovery` prints a one-time code for recovering this Home's admin with the Recovery Kit; use the command shown on the sign-in screen. |
| TLS | `elastos tls trust`, `elastos tls regen` | `trust` shows where the certificate of `elastos serve --capsule` is and says that nobody has to trust it: Home's pages do not use it. `regen` regenerates the local leaf certificate. |
| Emergency | `elastos emergency rotate` | Reports success after Runtime saves the new signing key and epoch. If either update fails, the command exits with an error. The rotation is added to this Home's signed audit record; when that fails, no key changes unless the command has `--without-record`. Restart Home to load the new key: only then do the earlier permissions end. Sign-ins stay as they are. See [key rotation and recovery](../SECURITY.md#capability-state-and-key-rotation-are-not-restart-safe). |
| Trusted sources | `elastos source add`, `elastos source list`, `elastos source show`, `elastos source switch-channel`, `elastos source verify` | Manages local trusted-release source state. `switch-channel <channel>` changes the default source; `--name` names another one. |
| Updates | `elastos update` | Checks the trusted source over Carrier only. No local runtime is required. See [INSTALL.md](INSTALL.md#how-updates-reach-your-home). |
| Offline principal-root maintenance | hidden `elastos principal-root-migrate`, hidden `elastos principal-root-upgrade` | Operates on an explicit data directory. The Runtime must be offline and the command requires explicit backup inputs. |

Terminal in the browser is a sealed app, and no page starts a program on this
computer. The setting `developer_mode`, which an earlier version needed for its
web terminal, is still accepted by `elastos config set` and changes nothing.
`elastos home` runs in a terminal window on this computer; on a Home with a
passphrase it does not start (see the table above). The separate `dev_mode`
setting lets source and CI Homes run unsigned local capsules through the explicit
`run --dev-unsigned-component` path; an installed signed release refuses that path.

The host operator sets accepted public gateway authorities with
`elastos config set gateway_allowed_hosts '["home.example.com"]'`, then restarts
the gateway. Each authority includes its port when it uses a non-default port.
The gateway also accepts its configured bind authority and exact-port loopback
aliases. Whatever addresses it accepts, Home takes a terminal's request for the
owner only on the computer that runs it. A passkey works only at the address where
it was made, so nobody can sign in at the new address with a passkey from the
first one, and This Home cannot add one for another address. The owner moves with their Recovery Kit, as
[after losing every passkey](INSTALL.md#data-keys-and-backups), with the new
address in the command. That ends the owner's older passkeys and wallet sign-in
methods, also at the first address.
`elastos config set wake_when_asked true` is the switch in System
that lets another device wake this computer ([HOME_AWAY.md](HOME_AWAY.md)); set
here, it works from the next start at the latest. A public publisher can expose
the Carrier ticket and node ID with
`elastos config set gateway_public_publisher_bootstrap true`; its publisher
bootstrap omits the Runtime DID. The default bootstrap requires caller authority.

When a proxy stands in front of Home, for example for HTTPS, name its IP address
as Home sees it: `elastos config set gateway_trusted_proxy 127.0.0.1` for a proxy
on the same computer. Home then counts sign-in, sign-up and recovery attempts for
each visitor, by the last address in `X-Forwarded-For`, and this computer keeps a
limit of its own. Without the setting everybody behind the proxy shares one
limit. The proxy must add the visitor's address to that header itself. For nginx:
`proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`. The setting
applies from the next attempt. An empty value turns it off.

Homes on one computer call each other through a named pipe (macOS and Linux).
`elastos config set same_computer_pipe false` and a restart switch it off for
this Home. The full path of a folder in place of `false` lets it meet only the
Homes that name the same folder. See [SAME_COMPUTER.md](SAME_COMPUTER.md).

## Trust, content, and publishing

| Command family | Class | Included behavior |
| --- | --- | --- |
| `elastos keys generate`, `elastos keys node-id` | Self-contained | `generate` writes a keypair, and refuses a folder that already has `private.key` or `public.key`. `node-id` loads or creates the local Runtime device identity and prints its DID. |
| `elastos capsule build [--hermetic]` | Self-contained | Builds a [Bus v2 bundle](CAPSULE_AUTHORING.md#build-a-bus-v2-bundle) and reports its CID. Reads no Runtime coordinates. `--hermetic` uses a pinned local builder image and compiles offline. |
| `elastos sign` | Self-contained | Validates and signs a local capsule manifest and entrypoint. |
| `elastos verify` | Self-contained | Verifies a local capsule signature. With `--cid`, it fetches and verifies provenance through the content provider. |
| `elastos security verify-audit` | Self-contained | Checks this Home's own signed audit record of sign-ins, approvals and other security events. It only reads, so Home may be running. A changed, removed or reordered record, an older copy or a missing end mark exits with an error. See [the audit record](../SECURITY.md#this-homes-audit-record). |
| `elastos security verify-audit <file> --custodian <key> [--repo <dir>]` | Self-contained | Checks a custodian-signed internal AI security review against a source folder (default: the current one). The files the review covers must match `docs/security-audit/SCOPE.json`. Repeat `--custodian` to accept more than one signer. |
| `elastos security sign-review <record> --key <file> --out <file> [--repo <dir>]` | Self-contained | Shows a person the review they are about to sign: the commit, the reports, who read and who judged each area, and every open finding with its severity. It signs only after the person types SIGN in a terminal, and only a review that matches the source folder. See [the review rules](security-audit/PROTOCOL.md#the-signed-record). |
| `elastos sign-payload` | Self-contained | Reads bytes from stdin and writes a domain-separated Ed25519 signature and signer DID as JSON. |
| `elastos publish <path>` | Self-contained | Validates the manifest, checks that the resolved entrypoint path exists, then publishes through the content provider. A microVM uses the explicitly installed local `ipfs-provider`. Refuses a folder that is or holds a symlink. [Capsule authoring](CAPSULE_AUTHORING.md#publish-with-the-right-gate) owns the exact validation limits. |
| `elastos publish <folder> --bundle` | Self-contained | Signs a copy of an app with this Home's publisher key, stores it and adds it to the signed catalog. The running Home offers it to other Homes, which show it in Marketplace. [Publish an app](CAPSULE_AUTHORING.md#publish-an-app-for-other-people) has the whole way, with new versions. |
| `elastos catalog publish <folder>`, `elastos catalog revoke <cid> --reason <text>`, `elastos catalog refresh --publisher <did>` | Self-contained | `publish` offers a new version to Homes that have the app: Inbox and Marketplace show it there. Marketplace on other Homes does not. `revoke` withdraws a published version. `refresh` gets a trusted publisher's new versions and withdrawals. |
| `elastos publish-release` | Self-contained | Prepares unsigned native inputs or imports a frozen signed set against an operator-approved public DID. The separate custodian tool owns signing. Dry-run and preflight modes keep publication unchanged. |
| `elastos share <path>` | Self-contained | Publishes a file or directory, provenance, and a signed channel head unless disabled by flags. Records a signed preview for the publishing Home. Refuses a channel that its owner revoked, unless `--reactivate` is given. Refuses a path that is or holds a symlink. |
| `elastos share <path> --public` | Self-contained | Adds an immediate tunnel and remains active until interrupted. It is not a Runtime host. |
| `elastos content publish-object`, `elastos content repair-worker`, `elastos content status` | Self-contained | Each command starts the installed content and IPFS provider path directly. `publish-object` refuses a path that is or holds a symlink. |
| `elastos open <uri>` | Self-contained | Materializes shared content. The publishing Home checks its signed preview against the local share record. Other launchable content still requires normal bundle admission. A release object prints a verified summary. An open preview remains active until stopped. |
| `elastos attest` | Self-contained | Creates provenance for a CID and may fetch the share digest through the content provider. |
| `elastos shares list`, `elastos shares history`, `elastos shares delete-local`, `elastos shares archive`, `elastos shares unarchive`, `elastos shares revoke`, `elastos shares set-did`, `elastos shares head` | Self-contained | Manages the local share catalog and signed channel heads. |

## Site and WebSpace commands

| Command family | Class | Included commands |
| --- | --- | --- |
| Site state | Self-contained | `elastos site stage`, `elastos site path`, `elastos site publish`, `elastos site releases`, `elastos site channels`, `elastos site history`, `elastos site activate`, `elastos site rollback`, `elastos site bind-domain`, `elastos site promote` |
| Site serving | Service | `elastos site serve` starts the local or ephemeral static-site service. |
| WebSpace inspection | Self-contained | `elastos webspace mounts`, `elastos webspace adapters`, `elastos webspace health`, `elastos webspace list`, `elastos webspace resolve`, `elastos webspace head`, `elastos webspace cache-status`, `elastos webspace sync-status` |
| WebSpace mutation | Self-contained | `elastos webspace register-adapter`, `elastos webspace unregister-adapter`, `elastos webspace check-adapter`, `elastos webspace mount`, `elastos webspace unmount`, `elastos webspace index`, `elastos webspace refresh`, `elastos webspace cache`, `elastos webspace sync`, `elastos webspace fork` |
| WebSpaces that people build | Self-contained | `elastos webspace built new`, `elastos webspace built seal`, `elastos webspace built publish`, `elastos webspace built give-key`, `elastos webspace built take-back`, `elastos webspace built let-in`, `elastos webspace built add-key`, `elastos webspace built show`, `elastos webspace built end`, `elastos webspace built try`. [What they are](WEBSPACES_PEOPLE_BUILD.md). The switch `webspaces_people_build` is on unless the owner turned it off. |

The WebSpace rows list the complete current family. These commands operate on
local mount, adapter, index, cache, and sync state. A configured resolver may
still be unavailable; the command must report that state rather than invent a
local result.

## Room and remote node commands

| Command family | Class | Included behavior |
| --- | --- | --- |
| Local room state | Self-contained | `elastos room show`, `elastos room pending`, `elastos room approve`, `elastos room deny`, `elastos room reset` |
| Local room gateway | Operator lane | `elastos room open` requires the room capsule and a live operator runtime. It asks that runtime to start the room gateway. |
| Local node state | Self-contained | `elastos node info`, `elastos node peer add`, `elastos node peer list`, `elastos node peer remove` |
| Remote node reads | Self-contained locally | `elastos node status`, `elastos node room show`, `elastos node room pending`. The target peer needs a reachable operator runtime and the matching allowlisted action. |
| Remote node control | Self-contained locally | `elastos node room approve`, `elastos node room deny`, `elastos node room open`, `elastos node update --check`. The target operator runtime enforces its allowlist. A running Home refuses `elastos node update --apply --yes`, because the update would close it; update it at its own computer, in This Home or with `elastos update`. |

Command classification does not grant capsule authority. Host-side provider
commands are explicit CLI tools; App and viewer effects still cross Runtime
capability, provider, and audit boundaries.

## Rules

1. Every command must complete, time out, or fail clearly.
2. A self-contained command reads Runtime coordinates only when its row names
   an operator Bus or remote target.
3. `elastos home --status` and `--json` never start Home.
4. A managed user command starts or reuses only the Runtime kind named in its
   row.
5. An operator command fails when the operator Runtime is absent; it does not
   widen or replace a managed policy.
6. Host-side provider bridge commands are explicit operator tooling, not app-capsule authority.
7. `elastos run` is the explicit path for arbitrary path or CID input. Data and
   Component starts run locally; Component Bus calls use the operator lane.
   MicroVM starts are not available in this release.
8. `elastos` and `elastos serve` are separate lanes for one data home and must
   not own it concurrently.

## Future: changing command ownership

Move a command between classes only with an explicit policy change, matching
tests, and an update to this matrix. Do not widen a managed Runtime merely to
make one command convenient.
