# Two libraries that know each other

This historical walkthrough describes the earlier messaging interface.
The app sends a contact ID as text. The current builder refuses that form.
For a working example of the person handle, see [Postcard](../examples/developers/postcard/lib.rs).

Two Shelves is an example outside the release. The code is in [examples/two-shelves](../examples/two-shelves/README.md),
and the maker's way through it is in
[An app, a module of another maker and an agent](GUIDE_APP_MODULE_AGENT.md).

Two people each keep a book shelf on their own computer. When both want it, a
module that somebody else made finds links between the two shelves and says why
each one is there. A helper that may only read answers questions about them.

## The idea

The Elastos white paper, *The Elastos World Computer*, separates delivery
from storage. Carriers move data in transit. WebSpaces keep persistent data
as files. An agent can use only the permissions its owner grants.

Two book shelves illustrate how those rules work together.

- The `localhost://` WebSpace represents the user's home directory. It holds
  files, wallets and data for roaming and spooling.
- MicroVMs can reach each other by DID. Friends can share files through a
  `did://` WebSpace by granting capabilities.
- DigitCapsules communicate through ElastOS. A capsule's loader checks each
  part and asks ElastOS to run the approved code at full speed in its own
  protected space. ElastOS refuses a part with a different fingerprint.

## What Home has today

- An app reads and writes a file only with a right that its person gave in Inbox.
- An app can bring sealed parts. A part gets bytes and gives bytes back. It has
  no files, no clock and no way to call Home. Home runs it only when its bytes
  are the ones that the app's signature names.
- Home refuses a part that carries a signed record of another publisher inside.
- An app can send a text of up to 32 KiB to an accepted contact of its person.
  A file named in a message brings no right to that file.
- An agent with an identity of its own must come with the Home release, works in
  a folder of its own, and writes only what its owner approves.

## What this example builds

- **Two Shelves**, an app. The shelf is a file in the person's own Documents.
  Each book is private until its owner opens it. Only open books are sent.
- **Common Threads**, a module of another maker. Its maker's signed record lies
  beside it, not inside it. The app checks that record, and only then asks Home
  to run those bytes. The module gets two lists of books and no names of people.
- **Shelf Reader**, a helper that asks for one right: to read one file. It
  answers from that file, names the books it used, and says so when the file
  does not hold the answer.
- **One switch**, "Compare with a friend", off in a new shelf. While it is off, no book is
  sent, no message is taken, the module does not run, and the helper's file holds
  no book.

Nothing in Home changed for it, and no interface that freezes with 3.0.

## Decisions, one line each

- The other maker's record lies beside the module, because Home refuses it inside.
- The app checks the maker, and Home checks the bytes: two checks, as in the note.
- A copy of the open books travels in a message, because a right to a file on
  another computer does not exist yet.
- The helper runs for the person, not as an agent with its own identity, because
  Home shows no screen of such an agent and takes none from another maker.
- The helper uses rules and no AI model, because running a model needs more than
  the right to read.
- A message for another app is left alone: this app stops listening and says so.

## Open questions

1. Should a friend's shelf stay on the friend's computer, and be read there with
   a right, instead of a copy that travels? A copy that was sent cannot be taken
   back for certain.
2. Should Home itself show who made each module, or is the app's word enough?
3. Should a call name a service of a person, so that a message reaches the right
   app? Today any app of that person with the right may take it.
4. Is a program that a person opens, with the right to read only, an agent,
   or does an agent always have an identity of its own?
5. Who pays the maker of a module that works inside another maker's app?
