# Assistant, the sealed app

A person's conversations with the models of their Home, of other people and of
services outside, on a screen that Home draws
([`docs/UI_V03.md`](../../../docs/UI_V03.md)). The app runs apart, as every other
app. It gets no address, no key, no token and no place on the disk.

Home shows it in the full room behind the mark in the Dock, as it shows the page.
One press on the mark leads in, and one press leads back to the same place. The
app goes on meanwhile.

| File | What it does |
| --- | --- |
| `src/app.rs` | What the app knows, and the steps that take time |
| `src/person.rs` | What a press, a word or a choice does |
| `src/workspace.rs` | The saved record: thousands of conversations as the letters Home sent, one of them taken apart |
| `src/migrate.rs`, `src/merge.rs` | Records of older versions; two windows that both wrote |
| `src/turn.rs` | A question on its way and the answer that comes back |
| `src/context.rs` | What the model gets: the instruction, the notes, the question, and what fits of the rest |
| `src/list.rs`, `src/lines.rs`, `src/rows.rs` | The conversations, the messages, and their rows when Home asks for them |
| `src/compose.rs` | The question being written, files, long texts |
| `src/pictures.rs` | Pictures and films |
| `src/waiting.rs`, `src/agents.rs` | What waits for a yes; the person's agents |
| `src/markdown.rs`, `src/formula.rs`, `src/screens.rs`, `src/sheet.rs` | An answer in blocks, a formula in letters, and every screen |

## What it uses

| | |
| --- | --- |
| `localhost://assistant/workspace-v2` | the same record as the page in `../browser`, with the same revisions, so both can be used in turn and nothing is copied |
| Home's service `assistant` | the models, a question, its answer, the agents: `elastos-server/src/api/gateway_assistant_service.rs` |
| Home's service `inbox` | what waits for a yes. The app can say no. The yes is given in Home's own question |
| Home's service `settings` | opens Home's own pages for models and agents |
| a file of Library | only one that the person chooses for a question. The manifest names their files, or Home would refuse the choice; the app itself asks for none |

Home's own Assistant has these from its start. A person is not asked for them, as
they were not asked for the page.

## Rules it keeps

- **The record is ahead of every effect.** A question is saved with its name before it goes out, and the run before its answer is
  followed. So an answer goes on after the app was closed, and none is asked for twice without the person.
- **A record of another kind is never written over.** The app says that it cannot read it and saves nothing.
- **Two windows lose nothing.** What only one changed is taken. Where both changed the same thing, both versions stay.
  A text that is too long counts as one with the text in use beside it, so it never hides what the other window wrote.
- **A file gives no instructions.** What comes from a file goes to the model as something to read.
- **The notes stay on this Home.** Only a model on this computer gets them.
- **Only the person chooses a model that is not on this Home.** Without a choice the app takes one of this Home, or none.
- **What is written is in the record while it is written**, an open editor and a changed question too, and returns to the field when
  the place it was for is gone.
- **What a person wrote is never cut.** Instructions, notes and names that are too long stay in the field whole, with a sentence
  that says how much fits. Until they are shorter, what was saved before stays in use.
- **An editor stays open until its words are read.** When Home cannot read or keep them, Assistant says so and tries again.
  The first press of Back says it, and the next one leads out.
- **An old answer goes when the new one has words**, and not before.
- **What Home could not read is not called missing**, and a Stop that nobody confirmed says so.

## Build and test

```bash
(cd capsules/assistant/sealed && cargo test)
node capsules/assistant/sealed/tests/legacy.mjs --check
scripts/build-component-capsule.sh capsules/assistant/sealed
```

`tests/legacy.json` is what the page makes of records of older versions; the
app has to make the same. `tests/screens.jsonl` is every screen as Home's page
gets it: `cargo test drawn` holds it to the app, and
`scripts/sealed-assistant-screens.test.mjs` has Home's own page draw each of them
at desktop and at phone size. Path 28 of `scripts/v3-acceptance` uses the app in
an installed Home.

Source setup and release packaging use this folder by default.
