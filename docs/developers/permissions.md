# Asking for permissions
<!-- walk: home -->

An app begins with nothing. It says in advance what it may ever ask for, it asks when it needs it, and the person decides each time.

## The three steps

1. **The list.** `asks` in `capsule.json` names each place and what the app wants to do there. Home shows the list, in plain words, before somebody installs the app. An app cannot ask for anything else later.
2. **The question.** `request_grant` names one place, one action and a reason. The question appears in Inbox in Home's own words, and the app waits up to 30 seconds. Then it hears `timeout` and goes on, and the question stays until the person has answered it.
3. **The call.** The `id` of the grant goes along with each call. Home compares place and action with the grant every time.

Asking is not getting. The list gives the app no right at all, and neither does an update that has a longer list.

## Write the list

```json from=examples/developers/diary/capsule.json
```

- One entry for each place, with all its actions.
- As narrow as you can: a file, not its folder; a folder, not everything above it. `/*` at the end means everything below. A whole kind, such as `localhost://*`, is refused.
- `self` for the person, never the name of somebody.

| Place | What it is | Actions |
| --- | --- | --- |
| `localhost://Users/self/.AppData/<your app>/*` | The app's own folder | `read`, `write` |
| `localhost://Users/self/Documents/*` | From here the person may hand over a file | `read` |
| `localhost://people/self/identity` | The person's public name | `read` |
| `elastos://messaging/inbox/send` | Send messages | `message` |
| `elastos://messaging/inbox/next_event` | Receive messages, and hear what became of the app's own | `message` |
| `elastos://messaging/inbox/shown` | Tell a sender that the person was shown their message | `message` |

`elastos capsule install` and Marketplace turn the list into sentences. Look at yours before you publish:

```sh run
elastos capsule init reader
cd reader
```

```json merge=capsule.json
{
  "asks": [
    { "resource": "localhost://Users/self/.AppData/reader/*", "actions": ["read", "write"] },
    { "resource": "localhost://Users/self/Documents/*", "actions": ["read"] },
    { "resource": "elastos://messaging/inbox/send", "actions": ["message"] }
  ]
}
```

```sh run
elastos capsule build
elastos capsule sign
```

```text says
Signed your app with your own key.
  bundle_cid:     <reader-id>
```

```sh run
elastos stage-bundle dist/bundle --signature dist/bundle.sig.json
```

```sh owner="Install reader 0.1.0."
elastos capsule install <reader-id>
```

```text says
reader 0.1.0 may ask you for these permissions:
  Read and write its own folder.
  Read personal files in self's Documents folder and below.
  Message the messaging/inbox/send service.
```

## Ask well

- **Ask when the person does something that needs it.** Not at the start, when nobody knows why.
- **Say why in your app, just before you ask.** Inbox says which app asks, with your key, and for what. It does not show your reason yet. So a line on your screen, or a button named "Save my diary", has to do it. Give `request_grant` an honest reason all the same: it goes along to Home with the question.
- **Ask for one thing.** Reading and writing are two questions.
- **Ask once.** After an answer, `request_grant` for the same thing is a new question, also when the person allowed it a minute ago. Keep the grant while the app runs, and ask again only after `GrantRevoked`.
- **`timeout` is not a no.** See [When nobody answers](#when-nobody-answers).
- **Take a no.** Show what works without it, and offer the button again. A no is not an error of the app.
- **Expect the end.** The person can take a permission back at any time. The app hears `GrantRevoked`, and its next call is refused.
- **Ask again at the next start.** A permission is good for this start of the app, until its person signs out.

## When nobody answers

Somebody may be in another room when your app asks. So a question has no end of its own, and only your call has one:

- After 30 seconds `request_grant` gives `HostError::Timeout`, and your app goes on. Nobody said no, so do not write that somebody did. Say that the question waits in Inbox, and keep what the person typed.
- The question stays in Inbox, with the name of your app and the time when it asked. It says there that the app did not wait.
- Call `request_grant` for the same place and action again, for example when the person presses the button again. That is no second question: your app waits for the first one again, or gets the answer at once when it came meanwhile. It gets each answer once.
- A yes gives what the question says, for this start of the app, and nothing else. It counts from the moment of the yes, and the person can take it back in System before your app has fetched it. Then your app hears a no.
- The question goes when your app ends, or when your app drops the call before the 30 seconds are over: so an app takes a question back.
- At most 32 questions of one app wait at the same time. One more gives `unavailable`, and nobody sees it.

The same holds for `choose_person`.

## Try a no

[Facts](examples.md#facts) is an app that asks who you are.

```sh run
cd ..
elastos capsule init facts
cd facts
```

<!-- example: facts -->

```sh run
elastos capsule build
elastos capsule sign
```

```text says
Signed your app with your own key.
  bundle_cid:     <facts-id>
```

<!-- you install: facts | <facts-id> -->
<!-- open in Home: facts -->

Install it in your Home, press **Who am I?**, and say no in Inbox. The app says what it knows without your name, and goes on:

<!-- press: who -->
<!-- refuse: wants to know your public identity. -->
<!-- screen: You did not tell me: -->
<!-- press: look -->
<!-- screen: Somebody opened it: true -->

```rust from=examples/developers/facts/lib.rs part=who
```

Press it again and say yes. Now it is another answer:

<!-- press: who -->
<!-- allow: wants to know your public identity. -->
<!-- screen: You are did:key: -->

## Who answers

What is about the person, such as their files, their name and their messages, is asked of the person who opened the app. What touches the Home itself is asked of its owner.

## What nobody can allow

Another app's folder, the files of another person, the keys of the wallet, and the few names that belong to one app of Home, such as its own list of conversations.

An app that names another app's folder or a whole kind of place in its `asks` is not installed: see [the checks at install](refusals.md#the-checks-at-install-and-at-every-start). For the rest, Home refuses the question itself, and nobody is asked.
