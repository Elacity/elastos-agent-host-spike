# Test an app
<!-- walk: test -->

You can test an app in three places: as ordinary Rust on your computer, in the preview, and in a Home.

```sh run
elastos capsule init tested
cd tested
```

## On your computer

`cargo test` runs the tests in `src/lib.rs` without Home. `FakeHost` stands in for it. The [shopping list](examples.md#shopping) tests a full list like this.

```rust from=examples/developers/shopping/lib.rs part=tests
```

- `FakeHost::new()` allows every permission. Set `deny_grants` to `true` to see what your app does after a no.
- `bytes` is what a read gives, `parts` what a part answers, `now` the clock, and `random` the random bytes.
- `hand_over_a_file()` gives the grant for a `FilePicked`, and `ended` holds the grants that are over.
- `presented()` lists the screens that Home would have shown.
- `drive(...)` polls an `async` function once. If the function is still waiting for an answer, the test fails.

Call `screen()` after every event of a test, as this one does. A state without a screen ends the app.

For `home.call`, put one answer per call in `home.answers` under the operation name. The [diary](examples.md#diary) checks what it sent in `home.calls` and what the screen shows. Test the actual file in Home.

```rust from=examples/developers/diary/lib.rs part=write-test
```

In the new `tested` project, run the starter test.

```sh run
cargo test
```

```text says
test tests::a_press_adds_one ... ok
test result: ok. 1 passed; 0 failed; …
```

## In the preview

`elastos capsule dev` admits your app by the same checks as a Home, runs it in the same separate process, and shows it with the same page. It trusts only the key that signed on this computer. It has no files, no people and no services: a permission for one of them is refused there.

An app that is not signed gets no preview:

```sh run fails
elastos capsule build
elastos capsule dev
```

```text says
… bundle_unsigned: no signature file beside the bundle
The preview shows only an app that you built and signed. In your app's folder, run:
```

An app that changed after the signature gets none either:

```sh run fails
elastos capsule sign
touch dist/bundle/added.txt
elastos capsule dev
```

```text says
… bundle_signature_names_another_cid: …
```

The build notices the added file too, and keeps the folder instead of deleting it:

```sh run
elastos capsule build --replace
elastos capsule sign
```

```sh preview
elastos capsule dev
```

<!-- screen: Starter -->
<!-- stop the preview -->

## In a script

Each command can answer as one line of JSON:

```sh run
elastos capsule build --replace --json
```

```text says
{"bundle_cid":"<built-id>","bundle_dir":"…","component_sha256":"<program>"…}
```

```sh run
elastos capsule sign --json
```

```text says
{"cid":"<signed-id>","signer_did":"<your-key>","fingerprint":"<fingerprint>","signature_file":"…"}
```

The two IDs differ: `sign` adds a signed record of the program to the app. `elastos capsule dev --no-open --json` prints the address of the preview and what it verified, also as one line. Every command that fails ends with a code other than 0 and writes its reason to the error output.

## The same app from two computers

Use the same version of ElastOS on both computers. Copy the `tested` project, including `Cargo.lock`, to the other computer. Leave out `target` and `dist`. On each computer, open the project folder and [prepare the builder](commands.md#prepare-a-reproducible-build).

<!-- prepare the builder -->

On the Mac, run this command. The builder works offline. `--replace` lets it use `dist/bundle` again after the earlier examples.

```sh run
elastos capsule build --hermetic --replace --json
```

```text says
{…"bundle_cid":"<bundle-id>","bundle_dir":"…","component_sha256":"<component>"…}
```

On Linux, run the same command from the copy.

```sh run
elastos capsule build --hermetic --replace --json
```

```text says
{…"bundle_cid":"<bundle-id>","bundle_dir":"…","component_sha256":"<component>"…}
```

Compare `bundle_cid` and `component_sha256` character by character. Both values should match. The folder in `bundle_dir` can differ. If either value differs, check the source files, the lockfile and the ElastOS version on both computers.

## In a Home

Permissions, files, messages and updates need a Home. Use one that you can throw away: on Linux another account, on a Mac another user. [Files and saved data](files.md#try-it) shows how an app gets there.
