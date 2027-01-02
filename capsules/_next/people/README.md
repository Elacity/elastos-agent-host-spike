# People

People shows a person's contacts, who is public now, their own Profile with
their ID, and whom they have blocked. It is a Bus v2 component with the larger
screen, `elastos:ui@0.3`: it runs in a worker of its own, without contacts, keys
or a connection, and Home draws its screen.

It asks two of Home's services for everything it shows, `contacts` and `profile`.
[docs/UI_V03.md](../../../docs/UI_V03.md) has their operations, and
`elastos-server`, `api/gateway_people_service.rs` answers them, for the person who
opened the app. Home gives its own People the right to them when it opens; any
other app asks the person first, and gets contacts only.

| File | What it holds |
| --- | --- |
| `src/lib.rs` | what the app keeps, what it asks Home, and what each event does |
| `src/view.rs` | the screen: People, Public and Profile as tabs, one person in a pane, the question before something ends |
| `src/words.rs` | what happens to a name from outside before it is shown |
| `src/book.rs` | a long list, of which the app holds the parts that Home's page asked for |
| `src/square.rs` | the person's ID as a square code and as a PNG picture |
| `src/answers.rs` | what Home answers, and the words for each relationship |

Whoever has no contact yet sees an invite first: a picture to scan and a message
to copy. The field for an ID takes such a message as it is.

The sentences are in `words/<language>/people.json` (docs/WORDS.md). Names are
marked, so Home's page leaves them as they are.

The app keeps nothing. Closed and opened again it shows what Home holds.

`src/tests.rs` holds every screen against Home's own limits
(`elastos-frame-rules`, `v3`), with every answer of Home, refusals, an empty Home
and thousands of people. `tests/squares.txt` holds square codes that another
program wrote.

This is the People that a release packs. `capsules/people` is version 0.3, of the
first contract, which stays in the source for its tests.

The person's own Elastos Number stands beside the invite and under Profile, where
numbers are on. On a phone Home's page (`capsules/home/browser/home-invite.js`)
adds "Scan an invite" to the field for an ID and sends the invite with the
phone's own sheet.

Build with `scripts/build-component-capsule.sh capsules/_next/people`.
The old `/apps/people/` path returns `web_projection_removed: people`.
