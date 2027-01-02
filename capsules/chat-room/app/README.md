# Chat

Community, the room of a Home without Community, and messages to your contacts.
It is an app that runs apart: it holds no key, keeps no message and has no way
out. Home shows its screen (`elastos:ui@0.3`) and answers its questions.

| Part | What it does |
| --- | --- |
| `src/chat.rs` | what Chat knows and what it does next; no screen, no clock |
| `src/chat/` | its parts: texts that were not sent, messages and their files, a file for Community, a shared file, what one does with a contact's message, what a person does and what Home answers |
| `src/view.rs`, `src/view/rows.rs` | the screens and their rows and cards |
| `src/words.rs` | says a screen again in the language of the person |
| `src/list.rs` | long lists in blocks, read when somebody looks at them |
| `src/facts.rs` | what Home answers |
| `src/text.rs` | links, files and IDs in a message |
| `src/run.rs` | carries out what `chat.rs` decides |
| `src/guest.rs` | the program for Home: its interfaces, one for one |
| `src/tests.rs`, `src/tests/` | Chat against a Home that keeps to the contract |
| `guest/` | the page for somebody who has the link and no Home; its `words.js` is made by `scripts/words.mjs` |

## What it asks Home

One right, `localhost://chat/app/*`, which only the Chat of Home's own release
gets, for the person who opened it, until sign-out, lock or stop. The closed
list of calls with their fields is `ChatCall` in
`elastos/crates/elastos-server/src/api/gateway_chat_app.rs`. The answers come
from the functions that the page's routes use, so there is one way to send.

- `news` waits up to 25 seconds for something new. It says how long each list is
  and gives every block of it a mark. The app reads a block with `rows` when
  somebody looks at it and its mark is another one.
- A message has a name that the app gives it. The same name twice is one message.
- What somebody wrote and did not send is with Home (`keep_text`, `unsent`), in
  memory and only for this sign-in. Chat that is opened again has it back, with
  the name under which it may have been sent already.
- What Home did not keep is not called kept: Chat says so beside the field, brings
  it again, and asks up to three times more when its last window closes.
- `find` looks for words in all conversations or in one, and `place` says where a
  message stands in its list. `mark_unread`, `delete_message` and `quiet_hours` do
  what their names say, for the person and not for the contact.
- `friend_file` puts a file beside a message to a contact, and `file_keep` puts a
  file that a message brought into Library.
- Home says in `news` which language its person reads. The app has its sentences
  in English in the code and in both languages in `words/<language>/chat-app.json`.
  What others wrote goes through `theirs` in `src/words.rs`, so it is never taken
  for a sentence of Chat. Home says its own sentences in that language too.
- Home delivers. When the other Home is away, Home goes on trying until
  the message arrives, also while Chat is closed.
- A file for Community is shared from the person's Library, where they can stop
  sharing it. A file from their device goes into Library first.
- The app names a chosen file by its grant. Home puts the object in that place,
  and the app does not learn where it is kept.

## Two windows

Each window shows a conversation, and has its own text that was not sent. When
two show the same one, the one that was opened last has it: whoever asks for the
conversation is led there. The older one says so above its messages, with a
button that leads there, and keeps what was typed in it.

## Guests without a Home

An admin of a Home without Community can let people with the link ask to join:
in Chat under Access. Until then the front door refuses them. They get the page
in `guest/`, ask with a name, and an owner answers in Inbox. They read and write
in the room and get nothing else of the Home.

## Chat packages

`scripts/publish-release.sh` and `scripts/setup-source-home.sh` select the Chat
component. The installer includes the separate page for guests in `guest/`.

## Build and test

```bash
scripts/build-component-capsule.sh capsules/chat-room/app
cargo test --manifest-path capsules/chat-room/app/Cargo.toml
node --test scripts/chat-guest-page.test.mjs
```
