# Copies that a person owns

First version for review. It is switched off in every Home, it
works with a test register and test coins only, and nobody has approved it yet.
How to show it: [examples/owned-copies](../examples/owned-copies/README.md).

## The idea

The Elastos white paper, *The Elastos World Computer* (abstract and section
5.1), describes limited editions of apps and content. Each copy has a distinct
identity, like a numbered book or DVD. People can own and trade scarce copies.
A purchase should last even if its vendor closes.

On a PC², a developer can publish an AppCapsule as an independent digital
good for public trade. Ordinary PC copies can be identical. Here each copy
has its own identity. The Runtime checks the access NFT before startup. The
capsule then asks the Runtime for proof and checks the ticket for the maker.
Neither side can assume the other is legitimate.

The paper leaves the rules for loans, gifts, resale restrictions and the
maker's share of a resale open. This version proposes rules for them.

## What Home has today

- A signed app can name one item (`access`). Home checks before each start that
  the person holds it, and the app can ask Home for a signed proof while it runs.
  See [Protected content](PROTECTED_CONTENT.md).
- Marketplace buys such an item with the person's Wallet on a real chain.
- The item is one of many equal ones. It has no number, and Home can neither
  give it away nor lend it nor sell it on.

## What this version adds

- **Numbered copies.** A maker signs an *edition*: a title, how many copies, a
  price, and what an owner may do with a copy. The terms never change afterwards,
  and no entry exists that takes a copy back.
- **Give, lend, sell on.** Only when the edition allows it. A gift or a loan
  changes nothing until the other person takes it, so a mistake loses no copy. A
  loan ends by itself. Until then only the borrower can open the copy.
- **Checked twice.** Home checks before the start. Then the copy's own small
  system asks Home again with its own challenge, opens only for the number that
  Home signs, asks again every minute, and closes at the end of a loan.
- **The maker is not needed.** All checks read the register. Neither the maker's
  Home nor the maker's key takes part after the edition is made.
- **Works like apps.** A poem or a film is a capsule with its own viewer, so the
  same rules hold for it. The example has one work and one app.

## Decisions, one line each

- The switch is `elastos config set owned_copies true`. Off, Home answers as before.
- The register is a file of hash-linked entries, not a chain. It stands in for one.
- An item on the chain `owned-copies-test` is a copy; no other chain changes.
- The maker's key gives the edition its address, so nobody else can issue it.
- The holder is the person's signed profile, as in the proof that exists.
- The number travels inside the item name of the existing proof. No interface changes.
- Of a person, the register keeps the profile, and which copies, prices and times go
  with it. Everybody who can read its file can read that.

## Open questions

1. May a maker forbid giving away, lending or selling on, or does owning a copy
   always include them?
2. Does lending belong to it at all, and may a lender end a loan early?
3. Does the maker get a share of a resale? This version lets the maker set 0 to 50
   percent before the first sale.
4. Which chain holds the copies, and does the chain or a group of nodes prove them?
5. A publisher can withdraw an app for safety, and then it no longer starts. Does
   that hold for a copy that somebody owns?
6. Does a copy cover later versions? Here it does while the maker names the same
   edition.

## What this version does not do

- It uses no chain, no wallet, no real money and no new key. Whoever can write the
  register's file can change it. A real chain asks for the owner's signature.
- Two Homes share a register only when both name the same folder
  (`owned_copies_register`), which is meant for one computer and for tests.
- The test register ends at 5,000 steps. After that every copy still opens, and none
  changes hands.
- It trusts the clock of the computer for the end of a loan.
- It does not bring the app's files to another Home. A person who gets a copy
  needs them from Marketplace or from the giver.
- Home adds a paid app only for an owner who has a copy at that moment. After that
  it opens for everybody on this Home who has one.
- An open copy that was given away closes within a minute, not at once.
