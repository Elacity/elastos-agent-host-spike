# Bring out an update
<!-- walk: friends -->

An update is the same app with a higher version, signed with the same key. The person keeps their saved data.

## A new version

This goes on with the app from [Publish an app](publish.md). Change something, for example the title:

```rust replace=src/lib.rs
page.heading(1, "Shopping")?;
```

```rust with
page.heading(1, "My shopping")?;
```

If you forget to raise the version, nothing is published:

```sh run fails
elastos capsule build --replace
elastos publish dist/bundle --bundle --key "<publisher-key>"
```

```text says
Error: Publish a newer app version: raise `version` in capsule.json and build again
```

```json merge=capsule.json
{
  "version": "1.1.0"
}
```

```sh run
cargo test
elastos capsule build --replace
elastos publish dist/bundle --bundle --key "<publisher-key>"
```

```text says
Signed a copy of your app with your own key. Your folder is unchanged.
  bundle_cid:     <second-id>
```

The build prints an ID first. The one that counts stands below "Signed a copy".

## How it reaches people

While your Home runs, another Home checks your list automatically when it starts and then every hour. When a newer version is there, Home reports it in Inbox without installing it on its own.

Installing the update stays the owner's own step:

- In Inbox or Marketplace they choose the new version and install it.
- In a terminal, `elastos catalog refresh --publisher <your key>` checks your list right away, and brings every app of yours that they have up to date. If the new version asks for no more than the old one, it is there without another question.

<!-- the friend's Home looks for updates -->
<!-- the friend has: lists | 1.1.0 | <second-id> -->
<!-- open in Home: lists | friend -->
<!-- screen: My shopping -->

The person opens the new version the next time. An app that is still open can be closed for it, so save what matters when it changes.

## An update that asks for more

If the new version has more in `asks`, the person decides. Until then they keep the version that they have, and it goes on working.

```json merge=capsule.json
{
  "version": "1.2.0",
  "asks": [{ "resource": "localhost://Users/self/.AppData/lists/*", "actions": ["read", "write"] }]
}
```

```sh run
elastos capsule build --replace
```

```text says
bundle_cid: <built-id>
bundle_dir: …
```

```sh run
elastos publish dist/bundle --bundle --key "<publisher-key>"
```

```text says
Signed a copy of your app with your own key. Your folder is unchanged.
  bundle_cid:     <third-id>
```

<!-- the friend's Home looks for updates -->
<!-- the friend has: lists | 1.1.0 | <second-id> -->

Inbox shows your friend what is new in the list. After a yes the update is there.

<!-- the friend approves the update of: lists -->
<!-- the friend has: lists | 1.2.0 | <third-id> -->

After a no they keep the old version, and looking for updates does not ask again about this one. So explain a new permission in the description, and bring it in an update of its own.

## Rules for the next version

- **Read what the last version wrote.** The folder of the app stays. Give your files a version number of their own, and keep the code that reads the old ones.
- **Never lose a file.** Write the new form first, then stop using the old one.
- **Never go back in the number.** Home does not install a lower version, and not the same version with other files. To take a mistake back, publish the old source under a new, higher number.
- **Keep the name and the key.** An app with another name or another key is another app, with an empty folder.
- **Renew the library now and then.** `elastos capsule renew` brings the app library and the interface files of your `elastos`.
