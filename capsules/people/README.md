# People

People shows a person's contacts, their Profile with their own ID, Public, and
whom they have blocked.
It is a Bus v2 component: it runs in a worker of its own, without contacts, keys
or a connection, and Home draws its screen.

It asks Home for everything it shows. The calls are the closed list `PeopleCall`
(`elastos-server`, `api/gateway_people_app.rs`):

| Call | What Home does |
| --- | --- |
| `summary` | the picture of now; with `seen`, Home answers when there is another one, and with `blocked` it has whoever is blocked in place of the contacts |
| `profile` | creates the Profile or changes the name |
| `public`, `refresh` | turns Public on or off, or looks again |
| `look` | says who an ID or an Elastos Number belongs to, as far as Home knows, and sends nothing |
| `request`, `add` | asks somebody who is public, or somebody by their ID, to be a contact; by a number only the person whom `look` named |
| `remove` | ends a contact on both sides |
| `unblock` | ends a block, and a contact is one again |
| `confirm` | takes the 24 digits of a contact who shows a new key |

The right to them is `localhost://people/app/*`. Home gives it to its own People
app only, for the person who opened it, until they sign out, Home locks or the
app stops. No question is asked, and no other app can ask.

Two buttons are for Home's page: `open.inbox`, and `open.chat-room.` with the key
of a contact. Home copies the shown ID by itself.

When Home cannot use what somebody typed, the app shows the text as a code block
right above its field. Home's page (`capsules/home/browser/home-frame.js`) knows
it as the text that it sent and puts it back into the field.

An invite is a short message with the person's ID in it. The app writes it as a
code block, and Home's page (`capsules/home/browser/home-invite.js`) shows the ID
in it as a picture to scan and has the button that copies the message. Whoever
pastes it into People sends the same signed request as before, and both people
still say yes.

`src/tests.rs` tests every screen against Home's limits. A changed screen also
needs `tests/screens.json`, which the layout check draws in a real browser.

Build with `scripts/build-component-capsule.sh capsules/people`.
The old `/apps/people/` path returns `web_projection_removed: people`.
