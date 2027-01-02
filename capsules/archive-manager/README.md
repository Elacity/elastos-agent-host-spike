# Archive

What is inside a ZIP, TAR, TAR.GZ or TGZ file, and copies of it, on the larger screen of an app (`elastos:ui@0.3`,
`docs/UI_V03.md`). Library opens it.

A person can see all items as folders in one long table with sizes and dates,
search while typing, choose many at once, look into a file beside the list, copy into any folder of their Library or a
new one, watch a copy and stop it, have each archive in a window of its own, and open another archive or make a new ZIP file from here.

The app never gets the archive. Home answers its questions, and only about files the person opened. It names items by
their number in Home's list, and Home copies them out only after the person confirmed it, once for each confirmation and
only for the window where the person gave it.
How Home keeps that is in `elastos/crates/elastos-server/src/api/opened_archives.rs` and `opened_archives/large.rs`.

| File | What it has |
| --- | --- |
| `src/tree.rs` | the items as folders and files |
| `src/archive.rs` | one opened archive and what its window shows |
| `src/chooser.rs` | the way through a person's Library, by Home's service `library` |
| `src/app.rs` | what the person did, what Home answered, what to ask next |
| `src/program.rs` | the calls to Home |

Only `program.rs` calls Home. `cargo test --manifest-path capsules/archive-manager/Cargo.toml` needs none. It also
holds `src/screens.json` to what the app shows; `node scripts/archive-screens-smoke.mjs` looks at those screens in Home's own
page, in a real browser at desktop and phone size.

Build with `scripts/build-component-capsule.sh capsules/archive-manager`.
