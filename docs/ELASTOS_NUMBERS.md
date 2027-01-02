# Elastos Numbers: call a person, not a place

Numbers are off by default. The [call-by-number example](../examples/elastos-numbers/README.md)
uses the earlier messaging interface. It sends a number as text, which the
current builder refuses. The [current example](../examples/developers/postcard/lib.rs)
uses a person handle.

## The idea

The Elastos white paper, *The Elastos World Computer*, describes how a mobile number, DID or Elastos Number
can identify a person. The Carrier resolves that identity to the current device and network and checks
whether the person can be reached. A call could ring all their devices at once.

MicroVMs can address each other by DID. A short number, like an X or QQ number, is easier to enter.
The proposed format uses 8 or 12 decimal digits in groups of four, such as 1234-5678 or 1234-5678-9012.
The Carrier looks up its routing address from the number. The issuer could reserve premium numbers for sale.

A personal site on a PC² should register a number or, preferably, an Elastos ENS name and renew it yearly.
An app supplies a service and number, for example `elastos://messaging:1234-5678`. The person can use one
Carrier or subscribe to several. The app leaves Carrier selection to the system.

## What a person has

- **Off is the start.** The owner chooses in System, About, Elastos Numbers who keeps the numbers: nobody, this Home, another Home
  (by its ID), or the connection in use, when its module keeps a book. `elastos config set elastos_numbers off|here|<ID>|connection`
  does the same. Off: nothing here exists, and a number is refused as before. Numbers that were given out are kept.
- **Your number.** System shows it, gives one, takes it back, and passes it on to a contact. People shows it beside your ID.
- **Adding somebody.** Add in People takes a number in the same field as an invite or an ID. It says who that is and how their ID
  ends, and asks them only after a second press. The request is for the person who was shown, where they were then: when the
  number went to somebody else or they moved in between, nobody is asked. A text that Home could not use is in the field again.
