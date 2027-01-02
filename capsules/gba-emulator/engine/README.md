# The console

`mgba.wasm` is the mGBA program that Home's GBA page used (`UPSTREAM.md` beside
it says where it comes from and under which licence). The sealed app has the
same engine: the same games run, and every saved game and every kept state of
the page goes on.

A sealed app is one program. So `build.rs` turns the finished mGBA program into
an object file, and the Rust linker puts it into the app:

- `build/object.rs` reads the program and names what a linked program has as
  numbers. It adds the address of one window of memory to every load and store,
  so the engine reaches that window and nothing else of the app.
- `build/plan.rs` says which functions Rust calls and which outside calls it
  answers. The other outside calls end the app if the engine ever makes one.
  The window and sound library of the page (SDL) is left out.
- `src/console.rs` drives the engine: one picture of the game at a time. The
  numbers of the engine's own structures stand there. They belong to this one
  file; a new engine needs new ones.
- `src/state.rs` looks at a kept state before the engine reads it.

`./verify.sh` builds the engine alone and plays both games in it and in the
original program with the same keys. Every picture, every sound, every saved
game and the kept state have to be the same bytes, and each side has to go on
from what the other one kept.
