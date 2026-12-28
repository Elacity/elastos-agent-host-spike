# Bus v2 call scope

Capsules use WebSpace file operations and Carrier operations addressed by DID.
Runtime owns transport and routing. Capsules have no TCP/IP or routing interface.
This scope follows Rong Chen's reply relayed on 19 November 2026, including his
WASM clarification, in `RONG-REPLY-2026-11-19.md` (private design source:
`designs/tiny-os/RONG-REPLY-2026-11-19.md`). He describes file reads and writes as
the app model, and Carrier as the telephone API model with DIDs: messages,
notifications, voice calls and file requests. The examples define categories,
not permission to add unnamed operations.

The following decisions remain OPEN:

- Whether call audio and live streams are WebSpace files or separate Carrier operations.
- The provider edge-adapter boundary.

A decision comes before implementation. Each newly required host operation gets
its own later slice under about 180 changed lines after that decision. Runtime
enforces the v2 refusal before provider dispatch. Runtime-internal services retain
their named local owner. New general provider calls, network locators, sockets and routing operations
are outside the agreed capsule scope.

## Versions of the app interface

An app names the packages under `elastos/wit/packages/` that it uses, each by its
own version and SHA-256, in `wit_interfaces` of its manifest
(see [Capsule authoring](CAPSULE_AUTHORING.md#the-interfaces-an-app-names)). Home
gives it exactly those. A change to one package leaves an app that does not name
it as it is.

`elastos/wit-bus-v2/elastos-bus-v2.wit` is the source; the packages say the same.
An app can still name that whole file by one SHA-256 (`wit_world_sha256`), and
then every change to it means that the app is built again. The files may change
until ElastOS 3.0 is released. After that release they are frozen: a change gets
a new version beside them.

## Files and pictures

An app asks for a file with `file-picker-intent`. Home shows the person's own
files and the person chooses one or cancels. The app gets `file-picked` with a
grant for that one file, read through `localhost://picker/selection`. It never
gets a name, a folder or a path. The right to read ends when it is revoked, when
the app stops, when the app has been handed 32 newer files, and when the person
who shared the file signs out.

`media-surface` shows one PNG, JPEG or WebP picture of at most 12 KiB per
screen, from a file the app may read and has read. Home refuses a larger one,
so a normal photo does not fit. The picture may measure at most 2048 by 2048
pixels. Home reads that from the file's framing and unpacks nothing. A file
that cannot be read so, that names two sizes, or that moves is refused. The
picture disappears when the right to read the file ends.

`image` shows no picture: Home shows only its text, or the word "Picture" when
it has none. The app still needs the right to read the file. Use
`media-surface` for a picture that a person should see.

## Addressing decision (8 December 2026)

Sash and the CTO decided on 8 December 2026 how a Bus call is addressed.
This closes the two former OPEN items on short numbers and on typed DID invoke.

- A Bus call is addressed to a DID in the general sense: any issuer. Runtime
  checks the DID's shape only (`did:`, a lowercase method, `:`, an id, at most
  240 bytes), never its issuer.
- One built-in carrier resolves the DID through a resolver chosen by the DID method.
- v3 routes `did:key` only. Any other method is refused as unavailable before
  any provider effect.
- The Elastos Number is a later alias layer: a number resolves to a DID, and the
  DID stays the address.
- A DID-addressed call is a Carrier operation: the planned `carrier` / `call`
  below. `providers.invoke` stays for WebSpace files.
- Resolving a DID grants no authority. The resolver returns a key, and the
  peer reached is checked against that key before the call proceeds (today's
  check: `Route::endpoint_matches_peer` in
  `elastos/crates/elastos-server/src/carrier_peer_route.rs`).
- Routing addresses never reach the guest.
  The capsule keeps the DID; grants and audit record it.
- Agent ids are not Bus addresses in v3. An agent is reached through its
  Home's DID.

`identity-context.principal-did` is the public identity of the person the app
runs for. An app asks for it like any other right: its manifest lists an ask to
`read` `localhost://people/self/identity`, and the app requests exactly that
name. The field says none until the person allows it in Inbox, again after they
take it back, and always when they have no Profile. It is never this computer's
identity, which is `device`. The other WIT details (`type did = string` and the
refusing stubs for P2-8 and P2-12) are decided in the later slices P3-d and P3-f.

In Assistant and in Library an app acts for the person it runs for. A request
for `localhost://assistant/…` or `localhost://object/…` is shown to that person,
guest or administrator, and to nobody else.

An installed app runs in a Runtime of its own, which reaches neither Library nor
the AI models of this Home. Its request for `localhost://object/…` or
`localhost://model/…` is refused at once with `denied`, and nobody is asked.

## An app's own folder

Each publisher's app has its own folder for a person's saved data. An app writes
`localhost://Users/self/.AppData/<its name>/…` in its manifest and in its calls,
and Home leads that to the folder of this publisher and this exact name. The
folder stays when the app is removed, and installing the app again finds it.
Another place under `.AppData` is refused, at install and at every call, and
Library opens no app's folder. An app's name may hold letters, digits, dots,
dashes and underscores, up to 64 characters.

This applies to apps from a signed bundle. Programs of the release keep the
folder they have. An app that a developer installed before this rule starts with
an empty folder: its old data stays on disk under the old name and is not found
again.

## Closed inventory

`elastos/crates/elastos-server/tests/bus_closed_list.rs` reads this table and
compares exact operation sets in both directions. `mapped` rows name the resource
scheme and required capability action; they include operations that are mapped
but not dispatchable, which the resource builder currently refuses. `wit` rows
name each imported interface and function; `types` supplies data types only,
and lifecycle is a guest export.

The table uses the full interface ID for the separate `elastos:messaging@0.1.0`
package. An app gets it only by pinning it in `wit_interfaces`; the Bus v2
contract does not bring it. Its `types` interface supplies data only. The contract lets apps send
WebSpace references to a person and await inbox events. The `received` event
contains the message ID, sender, body and list of WebSpace references, in that
order. Runtime owns device selection.

The Runtime names the sender: the person the app was launched for. It sends only
to an accepted contact, at the one device that contact's signed Profile
authorizes, and the receiving Home applies the same rule to the sender. Anything
else is `rejected`. When the recipient's Home gives no answer in time, nobody knows
whether the message arrived. `send` then answers `timeout` with the message ID as
its text, and a later `delivered` or `read` event with that ID says that it did. An
app should show such a message as unconfirmed, not as failed. Home waits 30
seconds for a late answer. After that, a message that did arrive is confirmed when
one of the recipient's apps is finished with it: `read` then brings `delivered`
with it, also hours later. The sender's Home keeps the last 256 events for a
person's apps until it restarts. A message that was read makes two of them, so
this is enough for about 128 messages. A message that never arrived
stays unconfirmed, and Home does not send it again. `unreachable` means
that nothing was sent. A recipient's Home that is too old to know messages from
apps answers `rejected`. A Home queues up to 64 messages per person in memory, and one
of that person's apps holding a `next_event` grant takes each one; a restart
of Home drops them.

An event that an app gets is lent to it, and no other app gets it. Asking for
the next event says that the app is finished with the last one, so an app does
its work first and then asks again. When no event comes for 25 seconds, the call
answers with the error `timeout`. That is no fault, and the app asks again:

```rust
loop {
    match next_event().await {
        Ok(event) => show_and_keep(event).await, // finished once next_event() is called again
        Err(MessagingError::Timeout(_)) => {}    // it was quiet, so ask again
        Err(_) => break,                         // something else is wrong
    }
}
```

An app that ends before it asks again leaves its last event as the next one,
with the same message ID. So an app that takes one message and ends gets that
message again when it is opened, and the sender does not hear `read`. Closing the
panel of an app does not end it. A person who opens an installed app again gets
the copy that runs, with what it already has. While an open app may not read, its
last event is free for the person's other apps. If none took it, the app goes on
after it when it may read again.

The app that sent a message, and no other app, gets a `delivered` event
once the recipient's Home holds the message, and a `read` event once one of the
recipient's apps is finished with it. `read` does not mean that the person saw the message,
and no screen may say so because of it. The app needs its own `next_event` grant
for both. When it was closed in between, it gets them after it is opened again. A `read` event is believed only from the recipient's verified device.
It is sent once: it is lost when the sender's Home cannot be reached at that
moment.

An app attaches only what it may read itself. The recipient gets the reference,
and no file or right comes with it. In an installed Home, apps run in a process
that has no contacts. It passes the two calls to Home through a private
[door](../elastos/crates/elastos-server/src/api/home_door.rs), where Home checks
the person, the app, the grant and the limits from its own record. Messages are
available to apps that a person opens by their bundle, on macOS and Linux.

A person sees in System, under Security, what each running app was allowed, and
takes back one right there. The app and its other rights stay. From that moment
the app is refused, in every window and in every copy that the person has open:
the next call is refused, and an open wait ends. The app has to ask again in
Inbox, and the card there says that the right was taken back. When another right
that the app keeps gives all or a part of it, System names that right, and the
card says nothing while all of it is still allowed. When Home cannot
finish this, System goes on showing the right as unfinished, and the person can
try again. Whoever gave a right takes it back; what belongs to the Home can be
taken back by every administrator. Rights also end with the app, a Home lock or
the last of the sign-ins that opened the app, and not when its window closes. The
card in Inbox says so.

The independent [no-TCP/IP tripwire](../elastos/crates/elastos-server/tests/no_tcpip_tripwire.rs)
continues to test source and import admission. A list entry does not prove dispatch
or installed behavior. Existing count and dispatch-gap checks remain useful limits.

Classes: `file` means a WebSpace file operation; `carrier` means an agreed
Carrier-by-DID operation; `internal` names a shipped local host-service owner and
why the service is not a network path. `legacy` records the existing Bus v1 generic
provider compatibility surface as inventoried on **3 December 2026**, via
`elastos/wit/elastos-bus-v1.wit` providers.invoke and
`elastos/crates/elastos-server/src/provider_resource.rs`. The generic mapping is
shared with v2; these exceptions are a frozen compatibility inventory, rather
than approval of each provider as a new v2 host service. This date records the
inventory, rather than an agreed removal date. Legacy entries preserve existing
calls while their migration/removal decision remains separate from v2 scope.
`refused` records calls that v2 guests cannot use. Every operation on a row has
that row's class and reason; the closed inventory permits zero `open` rows.
Runtime refuses every `peer/*` call from a v2 guest with typed `Unavailable`:
"Carrier-by-DID is not yet available", before provider or network work. This
refusal stays until the Carrier-by-DID mapping lands. The dated v1 compatibility
surface keeps its existing behavior, including peer topic calls.
Upstream v2.0.2 retired the `drm`, `rights`, `key` and `decrypt` schemes: they
have no mapped operations and stay reserved names that a capsule cannot claim.

| Layer | Class | Owner / reason | Interface or resource scheme | Action | Operations |
| --- | --- | --- | --- | --- | --- |
| wit | internal | Runtime metadata; returns launch facts, not a transport | runtime | - | info |
| wit | internal | Identity context; returns caller facts, not a transport | identity | - | context |
| wit | internal | Capability owner; grants authority locally, not a transport | capabilities | - | request |
| wit | internal | Runtime dispatch; invoke applies the v2 read and refusal gates | providers | - | invoke |
| wit | internal | Clock owner; local time and scheduling, not a transport | clock | - | now-ms sleep-until-ms |
| wit | internal | Random owner; byte generation, not a transport | random | - | fill |
| wit | internal | Presentation/UI owner; renders documents, not a transport | ui | - | present |
| wit | internal | Module loader; inputs returns the app's admitted bytes and instantiate runs one part the app's signature names, both local, not a transport | modules | - | inputs instantiate |
| wit | carrier | Messaging service for a person | elastos:messaging/inbox@0.1.0 | - | send next-event |
| mapped | carrier | Messaging service for a person; the Runtime names the sender and picks the verified device | messaging | Message | send next_event |
| mapped | internal | Local Assistant bridge reads the caller's workspace. The generic provider builder refuses this operation. | assistant | Read | get |
| mapped | internal | Local Assistant bridge saves the caller's workspace. The generic provider builder refuses this operation. | assistant | Write | put |
| mapped | internal | Home answers its own People app with the person's contacts and requests. The generic provider builder refuses this operation. | people | Read | summary |
| mapped | internal | Home changes the person's name, contacts and requests, for its own People app, and says who an ID belongs to before a request goes out. The generic provider builder refuses this operation. | people | Write | profile public refresh request look add remove |
| mapped | internal | Home answers its own Sharing app with what the person shares. The generic provider builder refuses this operation. | services | Read | list |
| mapped | internal | Home changes what the person shares, for its own Sharing app. The generic provider builder refuses this operation. | services | Write | change |
| mapped | file | WebSpace owner; named file access | webspace | Read | read list stat exists resolve |
| mapped | file | WebSpace owner; named file changes | webspace | Write | write mkdir |
| mapped | file | WebSpace owner; named file removal | webspace | Delete | delete |
| mapped | legacy | 2026-12-03 v1 compatibility; provider liveness | webspace | Read | ping |
| mapped | legacy | 2026-12-03 v1 compatibility; Localhost owner; v2 reads use the rooted file gate | localhost | Read | read list stat exists resolve ping |
| mapped | legacy | 2026-12-03 v1 compatibility; Localhost owner; v2 writes only to the signed-in person's own sealed folder | localhost | Write | write mkdir |
| mapped | legacy | 2026-12-03 v1 compatibility; Localhost owner; v2 supports read only | localhost | Delete | delete |
| mapped | legacy | 2026-12-03 v1 compatibility; launch file bridge | launch | Read | read digest |
| mapped | legacy | 2026-12-03 v1 compatibility; launch file bridge | launch | Write | write |
| mapped | legacy | 2026-12-03 v1 compatibility; availability provider | availability | Read | status |
| mapped | legacy | 2026-12-03 v1 compatibility; availability provider | availability | Write | ensure |
| mapped | legacy | 2026-12-03 v1 compatibility; block graph provider | block-graph | Read | status export_graph |
| mapped | legacy | 2026-12-03 v1 compatibility; block graph provider | block-graph | Write | import_graph |
| mapped | legacy | 2026-12-03 v1 compatibility; chain provider | chain | Read | networks status block_number sync_health balance transaction receipt proof erc1271_is_valid_signature contract_call estimate_gas transaction_count gas_price fee_history code logs |
| mapped | legacy | 2026-12-03 v1 compatibility; chain provider | chain | Write | prepare_transaction |
| mapped | legacy | 2026-12-03 v1 compatibility; chain provider | chain | Admin | broadcast_transaction node_lifecycle |
| mapped | legacy | 2026-12-03 v1 compatibility; content provider | content | Read | status fetch |
| mapped | legacy | 2026-12-03 v1 compatibility; content provider | content | Write | publish ensure repair unpublish |
| mapped | legacy | 2026-12-03 v1 compatibility; Runtime Net owns network locators | net | Read | status resolve |
| mapped | legacy | 2026-12-03 v1 compatibility; Runtime Net owns network transport | net | Write | connect stream http |
| mapped | legacy | 2026-12-03 v1 compatibility; Runtime Exit owns exit selection | exit | Read | status discover_remote_carrier_exits quote |
| mapped | legacy | 2026-12-03 v1 compatibility; Runtime Exit owns exit transport | exit | Write | open_stream close_stream http_fetch |
| mapped | legacy | 2026-12-03 v1 compatibility; Browser engine provider | browser-engine | Read | status readiness page_status diagnostics inspect |
| mapped | legacy | 2026-12-03 v1 compatibility; Browser engine provider | browser-engine | Write | launch attach_stream input webrtc_signal |
| mapped | legacy | 2026-12-03 v1 compatibility; Browser engine provider | browser-engine | Delete | close_page |
| mapped | legacy | 2026-12-03 v1 compatibility; wallet provider | wallet | Read | status |
| mapped | legacy | 2026-12-03 v1 compatibility; DID/model provider, not Carrier DID messaging | did | Execute | chat_completions list_backends ping status health list_models get_did resolve sign_chat_message verify verify_did_recovery get_nickname set_nickname get_persona_did |
| mapped | legacy | 2026-12-03 v1 compatibility; IPFS provider owns content transport | ipfs | Read | cat get_bytes ls health status |
| mapped | legacy | 2026-12-03 v1 compatibility; IPFS provider owns content transport | ipfs | Write | cat_to_path download_directory add_bytes add_path add_directory pin ensure_started |
| mapped | legacy | 2026-12-03 v1 compatibility; IPFS provider | ipfs | Delete | unpin |
| mapped | legacy | 2026-12-03 v1 compatibility; model provider | model | Read | offers_list runs_get runs_events |
| mapped | legacy | 2026-12-03 v1 compatibility; model provider | model | Execute | runs_create runs_cancel |
| mapped | legacy | 2026-12-03 v1 compatibility; object provider | object | Read | roots list stat read download status events list_runtime_custody open_viewer read_viewer close_viewer archive_entries archive_preview_entry |
| mapped | legacy | 2026-12-03 v1 compatibility; object provider | object | Write | import_runtime_custody write mkdir rename move copy trash restore publish unpublish repair share buy buy_offer download_owned_copy archive_extract_entries |
| mapped | legacy | 2026-12-03 v1 compatibility; object provider | object | Delete | delete_permanently empty_trash |
| mapped | legacy | 2026-12-03 v1 compatibility; Drive adapter owner; provider edge-adapter decision stays separate | operator-drive-adapter | Read | status metadata_index read_bytes |
| mapped | legacy | 2026-12-03 v1 compatibility; Drive adapter owner; provider edge-adapter decision stays separate | operator-drive-adapter | Write | write_bytes |
| mapped | refused | Carrier owner; Carrier-by-DID is not yet available to v2 guests; v1 keeps its dated compatibility behavior | peer | Message | init get_node_id list_peers list_topics list_topic_peers gossip_join gossip_join_peers gossip_leave gossip_send gossip_recv |
| mapped | legacy | 2026-12-03 v1 compatibility; Runtime tunnel lifecycle | tunnel | Admin | start stop status ping |
| mapped | legacy | 2026-12-03 v1 compatibility; inspector provider | inspect | Read | capsules capsule self plan |
| mapped | legacy | 2026-12-03 v1 compatibility; inspector provider | inspect | Write | submit_agent_plan revoke |

## Planned operations

Planned operations are decided but not shipped. They are not closed-inventory
rows: neither the WIT nor the resource map carries them yet, and
`bus_closed_list.rs` fails if one ships while still listed here. When one
ships, it moves into the table above.

- `carrier` / `call` (class `carrier`, decided 2026-12-08): call a service on
  the peer named by a DID through the one built-in carrier, as
  `call(to: did, service, operation, grant, params, body)`, answered in the same
  shape as `providers.invoke`. Until it ships, v2 guests keep the `peer/*`
  refusal above.

## Publisher addresses that Home may ask

When a publisher's stored ticket stops working, Home can ask the publisher's
web address for a new one. It asks only an address that is on two lists.

- The owner's list, in System > Models > Web access. A new Home has none, so
  it asks nobody. The owner changes the list there, or with Allow in
  Marketplace, and confirms with a passkey.
- Home's signed list, `carrier/web-gateway-policy.sig.json`. Home writes and
  signs it when the owner allows an address of a trusted publisher. Do not edit
  it: Home does not use a changed list, and Carrier does not start with one.
  It holds up to 16 addresses.

An address that is not on both lists is never contacted. Reads from that
publisher wait and can be tried again, and Inbox names the address. Removing it
in System also ends a request that is open. An older `[carrier.web_gateway]`
section in `config.toml` allows nothing; Home says so in its log.
