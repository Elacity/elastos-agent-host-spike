# Capsule authoring

The canonical manifest schema is `elastos.capsule/v1`. The Rust type and
validator in
[`elastos-common/src/manifest.rs`](../elastos/crates/elastos-common/src/manifest.rs)
are authoritative. This guide explains the current authoring path without
turning optional metadata into a false requirement.

Start with [Write a Bus v2 capsule](#write-a-bus-v2-capsule). `elastos init`
with no `--type` still writes a Bus v1 component, and `--type content` still
writes a content capsule. Use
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

## Write a Bus v2 capsule

This is a draft. The `init` help text calls `bus2` a draft, and the scaffold
prints `Bus v2 is a draft; a hash change needs a rebuild and reinstall`. The
ABI owner sets the Bus v1 removal date in
[Bus v1 removal](BUS_V1_REMOVAL.md). This tree admits `elastos:bus@v1` and
`elastos:bus@2.0.0` together.

The scaffold is `elastos init --type bus2 <NAME>` (KT3 a, issue 1951). The
WIT the guest embeds is
[`elastos/wit-bus-v2/elastos-bus-v2.wit`](../elastos/wit-bus-v2/elastos-bus-v2.wit),
package `elastos:bus@2.0.0`, world `product-capsule-v2`. The manifest schema
stays `elastos.capsule/v1`. The Bus contract field is `elastos:bus@2.0.0`.

The target is DID-addressed access to WebSpace resources through Runtime.
Runtime owns networking; the guest world imports no socket interface. Bus v2
Carrier access off this Home is not available yet. This tree implements only
the bounded `read` provider call described under
[Current v2 host behavior](#current-v2-host-behavior). See
[Namespaces](NAMESPACES.md) and [Carrier](CARRIER.md) for the wider contracts.

Every command below is the CLI on this tree. `sign-bundle`, `stage-bundle`,
and `run --bundle` are hidden from `elastos --help`. `elastos <command> --help`
still shows the first two. The binary in this repository is
`./elastos/target/release/elastos`. The subcommand and flags are the same
when `elastos` is already on `PATH`.

### Create the project

From the repository root, with `<NAME>` a capsule name:

```bash
./elastos/target/release/elastos init --type bus2 hello
```

`init` takes the name as its positional argument and `--type` as a long flag.
The default type is `wasm`. The accepted type values are `wasm`, `bus2`, and
`content`. Any other value prints `Unknown capsule type '<type>'. Supported:
wasm, bus2, content`. The name is 1–64 characters from lowercase letters,
digits, and hyphens, with no leading or trailing hyphen. A name outside that
rule prints `Capsule name must be 1-64 lowercase letters, numbers, or
hyphens, without a leading or trailing hyphen` and writes nothing. An
existing directory of that name prints `Directory '<NAME>' already exists`
and leaves the directory unchanged.

The command writes `<NAME>/` in the current directory:

| Path | What it is |
| --- | --- |
| `capsule.json` | Manifest. `bus_contract` is `elastos:bus@2.0.0`. `wit_world_sha256` is the SHA-256 of the WIT file below. `runtime_abi` is `elastos.component/v1`, `execution` is `component`, `type` is `wasm`, `role` is `app`, and `entrypoint` is `<NAME>.component.wasm`. |
| `wit/elastos-bus-v2.wit` | The exact bytes of `elastos/wit-bus-v2/elastos-bus-v2.wit`. |
| `Cargo.toml` | A `cdylib`. `wit-bindgen` is pinned to `=0.60.0` with `default-features` off and features `macros`, `async`, and `realloc`. |
| `src/lib.rs` | The resident guest quoted below. |

`author` is `local-development`. Replace it before
[release publication](#publish-with-the-right-gate). `resources.memory_mb` is
`16` and is declarative. The runner uses the
[Bus v2 runtime limits](#bus-v2-runtime-limits), independently of this field.
The generated `capsule.json` has no signature.

`src/lib.rs` is:

```rust
wit_bindgen::generate!({
    path: "wit",
    world: "product-capsule-v2",
});

use elastos::bus::types::{BusError, Event};

struct Capsule;

impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        elastos::bus::ui::present(
            "application/vnd.elastos.ui+json;v=0".to_string(),
            br#"{"frame":[{"text":"Hello from Bus v2"}]}"#.to_vec(),
        ).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested | Event::GrantRevoked(_)) {
                break;
            }
        }
        Ok(())
    }
}

export!(Capsule);
```

`ui.present` takes the media type `application/vnd.elastos.ui+json;v=0` and a
document `{"frame":[...]}`. A node is `{"text":"..."}` or
`{"image":{"grant":"..."}}`. The resident stays in `run` until the event
stream yields `stop-requested` or `grant-revoked`.

The command then prints the build lines and the launch request in the next
two sections. When `rustup` is installed and the `wasm32-unknown-unknown`
target is absent, it also prints `rustup target add wasm32-unknown-unknown`.

### Build the component

The scaffold prints this, after `cd <NAME>`:

```bash
# Set ELASTOS_SOURCE to your Runtime source checkout.
cargo generate-lockfile
"$ELASTOS_SOURCE/scripts/build-component-capsule.sh" .
```

`scripts/build-component-capsule.sh` takes one argument, the capsule
directory. From the repository root, after the lockfile exists, this is the
same script:

```bash
scripts/build-component-capsule.sh hello
```

The script requires `capsule.json` and `Cargo.toml`. It accepts
`bus_contract` `elastos:bus@v1` or `elastos:bus@2.0.0`, requires
`runtime_abi` `elastos.component/v1` and `execution` `component`, and requires
`wit_world_sha256` to equal the SHA-256 of the matching WIT file. It builds
with `cargo build --locked --manifest-path <Cargo.toml> --lib --target
wasm32-unknown-unknown --release`, then runs the componentize tool. For
`elastos:bus@2.0.0` it passes that contract as the componentize tool's third
argument. It writes `<NAME>.component.wasm` at the manifest entrypoint. The
first Cargo build fetches crates unless they are already cached. The scaffold
prints that sentence.

Confirm the pin before you edit the WIT hash by hand:

```bash
shasum -a 256 elastos/wit-bus-v2/elastos-bus-v2.wit
```

That digest is the manifest's `wit_world_sha256`. A different value fails
manifest validation with `component capsules must declare
wit_world_sha256="<digest>" for product-capsule-v2`.
`node scripts/check-elastos-bus-wit.mjs` checks this WIT against the Bus v2
proof WIT and against the checked-in fixture pin.

### Put the build output in a clean folder

The CID covers every file the walk stores. Build the bundle from the manifest
and the entrypoint only, so `src/`, `wit/`, `Cargo.toml`, and `Cargo.lock`
stay out of the name:

```bash
mkdir hello-bundle
cp hello/capsule.json hello/hello.component.wasm hello-bundle/
```

Empty directories are omitted from the CID. When a later stage sees one, its
stderr names it and prints `Empty folders are not part of a bundle's name or
its stored bytes`.

### Sign the manifest for folder launch

Outside development mode, `POST /api/capsules` checks the signature inside
`capsule.json` before it checks the staged bundle. The scaffold leaves this
signature absent. `sign-bundle` signs the CID separately and leaves the
manifest unchanged. Thus bundle signing and publisher approval alone cannot
launch this new capsule on a Home with `dev_mode = false`.

Use an authorized manifest signing key: `--key` reads a file containing a
hex-encoded 32-byte Ed25519 private key. Keep that file private. Sign the
clean folder before computing or signing its bundle CID:

```bash
./elastos/target/release/elastos sign hello-bundle --key <manifest-private-key-file>
```

This writes the base64 signature into `hello-bundle/capsule.json`. The
signature covers SHA-256 of the serialized manifest with `signature` cleared,
followed by SHA-256 of the entrypoint bytes. In the Home's `config.toml`,
put the corresponding 32-byte hex public key in the top-level `trusted_keys`
list, before any TOML table headers:

```toml
trusted_keys = ["<manifest-signer-public-key-hex>"]
```

`[[trusted_publishers]]` approves bundle signatures only; the manifest
verifier uses `trusted_keys`. These two signatures may use different keys.
The next section configures bundle trust. Start or restart the operator
Runtime after these config changes so it loads the keys. Any later manifest
or entrypoint change requires manifest signing again, then bundle signing
and staging again because the CID changes.

### Open the publisher key and approve it

`elastos sign-bundle` signs with this Home's publisher key. On first use the
key is created. The command prints the path, the DID, and the fingerprint,
and it does not print the secret:

```bash
./elastos/target/release/elastos keys publisher
```

The lines are `publisher key: <path>`, `DID: <did>`, `fingerprint:
<fingerprint>`, and `Your publisher key stays in your ElastOS folder.` The
fingerprint is lowercase hex of the first eight SHA-256 bytes of the Ed25519
public key, grouped by four with hyphens. Copy that text as printed. On an
operating system where this custody path is absent, the command prints
`publisher key custody is unsupported on this operating system`.

Staging accepts the signature when this Home trusts that key, or when
`config.toml` has an approved publisher row whose DID and fingerprint are
that key and whose `approved_at` is a non-zero Unix time in seconds. Create
the config file if needed. The command prints the `config.toml` path:

```bash
./elastos/target/release/elastos config set dev_mode false
```

Add this row to that file. `elastos config set` writes one key. It is not the
writer for this table:

```toml
[[trusted_publishers]]
did = "<DID from keys publisher>"
fingerprint = "<fingerprint from keys publisher>"
approved_at = 1700000000
```

`trusted_keys` is also a bundle trust input: a list of 32-byte hex Ed25519
public keys. Keep the manifest signer in that list as described above.
A Home with neither input prints `bundle_trust_set_empty: this Home trusts no signing key and no
approved publisher`. A signature that does not verify, or a key this Home
does not trust, prints `bundle_signature_not_accepted: the bundle's signature
is not accepted`.

An installed signed release ignores `dev_mode`. The
[Run a Component](#run-a-component) section records that rule for the Bus v1
development command. That command refuses a Bus v2 manifest, as
[Launch](#launch-the-resident) says.

### Sign the bundle

`elastos sign-bundle <folder>` signs the bundle CID. The optional `--out`
flag is the signature file. It sits outside the folder. The default path is
the folder's parent, with the file name `<folder-name>.sig.json`:

```bash
./elastos/target/release/elastos sign-bundle hello-bundle
```

That writes `hello-bundle.sig.json` beside `hello-bundle/`. Pass `--out` when
the folder has no name or no parent. Those cases print `the bundle folder has
no name, so pass --out` or `the bundle folder has no parent, so pass --out`.
A path inside the bundle prints `the signature file would sit inside the
bundle and change its name` and writes nothing.

Stdout is one JSON object with `cid`, `signer_did`, `fingerprint`, and
`signature_file`. Stderr prints `Sign the bundle's name, not its files.` The
file itself has `schema` `elastos.capsule.bundle-signature/v1`, plus `cid`,
`signer_did`, and `signature`. The signature is the lowercase hex Ed25519
signature of SHA-256(domain `elastos.capsule.bundle.v1`, one zero byte, the
CID text). `elastos sign <folder> --key <file>` is a different command: it writes a
signature into `capsule.json`. The v2 folder launch in this guide needs
both signatures, in that order.

### Stage the bundle

Staging is the install into this Home's store of bundles named by CID.
The store is `<Home data directory>/capsules/by-cid/<cid>/`, with
`<cid>.sig.json` beside that folder. The folder start below checks that
slot after manifest signature verification.

Without `--signature`, the command prints the CID and writes no slot:

```bash
./elastos/target/release/elastos stage-bundle hello-bundle
```

Stdout is `{"cid":"<cid>"}`. Stage the signed bundle with the file
`sign-bundle` wrote:

```bash
./elastos/target/release/elastos stage-bundle hello-bundle --signature hello-bundle.sig.json
```

Stdout is one JSON object with `cid`, `signer_did`, `files_written`, and
`empty_folders`. `files_written` is false when that slot already held this
bundle. The checked signature is still written beside it. A slot that
already exists and recomputes to a different CID is left in place. The
command prints `bundle_slot_differs: the store's slot for <cid> does not
hold that bundle: <found>`. A later start of a CID this Home never staged
through `elastos run --bundle <cid>` prints `bundle_missing: this Home's
store holds no bundle <cid>`. The API folder launch has the separate
admission checks described below.

The same two `stage-bundle` forms, with the Bus v1 folder names, are in
[Run a Component](#run-a-component). Those lines are the Bus v1 path.

### Launch the resident

A Bus v2 component stays up after start. A start by CID has no resident
lifecycle, so this tree refuses it before it loads the guest.

These commands print `elastos:bus@2.0.0 is a Home resident: start it with
POST /api/capsules` and do not load the guest:

- `elastos run <folder>`
- `elastos run --cid <ipfs-cid>`
- `elastos run --dev-unsigned-component <folder>`
- `elastos capsule <name>`
- `elastos serve` when the capsule it would run has this contract

`elastos run --bundle <cid>` is the hidden start-by-CID flag. It conflicts
with a folder, with `--cid`, with `--with`, and with `--carrier-addr`, and
it takes no capsule arguments. The manifest-signed bundle built above fails
earlier with `bundle_manifest_field_refused: authority`. `elastos sign`
rewrites `capsule.json` through the manifest type, and that file contains
the key `authority`. Start by CID walks the object keys in sorted order and
refuses the first key outside its accepted list. The scaffold's role is
`app`, so `authority` is outside that list, and it is the first such key.
A staged Bus v2 bundle whose manifest has only accepted by-CID keys and passes
the preceding admission checks prints
`bundle_start_failed: elastos:bus@2.0.0 is a Home resident: start it with POST /api/capsules`.
In both cases, the slot stays and the guest stays stopped.

The resident starts through the Runtime API. Start the operator runtime with
`elastos serve` when it is not already running. `--addr` defaults to
`0.0.0.0:3000`. `elastos serve` writes `runtime-coords.json` in the Home data
directory, the directory that holds the `config.toml` printed above. Read
`api_url` and `attach_secret` from that file.

Exchange the attach secret for a shell token. The launch route requires a
shell session. A client token receives HTTP 403 and the body `This endpoint
requires shell privileges`.

```bash
curl --fail-with-body -X POST "$RUNTIME_API_URL/api/auth/attach" \
  -H 'Content-Type: application/json' \
  --data-raw '{"secret":"<attach_secret>","scope":"shell"}'
```

The response field `token` is `SHELL_BEARER_TOKEN`. Set `RUNTIME_API_URL` to
`api_url`.

The scaffold prints this launch. `<installed-capsule-dir>` is the clean
bundle folder from the copy above, the folder whose walk CID is the staged
CID. The source tree's CID is different, because it still holds `src/` and
`Cargo.toml`.

```bash
curl --fail-with-body -X POST "$RUNTIME_API_URL/api/capsules" \
  -H "Authorization: Bearer $SHELL_BEARER_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-raw '{"path":"<installed-capsule-dir>"}'
```

The JSON body has `path`. It may also carry `launch_grant` when Home has
issued one, and `agent_id` when the launch names a stored agent of that
grant's person. Unknown fields are refused. A non-empty `principal_id` is
refused with HTTP 400 and `principal_id is not launch authority; use signed
launch_grant`. The response object has `id`, `name`, `status`, and
`session_id`. A component's first `status` is `starting`.

Outside dev mode, Runtime first verifies the in-manifest signature against
`trusted_keys`. An unsigned new capsule on a source Home with
`dev_mode = false` receives HTTP 400 and `Invalid manifest: Capsule 'hello'
is unsigned; only a source or development Home with dev_mode = true runs
unsigned capsules`. An installed signed release permits unsigned capsules
only when they match its installed release receipt; this new scaffold is
outside that exception. A signed manifest with an empty `trusted_keys` list
fails with HTTP 400 and `Invalid manifest: Capsule signature verification
has no trusted keys configured`.

After signature and component import checks pass, the folder's walk CID must
match a by-CID slot whose signature this Home accepts, or this Home's install
record for that folder. If neither matches, the response is HTTP 400 and
`Invalid manifest: Capsule '<name>' is not installed: its folder walk CID
<cid> is not a by-CID bundle this Home accepted and no install recorded it`.

`GET /api/capsules` with the same shell bearer lists the activation. Stop it
with the `id` from the launch response. An empty body records the reason
`user`. The resident's cause is then `stopped: user`. A JSON body is
`{"reason":"<text>"}`. Any other JSON is HTTP 400 and
`{"error":"invalid_stop_request",...}`.

```bash
curl --fail-with-body -X DELETE "$RUNTIME_API_URL/api/capsules/<id>" \
  -H "Authorization: Bearer $SHELL_BEARER_TOKEN"
```

`GET /api/residents/frame?app=<id>&principal=<text>` reads the stored
`ui.present` frame. Both query fields are required. `<id>` is the launch
`id`: the frame is stored under that activation id. The bearer is a shell
token from an attach body that included a non-empty `principal`. The route
uses that stored principal and ignores the query `principal`. The frame is
returned when that principal is the principal stored on the resident. When
those principals differ, the route returns an empty node list. An attach
that omits `principal` can launch, and the frame route then answers HTTP 403
with `shell has no frame principal`. Home issues `launch_grant` and that
grant names the resident's principal. The scaffold prints a static launch
template and tells the caller to add
`launch_grant` if Home issued one. The caller supplies the token.
The path-only template launches without a principal; viewing its frame
through this route requires a resident with a matching principal.

### What the guest may import

Admission allows these component imports for `elastos:bus@2.0.0`, and no
others:

- `elastos:bus/types@2.0.0`
- `elastos:bus/runtime@2.0.0`
- `elastos:bus/identity@2.0.0`
- `elastos:bus/capabilities@2.0.0`
- `elastos:bus/providers@2.0.0`
- `elastos:bus/clock@2.0.0`
- `elastos:bus/random@2.0.0`
- `elastos:bus/ui@2.0.0`
- `elastos:bus/credentials@2.0.0`

The componentize output may also carry a generated type import whose name
starts with `import-type-`, and the generated function import
`import-func-run`. Any other import fails with `component import "<name>" is
not allowed; allowed imports: ...`. A component that imports both `@1.0.0`
and `@2.0.0` Bus interfaces fails with `component mixes Bus v1 and Bus v2
imports`.

### Current v2 host behavior

Import admission defines the ABI surface. The current host returns:

- `identity.context()` returns `principal: option<string>`, `capsule`,
  `session`, and `device`. `principal` is the Runtime principal ID from a
  verified `launch_grant`, distinct from a DID. The path-only launch above
  returns `None`. Both `capsule` and `session` contain the activation's
  capsule ID; `device` is `None`.
- `runtime.info().capsule-cid` is always `None` in this implementation.
- `random.fill(len)` always returns an empty list, regardless of `len`.
  Random byte generation is not available yet.
- `credentials.presented()` always returns an empty list. Presented
  credentials are not available yet.
- `providers.invoke` supports only `operation = "read"`, with a capability
  grant and `body = None`. Other operations return
  `Unavailable("providers are not available in this slice")`. A read with
  any body stream returns `Invalid("a read takes no body")`. `params` is
  JSON bytes containing only `{"max_bytes": N}`, with a positive integer
  `N`; the host caps a read at 16 MiB. The result contains status, a byte
  stream, and a completion future. Read the stream and check the future:
  only a successful completion proves the read succeeded. General provider
  invocation and Carrier access off this Home are not available yet.

The implementation is in
[`component.rs`](../elastos/crates/elastos-compute/src/providers/component.rs)
and [`bus2_stream.rs`](../elastos/crates/elastos-compute/src/providers/bus2_stream.rs).
A resource URI such as `localhost://WebSpaces/...` names the resource;
Runtime owns the provider route and checks the grant.

An optional `asks` list is the manifest ceiling: each entry has one
`resource` and a non-empty `actions` list of unique actions. A second
declaration of `capabilities` or `permissions.storage` fails with
`asks_conflict: a manifest with asks may not also declare capabilities or
storage permissions`. An empty action list, a repeated action, or a repeated
resource fails with `ask_invalid:`. The scaffold writes no `asks`. The
conformance fixture under `elastos/tests/fixtures/components/bus-v2/` is a
test capsule, and it is separate from the scaffold.

## Current isolation and target boundary

First-party apps run as web projections in the browser's opaque sandboxed
frames. Runtime checks each app's signed launch token and actor before it performs an effect.
Home can currently obtain every app's capability, so a compromised Home can
reach those apps' authority. The target limits Home to delegation and gives each
app a separate, revocable capability. The WASM Component authoring path runs in
Wasmtime with memory and fuel limits and Runtime Bus hostcalls.

Providers run as native operating-system processes with the Runtime user's
rights. Only the model provider is partly confined. The trusted shell helper
also runs as a native host process. The web Terminal is disabled by default;
host developer mode and closed guest registration are required to enable it.
An enabled Terminal runs commands with the host user's rights.

The seed operator can read hosted data, wallet keys and recovery material.
Passkeys control sign-in; stored data and keys remain accessible to the Runtime
account and root while Home is locked. Protection against hosted operators and
root, and against other software or OS users while a self-hosted Home is locked,
is the target of [hosted protection](https://github.com/elastos/elastos-runtime/issues/209)
and [locked Home protection](https://github.com/elastos/elastos-runtime/issues/210).
An unlocked self-hosted Home trusts its owner and their host software. The
Recovery Kit restores the same Profile signing seed and the same built-in Wallet
private keys that were in the export. A new passkey controls sign-in only; it
does not replace those keys. If your device or a Recovery Kit copy was stolen,
move funds to new wallet keys and create a new Profile before you treat the old
identity as closed.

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
`runtime_abi`, `bus_contract`, `wit_world_sha256`, `execution`, `projections`,
`requires`, `capabilities`, `interfaces`, `resources`, `permissions`,
`microvm`, `providers`, `viewer`, and `signature`. Optional does not mean
appropriate for every role; the validator rejects combinations that cross an
authority boundary.

### Component fields

These fields are the Bus v1 component. A Bus v2 capsule uses the fields in
[Write a Bus v2 capsule](#write-a-bus-v2-capsule). A Bus v1 component uses:

```json
{
  "type": "wasm",
  "runtime_abi": "elastos.component/v1",
  "bus_contract": "elastos:bus@v1",
  "wit_world_sha256": "<current product-capsule-v1 WIT SHA-256>",
  "execution": "component"
}
```

The hash must equal the checked-in `elastos/wit/elastos-bus-v1.wit` bytes.
Compute it with:

```bash
node scripts/check-elastos-bus-wit.mjs
```

The Component imports only `elastos:bus@v1`. It receives no WASI, environment,
filesystem preopens, FIFO, raw socket, or gateway authority. Runtime validates
Bus requests, chooses providers, and records audit events.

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
sandbox. The current provider boundary is described above.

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
current Component runner. The current `elastos init` scaffold explicitly
declares `memory_mb=16`, but that value is also declarative.
For Bus v1, `ComponentProvider` fixes each activation at:

- 100,000,000 fuel;
- a Wasmtime `memory_size` limit of 128 MiB;
- at most 16 instances, 32 tables, and 4 memories.

### Bus v2 runtime limits

Bus v2 uses a refilling `FuelBucket` per guest with capacity
3,800,000,000 fuel and refill of 4,000,000 fuel per second of monotonic time.
This is separate from Bus v1's fixed fuel budget.

The v2 `GuestMemory` limiter accounts for linear memory and table growth
against a combined 128 MiB budget per guest. Accounting only increases:
dropping memory does not return its budget. It also limits a guest to
16 instances, 32 tables, and 4 memories. The production component provider
allows at most 8 v2 residents at once (tests use 2).

These limits are defined in
[`fuel_bucket.rs`](../elastos/crates/elastos-compute/src/providers/fuel_bucket.rs)
and [`component.rs`](../elastos/crates/elastos-compute/src/providers/component.rs).
Both contracts use runtime constants, independently of manifest
`resources.memory_mb`.

`capabilities` and `permissions.storage` are requested upper bounds. They never
grant authority by themselves. Do not put caller identity, principal, tokens,
provider routes, host paths, signatures, or Runtime-generated metadata in an
input schema.

## Create and build

### Small Component scaffold

From the repository root:

```bash
./elastos/target/release/elastos init my-app
cd my-app
cargo build --release --target wasm32-unknown-unknown
cargo run --quiet --manifest-path ../elastos/tools/componentize/Cargo.toml -- \
  target/wasm32-unknown-unknown/release/my_app.wasm \
  my-app.component.wasm
cd ..
```

This is the path printed by the current scaffold. The relative componentizer
path assumes the new directory was created at the repository root.

For a repository capsule with a lockfile, use the reproducible builder:

```bash
scripts/build-component-capsule.sh capsules/<name>
```

The builder uses locked dependencies, an isolated target directory, the
checked-in WIT hash, and stable path remapping. It writes the manifest
entrypoint inside the capsule directory.

### Content scaffold

```bash
./elastos/target/release/elastos init my-docs --type content
```

This creates `my-docs/capsule.json` and `my-docs/README.md`. Add content, then
use `elastos share my-docs` to publish a share or `elastos run my-docs` for the
self-contained data preview.

## Run a Component

This section is the Bus v1 component. A Bus v2 resident starts with
[Launch the resident](#launch-the-resident). `elastos run` on a Bus v2
manifest prints the refusal quoted there.

For a source or CI Home, run an unsigned Bus v1 Component explicitly in
development mode. From the repository root, after building `my-app`:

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
principal, as [agent-host](../examples/agent-host/README.md) does.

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
that command prints so this Home trusts the publisher key. Get the bundle CID:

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
Data capsules use an in-process preview; microVM `run` still uses the operator
runtime. See the [Command runtime matrix](COMMAND_MATRIX.md).

## Publish with the right gate

The two publish commands enforce different checks:

| Command | Additional requirement |
| --- | --- |
| `elastos publish <path>` | Base and conditional manifest validation, followed by an existence check on the resolved entrypoint path. It does not require `description` or `author`. An empty entrypoint currently resolves to the capsule directory and can pass that check. |
| `elastos publish-release ...` | Every selected manifest needs a nonempty `description` and `author`. It rejects `local-development` and `example-publisher` authors. |

`elastos init` writes `author: "local-development"`, and repository templates
use `example-publisher`. Replace those values before release publication.
Neither publish command turns an unsigned source package into a complete
Digital Capsule. Signed bundle identity, publisher verification, portable
admission, and install receipts remain required distribution work.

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
- [Bus v1 removal](BUS_V1_REMOVAL.md)
