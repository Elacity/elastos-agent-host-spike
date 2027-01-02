# Build and preview your first app
<!-- short: Your first app -->
<!-- walk: start -->

You make an app with a button and a text field, look at it in a preview, and change it. The preview does not start Home, and nobody else sees your app. `sign` keeps [your publisher key](publish.md#your-publisher-key) in the ElastOS folder on this computer, where Home has its files too: it is in `publisher`, and the files that are there already stay as they are.

## What you need

Use a Mac with Apple silicon or a computer running Linux 6.2 or newer on x86-64 or ARM64 with Landlock enabled. On Linux, Rust needs a C compiler named `cc`. Run `cc --version` to check. If it is missing on Ubuntu or Debian, run `sudo apt install build-essential` before you start.

The test script has ten minutes to reach the preview on a computer with Rust and the build tools installed. Your setup and first run can take longer.

You need the `elastos` release program. If you have it already, go to the Rust step. Otherwise, install ElastOS with this command.

```sh install
curl -fsSL https://elastos.elacitylabs.com/install.sh | bash
```

Rust makes the program out of your source. If you do not have it, this brings Rust and its part for apps:

```sh setup
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --target wasm32-unknown-unknown
```

Then open a new terminal. If you have Rust already, run `rustup target add wasm32-unknown-unknown`.

## Make the app

For a Rust project, start the name with a lowercase letter from `a` to `z`. Use up to 64 lowercase letters, digits and hyphens. End with a letter or digit. Home reserves names that start with `home` or `wallet` and the names of its own apps.

```sh run
elastos capsule init my-app
cd my-app
```

You now have a project of its own. `src/lib.rs` is your app, `capsule.json` says what it is called and what it may ask for, and `lib/` and `wit/` hold what the app needs from ElastOS.

## Build it, sign it, look at it

```sh run
elastos capsule build
elastos capsule sign
```

```text says
Signed your app with your own key.
  bundle_cid:     <app-id>
  signer_did:     <your-key>
  fingerprint:    <fingerprint>
```

The first build downloads the packages your app needs. `sign` made your publisher key, if you had none yet, and it stays on this computer. `bundle_cid` is the ID of exactly this app: one changed byte gives another ID. `build` printed one too, for the app without your signature. The one from `sign` counts.

```sh preview
elastos capsule dev
```

```text says
'my-app' is running in a preview, on this computer only.
Open: <preview>
App: <app-id>
Signed by: <your-key>
```

Your browser opens and shows the app. Press the button, and write a note.

<!-- screen: Starter | Presses: 0 -->
<!-- press: increment -->
<!-- screen: Presses: 1 -->
<!-- type: note | hello -->
<!-- screen: Presses: 1. Note: hello -->

Press Ctrl-C in the terminal to end the preview.

<!-- stop the preview -->

## Change it

Give the app a title of its own.

```rust replace=src/lib.rs
page.heading(1, "Starter")?;
```

```rust with
page.heading(1, "My first app")?;
```

Change the button label to match the new count.

```rust replace=src/lib.rs
page.button("increment", "Add one")?;
```

```rust with
page.button("increment", "Add ten")?;
```

Add ten each time you press the button.

```rust replace=src/lib.rs
self.presses = self.presses.saturating_add(1);
```

```rust with
self.presses = self.presses.saturating_add(10);
```

`cargo test` runs the app's own tests on your computer. The project came with one, and it now finds a mistake:

```sh run fails
cargo test
```

```text says
test tests::a_press_adds_one ... FAILED
test result: FAILED. 0 passed; 1 failed; …
```

The test still says what you wanted before. Tell it what you want now:

```rust replace=src/lib.rs
assert_eq!(app.presses, 1);
```

```rust with
assert_eq!(app.presses, 10);
```

Give the test the same name as the behavior it checks.

```rust replace=src/lib.rs
fn a_press_adds_one() {
```

```rust with
fn a_press_adds_ten() {
```

```sh run
cargo test
elastos capsule build --replace
elastos capsule sign
```

```sh preview
elastos capsule dev
```

<!-- screen: My first app | Presses: 0 | Add ten -->
<!-- press: increment -->
<!-- screen: Presses: 10 -->
<!-- stop the preview -->
<!-- new files in the ElastOS folder: publisher -->

That is the whole round: change, test, build, sign, look.

## Where to go now

- [How an app works](app.md) explains the two functions in `src/lib.rs`.
- [Files and saved data](files.md) lets the app remember something.
- [Publish an app](publish.md) brings it to other people.
