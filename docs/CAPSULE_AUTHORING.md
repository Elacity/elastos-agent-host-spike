# Capsule authoring

The canonical manifest schema is `elastos.capsule/v1`. The Rust type and
validator in
[`elastos-common/src/manifest.rs`](../elastos/crates/elastos-common/src/manifest.rs)
are authoritative. This guide explains the current authoring path without
turning optional metadata into a false requirement.

Do you make an app with the installed program? Then read the
[developer pages](developers/index.md): the first app in ten minutes, every call
of the interface with an example, publishing, updates and every refusal. A test
types every command of theirs. This guide is for work in a checkout and for the
contracts behind the pages.

Start with `elastos capsule init <name>` for a small Component, or with
`elastos init <name> --type content` for a content capsule. Use
[`templates/capsules`](../templates/capsules/README.md) for a web projection,
viewer/content pair, or provider contract.

The Component path is implemented and conformance-tested, but no shipped
first-party product App uses it yet. First-party UI Apps are
`elastos.runtime-projection/v1` web projections. Treat the Component scaffold
as the supported authoring contract, not as evidence of product adoption.

The commands in this guide create capsule source packages. A source package is
an authoring and build input, not a complete signed Digital Capsule. Source
packages may omit `signature` during local development. The owning
[GitHub issues](https://github.com/elastos/elastos-runtime/issues) record
first-party signing and distribution acceptance. The source-home setup copies these
packages into its local data home, and local development may launch them. Their
presence or successful launch does not prove signed distribution, portable
installation, or Runtime admission on another node. A distributable Digital
Capsule requires a complete signed artifact. Each Runtime decides separately
whether to admit it under local trust policy.

## Current isolation and target boundary

First-party apps run as web projections in the browser's opaque sandboxed
frames. Runtime checks each app's signed launch token and actor before it performs an effect.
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

The seed operator can read hosted data, wallet keys and recovery material.
Passkeys control sign-in. The Runtime account and root can read the files on the
disk also while Home is locked. Once the owner has set a Home passphrase, the keys
to private files and to the Wallet accounts that Home made are encrypted with it;
until then, an updated Home keeps them readable beside the data.
[Stored keys and recovery](../SECURITY.md#stored-keys-and-recovery) says which
data stays plain. Protection against hosted operators and
root, and against other software or OS users while a self-hosted Home is locked,
is the target of [hosted protection](https://github.com/elastos/elastos-runtime/issues/209)
and [locked Home protection](https://github.com/elastos/elastos-runtime/issues/210).
An unlocked self-hosted Home trusts its owner and their host software. The
Recovery Kit restores the same Profile signing seed and the same built-in Wallet
private keys that were in the export. A new passkey controls sign-in only; it
does not replace those keys. If your device or a Recovery Kit copy was stolen,
move funds to new wallet keys and
exchange your identity key in This Home > Security.
If you made and confirmed a **renewal file** before the theft, you need that
file now. If you never confirmed one, each contact must call you and enter
your 24 digits. [A stolen identity key](../SECURITY.md#a-stolen-identity-key)
says what that can and cannot do.

The [isolation plan](https://github.com/elastos/elastos-runtime/issues/173)
records the remaining gates. Source checks describe this source tree. Accepted
installed proof binds the exact Runtime, components and app assets to the
journeys tested on that device.

## Choose one role

| Role | Use | Boundary |
| --- | --- | --- |
| `app` | User-facing behavior | No provider namespace, ambient network, host files, or system backend authority. |
| `shell` | A Home projection | Runtime owns shell selection and host intents. A shell is not a provider. |
| `viewer` | Opening declared content or files | Put compatibility claims in an interface input schema. Do not infer them from names. |
| `content` | Portable data | Must use `type=data`. A `viewer` binding is optional in the schema; declare one when the data depends on a specific installed viewer. |
| `provider` | A Runtime-owned service implementation | Must declare one `provides` namespace and complete `authority` metadata. Runtime must register the implementation before it is usable. |

A `provider` of your own, for the apps on other people's Homes, is a
[service](#a-service-for-apps-on-other-homes). It has a name of its own kind and
a closed box, and it needs no change to Home.

Raw sockets, DNS, host paths, keys, signing, virtual machines, and privileged
backends belong behind a provider contract. An ordinary app or viewer requests
a typed operation and does not choose the provider implementation.

## Know which fields are required

Manifest deserialization rejects unknown fields. Requirements then come from
three layers:

| Layer | Required fields or checks |
| --- | --- |
| Base schema | `schema`, `version`, `name`, `role`, `type`, and `entrypoint` must be present. `schema` must be `elastos.capsule/v1`; `version` and `name` must be nonempty; `entrypoint` must be relative and contain no `..`. |
| Role validation | `role=content` requires `type=data`. `role=provider` requires `provides` and `authority`. Non-provider roles cannot declare either provider authority field. |
| Execution validation | Component and web-projection fields must match the exact contracts listed below. |

`description` and `author` are optional at the base-schema layer. So are
`runtime_abi`, `bus_contract`, `wit_world_sha256`, `wit_interfaces`, `execution`, `projections`,
`requires`, `asks`, `capabilities`, `interfaces`, `resources`, `permissions`,
`microvm`, `providers`, `viewer`, and `signature`. Optional does not mean
appropriate for every role; the validator rejects combinations that cross an
authority boundary.

### Component fields

#### The interfaces an app names

An app names each interface package it uses, by the package's own version and
the SHA-256 of its file:

```json
{
  "type": "wasm",
  "runtime_abi": "elastos.component/v1",
  "execution": "component",
  "wit_interfaces": {
    "elastos:core@0.1": "<SHA-256 of wit/core-0.1/package.wit>",
    "elastos:ui@0.2": "<SHA-256 of wit/ui-0.2/package.wit>"
  }
}
```

| Package | What it brings |
| --- | --- |
| `elastos:core@0.1` | Every app names it: the start function, permissions, calls, the clock, random bytes, and facts about the app and the person |
| `elastos:ui@0.2` | The app's screen: a small form that Home draws |
| `elastos:ui@0.3` | The larger screen, instead of 0.2: long lists, tables, several windows, long texts, files in and out, moving pictures, and Home's own services. It may still change until ElastOS 3.0 is released ([UI_V03.md](UI_V03.md)) |
| `elastos:modules@0.1` | The parts an app brings along |
| `elastos:messaging@0.1` | Messages to a contact that the person chose, and what became of them ([Bus v2](BUS_V2.md#messages)) |
| `elastos:webspace@0.1` | Files by name: read a piece, save (always, only when new, only when unchanged), list and remove |
| `elastos:carrier@0.1` | A question to an app of a contact that the person chose, and its answer |
| `elastos:access@0.1` | The proof that the app's person holds its pass. Only an app that names a paid item in `access` may name it |

`elastos capsule init` writes the manifest and puts every file into `wit/`.
The build, the install and every start hold the app to the names in its signed
manifest: an app that uses an interface it does not name is refused, and so is
another version or another digest. When the build misses a name, it prints the
line to add. A change to one package leaves apps that do not name it as they are.

No file holds all interfaces any more. Test versions of ElastOS 3.0 had one, and
an app named it with `"bus_contract": "elastos:bus@2.0.0"`. Such an app is refused.
Its files stay. `elastos capsule renew` gives its project the packages; then build
and install it again.

An app made for ElastOS 2.0.2 names its one interface with `bus_contract` and
`wit_world_sha256`, as shown above. It still installs and runs; see the date
below.

An app that was made with a test version of 3.0 has the same names with other
digests: a right was a text there, and a person a DID. `build` refuses it and says
to run `elastos capsule renew`, which brings the present files. What a person
keeps in the app stays. One that is installed goes on running until 3.0 is
released.

A Bus v1 Component imports only `elastos:bus@v1`. It receives no WASI, environment,
filesystem preopens, FIFO, raw socket, or gateway authority. Runtime validates
Bus requests, chooses providers, and records audit events.

`elastos:bus@v1` is deprecated. Runtime removes it on **2027-03-31**
(`BUS_V1_REMOVAL_DATE`). Before that day, `elastos init --type wasm` and Runtime
admission print a deprecation notice, and Runtime still admits existing Bus v1
capsules.
On or after that day, `elastos init` refuses a Bus v1 scaffold and writes no
project. Runtime refuses `elastos:bus@v1` and says that an app names each of its
interfaces in `wit_interfaces`. `elastos capsule init <name>` makes such an app.

Shipped first-party manifests retain legacy labels for update compatibility:
web projections use `type=wasm`, and native providers and the host shell helper
use `type=microvm` without the new native execution or ABI fields. Runtime
accepts both formats and reports their actual execution in Home, Marketplace
and the contract audit. These legacy labels grant the same Runtime-owned launch
paths as the honest descriptors below. Shipped labels will change only after
all supported Runtimes can parse the honest values.

### Web-projection fields

A web projection uses:

```json
{
  "type": "web-projection",
  "runtime_abi": "elastos.runtime-projection/v1",
  "bus_contract": "elastos.runtime-projection/v1",
  "execution": "web-projection",
  "projections": ["web"]
}
```

Only the apps that come with a release of ElastOS have this form. `elastos
capsule install` and `elastos publish --bundle` refuse it from other publishers,
so make a new app as a Component.

Its browser directory is a development projection and presentation surface.
The projection requests effects through narrow, capsule-scoped Runtime
adapters. Both Component and web-projection requests enter Runtime's authority
and routing boundary. Runtime handles core operations directly and sends
provider-backed effects through the provider registry. Each substrate retains
its documented lifecycle and cleanup contract. Launch tokens establish bounded
launch context, but they do not prove principal or session authority by
themselves. The current Home authority described above also applies to this
projection path.

### Native-provider fields

Runtime accepts this honest descriptor for a native provider:

```json
{
  "type": "native-provider",
  "runtime_abi": "elastos.provider-stdio/v1",
  "execution": "native-provider",
  "entrypoint": "<provider-binary>"
}
```

Its role is `provider`. Runtime starts the registered binary as an
operating-system process through the existing component launcher. Generic
capsule compute and CLI `run` reject this type. A provider template describes
its contract; it does not make that provider available for installation or
execution. `authority` describes requested ownership, not an operating-system
sandbox. The current provider boundary is described above. The one provider that
a publisher can offer to other Homes is a
[service](#a-service-for-apps-on-other-homes).

A provider that the owner approved in Inbox keeps its files in the folder that
Runtime names as `base_path` in `init`. There is one folder for each publisher
and capsule name, so an update finds what the version before it saved. The
version before runs until the new one has answered `init`, so for a moment both
may have this folder open. If the new one does not start, the version before goes
on with the same files. The folder stays when the owner removes the provider.
Runtime stops an approved provider when Home locks and starts it again after the
unlock.

Runtime accepts `native-host` for the `type`, `execution`, and `runtime_abi`
fields of the internal `shell` host helper. It remains an
existing trusted host launcher. Generic capsule compute and CLI `run` reject
this helper type. It is separate from a sandboxed web shell projection.

### Data fields

A content capsule uses `role=content` and `type=data`. Its `entrypoint` names
the data entry. It has no executable ABI. Add `viewer` only when one installed
viewer is part of the content contract.

The published CID should identify the complete immutable capsule closure, not
only the entrypoint file. A game capsule declares its viewer and packages the
licensed ROM, artwork, metadata, and notices. A model capsule packages the GGUF
and declares its format, quantization, base model and provenance, resource
requirements, license, and compatible provider interface. Do not put a mutable
web URL in either manifest as the content identity. See
[Content capsule distribution](CONTENT_CAPSULE_DISTRIBUTION.md).

## Keep optional declarations honest

`interfaces` defaults to an empty list. If an interface is declared, it needs
an `id`, `version`, and at least one method. Each method needs `id`, `risk`,
`approval`, and `audit`. Method descriptions, resource URI, operation, input
schema, and output schema are optional in the Rust schema.

For a method advertised as executable, declare a `resource` and `operation`
that map to a real Runtime handler and policy path. The descriptor is
discoverability metadata, not authority. Runtime grants and audit remain
decisive.

`resources` is also optional. When omitted, the manifest parser supplies
`memory_mb=64`, `cpu_shares=100`, and `gpu=false`. Those values do not tune the
current Component runner. The current `elastos capsule init` project explicitly
declares `memory_mb=16`, but that value is also declarative.
`ComponentProvider` currently fixes each activation at:

- 100,000,000 fuel;
- a Wasmtime `memory_size` limit of 128 MiB;
- at most 16 instances, 32 tables, and 4 memories.

These are runtime constants, not manifest negotiation. Do not claim that a
Component's `resources.memory_mb` changes this budget.

At most 16 Bus v2 apps run at once. When another one needs a place, Home lets an
app rest that nobody has looked at for the longest time. It leaves an app alone
that a person sees, or that is at work: its code has something to do, or it waits
for the answer to a call. Waiting for a person's yes, for a message or in
`sleep-until-ms` is no work. The one exception is a person without a running app:
when no other place is left, an app of somebody with several rests for them, also
from its work. An app at rest is not
ended: it keeps its memory, its grants, its open calls and its events in their
order, and it goes on when something comes for it or when its own
`sleep-until-ms` is over. Your app is not told of this, and it needs no code for
it. Three things follow:

- a sleep can last longer than your app asked for, because the app waits for a
  place;
- Home can give an app less than 128 MiB when it starts or resumes. Home limits
  how much one person's apps can grow so that another person can open an app.
  An app at rest keeps its memory and cannot grow until it resumes.
- text that a person typed into a field and has not sent is not in your app yet.
  Home's page keeps it for your app.

A signed app names what it may ask for in `asks`, as the next part shows.
`capabilities` and `permissions.storage` are the upper bounds of the capsules
that come with a Home release; a signed app may contain neither. None of these
fields grants authority by itself. Do not put caller identity, principal, tokens,
provider routes, host paths, signatures, or Runtime-generated metadata in an
input schema.

## What your app may ask for

An app starts without any right. In `asks`, its `capsule.json` names everything
that the app may ever ask for:

```json
{
  "asks": [
    { "resource": "localhost://Users/self/.AppData/my-app/*", "actions": ["read", "write"] },
    { "resource": "localhost://Users/self/Pictures/*", "actions": ["read"] }
  ]
}
```

Each entry has one `resource` and at least one of seven actions: `read`, `write`,
`execute`, `message`, `delete`, `admin` and `buy`. A `/*` at the end stands for
everything below that name; a `*` in any other place does not. Home refuses an entry
for a whole scheme, such as `localhost://*`, a resource that is listed twice, and a
place that Home keeps for itself, such as `localhost://ElastOS/`.

An entry grants nothing. While the app runs, it asks for each right it needs, and
the person allows or refuses it in Inbox. Home refuses what `asks` does not name.
An app without `asks` runs, but it can ask for nothing. When a new version names
more than the old one, the owner decides about it first.

**The app's own folder.** `localhost://Users/self/.AppData/<name>/` is the place
for what your app saves, with the `name` from `capsule.json`. Home keeps one such
folder for each publisher and app name, and keeps it when the app is removed.
Every other place under `.AppData` is refused. An app with the name of one you made
for 2.0.2 can [take over its files](UPGRADE_FROM_2.0.2.md#if-you-made-an-app-for-202).
[Bus v2](BUS_V2.md#an-apps-own-folder) says more.

## Create and build

### A new app with the installed program

Install `elastos` and Rust with the `wasm32-unknown-unknown` target.
On Linux, you also need a [C compiler named `cc`](developers/start.md#what-you-need).
The release includes the preview worker, so you can build and preview the app
without setting up Home and without this repository. If Home is installed, the
preview uses its worker.

```bash
elastos capsule init my-app
cd my-app
elastos capsule build
elastos capsule sign
elastos capsule dev
```

`init` writes a small app with a button and a text field in `src/lib.rs`, with
every dependency pinned in `Cargo.lock`, and names any tool this computer still
lacks. `build` writes the app to `dist/bundle` and prints its CID. `sign` makes
your publisher key the first time, adds a signed record of the program to the
bundle, and writes `dist/bundle.sig.json`; it prints the CID of the signed app. After a
change, run `elastos capsule build --replace`, then `sign` and `dev` again.
Without `--replace`, `build` keeps an existing `dist/bundle`. A build lists its
files and their SHA-256 in `dist/bundle.built.json`. `--replace` deletes the
earlier folder only when it still is exactly that; otherwise it moves the folder
to `dist/bundle.kept-1` and says so. A file that has the list's name and is no
list of a build stops the build.

`dev` opens the app in your browser until Ctrl-C. It admits the bundle by the
same checks as an installed Home and trusts only the key that signed on this
computer, so it refuses an unsigned app, an app that changed after signing, and
an app that somebody else signed. The preview listens on this computer only,
keeps its files in a temporary folder that it removes at the end, and touches no
installed Home. It has no providers, so an app that asks for a resource is
refused it there. When an app ends with an error, the page and the terminal say
why. The command reads the public half of your publisher key; the private key
stays out of the process that runs the app. `--no-open --json` prints the address
and what was verified as one line.

`elastos capsule sign` and `elastos capsule dev` work on macOS and Linux.

#### The app library

The project brings its own copy of the app library in `lib/`, so it builds
without this repository and without a package registry entry for it. An app
implements two functions: `screen` returns what it shows, and `on_event` gets
what a person did. The library draws headings, texts, lists, tables, cards,
badges, buttons, toggles, choices, tabs, questions, text fields and pictures.
It also asks Home for a permission, reads what the permission is for, runs the
app's parts, sleeps, gives random bytes, and says who uses the app. An app that
writes to people says `export_app!(MyApp, messages);` and gets the calls for
that, with the package `elastos:messaging@0.1` in its manifest.

A right is a handle: the app cannot make one, copy one down or pass it on, and
after a restart it asks again. The library keeps the handle and gives the app a
word for it, which works in the library's functions and nowhere else. Every
input names the screen it was made on. When the app has shown another one since,
the library brings the input to `late` and not to `on_event`. What Home checks is
in [Bus v2](BUS_V2.md#what-an-app-holds).

`cargo test` runs an app's own tests on your computer without Home; the starter
has one.

The same library draws the larger screen. An app names `elastos:ui@0.3` instead
of `elastos:ui@0.2` in `capsule.json`, implements `v3::App`, and ends with
`export_screen_app!` instead of `export_app!`. Its `wit-bindgen` needs the
feature `bitflags` too. [examples/screen-kit](../examples/screen-kit/src/lib.rs)
is a complete app with every element, and `cargo test` runs it without Home. The
preview of `elastos capsule dev` draws the small screen alone and says so for
such an app; install it to see it in Home.

A screen and a part have limits:

| What | At most |
| --- | --- |
| Blocks on a screen, with those inside a list | 32 |
| Buttons on a screen. A text field, a choice, a question, a file picker and a tab with an action count too | 8 |
| Entries on a screen, in all lists and tabs together | 32 |
| Pieces of text (spans) in headings, paragraphs, lists and labels | 64 |
| One text | 1,000 bytes |
| All texts of a screen | 16 KiB |
| A table | 32 rows and 8 columns |
| Options of one choice | 16 |
| One call of a part | 2 seconds |
| Memory of a part | 16 MiB |
| What a part gets, and what it gives back | 1 MiB each |

Over a limit of the screen, the library returns an error, and an app that passes
it on with `?` ends. So show a list that can grow in pages: 20 entries and a
button for the next ones.

An app's clock starts at 0 and moves only while the app sleeps. The library has
no sleep yet, so `now_ms` stays at 0. It is not the time of day, and it does not
show how long something took.

`lib/VERSION` names the elastos version that the copy came from. When another
elastos builds the app and has another library, `build` says so and still uses
the project's copy. `elastos capsule renew` replaces the copy, together with the
interfaces in `wit/` and their digests in `capsule.json`. A project that names the
whole Bus v2 file gets the packages, and its manifest names the ones it uses.
`renew` refuses when somebody changed `lib/` or an interface by hand, and then
changes nothing. It also refuses, and changes nothing, when a source file in `src/`
uses that whole file itself with `wit_bindgen` and not through the app library,
and when a newer elastos wrote the copy: update elastos first. An elastos that
you built from source counts as the release of its number.

#### Asking for a person's files

For one file, show a `file-picker-intent`. Home opens its own window, the person
chooses, and the choice is the permission: nobody is asked again, and the app
learns no other name. The manifest's `asks` name where such a file may lie, with
`read`.

To save something for the person, ask for one folder with `write`, for example
`localhost://Users/self/Cooking/*`, and ask when they want to save, not at the
start. Home shows the question over the app, in its own words:

| The app asks | The person can answer |
| --- | --- |
| for one folder or file in their Library, to read or to write | until the app ends, or for one use. On a Home whose owner chose that answers last: always, for this folder, or for one use |
| for all their files, to delete, or for anything else | until the app ends |
| for its own folder, `localhost://Users/self/.AppData/<name>/` | until the app ends. On a Home where answers last, nobody is asked |

Ask in every run and keep no answer yourself. When the person said "Always",
Home gives the right at once. Ask for the folder and not for each file in it:
once an app holds 224 rights in one run, the person is asked again for the next
one. When they said no on a Home where answers last, the
answer is `denied`, and it says where the person can change it. An "Always" ends
when the person takes it back, when the app is removed, when a new version asks
for more than before, and when nobody used it for 90 days. A right that a
running app holds can end at any time; it hears `grant-revoked`.

#### A paid app

```bash
elastos capsule init pro-notes --paid
```

makes a project that opens only for a person who holds its pass. Home checks the
pass before it starts the app, and the starter checks it again itself:
`Pass::of(include_str!("../capsule.json")).check(home)` asks Home a question that
nobody can know before, and believes only an answer that Home signed for exactly
that question, this app and this start. The check is in `lib/elastos-pass`.

The pass exists before the first build:

1. In Home, open Marketplace, choose **Paid apps**, and turn paid apps on.
2. Put the pass up for sale under the name of the app. You write the price, how
   many passes there are, and the address of your channel on the chain. Your wallet
   pays the fee, and gets 95 percent of each sale. The market keeps 5.
3. In the app's folder run `elastos capsule pass`. It writes the item of the pass
   into `access` in `capsule.json`.
4. Build, sign and publish as with every app.

Keep `access` as it is in later versions: the people who bought the pass open every
version that names this item, and no other. An app that names
`elastos:access@0.1` and no item is refused, and so is one that uses the proof
without naming the package. A Home from before this package does not open the app
and says that it lacks it.

To make an app that you already have a paid one, add these two lines and start at
step 1. `elastos capsule renew` brings the files if the project is older.

```toml
# Cargo.toml, under [dependencies]
elastos-pass = { path = "lib/elastos-pass" }
```

```text
capsule.json, in wit_interfaces: "elastos:access@0.1": "<SHA-256 of wit/access-0.1/package.wit>"
```

`Cargo.lock` has to know the packages that `elastos-pass` needs: run
`cargo generate-lockfile` once. An app that leaves the check to Home needs neither
line, only `access`.

`elastos capsule dev` stops before the paid app starts because the preview cannot
check a pass. In the starter project, run
`cargo test without_a_pass_the_content_stays_away` to check that the content stays
hidden when the app opens and when the person presses **Check again**. To see the
app open with a pass, install it in Home with the wallet that holds the pass.

#### An app with a part of its own

`elastos capsule init my-app --with-part` starts with an app that runs a part, a
small program of its own, from `parts/words`. `build` compiles every crate in
`parts/`, checks it by the rule that Home applies when it runs one, and puts it
into the app as `modules/<name>.wasm`. Home accepts parts only under a signed
record inside the app, so `build` signs such an app with your own publisher key
and says so. The commands stay the same.

#### An app in C

A first version for review, switched off by default. `elastos config set c_apps
true` switches it on. Then `elastos capsule init my-app --language c` writes an app
whose source is `src/app.c`, and the other commands stay the same. A part in C has
its files in `parts/<name>/src/`. [Write an app in C](CAPSULE_LANGUAGES.md) says
what it brings and what it lacks.

### A service for apps on other Homes

A service is a program that answers questions of apps. It has no window. You
publish it like an app. A person finds it in Marketplace, reads what it does and
what it can reach, and says yes with a passkey. After that Home runs it, and an
app can use it when its owner allows that app.

```bash
elastos service init weather            # a small service that works
elastos service build weather           # makes weather/dist/0.1.0
elastos publish weather/dist/0.1.0 --bundle --key "<your Home's data folder>/publisher/signing.key"
```

You write `src/main.rs` and `service.json`. The second one names your
operations, each under the one thing it does: `read`, `write`, `execute` or
`delete`. `reason` is the sentence that the owner reads before a yes. `build`
makes the whole manifest from it.

**Its name.** The name on every Home is `x-<your key>-<word>`. The first 20
digits are of your publisher key, and `build` prints the whole name. Nobody else
can offer a service under it, and no service of Home has a name that starts with
`x-`. A service under any other name comes with Home's release or not at all.

**How an app uses it.** The app names the service in its manifest and asks for
each operation, as for any other resource:

```json
"asks": [{"resource": "localhost://x-<your key>-weather/*", "actions": ["read"]}]
```

It requests `localhost://x-<your key>-weather/forecast` with the action `read`,
and calls `providers.invoke` with the operation `forecast`. The app reads
`{"status":"ok","data":{...}}` with the `data` of your service, or an error with
your `code` and `message`. An app of another publisher can use your service in the
same way. Marketplace brings a missing service with the app that needs it. An app
is not installed while its service is not there.

**How it talks with Home.** Home starts the program and writes one JSON object
on each line to its standard input. The program answers each line with one line.
`src/home.rs` of the starter does this without any package.

| Line | Answer |
| --- | --- |
| `{"op":"init","config":{"base_path":"<your folder>"}}` | `{"status":"ok"}` within 10 seconds |
| `{"op":"<operation>", ...the app's own fields}` | `{"status":"ok","data":{...}}` or `{"status":"error","code":"...","message":"..."}` |
| `{"op":"shutdown"}` | `{"status":"ok"}`, and the program ends |

**Its box.** It can read and write files in its one folder and nowhere else. It
cannot open a connection, start another program or get a key. Some computers
refuse to rename files. The starter saves a copy of the old note with its byte
count before it writes the new one. Until the write finishes and the service
clears the copy, it reads the complete copy on each restart.
Its files are not encrypted, and the
person who installs it is told so. Only the person who said yes to the service can use it,
through any app that they allowed.

**Its limits.**

| What | At most |
| --- | --- |
| Services on one Home, and of one publisher | 32, and 8 |
| Operations of a service | 64 |
| A question, and an answer | 192 KiB of JSON each |
| Time for an answer | 25 seconds. Home then ends the program and starts it again |
| Questions of one running app | 4 at once, 300 in a minute |
| Files in its folder | 256 MiB |
| Memory | 512 MiB |

It answers one question after the other. After four failed starts Home waits
until it starts again itself.

**Several kinds of computers.** A bundle has one program for each, in
`programs/darwin-arm64/`, `programs/linux-amd64/` and so on. Build the same
version on each computer. For example, copy the Linux bundle to
`weather-linux` beside the `weather` project on the Mac. On the Mac, build
again with a new output folder. Use
`elastos service build weather --add weather-linux --out weather-combined`.
Publish `weather-combined`. A Home for which there is no program does not install
it and says which computers it is made for. A program for Linux runs on every
Linux when it brings its C library along: set `build.target` to
`x86_64-unknown-linux-musl` or `aarch64-unknown-linux-musl` in the project's
`.cargo/config.toml`.

**Updates and withdrawal.** Publish a higher version under the same name. A Home
that has the service takes it with its next refresh. If it asks for nothing new,
it takes over by itself, with the files it has. If it can do more, the owner is
asked, and the old version goes on until the yes. A version that does not start
is given up, and the old one goes on with the files as they were.
`elastos catalog revoke <cid> --reason <text>` withdraws a version. It stops on
each Home with that Home's next refresh, and on your own Home at once. A repaired
version can follow.

**From a terminal.** To try your service on your own Home before you publish it,
sign its bundle and store it with `elastos stage-bundle`, as
[below](#install-a-signed-app-in-home). A service of somebody else comes from
Marketplace. `stage-bundle` stores one only when this Home knows where its
publisher answers, because its updates and its withdrawal come from there.

**Removal.** `elastos service list` shows the services on a Home, and
`elastos service remove <name>` removes one, as Marketplace does. The apps that
use it are named first and go with it. Its files stay, unless the owner deletes
them with `--delete-files`.

### Install a signed app in Home

`elastos stage-bundle` puts the bundle into the store of this Home, once its
owner has approved you as a publisher. The first try asks the owner in the
running Home and ends. The owner compares the key and approves it with a
passkey; then run the same command again. `elastos capsule install` installs the
stored app, or updates to it, after the owner approved exactly that:

```bash
elastos stage-bundle dist/bundle --signature dist/bundle.sig.json
elastos capsule install <staged-cid>
```

[Files and saved data](developers/files.md#try-it) goes through these steps.

A script can also ask for the approval over HTTP, on the computer that runs Home. Home
refuses it from anywhere else. Set `HOME_URL` to the bare
Home origin, for example `http://localhost:61883`, and take the values that
`sign` printed and a random secret of 43 to 128 characters from `[A-Za-z0-9_-]`:

```bash
curl --fail-with-body "$HOME_URL/api/home/publisher-trust/request" -H "Origin: $HOME_URL" \
  -H 'Content-Type: application/json' --data '{"did":"<signer-did>","app_name":"<app-name>","requester_secret":"<requester-secret>"}'
```

The owner compares the publisher key that Home shows with the fingerprint that
`elastos keys publisher` prints for you, and approves the request in Home with a
passkey.

A test can start a stored app that is not installed, as the signed-in owner. `HOME_OWNER_TOKEN` is the
`x-elastos-home-token` value of a request that a signed-in Home page sends:

```bash
curl --fail-with-body -X POST "$HOME_URL/api/apps/home/launch/resident" \
  -H "x-elastos-home-token: $HOME_OWNER_TOKEN" \
  -H "Referer: $HOME_URL/home/" -H 'Sec-Fetch-Site: same-origin' \
  -H "Origin: $HOME_URL" -H 'Content-Type: application/json' \
  --data-raw '{"cid":"<staged-cid>"}'
```

The answer's `id` names the running app; read its screen at
`$HOME_URL/api/apps/home/frame?app=<id>` with the same token and origin. Revoking
the publisher applies to later starts; an app that already runs continues.

### A capsule of this repository

For a repository capsule with a lockfile, use the reproducible builder from the
repository root:

```bash
scripts/build-component-capsule.sh capsules/<name>
```

The builder uses locked dependencies, an isolated target directory, the
checked-in WIT hash, and stable path remapping. It writes the manifest
entrypoint inside the capsule directory.

### Build a Bus v2 bundle

`elastos capsule build [--hermetic] [DIR] [--out DIR] [--json]` is
**Self-contained**. It reads the capsule files and no Runtime coordinates.
The default build uses the local Rust toolchain with the
`wasm32-unknown-unknown` target. `elastos capsule init` writes the pinned
`Cargo.lock`. Keep it with the source so each host uses the same dependencies.

```bash
elastos capsule init hello
elastos capsule build hello --json
elastos stage-bundle hello/dist/bundle
```

The default input is the current directory. The command creates
`DIR/dist/bundle` with the manifest, the Component and any declared icons.

An app may have 2 MiB: the manifest, the Component, the icons and the parts
together. `build` refuses a larger one, says by how much it is too large and
names its largest files. Nothing is written, and an earlier build stays as it
was. The number stands in `elastos/perf-budgets.json` with Home's other limits.
An app that was built before and is larger still installs and runs.

Use `--out` to select a new directory outside the source tree. If the
destination exists, choose a fresh path. The JSON result contains
`bundle_dir`, `bundle_cid` and `component_sha256`. The `cid` from
`stage-bundle` without a signature should match `bundle_cid`.

For cross-host builds, use Docker or Podman. The build runs in the official
`linux/amd64` Rust image pinned in `tools/capsule-builder/builder-pin.json`.
A computer that is not x86-64 must be able to run amd64 programs: on a Mac with
an Apple chip, use Rosetta in the virtual machine of Docker or Podman; on ARM
Linux, an amd64 `binfmt` handler. We have not tested ARM Linux with QEMU alone,
and the compiler may crash there.

The image has no `wasm32-unknown-unknown` library, so the CLI takes it from your
own Rust 1.95.0 install and refuses it unless every file matches the pin. Fetch
the library and the locked crates first. If the image is missing, the build
names the command that fetches it; run that, then build again.

```bash
rustup toolchain install 1.95.0 --target wasm32-unknown-unknown
cargo fetch --locked --manifest-path hello/Cargo.toml
elastos capsule build --hermetic hello --out hello-hermetic --json
```

`--builder-image REF@sha256:<64 hex digits>` selects another local image,
which must bring its own library. The builder uses `--vendor DIR`, then
`hello/vendor` if present, or checks the cached crate archives against
`Cargo.lock`. A vendor folder you supply is used as it is: only the cached
archives are checked. The container compiles with network access disabled.

The bundle CID and Component SHA-256 should match for the same source on
macOS and Linux x86_64. An app with parts holds a record that its developer's
key signed, so there they match only for builds with the same key. CI does not
compare an app with parts, or a build on ARM Linux, yet. CI builds both halves live from the same commit and
compares them directly: Linux on every change, macOS on an Intel Mac when the
build code, the pins, the starter app or the check changes, and every night.
The rule that chooses when the macOS half runs may miss an input. It only saves
machine time; the nightly run always builds both halves, and the release check
refuses an older record.

macOS is proven live on Intel and recorded on Apple chips. GitHub's Apple chip
runners cannot start a Linux virtual machine, so that half is a record,
`tools/capsule-builder/macos-receipt.json`, made locally on macOS. It is not a
live CI build. CI fails when the record's starter source, lockfile, image,
library, pin or `elastos` version differs, or when a fingerprint differs.

When only the build code is newer than the record, a pull request and the
merge queue pass with a warning. Until someone makes the record again, the
newest build code is proven on Linux and Intel Macs only. A release needs a
record made with its own build code; the release workflow refuses an older one.

To make the receipt again, start Docker or Podman on an Apple Silicon Mac with
the pinned image, then run this in the checkout and commit the result:

```bash
scripts/cc2-remake-macos-receipt.sh
```

### Content scaffold

```bash
./elastos/target/release/elastos init my-docs --type content
```

This creates `my-docs/capsule.json` and `my-docs/README.md`. The manifest is
passive. It names Documents as the viewer and declares no callable interfaces.

For a local preview, trust your publisher key in this Home as described below.
Sign and stage the content, then run it:

```bash
elastos sign-bundle my-docs
elastos stage-bundle my-docs --signature my-docs.sig.json
elastos run my-docs
```

Runtime checks the content and the Documents component, then renders the
declared document as a read-only page on this computer only. On a signed release, install the viewer with
`elastos setup --with documents`. On a source Home, sign and stage the
installed `capsules/documents` folder with a publisher key that the Home trusts.
Sign and stage again after changing either source folder.

Use `elastos share my-docs` to publish a share. The publishing Home signs a local
preview bundle and records its link to the published CID. Run the printed
`elastos open elastos://<cid> --browser` command on that Home. Other Homes still
require an independently admitted bundle.

Setup of a new Home ends with a passphrase. On a Home that has one,
`elastos run my-docs` and `elastos open` start nothing, and `elastos share` does
not name them. Upload the documents in Library there and open them to see how
Documents shows them.

## Run a Component

For a source or CI Home, run an unsigned Component explicitly in development
mode. From the repository root, with a folder `my-app` that holds `capsule.json`
and the built `my-app.component.wasm`:

```bash
./elastos/target/release/elastos config set dev_mode true
./elastos/target/release/elastos run --dev-unsigned-component my-app
```

An installed signed release refuses this development command, even if its
config says `dev_mode = true`. The command requires a live operator Runtime
(`elastos serve`) and refuses first without one. The Component then runs
locally; on its first Bus call the Bus handler attaches to this Home's operator
Runtime and uses the active manifest ceiling.
Use a Runtime integration test for a Component that needs grants and a person
principal, as [agent-host](../capsules/agent-host/README.md) does.

The normal `run` command starts only a staged, signed bundle. Package the
manifest and declared entrypoint in a clean folder so build outputs do not
become part of its CID:

```bash
mkdir my-app-bundle
cp my-app/capsule.json my-app/my-app.component.wasm my-app-bundle/
```

Create this Home's config file if needed:

```bash
./elastos/target/release/elastos config set dev_mode false
```

Add `trusted_keys = ["<publisher-public-key-hex>"]` to the `config.toml` path
that command prints so this Home trusts the publisher key. This works on a
source or CI Home only. On an installed signed release the owner has to approve
the publisher; `trusted_keys` alone lets no app of another publisher in. Get the
bundle CID:

```bash
./elastos/target/release/elastos stage-bundle my-app-bundle
```

Sign that CID in the `elastos.capsule.bundle.v1` domain with the trusted
publisher key, and save the bundle-signature JSON as `my-app-bundle.sig.json`. Then
stage and run:

```bash
./elastos/target/release/elastos stage-bundle my-app-bundle --signature my-app-bundle.sig.json
./elastos/target/release/elastos run my-app-bundle
```

The signature file has `schema` set to
`elastos.capsule.bundle-signature/v1` and contains `cid`, `signer_did`, and
`signature` fields. The signature is the hex Ed25519 signature of
SHA-256(domain bytes, one zero byte, CID text bytes). If the slot is missing,
`run` gives the staging command. The staged slot supplies the bytes that run.
Empty folders are not part of a bundle's name or its stored bytes. The stage
receipt names each empty folder the walk dropped.
`elastos sign-bundle my-app-bundle` signs with this Home's publisher key
instead. For a Component it first writes `record.json`, an
`elastos.module.v1` record of the entrypoint signed by the same key, so the
CID it signs covers that record. A `record.json` from another key stops it
before it writes anything. An app that already carries a signed record inside
gets no `record.json`, and the command says so.
Data capsules use an in-process preview. A microVM `run` is not available in
this release. See the [Command runtime matrix](COMMAND_MATRIX.md).

### An app built from several parts

A Bus v2 app can bring parts: core WebAssembly modules without imports, one
file `modules/<name>.wasm` each, up to 32 parts. They count in the 2 MiB that an
app may have with all its files. Home itself refuses a part over 2 MiB and parts
over 8 MiB together. They come from `parts/<name>/`, a crate that `build` compiles, or from
`modules/<name>.wasm`, a file that is ready. Use one of the two for a name.
`build` checks that Home could run each of them before it signs. When a ready
part carries a signed record of its own, `sign` and Home check that record;
`build` does not.

```bash
elastos capsule build
elastos capsule sign
```

`build` signs the record with your own publisher key, which `sign` uses too.
`--sign-key-file <path>` names another key.

The build signs each part that it compiles: the part carries its name, its
SHA-256, your key and your signature, in the section `elastos.module.v1`. A part
that comes ready-made in `modules/` keeps its bytes. Then the build writes a
signed record into the app's program. It names each part
and its SHA-256, with the part's own signature in it. An app from an earlier
build, whose parts carry no signature, stays valid. Home checks the record when `elastos stage-bundle` installs the app and
at every start, and names the part it refuses: one that changed, is missing, is
not in the record, or carries a record that is damaged, says another name, or is
another publisher's. For a part that somebody else signed, `part_makers` in
`capsule.json` names the maker's ID beside the part's name; Home then asks for
that maker's signature in the part, and tells the person who installs the app. An app
that comes with a Home release is checked at its starts; until then the
release's own signature covers its files.

**The app checks its parts itself, too.** `run_part` of the app library brings a
loader into the app. Before the first part runs, it reads the signed record in the
app's own program, checks your signature, and compares every part by name and
SHA-256. When one is missing, added, there twice or changed, none runs, and the
refusal names it. Then it asks Home to run exactly the bytes it checked. So a Home
that hands over another part gets nothing run. The loader makes an app about 27 KB
larger and takes about 3 ms, once per start; with the largest app and 8 MiB of
parts it is about 50 ms and nearly half of the computing time that an app can use
at once. An app without parts has no loader in it. The loader cannot find out that a Home lies about everything at once: the
app has its own program and the list of trusted makers from Home.

An app that calls `modules.inputs` and `modules.instantiate` itself uses
`elastos_capsule_os::parts` for the same check. A part
runs on its app's fuel and memory within [limits of its own](#the-app-library),
and ends when the app stops.
[examples/app-parts](../examples/app-parts/src/lib.rs) is a complete app.
For a part that another maker made and signed, see
[An app, a module of another maker and an agent](GUIDE_APP_MODULE_AGENT.md).

## An app that is handed a file

An app can ask for one file with the `file-picker-intent` block. Name in
`asks` the folders it may be given files from. The person chooses a file or
cancels, and the app hears `file-picked` or `cancelled`. It reads the file
through `localhost://picker/selection` with the grant from the event. It never
learns the file's name or folder. The grant ends when it is revoked, when the
app stops, and when the person who shared the file signs out.

With the `media-surface` block an app shows one PNG, JPEG or WebP picture per
screen, from a file it has read. The limit is 12 KiB, so a normal photo does not
fit. It is also 2048 by 2048 pixels, and the picture may not move.
Show only a picture whose file the app has read. When Home refuses one, the app
library waits for the next event: if that says the right to this very file has
ended, the app goes on, and otherwise the app ends with Home's reason. Until then the person sees the
screen of before. [examples/app-files](../examples/app-files/lib.rs) is a complete app.

## Publish an app for other people

Other people get your app from your own Home, so Home has to have been started
once on this computer, and it has to run while they install. Build the app and
sign it once, so that you have a publisher key. Then publish it:

```bash
elastos publish dist/bundle --bundle
```

The command signs a copy with this Home's own publisher key, offers that copy,
and prints its ID as `bundle_cid`. Your folder stays as it is. The other Homes of
the same community show the app in Marketplace, under "Published by other people".
That can take 15 minutes. The first time, their owner is asked to approve your
key. `elastos keys publisher` prints its fingerprint; give it to people yourself,
so that they can compare it. Without `--bundle` the command only stores the files
under a content ID, and nobody finds the app in Marketplace.

**A new version.** Raise `version` in `capsule.json`, build it again, and run the
same command:

```bash
elastos capsule build --replace
elastos publish dist/bundle --bundle
```

Home refuses a version that is not higher. Your Home offers one version of an
app, the one that you published last. People who have the app press Update in
Marketplace, or their owner runs `elastos catalog refresh --publisher <your DID>`.
When a new version asks for more than the old one, the owner decides about it in
Inbox.

**Withdraw a version.** Run `elastos catalog revoke <bundle_cid> --reason <text>`.
Nobody can install that version from then on, and Homes that have it stop it at
their next refresh. After that your Home offers no version of the app until you
publish one again. Give the repaired version a higher number than the withdrawn
one, because a Home updates only to a higher version. A person whose version was
withdrawn can also remove the app and install the one that you offer. Their saved
data stays. [Signed app catalog](#signed-app-catalog) says more about it.

**Names and numbers.**

- Home keeps the names that start with `home` or `wallet`, and the names of its
  own apps. `init` and `publish --bundle` refuse them.
- Other Homes show 8 apps of one publisher, so `publish --bundle` refuses a ninth.
  An app makes room when you have withdrawn every version of it that you offer.
  `elastos catalog revoke` withdraws one version and lists what you still offer.
  It can take a day until other Homes show the new app.
- A Home that published apps with an earlier release can still offer more than
  one version of an app. The next version that you publish takes the place of all
  of them.

## Publish with the right gate

The publish commands enforce different checks:

| Command | Additional requirement |
| --- | --- |
| `elastos publish <folder> --bundle` | A Component app of the present interface that needs no provider of its own. Another app under a published version is refused. |
| `elastos publish <path>`, which offers nothing in Marketplace | Base and conditional manifest validation, followed by an existence check on the resolved entrypoint path. It does not require `description` or `author`. An empty entrypoint currently resolves to the capsule directory and can pass that check. |
| `elastos publish-release ...` | Every selected manifest needs a nonempty `description` and `author`. It rejects `local-development` and `example-publisher` authors. |

`elastos init` writes `author: "local-development"`, and repository templates
use `example-publisher`. Replace those values before release publication.
Neither publish command turns an unsigned source package into a complete
Digital Capsule. Signed bundle identity, publisher verification, portable
admission, and install receipts remain required distribution work.

## Signed app catalog

`elastos catalog publish <folder>` adds or updates an app or a service in
`entries`. The archive of a service is called `service-<hash>.tar.gz`, so a Home
that knows only apps leaves it alone. An app and a service cannot have the same
name. Homes that have the app get the version with a refresh, and Marketplace
offers it there. To other people Marketplace shows only what
`elastos publish --bundle` offers, which adds to this catalog too.
`elastos catalog revoke <cid> --reason <text>` records a signed withdrawal in
`revocations`. From then on this Home hands the app to nobody. A copy that
somebody installed goes on working until their Home reads the new catalog.
The publisher signs both lists together with its DID, sequence
number and publication time. `GET /app-catalog.json` serves the signed envelope
for the `elastos.capsule.catalog/v1` payload.

A Home learns by itself what the publishers of its installed apps withdrew. It
asks each of them when it starts, and then once an hour while it runs. If a
publisher cannot be reached, it asks again an hour later. Home stops a withdrawn
app and refuses to open it. From the same answer Home learns that an app has a new
version. Inbox says so once and installs nothing: the owner presses **Update** there
or in Marketplace, or runs `elastos catalog refresh --publisher <did>`. The publisher's Home can see the
internet address of each Home that asks.

`revoke` takes the ID that publishing gave the app. That can be another one than
the build printed, because publishing signs the app. For an ID that this Home
does not offer, the command withdraws nothing and lists what you offer. Add
`--unlisted` to withdraw an earlier version that the list no longer names.

Keep a private copy of the whole `publisher` folder of this Home's data
directory, and make a new one after each app that you publish or withdraw. No
Recovery Kit contains it. It holds your publisher key, without which you can
never update or withdraw your apps, and the state of your catalog: other Homes
refuse one that does not go on from the last they read. On another computer, put
the folder back before you sign anything, then publish your apps again.

In a Home with a passphrase the lock covers this key. While your Home is open, the
commands use it as before. While it is locked or does not run, they ask for the
passphrase in the terminal. Your copy of the folder opens on another computer with the
passphrase that your Home had when you made the copy: write it down with the copy. The
first command there asks for it once.

The catalog holds up to **48 apps** and **64 withdrawals**. The complete
signed envelope can contain up to **64 KiB (65,536 bytes)**. Long entries or
withdrawal reasons can reach the byte limit before either list is full.
All three limits will rise when CC-4 unit 1 raises the signature envelope cap.

If an edit exceeds a limit, the command names the limit and keeps the previous
catalog. If the file exceeds a limit, the server returns HTTP 500 with the
limit name and leaves the file unchanged. Both preserve each withdrawal in full.

## Verify the change

Run the checks that cover the manifest, WIT contract, artifact, and scaffold:

```bash
node scripts/check-capsule-templates.mjs
node scripts/check-elastos-bus-wit.mjs
node scripts/check-first-party-wasi-gate.mjs
python3 scripts/source-home-capsule-inventory-smoke.py
(cd elastos && cargo test -p elastos-common manifest -- --nocapture)
(cd elastos && cargo test -p elastos-server init::tests -- --nocapture)
(cd elastos && cargo test -p elastos-server \
  component_conformance_exercises_bus_authorization_dispatch_and_audit \
  -- --nocapture)
git diff --check
```

Add the capsule's focused behavior test. For an installed path, also compare
the built and installed artifact hashes and exercise the installed command.
Source presence does not prove installation or launch behavior.

## Review boundary

Before review, answer four questions:

1. Does the capsule have one role and one authority boundary?
2. Does every effect cross a named resource, operation, policy gate, and audit
   path?
3. Does denial fail closed without ambient authority or a compatibility
   fallback?
4. Are mutable state and secrets principal-scoped and outside the immutable
   artifact?

Deeper contracts:

- [Capsule model](CAPSULE_MODEL.md)
- [Capsule interface contract](CAPSULE_INTERFACE_CONTRACT.md)
- [Namespaces](NAMESPACES.md)
- [Carrier](CARRIER.md)
