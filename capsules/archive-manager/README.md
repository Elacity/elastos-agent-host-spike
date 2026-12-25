# Archive

Shows what is inside a ZIP, TAR, TAR.GZ or TGZ file that a person opens in Library, shows the beginning of
a text file in it, and has Home copy items out into a folder of that person.

The app never gets the archive. Home answers its three questions, and only about the file the person opened.
Home copies files only after the person confirmed it on the page. How Home keeps that is in
`elastos/crates/elastos-server/src/api/opened_archives.rs`.

`src/model.rs` holds what the page says and needs no Home. Its tests run with
`cargo test --manifest-path capsules/archive-manager/Cargo.toml`.

Build with `scripts/build-component-capsule.sh capsules/archive-manager`.
