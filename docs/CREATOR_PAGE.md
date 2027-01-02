# Notes on Creator's page

Creator's page is `capsules/creator/browser/creator.js`. A page is sent to the browser
as it is written, so the longer notes stand here and the code names them.

## The whole page

Creator — uploads a file through the Library transport, protects it, and
lists copies at a price, in one flow.

The upload transport in `providerApi`/`uploadObject*` below is copied
verbatim from scripts/fixtures/former-pages/library/browser/src/api.js:26-103 (minus the
DELETE-based cancel-on-error step: that route stays Library-only),
and `decimalIntegerToHexQuantity` from scripts/fixtures/former-pages/library/browser/src/model.js:
177-190. Capsules are independently sandboxed with no shared module graph,
so this is a deliberate copy, not an import.

dkms is an earlier project of Elacity. Its Creator UI is our own work, and what
comes from it here is under the licence of this project, MIT.

This is a faithful structural port of the dkms Creator UI (title,
description, cover thumbnail, access-method grid, category, reseller's
share, royalty split, AI-licensing/adult/legal checkboxes, free-preview
settings, and the encode/publish tech-progress panel). dkms's separate
enable-trading step is deliberately NOT ported into the MINT flow: the
contract fulfils the mint without an ERC-1155 operator approval, so a mint
raises exactly one wallet effect and there is no second step to offer while
listing. An operator approval is still how secondary trading works -- an
owner selling some of the Access Tokens or Royalty Shares they hold must
authorize the operator that moves them -- so a resale surface will need its
own equivalent of this step. It just does not belong here.

The publish request carries `protection.listing` with the title,
description, cover, category and the adult/licensing/legal flags, which
become the Elacity metadata folder the mint's token URI resolves to. It
also carries the terms the chain call is built from: the access method, the
reseller's share when that method offers resale, the royalty split, and the
decimal scale the price was expressed in.

The reseller's share (`reseller_cut`, 900 is 90%) is what the person who
resells a copy gets. The rest goes to the royalty holders of the item, as its
contract shares it; the page says so beside the field. The contract takes no
share above 950 (`MAX_RESELLER_CUT()`).
The limit was asked at the contract itself. On Base (chain 8453), at block
77936469, the item `0x4c0706b12b7bdb47762e8b48948d5dbe7c7e0283` answered
`eth_call` with `0x3b6` (950) to `MAX_RESELLER_CUT()` (`0x0c420dbb`), with 2 (buy
and resell) to `OP_TYPE()` (`0xb2713759`), and with `0x384` (900) to
`resellerCut()` (`0xd9286e58`).
Library refuses more for a new item. Where an earlier version saved one with
more, Creator says so when it opens, before anything else happens. It offers only
Start over. If the mint may have been sent, it offers only Resume, which finds
out what became of it.

The royalty split is sent only as the creator's own rows and only when they
name real addresses: see collectRoyaltyUnits. Free-preview is rendered
without being sent and keeps a hint saying so.

The channel and the currency are both chosen, and both come from the host:
the channels this creator may publish into, and the tokens a sale may be
priced in. Neither is invented here, because a form offering a channel the
mint cannot use, or a six-decimal token to an eighteen-decimal mint, makes a
promise the chain then breaks -- the second of those listed an asset a
million times under its intended price. The price is sent as the amount
typed, and the host scales it by the chosen token's own decimals, so there
is no scale for this page to declare and none to get wrong.

The one dkms surface omitted outright is the wallet picker: that route does
not exist here, and the host resolves the publishing account itself.

## PENDING_POLL_INTERVAL_MS

How a pending publish is resumed. The person budget is the generous one:
approving in a connector means leaving this page, finding the wallet and
coming back. The chain budget is short because nothing is being asked of
anyone — if Base has not produced evidence in two minutes, something is
wrong and saying so beats spinning. Finality is different: the transaction
is already confirmed and Base finalizes it in about 15 minutes, so that wait
gets a budget well past it.

