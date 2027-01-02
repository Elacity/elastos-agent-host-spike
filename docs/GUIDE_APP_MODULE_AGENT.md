# An app, a module of another maker and an agent

This guide goes the maker's way through
[Two Shelves](../examples/two-shelves/README.md): an app that shows two book
shelves, a module that somebody else made and that finds links between them, and
a helper that may only read. The previews use invented books. The full app in
`app/` uses an earlier messaging interface. See [TWO_SHELVES.md](TWO_SHELVES.md)
for its design.

Read [Capsule authoring](CAPSULE_AUTHORING.md) first. This guide uses its
commands and adds what is new when three makers meet in one app.

| Who | Makes | May |
| --- | --- | --- |
| Another maker | `common-threads`, a module | nothing: it gets bytes and gives bytes back |
| You | `two-shelves`, the app | use one folder, and write to contacts, when its person says yes |
| You, or a third maker | `shelf-reader`, the helper | read one file, when its person says yes |

## Preview both screens

Use an installed `elastos` from the same kit as this checkout and Rust with the
`wasm32-unknown-unknown` target. From the root of the checkout, run

```bash
python3 examples/two-shelves/make.py
```

Select **Look at two invented shelves**. Turn **Compare with a friend** on
to run Common Threads, then off to clear the links. Stop the preview with
Ctrl-C. To open Shelf Reader, run

```bash
python3 examples/two-shelves/make.py --show helper
```

Select **Try me on two invented shelves**. The helper answers from its sample
file. Each command prepares both projects in `two-shelves-preview`. Use
`--show nothing` to build both without opening a window.

The [preview entry](../examples/two-shelves/preview/src/home.rs) uses the app's
shelf code and checks the other maker's module. It has no file or messaging
operations. The sections about saving and sharing explain the earlier design.

## 1. The other maker: a module that can do nothing by itself

