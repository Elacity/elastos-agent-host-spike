# Goods that still work in twenty years

A first version for review, made after the freeze of ElastOS 3.0. Everything a
person could notice is off until the owner turns it on:
`elastos config set lasting_goods true`.

## The idea

A purchase should keep working for years, even if the vendor closes. The
Elastos white paper, *The Elastos World Computer*, explains why compatibility
matters. Computers update at different times, so a new version of ElastOS
should still run older goods.

A DigitCapsule needs a WebAssembly environment, a memory allocation and
WebSpaces for resources. The design gives the sandbox a small, defined set
of system calls for contact with the outside world. The goal is to keep the
PC² host's set of calls fixed for the life of the system.

## What Home has today

- An app names each interface it uses by version and SHA-256, and gets exactly
  those. After 3.0 a change gets a new version beside the old one
  ([Bus v2](BUS_V2.md#versions-of-the-app-interface)). Until now this was a
  sentence, and no check held a later version to it.
- An app is a folder with a name made from its bytes and a signature beside it.
  A start reads only this computer.
- Home asks each maker once an hour what they withdrew. When nobody answers, it
  asks again later and says nothing to the owner.
- `elastos stage-bundle` stores an app from a folder. No command makes such a
  folder from an installed app.

## What this builds

| Part | Where | What it does |
| --- | --- | --- |
| The shelf | `elastos/goods/3.0/` | Real apps, built and signed with ElastOS 3.0.0 by a key that was then thrown away. With each lies a tape: what Home told the app, and every byte it answered |
| The check | `elastos/tools/lasting` | Plays each tape on the program that runs apps in this version. One changed byte fails the test |
| The rule and its tool | `scripts/lasting-check.py` | Tells a developer in a second, without a compile, which frozen interface a change breaks, which goods use it and where the change belongs |
| A copy to keep | `elastos lasting keep`, `check`, `open` | Puts an installed app and its signatures into a folder. Another Home checks and installs it and asks nobody but its owner |
| Clear words | Marketplace, `elastos lasting list` | Says since when a maker has not answered, and that the app goes on working |

The rule: **what 3.0 froze stays as it is, byte for byte, in every later version.
A change is a new package beside it. A limit may rise and never fall.**

Decided by us, one line each:

- The tape holds the words of the interface, not of our wire, so the wire may
  change and the tape stays.
- A tape is played on the engine that runs apps in Home, not on a copy of it.
- A copy is a plain folder with a text that says how to check it by hand, so it
  can be read without ElastOS.
- Opening a copy needs the owner's approval of the maker's key and of the app, as
  every app does. A copy brings no right with it.
- A copy does not say where its maker can be asked, because that address belongs
  to the maker's computer. Home knows it again after the owner installs an app
  that this maker offers in Marketplace.
- A maker counts as silent after 30 days on which Home asked in vain. Days on
  which this Home was switched off blame nobody.
- Home says "may be gone" after a year, never "is gone". It cannot tell a maker
  who left from its own broken line.

## Open questions

1. **May a maker take back what was sold?** Today Home closes an app that its
   maker withdrew, also one that a person paid for. A shop cannot take a book
   back.
2. **Does the promise reach back?** Apps of 2.0.2 use an interface that ElastOS
   stops taking on 31 March 2027.
3. **A paid good asks a chain or a group of nodes for proof.** What shall it do
   when none of them is left?
4. **An app that talks to people needs the other side.** Is a chat a good that
   lasts, or a service?
5. **Signatures age.** Shall Home put its own seal on a copy it checked, so that
   the copy stays trusted when today's signatures no longer are?
6. **Who holds the shelf** when the people who made it are gone? The Elastos DAO?

## How to show it

[examples/lasting-goods](../examples/lasting-goods/README.md): a calendar whose
maker is gone, in five steps.
