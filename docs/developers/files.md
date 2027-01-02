# Files and saved data
<!-- walk: home -->

An app can keep data in a folder of its own, and it can be handed single files by the person. It never sees the folders of the person or of another app.

<!-- start your Home -->

## The app's own folder

Each app of each publisher has a folder in every person's Home. You write its address with the name of your app:

`localhost://Users/self/.AppData/diary/page.txt`

`self` is the person who opened the app. The name is exactly the `name` in your `capsule.json`. The folder stays when the person removes the app, and it is there again when they install it again.

The app says in `capsule.json` which of its files it wants to use:

```json from=examples/developers/diary/capsule.json
```

### Ask once

```rust from=examples/developers/diary/lib.rs part=keep
```

Each `request_grant` is a new question to the person, also for something that they allowed a minute ago. So the app keeps the grant while it runs, and forgets it when Home says that it is over.

### Read

```rust from=examples/developers/diary/lib.rs part=read
```

The number is the most that the app is ready to take. A larger file is refused and not cut off. A file that nobody has written yet gives `HostError::NotFound`.

### Write

A write is a call to the service for files, with the grant to write:

```rust from=examples/developers/diary/lib.rs part=write
```

A write puts the whole file there, or nothing. Without `if_revision` the last write wins. An app that is open in two windows should read the `revision` first and send it along: see [the core interface](interface-core.md#providersinvoke).

### Say what happened

```rust from=examples/developers/diary/lib.rs part=answer
```

### Try it

The preview has no files, so this app needs a Home. Any Home does, also your own.

```sh run
elastos capsule init diary
cd diary
```

Copy [the example](examples.md#diary) into `src/lib.rs`, and its `asks` into `capsule.json`.

<!-- example: diary -->

```sh run
cargo test
elastos capsule build
elastos capsule sign
```

```text says
Signed your app with your own key.
  bundle_cid:     <diary-id>
  signer_did:     <your-key>
  fingerprint:    <fingerprint>
```

Home does not know you as a publisher yet, so the first try asks its owner:

```sh run fails
elastos stage-bundle dist/bundle --signature dist/bundle.sig.json
```

```text says
… Nobody on this Home has approved this app's publisher (key <fingerprint>). Open Home, compare the key and approve it, then try again.
```

Home now shows a question with the key and its short form, the `fingerprint`. Compare it with the one above and approve it with your passkey.

<!-- approve the publisher: diary -->

```sh run
elastos stage-bundle dist/bundle --signature dist/bundle.sig.json
```

```text says
{"cid":"<diary-id>","empty_folders":[],"files_written":true,"signer_did":"<your-key>"}
```

```sh owner="Install diary 0.1.0."
elastos capsule install <diary-id>
```

```text says
diary 0.1.0 may ask you for these permissions:
  Read and write "page.txt" in its own folder.
```

The command waits until you approve it in Home. Then open the app from Home, and write a page.

<!-- open in Home: diary -->
<!-- screen: Diary -->
<!-- type: write | It rained. -->

The app asks for its first permission, and the question appears in Inbox. Home writes it, with the name of the app and the short form of your key: `"diary" (publisher key …) asks to write "page.txt" in its own folder.` Allow it.

<!-- allow: asks to write "page.txt" in its own folder. -->
<!-- screen: It rained. | Saved. -->

Reading is a permission of its own, so **Open my diary** asks again.

<!-- press: open -->
<!-- allow: asks to read "page.txt" in its own folder. -->
<!-- screen: It rained. | Opened. -->

## By name, with the package for files

`elastos:webspace@0.1` is another way to the same files. Name it in `wit_interfaces`; its file is in `wit/webspace-0.1`. Each call carries the permission and the name of the file, and has the same rights and limits as above.

```wit from=elastos/wit/packages/webspace-0.1/package.wit item=write
```

Say when a save counts: always, only if there is no such file yet, or only if the file is still the one that you read. A save that comes too late answers `conflict` and changes nothing.

```wit from=elastos/wit/packages/webspace-0.1/package.wit item="variant condition"
```

`list` gives up to 500 names at once and says whether more come. `remove` takes away one file, never a folder. A folder that Home cannot open is an error, never an empty list.

## A file that the person hands over

An app that works with a person's documents does not ask for their folders. It shows a button, Home shows the person their own files, and the app gets the one that they choose.

```sh run
cd ..
elastos capsule init files-demo
cd files-demo
```

The app names in `asks` from which folders it may be given files:

```json merge=capsule.json
{
  "asks": [
    {
      "resource": "localhost://Users/self/Documents/*",
      "actions": ["read"]
    }
  ]
}
```

And this is the whole app:

```rust from=examples/app-files/lib.rs
```

<!-- source: examples/app-files/lib.rs -->

- `file_picker` draws the button. The answer is `FilePicked` with a grant for that one file, or `Cancelled`.
- The app never learns the file's name or where it is kept.
- The right to read ends when the person takes it back, when the app stops, when the app was handed 32 newer files, and when the person signs out. The app then hears `GrantRevoked`.
- A picture on a screen has at most 12 KiB, so a normal photo does not fit. `fits_as_picture` tells you before Home does.

Build and sign it, then install it in your Home like the diary. You are approved now, so nobody asks about you again.

```sh run
elastos capsule build
elastos capsule sign
```

```text says
Signed your app with your own key.
  bundle_cid:     <files-id>
```

```sh run
elastos stage-bundle dist/bundle --signature dist/bundle.sig.json
```

```sh owner="Install files-demo 0.1.0."
elastos capsule install <files-id>
```

<!-- open in Home: files-demo -->
<!-- screen: Shared file | Choose a file | No file chosen yet. -->

## What not to do

- Do not put anything secret into the app itself. Everybody who has the app can read it.
- Do not wait for the end to save. An app can be closed at any moment.
- Do not write into Documents what only the app understands. Use its own folder.
