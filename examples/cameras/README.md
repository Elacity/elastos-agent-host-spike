# Cameras that explain themselves

One app shows every camera it is allowed to use. It was built once and knows only what a camera is.

| Folder | What it is |
| --- | --- |
| `wall` | The app. It asks Home for cameras each time and puts their pictures side by side. |
| `drawn` | A camera that does not exist. It draws a bay. |
| `shelf` | A camera of this computer. Its pictures are the PNG files of one folder. |
| `other-maker` | The fourth camera, with a thermometer. A project of its own that shares no code with the rest. |
| `stuck` | A broken camera that never finishes. |
| `kit` | What the four others share: the interface, the words of the abilities, PNG. |
| `camera-1.json` | The ability "camera", version 1. Whoever uses exactly these words makes a camera. |

The third camera, on another Home, is no program here at all: Home makes the stand-in from the description that the
other Home gives.

To make a part of your own, export `elastos:abilities/part@0.1.0`
([the interface](../../elastos/wit-abilities/elastos-abilities-v0-1.wit)). `other-maker/src/lib.rs` is a whole one in one
file. `build.sh` makes the folder that its maker signs: the program and a `capsule.json` of the type `data`.

## Show it

One command starts two new Homes on this computer, walks from the first camera to the fourth, and waits for you at the
owner's page. It deletes both Homes at the end and does not touch your own.

```bash
(cd elastos && cargo build --release -p elastos-server --bin elastos -p elastos-component-worker -p elastos-bundle-identity --bin bundle-cid)
examples/cameras/show.py --bin elastos/target/release
```

What to say while it runs:

1. The app is built and signed. It knows the word "camera" and no camera.
2. The owner allows three: one is drawn, one reads files of this computer, one is in another Home. The app shows them
   side by side and is not told which is which. The owner's page says it for each one.
3. Now a fourth one by another maker comes in. The app and Home are the same files as before. The page says that the app
   could use it. After "Allow" it is on the wall.
4. Every use is in the record at the end of the page, on both Homes.

With `--check` it does not wait, and also tries what Home has to refuse.

## In your own Home

```bash
elastos config set abilities true
examples/cameras/build.sh
elastos capsule sign examples/cameras/target/parts/drawn
elastos abilities add examples/cameras/target/parts/drawn   # the first time, Home asks you about the maker's key
elastos abilities show
```

The other parts go the same way. `shelf` also needs its folder: `--reads <folder with PNG files>`. For a camera of
another Home, that owner runs `elastos abilities allow "Drawn camera" --to home:<your identity>`, and you run
`elastos abilities connect <its identity> --name "Summer house"`. Each owner reads the identity of the own Home with
`elastos abilities here`. When the two Homes do not find each other, the other owner adds `--save <file>` there, and you
add `--address <file>`.

An AI program that can start a tool server uses `elastos abilities helper <name>`. It gets what you allow with
`elastos abilities allow <part> --to agent:<name>`, and nothing else.

`elastos config set abilities false` turns everything off at once, also for a page or a helper that is
already open, and deletes nothing.

## Tests

- `cargo test -p elastos-abilities --test parts` in `elastos/` builds and runs the parts.
- `cargo test -p elastos-server --lib abilities` in `elastos/`: the switch, the lock, the maker's key, the owner's page.
- `node --test scripts/abilities-page.test.mjs`: the page in a real browser.
- `examples/cameras/show.py --bin <folder> --check`: all of it with the installed program and two Homes.