- **Writing to somebody.** An app holds a person as a handle that Home gave it and names nobody by a text
  ([Bus v2](BUS_V2.md#messages)). So where a person types a number for a message is open: Home's own list of contacts
  (`people.choose`) is the place for it. Test apps of the earlier form of the interfaces still send to
  `elastos://messaging:1234-5678`. A number finds a person and gives no right to reach them: Home sends to accepted people only.
- **Calls, email and streams.** Where the owner also turned the [command set](COMMAND_SET.md) on, an app asks for
  `elastos://voicecall:1234-5678` and dials `1234-5678`. The person reads in Inbox which contact it is. The yes is for that
  contact and not for the number: a number that is passed on takes no right along.

## The record

Two signed papers. The *card* says: this number belongs to this ID, it is at this turn, it holds until then. Whoever issues numbers
signs it. *"I am here"* is signed by the person's device, together with the Profile that names the device.

- **It changes.** The turn counts every change: taken, given back, taken again, offered, passed on. A word about a change names the
  turn that it knows, and one that knows an older turn changes nothing. No clock decides which of two is the later one.
- **It is passed on** only by its owner's signed word for one contact. It stays the owner's until that contact takes it, and the
  owner can think again until then. The last eight such words stay with the number, so that everybody can follow it.
- **It is withdrawn.** A number that is given back leads nowhere at once. Nobody else ever gets it. The same person may take it again.
- **It runs out** after a year without a word of its person. "I am here" holds for three days and is said again every half hour,
  and with it the card is renewed. A person who comes back after more than a year still has their number.
- **It follows the person.** Every device that the newest Profile names may say "here", and a message rings all of them. An older
  device can no longer say it. Which Profile is the newest is decided as everywhere in Home.

## What Home believes

| Who could be wrong | What Home does |
|---|---|
| Somebody mistypes | The last digit is a check digit (Damm). It finds every single wrong digit and every swap of two neighbours. |
| Two numbers look alike | A book gives out no number that differs from another one in fewer than three digits, has the same groups in another order, or begins or ends with it. A number from elsewhere that nearly is one you know is told as that. |
| An app tries numbers | It hears of contacts only, and after 10 numbers in an hour that lead to none of them it is told to wait, also when somebody has them. Its person can still look up others. |
| Somebody takes a name that is not theirs | Home says "calls themselves", and shows the end of the ID to compare. A contact has the name that you know. |
| Somebody collects numbers | One number in use for each person and three at rest. Only people whom the keeper's Home accepted. Easy numbers are held back. 30 numbers that nobody has in an hour. |
| The keeper of the book leads a call to another device | It cannot: only a device that the called person named can say "here". |
| The keeper shows an older card | Home remembers the turn that it saw and refuses an older one. |
| The issuer gives your friend's number to somebody else | Home remembers whom a number led to. Another person counts only with the signed word of the one before, and not with one that they took back or that was used before. Without it nothing is sent; System shows who it was and who it would be, and the person decides. |
| The issuer invents a person for a new number | Home takes a number that it never used only when its person's own device says so. |
| The book is put back from an older copy | The person's own device knows the later turn, and the book takes it from there. When the person has another number in use by then, that one stays in use and the older one rests. A number that the book has for nobody or for somebody else does not rest: nobody could take it again. |
| Two windows change the same number | One thing happens after the other for each person, from the question to the book until its answer is kept. So no answer comes late. |
| A person takes a number that another device of theirs offers to somebody | A card does not say so. Home keeps it only together with what the book has of the person. When the book falls silent in between, Home says that and keeps nothing; whoever asks again gets the same number. |
| A person looks at an older window, or at a number that went on since | Whoever acts on a number says whom, or which number, they saw, and whoever takes one says who offered it. Home asks the book at that moment. When it names another person, another device or another number by now, Home does nothing and says so. |
| A person has moved to another device | An answer with an older Profile than one that Home saw of this person, by whatever number, does not say where they are. Without a device in the answer nothing is sent, also not to the one that the contact's Profile names. So far a call or another command reaches only the device of that Profile. When the number leads to other devices, the call is refused, and so is an app that asks for the right by the number. |
| Somebody takes a number while its owner looks at People | Home asks the book when People opens and once a minute after that. People shows a number only when the book and this device say the same and that is at most a minute and a half old. Else nothing is said of who can find the person. |
| The keeper does not answer | Nothing is sent, asked or handed over, and Home says that the number could not be looked up now. What Home knew last of a person's own number stays on the screen, with the time that it is from. An own number that Home cannot read is "not known now", not "none". |

**What this cannot see:** an issuer who tells two callers different things about a number that both use for the first time. They find
out when they compare the end of the ID. Only a public record ends that. A number that somebody took after the book's last copy is
gone from a book that is put back; its person sees that nobody finds them by it, and can give it back and get another one.

## Who issues numbers

**Today it is a stand-in.** The Home or the module that keeps the book also issues. The numbers are registered nowhere, cost nothing, and two
Homes may give out the same one. Every card says `stand_in`, and System says it.

1. **One plan, many issuers (recommended).** As with telephone numbers: one short signed list says which first digits belong to which
   issuer, and each connection gives out its own block. Every number exists once in the world, issuers compete, and a person asks one
   connection. Somebody has to keep the list. Several people of the community should sign it together.
2. **A public record on the Elastos chain.** Everybody can check it, no issuer can tell two callers different things, and a yearly fee
   or an auction of premium numbers is easy. But each number costs a transaction, and everybody sees which ID has which number.
3. **Each connection for itself.** It works today and needs nobody. The same number may mean two people at two connections, and nobody
   notices a connection that lies to a new caller.

Recommendation: 1 for everybody's numbers, and 2 for the list itself and for premium numbers. That keeps the idea of the white paper: the
number decides where the call goes.

The code takes any of them. `Issuer` chooses and signs a number; `Authority` says whom a card is believed from, and until when. A key, a
`Plan` with blocks and a `Record` are there and go through the same lookup in the tests. Home uses the key. A choice of 1 or 2 changes one place in
Home, `Desk` in `numbers.rs`, and needs the key of the list or the address of the record.

## Decided here, one line each

- Start values 7 (8 digits) and 9 (12 digits), so that 1234-5678 and 1234-5678-9012 are well-formed. Nobody gets those two.
- One spelling in an address, groups of four with a hyphen. A person may type spaces or leave the hyphens out.
- Home asks the book for every call, so a number that was given back leads nowhere at once. What it remembers is for the screen and
  can only refuse. When the keeper is silent, nobody can be reached by number. By their ID they can.
- An answer from a new device counts when the contact's own key signed a later Profile that names it, while both Homes have numbers on.
- A number belongs to one connection and one issuer. After a change the person has another number there, and the first one waits.
- A module that keeps the book exports one more function, `elastos_carrier_numbers_v1`. Version 1 of the module interface is
  untouched. Its publisher signs the cards: the same key that the owner approved.
- A Home with the first version of this and one with this version do not read each other's answers. Both say that the number could not be
  looked up. A book and an own number of the first version are read on.

## Open questions

1. Is a number the same person at every connection, as with phone numbers, or does each have its own? Built: its own. Form 1 above makes
   it the same.
2. Is the last digit a check digit? Built: yes, so 0000-1235-5678 is refused. Without it one wrong key leads to a stranger, and with
   it only one number in ten exists, which nobody misses with 12 digits. The price: whoever buys a premium number does not choose its
   last digit. If every number should exist, the check goes out in one place (`from_digits`), and what People says before it asks is
   all that is left against a mistake.
   And is 0000-1235-5678 the same as 1235-5678? Built: no, and numbers that begin with 0000 are not given out.
3. May a number that was given back go to somebody else, and after how long? Built: never.
4. May a person pass their number on, or sell it? Built: to a contact, without money.
5. Who may look a number up: anybody who knows it, or only accepted people? Built: only accepted people.
6. Should an app see whether a person can be reached? Built: no, only the result of a send.
7. When a number is passed on, may an app that was allowed to call it go on with the new person? Built: no, it asks again.
8. Must a personal website have a number or an ENS name? Not built: a number leads to a person, not to their
   website, and no name of the chain is read here.

## Tests

- `cargo test -p elastos-number`: the number, the book, the papers and the three forms of issuing.
- `cargo test -p elastos-server numbers`: two and three Homes in one process, a lying issuer and a silent keeper among them, and an
  app that asks, writes and calls by number.
- `examples/elastos-numbers/check_homes.py` describes a three-Home trial. Its app build
  uses the earlier interface, so the script cannot complete that trial with the current builder.
