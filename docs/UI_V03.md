# The larger screen of an app: `elastos:ui@0.3`

This is the contract between Home and an app that needs more than a small form:
a file list, a chat, a table, a game. The interface file is
[`elastos/wit/packages/ui-0.3/package.wit`](../elastos/wit/packages/ui-0.3/package.wit).
When this page and the file differ, the file decides about names and types, and
this page about limits, refusals, rights and what a person meets.

`elastos:ui@0.2` stays as it is and freezes with ElastOS 3.0. Version 0.3
stands beside it and may change until ElastOS 3.0 is released. An app names one
of the two in `wit_interfaces`, never both.

What stays true from 0.2: an app describes its screen and Home draws it. No
program, style sheet or markup of an app reaches Home's page. **An app gets no
address, no key, no path on the computer and no other app's data.** What a
person chose comes as a grant for that one thing.

## Start here

```json
"wit_interfaces": {
  "elastos:core@0.1": "<SHA-256 of wit/core-0.1/package.wit>",
  "elastos:ui@0.3": "<SHA-256 of wit/ui-0.3/package.wit>"
}
```

In Rust the library does the rest. `examples/screen-kit` uses every element.

```rust
use elastos_capsule_os::v3::{Answer, App, Event, Home, Screen};

#[derive(Default)]
struct Hello { name: String }

impl App for Hello {
    fn screen(&self, _window: u32, page: &mut Screen) {
        page.heading("title", 1, "Hello");
        page.field("name", "Your name").value(&self.name);
        page.button("save", "Save").primary();
    }

    async fn on_event<H: Home>(&mut self, event: Event, _home: &mut H) -> Answer {
        if let Some(text) = event.typed("name") { self.name = text.into(); }
        Ok(())
    }
}

elastos_capsule_os::export_screen_app!(Hello);
```

The library compares each new screen with the last one and sends only what
differs. It brings the rows of long lists when Home asks for them. Its feature
`fake` has a Home for tests, so an app is tested without a computer that runs
one: `cargo test` in `examples/screen-kit` shows how. An app in another language calls the interface itself.

How it runs:

1. Home starts the app through `elastos:core/lifecycle`, as every app. When it
   was opened for something, its first `message` is the start value, a JSON
   object; opened by its icon it gets none. `stop-requested` and
   `grant-revoked` come there too, and nothing about the screen does.
2. The app calls `screen.present(0, …)` and then `screen.next-events` in a loop.
3. Every event names its window and, in `revision`, the screen that the person had
   in front of them. Home refuses a press when the element, what it stands in, or
   anything in the same dialog or form says something else by now: "Yes" to one
   question never reaches the next. Only who leaves a dialog agrees to nothing, so
   its words may have changed meanwhile. A clock that ticks elsewhere costs nobody a
   press. Of a menu it is the item, with the label of the menu: another item that
   comes or goes takes no press away. A button of a row is said by the row. So the label of an item says all that it
   does, or the question comes in a dialog. What somebody typed belongs to its field and goes through, and what was
   set in a form counts when the form is sent. When the app has changed the element
   after Home took the press, the app library brings it to `late` and not to
   `on_event`, so an app can keep what somebody wrote. So words that change while
   somebody types stand better beside a form or a dialog than in it: else a press
   right after the last letter is late.

   An event that a person made by a press carries
   a `press`: a number that is good **once, for 10 seconds**, for a copy, for
   a save, or for opening another app. An answer to `copy` says that Home took
   the text. Home's page says "Copied." when the clipboard has it, and asks for
   one more press in a browser that copies only in one, so the app claims
   nothing.

4. When the person closes the first window, the app hears `window-closed` and
   has up to 20 seconds to save. It is stopped as soon as it asks for the next
   events, for it has then dealt with the last one. The other windows close with
   the first one. An app that was opened for one question may close its first
   window itself, with `close-window(0)`: Home closes it as on a press, and the
   app hears `window-closed`.
5. Reloading Home restores the same run if still open. Home has 16 places for
   running apps. It pauses idle apps out of view first to make room. A screen
   request counts as a view for 5 seconds. Apps at rest keep their process,
   memory and pending calls until they resume. Home ends a worker that fails
   to answer a rest request within 30 seconds.
6. Opened again while its window is there, by another app or a notice, the app
   hears the new start value as one more `message` in the same run, and what
   the person has not sent stays. This does not depend on `window_policy`. An
   app that was installed as a bundle gets no start value yet and begins anew.
   Archive has no icon in Home, and each archive opens in a window of its own.

## The elements

A screen is one flat list. Each element has an `id`, unique in its window, and
names its `parent`, which stands earlier in the list. `shown-on` leaves an
element out on wide or on phone widths.

| Width | Class | What changes |
| --- | --- | --- |
| under 640 px | `compact` | `split` shows one pane with a way back; `toolbar` stands at the bottom; `table` shows the first column and those marked `on-phone`; a `dialog` fills the width; a `menu` comes from the bottom |
| 640 to 1007 px | `medium` | everything side by side that fits |
| from 1008 px | `wide` | the same, with the side of a `split` at full width |

Each span of a text keeps its own direction, so a name in it cannot turn round
the words beside it. In a dialog and in Home's own questions, signs that change
the direction become visible.

Every element that a person can use or that says something has a `label` (or
`title`, `alt`), and an empty one is refused. So each has a name for a screen
reader. Home gives the role, the state and the keys:

| Element | What a screen reader hears | Keys |
| --- | --- | --- |
| `group` | `section` with a label: a region. `bullets`, `numbers`: a list with its count. `toolbar`: a toolbar. Others: nothing of their own | in a toolbar: arrows, Home, End; Tab leaves it |
| `split` | two regions, `side-label` and `main-label` | Escape in the main pane goes back on a phone |
| `form` | a form with its label | Enter in a line field sends it; Ctrl/Cmd+Enter from anywhere in it |
| `text` | heading with its level, paragraph, code, quote or caption | links: Tab, Enter |
| `image` | an image with its `alt` | |
| `badge` | its label, then the tone in words when it is not neutral | |
| `rule` | a separator | |
| `button` | a button; with a menu: "menu", open or closed | Enter, Space; Down opens its menu |
| `toggle` | a switch, on or off | Space, Enter |
| `choice` | `menu`: a list box (with a search field from 12 options); `radio`: radio buttons, or check boxes when `many`; `segments`: radio buttons in one bar | arrows, Home, End, letters; Space |
| `field` | a text field, required or not, with its hint and its problem | the platform's own; Escape empties a search |
| `editor` | a text field of many lines | the platform's own; Tab moves on, Ctrl/Cmd+M makes Tab write a tab |
| `slider` | a slider with its value | arrows, Page Up/Down, Home, End |
| `tabs`, `page` | a tab list; tab 2 of 5, selected; its panel | arrows, Home, End |
| `menu` | a menu, its items, checked or not | arrows, Home, End, letters, Enter, Escape |
| `dialog` | a dialog with its title; the rest of the window is silent | Tab stays inside; Escape is `left`; the focus returns where it was |
| `rows` | `list`, `tiles`: a list box or a list; `table`: a grid with headings and "row 7 of 1,200"; `messages`: a log that speaks new messages | arrows, Page Up/Down, Home, End, letters; Enter opens, Space chooses, Shift extends, Ctrl/Cmd+A chooses all shown, Shift+F10 or the Menu key opens the menu |
| `progress` | a progress bar with its value; its stop button | |
| `status` | spoken when it changes; at once for `bad` | |
| `file-button` | a button, "chooses a file" | Enter, Space |
| `surface` | an application with its label; "press F6 to leave", and for a finger the button "Leave the picture" | with `keys`: every key but F6 while it has the keyboard. With `text` a finished word of a writing aid comes as one `key` with an empty `code` |

