# Bus v1 migration and removal

This is a draft for the ABI owner. Anders sets the removal date, the release,
and the migration window. This file records the placeholders and the behavior
this tree already implements. It does not choose a date.

```text
REMOVAL DATE: <to be set by the ABI owner>
RELEASE: <to be set by the ABI owner>
MIGRATION WINDOW: <to be set>
USER-VISIBLE REFUSAL: <to be set by the ABI owner>
```

`RELEASE` is the last release that admits a Bus v1 component, or the first
release that refuses one. The ABI owner picks which of those two the word
names when the date is set, and writes that choice in place of the
placeholder. Until the placeholders are replaced, this tree admits
`elastos:bus@v1` and `elastos:bus@2.0.0` together, and no scheduled window
is in force.

The manifest schema stays `elastos.capsule/v1` for both contracts. Removal
changes the Bus contract of an executable component. A web projection stays
on `elastos.runtime-projection/v1`. A content capsule stays `type=data` and
has no Bus contract. First-party Home apps are web projections. This removal
applies to a component that declares `elastos:bus@v1`.

Authoring for the replacement contract is
[Write a Bus v2 capsule](CAPSULE_AUTHORING.md#write-a-bus-v2-capsule). The
WIT files are [`elastos/wit/elastos-bus-v1.wit`](../elastos/wit/elastos-bus-v1.wit)
and
[`elastos/wit-bus-v2/elastos-bus-v2.wit`](../elastos/wit-bus-v2/elastos-bus-v2.wit).

## What changes for a v1 capsule

A Bus v1 component today declares:

| Field | Bus v1 | Bus v2 |
| --- | --- | --- |
| `bus_contract` | `elastos:bus@v1` | `elastos:bus@2.0.0` |
| WIT package | `elastos:bus@1.0.0` | `elastos:bus@2.0.0` |
| World | `product-capsule-v1` | `product-capsule-v2` |
| WIT file | `elastos/wit/elastos-bus-v1.wit` | `elastos/wit-bus-v2/elastos-bus-v2.wit` |
| `wit_world_sha256` | SHA-256 of the v1 WIT | SHA-256 of the v2 WIT |
| Guest binding | `wit-bindgen` `0.57.1` | `wit-bindgen` `=0.60.0` with features `macros`, `async`, `realloc` |
| `lifecycle.run` | `run: func() -> result<_, bus-error>` | `run: async func(events: stream<event>) -> result<_, bus-error>` |
| Launch | `elastos run <folder>` or `elastos run --bundle <cid>` after staging | `POST /api/capsules` after manifest signing, manifest key trust, and bundle staging. `elastos run --bundle <cid>` is refused |

The v1 world imports `runtime`, `identity`, `capabilities`, and `providers`.
The v2 world imports those four and `clock`, `random`, `ui`, and
`credentials`, and it exports `lifecycle`. v2 `capabilities.request`,
`providers.invoke`, `clock.sleep-until-ms`, and `ui.present` are async.
v2 `bus-error` adds `conflict`. The guest handles `stop-requested` and
`grant-revoked` on the event stream and stays resident until one arrives.

The WIT surface is broader than the current host behavior. v2
`providers.invoke` implements only bounded `read`, with a grant and no body
stream. Other operations return `Unavailable("providers are not available
in this slice")`; a read with a body returns `Invalid("a read takes no
body")`. General provider invocation and Carrier access off this Home are
not available yet. `random.fill` and `credentials.presented` return empty
lists, and `runtime.info().capsule-cid` is always `None`. See
[Current v2 host behavior](CAPSULE_AUTHORING.md#current-v2-host-behavior).
Runtime owns networking; both guest worlds keep provider routes behind
resource URIs and import no socket interface.

## Migrate a v1 capsule to v2

1. Keep the capsule name, `schema` `elastos.capsule/v1`, `role`, `type`
   `wasm`, `runtime_abi` `elastos.component/v1`, and `execution` `component`.
2. Set `bus_contract` to `elastos:bus@2.0.0`.
3. Replace `wit/elastos-bus-v1.wit` with the bytes of
   `elastos/wit-bus-v2/elastos-bus-v2.wit`. `elastos init --type bus2 <NAME>`
   writes that file and a manifest whose `wit_world_sha256` is the SHA-256
   of those bytes. A hand-edited manifest uses the same digest:
   `shasum -a 256 elastos/wit-bus-v2/elastos-bus-v2.wit`.
4. Point `wit_bindgen` at `=0.60.0` with `default-features` off and features
   `macros`, `async`, and `realloc`. Generate world `product-capsule-v2`.
5. Change `lifecycle.run` to the async resident. The scaffold's guest takes
   `StreamReader<Event>`, calls `ui.present`, and returns on
   `Event::StopRequested` or `Event::GrantRevoked`. Calls the WIT marks
   `async` are `.await`ed. Rewrite the other calls and type paths too:

   | Bus v1 WIT | Bus v2 WIT and required change |
   | --- | --- |
   | `capabilities.request(request: capability-request) -> result<capability-grant, bus-error>` | `capabilities.request(resource: string, actions: list<string>, reason: string) -> result<grant, bus-error>` is async. Pass three positional arguments and await the result; `types.capability-request` is removed and `types.capability-grant` becomes `types.grant`, with the same fields. |
   | `providers.invoke(request: invoke-request) -> result<invoke-response, bus-error>` | `providers.invoke(request: invoke-request, body: option<stream<u8>>) -> result<tuple<invoke-status, stream<u8>, future<result<_, bus-error>>>, bus-error>` is async. Pass the request and optional stream separately, await the result, consume the output stream, and check its completion future. |
   | `types.invoke-request { resource, operation, body: list<u8>, grant }` | The record becomes `{ resource: string, operation: string, grant: option<grant-id>, params: list<u8> }`. Replace the inline `body` field with `params`; the body moves to the separate optional stream argument. The current host accepts only `read`, `body = None`, and JSON `params` containing only `{"max_bytes": N}`. |
   | `types.invoke-response { status, body, audit }` | This record is removed. `types.invoke-status { status: string, audit: option<request-id> }` is the tuple's first element; output bytes and completion are its second and third elements. |
   | `types.runtime-info { abi, runtime-version }` | Move the type path to `runtime.runtime-info`; v2 adds `capsule-cid: option<string>` (currently `None`). |
   | `types.identity-context { principal, capsule, session, device }` | Move the type path to `identity.identity-context`; the fields retain their types. `principal: option<string>` is a Runtime principal ID from the launch grant, or `None`, distinct from a DID. |
   | `types.bytes`, `types.operation`, `types.action` | These aliases are removed; use `list<u8>`, `string`, and `string`. |

   Regenerate the bindings from the v2 WIT. New `clock`, `random`, `ui`,
   `credentials`, `event`, and `credential` definitions are in that file;
   check the host limits above before depending on them.
6. Drop every import outside the v2 list in
   [What the guest may import](CAPSULE_AUTHORING.md#what-the-guest-may-import).
   A component that still imports a `@1.0.0` Bus interface beside a `@2.0.0`
   interface fails with `component mixes Bus v1 and Bus v2 imports`.
7. Rebuild with `scripts/build-component-capsule.sh <capsule-directory>`.
   The script passes `elastos:bus@2.0.0` to the componentize tool. Package
   only `capsule.json` and the `.component.wasm` entrypoint, so sources stay
   out of the CID.
8. Sign `capsule.json` first with
   `elastos sign <folder> --key <manifest-private-key-file>`. The Home must
   load the corresponding public key from top-level `trusted_keys`.
   `[[trusted_publishers]]` alone approves only the bundle signature.
   Then sign the final folder with `elastos sign-bundle <folder>` and stage with
   `elastos stage-bundle <folder> --signature <file>`. The new bytes have a
   new CID. The old CID still names the old bytes.
9. Launch with `POST /api/capsules` and the clean bundle folder as `path`.
   The commands and the JSON body are in
   [Launch the resident](CAPSULE_AUTHORING.md#launch-the-resident).
   Outside development mode, this route verifies the manifest signature
   against `trusted_keys` before checking the staged CID. The scaffold
   creates an unsigned manifest; bundle signing alone leaves it unsigned.
   See [Sign the manifest for folder launch](CAPSULE_AUTHORING.md#sign-the-manifest-for-folder-launch)
   for the signing order and the installed release exception.

A wrong or missing v2 hash fails in `manifest.validate()` with `component
capsules must declare wit_world_sha256="<v2 digest>" for product-capsule-v2`.
An uppercase hash fails with `wit_world_sha256 must use lowercase SHA-256
hex`.

## During the migration window

When the ABI owner replaces `MIGRATION WINDOW`, both contracts stay admitted
for that period. A v1 capsule keeps the launch path it has today:
`elastos run <folder>` and `elastos run --bundle <cid>` after
`elastos stage-bundle`. A v2 capsule uses `POST /api/capsules`. The window
is the time in which a publisher ships the new CID while the previous CID
still starts.

## After removal

The proposed removal behavior is the following; it requires a future code
change. On the removal date, in the release the ABI owner names, Runtime
will refuse a component whose `bus_contract` is `elastos:bus@v1` before it loads the guest.
The refusal belongs in the same admission that today accepts that contract:
manifest validation, component import admission, and the launch commands
below. The staged bytes, the signature file, and the publisher key stay
where they are. The refusal deletes nothing.

The person sees the sentence the ABI owner writes over
`USER-VISIBLE REFUSAL` above. This tree does not contain that sentence yet.
The commands that admit a v1 component today, and that refuse a v2 component
today, are the commands the removal turns around:

| Command | What a v2 capsule prints today | What a v1 capsule does today |
| --- | --- | --- |
| `elastos run <folder>` | `elastos:bus@2.0.0 is a Home resident: start it with POST /api/capsules` | Starts the staged Bus v1 bundle. |
| `elastos run --cid <ipfs-cid>` | The same sentence, after the content provider has materialized a manifest with `bus_contract` `elastos:bus@2.0.0`. | The Bus v1 path in the [command matrix](COMMAND_MATRIX.md). |
| `elastos run --dev-unsigned-component <folder>` | The same sentence. | Starts an unsigned Bus v1 component when `dev_mode = true` on a source or CI Home and `elastos serve` is running. |
| `elastos capsule <name>` | The same sentence. | Launches the named Bus v1 component. |
| `elastos serve` of that capsule | The same sentence, before the guest runs. | Serves the Bus v1 capsule it was given. |
| `elastos run --bundle <cid>` | The manifest-signed bundle from the authoring guide fails earlier with `bundle_manifest_field_refused: signature`. A staged Bus v2 bundle whose manifest has only accepted by-CID keys and passes the preceding admission checks prints `bundle_start_failed: elastos:bus@2.0.0 is a Home resident: start it with POST /api/capsules`. | Starts the staged bundle. The flag is hidden from `elastos run --help`. |

After removal, each of those commands refuses a v1 component with
`USER-VISIBLE REFUSAL` and loads no guest. `POST /api/capsules` on a folder
whose manifest is still `elastos:bus@v1` fails in that same admission.

Today, folder launch checks the manifest signature before the staged CID.
An unsigned new folder fails at that first check. After signature and import
checks pass, a folder with neither an accepted staged CID nor a matching
install record fails with HTTP 400 and `Invalid manifest: Capsule '<name>'
is not installed: its folder walk CID <cid> is not a by-CID bundle this Home
accepted and no install recorded it`. The ABI owner must set the future
refusal order with the removal implementation.

## Recovery

The old bundle remains the bytes of its CID under
`<Home data directory>/capsules/by-cid/<cid>/`, with `<cid>.sig.json` beside
it. Recovery is a new bundle, plus that stored CID for a Runtime that still
admits v1.

1. Keep the v1 folder and its `sign-bundle` file. `stage-bundle` already
   stored those bytes under the old CID.
2. Migrate the guest with the steps above. Sign its manifest, configure
   manifest key trust, then sign and stage the v2 bundle.
   Its CID is new.
3. Launch the v2 resident with `POST /api/capsules` and the clean v2 folder
   as `path`.
4. A Runtime from a release that still admits `elastos:bus@v1` starts the
   stored v1 bytes with `elastos run --bundle <old-cid>`. That command
   fetches nothing and reads the by-CID slot again. The removal release
   refuses that start. The v2 CID is the bundle the removal release
   launches.

A failed migration leaves the old slot in place. A wrong v2 hash, a mixed
import list, or a signature this Home does not trust refuses the new bundle
and leaves the old CID stored.
