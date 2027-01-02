# The screen
<!-- short: Screen -->
<!-- walk: interface -->

`elastos:ui@0.2`. An app describes its screen, and Home draws it. So every app looks as the person set up their Home, on a phone too, and a page reader can read it.

## ui.present

`present` shows a whole new screen, a list of blocks. The library calls it after each event with what `screen` returns.

```wit from=elastos/wit/packages/ui-0.2/package.wit item=present
```

Without the library an app calls it like this:

```rust from=examples/developers/bare/lib.rs part=show
```

Every block below is from [one example](examples.md#blocks), and the tests press, write and choose in it.

## Text

```rust from=examples/developers/blocks/lib.rs part=heading
```

```rust from=examples/developers/blocks/lib.rs part=paragraph
```

```rust from=examples/developers/blocks/lib.rs part=code
```

```rust from=examples/developers/blocks/lib.rs part=quote
```

```rust from=examples/developers/blocks/lib.rs part=rule
```

In the interface these five are `heading`, `paragraph`, `code-block`, `quote` and `rule`. A text is plain: Home shows `<b>` as these three signs. The four kinds of text are `plain`, `strong`, `emphasis` and `code`.

## Lists

A line of a list is text, or blocks. Such blocks hold text, buttons, fields and choices, and no further blocks.

```rust from=examples/developers/blocks/lib.rs part=list
```

## Tables, cards and badges

```rust from=examples/developers/blocks/lib.rs part=table
```

```rust from=examples/developers/blocks/lib.rs part=card
```

```rust from=examples/developers/blocks/lib.rs part=status-badge
```

## Controls

A control has an action, which comes back in its event, and a label. A screen has at most 8 of them, and each works once: after it the app shows a new screen.

A button, and the event `Pressed`:

```rust from=examples/developers/blocks/lib.rs part=button
```

A text field, and `TextSubmitted`. In the interface it is called `composer`. A person sends at most 1,000 bytes:

```rust from=examples/developers/blocks/lib.rs part=composer
```

A switch, and `ToggleChanged`:

```rust from=examples/developers/blocks/lib.rs part=toggle
```

A choice of up to 16, and `SelectChanged`:

```rust from=examples/developers/blocks/lib.rs part=select
```

Tabs. Home shows one page at a time. A tab with an action also tells the app with `TabSelected`:

```rust from=examples/developers/blocks/lib.rs part=tabs
```

A question before something that cannot be undone. A yes comes as `Confirmed`, a no does nothing:

```rust from=examples/developers/blocks/lib.rs part=modal-confirm
```

A control can depend on a permission: give it the `grant`, and Home switches it off when the permission is over.

## Files and pictures

`file-picker-intent` is the button with which a person hands over a file, `file_picker` in the library. `media-surface` shows one picture from a file that the app has read, `picture` in the library. An `image` inside a list names a file in the same way. [Files and saved data](files.md#a-file-that-the-person-hands-over) has the example.

## The answers

```rust from=examples/developers/blocks/lib.rs part=events
```

## The whole package

```wit from=elastos/wit/packages/ui-0.2/package.wit item="interface ui"
```

## Try it

```sh run
elastos capsule init blocks
cd blocks
```

<!-- example: blocks -->

```sh run
cargo test
elastos capsule build
elastos capsule sign
```

```sh preview
elastos capsule dev
```

<!-- screen: Every block | strong, | let x = 1; | Second paragraph. | letter | A card | ready | The first page. -->
<!-- press: press -->
<!-- screen: Last: pressed press -->
<!-- press: inside -->
<!-- screen: Last: pressed inside -->
<!-- type: note | good morning -->
<!-- screen: Last: wrote good morning -->
<!-- switch: alerts | on -->
<!-- screen: Last: alerts on -->
<!-- switch: mode | loud -->
<!-- screen: Last: mode loud -->
<!-- press: second -->
<!-- screen: Last: tab second -->
<!-- press: clear -->
<!-- screen: Last: cleared -->
<!-- stop the preview -->