A surface with `shows` has the picture of one of Home's services, such as a
website in Browser. Home connects to it, plays its sound, brings it the keys, the
pointer, touch, a copy and a paste, and fits it to the room that is left in the
window, at least 240 px high. The app gets none of these, only `surface-active`,
and `media.show` and `media.play` to this surface are `invalid`. A name that is
over shows nothing.

F6 always moves out of a surface, and so does the button "Leave the picture",
which stands under it where a finger is the pointer. Home's own keys (F6, and Ctrl/Cmd with
Tab, W, T, N or Q) never reach an app.

**Drag and drop.** Rows with `drags` go to anything of the same window that
`accepts` rows; files from the device or from Library go to anything that
`accepts` files. With the keyboard: Ctrl/Cmd+X on the chosen rows takes them,
Ctrl/Cmd+V on the target drops them, Escape lets go. On a phone: hold a row, or
take "Move" in its menu, which Home adds. All of these give `dropped-on`.
Nothing is dropped from one app to another.

**Rows come in parts.** `rows` says how many rows there are and in which
`version`. Home draws the ones in view and sends `rows-wanted` for those it does
not have, with a page before and after. The app answers with `put-rows`. A part
for another version is dropped without a word, since the list has moved on. To
change a list, present a new `version`: Home asks again, and keeps the row at
the top by its key. Until the new rows are there, the person still reads the old
ones. A press on one of them waits, and the row is chosen after its `put-rows`, if
one with the same key and the same first cell is among the new ones. An item of
its menu wants all cells the same. What goes with that press (opening the row,
its menu, a button pressed after it) happens within a second or not at all. It is
over at once when the person scrolls or presses another row, when one more
`version` comes, and when the row comes back with `enabled` off. Home says then:
"That changed just now. Please press again." Whoever has read that and presses
the button again waits once more, as long as the row is still to come. That is
over when the list gives up after its tries, and when a third `version` comes
without an answer. Rows added
at the end need only a larger `total`, and a row whose text changes, such as an
answer that is still being written, only a
`put-rows` with the same version. `show` brings a row into view, the last one of a chat for
example. When a person is at the end of `messages`, Home stays at the end.
A row of `messages` that is not the person's `own` and names nobody in its
second cell is something that happened, such as "Ann joined". Home shows it as
one small quiet line between the messages, without a bubble and without buttons.

**Long text.** Home holds the text of an `editor`, so a person never waits for
the app while they write. The app hears `edited` with the newest revision, at
most ten times a second, and reads what it needs with `texts.read`. It writes
with the revision it has seen, and gets `conflict` when the person was faster.
Undo and redo are Home's.

**Time.** An app does not know the zone or the language of the person. A `span`
with `when` has a point in time, and Home writes it out: "24 December", "14:05",
"3 minutes ago".

**Forms.** Enter in a `lines` field makes a new line, except in a form whose
only field it is: there Enter sends and Shift+Enter makes the line, as in every
chat. Such a form may hold a group of buttons too, for what belongs to the
message. Home then shows the field, the buttons and the one that sends as one
card, and a `column` beside the form, for a conversation without messages,
stands in the middle of the room above it. Leaving a field, sending a form and
the `confirm` of a dialog send what was written first.

**Fields.** Home keeps what a person writes. When an app presents another
`value` for the field that has the keyboard, Home takes it only if the person
wrote nothing since the event that the app answers.

Home keeps the microphone out of its sandboxed app frames. In those frames
Assistant shows the question field for typing. Where the browser permits
dictation, Home asks for consent before it requests the microphone.

**Icons** are these names; another is refused:
`home back forward up down close check plus minus search menu more settings edit
trash restore copy cut paste save download upload share link open folder file
document picture music video archive person people chat mail bell star heart lock
unlock key shield wallet card send receive refresh play pause stop next previous
volume mute keyboard game globe calendar clock info warning error question eye
eye-off filter sort list grid table code terminal pin flag tag sun moon`

## Limits

Each is one number for every app. All live in `elastos-frame-rules` (`v3`), and
Home, the worker and the app library check with the same code. Home checks
again everything that a worker says.

### The screen

| What | Limit | Why this number |
| --- | --- | --- |
| Windows of one app | 8 | Home holds a whole screen for each; 8 full ones are 4 MiB |
| Elements in a window | 2,000 | A browser lays out about this many within one sixtieth of a second on a phone of 2020. Longer things are `rows` |
| Depth | 12 | Deeper boxes leave no room for text at 320 px |
| One screen | 512 KiB: the bytes of all its words, and 128 for each element | Half of the 1 MiB that one message between the worker and Home may have in its JSON part |
| Text of one element | 64 KiB, 1,000 spans | A long chapter. Longer text is an `editor` |
| A label, a title | 200 bytes | More does not fit a button at any width |
| A hint, a problem, an `alt`, a detail, an `empty` text, a `status` | 1,000 bytes | What a screen reader says in a minute |
| An element id, a key | 64 and 128 bytes | A key may hold a UUID, a content ID or a DID |
| Options of a `choice` | 500 | From 12 on Home shows a search; the list of countries has 249 |
| Items of a `menu` | 64, one menu below | Two screens of a phone |
| Pages of `tabs` | 32 | |
| Edits in one `change` | 500 | A quarter of a screen; more is a new `present` |
| A `field` | 4 KiB for one line, 64 KiB for `lines` | One line of 4 KiB is the longest web address in use; 64 KiB is a long letter |
| Fields of one `form` | 200 | |

### Rows

| What | Limit | Why this number |
| --- | --- | --- |
| Rows of one list | 200,000 | At 64 px each they are 12.8 million px high. Firefox draws nothing above 17.8 million |
| Rows in one part, or asked for at once | 200, and 256 KiB: the bytes of all words, and 128 for each row | Three screens of a large display |
| Rows that Home keeps of one list | 2,000 | The ones farthest from the view go first and are asked for again |
| Columns | 16 | |
| One cell | 64 KiB | One long answer of an assistant |
| Buttons and badges of a row | 4 and 4 | What fits at 320 px with a title |
| Chosen rows | 1,000 | |
| Levels of a tree | 16 | |

### Text, pictures, files

