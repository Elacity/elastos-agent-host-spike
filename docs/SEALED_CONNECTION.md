# What goes to the connection is already sealed

A first version for review, after 3.0. It is off in every Home until its owner turns it on. Nothing here is delivered.

A Home reaches other Homes through one connection: the built-in one, or a [module](CONNECTION_MODULE.md) that the owner
chose. This page is about what that connection can read.

## The idea

The Elastos white paper, *The Elastos World Computer*, describes encryption before data leaves the sending PC²
and decryption on the receiving PC². The endpoints can use blockchain keys. A Carrier forwards encrypted
data without reading it or keeping a copy on a server. The receiving DigitCapsule may save the data in its
own `localhost://` storage.

A malicious or compromised Carrier could still disrupt delivery. This design seals content, including
file names, for a specific recipient. Home withholds a broadcast that has no named reader. The aim is for
ElastOS to keep no data or secrets of its own. The section on keys below explains the limits of that aim.

## What Home has without the switch

| Hand-over | What the connection gets |
|---|---|
| Packets to a loaded module | Sealed by Home for the other Home, always. The module reads no word. |
| Streams of the built-in connection: messages, files with their names in a folder, page streams, model questions | The words as they are. The built-in connection seals them itself on the way out. |
| Broadcasts: Community posts, who is there | The words as they are, and every Home on the way has them too. |
| Requests to a new contact, and the answers | They lie readably at the meeting point, with names. |
| A message for an app | Kept in memory until the app takes it. Then it is the app's business to save it. |

## What is built

The switch is `seal_before_connection` in `config.toml`: `elastos config set seal_before_connection true`. It counts at once.
While `config.toml` cannot be read, what Home read last counts. A Home that could not read it since its start seals.

- **Sealed for the Home.** Every stream to another Home is sealed before the connection has it: what is asked, for whom,
  file names, bytes and answers. One place opens these streams, and a test lists every other place.
- **Sealed for the person.** Inside, what one person says to another is a letter for that person's ID. Home opens it with
  that person's key, from their protected folder. The key of another person there, or the Home's own, does not open it.
- **Letters at the meeting point.** Requests by ID and their answers wait there as letters.
- **No readable broadcast.** With the switch a Home does not say in Community what a person writes or is called. A post
  goes, sealed, only to Homes that say they are there. A Home with the switch does not say so.
- **Into the app's own folder.** A message for an installed app is in `.AppData/<app>/Received` before the app has it,
  sealed at rest for its owner.

`elastos:ui@0.2`, Bus v2 and `elastos:messaging@0.1` are unchanged, byte for byte, and so is the module interface.

Decisions, one line each. The key is the one behind a person's ID: a contact has it already. X25519, HKDF-SHA256 and
AES-256-GCM: all are in Home today. New keys for every stream and letter. Two Homes prove their keys inside the seal too,
so a connection cannot name another sender. A stream without its end is an error. Lengths of short letters are evened out.

## Where the keys are

`elastos home --browser` keeps the keys of a Home and its people in a [process of their
own](ARCHITECTURE.md#layer-2-home-host-and-shell-projections), the key keeper. The process that runs the code of the
pages has none of them. That is the same with the switch on.

One step of a seal needs such a key: what the two ends share. The keeper takes this step. Home asks for the keys of one
stream or one letter, and gets these and nothing that they were made from. Two Homes share the same secret every time, so
that secret would be as good as a key.

| Home asks | The keeper uses | It gives |
|---|---|---|
| This Home calls another one, or has its answer | the key of this Home | the key for that half of this one stream |
| Another Home calls this one | the key of this Home | the two keys of this one stream |
| A letter came for a person | that person's key | the key of its words and the one of its answer |

The keeper puts this Home's own name into its place itself, and it knows letters for two purposes only: a call and a
contact request. A key of a Home opens no letter, and a key of a person no stream. A person's key is there only while the
Home is open, so a locked Home opens no letter. A letter that nobody could open just now stays at the meeting point.
Each Home of a [household](NO_SUPER_USER.md) has a key keeper too. `elastos gateway`, `elastos serve` and Home with
`ELASTOS_KEY_KEEPER=off` have the keys in one process, as before.

This does not make Home's process harmless: it still reads what Home reads. What is not in it is a key that would serve
somebody afterwards.

## What it costs the owner

Both Homes need the switch. A message to a Home without it waits, and goes when that Home has it or the switch is off
again; after a day it reads as expired. Messages from such a Home still arrive. In Community the owner reads all, and
nobody there sees the owner or a new post of theirs. Public listings and requests need a meeting point with the switch.
Such a meeting point still serves Homes without it as before: they list themselves, ask and answer readably.
Looking after one Home from another needs the switch in both.

Each stream asks the key keeper once or twice more. A Home whose key keeper gives no answer reaches nobody until it does:
it never sends readably instead.

## Open questions

1. May a Community post, which is for everybody, stay readable? Today's answer is no, and it silences the owner there.
2. The connection still sees that two Homes talk, when, and how much. Should Home hide that too?
3. Signed downloads (ElastOS itself, published apps) and the notices about them are readable. They are the same for
   everybody. Is that right?
4. The meeting point keeps letters for a day. A Carrier only forwards data. Who may keep a letter for
   somebody who is away?
5. Letters use today's keys. Whoever keeps them could try a future computer on them. Should a person's ID get a second key?

## How to show it

With your own words. The first start compiles for some minutes, the next ones take a moment:

```sh
cd elastos
cargo run -p elastos-server --example sealed_letter -- "meet me at the harbour" "Divorce papers.pdf"
```

It sends one letter twice through a connection that keeps everything, and prints what that connection can find. Say: "The
first time it reads along. The second time it has only this." Then point at Cleo, who lives in the same Home as Ben.

With two real Homes on one computer: build `examples/sealed-connection/keeps_everything.rs`, sign, approve and choose it as in
[Connection modules](CONNECTION_MODULE.md), turn the switch on in both Homes, and write a message. Search for its words
in `kept-by-the-connection-….bin` in the folder for temporary files.

The proof with real Homes and the built-in connection is `sealed::tests` in `elastos-server`:
`a_connection_that_keeps_everything_finds_nothing_to_read`.