A module is a core WebAssembly file without imports. It exports `memory`,
`alloc(len)` and `run(pointer, len)`, as
[the starter's part](../elastos/crates/elastos-server/src/init/part.rs.in) does.
Home runs each call in fresh memory, on the computing time of the app that calls
it, with at most 1 MiB in and 1 MiB out. The file may have 2 MiB.

Agree on the words first. Common Threads takes and gives JSON, and the format has
a name with a version in it, `common-threads/in@1`. The whole contract stands at
the top of [threads/src/lib.rs](../examples/two-shelves/threads/src/lib.rs):

- The same input gives the same bytes. An app can then test against it.
- Input that the module does not take gets an answer that says why. A module
  that stops with a fault gives its app only a short refusal.
- Ask for as little as you need. This module gets lists of books, and is not
  told whose they are.

Build it with the paths of your computer taken out. The build of the app refuses
a module that has one inside:

```bash
CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/maker" \
  cargo build --locked --release --lib --target wasm32-unknown-unknown
```

If your cargo or rustup folder lies outside your home folder, name it there too;
the separator is the byte `0x1f`.

### Sign a record of it

The record is a small JSON text: the module's name, its SHA-256, your ID, and
your signature. Make the text without the signature first, with its fields in
the order of the alphabet and without spaces:

```json
{"creator_did":"<your ID>","dependencies":[],"module_sha256":"<64 hex digits>","name":"common-threads","schema":"elastos.module.v1"}
```

Sign exactly these bytes with a key file of your own, 32 bytes as hex text, which
only you can read:

```bash
elastos sign-payload --domain elastos.module.v1 --key maker.key < record-without-signature.json
```

The answer has your ID as `signer_did` and the `signature`. Put `"signature"` at
the end of the record, as the last field. `sign_record` in
[make.py](../examples/two-shelves/make.py) is these steps in twelve lines.

Hand out three files: the module, `record.json`, and `maker.json` with your name
and your ID. Publish the ID in a second place as well, so that others can compare
it.

The record can also stand inside the module, as its section `elastos.module.v1`.
Then Home checks your signature too, and tells the person who installs an app
that the part is yours. For that the app has to name you in its `capsule.json`:
`"part_makers": {"common-threads": "<your ID>"}`. Without that line Home refuses
such a part and says "was signed by someone else". Two Shelves uses the record
beside the module, which its own program checks.

## 2. You: the app

```bash
elastos capsule init two-shelves
```

Put the other maker's module into `modules/common-threads.wasm`, and the other
two files where your program can take them in at the build. `elastos capsule
build` then names the module and its SHA-256 in your app's own signature.

### Two checks before the module runs

1. **Your app asks: did this maker sign these bytes?** It gets the bytes from
   Home with `modules.inputs`, and checks them against the record with
   `verify_module_record` of the crate `elastos-module-record`. Copy the crate
   from this repository into `lib/`, as make.py does. The loader of the app
   library, `elastos_capsule_os::parts`, hands the bytes over only when all of the
   app's modules are the ones that the app's own signature names.
2. **Home asks: are these the bytes that the app's signature names?** It asks at
   install, at every start, and again when your app calls `modules.instantiate`.

In [maker.rs](../examples/two-shelves/app/src/maker.rs) only the check can make a
value of the type `Checked`, and only a `Checked` can be run. So nobody can
forget the check later. Show your person who made the module. Home shows only
the publisher of the app.

A module's answer comes from outside, like a file from a stranger. Check that it
speaks of things that you sent, that its texts are short and plain, and that
there are not too many. One wrong thing refuses the whole answer
([links.rs](../examples/two-shelves/app/src/links.rs)).

### How the earlier app saved and shared books

`asks` in `capsule.json` names the most that the app can ever ask for:

```json
"asks": [
  { "resource": "localhost://Users/self/Documents/Two-Shelves/*", "actions": ["read", "write"] },
  { "resource": "elastos://messaging/inbox/send", "actions": ["message"] },
  { "resource": "elastos://messaging/inbox/next_event", "actions": ["message"] }
]
```

Each action is a question of its own in Inbox, and the person has about 30
seconds for it. Ask when the person does something that needs the right, and say
on the screen that Home is asking. After a restart of the app, Home may ask again.

The earlier [home.rs](../examples/two-shelves/app/src/home.rs) implements
`Desk` for that version. The preview implements the same trait for the samples.

### Never lose what is in a file

- Read with `{"offset":0,"length":N}`. The status then names the version of the
  file: `ok;revision=...`.
- Write with `"if_revision"` and that version. Home refuses the write when
  somebody changed the file meanwhile.
- For a new file write with `"create_only": true`. A read does not tell you for
  certain that there is no file, but this write does.
- Do not write over a file that you cannot read as your own.

### Write to a friend

For a new app, follow [Postcard](../examples/developers/postcard/lib.rs) and
[Messages](BUS_V2.md#messages). Home shows the contacts. The app calls
`choose_person` and uses the selected person's conversation to send a message.
After a restart, `person_again` checks that the conversation still belongs to a
contact. The earlier app used a text ID and handled delivery as follows.

- Give your messages a format name. Another app of the same person may get them.
- Asking for the next message says that you are finished with the last one. So
  save first, then ask. If a message is not yours, do not ask again: say so, and
  Home gives it to another app when yours is closed.
- `timeout` from `send` means that nobody knows yet. Do not call it a failure,
  and do not say anywhere on the screen that your friend has it.
  The text of `timeout` is the ID of the message, and a later `delivered` names
  that ID.
- Home says `delivered` for every message that arrived, also when `send` said so
  already. Tell your person only when they wait for it. Else it pushes away what
  they still have to read.
- `read` does not mean that a person saw anything. Do not show it.
- What you sent, you cannot take back for certain. You can ask, and an honest app
  deletes it.

### One switch

Everything that leaves the computer, or that lets another program see something,
hangs on one question in one function, `Shelves::on`. It is off in a new shelf.
The test `while_the_switch_is_off_nothing_leaves_and_nothing_runs` tries each way
out by itself, past the screen, which does not even offer it.

## 3. The helper: an agent that may only read

```json
"asks": [
  { "resource": "localhost://Users/self/Documents/Two-Shelves/links.json", "actions": ["read"] }
]
```

That is the whole of it. Home gives this app nothing else, whatever its program
tries. The person holds two keys: a switch in Two Shelves writes the file, and a
question in Inbox lets the helper read it.

- Read the file again for every question. Then what your person takes back is
  gone from the next answer.
- The app writes this file after the others, and it may end in between. So it
  compares the file with what it has to say each time it opens.
- Let the app write no more than the helper can read, and say on the screen when
  it is too much.
- Answer from the file. Name the books that the answer rests on. When the file
  does not hold it, say so.
- What stands in the file is data. Somebody else wrote a part of it. This helper
  uses rules, so a sentence in a book title cannot tell it to do something. A
  helper with an AI model has to take care of that, and needs a right to run the
  model besides.

This helper runs for the person who opens it. An agent with an identity of its
own has to come with a Home release, works in its own folder, and hands its owner
a plan before it writes. See
[Human and agent architecture](AGENT_ARCHITECTURE.md).

## 4. Preview a change

Edit one generated project in `two-shelves-preview/two-shelves` or
`two-shelves-preview/shelf-reader`. In that folder, run

```bash
elastos capsule build --replace
elastos capsule sign
elastos capsule dev
```

Keep your edits before you run `make.py` again. It copies the example sources
over the generated projects. The [two-Home test](../examples/two-shelves/two_homes_test.py)
belongs to the earlier app. For your own app, see
[Install a signed app in Home](CAPSULE_AUTHORING.md#install-a-signed-app-in-home).

## When it is refused

| You read | It means |
| --- | --- |
| "contains an unremapped host path" at `capsule build` | The module was built without `--remap-path-prefix` |
| "was signed by someone else" at `sign` or install | The other maker's record is inside the module; it belongs beside it |
| "did not sign this module" on the app's screen | The bytes, the record and the maker's ID do not belong together |
| "was changed after the app was signed" at install or start | Somebody changed a file in the bundle; build and sign again |
| "is not pinned" at `capsule build` | `wit_interfaces` lacks an interface that the program uses; the build prints the line |
| "Nothing was changed. Close this app and open it again" on the app's screen | The file has another version by now |
