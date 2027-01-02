# The core interface
<!-- short: Core -->
<!-- walk: interface -->

`elastos:core@0.1`. Every app names it.

## lifecycle.run

```wit from=elastos/wit/packages/core-0.1/package.wit item="interface lifecycle"
```

The one function that an app gives to Home. It starts the app, brings it the events, and the app ends when it returns. The library writes it for you. This is an app without the library:

```rust from=examples/developers/bare/lib.rs part=app
```

An error that `run` returns is what the person reads as the reason for the end.

### The events

```wit from=elastos/wit/packages/core-0.1/package.wit item="variant event"
```

| Event | When it comes |
| --- | --- |
| `opened`, `closed` | The screen comes to the front, or leaves it. The app goes on running. |
| `input` | The person did something on the screen, see below |
| `grant-revoked` | A permission is over. The number is the `key` of its handle, and is no right itself. |
| `stop-requested` | Home ends the app. It has a moment to return. The library returns by itself. |
| `message` | Bytes from Home itself, such as the item to open |

### What the person did

```wit from=elastos/wit/packages/core-0.1/package.wit item="record input"
```

```wit from=elastos/wit/packages/core-0.1/package.wit item="variant deed"
```

| Deed | What it is |
| --- | --- |
| `pressed` | A button |
| `text` | A text field was sent, with the text |
| `toggled`, `selected` | A switch or a choice, with the new value |
| `tab-selected` | A tab that has an action |
| `confirmed` | The person said yes to a question. A no sends nothing. |
| `file-picked`, `cancelled` | The person chose a file for the app, which comes as a handle, or none |

`revision` names the screen that the person had in front of them, as `ui.present` answered it. If your app has shown another one since, this press is not meant for the new one: "Yes" to one question is no "Yes" to the next. The library looks at that for you. What comes too late goes to `App::late`, so you can keep what somebody wrote, and never to `on_event`.

## runtime.info

```wit from=elastos/wit/packages/core-0.1/package.wit item="interface runtime"
```

What runs the app: the interface that it got, the version of ElastOS, and the app's own ID.

## identity.context

```wit from=elastos/wit/packages/core-0.1/package.wit item="interface identity"
```

- `principal` is a local name of the person who opened the app. It is good in this Home only.
- `principal-did` is the person's public name, or nothing. Home fills it in after the person allowed it.
- `session` names this one start, `capsule` the running app, and `device` this Home.

```rust from=examples/developers/facts/lib.rs part=look
```

To greet the person by name, the app asks for one place, `localhost://people/self/identity`, and names it in `asks`:

```rust from=examples/developers/facts/lib.rs part=who
```

## random.fill

```wit from=elastos/wit/packages/core-0.1/package.wit item="interface random"
```

Random bytes from the computer's own source, good enough for keys. At most 64 KiB in one call; a larger number ends the app. The dice in `look` above is an example.

## clock.now-ms

```wit from=elastos/wit/packages/core-0.1/package.wit item="interface clock"
```

The app's own clock in milliseconds. It begins at 0 and moves only while the app sleeps. So it says neither the time of day nor how long something took.

## clock.sleep-until-ms

The interface waits until the app's clock reaches `deadline`. The library's `sleep` takes a duration in milliseconds and calculates that deadline for you. This example waits one second before it handles the next event.

```rust from=examples/developers/timer/lib.rs part=sleep
```

## handles.request

```wit from=elastos/wit/packages/core-0.1/package.wit item=request
```

```wit from=elastos/wit/packages/core-0.1/package.wit item="resource grant"
```

Asks the person for one action on one place, and waits up to 30 seconds for the answer. Without one it gives `timeout`, and the question stays in Inbox: the next call for the same place and action waits for it again, or gets the answer that came. After an answer the next call is a new question, so keep the grant. Everything about good questions is under [Asking for permissions](permissions.md).

A grant is a handle. Your app cannot make one, write one down or give one to another app, and it is good for this start only: the next time the app asks again. The library keeps the handle and gives you a word for it, the `id` of its `Grant`. The word works in the functions of the library and nowhere else. `actions` and `resource` say what it is for, and `expires-at-ms` when it ends by itself. The `key` tells you which one it is when `grant-revoked` comes.