| What | Limit | Why this number |
| --- | --- | --- |
| Text of one `editor` | 1 MiB, 4 editors a window | A book of 500 pages has about 1 MB |
| One `texts.read` or `write` | 256 KiB | A page of an app gets the whole in four calls |
| Marks of an editor | 4,096 | |
| A picture the app gives | 8 MiB, in parts of 1 MiB | |
| All pictures an app gave | 128, together 64 MiB | Half of an app's own memory |
| A picture from a file | 32 MiB | A photo of 50 megapixels as JPEG |
| Any picture | 16,384 px a side, 64 megapixels | 256 MiB in the memory of the person's browser |
| Kinds of picture | PNG, JPEG, WebP, GIF | An SVG can name addresses and hold programs |
| One file, in or out | 100 MiB | The largest file that Library keeps |
| ... a file of Library that an app reads | 16 MiB | Library keeps a file as one sealed piece, and Home cannot open a part of a larger one yet. It says so when the person chooses it. `library.open` to read has no such limit |
| ... a file for the person's device, and what `library.pack` makes | 1,152 MiB | The largest folder that Library packs, 1 GiB, with the names of what is in it |
| One part of a file | 1 MiB | |
| Files chosen at once | 100 | |
| Saves under way | 4 | |
| All files one run of an app holds, in and out | 1 GiB | Ten of the largest |

### Calls, services, the desk

| What | Limit | Why this number |
| --- | --- | --- |
| A task | 30 minutes, 8 at once | A model of 40 GiB is checked in about 10 |
| What a task brings | 16 MiB | The largest read of an app today |
| What goes into a task or a service call | 1 MiB | The largest body of a call today |
| A service call | 30 seconds | Longer ones are tasks. The time a person takes to answer Home's own question does not count; it stands for 5 minutes |
| What a service answers | 1 MiB | |
| Service calls | 240 a minute, 8 at once | Four a second, for a screen that a person looks at |
| A copy to the clipboard | 256 KiB | |
| A start value for another app | 4 KiB | It names a thing; it does not carry it |
| A press | once, 10 seconds | Long enough to read a file before a save, too short to be kept |
| The badge | 0 to 9,999 | |

### Moving pictures, sound, events, work

| What | Limit | Why this number |
| --- | --- | --- |
| Pictures a second | 60 | `show` waits for the next sixtieth |
| Size of a surface | 1,920 by 1,080 | |
| Data of one picture | 4 MiB | 1,024 by 1,024 in `rgba8`. A larger one goes as `rgb565`, JPEG, WebP, or only the area that changed |
| Data a second, one app | 40 MiB | 60 pictures of 640 by 480 in `rgb565` with sound |
| Surfaces that move | 2 a window | |
| Sound | 8,000 to 48,000 samples a second, 1 or 2 channels | |
| Sound that waits | 250 ms | More is heard as a delay; `play` refuses it |
| Events that wait for the app | 1,024; one answer has at most 64 | |
| `next-events` waits | 30 seconds | |
| Work of the app, nobody looks | 4 million steps a second | As every app of 0.2 |
| ... while a window is in front of the person | 400 million a second | A fifth of one core of a small computer |
| ... while it has a surface that moves | 1,500 million a second | An emulator of a hand-held console at 60 pictures a second needs about 1,000 million |
| Memory | 128 MiB | As every app of 0.2 |

An app that would work more than this waits at its next call and then goes on;
it is not ended for it. After `show` answered `false` the next picture has to be
whole: nobody saw the one before.

A person looks at a window while Home's page asks for it and the page itself is
in front. That is Home's own observation. An app cannot claim it.

When 1,024 events wait, moves of the pointer and repeated `rows-wanted`,
`edited`, `slid` and `moved` are replaced by the newest one. Anything else a
person does is then answered with "The app is busy. Try again." and is not lost
in silence.

## Files

**In.** A `file-button` opens Home's own choice: from Library, or from the
device in the person's hand. A file of Library can only be chosen when the
manifest's `asks` cover it, with `read`, and with `write` too when the button
says `may-change`; the press then gives the right to that one file. Home's
choice says to the person that the app may change it, and System lists it as a
file that the app changes. A run holds up to 256 rights at a time. Home does the upload in parts and shows how far it
is. The app gets `files-chosen` when everything is there: for each file a grant,
the last part of its name, its size and its type. It reads with
`files.read(grant, from, max)`. A file dropped on an element comes in the same
way. What was refused comes as `files-refused` with the reason, in words.

The `resource` of such a grant begins with `localhost://picker/given/`. The rest says
nothing about the file and is good in this run alone. A call that is about the file
names it so in its params.

An uploaded file belongs to this run of the app. Home deletes it when the app
ends, or when all its rights end together. To keep it, the app saves it.

**Out.** The app calls `files.start`. For `library` and `device` that needs a
press: Home asks the person for the place in Library and never overwrites
without a question, or the person's browser saves the file. `over(grant)` needs
no press but a file chosen with `may-change`, and is a `conflict` when the file
is no longer the one that this app read or saved, or when the app has not read
it at all. When the right to it ends, a save that is still on its way ends too.
In Library a file is replaced only when it is the one that was there when the
person heard that its name is taken; of a newer one they hear again. The app
sends parts in order with `files.put`; the last one closes the save. A file
appears whole or not at all. Home keeps one for the device until the page has
all of it, and `ended` comes then.

## Long calls

`tasks.start` takes a call to a provider (as in `elastos:core/providers`, with
the same grants, rules and answers) or to a service of Home. The answer comes at once. Then
`moved(task, done, of)` comes at most four times a second when the other side
says how far it is, and at least every five seconds with `done` as it was, so a
screen can show that it goes on. `ended` comes exactly once: `done` with the
size, `failed`, or `cancelled`. After `done`, `tasks.read` gives the bytes in
parts; Home keeps them until the empty last part or the end of the app. After
`failed` it gives what had come by then in the same way, so an app can show the
words of a model that broke off. Home lets go of the oldest of these when the app
starts another task and has no place left. After `denied` there is nothing to read.

`tasks.cancel` stops the wait at once. What had happened by then has happened:
a cancelled copy may have copied some files. Home finishes the one it has in hand
and does not begin with the next.

## Home's own services

`home.ask` names a service, an operation from the list below, and a JSON object.
Everything outside the list is refused by name, in the worker and again in Home.

**The right.** The manifest lists what the app may ever ask for:

```json
"asks": [
  { "resource": "elastos://home/contacts", "actions": ["read", "write"] }
]
```

The app calls `handles.request("elastos://home/contacts", ["read"], "…")`
once in a run, and the person decides, as for every other right. `read` lets it
use the operations marked **read**, `write` those marked **change**. An
operation marked **Home asks** needs `write` too, and Home then puts its own
question in front of the person each time; the app cannot answer it, word it or
skip it. A right ends with sign-out, with the lock of Home, and when the person
takes it back.

The person of every call is the one who opened the app. No operation takes a
person, a session or a token as a parameter, and no answer has one. Addresses of
Home's pages, tokens and places on the disk are left out of every answer.

Answers may get more fields later. An app ignores what it does not know.

### `contacts`

