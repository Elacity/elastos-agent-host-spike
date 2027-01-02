# Digital Capsule model

[GLOSSARY.md](GLOSSARY.md) defines the canonical terms, and
[CAPSULE_AUTHORING.md](CAPSULE_AUTHORING.md) defines
manifest fields and supported combinations.

For system context, see the [repository README](../README.md) and
[ARCHITECTURE.md](ARCHITECTURE.md). [GitHub issues](https://github.com/elastos/elastos-runtime/issues) own status, acceptance and proof.

## Current isolation and target boundary

Home opens web projections in sandboxed frames. It uses a typed frame for
Documents, a Bus v2 Component (`capsules/documents/capsule.json:9-10`). Archive
has the larger screen, `elastos:ui@0.3` (`capsules/archive-manager/capsule.json:12`),
which Home draws in a page of its own.
Runtime checks the launch token against the executable actor. Home can obtain
each app's capability. The target gives each app a revocable capability and
limits Home to delegation. See `elastos/crates/elastos-server/src/api/`,
`gateway_home_runtime.rs:352-373,523` and `browser_capsules.rs:47-53,113`.

Home runs each Component in a closed worker process of its own, with Wasmtime
memory and fuel limits. Another worker compiles it. The worker holds none of Home's
keys and sends the app's Bus v1 or v2 calls to Runtime, which checks them. The
Component can come from the release or from a publisher that the owner approved.
See `app_provider` in `elastos/crates/elastos-server/src/worker_load_home.rs` and
`elastos/crates/elastos-component-worker/src/resident.rs`.
The [wiring table](V3_WIRING_STATUS.md) names the calls.

Native providers run as host processes. Runtime limits their rights according
to the launch path. The following launch sites are in
`elastos/crates/elastos-server/src/`.

- Wallet and DID use confined starts (`spawn_confined` in `server_infra.rs`). macOS uses
  Seatbelt. Linux x86-64 and ARM64 apply the admitted rights before execution
  (`elastos/crates/elastos-runtime/src/provider/bridge.rs:1998`).
- The localhost, object and chain providers use path allow-lists
  (`spawn_path_allow` in `server_infra.rs`), enforced by the same kind of box.
- Runtime confines the model provider (`spawn_confined_model` in `server_infra.rs`) and starts
  `llama-server` separately (`elastos/crates/elastos-runtime/src/provider/engine_owner.rs:611`).
  Both use Seatbelt on macOS and Landlock and seccomp on Linux.
- The block graph, IPFS, WebSpace and other providers start through a
  `FencePlan` (`elastos/crates/elastos-provider-fence`). The Browser's virtual
  machine has a box that hides Home's private folders.
- The commands of a developer still use ordinary host processes with the
  Runtime user's rights. See the
  [isolation boundary](../SECURITY.md#current-isolation-and-target-boundary).

Each box holds only the rights compiled into the signed Runtime. Boxes exist on
macOS and on Linux x86-64 and ARM64.

Terminal in the browser is a sealed app. Home sends it the words to show, and it
asks for no right (`capsules/home-cli/src/view/lib.rs`). No page starts a program
on this computer.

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

## Core model

A Digital Capsule is a portable, signed software or sealed-content package
with an identity, interface, and lifecycle. Runtime admits and runs executable
capsules. Runtime selects the route and authenticates peer endpoints for
remote transfers.

## Capsule layers

The canonical model keeps five layers separate. A capsule need not use all
five.

| Layer | Meaning |
| --- | --- |
| Artifact | Immutable manifest-and-payload closure, normally named by content ID. A valid signature proves control of its signing key; Runtime publisher policy establishes publisher trust. Provenance records describe claimed lineage. |
| Runtime contract | Declared execution or data contract. Component artifacts name a versioned ABI and Bus surface. Host adapters remain below it. |
| Instance | For executable artifacts, one admitted execution bound to a session, capabilities, resources, and substrate. User-scoped authority also binds a verified principal. |
| State | Mutable principal, app, or shared data stored outside the immutable artifact. |
| Head | Optional mutable pointer to a preferred immutable version. It is a publication model, not a required manifest field. |

Verification, migration, revocation, and reproduction depend on keeping these
layers separate.

A document remains a mutable local object while the user edits it. Once
published with a CID, that revision is immutable. It becomes a distributable
data capsule when sealed with capsule metadata and provenance. A viewer binding
is optional and belongs in the content contract only when required.

Games, GGUF models, and similar downloadable data use the same rule. Their
canonical package identity is the CID of the complete manifest-and-payload
closure. A signed catalog entry points to that CID, an availability receipt
states who retains it, and an installed inventory records local admission.
Those records must not become competing package identities.

Content distribution is distinct from service discovery. A GGUF content capsule
does not publish `elastos.service.offer/v1`; a running model provider may publish
an inference offer after Runtime admits the model. The full Get, bootstrap, and
external-gateway contract is in
[Content capsule distribution](CONTENT_CAPSULE_DISTRIBUTION.md).

## Capability placement

An app composes typed capabilities whose execution and state can have different
placements. Runtime acquires verified capsules for local execution or binds
approved remote services. It checks interfaces, host support, resources and
authority before effects, preserves explicit selections and explains missing
requirements. Package availability, execution grants and state access remain
separate decisions. Capsule code uses the same contract across placements.

A local Browser UI can use a remote Chromium VM Engine, a local Exit and local
durable state. A local Assistant or Builder can use remote inference, a local
sandbox and local durable state. The inference result proposes local actions;
Runtime authorises each tool operation independently. Each advertised combination
needs compatible providers and installed proof. A provider manifest or a model
reply alone does not establish working sandbox support.

The [shared state contract](STORAGE_AND_ACCESS.md#shared-application-state)
defines checkpoints and handoff when execution and durable storage are on
different nodes. [Release acceptance](https://github.com/elastos/elastos-runtime/issues/93) owns placement evidence;
broad placement support is a target, not a claim of hardware qualification.

## Isolation boundary

Runtime admits an executable artifact for a session and binds the instance to
declared resources and capabilities. User-scoped authority also requires a
verified principal. The target gives ordinary instances access to mutable state
through capability-scoped object and WebSpace contracts. The current web-frame
and native-provider boundaries are described above.

Roles, package types, ABI fields, provider declarations, and rejected
combinations belong to [Capsule authoring](CAPSULE_AUTHORING.md).

## Capsule kernel contract

A Component names in its manifest the interfaces it uses to request effects, each
by its own version and digest (`wit_interfaces`). Runtime also runs apps of
ElastOS 2.0.2, which name one whole contract, `elastos:bus@v1`. The common
manifest parser checks the names, and admission checks the imports against them (`elastos/crates/elastos-common/src/manifest.rs:1327`
and `elastos/crates/elastos-server/src/component.rs:190`). The app's worker links
the named interfaces and no other
(`elastos/crates/elastos-compute/src/providers/component/worker.rs:327`).

Bus v1 removal date: **2027-03-31** (`BUS_V1_REMOVAL_DATE` in
`elastos/crates/elastos-common/src/manifest.rs:555`). Until that UTC day, Runtime
admits existing Bus v1 capsules and prints a deprecation notice, and
`elastos init --type wasm` can still scaffold Bus v1. On or after that day,
`elastos init` refuses a Bus v1 scaffold and writes no project. Runtime refuses
`elastos:bus@v1` and says that an app names each interface it uses. See
`elastos/crates/elastos-server/src/init.rs:167,178` and
`elastos/crates/elastos-common/src/manifest.rs:581-589,1316`.

Bus v1 imports the following interfaces and data
(`elastos/wit/elastos-bus-v1.wit:84-95`).

- capability requests
- provider invocation by resource URI and operation
- runtime info
- identity context
- an optional audit request ID in provider responses

The packages an app of today names add a clock, random bytes, a typed screen, the
app's own parts and messages. Both kinds of app export `lifecycle.run`, and an app
of today receives a stream of events in it
(`elastos/wit/packages/core-0.1/package.wit:48`).

Component capsules do not receive gateway routes, host files, browser-only APIs,
IPFS/Kubo APIs, wallet or node RPC, TAP devices, or provider implementation
details through this contract.

Web projections and other substrates use their own narrow Runtime
adapters. They remain under the same authority model but do not inherit the
Component WIT interface.

The Component fixture and authoring template test this contract. Product App
migration requires its own [isolation evidence](https://github.com/elastos/elastos-runtime/issues/173).

Runtime checks an app against the [packages](../elastos/wit/packages) it names, or
against [Bus v1](../elastos/wit/elastos-bus-v1.wit). Exact ABI fields,
SDK behavior, role restrictions, and validation rules belong to
[Capsule authoring](CAPSULE_AUTHORING.md). Home launch grants and browser-host
authority belong to the
[Home shell host contract](HOME_SHELL_HOST_CONTRACT.md).

The target permits a provider to hold DID signing material only when its declared
namespace,
registered identity, and Runtime policy grant that narrow role. The provider
role alone grants nothing. Ordinary capsules instead request typed signing
intents such as `sign_chat_message`; they do not receive arbitrary
`sign(data)` access.

## Authority boundary

Components request effects through typed, capability-secured Bus resources.
Web projections use narrow, capsule-scoped Runtime adapters. Data capsules
carry no execution authority. Provider capsules declare a narrow `provides`
namespace and auditable authority metadata. The target separates operator trust
from user authority. A provider that needs
principal data uses the corresponding capability path. Current native
processes can retain host-account access beyond that declaration.

The Runtime, Bus, and provider ownership rule is normative in
[PRINCIPLES.md](../PRINCIPLES.md). See [Architecture](ARCHITECTURE.md) and the
[peer transport contract](CARRIER.md) for trust and compatibility. Current resource names belong to
[Namespaces](NAMESPACES.md). The authority boundary belongs to
[PRINCIPLES.md](../PRINCIPLES.md), [ESP v0](ESP_V0.md), and the
[Capsule interface contract](CAPSULE_INTERFACE_CONTRACT.md).