A person is a handle, too, with a `conversation` and a `name`: [Messages](interface-messaging.md).

```rust from=examples/developers/diary/lib.rs part=keep
```

- `resource` has to lie under an entry of `asks` in `capsule.json`.
- `actions` has exactly one entry.
- `reason` goes along to Home with the question. Inbox does not show it yet, so say why on your own screen too.

## providers.invoke

```wit from=elastos/wit/packages/core-0.1/package.wit item="interface providers"
```

```wit from=elastos/wit/packages/core-0.1/package.wit item="record invoke-request"
```

```wit from=elastos/wit/packages/core-0.1/package.wit item="record invoke-status"
```

Every call to a file, or to a service that has no interface of its own. `on` is the right that the app lends to this call: without one there is no call. What the call reaches is a closed list, in [BUS_V2](https://github.com/elastos/elastos-runtime/blob/main/docs/BUS_V2.md). Messages and the screen are not on it, because they have interfaces. A name of a chain, a wallet or a key is refused, and so is everything outside of Home, whatever the person allowed.

`params` is a JSON object, at most 1 MiB. The answer has three pieces: a status, a stream of bytes, and an ending that says whether all of it came. Use the bytes only after the ending is good.

```rust from=examples/developers/diary/lib.rs part=write
```

An app has two operations for the person's files, in its own folder and wherever a permission reaches:

| Operation | Action | `params` |
| --- | --- | --- |
| `read` | `read` | `{"max_bytes": N}` for a whole file, or `{"offset": O, "length": L}` for a piece, and `"if_revision": "…"` with each next piece |
| `write` | `write` | `{"content": …}` with a text or a list of bytes; with `"create_only": true` only a new file, with `"if_revision": "…"` only over the version that you read |

The answer to a write is a JSON object whose `data` holds the new `revision`. To list a folder or delete a file, use `list` or `remove` from the [package for files](files.md#by-name-with-the-package-for-files).

## The errors

```wit from=elastos/wit/packages/core-0.1/package.wit item="variant bus-error"
```

| Error | What it means for your app |
| --- | --- |
| `denied` | The person or the rules say no. Say so, and go on without it. |
| `not-found` | It is not there. For a file: nobody has written it yet. |
| `invalid` | The call itself is wrong. This is a mistake in the app. |
| `unavailable` | Not now. Offer to try again. |
| `timeout` | No answer in time. From `handles.request`: the person has not answered yet, and the question stays in Inbox. From a call: it may still have happened, so look before you repeat a write. |
| `conflict` | Somebody else changed it. Read again, then write. |
| `internal` | Home or this computer had a fault. |

The library calls them `HostError`, with the same names and texts. [Every refusal](refusals.md) lists the texts.

## Try it

```sh run
elastos capsule init bare
elastos capsule init facts
elastos capsule init timer
```

Copy each [example](examples.md) into the `src/lib.rs` of its project.

<!-- example: bare | bare -->
<!-- example: facts | facts -->
<!-- example: timer | timer -->

```sh run
cd bare
elastos capsule build
elastos capsule sign
```

```sh preview
elastos capsule dev
```

<!-- screen: Presses: 0 -->
<!-- press: add -->
<!-- screen: Presses: 1 -->
<!-- stop the preview -->

```sh run
cd ../facts
cargo test
elastos capsule build
elastos capsule sign
```

```sh preview
elastos capsule dev
```

<!-- screen: Facts -->
<!-- press: look -->
<!-- screen: runs elastos:core@0.1.0 | A dice says -->

The preview knows no people, so the second button gets a no, and the app says so:

<!-- press: who -->
<!-- screen: You did not tell me: -->
<!-- stop the preview -->

```sh run
cd ../timer
cargo test
elastos capsule build
elastos capsule sign
```

```sh preview
elastos capsule dev
```

<!-- press: start -->
<!-- screen: Rang 1 times. Slept 1000 ms. -->
<!-- stop the preview -->