| Operation | Kind | In | Out |
| --- | --- | --- | --- |
| `list` | read | `{show?, find?, from?, max?}` (max 200) | `{at, total, found, contacts:[{id, public_id, name, handle?, status, can_message, conversation?, online?}], nearby:[{id, name, handle?, status, last_seen_at}], requests}` |
| `nearby` | read | `{find?, from?, max?}` (max 200) | `{at, total, found, nearby}`, the people who are public now |
| `who` | read | `{id}` (a public ID, or an Elastos Number) | `{status, message, person?}`: who that is, as far as this Home knows. Nobody else is asked, except whoever keeps the numbers |
| `add` | change | `{id, person?}` (a public ID or a number somebody gave the person) | `{status, name, message}` |
| `ask` | change | `{id}` (from `nearby`) | `{status, message}` |
| `remove` | change | `{id}` | `{message}` |
| `confirm` | change | `{id, digits}`: the 24 digits that a contact with a new key read out | `{message}` |
| `refresh` | change | `{}` | `{message}` |
| `block` | change | `{id}` | `{message}` |
| `unblock` | change | `{id}` | `{message}` |

`id` of a contact is Home's name for them, for `remove`, `block` and
`library.share`; `public_id` is what the person can give others, and `block` and
`unblock` take it too. `list` and `nearby` come in parts: `total` are all of
them, `found` those whose name or handle has `find` in it, and `at` names the
whole answer. When it is another one than before, something in the list changed.
`nearby` in `list` holds the first 200.

A number can go to somebody else. So `who` also names the `person` behind it, and
`add` with a number says that name again: whom the person saw. Home refuses it
without one, and when the number leads to another person or device by then. An app
sends it from a press on a screen that shows whom `who` named, not from the press
that sent the field.

Home's own People has this service and `profile` from the start, as nobody is
asked today when they open People. It alone may `block`, `unblock` and `confirm`, and it
alone gets more than contacts: `show` is `everybody` (all but the blocked),
`contacts` or `blocked`; `status` is also `requested`, `on_hold` (a contact whose new key
nobody here has confirmed), `declined`, `removed`,
`removed_you` or `blocked`, with `at` in milliseconds since 1970 and a `note` when
a request waits longer than usual; `asking:[{id, name, handle?, at}]` are the
people who wait for an answer in Inbox, whose `id` is for `block`; `connected` is
how many are contacts and `blocked` how many are blocked; and `public` in `profile`
has `in_community`, whether Community shows this person to everybody there. Where Elastos
Numbers are on, `profile` has `number:{known, own}` too: the person's own number, or
`null` when they have none, and `known` is false while Home cannot say which. Any other app gets the contacts, whatever it asks for.

### `profile`

| Operation | Kind | In | Out |
| --- | --- | --- | --- |
| `read` | read | `{}` | `{state, id?, name, suggested?, public:{can, on, status, message, reachable}}`; `state` is `ready`, `new` or `unavailable`, `suggested` a name from the sign-up, and `reachable` is false on a Home that has no way to other people's Homes |
| `rename` | change | `{name}` | `{name, message}`; the first one creates the Profile |
| `public` | change | `{on}` | `{on, status, message}` |

### `inbox`

| Operation | Kind | In | Out |
| --- | --- | --- | --- |
| `list` | read | `{from?, max?, at?}` (at most 500 entries) | `{at, total, unread, attention, pending, entries:[…], next?, over?}`, the newest first |
| `seen` | change | `{id, mark?}` or `{ids, marks?}` (at most 500) | `{changed?}`: the ids that are another entry by now, and stay new |
| `dismiss` | change | `{id, mark?}` | `{}` |
| `refuse` | change | `{id, answer?, mark?}` | `{message}` |
| `answer` | Home asks | `{id, answer, mark?}` (from `answers`) | `{message, opens?}`; Home does the passkey step when one is needed |

An entry is `{id, app, kind, title, body, severity, read, at,
answers:[{id, label, says, asks, look}], can_refuse}` and has these as well:

- `facts`: what a person reads before a yes: `{label, value}`, `at` in place of `value` for a time, `more` for a detail
- `outside`: the words of the title and the body that another person, app or site chose
- `on`, `site`: the time that ends the body, and the site in Browser that asks
- `waits`, `reads`, `dismiss`: it still needs an answer; being shown is all it needs; it can be put away
- `settled`: the person has decided it already, and it stays for them to look at
- `elsewhere`: an app asked for it, and Home's page can put the question over that app
- `opens`: `{label, app, start}`, for `desk.open-app`
- `cut`: the title, the body or the facts are longer than an app gets; Home's question shows all of them
- `mark`: names exactly this content

`says` is `yes` or `no`. With `asks` the answer goes through `answer`, and Home
puts its question; a no that takes nothing away goes through `refuse`. `next` is
the `from` of the next part. A later part belongs to the list named by `at`, and
is a `conflict` when Home does not have that list any more. With `mark`, an
answer to a request that changed meanwhile is a `conflict` too, and so is a
`dismiss`: a chat has one entry for all its messages, and a newer one stays.
`answer` waits for a person, so an app calls it as a task. `over` are the
questions of this service that Home still asks although nothing can come of
them, `{id, answer}`: their request is gone or is another one. An app ends the
task that asked with `tasks.cancel`.

An app can say no for the person, never yes. A yes is given in Home's own
question, which shows the whole request. What moves money has no yes here:
`opens` leads to Wallet, which shows everything a person has to see.

Home's own Inbox, the one that comes with a release, has this service from the
start: it is where a person answers what apps ask for. Home opens it at one
request with the start value `{"notification_id": "…"}`. When it runs already,
that comes as one more `message`.

### `library`

`id` is Home's name for an object, such as `localhost://Users/…/Notes.md`. It is
no place on the disk. `revision` is optional; with it, `conflict` says that the
object changed.

