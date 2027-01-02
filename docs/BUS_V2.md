# Bus v2 call scope

Capsules use WebSpace file operations and Carrier calls. For messages and
questions, a capsule passes a person handle. Runtime resolves the person,
chooses the route and owns the transport.

The following decisions remain OPEN:

- Whether call audio and live streams are WebSpace files or separate Carrier operations.
- The provider edge-adapter boundary.

Runtime enforces the v2 refusal before provider dispatch. Runtime-internal services retain
their named local owner. New general provider calls, network locators, sockets and routing operations
are outside the agreed capsule scope.

## Versions of the app interface

An app names the packages under `elastos/wit/packages/` that it uses, each by its
own version and SHA-256, in `wit_interfaces` of its manifest
(see [Capsule authoring](CAPSULE_AUTHORING.md#the-interfaces-an-app-names)). Home
gives it exactly those. A change to one package leaves an app that does not name
it as it is.

These files are the source. There is no file for all interfaces beside them: test
versions of ElastOS 3.0 had one, no release did, and an app that names it is
refused with what to do. `python3 scripts/lasting-check.py` names a change that would stop an app of 3.0,
and says where it belongs ([Goods that still work in twenty years](LASTING_GOODS.md)).

### The earlier form

The earlier interfaces used a grant ID and a DID as text. The current
messaging interface uses handles for both. The package names and versions
match, so Home distinguishes the two forms by the SHA-256 in the manifest.
The earlier files are in `elastos/wit/packages-earlier/`. The command
`elastos capsule build` refuses that form and says how to renew the app. An app cannot mix the two forms.

## What an app holds

A right and a person are handles (`elastos:core/handles`). Home gives them out. A
handle is a number into a table of this one run, so an app cannot make one, write
one down, or pass it to another app. No token of Home and no name of a person goes
to the process in which the app runs.

A handle decides nothing by itself. Home looks at its own book at every call:
whether the right is still there, whether it is for this action and this thing,
and whether this run holds it. After a restart an app asks again.

- `grant` names one thing and what may be done with it. `grant-revoked` names a
  right by its `key`, a number that no call takes.
- `person` has a `conversation` and a `name`, see [Messages](#messages). It gives
  no right to reach them.

Every input names the screen that the person had in front of them (`revision`).
Home takes an input for the screen of that moment only. When the app has shown
another one since, the input is not meant for it, and the app library brings it
to `late` instead.

## What the general call reaches

`providers.invoke` takes a right with every call. It reaches the names below and
nothing else, whatever the person allowed. Home refuses the rest before any
service hears of it. A new service gets an interface of its own, and not a line
here. A test compares this list with `is_in_the_general_call` in
`elastos-common`.

| Name | What it is |
| --- | --- |
| `Local`, `Public`, `Users`, `UsersAI`, `WebSpaces` | Files, by the first part of their name |
| `picker` | The one file that the person chose for this app, and a file that came with an answer of Home |
| `launch` | What the app was started for |
| `object`, `model`, `inspect` | Library's objects, the AI models, and what runs in this Home |
| `assistant`, `chat`, `people`, `services`, `system` | What Home answers its own app of this name |
| `elastos://<publisher>/<service>` | A published service of another maker, which the person allowed |

So no name of a network, a chain, a wallet, a key or an identity is reached with
it, and nothing that has an interface: messages, the screen, the app's own parts.

## Files and pictures

An app asks for a file with `file-picker-intent`. Home shows the person's own
files in its own window and the person chooses one or cancels. The choice is the
permission, so nothing else is asked. The app gets `file-picked` with a
grant for that one file, read through `localhost://picker/selection`. It never
gets a name, a folder or a path. The right to read ends when it is revoked, when
the app stops, when the app has been handed 32 newer files, and when the person
who shared the file signs out.

Any other right is asked with `handles.request`. Home's question stands over
the app and in Inbox, and one answer settles both. What Home keeps of an answer,
and when it ends, is decided in `app_answers.rs`; [Capsule
authoring](CAPSULE_AUTHORING.md#asking-for-a-persons-files) says it for authors.
Home never offers to keep an answer about all files, about messages, identity,
money or a service.

One call waits 30 seconds for the person, and then it gives `timeout`: nobody
said no. The question stands. It stays in Inbox until the person answered it,
the app ends, or the app takes it back by dropping a call that waits for it. The
next `request` of the same app for the same place and action, or the next
`people.choose`, takes this question up or gets the answer that came meanwhile,
once. A yes gives what the question says, and it is made at the moment of the
yes. One app has at most 32 open questions. The place for all of this is
`resource_bridge/capability_wait.rs`.

`media-surface` shows one PNG, JPEG or WebP picture of at most 12 KiB per
screen, from a file the app may read and has read. Home refuses a larger one,
so a normal photo does not fit. The picture may measure at most 2048 by 2048
pixels. Home reads that from the file's framing and unpacks nothing. A file
that cannot be read so, that names two sizes, or that moves is refused. The
picture disappears when the right to read the file ends.

`image` shows no picture: Home shows only its text, or the word "Picture" when
it has none. The app still needs the right to read the file. Use
`media-surface` for a picture that a person should see.

## Addressing decision

Runtime resolves the address. A short number is an alias, not a destination.

- A Bus call is addressed to a DID in the general sense: any issuer. Runtime
  checks the DID's shape only (`did:`, a lowercase method, `:`, an id, at most
  240 bytes), never its issuer.
- One built-in carrier resolves the DID through a resolver chosen by the DID method.
- v3 routes `did:key` only. Any other method is refused as unavailable before
  any provider effect.
- With numbers enabled, an Elastos Number is an alias for a DID. The DID
  stays the address.
- A DID-addressed call is a Carrier operation: `elastos:carrier/call`, for one
  question and its answer, and `elastos:messaging/inbox`, for messages.
- Resolving a DID grants no authority. The resolver returns a key, and the
  peer reached is checked against that key before the call proceeds (today's
  check: `Route::endpoint_matches_peer` in
  `elastos/crates/elastos-server/src/carrier_peer_route.rs`).
- Routing addresses never reach the guest. For a message or question,
  an app holds a person as a handle, and Home knows whose it is. Grants
  and audit record the DID.
- Agent ids are not Bus addresses in v3. An agent is reached through its
  Home's DID.

`identity-context.principal-did` is the public identity of the person the app
runs for. An app asks for it like any other right: its manifest lists an ask to
`read` `localhost://people/self/identity`, and the app requests exactly that
name. The field says none until the person allows it in Inbox, again after they
take it back, and always when they have no Profile. It is never this computer's
identity, which is `device`.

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
folder they have. What an app of 2.0.2 saved under this name goes to the app that
the person names: at the app's first `request_capability` for its folder, Home asks
in Inbox whether it gets those files, and answers the app after that. A yes moves
them, a no leaves them, and the app then hears about its own request. A no holds
until the app ends. When nobody answers, the app hears `timeout` and can ask again.
While files cannot be moved, for example until an update is finished, the answer is
`unavailable` and the app asks again later.

`elastos:webspace/files` is the way to these files with types. An app names the
package in `wit_interfaces`, asks for the actions it needs on its folder
(`read`, `write`, `delete`) and hands the grant to each call:

```rust
let note = "localhost://Users/self/.AppData/notes/today.txt".to_string();
// None yet: `is-new`. Somebody else's newer text is never lost.
let revision = files::write(grant, note, text, Condition::IsNew).await?;
// Later, only when it still is what this app saved or read last.
let revision = files::write(grant, note, text, Condition::IsUnchanged(revision)).await?;
```

A save that comes too late answers `conflict` and changes nothing. The app reads
the file again and decides. `list` gives up to 500 names at once and says whether
more come. `remove` takes away one file, never a folder. A file that is not there
is `not-found`; a folder that Home cannot open is an error, never an empty list.
Each call has the rights, limits and records of `core/providers`: the package gives
an app nothing new.

## Questions between two people's apps

`elastos:carrier/call` lets an app ask an app of another person and get its answer
on the same line. Nothing is stored. Each side needs one right, for one service,
which its own person allows in Inbox: `elastos://connections/ask/<service>` or
`elastos://connections/answer/<service>`, each for the action `message`.

The app that answers waits for the next question as long as it is open:

```rust
loop {
    match call::next(may_answer, service).await {
        Ok(question) => {
            let reply = do_it(&question).await; // question.from is the person who asks
            let _ = call::answer(may_answer, service, question.id, reply).await;
        }
        Err(BusError::Timeout(_)) => {} // it was quiet, so ask again
        Err(_) => break,                // something else is wrong
    }
}
```

Home names who asks. It takes a question only from the device that the signed
Profile of an accepted contact authorizes, and it sends one only there. A stranger,
a wrong service and a person whose apps are all closed get the same words. A
question is handed to one app, once, and never again: the app may have done it
already. While Home cannot read who asks, no app has the question. The wait of the
app then ends as a quiet one does, and the next `next` gets it. The app has 20
seconds, counted from the arrival of the question. The app
that asked then hears one of these:

- `done` or `failed`: the other app's own words.
- `unavailable`: nothing was done. Nobody answers there now, or there is no way there.
- `denied`: nothing was done. The app has no right, or the person is no contact.
- `timeout`: nobody knows whether it was done. Ask the other app, or show it as open.

A right that a person takes back ends an open wait at once, and the answer to a
question that is under way does not reach the app any more.

## Messages

An app sends a message to a contact of its person, and hears of those that come
in. It never learns who somebody is or how they are reached.

**A person is chosen, not named.** `people.choose` opens Home's own list of the
contacts, and the person picks one or nobody. An app may call it when it names a
right to messages, or the right to ask an app of a contact (`elastos:carrier`). The app gets a handle with a name to
show and a `conversation`. That is a word of 32 letters and digits, made with a
secret of this person's folder from the app (its publisher and its name) and the
contact. So it is another one in every app, it stays when the app gets a new
version, and it tells nobody whom it means. With `people.again` it gives a new
handle after a restart, while they are a contact. The secret cannot be made a
second time: when the folder comes back from a copy that was made before it, the
words of all apps mean nobody. An app then hears that Home does not know this
conversation any more, and asks with `people.choose` again. A message that came
names its sender by a handle, too. The Home of the recipient says who that is, not the app
that sent it: it takes a message only from the device that the sender's signed
Profile names.

**Three rights, each asked for by itself**, with the action `message`. The app
lends the right to each call. A person is no right to write to them, and the right
to write names nobody.

| Right | For |
| --- | --- |
| `elastos://messaging/inbox/send` | `send` |
| `elastos://messaging/inbox/next_event` | `next-event` and `look-up` |
| `elastos://messaging/inbox/shown` | `shown` |

**A conversation outlives a restart, and a right does not.** So do the messages:
those on their way out and those that wait for the app are on the disk of their
Home.

### What is said about a message, and by what

| Word | When it is said | What it does not promise |
| --- | --- | --- |
| an answer to `send` | This Home has the message on its disk. It takes care of it from here. | That the other Home is on |
| `waiting` | Not delivered yet. Home tries at once, after 15 seconds, then with longer pauses of at most 5 minutes, also after its own restart, and whenever something comes from that person's Home. | When it arrives |
| `delivered` | The recipient's Home said that its disk has the message. It is there after a restart of that Home, and comes to an app once. | That an app took it, or that anybody saw it |
| `shown` | An app of the recipient said that its screen shows the message, that person gave it the right to tell, and they had the app in front of them. | That they read or understood it. Silence says nothing: they may not allow it |
| `failed` | This Home stopped, and why: the person is no contact any more, or the owner took the right to send back. | That it did not arrive. Only the answer may have been lost |
| `expired` | The same after 7 days, and never before Home has tried three times since its last start: a clock can be wrong. | The same |

A proof that a message arrived counts more than that Home gave up, and nothing
takes a proof back. There is no word "read": nobody can know it. An app hears each
change once, as the event `changed`, also after a restart. `look-up` answers at any
time, for the last 512 messages of the app whose end is known and for all that wait,
and only about messages of the same app. About an older one it says that Home does
not know it any more, which is no word about what became of it.

- Messages to one person go one after the other, so none overtakes an earlier one.
- At most 64 messages of a person's apps wait to go out. After that `send` answers
  `busy`, and Home does not have that message.
- When this Home cannot tell whether its disk has the message, `send` answers
  `timeout` with the message ID as its text. The app does not send it again, and
  asks with `look-up`.
- Once the end of a message is known, Home forgets its words and keeps the ID.
- "In front of them" is the window that the person works in, or a panel over it. A
  window that lies open beside that one does not count.
- When a person takes back that an app may send, what waits of that app ends as
  `failed`, also when Home was started again before it could look, and also when
  the sign-in that opened the app has ended meanwhile. What is on its
  way in that moment can arrive, and is `delivered` then. Closing the app ends
  nothing: it has given the message to Home.
- A Home that is too old to know messages from apps refuses them. To the sender
  that is the same as one that is locked, so the message waits.
- An older Home says `read` when an app there is finished with a message. That
  proves `delivered` and nothing more. No word of another Home counts for a
  message that has not gone out yet.

### Receiving

A Home stores a message on its disk before it says `delivered`, and one of that
person's apps with the right to receive takes it. Up to 64 messages wait for each
person, at most 16 of them from one contact, so that one contact cannot take the
room of all others. No message is dropped to make room: the sender's Home hears
that there is none, and goes on trying.

An event that an app gets is lent to it, and no other app gets it. Asking for
the next event says that the app is finished with the last one, so an app does
its work first and then asks again. When no event comes for 25 seconds, the call
answers with the error `timeout`. That is no fault, and the app asks again:

```rust
loop {
    match next_event(&permission).await {
        Ok(event) => show_and_keep(event).await, // finished once next_event() is called again
        Err(MessagingError::Timeout(_)) => {}    // it was quiet, so ask again
        Err(_) => break,                         // something else is wrong
    }
}
```

The app library does this for an app that names its right in `App::messages`.

An app that ends before it asks again leaves its last event as the next one,
with the same message ID. So an app that takes one message and ends gets that
message again when it is opened. The same holds when the whole Home ends before
the app asks again. While Home cannot store that the app is finished, the app
gets no other event: `next-event` answers `timeout` and says so. The same holds
while Home cannot read its messages to apps, or who wrote one: they stay, Home
looks again as long as the app waits, and Inbox tells the person. Closing the
panel of an app does not end it. A person who opens an installed app again gets
the copy that runs, with what it already has. While an open app may not read, its
last event is free for the person's other apps. If none took it, the app goes on
after it when it may read again.

An app attaches only what it may read itself. The recipient gets the reference,
and no file or right comes with it. In an installed Home, apps run in a process
that has no contacts. It passes each call to Home through a private
[door](../elastos/crates/elastos-server/src/api/home_door.rs), where Home checks
the person, the app, the grant and the limits from its own record. An app that
runs in Home's own process goes through the same door. A Runtime that somebody
starts by hand with `elastos serve` has no door. There the grant that comes with
each call decides alone. Messages are
available to apps that a person opens by their bundle, on macOS and Linux.

### Messages in the earlier form

An app of the earlier form names a contact by their DID. Its `send` waits up to
7.5 seconds for the other Home and is not tried again. `unreachable` and `busy`
say that the message did not arrive, `rejected` that the other Home refused it,
and `timeout` that nobody knows. It then hears `delivered` once the recipient's
Home has the message, and `read` once an app there is finished with it, which
does not say that anybody saw it. This Home remembers these events until it
restarts.

## Rights that a person gave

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

## Closed inventory

`elastos/crates/elastos-server/tests/bus_closed_list.rs` reads this table and
compares exact operation sets in both directions. `mapped` rows name the resource
scheme and required capability action; they include operations that are mapped
but not dispatchable, which the resource builder currently refuses. `wit` rows
name each imported interface and function; `types` supplies data types only,
and lifecycle is a guest export.

`agreed` rows name every function of the packages under `elastos/wit/packages/`
that a new app gets; `[method]` marks what can be read from a handle. The `wit`
rows are the earlier form.

The independent [no-TCP/IP tripwire](../elastos/crates/elastos-server/tests/no_tcpip_tripwire.rs)
continues to test source and import admission. A list entry does not prove dispatch
or installed behavior. Existing count and dispatch-gap checks remain useful limits.

Classes: `file` means a WebSpace file operation; `carrier` means an agreed
Carrier-by-DID operation; `internal` names a shipped local host-service owner and
why the service is not a network path. `legacy` records the existing Bus v1 generic
provider compatibility surface in `elastos/wit/elastos-bus-v1.wit` and
`elastos/crates/elastos-server/src/provider_resource.rs`. The leading date
in each legacy reason identifies the inventory checked by `bus_closed_list.rs`.
Each legacy row describes an existing mapping. It does not add a v2 host service.
`refused` records calls that v2 guests cannot use. Every operation on a row has
that row's class and reason. The closed inventory permits zero `open` rows.
Runtime refuses `peer/*` calls from a v2 guest before provider dispatch. Bus v1
retains the peer topic calls. The retired `drm`, `rights`, `key` and `decrypt`
schemes have no mapped operations and stay reserved.

| Layer | Class | Owner / reason | Interface or resource scheme | Action | Operations |
| --- | --- | --- | --- | --- | --- |
| wit | internal | Runtime metadata; returns launch facts, not a transport | elastos:core/runtime@0.1.0 | - | info |
| wit | internal | Identity context; returns caller facts, not a transport | elastos:core/identity@0.1.0 | - | context |
| wit | internal | Capability owner; a right and a person as handles of one run, not a transport | elastos:core/handles@0.1.0 | - | request [method]grant.key [method]grant.resource [method]grant.actions [method]grant.expires-at-ms [method]person.conversation [method]person.name |
| wit | internal | Runtime dispatch; reaches only the closed list above | elastos:core/providers@0.1.0 | - | invoke |
| wit | internal | Clock owner; local time and scheduling, not a transport | elastos:core/clock@0.1.0 | - | now-ms sleep-until-ms |
| wit | internal | Random owner; byte generation, not a transport | elastos:core/random@0.1.0 | - | fill |
| wit | internal | Presentation/UI owner; renders documents, not a transport | elastos:ui/ui@0.2.0 | - | present |
| wit | internal | The larger screen; Home draws the windows and hands over what a person did, not a transport | elastos:ui/screen@0.3.0 | - | present change put-rows next-events open-window name-window close-window focus |
| wit | internal | A long text that Home holds for a window, in parts, not a transport | elastos:ui/texts@0.3.0 | - | read write select marks |
| wit | internal | Pictures of the app for its own windows, in parts, not a transport | elastos:ui/pictures@0.3.0 | - | put forget |
| wit | internal | Files that the person chose or saves, each by a grant or a press, not a transport | elastos:ui/files@0.3.0 | - | read start put cancel |
| wit | internal | A long call of `core/providers`, read in parts and stopped; the same checks, not a transport | elastos:ui/tasks@0.3.0 | - | start read cancel |
| wit | internal | Home's own services by name; each needs a right that the person gave, or the app is Home's own | elastos:ui/home@0.3.0 | - | ask |
| wit | internal | Copy and opening another app, each after a press, and the number on the icon, not a transport | elastos:ui/desk@0.3.0 | - | copy open-app badge |
| wit | internal | Moving pictures and sound of a window, not a transport | elastos:ui/media@0.3.0 | - | show play |
| wit | internal | The desktop, drawn by a view of Home alone, not a transport | elastos:home-view/desk@0.1.0 | - | show |
| wit | internal | Module loader; inputs returns the app's admitted bytes and instantiate runs one part the app's signature names, both local, not a transport | elastos:modules/modules@0.1.0 | - | inputs instantiate |
| wit | internal | Home signs that the person of a paid app holds its item; the app names only its challenge, not a transport | elastos:access/proof@0.1.0 | - | holder check |
| wit | internal | Files by name; each call goes through the same checks as `invoke`, not a transport | elastos:webspace/files@0.1.0 | - | read write list remove |
| wit | carrier | One question to an app of an accepted contact; both people as handles | elastos:carrier/call@0.1.0 | - | ask next answer |
| wit | carrier | Home's list of contacts; gives a person as a handle and no address | elastos:messaging/people@0.1.0 | - | choose again |
| wit | carrier | Messaging service for a person | elastos:messaging/inbox@0.1.0 | - | send look-up next-event shown |
| mapped | carrier | Messaging service for a person; the Runtime names the sender and picks the verified device | messaging | Message | send next_event look_up shown |
| mapped | carrier | One question to an app of an accepted contact, or its answer; Home names who asks and picks the verified device | connections | Message | ask next answer |
| mapped | internal | Local Assistant bridge reads the caller's workspace. The generic provider builder refuses this operation. | assistant | Read | get |
| mapped | internal | Local Assistant bridge saves the caller's workspace. The generic provider builder refuses this operation. | assistant | Write | put |
| mapped | internal | Home answers its own People app with the person's contacts and requests. The generic provider builder refuses this operation. | people | Read | summary |
| mapped | internal | Home changes the person's name, contacts and requests, for its own People app, says who an ID belongs to before a request goes out, and takes a contact's new key once the person has compared its digits. The generic provider builder refuses this operation. | people | Write | profile public refresh request look add remove unblock confirm |
| mapped | internal | Home answers its own Chat app with the person's conversations and their files. The generic provider builder refuses this operation. | chat | Read | news rows person_id file_look file_read shared_look access unsent find place |
| mapped | internal | Home sends messages and files, keeps what the person wrote and set for a talk, and changes who is in a room, for its own Chat app. The generic provider builder refuses this operation. | chat | Write | send add_contact show_me file_start file_part file_send file_post shared_get web_door access_change access_link refuse_guest remove_guest cancel_invite keep_text mark_unread delete_message quiet_hours friend_file file_keep |
| mapped | internal | Home answers its own Sharing app with what the person shares. The generic provider builder refuses this operation. | services | Read | list |
| mapped | internal | Home changes what the person shares, for its own Sharing app. The generic provider builder refuses this operation. | services | Write | change |
| mapped | internal | Home answers its own System app with how it is set up. The generic provider builder refuses this operation. | system | Read | look |
| mapped | internal | Home changes how it is set up, for its own System app. The generic provider builder refuses this operation. | system | Write | change |
| mapped | file | WebSpace owner; named file access | webspace | Read | read list stat exists resolve |
| mapped | file | WebSpace owner; named file changes | webspace | Write | write mkdir |
| mapped | file | WebSpace owner; named file removal | webspace | Delete | delete |
| mapped | legacy | 2026-12-03 v1 compatibility; provider liveness | webspace | Read | ping |
| mapped | legacy | 2026-12-03 v1 compatibility; Localhost owner; v2 reads use the rooted file gate | localhost | Read | read list stat exists resolve ping |
| mapped | legacy | 2026-12-03 v1 compatibility; Localhost owner; v2 writes only to the signed-in person's own sealed folder | localhost | Write | write mkdir |
| mapped | legacy | 2026-12-03 v1 compatibility; Localhost owner; v2 supports read only | localhost | Delete | delete |
| mapped | legacy | 2026-12-03 v1 compatibility; launch file bridge | launch | Read | read digest |
| mapped | legacy | 2026-12-03 v1 compatibility; launch file bridge | launch | Write | write |
| mapped | internal | Saved games of the person who opened a viewer of games; Home names the folder, the app names the checksum of the game | launch | Read | load |
| mapped | internal | Saved games of the person who opened a viewer of games; a save names the version it goes over | launch | Write | keep |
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

The list is empty. The table above includes `elastos:carrier/call`.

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
