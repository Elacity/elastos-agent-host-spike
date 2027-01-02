# Sell an app
<!-- walk: home -->

Home checks the buyer's pass when it installs a paid app and each time it opens the app.

**Sale walkthrough.** The installed test puts a pass up for sale and buys it on a test chain. It moves no real funds and does not verify a sale on Base.

Run `elastos capsule init pro-notes --paid`. In Home, open Marketplace, choose **Paid apps** and turn on paid apps. Put the pass up for sale under the name `pro-notes`. In the project folder, run `elastos capsule pass` to write the item into `capsule.json`. Then build, sign and [publish the app](publish.md). When a buyer gets the pass in Marketplace, Home installs the app. The [guide for apps](https://github.com/elastos/elastos-runtime/blob/main/docs/CAPSULE_AUTHORING.md#a-paid-app) gives the steps.

## Name the item

```json from=examples/developers/members/capsule.json
```

| Field | What it says |
| --- | --- |
| `chain` | The name of the chain in Home. For Base, use `base-mainnet`. |
| `contract` | The contract that made the item: `0x` and 40 small hex digits |
| `item_id` | The number of the item, as a decimal number without zeros in front |

The three stand in the signed manifest. Nobody can change them without your key.

## What Home does

1. Before the app starts, Home asks the chain whether a wallet of this person holds the item. Only wallets that Home knows to be theirs count.
2. A yes opens the app. A no opens nothing, and says so. If the chain does not answer, the app stays closed too: no answer is not a yes.
3. The app never learns which wallet it was, nor who the person is.

So the simplest paid app has nothing special in its source.

## Let the app check too

The starter that `--paid` creates checks the pass itself. In `src/lib.rs`, `Pass::of(MANIFEST)` reads the item from the copy of `capsule.json` in the app. When the app opens, `pass.check(home).await` asks Home for a fresh answer. The app shows its content only when the answer matches the item, the person and this start.

If the check fails, the starter shows the reason and a **Check again** button. The check is in `lib/elastos-pass`. The starter lists `elastos:access@0.1` in `wit_interfaces`.

Its content can still be read by somebody who takes the files apart, as with every program that people have on their own computer. Do not put a secret into it.

## Ask again while the app runs

A person can sell the item while your app is open. If that matters, ask Home again at the moments that matter, with [the proof of a paid item](interface-access.md):

```rust from=examples/developers/members/lib.rs part=check
```

Decide what a no means. Good apps let the person finish and save what is their own.

## Try it

```sh run
elastos capsule init members
cd members
```

This example uses the interface directly. Copy [the example](examples.md#members) into `src/lib.rs` and add its `access` field to `capsule.json`. In `wit_interfaces`, add `elastos:access@0.1` with the digest that `shasum -a 256 wit/access-0.1/package.wit` prints. Check the entry.

<!-- example: members -->
<!-- the proof of a pass -->

```sh run
grep access@ capsule.json
```

```text says
"elastos:access@0.1": …
```

```sh run
elastos capsule build
elastos capsule sign
```

```text says
Signed your app with your own key.
  bundle_cid:     <members-id>
```

Try the example on a new Home with paid apps off. Home keeps the files when you stage them. When you ask to install the app, Home tells you why it cannot check the pass.

```sh run
elastos stage-bundle dist/bundle --signature dist/bundle.sig.json
```

```sh owner="Install members 0.1.0." fails
elastos capsule install <members-id>
```

```text says
Error: Home declined. This Home cannot check the pass for this app. The app was not installed.
```

The example above checks the refusal with paid apps off. To install your own paid app, turn on **Paid apps** in Marketplace and use the wallet that holds its pass. The example item is separate from the pass you put up for sale.