## RUNTIME_PROTECTABLE_EXTENSIONS

The extensions Runtime can protect. Runtime types a file by its name alone
(`mime_for_name` in elastos/crates/elastos-server/src/library.rs) and refuses
to publish anything that table leaves as `application/octet-stream` (see
RUNTIME_CUSTODY_PUBLISH_UNSUPPORTED_TYPE_MESSAGE there). Library applies the
same one-value rule to an object's server-reported type; Creator has no
object yet when a file is picked, so it carries a copy of the table's keys.
creator.test.mjs reads the Rust table and fails if the two differ.

## NATIVE_PRICE_DECIMALS

The pay token every mint from this Runtime settles in: the chain's own coin,
which is eighteen decimals. The price crosses to the host as an integer of
that token's smallest unit, so this is also the scale the host is told the
price was expressed in -- and it refuses a mint whose scale does not match
the token it will actually settle in.

Offering a six-decimal token here while the mint settles in an
eighteen-decimal one produced a listing a million times under its intended
price, so the choice is not offered until the pay token itself is.

## settledFrom

Reads the server's "this request settled nothing" marker off a publish
answer's `content_security`.

The server sets `settled_before_this_request` only when the mint was already
terminal on arrival: no effect raised, no transaction sent, just the listing
re-published from the existing record. Returns null for a fresh mint — and
for every server that predates the marker, which is why absence has to mean
"fresh" rather than "unknown".

## summarizeRoyaltyRows

Sums royalty-row percentages and checks whether they total exactly 100%
(the default rows already do: 95% creator + 5% protocol). `overLimit`
distinguishes "still under 100%" from "already over" so the UI can block
an edit that would push the total past 100 with a clear reason, rather
than silently clamping it. Cosmetic today: no field in this runtime's
publish request carries a royalty split, so this never leaves the browser.

## scalePriceToBaseUnits

Scales a human-entered decimal amount (e.g. "0.001") into the integer
base-units string for the given currency, using exact string/BigInt
arithmetic — never Number/parseFloat, which loses precision well before
18 decimal places. Splits on ".", pads (or rejects) the fractional part
against the currency's decimal count, and returns a plain digit string
ready for decimalIntegerToHexQuantity. Throws with a clear message on
invalid input, zero, too many fractional digits, or an unknown currency.

## buildPublishBody

