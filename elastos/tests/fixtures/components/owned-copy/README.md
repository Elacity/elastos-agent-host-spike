# The little book as a test fixture

This folder is test input, not an app that anybody can install. It is
[examples/owned-copies/book](../../../../../examples/owned-copies/book), compiled
from Rust, with the edition of the test's own maker in its `capsule.json`. The
server test `bundle_start_tests/owned_copy.rs` starts it.

The name of the edition is part of the compiled code, so the program and the
manifest belong together. The maker is the test key `[137; 32]`; the test compares
the item in the manifest with the item of that key's first edition.

To make it again, after a change in `examples/owned-copies/book` or `library`:

1. Copy `examples/owned-copies/book` to `examples/owned-copies/shown-book`.
2. Add the `access` of this folder's `capsule.json` to the copy's `capsule.json`.
3. Run `scripts/build-component-capsule.sh examples/owned-copies/shown-book`.
4. Copy `capsule.json` and `four-seasons.component.wasm` here.

The bytes depend on the machine that builds, so no test compares them with a new
build. `examples/owned-copies/walk.py` compiles the book from its source instead.
