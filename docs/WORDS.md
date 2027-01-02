# Words: every sentence once, in every language

Every sentence that a person reads stands in the folder `words/`, once for each
language: `words/en/<area>.json` and `words/de/<area>.json`. The code names it
by its key. `scripts/words.mjs` keeps both sides together, and
`scripts/words.test.mjs` fails when a sentence is written into the code again,
when a language lacks one, or when a file in the pages is not built from
`words/`.

Home speaks English and German. `ar-XB` is a test language: each English word in
Arabic letters, from right to left and a little longer. Nobody translates it, so
it is always complete; it shows a side that is not mirrored and a text that is
not in `words/`.

## In a page

`words/page.js` is the small library. `words.mjs build` writes it, with the
sentences of that app, into each app as `browser/words.js`. The app loads it as
its first script, as a module, because its modules import the same file and a browser
then asks for it once. The part that says again what an app wrote goes only to a page
that draws apps: `build` leaves the marked parts out of the others. A page of plain scripts only (Inbox) loads it plainly. A plain
script beside modules runs before the words are there: give it `defer`, or let it say
nothing while it loads.

```js
say("library.open_name", { name })      // the sentence, in the person's language
say("library.items", { count })         // with the form for that number
row.append(...say.parts("library.from", { sender: link }));
throw new Error(say.english("library.gone")); // an error stays English …
notice.textContent = say.again(error.message); // … and is said again where it is shown
```

```html
<button title="Close" data-say-title="library.close" data-say="library.save">Save</button>
```

The English stands in the HTML file too, so an English page does no work.

A sentence with a number is `{"by": "count", "one": "…", "other": "…"}`, and may
have the further forms that its language needs. Values stand in braces and may
come in any order.

A name, a search or a text that somebody wrote stays as it is, also when it is
spelled like a sentence of Home. `say.again` therefore says a value inside a
sentence again only when the name of the value is in `WORDS_OF_HOME` in
`words/page.js` and `elastos-common/src/words.rs`, such as `{error}` or
`{reason}`. Do not give such a name to a value that a person chose.

A right of an app is one whole sentence of the area `rights`. The server sends
it as texts and names `{ name }`, and `say.againParts` says it in the person's
language with the names as they are. Only `say.againParts` knows that area.

The area `requests` holds what Home asks in Inbox and before an app does
something, as whole sentences. The server sends them in English, and
`say.request` knows them again on Home's page. Only `say.request` knows that area.

People and Sharing have their screens drawn by Home, and the desktop by its
page, which has the sentences of the view in `desk/view-words.js`. They put each
such text between the marks U+2068 and U+2069 (`theirs` in their code), and
Home takes the marks away. In Documents everything is the person's own, except a
paragraph that ends with an empty piece (`says` in its code).

With the larger screen (`elastos:ui@0.3`) the sealed Inbox, People and Browser mark the
same way, and `screen/again.js` in Home's page says their sentences again. A
sentence can come in several pieces that look the same, such as a name and the
words after it: it is said as one, with the names where the language puts them.
Such an app has its sentences in `words/` and its folder in `CRATES`, and its
name stands in `OWN_APPS` in that file.

Both desktops open the System app in English and German. Home translates
its controls in `screen/system.js` with the labels in
`words/<language>/system.json`. Add a control by its label key. Keep field
values and names that people enter in their original form.

Archive, the games, Media Viewer, the sealed versions of Assistant,
Library and Marketplace, and the Terminal view in the browser display
their own English text. In the sealed Wallet, Home translates the Recovery Kit
controls by ID and exact wording. Wallet supplies the rest in English.

The sealed Chat says its screens again itself (`capsules/chat-room/app/src/words.rs`).
Its sentences stand in its code in English and in `words/<language>/chat-app.json`.
What somebody wrote goes through its `theirs` and stays as it is. Home tells it the
language, and says the sentences that it answers with in the same one
(`gateway_chat_app_language.rs`). A new sentence there needs its German before the
tests of the app pass. The page for guests with the link
(`capsules/chat-room/app/guest`) is a page like the others.

Some other places speak English only too: an agent's own page, the icon that
installs Home, the screen of a paid app that asks for its pass (it belongs to the
app, of whatever publisher), and the first versions that are switched off (the
household, the parts that explain themselves), and what Home answers the program of a
connected wallet. `IN_ENGLISH` in `scripts/words.mjs` names each
place with its reason, and `node scripts/words.mjs english` lists their
sentences. A sentence in a program that no list knows is refused by `check`, so
a new crate goes to `CRATES`, `KEPT` or `IN_ENGLISH`.