| Operation | Kind | In | Out |
| --- | --- | --- | --- |
| `places` | read | `{}` | `{places:[{id, name, kind, empty?}]}`; `kind` is `documents`, `pictures`, `trash`, `spaces` and so on |
| `list` | read | `{id, from?, max?}` (max 500), or `{find, max?, fresh?, wait?}` | `{id, total, objects:[object], unsure?}`: folders first, then files, then links, each by name. Long names bring fewer than asked for. `unsure` when Home could not check which documents an earlier release published |
| `look` | read | `{id}` | `{object, unsure?}`, `unsure` as in `list` |
| `open` | read | `{id, may_change?}` | `{file:{resource, name, size, media_type, may_change}}`. `handles.request(resource, ["read"])` gives the right to it for `files.read` and `picture.file`, and nobody is asked again. An `elastos://` address of a shared file goes too. With `may_change` it needs `write` too |
| `pack` | read | `{ids, as}` (`zip` or `tar.gz`, up to 1,000 ids) | `{file:{resource, name, size, media_type, may_change}}` as with `open`: one file with all of them. It stays with this run of the app and is not in Library |
| `show` | read | `{id, with?, revision?}` (`with` from `viewers`, or `creator` for a file whose `can` has `protect`) | `{}`; Home opens it in the app that fits, as a press on it does. Creator opens with this file, to list it for sale. Needs an event with a press in the last 10 seconds |
| `status` | read | `{id}` | `{lines:[{label, value}]}`: how a shared object is kept. A line that is a time has `at`, in milliseconds since 1970, and no `value` |
| `changes` | read | `{since?}` (`at` of the answer before) | `{at, changed}`; `changed` has the ids of what changed, or is `true` when Home does not know which |
| `photo-months` | read | `{at?, made?}` of the answer before | `{at, made, total, waiting, looked, can_draw, heic, months:[["2026-12", 10]]}`; with both it waits up to 25 seconds for news, so an app starts it as a task ([PHOTOS.md](PHOTOS.md)) |
| `photos` | read | `{at?, from?, max?}` (max 500) | `{at, from, total, photos:[photo]}`, newest first; `conflict` when `at` is an older order. `picture.home` takes `photo:<id>` for the small picture and `photo-large:<id>` for one that fills a window. With `<mark>;` before the id, the `mark` of the photo, a changed photo has another name, so nobody sees the old picture |
| `turn-photo` | change | `{id, quarters?}` (1 to 3, to the right) | `{photo}`: only the camera's note in the file changes, so four turns give the same file. For a photo with `can_turn` |
| `share-with` | change | `{id}`, a file | `{}`; Home's own sheet asks the person with whom they share it, and sends it. Only Library of this release may do this. Needs an event with a press in the last 10 seconds |
| `make-folder`, `make-file` | change | `{in, name}` | `{object}`; `conflict` when the name is taken. A folder of this name that is there already is the one `make-folder` answers |
| `keep` | change | `{in, file, name?}` (`file` is the `resource` of a file that this app holds) | `{object}`; `conflict` when the name is taken. Then the app holds a file from the device no longer. While the disk is full it is `invalid`, "The disk of this Home is full…", and the app still has the file: once there is room the same call goes |
| `rename` | change | `{id, name, revision?}` | `{object, links_left}` |
| `move`, `copy` | change | `{id, to, revision?}` | `{object?, links_left, note?, also?}`; `also` names, for the new `id`, other places where an earlier try that was stopped may have left a part |
| `compress` | change | `{ids}` | `{object}` |
| `extract` | change | `{id, revision?}` | `{object, note?}` |
| `trash` | change | `{id, revision?}` | `{object}` |
| `restore` | change | `{id, to?}` | `{object}`; `to` is another folder than the one it came from |
| `repair` | change | `{id}` | `{object, note?}`: makes a shared object complete again |
| `delete` | Home asks | `{id, revision?}` (only what is in Trash) | `{}` |
| `empty-trash` | Home asks | `{revision}`, that of Trash as `look` gave it | `{count, stays?}`; `conflict` when something came to Trash or left it since, also while the question stood there. Nothing is deleted then. `stays` has the names of folders that Home left, because it could not tell whether they are whole |
| `publish`, `unpublish` | Home asks | `{id, revision?}` | `{object, note?}` |
| `share` | Home asks | `{id, with:[contact id]}` | `{object, note?}` |

An operation with `{id, revision?}` also takes `{ids, revisions?}`, up to 1,000,
and answers `{objects, refused:[{id, why, kind}], links_left, note?, also?}`; `kind` is
the first word of the refusal. One that is
refused does not keep Home from the others, and Home asks once for all.
`links_left` counts links that stay behind because they lead out of the folder.

`list` with `find` looks in all folders but Trash and Spaces, for what has these
words in its name or its text: `{total, unread, objects:[{id, name, kind,
media_type, size, modified_at, in:{id, name}, found_in, viewer?}]}`, at most 50.
While `unread` texts are left, one more call with `wait` answers when they are
read, so an app starts it as a task. `fresh` looks at the folders as they are
now, after a change. `look` has the rest about one of them.

An `object` is `{id, name, kind, media_type, size, created_at, modified_at,
revision, can, viewers:[{id, name}], viewer?, picture?, shared, sharing?, link?,
blocked?, was_in?, shared_with?, source?, unfinished?}`. `kind` is `folder`, `file` or `link`. `can` has the names of
the operations that Home would do with it now. `picture` is a name for
`picture.home`. `sharing` is `shared`, `protected`, `broken`, or `document` for a
file that an earlier release published from Documents: `unpublish` takes it back,
and until then it keeps its name and place. `shared_with` has the names of the
people who got it alone, and `source` says where a thing in a Space really is.
`blocked` says why Home cannot open it. `was_in` is the folder an object in Trash came from.
`unfinished` marks a folder that Home did not finish moving to Trash or out of it: Empty Trash leaves it.

`open` to read, and `pack`, bring the file as it is now. A run holds 16 of them at
a time, together 400 MiB, or one packed folder that is larger; the 1 GiB above is
for the other files. One that the app has read to its end goes for the next
one, and then one that it has left alone for a minute. `open` with `may_change`
gives a right to the file itself, so the manifest's `asks` have to cover it, as
for a file button. What came by `open` or `pack` ends with the app's right to
Library, also in the middle of a call: without `write` nothing is saved over it
and `keep` puts nothing into a folder, and without `read` nothing of it is read,
shown or copied any more. Its pictures leave the screen. The files that a person
chose or dropped themselves stay.

### `catalog`

What is on this Home and what others offer: apps, models and protected items.
Home talks to other Homes or a chain, or waits for the person, in
`shared-models`, `channels`, `items`, `item`, `facts`, `add-item`, `buy`, `copy`,
`pass`, `passes`, `paid-apps`, `pass-channels`, `sell-pass`, `buy-pass`,
`replace-fee`, `ask-publisher`, `install`, `remove`, `remove-service`, `remove-webspace`,
`connect-pool` and `allow-access`. That may last longer than one call, so an app
starts these with `tasks.start`. The four about selling a pass answer
`{state: "refused", code, message?}` when Home says no.

Home's own Marketplace has this service from its start. Every other app gets
what the person reads in the question: it sees which apps they have and which
are offered, and it can ask for the operations marked **Home asks**. The ones
marked **change**, and `shared-models`, `mine`, `item`, `pass`, `passes`, `copies` and
`channel-access`, which tell of contacts, sales and what the person has, belong to
Marketplace alone. Another app hears `denied`. In `items` it sees the market as
anybody does: only Marketplace reads there what this person has.

