# Messages to people
<!-- short: Messages -->
<!-- walk: friends -->

`elastos:messaging@0.1`. An app sends a message to a contact of its person, and hears of the ones that come in. The person chooses who gets it, in a list that Home shows. The app gets a name to show and never learns who that is or how they are reached. Home finds the way, tries again when the other Home is off, and says who the sender is.

Both people need a Home, and they have to be contacts of each other in People.

<!-- start your Home and a friend's -->
<!-- you and your friend are contacts -->

## Add the package

```sh run
elastos capsule init postcard
cd postcard
```

Copy [the example](examples.md#postcard) into `src/lib.rs`, and its three `asks` into `capsule.json`. Its last line says `export_app!(Postcard, messages);`. The app now calls a package that its manifest does not name, and the build says which line is missing:

<!-- example: postcard -->

```sh run fails
elastos capsule build
```

```text says
Error: component import elastos:messaging/types@0.1.0 is not pinned. If the app needs it, add this line to wit_interfaces in capsule.json: "elastos:messaging@0.1": "<messaging-digest>"
```

```json merge=capsule.json
{
  "wit_interfaces": {
    "elastos:messaging@0.1": "<messaging-digest>"
  }
}
```

## people.choose

```wit from=elastos/wit/packages/messaging-0.1/package.wit item=choose
```

```rust from=examples/developers/postcard/lib.rs part=choose
```

A person is a handle, as a right is: Home gave it to this app for this run. It gives no right to write to them. Two things can be read from it: `name`, as your person calls them, and `conversation`, a word that you may keep.

## people.again

```wit from=elastos/wit/packages/messaging-0.1/package.wit item=again
```

A handle ends with the app, and the conversation does not. Keep its word in your saved data. The next time, `home.person_again(&word)` gives the same person, as long as they are a contact. The word is another one in every app, and nobody can be reached with it by itself. The app library asks for you when you send to a word that you kept.

```rust from=examples/developers/postcard/lib.rs part=again
```

## inbox.send

Sending, receiving, and telling that a message was shown are three permissions. The app asks for each when it is first needed, keeps it while it runs, and lends it to each call:

```rust from=examples/developers/postcard/lib.rs part=keep
```

```wit from=elastos/wit/packages/messaging-0.1/package.wit item=send
```

```rust from=examples/developers/postcard/lib.rs part=send
```

- `body` has at most 32 KiB.
- `attachments` names up to 16 files that this app may read. The other person gets the names. No file and no right goes along.
- The answer is the name of the message. Your own Home has stored it by then and takes care of it, also after a restart.

## inbox.next-event

```wit from=elastos/wit/packages/messaging-0.1/package.wit item=next-event
```

```wit from=elastos/wit/packages/messaging-0.1/package.wit item="variant inbox-event"
```

The app library waits beside the other events. Your app says with which right, and gets one message or one piece of news at a time:

```rust from=examples/developers/postcard/lib.rs part=receive
```

- When `on_message` returns, the app is finished with the message. So keep what has to last before that.
- An app that ends earlier gets the same message again when it is opened.

## What became of a message

```wit from=elastos/wit/packages/messaging-0.1/package.wit item="variant delivery"
```

| Word | What it means | What it does not say |
| --- | --- | --- |
| an answer to `send` | Your Home has the message on its disk. | That the other Home is on. |
| `waiting` | Not there yet. Home tries again after 15 seconds, then less often, at least every 5 minutes. | When it arrives. |
| `delivered` | The other Home has it on its disk. | That anybody saw it. |
| `shown` | An app there had it on the screen while the person looked, and they let it say so. | That they read or understood it. |
| `failed`, `expired` | Your Home has stopped, for the reason in the text or after 7 days. | That it did not arrive: only the answer may have been lost. |

No screen may say more than that. When it stays at `delivered`, the other person may not allow more, and nobody tells you.

```rust from=examples/developers/postcard/lib.rs part=say
```

## inbox.look-up

```wit from=elastos/wit/packages/messaging-0.1/package.wit item=look-up
```

With the right to receive. It answers for this app's own messages only, also from an earlier run: for all that wait, and for the last 512 whose end is known. An older one is `rejected`, and that says nothing about what became of it. So keep the word that you heard.

```rust from=examples/developers/postcard/lib.rs part=look-up
```

## inbox.shown

```wit from=elastos/wit/packages/messaging-0.1/package.wit item=shown
```

With a right of its own, `elastos://messaging/inbox/shown`. Call it when the message is on the screen. Home passes it on only while the person has your app in front of them. A window that lies open beside the one in front does not count. When Home refuses it, call it again with the next thing that the person does in your app.

```rust from=examples/developers/postcard/lib.rs part=shown
```

## The refusals

```wit from=elastos/wit/packages/messaging-0.1/package.wit item="variant messaging-error"
```

| Case | What it means |
| --- | --- |
| `timeout` | From `choose`: the person has not chosen yet. Their list stays in Inbox, and the next `choose` waits for it again or gets the person at once. From `send`: nobody knows yet whether Home has it. The text is the name of the message. Show it as not certain, and do not send it again by yourself. From `next-event`: nothing came. |
| `rejected` | Nobody was chosen, this person is not a contact any more, or Home knows no such message, or not any more. |
| `no-capability` | The right that you lent is not the one for this call, or it is over. |
| `payload-too-large` | More than 32 KiB, or too many attachments |
| `busy` | Home has no room for more messages now, or the app already waits |
| `unreachable`, `offline` | Messages are not running here. |

## A question with an answer

A message waits until somebody reads it. A question goes to an app that is open now, and its answer comes back in the same call. It has a package of its own, in `wit/carrier-0.1`. Each side needs a permission for one service, which its own person gives in Inbox: `elastos://connections/ask/` and the name of the service, or `elastos://connections/answer/` and the name.

```wit from=elastos/wit/packages/carrier-0.1/package.wit item=ask
```

```wit from=elastos/wit/packages/carrier-0.1/package.wit item=next
```

```wit from=elastos/wit/packages/carrier-0.1/package.wit item=answer
```

Home says who asks. Only a contact can be asked, and nothing is stored. When the line breaks, the app hears `timeout`: nobody knows whether it was done, so do not show it as a no.

## Try it

```sh run
cargo test
elastos capsule build
elastos capsule sign
```

```text says
Signed your app with your own key.
  bundle_cid:     <postcard-id>
  signer_did:     <your-key>
  fingerprint:    <fingerprint>
```

Install it in your Home as in [Files and saved data](files.md#try-it), choose your friend, and write. Inbox asks the first time whether postcard may "send messages to your contacts as you", and names your key beside the app. For receiving it asks whether postcard may "read messages that your contacts send to your apps".

<!-- you install: postcard | <postcard-id> -->
<!-- open in Home: postcard -->
<!-- press: choose -->
<!-- choose: <friend-name> -->
<!-- type: card | Greetings from the sea -->
<!-- allow: "postcard" (publisher key <fingerprint>) wants to send messages to your contacts as you. -->
<!-- screen: is on its way to -->

Your friend needs the same app, or another one that waits for messages:

<!-- the friend gets your app: postcard | <postcard-id> -->
<!-- open in Home: postcard | friend -->
<!-- press: wait -->
<!-- allow: "postcard" (publisher key <fingerprint>) wants to read messages that your contacts send to your apps. -->
<!-- screen: writes: Greetings from the sea -->
