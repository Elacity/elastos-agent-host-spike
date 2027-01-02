# Parts of an app
<!-- short: Parts -->
<!-- walk: interface -->

`elastos:modules@0.1`. A part is a small program of its own inside your app. It gets bytes and gives bytes back. It has no files, no clock, no random bytes and no calls, so it is a good place for code that you do not want to trust: a reader for a file format, for example.

```sh run
elastos capsule init words-app --with-part
cd words-app
```

The project has the part in `parts/words`. This is all of it, and you change `answer`:

```rust from=elastos/crates/elastos-server/src/init/part.rs.in
```

## Run a part

With the library it is one call:

```rust from=elastos/crates/elastos-server/src/init/starter_with_part.rs.in
```

```sh run
cargo test
cargo test --manifest-path parts/words/Cargo.toml
elastos capsule build
elastos capsule sign
```

```sh preview
elastos capsule dev
```

<!-- type: ask | one two three -->
<!-- screen: The part read 3 words: one two three -->
<!-- stop the preview -->

`build` compiles every crate in `parts/`, checks that Home could run it, and signs it: the part itself carries its name, its SHA-256, your key and your signature. Then it writes the name and the SHA-256 of each signed part into the app's own record. Home checks both when the app is installed, and the app's record at each start.

- An app whose parts carry no signature, from an earlier build, stays valid. Its record names every part.
- A signature inside a part has to be yours and has to say the name that the part has in your app. Home refuses any other one.
- A part that somebody else made and signed: name its maker in `capsule.json`, as `"part_makers": {"<part>": "did:key:…"}`. Then the part has to carry that maker's signature, and who installs the app reads whose part it is.

**Your app checks it too.** Before the first part runs, `run_part` checks your signature and compares every part with it by name and content. One that is missing, added, there twice or changed stops them all, and the refusal names it. Then Home gets exactly the bytes that your app checked. You write nothing for this, and an app without parts does not have it.

- One part has at most 2 MiB, all together 8 MiB, and an app has at most 32.
- Its input and its answer have at most 1 MiB each.
- It runs on the computing time and the memory of the app, and each call begins with fresh memory.
- When a part breaks, the call fails and the app goes on.

A part that is ready, from another tool, goes into `modules/<name>.wasm`. It has to give out `memory`, `alloc` and `run`, and import nothing. `build` leaves its bytes as they are and tells you when it has no signature of its own.

## modules.inputs

```wit from=elastos/wit/packages/modules-0.1/package.wit item=inputs
```

The app's own files as Home admitted them: the program, the parts, and the publishers that signed.

```wit from=elastos/wit/packages/modules-0.1/package.wit item="record bundle-inputs"
```

```rust from=examples/developers/parts/lib.rs part=inputs
```

## modules.instantiate

```wit from=elastos/wit/packages/modules-0.1/package.wit item=instantiate
```

Runs one part on `input`. `module` has to be exactly the bytes that the app's signature names under this name. `Parts::checked` of the app library makes sure of that inside your app, as `run_part` does:

```rust from=examples/developers/parts/lib.rs part=instantiate
```

Copy [this example](examples.md#parts) into `src/lib.rs`, and look at what your app brought:

<!-- example: parts -->

```sh run
elastos capsule build --replace
elastos capsule sign
```

```sh preview
elastos capsule dev
```

<!-- press: list -->
<!-- screen: signed by 1 publisher, with the parts words ( -->
<!-- type: count | one two -->
<!-- screen: The part read 2 words: -->
<!-- stop the preview -->
