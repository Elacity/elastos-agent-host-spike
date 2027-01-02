# People, Contacts, and Conversations

People, Chat and Inbox present typed Runtime resources. Runtime owns the
principal-scoped signed Profile, contacts, conversations, collaboration workers,
routing, lifecycle and audit. The apps receive product facts and opaque
selectors rather than Carrier peers, routes or provider topology.

A configured shared conversation is a bounded group, not a global room or a
template for every group. A signed network profile selects the network;
missing configuration selects isolation. The seed and profile signer own
bootstrap configuration, while Profile and Runtime checks own person, contact
and message authority.

Current implementation and installed acceptance are recorded in
[GitHub issues](https://github.com/elastos/elastos-runtime/issues), with current J6 work;
later collaboration work belongs in [deferred work](DEFERRED_WORK.md).

## Goal

Make it easy for people using ElastOS to find each other, approve trust, and
chat/share objects without exposing runtime DIDs, provider names, or transport
details in the main UI.

The first useful product outcome is simple:

- I can choose a display name for my Profile.
- I can choose whether other people can find this Home.
- I can send or accept a contact request.
- I can open Chat and see conversations, not runtime plumbing.
- I can share a document/object into a conversation and open it in ElastOS.

## Core Decision

Do not create separate `contacts`, `profile`, and `conversations` WASM capsules
yet. That is likely correct later, but it is too much surface area before the
object model and UX are proven.

For the near term:

- `Profile` is the People app's Profile page backed by Runtime-owned
  ProfileAuthority.
- `People` is a Home section backed by contact objects.
- `Conversations` is a Chat Room module/view backed by conversation objects.
- `Inbox` remains the approval surface for contact, conversation, and
  capability requests.

Split these into separate capsules only after the user-visible flow is stable
and the provider/object contracts are small enough to review.

## Ontology

Use these concepts consistently:

- `Principal`: the local authority subject unlocked by a passkey.
- `ProfileAuthority`: one protected principal-root bundle containing the
  profile signing secret and the current signed public Profile document. It
  must use protected-only storage and reject an unprotected principal root.
- `Profile`: the signed public identity document. It contains `profile_did`,
  display name, optional handle, monotonic revision, previous-profile hash,
  update time, and the currently authorized delivery device bindings.
- `Device DID`: a routing and signing identity for one Runtime device. It is
  not the human contact identity.
- `Identity key`: the key that signs the Profile. The Profile DID is the name of
  the first one. After an exchange the Profile carries a signed step for each
  exchange, and the last step names the key that signs now
  (`identity_renewal.rs`, [A stolen identity key](../SECURITY.md#a-stolen-identity-key)).
- `DeviceBinding`: an authorization inside the signed Profile document that
  links one current device DID to that Profile DID. A Profile authorizes
  exactly one device: the wire format carries a list, but the product path
  always writes the current local device, so update delivery covers renaming
  and carrying a data root (or recovering) to another machine — never a
  second concurrent device.
- `DiscoveryAdvertisement`: a short-lived signed publication of the current
  signed Profile document while discovery is on and this Home is online.
- `ContactRequest`: an Inbox-reviewed request addressed to a Profile DID. A
  request sent from Public's `Public now` list is instead bound to one
  exact signed discovery advertisement, so a Home on 0.8.0-alpha.25 can still
  receive it.
- `Contact`: a mutual relationship derived from a verified request plus the
  exact signed acceptance receipt.
- `Conversation`: a direct, group, or public thread between profile identities.
- `Message`: a signed object in a conversation.
- `Attachment`: a byte-backed Chat attachment or object handle shared into a
  shared conversation. Photos and files in a direct conversation go from Home to
  Home ([Chat between friends](#chat-between-friends)).

Passkey, Principal, Profile DID, and Device DID are separate on purpose:

- passkey = local authorization proof;
- principal = local authority subject;
- Profile DID = stable contact/conversation identity;
- device DID = transport/signing endpoint.

Runtime/device DIDs are allowed as internal transport/signing material, but
they are not the product identity shown to users.

For this candidate, a Profile has one locally managed delivery endpoint. The
document can represent more bindings, but multi-device profile lifecycle and
sync are later work; normal UI shows neither device labels nor device DIDs.

## UX Model

The People app opens on the contacts and leads from there to Add, Profile and
Public. Public is the word people read; code, APIs and schemas keep the name
Discovery. The app runs as a component and asks Home for what it shows
(`capsules/_next/people/README.md`).

### People / Profile

User-facing actions:

- Edit my name.
- Show `Your ID` and copy it, so people can add you.

Copy rules:

- Say "device", "profile", "people", "conversation".
- Do not say "runtime DID" in ordinary UI.
- Call a Profile DID an ID, and show it only where a person copies or pastes
  it: `Your ID` on Profile, the field for an invite, and `Copy ID` on a Chat
  profile card. Device DIDs stay hidden.

### People / People

User-facing actions:

- See contacts and requests you sent; requests to you point to Inbox.
- Invite someone. People opens with this when you have no contacts. The invite
  is a short message with your ID in it. Home's page shows the ID as a picture
  to scan and copies the message; a phone sends it with its own sheet. A Home
  that reaches no other Home offers no invite, and People opens with your
  contacts and says so. Without a Profile, People asks for the Profile first
  and promises no invite.
- Add someone by the invite or the ID they shared, with or without Public: by
  pasting it, or on a phone with the camera. Home reads the picture on this
  device. An ID that is typed or pasted, that a link hands over, or that the
  camera read is shown first with who it belongs to, and sent only on a press.
  See [Before a request goes out](#before-a-request-goes-out).
- Start chat.
- Remove contact.
- Block somebody, see who is blocked, and end it.

### People / Public

User-facing actions:

- Turn Public on or off.
- See the bounded list of people who are public now, and send one a contact
  request.

Discovery must be opt-in, bounded, and honest:

- off by default;
- advertisements renew only while the user has turned Public on and this
  Home is online; after a disconnect or failed withdrawal, the last
  advertisement can remain visible for at most its existing TTL;
- `Public now` is bounded and never implies a global roster or directory;
- turning Discovery off stops new advertisement refresh and withdraws the
  current advertisement when transport is available.

### Inbox

Inbox owns approval:

- `Alice wants to add you`.
- `Alice invited you to a conversation`.

Each request needs its two answers in plain words (`Add Alice`, `Not now`) and
enough context to decide. A contact request can be answered in Home's notice
too: Inbox's own page stands there. Do
not ask for broad permission before the user initiates or receives a concrete
request.

### Chat / Conversations

Chat should show conversations:

- `Global` later, if/when public global chat is intentionally added.
- Direct conversations with contacts.
- Group conversations.
- The current managed/shared room can remain as the first group-conversation
  implementation, but the UI should present participants, not owners/admins.

Near-term UI copy should avoid defaulting to "owner/admin/member" unless the
user opens advanced room controls. The normal participant list should show
signed Profile names only, for example `Alex`; device labels and DIDs remain
routing or diagnostic detail.

### Chat as an app that runs apart

`capsules/chat-room/app` is Chat as a Component with the larger screen,
`elastos:ui@0.3`. It has one right, `localhost://chat/app/*`, that only the Chat
of Home's own release gets, for the person who opened it. Its calls go through
the private door between Home's two processes (`api/home_door.rs`) and are
answered by the functions that the page's routes use
(`api/gateway_chat_app.rs`). No answer holds a session, a token or a place on
the computer. Home gives a public ID only when a person asks to copy it.
Release and source installations use the Chat component. Guests use the
separate page described below.

### Guests by link

A Home without Community has one room of its own. People without a Home can come
into it by its link, on a page of their own (`capsules/chat-room/app/guest`):

- An admin of the Home opens the door in Chat, under Access. It is closed until
  then, and a Home with Community has none.
- The front door lets in only the calls of that page: ask to join, hear the
  answer, and with the session of a guest who was let in read, write, send a
  file, fetch a file and leave. They come from this gateway's own origin and
  carry no Home session.
- An owner says yes in Inbox, with the passkey. At most 32 requests wait at once,
  each for ten minutes.
- Removing a guest or closing the door ends it at the next call. When the door
  opens again, everybody asks again.
- The room takes in everybody with an account on this Home, also after the owner
  opened the door, but nobody whom the owner removed. When the account of the
  owner is removed, Home stands for nobody in the room: its members stay, and
  nobody new comes in.
- The door is open for the guests of whoever opened it: a member who may have
  guests and whose account is on this Home. When they go, the door is closed and
  their guests are out, also while the owner is here. Whoever wants guests then
  opens a door of their own.
- A door whose file cannot be read is closed. Nobody asks there, and whoever
  opens it again starts without the guests and questions from before.

## UI Patterns

### Profile Card

Use one compact card everywhere:

- avatar/color mark
- display name
- short handle or profile proof badge when available
- relationship state: `You`, `Contact`, `Requested`, or `Pending`
- primary action: `Message`, `Add contact`, or `Remove`

Do not show raw DID text on the card. `Copy ID` copies the person's Profile
DID; the card itself carries only an opaque reference.

### Public Page

Public should feel simple and intentional:

- one status line, with `Turn On` or `Turn Off` and `Refresh`
- bounded `Public now` list, shown only while you are public
- person rows in a simple list
- empty state: `No one else is public right now.`

The panel should never imply background permanent visibility, a universal
directory, or unique global names.

### Inbox Request Card

Every request card should answer:

- who is asking
- what they want
- what accepting allows
- what data will be shared

Example:

`Alice wants to add you. Then you can write to each other. They chose this name
themselves.`

Actions: `Not now`, `Add Alice`.

People may show that requests are waiting in Inbox, but it should not become a
second approval surface.

### Chat Conversation Layout

Keep Chat familiar:

- left rail: conversations, people first by their newest message with its first
  line and time, and the open room (Community) last
- Chat starts with that list and opens no conversation by itself. A narrow
  window shows the list or one conversation, with a way back
- main pane: messages and attachments
- Community asks at its own door how it may show you: `Join` or `Just look`.
  System > Security has all four choices
- right/details pane: participants, shared objects, conversation settings

Use conversation names and readable participants. Keep advanced room controls
outside the normal send/read path.

### Mobile / Small Screen

Use one pane at a time:

- Conversations list
- Message thread
- Details

The primary action should remain reachable without exposing advanced controls.

## Discovery Flow

Discovery is convenience, not the only path.

1. User saves a real display name and turns Public on.
2. Runtime publishes a short-lived signed `DiscoveryAdvertisement` derived from
   the current signed Profile document.
3. Other opt-in Homes can show the bounded `Public now` list, with optional
   local filtering.
4. User clicks `Add contact`.
5. Recipient receives an Inbox `ContactRequest`.
6. Accept creates a mutual contact on both sides and allows Chat to start a
   direct conversation keyed by the two Profile DIDs.

Privacy constraints:

- Off by default.
- User can stop immediately.
- `Public now` is bounded.
- The signed public Profile document is deliberately minimal.
- Use opaque advertisement ids in UI; avoid stable tracking identifiers beyond
  the signed Profile DID already needed for contact authority.
- Discovery advertisements refresh while enabled and online; after disconnect
  or failed withdrawal, the last advertisement can remain visible only until
  its existing TTL expires.

## Adding by DID

Discovery off means "not listed", not "unreachable". Anyone who has your
Profile DID can send you one contact request, from the invite field in People or
a Chat profile card:

1. The requester's Home signs a request addressed to your Profile DID (scope
   `elastos.people.contact.profile`, 24 hour lifetime) that carries their
   signed Profile, and queues it.
2. The Community node holds it in a mailbox keyed by your Profile DID. Your
   Home reads that mailbox on every pass while it is in Community, whatever
   the Discovery setting.
3. You answer in Inbox or in Home's notice. The answer travels back with your current
   signed Profile, and the requester's Home checks that this Profile is the
   DID it asked and authorizes the device that signed the answer.
4. The Community node holds an answer only while its request lives. Your Home
   also hands an acceptance straight to the requester's device, one per pass
   in turn, and tries again until that Home confirms it. A Home keeps its own
   unanswered requests after they expire, so an answer given in time still
   counts: the newest 15, less those still waiting. People shows them no
   more, and the same person can be asked again.

What each side learns:

- The requester learns nothing about you until you answer: not whether the
  DID exists, nor your name, nor whether you are online. People shows a name
  only when this Home already holds that person's signed Profile; otherwise
  the row says only `Request sent`.
- The Community node learns which Profile asked which, as it already does for
  Discovery requests, and holds the requester's signed Profile.
- The Community node also gets your signed Profile, with your name, each time your
  Home reads your mailbox: while you are signed in, whatever the Discovery
  setting and also when you are hidden in Community.
- A Decline sends your signed Profile to the requester, as Discovery's Decline
  does. The card in Inbox says that either answer shows them your name, and
  that the request ends by itself without one.

Leave Community stops all requests. There is no separate setting, because
every requester is by definition not yet a contact.

Compatibility: requests by DID use their own relay operations and mailboxes,
so a Home on 0.8.0-alpha.25 never meets one and never receives one. Adds from
the `Public now` list are requests by DID too, because a listing lasts ten
minutes and is replaced before that; only behind a Community node older than
0.8.0 are they bound to the listing. A Home on 2.0.2 or older takes an
acceptance only from the Community node, not from the other Home.
The Community node must run 0.8.0 first; until it does, People says
`Contact requests can't be delivered right now.` on each waiting request.
Contacts added by DID live in their own file beside the Discovery contact
store, so Undo to 0.8.0-alpha.25 keeps People and direct messages for
Discovery contacts but does not show contacts added by DID.

### An ID after an exchange of the key

`Your ID` is then `did:key:<new key>#<name of the first key>`. Whoever adds this
person by it accepts only that key or one that it was exchanged for, so a thief
who answers for the same person is refused. A Home of an earlier version reads up
to the `#` and asks a key that answers nobody, not the stolen one.

### Before a request goes out

People asks this Home who an ID belongs to (the app's call `look`; `POST
/api/apps/people/contacts/look` says the same) when somebody typed or pasted an
ID, or a link hands one over. The answer makes the same checks and gives the same
refusals as sending. It writes nothing about that ID and tells no other Home of
it. When the answer
needs a new request and this Home does not know yet whether its Community node
can deliver one, it first reads its own mailbox there, as sending does, also
while the most requests are waiting. The answer names the person by the signed
name this Home holds, or says that it does not know them yet, and gives the last
six characters of the ID to compare. Names are not unique; an ID is. The person
then sends the request with `Send request`.

## Blocking

A person can block a contact, somebody who asks, somebody in `Public now`, or a
Profile DID. A block belongs to this Profile on this Home. It signs nothing,
deletes nothing and tells nobody:

- A blocked contact is no contact here: no direct message goes out or comes in,
  no presence, no shared object, no Profile update. The conversation stays
  readable, as after a removal.
- A message to them that still waits stays with this Home. It goes out when the
  block ends, and Chat says so. Deleting the message keeps it from going out.
- A new request of theirs is taken and not kept, as in the time after a Decline.
  One that already waits is not shown in Inbox and cannot be answered.
- This Profile's own waiting request to them is not sent. Adding them again is
  refused with `You blocked this person. Unblock them in People first.`
- They stand in no list but Blocked, and not in `Public now`. Home's summary
  counts them in no list of contacts. Every People app has Blocked with Unblock,
  also the one that cannot block.
- In a shared conversation both still see each other. The person is told so
  before the block.

When the block ends, a contact is a contact again, with the same conversation,
and a request that has not expired is shown again. Remove is something else: it
is signed, both sides see it, and only a new request undoes it.

The list is `.AppData/ElastOS/People/blocked-people.json` in the protected
principal root, beside the two contact files, with at most 2,000 people. An
earlier version leaves it alone and reads the contacts as before, so there a
blocked contact is a contact until Home is updated again. A list that cannot be
read lets nobody through: contacts then do not load, and Home says so. The Full
Recovery Bundle carries it as `blocked_people`; an earlier version leaves that
part aside.

## QR, Code, and Link Flow

QR/code/link is an alternate onboarding and invite path. The current Chat
journey uses Community Profiles, a contact request and recipient Inbox approval.
The owning GitHub invite issue records when the alternate path is implemented.

Use it for:

- Add a contact directly when both sides already intend to connect.
- Invite someone to a conversation.
- Join a shared room from another runtime.

The invite payload should contain:

- invitation kind: contact request or conversation invite
- inviter profile card summary
- room/conversation id when relevant
- Carrier bootstrap/rendezvous material
- short-lived signed secret
- expiry

It should not require the sender to type the receiver's DID before sharing the
invite. The receiver introduces its profile/device proof during accept.

## Implementation Slices

The six source slices below define the implementation boundaries.
The normal localhost and public seed installation checks remain release
gates, not source behavior.

### Slice 1 - Copy and Mental Model Cleanup

Status: implemented in-repo. Normal UI renders signed Profile names or an
explicit unverified marker. Placeholder and device-name fallbacks are gone.

Scope:

- Keep current Chat behavior.
- Change visible labels away from owner/runtime language where possible.
- Keep advanced room controls available but not central.
- Keep `scripts/chat-room-live-roster-smoke.sh` as the non-mutating roster
  proof.

User test:

- Open Chat on public Linux and Mac.
- Confirm participant labels make sense.
- Send text both ways, and a document attachment both ways where the room
  serves attachments (the plain shared room; the configured room refuses them
  explicitly).
- Confirm no runtime DID/owner/admin wording appears in the normal path.

### Slice 2 - Join Shared Conversation by Code

Status: implemented. Signed peer invite-link transport and Profile-backed
group participant attribution are both in place.

Scope:

- Add a simple invite-code/link flow over the existing managed-room backend.
- Receiver accepts without manually entering a DID.
- Keep invite-link transport independent of the pending Profile-backed group
  participant attribution work.

User test:

- Server creates invite code.
- Mac joins using code.
- Both sides see each other and exchange messages, plus attachments where the
  room serves them.

### Slice 3 - Profile authority bundle

Status: implemented and signed end to end, including recipient-side retention
of the verified remote Profile head and signed Profile update delivery across
runtimes, proven live in
[COLLABORATION_HANDOFF.md](COLLABORATION_HANDOFF.md) §1. The Full Recovery
Bundle carries the Profile signing seed, revision ring, and contact store, so
recovery onto a fresh machine keeps the Profile DID, authorizes the new
device through the normal signed-revision path, and accepted contacts learn
the new endpoint from one announcement — proven live in
`recovered_identity_rebinds_a_fresh_device_and_contacts_learn_it`.

Scope:

- Add one protected principal-root ProfileAuthority bundle.
- Keep the signing secret private under the principal root.
- Reject profile-secret creation when the principal root is not protected.
- Expose one signed public Profile document with revision and authorized device
  bindings.
- Keep profile creation/update explicit and passkey-authorized.

User test:

- Save a display name with a proof-bound Home session.
- Runtime creates the protected profile authority once.
- Reads create no profile secret or device identity.
- Recipients retain the highest accepted profile revision and reject older or
  conflicting revisions.
- Accepting somebody again is a new approval: the Profile signed last stands,
  also when a restored Recovery Kit gave it the same or a lower revision.

### Slice 4 - Opt-in Discovery, durable outbox, Inbox approval, and contact store

Status: implemented. Signed advertisements, requests, decisions, and the durable
contact store are in place; Inbox is the only Accept/Decline surface.

Scope:

- Publish/read bounded signed discovery advertisements.
- Require a real user-entered display name before enabling Discovery or sending
  a request.
- Send a contact request to the person listed (see
  [Adding by DID](#adding-by-did)).
- Project incoming requests into Inbox and accept/decline there only.
- Derive accepted contacts from signed request + acceptance chains keyed by
  remote Profile DID.
- Use the signed local store as the outbox so relay loss/restart cannot strand
  a sent request or acceptance.

User test:

- Turn Public on from one runtime.
- Refresh `Public now` from the other runtime.
- Send request, accept in Inbox, and see the accepted contact authority land on
  both sides with no second user click after relay loss/restart.

### Slice 5 - People/Contacts read model

Status: implemented. The read model carries the complete relationship states —
connected, requested, declined, removed, removed_you — plus reachability, all
projected from signed chains.

Scope:

- Add a minimal People view backed by accepted contact chains.
- Key accepted contacts by remote Profile DID.
- Surface the stable direct conversation id, but keep direct chat disabled until
  the transport slice lands.
- Keep Inbox as the approval surface.

The source also covers decline, explicit empty or unavailable state when
Profile authority is absent, and separation from the Services peer-contact
store. It does not fall back to device-contact truth.

User test:

- Accepted contacts appear in People by signed display name.
- Requested state is visible without duplicate clicks.
- Reading People creates no identity, device key, or profile side effects.

### Slice 6 - Direct chat

Status: implemented. Direct conversations are Profile-scoped, Runtime-authorized
on every read and send, and routed over the Runtime-mediated peer path. Shared
group Chat is unchanged. Bilateral removal, shared-room Profile attribution,
and incoming-message notifications have landed with it. A message alert and its
unread dot belong to the account that received the message: many accounts can
share one Home, so Home, Inbox and Chat show each account only its own alerts,
and only that account can read, dismiss or clear them. A message waits until it
arrives, and it can carry photos, files and an answer to another message:
[Chat between friends](#chat-between-friends) says how.

Scope:

- Keep the shared group conversation unchanged.
- Launch the same Chat capsule in direct mode from a People contact using only
  an opaque conversation id.
- Derive direct conversation identity from the two Profile DIDs.
- Deliver direct messages over Runtime-mediated point-to-point Carrier routing,
  never the shared gossip conversation.
- Verify direct messages in two layers:
  - device signature proves the sending endpoint;
  - the retained signed Profile document proves that device is currently
    authorized for the participant Profile DID.
- Carrier connects the two Homes over encrypted Iroh QUIC/TLS under the
  [release connection contract](COLLABORATION_NETWORK_PROFILE.md#availability).
  Runtime binds delivery to the accepted Profile's current authorized endpoint
  before admitting the message. The sender and recipient own Direct plaintext
  and authority; the Community bootstrap node supplies network discovery.
- Plaintext direct-message content exists only in the sender's and recipient's
  protected principal roots, under `.AppData/ElastOS/Chat/`: in
  `direct-messages.json`, `direct-messages-newer.json` and `files/`.

User test:

- Two accepted contacts exchange one direct message each way.
- Group chat remains unchanged.
- Removing a contact blocks future direct sends/receives.
- A signed-in Home without a saved Profile must show one clear `Create your
  Profile` action instead of entering signed group or direct Chat under a
  device, principal, or guest fallback. Profile save remains explicit and
  passkey-authorized; public guest invites remain a separate mode.

### Chat between friends

Status: implemented. The code is in `collaboration_direct_messages/`; the routes
in `api/gateway_room_friends.rs` and the page module `friend-chat.js` only ask it.

- **A message waits until it arrives.** Sending is the person's order to deliver
  the message (`direct-notes.json`). Home keeps to it without a session, for as
  long as it takes, under the same passkey rule as receiving. It ends when the
  friend's Home has signed for the message, when the person deletes it, or when
  the contact is removed. Tries go from 15 seconds to 5 minutes apart, and start
  again at once when the friend's Home speaks to this one. Both Homes must be on
  together at some time: no third party keeps the message.
- **A press of Send sends, or the words stay in the field and Chat says so.** That
  holds also for a press that came while the message before was going out, or for a
  chat that is no longer open: the words stand in the field of that chat, below
  others that stand there. One known limit: when a message comes back while the
  person is typing without a pause, their own typing takes the place of those
  words in the field, as in 2.0.2. Chat cannot tell such typing from an edit.
  Home keeps the words of each message that is on its way under the name of that
  message, also when Chat closes: when Home takes it they go, and when not they
  are there again. A photo that was still coming is not kept. What may have arrived
  already is never called unsent. Of a message that went with a photo, a file or an
  answer only the words are kept, and Chat says so. Home keeps up to 256 KiB for
  each chat, and 1 MiB for all of them; when that is full, Chat says that it is not
  kept.
  Several quick messages to Community are kept each under its name, also when Chat
  closes before Home has answered: one that arrives goes out of what is kept, and
  one press of Send sends the others again, each under its own name.
  Known limits: Community's list does not name the request of a message, so one
  that arrived after all is still offered to be sent again; unchanged it arrives
  once.
  Words that come back and may have arrived go as a new message when the person
  changes them. When a whole text was sent on top of an uncertain one, its first
  words can stand in the conversation twice.
- **An envelope still lives one day.** Before it runs out Home signs the same
  message again under the same `request_id`, with `written_at`. The receiving
  Home knows the message by its sender and `request_id`, stores it once, and signs
  for the new envelope. There it stands where it came, and says when it was
  written and when it arrived. A chat stands in the order in which each Home saved
  it, whatever the clocks say. One exception, among the friend's own words only: of
  those that came one after another, one that had to wait stands as it was written.
  Whether it waited is read from its delay and from what the last five minutes
  showed of the two clocks. So when these are ten seconds or more apart, or one of
  them is put right among such words, the friend's words can still stand otherwise,
  and so can two that the friend wrote in the same second.
  An older Home shows messages by the time of their envelopes, so the new one is
  dated before what was written later. If words went to an older Home under such a
  later time, a photo that follows them carries its `place` behind them. That place
  is kept with the waiting photo, so it holds when those words are deleted here. A
  message sent without an order (by a Home before this one) ends after its day, as
  before.
- **Ticks.** One tick: this Home has stored the message and delivers it. Two
  ticks: the friend's Home has signed an acceptance receipt for it. Nothing else
  makes a tick.
- **Photos and files** go from Home to Home, never through content publishing.
  The sender's Home sends parts of 256 KiB (`file_part`) and goes on where a
  transfer stopped. The message goes last, and the receiving Home takes it only
  when every file it names is whole and has the signed hash. So two ticks stand
  for the files too. Home tells a photo by its bytes; everything else is only
  handed over to be saved. Limits: 100 MB for a file, 10 files for a message,
  2 GB from one friend.
- **An answer** names the other message and carries none of its words. Each Home
  shows them from its own copy.
- **An older Home** is asked first what it takes (`able`). It gets plain words
  without the time of writing and without what they answer; the sender's own Home
  goes on showing that. A photo or a file waits until that Home is updated. The
  answer is kept with the waiting message, so Chat goes on saying so after a start.
- **The version before** opens its messages after a step back: what it does not
  know lies in `direct-messages-newer.json`, which it leaves alone.
- **Delete for me** removes the message and its files from this Home. The
  friend keeps theirs. A second copy that comes later is not taken again. It is
  a copy only with the same words and files. A deletion that an earlier version
  noted, or wrote again after a step back, does not say which words it was: there
  every message of that name counts as a copy.
- **Search** looks into one chat, on this Home, and keeps the words nowhere.
- **Quiet hours** are minutes of the day in the clock of the page. In them the
  desktop raises no notice for a friend's message. It arrives and counts as unread
  all the same.

### Slice 7 - Custody messages between contacts

Status: implemented. Homes find, ask and confirm custody nodes among their
accepted contacts over the collaboration plane. The custody pool itself is
described in [PROTECTED_CONTENT.md](PROTECTED_CONTENT.md#finding-nodes-among-contacts).

- **Service.** Custody messages are canonical collaboration envelopes from
  service `custody`, with five payload types:
  `elastos.custody.offer-query/v1`, `elastos.custody.offer/v1`,
  `elastos.custody.node-request/v1`, `elastos.custody.node-decision/v1` and
  `elastos.custody.pool-active/v1`. They travel on their own provider target,
  `collaboration-custody`, never on Chat. Its op `query` answers an offer query
  at once; its op `deliver` takes a request, a decision or a pool notice and
  returns a signed acceptance receipt.
- **Opt-in signing scope.** The custody scope is not a default Profile scope.
  The admin grants it with **Enable custody messages** in Custody › Hosting,
  after a passkey step. The grant is a new passkey-bound Profile revision for
  the current endpoint, and the Profile update announcement carries it to
  contacts. A rename keeps the scope. After an endpoint rotation, such as a
  recovery onto a new machine, the scope still names the old endpoint, so the
  admin enables it again.
- **Contacts only.** A Home takes a custody message only from an accepted
  contact, sent from that contact's sole Profile endpoint and signed by it.
  Anything else gets one refusal, `not_contact`, so the answer tells nobody
  whom this Home knows. The message names no issuer: the receiver uses the
  verified signer.
- **Delivery.** Requests, decisions and pool notices go through an outbox
  that retries on the Runtime-owned sync pass, so they arrive when the other
  Home comes online with no session open. The outbox and the receipt cache
  live in memory. Durability comes from each side's own record files: on each
  pass, the owner and node sides queue again what those records still want
  sent, so a restart loses nothing that is still live.
  Offers and offer queries live for 2 minutes, the others for at most
  24 hours.
- **Inbox.** A custody request is an Inbox approval for the Home's admin:
  `custody_node_request` (Approve with a passkey, or Decline). An approval
  that did not finish shows as `custody_node_approving` (finish only),
  `custody_node_resumable` (nothing set up yet: finish or decline),
  `custody_node_incomplete` or `custody_node_taken` (decline only). A confirmed pool shows once, for information, as
  `custody_pool_active`.
- **Needs an update.** A contact whose Profile cannot sign custody messages
  yet reads as "Needs an update" in Find nodes, without a call to its Home.

## Offline Reach Limits

Both conversation transports have a stated reach limit for a peer that stays
offline, and neither invents a third party to hide it:

- Direct messages: the sender's Home goes on until the message has arrived
  ([Chat between friends](#chat-between-friends)). A message from before this
  rule is terminal and visibly `expired` when its envelope ends. There is
  no store-and-forward, so both Homes must be on together at some time; the
  [encrypted mailbox follow-up](DEFERRED_WORK.md#collaboration-identity-and-carrier-boundary)
  is the deliberate path to more reach.
- The shared room: gossip topic buffers are in-memory on whichever peer holds
  them, and consumer cursors are what let a returning peer collect what it
  missed. A peer offline past that buffer's retention, or across a restart of
  the peer holding it, misses that interval; whatever does arrive is ingested
  durably. This is a transport reach limit, not a storage bug, and it is the
  shared-room half of the same offline gap. J6 CH5 requires bounded retained
  public-room catch-up before release acceptance.
- A post in the shared room lives for five minutes. Until a first Home confirms
  it, the writer's Home sends it at once and again after 5, 10, 20 and 40
  seconds, then every 60. A Home that gets another copy of a post it has
  confirms it again. A confirmed post can go out again when it is 75, 135, 195
  and 290 seconds old, for Homes that were apart when the others confirmed it,
  as after a restart of the Community node. No such repeat goes out while
  another post of the writer's Home waits for a first confirmation or has less
  than 60 seconds left, or when fewer than 8 of the 32 places for confirmations
  of the post itself are free. A repeat can wait, and is left out if its own
  post runs out first. An age that passed while the writer's Home was off is
  left out too. A Home that comes after the last copy, and whose person shows
  themselves in Community, gets the post from the Community history when it
  finds the Home of the writer, or of somebody else who has the post, within
  24 hours and while the post is among the newest that both Homes keep.
- What a repeat can cost: it uses one of the five places in ten seconds at a
  receiving Home, a place among the messages that a Home takes in at one time,
  and one of the 32 places for confirmations of its post. The confirmations it
  brings change what the writer's Home sends after it. So
  in rare orders of Homes that come, go and start again, a post or a
  confirmation that would have arrived without the repeat does not. When more
  than 32 Homes confirm one post, the later confirmations are not kept, and a
  repeat can bring that moment nearer. Measured in 5,000 random simulated
  orders: 33 of 111,171 posts and 65 of 99,925 confirmations did not arrive,
  and 13,063 posts and 12,878 confirmations arrived only with the repeats.
- An exchanged identity key: a contact needs no revision in between, so it
  arrives however long their Home was off. A contact who has no proof of it is on
  hold, and the sender's Home goes on announcing until the digits were typed.
- Profile updates: the announcement chain segment retains the last 8 signed
  revisions. A contact more than 8 renames behind cannot be bridged; the
  receiving store refuses the gap explicitly ("accepted profile chain skips a
  revision") and the pair needs a fresh approval — the same explicit decision
  reserved for total device loss, decided in
  [COLLABORATION_HANDOFF.md](COLLABORATION_HANDOFF.md) §1. The window is a
  deliberate bound, not a shared constant with the 64-head contact store: the
  ring bounds announcement payloads, the head store bounds relationships.

## Spam Limits

Each limit is a constant in the Runtime and refuses only the extra item:

- Community messages: a Home sends at most 5 messages per Profile in any
  10 seconds. The sixth gets HTTP 429 with `Retry-After`, Chat shows "Slow
  down", and the draft stays in the composer. A retry of an already accepted
  message is free; the count comes from saved messages, so a send that fails
  to save does not count. Every receiving Home also accepts at most 5
  messages per sender Profile in 10 seconds, and keeps at most 8 per sender
  waiting for Chat. Past either limit it holds that sender's message and
  retries it itself, since the sender's next copy may be a minute away, or
  none; other senders' messages in the same batch keep flowing. Network
  delay can bunch an honest sender's messages into one window; the Home holds
  them and lets them in as the window slides. A Home holds at most 5 messages
  per sender, and drops a sender's flood beyond that. When its 64 held
  messages are full, the sender holding the most gives up its newest one first; if every sender holds as few, the Home waits and
  retries the batch instead of dropping a message. Receive windows and held
  messages live in memory and reset on restart.
- Discovery relay: a Home's Carrier endpoint is its signing device, and the
  relay accepts a listing or contact request only from the device that signed
  it, so another Home cannot replay it. One Home lists at most 4 people in
  `Public now`; renewing a stored listing is free. The relay stores at most 8
  contact requests per sender Profile and 16 per Home, and refuses a call
  without an authenticated Carrier endpoint. Your Home keeps every answered
  request from Public with the listing it answered, for at most 8 own listings
  and 16 own answers. When one of these is full, the declines older than 7 days
  leave. People you accepted stay, so with 8 of them on separate listings Home
  cannot list you again, and Public says that it isn't working.
- Community replay records: a Home admits a Community message only with a
  lifetime of 5 minutes or less. It keeps the replay record for 24 hours, or,
  when it holds 4,096 of them, for that lifetime plus clock tolerance.
- Direct messages: a Home stores 4,096 messages or 24 MB for all conversations
  together, in equal shares. When the store is full, a conversation over its
  share gives up its own oldest messages. One below its share, or one with
  only messages of the last 24 hours, takes the room from the fullest other
  conversation. The messages one contact sent in the last 24 hours take at
  most a quarter of the store; past that the Home refuses that contact's next
  message, and the sender's Home keeps trying. A message that waits for a
  friend's Home is never given up for room.
  A store that holds more, after a stop in the middle of a change or a step
  back, stays readable; the next message makes the room. Chat opens a
  conversation with its newest 200 messages; Show earlier messages asks for
  200 more.
- Requests by DID: the relay accepts one new request per device every 5
  seconds, at most 8 per sender Profile, 16 per device, 16 per recipient and
  512 in total; a newer request to the same person replaces the older one,
  and an answer removes the request at once. Only the signing device may
  submit a request, answer or mailbox read. Your Home keeps one waiting request
  per person and 32 in total, and drops requests from someone you declined
  for 7 days; you can still ask them. You can have 16 requests waiting for an
  answer. Your Home keeps 128 requests by DID in total: the people you accepted
  stay, and when it is full the declines older than 7 days leave. These limits
  are for one identity. The node keeps at most 16 requests for one person until
  they expire.

## Near-Term Non-Goals

- Full public global chat.
- Permanent global user directory.
- Multi-device person sync or global account identity beyond the signed Profile
  document and its current device bindings.
- Profile-level device pairing and cross-device sync UX before the Profile-DID
  contact model is complete.
- Moderation of a shared conversation. Blocking somebody (below) is this
  person's own and does not change what others see.
- Rich moderation system.
- Separate `contacts`, `profile`, and `conversations` WASM capsules.
- Large refactor of `room_service.rs`.
- Exposing runtime/device DIDs in normal UI.

## Design Rules

- Prefer explicit user actions over ambient discovery.
- Keep permissions contextual: ask when the user invites, accepts, declines, or
  shares, not at app launch.
- Use progressive disclosure: normal UI shows people and conversations;
  advanced UI can show DIDs, roles, key epochs, and transport diagnostics.
- Make every cross-runtime action visible in Inbox or Chat history.
- Keep deterministic paths (QR/code/link) even after discovery exists.
- Optimize for "works between my server and Mac" before adding broad social
  behavior.
