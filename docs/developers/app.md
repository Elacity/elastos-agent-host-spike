# How an app works
<!-- walk: app -->

An app has a state, a screen and an answer to each event. `screen` draws the state. `on_event` changes it. Home calls the two in turn for as long as the app is open.

This page builds a shopping list. The whole program is under [examples](examples.md#shopping).

## The state

```rust from=examples/developers/shopping/lib.rs part=state
```

An app begins with the `Default` of its state each time it opens. What it should remember for the next time goes into [a file](files.md).

## The screen

```rust from=examples/developers/shopping/lib.rs part=screen
```

`screen` returns the whole screen, every time. Home compares nothing and keeps nothing, so you never change a part of it. The [interface for the screen](interface-ui.md) shows each kind of block.

A `Document` refuses a block that Home would refuse: too many controls, a text that is too long, two controls with one name. The `?` passes that on, and the app ends with the reason. So keep to the [limits](limits.md) in `on_event`, as this app does with its six things.

## The events

```rust from=examples/developers/shopping/lib.rs part=events
```

Each control has an action, a name that you choose. The event brings it back: `Pressed("got-2")`. Home shows a new screen after everything that a person does, also when nothing changed.

An event can come that you do not know yet, so end the `match` with `_ => {}`.

## Errors

`on_event` returns `Result<(), HostError>`. An error ends the app, and the person sees its text. That is right for a mistake in the app. For everything that can happen in life, such as a refused permission or a missing file, put a sentence into the state and return `Ok(())`.

## Try it

```sh run
elastos capsule init shopping
cd shopping
```

Copy [the example](examples.md#shopping) into `src/lib.rs`.

<!-- example: shopping -->

```sh run
cargo test
elastos capsule build
elastos capsule sign
```

```sh preview
elastos capsule dev
```

<!-- screen: Shopping | Add something -->
<!-- type: add | milk -->
<!-- type: add | bread -->
<!-- screen: milk | bread | Got it -->
<!-- press: got-0 -->
<!-- switch: hide | on -->
<!-- screen: bread -->
<!-- type: add | tea -->
<!-- screen: bread | tea -->
<!-- stop the preview -->

## What an app cannot do

- **Reach anything by itself.** There is no socket, no file and no program to start. Each of these is a call to Home, and most need [a permission](permissions.md).
- **Run in the background.** An app runs while it is open, for the person who opened it. It ends when they close it or sign out.
- **Compute without a pause.** An app gets computing time in portions, and it fills up while the app waits for an event. Divide long work.
- **Know the time of day.** `now_ms` counts only the time that the app slept. See [the core interface](interface-core.md#clocknow-ms).
