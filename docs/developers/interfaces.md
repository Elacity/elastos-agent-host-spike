# The interface between an app and Home
<!-- short: Overview -->

An app is a WebAssembly component. It gives Home one function and calls functions of Home. Small packages say which. Each has its own version, and the files are the ones that your project has in `wit/`.

| Package | What it brings | Page |
| --- | --- | --- |
| `elastos:core@0.1` | The start, permissions, calls to files and services, the clock, random bytes, facts about the app and the person | [Core](interface-core.md) |
| `elastos:ui@0.2` | The screen | [Screen](interface-ui.md) |
| `elastos:modules@0.1` | Parts that the app brings along | [Parts](interface-modules.md) |
| `elastos:messaging@0.1` | Messages to a person | [Messages](interface-messaging.md) |
| `elastos:webspace@0.1` | Files by name: read a piece, save, list, remove | [Files](files.md#by-name-with-the-package-for-files) |
| `elastos:carrier@0.1` | A question to an app of a contact, and its answer | [Messages](interface-messaging.md#a-question-with-an-answer) |
| `elastos:access@0.1` | A proof that the person holds a paid item | [Proof of a paid item](interface-access.md) |

## The app names what it uses

`capsule.json` names each package with its version and the SHA-256 of its file. Home gives the app exactly these and nothing else.

- `elastos capsule init` writes the names for a screen. When your app calls another package, `elastos capsule build` prints the line to add.
- A change to one package leaves apps alone that do not name it.
- `elastos capsule renew` brings a project to the files of your `elastos`.
- After the release of ElastOS 3.0 a package no longer changes. A change becomes a new version beside it.

## With the library, or without it

The app library in `lib/` covers what most apps need. One line, `export_app!(MyApp);`, connects it.

| You want | The library | The interface |
| --- | --- | --- |
| Draw a screen | `Document` and `screen` | `ui.present` |
| Hear what the person did | `on_event` | the `events` of `lifecycle.run` |
| Ask for a permission | `request_grant` | `handles.request` |
| Read a file | `read_bytes` | `providers.invoke` |
| Run a part | `run_part` | `modules.inputs` and `modules.instantiate` |
| Facts, random bytes, the clock | `runtime_info`, `identity_context`, `random_fill`, `now_ms` | `runtime.info`, `identity.context`, `random.fill`, `clock.now-ms` |
| Sleep | [`sleep`](interface-core.md#clocksleep-until-ms) | `clock.sleep-until-ms` |
| Write a file, use a service | [`call`](files.md#write) | `providers.invoke` |
| Messages | [`send_message` and `on_message`](interface-messaging.md#add-the-package) | `inbox.send` and `inbox.next-event` |

To send and receive messages, use `export_app!(MyApp, messages);`. You can also call an interface directly from a module with `wit_bindgen::generate!`.
