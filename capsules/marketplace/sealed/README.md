# Marketplace

A sealed app with the larger screen, `elastos:ui@0.3`. It shows the apps, the
models and the protected items of this Home, and what others offer. It has no
address, no key and no storage: everything comes from Home's service `catalog`,
and everything a person decides goes there as a request.

| File | What is in it |
| --- | --- |
| `src/market.rs` | what the app knows, what a person did, what it asks, what came back. It never waits |
| `src/view.rs` | every screen, row and sheet |
| `src/app.rs` | the worker: the questions as tasks, the rows that changed, the time |
| `src/store.rs`, `src/media.rs` | reading Home's answers |
| `src/pass.rs` | the pass of a paid app: its price, a press on Buy, and what became of the money |
| `src/copies.rs` | numbered copies, while the owner has them switched on |
| `src/watch.rs` | asks about items in view: a few at a time, and again after a while |
| `src/words.rs` | prices, sizes and names |

What Home decides, and the app cannot: the question before an app or a service is
installed or removed, the owner's yes to a publisher, to an address and to the
default hosting pool, the payment in Wallet, and who may open an item.

A purchase belongs to one account and one asset (`Listing::deal`). While it goes
on nothing else can be bought in its place. When Home's answer is lost, when only
the person's own wallet knows more, when 15 minutes are over, or when another
account is in use, the app stops asking and offers "Check status": the same
request, sent by a press. The answers and the words of the refusals are
in `elastos/crates/elastos-server/src/api/gateway_catalog_service.rs`; the list
of operations is in `docs/UI_V03.md`.

A start value `{"category": "models"}`, with `"model_cid"` for one model, opens
the models. `{"listing_uri": "…"}` opens Media with that listing: `elastos://…`,
`ipfs://…` or a page of `https://base.ela.city/`. Nothing else is taken from it.

Build it with `scripts/build-component-capsule.sh capsules/marketplace/sealed`
and test it with `cargo test` in this folder. `wit` leads to the interface
files of the repository.

Its screens are drawn in Home's own page by
`node --test scripts/sealed-marketplace-screens.test.mjs`, from `screens.json`,
which the app's tests compare with what the app says. Path 25 of
`scripts/v3-installed-binary-acceptance.sh` uses it on an installed Home, click
by click.

Source setup and release packaging use this folder by default.
