# Moving from Bus v1
<!-- short: From Bus v1 -->
<!-- walk: tools -->

An app made for ElastOS 2.0.2 names the interface `elastos:bus@v1`. It works until the end of **30 March 2027** (UTC). After that day Home does not open it any more. This page moves such an app to the present interface.

## Is this about my app?

Look into its `capsule.json`. This is an old app:

```sh run
elastos init old-app --type wasm
cat old-app/capsule.json
```

```text says
elastos:bus@v1 is deprecated and will be removed on 2027-03-31. …
"bus_contract": "elastos:bus@v1",
```

An app that has `wit_interfaces` needs nothing.

## What is different

| Bus v1 | Now |
| --- | --- |
| The app runs once from beginning to end | It stays open, gets events and shows a screen |
| No screen; other programs showed something | [Blocks](interface-ui.md) that Home draws |
| `fn run() -> Result<(), BusError>` | `async fn run(events)`, or the library's `App` |
| Every call blocks | Calls that wait are `async` |
| `request(CapabilityRequest { … })` | `request(resource, actions, reason).await`, or `request_grant` in the library |
| `invoke(InvokeRequest { body, … })` returns a body | `invoke(InvokeRequest { params, … }, body).await` returns a status, a stream and an ending |
| Bytes as a list of numbers in JSON | A stream of bytes |
| Six errors | Seven: `conflict` is new, for a file that somebody else changed |
| `runtime.info` has two facts | It also has the app's own ID |
| `identity.context` has the local name | It also has the person's public name, when they allow it |
| `capabilities` or `permissions.storage` | `asks`, with the actions for each place |
| No clock, no random bytes, no parts, no messages | All of them: see [the overview](interfaces.md) |

## Move the app

1. Make a new project. It has the right manifest, the library and the interface files.
2. Put your own code in: what the app computes goes over as it is.
3. Turn what `run` did into a state, a screen and events: [How an app works](app.md).
4. Write each place that the app used into `asks`, with its actions.
5. Test it, then publish it under the **same name** and with the **same key**, with a higher version. Then it is an update for the people who have the old one.

```sh run
elastos capsule init new-app
cat new-app/src/lib.rs
```

The core of the old app was this:

```rust from=elastos/tests/fixtures/components/bus-v1/src/lib.rs
```

It asks for one right, makes one call and ends. The same work in an app of today, with a person who sees what happens, is `keep` and `open` in the diary:

```rust from=examples/developers/diary/lib.rs part=keep
```

```rust from=examples/developers/diary/lib.rs part=read
```

<!-- example: diary | new-app -->

```sh run
cd new-app
cargo test
elastos capsule build
elastos capsule sign
cd ..
```

## Saved data

An app of 2.0.2 that was not installed from a signed bundle kept its files in a folder that only its name chose. Now each publisher's app has [its own folder](files.md#the-apps-own-folder), and that one begins empty. Let the old app save a copy into Documents before the move, while it still runs, and let the new one take it with the [file button](files.md#a-file-that-the-person-hands-over).

## A project of an earlier preview

Test versions of ElastOS 3.0 had one file for all interfaces, and an app named it with `"bus_contract": "elastos:bus@2.0.0"`. No release had that file, and Home refuses such an app. `elastos capsule renew` gives its project the packages and the new library. Then build and install it again; its files stay.

```sh run
elastos capsule renew new-app
```

```text says
The app library is already the one of this elastos.
```
