# The example apps
<!-- short: Examples -->

Each of these is a whole app. Make a project with `elastos capsule init <name>`, copy the source over `src/lib.rs`, and put the fields, if there are any, into `capsule.json`. The pages that explain them also try them out.

## shopping

A list with a field, buttons and a switch: [How an app works](app.md)

```rust from=examples/developers/shopping/lib.rs
```

## diary

Saves and reads a file: [Files and saved data](files.md)

```json from=examples/developers/diary/capsule.json
```

```rust from=examples/developers/diary/lib.rs
```

## blocks

Every kind of block and every event: [Screen](interface-ui.md)

```rust from=examples/developers/blocks/lib.rs
```

## facts

What an app knows, and the person's name: [Core](interface-core.md#identitycontext)

```json from=examples/developers/facts/capsule.json
```

```rust from=examples/developers/facts/lib.rs
```

## timer

Sleeps: [Core](interface-core.md#clocksleep-until-ms)

```rust from=examples/developers/timer/lib.rs
```

## bare

Without the library: [Core](interface-core.md#lifecyclerun)

```rust from=examples/developers/bare/lib.rs
```

## parts

Lists and runs its parts. Make the project with `--with-part`: [Parts](interface-modules.md)

```rust from=examples/developers/parts/lib.rs
```

## postcard

Send messages to a contact. In the new project, run `shasum -a 256 wit/messaging-0.1/package.wit`. Add `elastos:messaging@0.1` to `wit_interfaces` in `capsule.json` with the digest it prints. [Messages](interface-messaging.md#add-the-package) shows the entry.

```json from=examples/developers/postcard/capsule.json
```

```rust from=examples/developers/postcard/lib.rs
```

## members

A paid app: [Sell an app](paid.md)

```json from=examples/developers/members/capsule.json
```

```rust from=examples/developers/members/lib.rs
```

The app that is [handed a file](files.md#a-file-that-the-person-hands-over) stands whole on that page.