| Operation | Kind | In | Out |
| --- | --- | --- | --- |
| `installed` | read | `{}` | `{apps:[app], protected_items, numbered_copies, owner, lists}` |
| `offers` | read | `{}` | `{items:[{id, name, about, version, maker:{key, approved, asked}, asks:[text], state, installed, service, webspace, incompatible, paid, numbered, needs:[{word, key, here, offered, incompatible}]}], services:[service], webspaces:[{id, title, version, key, about, state, says:[text]}], looking, lists}`; `state` is `available`, `update`, `waiting` or `installed`, and `incompatible` says why a service does not run on this computer |
| `models` | read | `{}` | `{state, models:[{id, name, about, version, size, fits, blocked, maker:{key, checked}, runtime}]}`; `blocked`: this computer starts no model until its admin allows it |
| `model` | read | `{id}` | `{id, runtime}` |
| `shared-models` | read | `{}` | `{models:[{id, name, owner, ends_at, facts:[{term, value}]}], unreachable}` |
| `access` | read | `{}` | `{needs:[{host, purpose}], can_allow}`: addresses outside this Home that the owner has not allowed |
| `channels` | read | `{}` | `{state, channels:[{id, name, about, kinds, items, picture?}]}` |
| `channel-access` | read | `{ids}` | `{channels:[{id, state}]}` |
| `items` | read | `{}` | `{state, items, at, wait}`: protected items that others offer; `wait` is how many seconds a new one usually waits for the chain |
| `mine` | read | `{}` | `{listings, bought:[{chain_namespace, ledger, token_id, metadata_cid, seller_address, bought_at}], truncated}`: protected items of this person; `bought` are those that they paid for on the market and that have no copy on this Home yet |
| `prices` | read | `{}` | `{coins}` that a price can be in |
| `item` | read | an item of `items` or `mine` | `{listing, at}` with its offers, or `{code, ready_at?, at}` |
| `facts` | read | `{ids}` (max 32) | `{facts:[{id, name, picture?}]}` |
| `pass` | read | `{id}` of `offers` | what Home says about the pass of a paid app now: `{state, chain?, offers?, offer?, paid?, mine?, code?, said?}`; `state` is `offered`, `held`, `buying` or `refused` |
| `passes` | read | `{}` | `{on, currencies, passes:[{app_name, state, price, pay_token, currency, copies, channel, mine, item?}], unread}`: the passes that this Home sells; `state` is `asked`, `sent` or `on_sale`. `currencies` and `passes` are `null` when Home could not look, and `currencies` also while paid apps are off. Only for the owner |
| `paid-apps` | change | `{on}` | `{on}`: the owner's switch for paid apps |
| `pass-channels` | change | `{}` | `{channels, needs_approval, known}`: the channels of the maker's wallet; `known` is false when Home could not look. Home may leave a question in Inbox. Only for the owner |
| `sell-pass` | change | `{app_name, terms?:{price, pay_token, copies, channel}}`: the terms that the owner saw; without them only a recorded sale goes on | `{state}`: `on_sale`, or `waiting` with its `stage`; the yes to money is given in Wallet |
| `copies` | read | `{}` | the person's numbered copies: `{coins, yours, borrowed, offers, editions, people:[{id, name}]}` |
| `get-model` | change | `{id}` | the state of the model's work |
| `stop-model` | change | `{id}` | the same |
| `keep-model` | change | `{id, keep}` | the same |
| `add-item` | change | `{link}` | `{done}` or `{refused}` |
| `buy` | change | an offer of `item` | `{done}` or `{refused}`; the yes to money is given in Wallet |
| `copy` | change | an item the person owns | `{done}` or `{refused}` |
| `buy-pass` | change | `{id, seller, price, pay_token, go_on?}`: the terms that the person saw; with `go_on` nothing starts, only a recorded purchase goes on, also after its offer has ended | `{state}`: `held`, `waiting` with its `stage`, or `refused` with its `code` and `started`, when a purchase is recorded; the yes to money is given in Wallet |
| `replace-fee` | change | `{effect_id, replacement_hash}`: the `fee_replacement.effect_id` of a purchase that waits, and the transaction that the wallet sent in its place | `{done}` or `{refused:{said}}` |
| `ask-publisher` | change | `{id}` of `installed` | `{approved}`, after the owner answers on Home's own card |
| `copy-step` | change | one step: `buy`, `offer`, `withdraw`, `take` or `return` | the same as `copies`, after it |
| `install` | Home asks | `{id}` of `offers` | `{done, said, review?}` |
| `remove` | Home asks | `{id}` of `installed` | `{said}` |
| `remove-service` | Home asks | `{id, files}` of `services` | `{said}`; the apps that use it go with it |
| `remove-webspace` | Home asks | `{id}` of `webspaces` | `{said}`; what people put into it stays theirs |
| `connect-pool` | Home asks | `{}` | `{said}`; Home does the passkey step |
| `allow-access` | Home asks | `{}` | `{}`; Home does the passkey step |

A `service` is `{id, word, version, key, about, state, note?, update?, can:[text],
saved, used_by:[text]}`. Its `id` names the apps beside it too, so an old screen
removes nothing that came later. `install` brings the services that an app needs
before the app. The answers about a pass and about a numbered copy are those of
Marketplace's page (`gateway_marketplace_pass.rs`, `gateway_owned_copies.rs`); an
app gets no key of a person, and a name for them that is good only here.

An `app` is `{id, name, about, version, kind, installed, removable, opens?,
maker?, trust, signed, can:[text], takes:[text], needs:[text], pays, protected,
shared_content, type, viewer?, picture?, note?, asks?, next?, withdrawal_reason?,
available_version?, notification_id?}`. `note` is what Home
says of its maker. `opens` is `{app,
start}` for `desk.open-app`. `trust` is `revoked` when the publisher took this
version back. `withdrawal_reason` gives the publisher's explanation when present.
For an owner signed in with a passkey or wallet, `available_version` and
`notification_id` give the available version and its Inbox card ID together.
Marketplace opens Inbox with `{notification_id}` to show that card.
`asks` is what the owner allowed, and `next` is the version that
waits for the owner, `{version, asks}`. A new publisher is approved in Home's
own card with the owner's passkey; `install` waits for it. `picture` is a name
for `picture.home`. `lists` is another word when an app came, went or changed,
so an app that asks for the offers now and then knows when to ask for the
installed ones again. While Home cannot look, `offers` and `prices` are refused
with `unavailable` and never answered with an empty list, so an app can keep
what it knew. `at` is the time of day in seconds, for what ends or begins later.

### `assistant`

| Operation | Kind | In | Out |
| --- | --- | --- | --- |
| `models` | read | `{}` | `{models:[model]}` |
| `begin` | change | `{request, model, messages:[{who, text}], max_tokens?}`, or `{request, model, prompt}` for a model that makes pictures | `{run}`, or `{waits_for, said}` when the owner has to say yes first; `waits_for` is an entry of `inbox` |
| `follow` | read | `{run}`, as a task | the answer from its first letter to its last; `moved` counts its bytes. For a picture `{resource, picture?}` |
| `line` | read | `{run, reading?}` | `{waits, ahead}` reports the queue until the first letter arrives. With `reading: true`, checks that the run completed and returns `{}` while Assistant shows the answer. |
| `end` | change | `{run}` | `{}`: the person's Stop |
| `keep` | change | `{model}` | `{}`: a model of this computer stays on the device |
| `agents` | read | `{}` | `{on, agents:[{id, name, active, state}]}`; only for the owner |
| `stop-agent` | change | `{id}` | `{state, unknown?}`; `unknown` names a step whose end nobody knows |
| `ask` | change | `{model, messages:[{who, text}], max_words?}`, as a task | the answer as text; `moved` counts its bytes, and `tasks.read` gives what is there so far |
| `read` | read | `{}` | the person's conversations and notes, `{revision, workspace}` |
| `write` | change | `{revision, workspace}` | `{revision}`; `conflict` when it changed |

