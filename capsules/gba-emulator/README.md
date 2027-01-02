# GBA Emulator

Home includes GBA Emulator and Nonogram Advance (`gba-nonogram`). The emulator
also plays game files from Library.
GBA Emulator is a sealed app with the larger screen, `elastos:ui@0.3`:
the engine runs inside it, Home shows the picture, plays the sound and brings
the keys. The page that did this before goes on as the page of the example in
`examples/gba-viewer`.

| Part | What it does |
| --- | --- |
| `engine/` | The game engine as a part of a Rust program. Its own README says how |
| `src/games.rs` | Which game runs, what the person does with it |
| `src/screen.rs` | What they see |
| `src/keys.rs`, `src/picture.rs`, `src/sound.rs` | Keys, pads and buttons; the part of the picture that changed; sound at Home's rate |
| `src/pace.rs` | Never more work than Home gives an app |
| `src/saves.rs` | The saved game and the three states |
| `src/start.rs` | What Home says when it opens the app |

Home's side is `elastos/crates/elastos-server/src/game_launch.rs`.

## What the app may reach

- `localhost://launch/opened`: the one game that this window was opened with.
- `localhost://launch/saved/<package>/<checksum>.sav`, `.ss1` to `.ss3`: the
  saved games of this person. Home keeps them where the page kept them, so
  games go on after an update, and after a way back too. A save names the
  version it goes over. Two windows with one game never write over each other.
- A file that the person chose in Home's own list, for as long as they are
  signed in.

A visitor plays, and nothing is kept.

## What changed for a person

- F6 leaves the picture, as in every app with the larger screen. State 2 loads
  with F8; F1, F2 and F3 save, F5 and F7 load states 1 and 3, as before.
- The list of the installed games is in the app too.

## Tests

`cargo test --locked` here: every screen, every answer of Home, refusals, an
empty Home, a thousand games. `engine/verify.sh` compares the engine with the
one of the page, picture by picture. `scripts/v3-acceptance/path-31-games.py`
plays in an installed Home.