The page of System stands in `capsules/home/browser/settings`, and its sentences
in `words/<language>/system.json`. A name of the browser or of a file format,
such as `"Files"` in a drop or `"Dead"` for a key, is no sentence: list it in
`words/technical.json` with its file, or the page looks for "Dateien".

## In the Runtime and at the command line

```rust
anyhow::bail!(say!("server.gone"));                 // the English text, a literal
format!(say!("server.open_name"), name = name)
tell!("cli.installed_version", version = version);  // prints it for the person
println!("{}", words::again(sentence_made_elsewhere));
#[arg(help = say!("cli.path_to_capsule_directory"))]
```

What the Runtime answers, stores or logs is English, so nothing that compares it
changes with the language. The page that shows an answer says it again: a page
in another language loads `/apps/home/answers.js`, which holds the sentences of
the Runtime, before it reads its first answer.

A part of a page that comes only when somebody opens it can bring its own
sentences: `LATER` in `scripts/words.mjs` names the file, and `build` writes a
second file beside it with the sentences that nothing else in the page has. So
the first picture does not wait for them.

At a terminal the language is the one of the system (`LC_ALL`, `LC_MESSAGES`,
`LANG`). A program that reads the output gets English. `ELASTOS_LANGUAGE=de`
decides in both cases. The answer of a command as JSON is never translated.

A page that the Runtime writes itself carries `data-say` like every HTML file.
Without scripts (the page of a Home that has no website) `words::page` puts in
the language that the browser asks for; the preview of `elastos capsule dev` has
its own `words.js` beside Home's frame.

The Runtime core stays as small as it is: its few sentences stand in its code
and, word for word, in `words/en/core.json`.

## Which language

The person chooses in System under Appearance. Home keeps the choice for each
person in `Home/Appearance/language.json`; "Like this browser" is the start.
Home gives the language to each frame in the frame's address, because the frame
of an app has no storage and needs it before it draws. An open window
keeps the sentences it has written until Home loads again, and Home says so.

## A new sentence

Write it in the code as before, then:

```sh
node scripts/words.mjs take       # moves new sentences into words/en
node scripts/words.mjs missing    # lists what a language does not have yet
node scripts/words.mjs build      # writes the page and Rust catalogues
node scripts/words.mjs check
```

The server's `src/words_en.rs` declares the modules in `src/words_en/`.
Each English area has a file. Only sentences the server uses get macro arms.
The generator splits large areas at whole entries, with up to 1,400 lines per
part. It removes obsolete generated parts. Run `check` to find changed,
missing or obsolete files. Rust expands `say!` to a literal at compile time.
The server reads German from the JSON files included by `src/words.rs`.

After joining a branch that still has its sentences in the code: the same four
steps. If two branches changed the same generated file, take either side and
build. Tests that read the source of a page or of the Runtime read it through
`spoken()` from `scripts/words.mjs`, which puts the English back.

What counts as a sentence: in a page every text that a person sees or hears; in
the Runtime a whole sentence (a capital letter first, a stop at the end), a text
that the command line prints, its help, and a title or label. In the files of the
commands every error that begins with a capital letter counts, also without a
stop, because a command prints it as it is, and so does one that tells the person
what to do ("…; add --replace to build this app again"). Any other text without a
stop is a diagnostic, and so are other lower-case texts and a line that begins
with a name in brackets. `words/technical.json` lists texts that no person reads, each group
with its reason; `words/labels.json` lists short labels that nothing else marks.

## A new language

Add its folder to `words/`, its tag to `LANGUAGES` in `words/page.js` and
`scripts/words.mjs`, to `Language` in `elastos-common/src/words.rs`, to
`is_valid_home_language` in `gateway_home_system.rs` and to the list in System.
`missing` then lists every sentence it needs.

## Right to left

Style sheets name the start and the end of a line, not left and right:
`margin-inline-start`, `inset-inline-end`, `text-align: start`.
`node scripts/words.mjs mirror` rewrites what can be rewritten safely, and
`check` names what is left. A place that stays where it is in every language,
such as the position of a window, says so with `/* stays */` in its line.
A script that moves sideways writes `elastosWords.along(1)` for a step to the
next page, tab or menu: it is -1 where that lies to the left.
