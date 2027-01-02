# Publish an app
<!-- walk: friends -->

You publish an app from your own Home. Other people find it in their Marketplace, and their Home fetches it from yours. There is no shop in between and nobody who has to allow it.

## What people see

- The name, the version and the description from `capsule.json`
- What the app may ask for, as sentences
- Your publisher key, as a short row of digits and letters, the fingerprint

Before the first app of yours, a person approves your key in their Home. So tell people your fingerprint where they know that it is you: on your own page, or in person.

## Get ready

```sh run
elastos capsule init lists
cd lists
```

Copy an app into it, for example [the shopping list](examples.md#shopping), and say who you are and what it does:

<!-- example: shopping -->

```json merge=capsule.json
{
  "author": "Ada",
  "description": "A shopping list for one screen",
  "version": "1.0.0"
}
```

```sh run
cargo test
elastos capsule build
elastos capsule sign
```

```text says
Signed your app with your own key.
  bundle_cid:     <published-id>
```

Preview the shopping list in the same project folder.

```sh preview
elastos capsule dev
```

<!-- screen: Shopping | Add something -->
<!-- type: add | milk -->
<!-- screen: milk | Got it -->

Add milk to the list. When you see **Got it**, press Ctrl-C in the terminal to end the preview.

<!-- stop the preview -->

To [install it in your own Home](files.md#try-it), start at `elastos stage-bundle` in the `lists` project. Use the `bundle_cid` from `elastos capsule sign` in place of `<diary-id>`.

For a [paid app](paid.md), use a Home with a wallet that holds the pass. Turn on **Paid apps** in Marketplace. In your project folder, follow the [installation steps](files.md#try-it) from `elastos capsule sign` onward. Use the ID of your signed app in place of `<diary-id>`. Open the app from Home to see the paid screen. The separate preview in `elastos capsule dev` cannot check a pass.

## Your publisher key

```sh run
elastos keys publisher
```

```text says
publisher key: <publisher-key>
DID: <your-key>
fingerprint: <fingerprint>
```

The long name in the second line is your public name as a publisher. The file in the first line is your secret key.

**Keep a private copy of the whole folder that holds the key, and make a new one after each app that you publish or withdraw.** Your Recovery Kit does not contain it. Without the key you can never update or withdraw your apps. The folder also holds your list of apps, and other Homes refuse a list that does not go on from the last one they read. On another computer, put the folder back before you sign anything.

## Publish

Your Home has to have started once.

```sh run
elastos publish dist/bundle --bundle --key "<publisher-key>"
```

```text says
Signed a copy of your app with your own key. Your folder is unchanged.
  bundle_cid:     <published-id>
  signer_did:     <your-key>
Published. Other people see it while this Home is running.
```

Home signs a copy. For this list, the published ID matches the ID from `elastos capsule sign`. Save the `bundle_cid` under “Signed a copy” for each version. You need it to [withdraw the app](withdraw.md).

People see the app while your Home runs, and they get it from there. An offer counts for a day; your running Home renews it by itself.

## What happens at the other end

Your friend opens Marketplace, finds `lists` and reads what it may ask for. Install asks first about you. Your friend compares the fingerprint, approves it with their passkey, and presses Install again.

<!-- the friend installs: lists | 1.0.0 -->
<!-- the friend has: lists | 1.0.0 | <published-id> -->
<!-- open in Home: lists | friend -->
<!-- screen: Shopping | Add something -->
<!-- type: add | milk -->
<!-- screen: milk | Got it -->

Their Home checks everything again: your signature, the app's own signed record, each byte, and that the app asks for nothing that no app may have. Then it opens the app once in a closed box, and only then it is installed.

## When somebody cannot install it

| Marketplace says | What it means |
| --- | --- |
| Your Home was not reached | It is not running, or both computers cannot reach each other now. |
| An app with this name is there already | Names are first come, first served in each Home. Choose one that says who you are. |
| The app cannot open | It ended before its first screen. Try it in the preview. |

[Every refusal](refusals.md#installing-updating-and-removing) has the exact words.