Builds the exact request body `publishOnce` sends to
`/api/provider/object/publish`. This is the one place the publish payload
is assembled, kept deliberately narrow and pure so a test can assert its
key set never grows: today's server (`LibraryPublishProtectionRequest::
RuntimeCustody`) accepts only `copies` and `price`, and rejects unknown
fields outright — so if a future edit reads title/description/thumbnail/
category/reseller-cut/royalties/checkbox state into this object, publishing
breaks immediately and loudly instead of silently leaking form state.

## stagesFromProgress

Maps the server's journal-derived publish progress onto this page's stage
list.

The server names the phases it owns; this page's list also carries
"analyze", which is the client's own upload and which no server record
describes. Keeping the two vocabularies separate and mapping between them
is deliberate: the alternative is the page inventing server-side stage names
and drifting from the journal the moment either side changes.

Unknown ids are ignored rather than guessed at, so a server that grows a
phase this page does not render degrades to showing one stage fewer instead
of throwing.

## creatorMintFrom

Reads the server's typed refusal of a mint already on record.

Terms on a mint whose transaction was sent or mined, or that is listed,
cannot move, and such an attempt is never started over. This page reads
what to offer out of `can_resume` (and `can_start_over`, which the server
answers false for every such refusal) instead of out of the sentence.

Returns null when the envelope carries no such refusal, including from a
server that predates the typed answer.

## effectPendingFrom

Reads the server's typed waiting state off an error envelope.

A runtime-custody publish that has not settled Wallet/Chain approval is a
non-terminal waiting state, not a failure. This used to be detected by
testing the message against /pending/i — control flow decided by matching an
English word in a sentence written for a person, which no test pinned and
which any rewording would have broken silently.

`awaitsPerson` is the part that matters: only an external wallet with an
outstanding approval needs the creator to do anything. A managed approval and
a chain wait both resolve on their own, and telling someone to go and approve
something they already approved is how the old shared message misled.

Returns null when the envelope carries no waiting state, which includes every
server that predates the typed answer — so absence means "not pending"
rather than "unknown".

## pendingPhase

Which wait a pending answer is in, and how long *that wait* has lasted.

The budget for a wait has to be measured from the moment that wait began, not
from the moment the whole publish began. Getting this wrong had a precise and
awful consequence: a metadata pin that took longer than the approval budget
spent the entire budget before the wallet request even existed, so the first
pending answer arrived already over budget, polling never started once, and
the creator was told to go and approve a transaction that had in fact already
settled on chain.

The two waits are different in kind — one needs the person, one needs the
network — so crossing from one to the other starts a fresh clock rather than
inheriting the time spent waiting for something else.

## CHANNEL_BLOCKER_HINTS

The breakdown behind a failure, as rows rather than prose.

What a creator needs first is one sentence they can act on; what they need
when that is not enough — or when they are reporting it to someone else — is
everything the server actually said. Those are different audiences for the
same failure, so the sentence stays in the status line and this goes behind a
disclosure.

Every row is drawn from a typed field. Nothing here is parsed out of a
message, so a reworded sentence cannot change what is shown, and a field the
server did not send is simply absent rather than rendered empty.

## textOf

---------------------------------------------------------------------------
Public metadata on IPFS: the consent gate (META-PUBLIC Task 6, A4/A5).

On a Home that offers sharing, a new listing's public metadata is published
on this Home's public IPFS node, so the Creator lists new files only while
the Home admin has agreed to that in Inbox and the node is ready. The
server owns the consent, the node and the withdrawal; this page only reads
`GET /api/apps/creator/public-ipfs` and shows the one screen that status
calls for. A Home that does not offer sharing (`gate_open: false`) opens the
Creator as on develop. Unfinished mints are offered on every path: the gate
decides what the form shows, never whether a stopped mint can be recovered.
---------------------------------------------------------------------------

## waitForPublicIpfsGate

Polls the status until its gate is `target`: "ready" once consent is given in
Inbox or at boot, "consent" after a Stop. Answers `{gate, status}`, or
`{gate: "timeout", status}` with the last status read when the budget ends.
A failed read is skipped, so a Home that is briefly unreachable is waited
out the same way a slow store is. `onStatus(status, gate)` sees every read.
An abort rejects with an `AbortError` and stops reading at once.

## createPublicIpfsGateFlow

The gate's journeys over injected ports, so each one is tested without a
page. `show(view)` receives `{gate, text, actions, detail?}`, where
`actions` names the buttons the screen offers ("open_inbox", "retry").
`openCreator(status)` runs on every arrival at "ready" or "off";
`openInbox()` asks Home to open Inbox, where consent and Stop live. Every
action returns a promise that settles when its wait does.

## collectListing

The listing a marketplace displays, read from the form.

The cover is the only field that is bytes rather than a statement, so it is
the only one that has to be read asynchronously; everything else is a
value already on the page. Royalties are deliberately absent — see the
royalty hint: the rows describe all 1000 units (95 to the creator, 5 to
the protocol) while the publish contract takes the creator's 950 alone, so
sending them as entered would describe a payout the chain will not make.

## collectRoyaltyUnits

The creator's own royalty split, as ERC-1155 ROYALTY_SHARE units.

The rows show all 1000 units — 950 the creator's, 50 the protocol's, which
the contracts mint themselves — so the protocol row is excluded and what
remains must come to the creator's 950. One unit is 0.1%, so a row's
percent times ten is its units, and no other conversion happens anywhere.

The protocol row is excluded and fixed, and the total is capped at 100%,
so whenever the rows do add up the rest come to exactly 950.

Returns null, meaning "say nothing and let the chain default apply", when
the rows are still the seeded default: "You" is a label rather than an
address, and the chain default already pays the creator's whole share to
the creator. Only a split naming real addresses is worth sending.

## addRoyaltyRow

-- Royalty split (see #royalty-field's hint and collectRoyaltyUnits) --

Seeded with the chain's real default distribution (95% creator / 5%
protocol — see DEFAULT_CREATOR_ROYALTY_PERCENT above) so "+ Add payee"
starts from a running total that already means something, instead of an
empty, confusing control. The total may never exceed 100%: an edit that
would push it over is reverted (enforceRoyaltyCap), with a visible reason
rather than a silent clamp. There is no wallet integration to resolve the
creator's own address client-side, so that row is honestly labeled "You"
rather than carrying an invented 0x address.

## setStage

-- Progress tracker -------------------------------------------------------

One tracker, sequenced by content kind (see onFile's transcode toggle):
  media:     Analyze source -> Transcode & fragment -> Encrypt & escrow
             -> Store on your Home -> Assemble listing
  non-media: the same minus Transcode & fragment

The upload is driven from here ("analyze"). Everything after it happens
inside one blocking request, so the rest is driven by what the server
says rather than by what this page can see: while the publish is in
flight `publish_progress` is polled on the side and reports escrow,
publish and listing straight from the mint journal; the response then
confirms all three at once.

"transcode" still has no stage of its own on the server and does not need
one -- any progress at all implies fragmenting finished (see
applyServerProgress).

## setStage, 2

"Transcode & fragment" has no stage of its own on the server, and it does
not need one: a mint record exists only once protection produced an
encrypted content identity, so the arrival of any progress at all is
itself the proof that fragmenting finished. That is why this row no
longer carries a "(not tracked)" note -- it is tracked, by implication
rather than by a field. Non-media never shows the row.

## setStage, 3

"Encrypt & escrow" starts active because at this instant it is: the
request has just been sent and escrow is the first thing the server
does. What it must not do is STAY active for the whole round trip.
Encryption and escrow take milliseconds; storing and verifying
the ciphertext take the rest, and a creator watching this page was
being told the wrong one was slow.

The server has always known better -- it records custody as
provisioned before the publish begins -- but the publish is one
blocking request, so the page has to ask on the side. `publish_progress`
reads the mint journal and reports the same three stages the response
would, while the response is still outstanding.

## publishUntilSettled

Resume a pending publish on its own instead of asking for another click.

A publish that comes back pending is not finished and not failed: the
wallet approval or the chain evidence is still outstanding. The Creator
used to stop here and tell the creator to click "Protect and list" again,
which is work the page can do itself — and which read as a dead end,
because the same message appeared whether the creator had something to do
or not.

So: poll the same publish. Say whose turn it is, from the server's typed
answer rather than from the prose. Stop at a bound rather than forever,
and when the bound is reached say plainly that the listing will finish on
its own and can be picked up by protecting the same file again — which is
true, because the mint keeps its identity across retries.

## showSuccess

`settledBefore` means the server raised no effect and sent no transaction:
the mint was already terminal when this request arrived, and all that
happened was the listing being re-published from the existing record.

Saying "Listed for sale" for that is what made a replay read as fresh
work. The listing IS live either way, so this is not an error -- but the
creator has to be able to tell the two apart, especially since a mint
keeps the account it started with and that account may no longer be the
one they would choose today.

## failedStageFrom

Blame the stage that actually failed.

This page drives one stage active -- "encrypt" -- for the whole
protect-and-list round trip, because from here that is a single request.
So `activeStageName` is only ever a guess, and for a listing failure it is
a wrong one: it painted "Encrypt & escrow" red for a mint whose escrow had
settled perfectly. When the server sends its progress with the refusal,
that guess is replaced by the journal's own account, and the failed stage
is the first one the server does not call done.