A `model` is `{id, name, where, makes, ready, why?, waits_for?, goes_to, facts:[{term,
value}], context?:{window, answer}, most_bytes?, cid?, getting?:{done, of}}`. `where` is
`this-computer`, `someone` or `outside`, `makes` is `text`, `image` or `video`,
and `goes_to` says who reads the messages. `context` counts tokens, and
`most_bytes` the bytes that a question may have. `who` is `system`, `person` or
`assistant`.

The list can have a gap, and the answer says so beside it: `unread` when Home
could not read which models are its own, `looking` when a model should be there
any moment. `only_outside` says that no model runs on this Home.

An empty list means that there is nothing: `models` on a Home that was given no
model, `agents` while agents are off (`on` is false) or for somebody who is not the
owner. When models were set up and nobody answers for them, or when Home cannot
read the list of agents, the answer is `unavailable`, and a later look can work.

`ask` ends with its task. A run of `begin` goes on when the app is closed, until
its answer is whole or `end` stops it; `follow` can be started again for it at any
time, also after a new start of Home, and stopping that task stops only the
looking. The same `request` twice is one run. A picture's `picture` is a name for
`picture.home`. Each answer but that of `ask` and `follow` has `at`, the
milliseconds since 1970, for what an app writes down with a time.

A person's conversations can be 8 MiB, more than an answer of a service. An app
that keeps them uses `localhost://assistant/workspace-v2` instead of `read` and
`write`.

Home's own Assistant has this service, `inbox`, `settings` and that record from
its start, as its page had. Every other app is asked about, and the person decides.
`agents`, `stop-agent` and `keep` belong to Assistant alone, because the question
speaks of models and conversations. Another app hears `denied`.

### `settings`

| Operation | Kind | In | Out |
| --- | --- | --- | --- |
| `read` | read | `{}` | `{version, channel, update?:{version}, appearance:{theme, accent, accent_custom, dock_auto_hide, sounds, focus_mode}, guests, community}` |
| `appearance` | change | exactly one field of `appearance` | `{appearance}` or `invalid` for zero, multiple or unknown fields |
| `channel` | Home asks | `{channel}` | `{channel}` |
| `guests` | Home asks | `{on}` | `{on}` |
| `open` | change | `{page, agent?, task?}`: `passkeys`, `recovery`, `lock`, `opening`, `update`, `storage`, `models`, `agents`, `connection`, `numbers`, `licences`, `permissions`, `language` | `{}`; Home shows its own page. With `agents`, `agent` selects the agent and `task: true` opens its task and documents |

Passkeys, the Recovery Kit, the lock and keys have no operation. Home does them
in its own pages, and `open` leads there.

### `wallet`

The app `wallet` of Home's own release is answered for every operation below
except the six `phone-` ones, and it has this right from the start: a person
who opens Wallet is not asked whether Wallet may show their wallet. The app
`wallet-walletconnect` of Home's own release is answered only for those six,
and it has the same right from the start. Every other app is refused, also
when its manifest asks.

Keys never come into this service. A payment, a signature, a removed address
and a recovery key happen in Home's own question, with the passkey, each time.

| Operation | Kind | In | Out |
| --- | --- | --- | --- |
| `read` | read | `{after?}`, the `account_id` of the last address that the app has | `{ready, note?, accounts:[account], more, default_accounts:[{account_id, chain_namespace, intent, set_at}], sign_in:[{address, chain_namespace, connector, wallet_display_name?}], sign_in_ready, connections:{metamask, unisat, walletconnect}, view:{hidden, currency}}` |
| `balances` | read | `{of:[{chain_namespace, address}]}` (at most 32, and only addresses of this person) | `{balances:[{chain_namespace, address, state, units?}]}`; `state` is `known`, `refused` (an owner has not allowed the address that knows it) or `unknown`; `why` is `made_up_address` when a VPN app hides the real one; a task |
| `prices` | read | `{shown}` (the person looks at them, so Home may ask an owner in Inbox) | `{stale, unavailable, prices:{ELA:{usd, change24h}}}`; a task |
| `requests` | read | `{from?, max?}` (max 200), what waits for the person first, then the newest | `{ready, total, waiting:[request], requests:[request]}`, without what they sign. `paid` is one line with how much went to whom, once the chain or another wallet said so. `unanswered`: another wallet got this payment and did not say what became of it; then `paid` says what to look for |
| `request` | read | `{id}` | `{request}`, with `review` and `review_hash`: everything it would sign, or neither, also when no answer holds all of it. `danger`: it could take something away and nobody can say what it does. `review_failed`: Home could not check now what another wallet would sign |
| `receive` | read | `{id}` | `{address, code}`; `code` is the square to scan, one text of `0` and `1` for each line |
| `access` | read | `{}` | `{needs:[{host, purpose, network?}], can_allow}` |
| `view` | change | `{hidden?, currency?}` (`usd`, `btc`, `ela`) | `{view}`, kept for this person |
| `create` | change | `{kind, label}`; `kind` is `evm` or `bitcoin` | `{}` |
| `rename` | change | `{id, label}` | `{}` |
| `default` | change | `{id}` | `{}`; for payments, or for Bitcoin signing |
| `reject` | change | `{id, not_sent?}`; `not_sent` is the word of a person who looked into their other wallet | `{outcome}`: `rejected`, or `dismissed` when the other wallet may already have sent it, or `not_sent` |
| `check-activity` | change | `{id?}` | `{}` Home checks unconfirmed payments before Wallet reads Activity. With the `id` of an `unanswered` one, `{number_used}`: whether the address has made a payment with its number or a later one, or `null` when Home could not look. It sends no payment. |
| `prepare` | change | `{id, chain_namespace, to, amount}` | `{address, review, review_hash, units, fee_units?, coin?}`: the whole payment that `send` would sign, for 5 minutes, and the amount and the most that its fee takes as numbers, so that the app can say what they are worth; a task |
| `send` | Home asks | the four fields of `prepare` and `review_hash` | `{state, transaction_hash?}`; `state` is `sent`, `pending` or `unknown` |
| `approve` | Home asks | `{id, review_hash}` | `{}` |
| `connect` | Home asks | `{wallet}`: `metamask` or `unisat` | `{}`; Home's page asks the wallet of the browser |
| `hand-over` | Home asks | `{id, payload_hash?}`, the hash for a payment | `{state}`: `done`; Home shows a payment first, and the wallet of the browser signs it |
| `remove` | Home asks | `{id}` | `{}` |
| `show-key` | Home asks | `{id}` | `{}`; Home shows the recovery key on its own page |
| `import-key` | Home asks | `{}` | `{}`; Home asks for the recovery key on its own page |
| `allow-access` | Home asks | `{hosts}`, all of them from `access` | `{}` |
| `phone-state` | read | `{}` | the phone view: `schema`, `stage`, `until`, `code_id`, `phone`, `accounts`, `line`, `asked`, `news`. A poll never starts a change |
| `phone-connect` | change | `{}` | the same view, and once `picture`: the name of the square to scan. The pairing text stays with Home |
| `phone-disconnect` | change | `{}` | the same view after the connection or the code has ended |
| `phone-link` | change | `{address, chain_id}` | the same view after Home asks the phone about that address |
| `phone-review` | Home asks | `{request_id}` | the same view. Home looks up the request, shows its full contents, takes the person's decision, and uses the stored hash once |
| `phone-permission` | Home asks | `{}` | the same view. Home asks an admin whether WalletConnect may connect wallets, with the passkey. While WalletConnect is off, the other `phone-` operations answer `{error, permission?}`; `permission` is `ask`, `admin` or `cleanup` |

