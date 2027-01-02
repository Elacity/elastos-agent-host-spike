# Paid apps that do not have to believe their Home

First version for review. It is proven with a chain inside the
tests. No Home is a witness until its owner turns that on, no app of ours names
witnesses yet, and nobody has chosen the first real ones.

## The idea

The Runtime checks ownership before it starts a paid app. The app checks
again. Neither can assume that the other is legitimate. The app issues a
fresh challenge so that it can verify a current proof from the chain or a
group of nodes.

Previously the app relied on a proof signed by its own Home. It can now
name the nodes it trusts to provide that proof.

## The form

```json
"access": {
  "chain": "base-mainnet",
  "contract": "0x…",
  "item_id": "7",
  "witnesses": [
    {"key": "did:key:z6Mk…", "address": "https://one.example"},
    {"key": "did:key:z6Mk…", "address": "https://two.example"},
    {"key": "did:key:z6Mk…", "address": "https://three.example"}
  ]
}
```

1. **The names stand in the signed app.** 3 to 7 nodes, each with one key and one
   address of its own. The app has its `capsule.json` compiled in and reads the
   names there, never from Home. `elastos_common::access_witness` counts.
2. **Home checks first,** as for every paid app, and starts nothing without the pass.
3. **The wallet says yes once.** Who holds an item is public, so a node wants to
   see that the wallet belongs to this person. Wallet shows one text: this Home may
   open this item, until a day 30 days from now, no money moves, the nodes see the
   wallet. Home asks again when it is over or when the pass is in another wallet.
4. **Every check is a new question.** The app makes 32 new bytes. Home sends them
   to all nodes, with the item, the start, the person's name for this start and
   the wallet's yes, signed with its own key.
5. **A node looks for itself,** with the chain servers that its own owner chose. It
   signs only for a wallet that said yes to exactly this Home and item and that
   holds the item now. It signs the same statement that a Home signs for its own
   apps (`elastos.access-proof/v1`), which ends after a minute.
6. **More than half have to say yes.** The app counts names from its own list, each
   once, and only answers to its own question.

The interface `elastos:access/proof@0.1.0` does not change. An app with witnesses
calls `check` again with the same bytes, and every answer is of another node.
`elastos/tests/fixtures/components/bus-v2-witnessed` is the smallest such app.

## Be a witness

```sh
elastos config set paid_witness true
```

This Home then answers at `/api/paid-witness`. Its address has to be reachable for
others and stand in `gateway_allowed_hosts`, it needs the settings of the chain, and its owner allows the chain's
addresses as usual. The public name that apps have to use is the Home's own. The
node learns which wallet opens which app and when. It keeps no record of that.

## What each case does

| Case | What happens |
| --- | --- |
| One of three nodes is silent or wrong | The app opens |
| Two of three say no | The app says that the person does not hold the item |
| Too few answer | "Could not find out", which is neither a yes nor a no. The app does not open |
| The owner has not allowed the address of a node | Home names the address |
| Home has no connection | The app does not open, as today: Home cannot ask the chain either |
| The yes of the wallet is over while the app runs | The next check says so, and the next start asks the wallet |
| Only a wallet that is a contract holds the pass | It cannot say yes in this form. Home says so. When an ordinary wallet of the person holds the pass too, that one is asked |
| An app without witnesses | Everything as before, to the byte |
| A Home older than this one | It does not know the field and refuses the app, instead of opening it unchecked |

## What it does not do

- Whoever runs an app on their own computer can change that computer, and the app
  too. Then no check inside the app counts any more.
- The question of an app is only as fresh as its Home. The random bytes, the name of
  the start and the person's name for it all come from Home. A changed Home can give
  an app the same ones again, with the answers that the nodes gave in an earlier,
  honest start. The app cannot see that, and a new version of the app does not end
  it by itself. So the nodes stop a Home that never had a yes for this app. They do
  not stop a changed Home that has the recording of one.
- The content is in the app's file, and whoever can read files can read it. Do not
  put a secret into an app.
- Whoever holds the pass can say yes for the Home of a friend.
- More than half of the nodes together can let anybody in, or nobody. The publisher
  chooses them, and everybody can read who they are.

## Why not a proof out of the chain itself

Paid items are on Base, a second layer. What proves its state to a small program
stands on Ethereum, hours to days later. Ethereum's own proofs need a kind of
signature that none of our packages has. "Has access" is a program on the chain and
not a value in a table, so the app would have to run that program over proven data.
And it would still need the yes of the wallet. Asking several chain servers through
Home does not help either: they do not sign their answers, so Home could write them.

## Open

- Who runs the first real witnesses.
- Content that stays locked until the nodes agree. A node that says yes could later
  hand out a part of the key as well. Then a person who never held the pass cannot
  read the content even on a changed computer.
