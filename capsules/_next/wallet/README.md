# Wallet, the sealed app

A program in its own worker. Home draws its screen (`elastos:ui@0.3`), keeps the
addresses and the keys, and signs. This program shows what Home's service
`wallet` tells it and passes on what the person chose. The operations and what
Home asks each time stand in [docs/UI_V03.md](../../../docs/UI_V03.md#wallet).

| File | What it holds |
| --- | --- |
| `src/app.rs` | the state, and what each event changes |
| `src/screens.rs` | every screen and every row |
| `src/data.rs` | addresses, coins and wallets, made from Home's records |
| `src/asked.rs` | requests and what became of them, in words |
| `src/lists.rs` | the long lists, sent in parts |
| `src/tests.rs` | Wallet against a Home in memory, with Home's own screen rules |

Build: `scripts/build-component-capsule.sh capsules/_next/wallet`.
Test: `cargo test --manifest-path capsules/_next/wallet/Cargo.toml`.

## What it never sees

- A key. Home's own page shows a recovery key and asks for one.
- The passkey, a sign-in or an address of Home's pages.
- A yes. A payment, a signature and a removal happen in Home's own question,
  which shows the same words again, whole.

## What has to be read

What became of a payment, an answer that got lost and the advice to save a new
Recovery Kit stand in a page over everything else (`told` in `src/app.rs`). Only
the person closes it, a second one stands beside the first, and a form below
keeps what was typed. A form goes when its address has changed; a payment that
Home sends stays until Home says what became of it.

Home's rail and its other apps send a person to a request or an address with a
start value. While a form is open that waits until the form is closed.

## The three connections to other wallets

| Wallet | Where its step runs | Why |
| --- | --- | --- |
| MetaMask and others like it | Home's own page (`home-wallet-connector-host.js`), after Home's question. No page of its own | A browser extension gives its object only to a page that the browser opened. A sealed app has no page, and an inner page without an origin gets no object. |
| UniSat | the same | the same |
| WalletConnect | [sealed WalletConnect](../../wallet-walletconnect/sealed/README.md) | Wallet opens the connector with a request ID or a start value. Home owns the connection to the phone and the question. The sealed service calls are OPEN. |

MetaMask and UniSat have no package of their own. `wallet-metamask` and
`wallet-unisat` stay the names of their connections in Wallet.