`read` gives as many addresses as one answer holds. While `more` is true the app
asks again with `after`, and Home goes on behind that address.

What Home asks is always the whole of it: the same `review` that `request` or
`prepare` gave, under the same `review_hash`. When one word of it differs by
then, `conflict` says so and nothing is signed.

After `unknown`, `timeout` or `internal` from `send` and `approve` nobody knows
whether it happened. The app says exactly that and offers no second try.

### `browser`

For the Browser of this release and for no other app: any other one is `denied`,
whatever its manifest says. The person answers in Inbox whether Browser may open
websites, so this service needs no right of its own and Browser asks for none. The
Engine's session belongs to one run of the app and ends with it.

| Operation | Kind | In | Out |
| --- | --- | --- | --- |
| `state` | read | `{}` | `{permission, request?, stage, address?, seconds?, picture?, many_tabs, front, tabs:[{id, address, title, loading, failed, can_go_back, can_go_forward}], downloads:[{id, name, size, got, state, why?}], asks_file?:{request, many}, page_question?:{id, kind, site, message, default_text}, notice?, wallet_notice?:{id, about, site, chain}, display, way_out, said?:{text, tone}}`; `permission` is `never`, `asked`, `on` or `off`, `stage` is `closed`, `opening`, `open` or `closing`; `picture` names a `surface.shows` surface |
| `choices` | read | `{}` | `{displays:[{id, name}], show_displays, ways_out:[{id, name}], display, way_out}`; here and in `state`, `display` and `way_out` are empty for the usual one and `null` when Home could not read what the person chose |
| `ask-permission` | change | `{address?}` | `{request?}`; the question is in Inbox, and the address opens after a yes |
| `open` | change | `{address, tab?}` | `{}`; `state` says how far it is; a `conflict` while `display` or `way_out` is `null` |
| `back`, `forward`, `reload`, `stop` | change | `{tab?}` | `{}` |
| `new-tab`, `show-tab`, `close-tab` | change | `{address?}`, `{tab}`, `{tab}` | `{tab?}` |
| `choose` | change | `{display?, way_out?}`, empty for the usual one | `{}` |
| `close` | change | `{}` | `{}`; the Engine ends and keeps the profile |
| `seen` | change | `{}` | `{}`; clears `said` and `notice` |
| `give-file` | change | `{request, name, media_type, size, from, part}`, at most 512 KiB in base64, 16 MiB in all | `{got}` |
| `refuse-file` | change | `{request}` | `{}` |
| `answer-page` | change | `{id, accept, text}` for the current `state.page_question`. Only an accepted prompt can carry text. | `{}` |
| `download-read` | read | `{id, from, max}` | `{size, from, part}` |
| `download-drop` | change | `{id}` | `{}` |
| `forget-everything` | Home asks | `{}` | `{removed}` |

`service-changed` with the name of a service comes when something in it changed
for this person while a window of the app is open, at most once a second, and
only for services that the app may read.

## Refusals

A refused call changes nothing. The first word is the `bus-error`, and the text
is for a person.

| Refused | Answer |
| --- | --- |
| Something over a limit of this page | `invalid`: "a window has at most 2,000 elements", and so on, with the number |
| An empty label, a wrong id or key, the same id twice, a parent that is not there or stands later | `invalid`, with the id |
| A child where none may be: `page` outside `tabs`, anything but `page` in `tabs`, more or less than two children in a `split` | `invalid`, with the id |
| An element that names a menu, page or option that is not on the screen | `invalid`, with the id |
| An icon, a media type or a web address that is not allowed | `invalid` |
| A window that is closed, a list, an editor, a save or a task that is not there | `not-found` |
| A picture or a file whose grant is not this app's, ended, or gives no right to read | `denied` |
| A press that is used, older than 10 seconds, or was never made | `denied`: "this needs a press of the person" |
| `write` or `marks` after the person wrote | `conflict` |
| A save over a file that changed | `conflict` |
| Parts of a file or a picture that leave a gap or overlap | `invalid`, with the place Home expects |
| A service operation that is not in the list | `not-found`: "contacts has no operation named …" |
| A service or an operation without the person's right | `denied` |
| Home's question answered with no | `denied`: "the person said no" |
| Too many calls in a minute, too many at once | `unavailable`, with when to ask again |
| Sound when 250 ms already wait | `unavailable` |
| A picture that is larger than its surface, or data that is not its size | `invalid` |
| Anything, after sign-out, lock or stop | `denied`; the app ends |
| A manifest that names both `elastos:ui@0.2` and `elastos:ui@0.3` | the app is not installed and not started |

## What an app does not get

- Addresses: `link` and `web-address` are text that the person sees. Home opens
  a link after its own question. No event tells the app, no picture can name one.
- Passwords and recovery words: there is no field for them. Home asks for those.
- The time of day and the zone: `clock.now-ms` counts from the start of the
  app. Home writes times out, see `when`.
- The clipboard's content: a person pastes into a field, and the app gets the
  field.
- Where somebody is, which device, which browser. `window-shown` has one of
  three widths.
- What the person does in another app, and which apps are open.

## For whoever moves an app

| Was missing with 0.2 | Now |
| --- | --- |
| Library: 8 buttons, no upload | `rows` with `drags` and `menu`, `file-button`, `files`, service `library` |
| Archive: large archives, copying out | `rows` with levels, `tasks`, `files.start` |
| Chat: pictures, several windows | `rows` as `messages`, `pictures`, `open-window`, `field` with `lines` |
| Inbox: 30 kinds of request with a passkey | service `inbox`; Home asks and does the passkey step |
| People | services `contacts` and `profile`, `button.copies`, `desk.open-app` |
| Assistant: long texts | `editor`, `messages` with cells of 64 KiB, `assistant.ask` as a task |
| Marketplace | `rows` as `tiles` with pictures, service `catalog` |
| System | `split` with `tabs`, service `settings` |
| Browser | `surface` with `shows`, service `browser`, `files` for downloads |
| Games | `surface` with `keys`, `pointer`, `pad` and sound |
| A Home view | service `catalog`, `desk.open-app`, `open-window` |
