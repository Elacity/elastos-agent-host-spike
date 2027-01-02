# The program that `cargo` makes of a new project

`starter-core.wasm` is what `cargo build --release --target
wasm32-unknown-unknown` makes of the project that `elastos capsule init hello`
writes, before `elastos capsule build` makes an app of it. It speaks the
interfaces of 3.0 (`elastos/wit/packages`).

The tests of `elastos capsule build` put a stand-in for `cargo` first, and that
stand-in hands over this file. So the tests need no download, and the program
fits the project that they build.

Make it again when `elastos/wit/packages/core-0.1` or `ui-0.2` changes. Until
then the tests of `build_cmd` are red, because the build refuses a program with
interfaces that the project does not name:

    elastos capsule init hello
    cd hello
    RUSTFLAGS="--remap-path-prefix=$PWD=/workspace --remap-path-prefix=$HOME/.cargo=/cargo --remap-path-prefix=$HOME=/home/builder" \
      cargo build --release --locked --target wasm32-unknown-unknown
    cp target/wasm32-unknown-unknown/release/hello.wasm <this folder>/starter-core.wasm

Made on 29 December 2026 with rustc 1.95.0 (59807616e) on ARM Linux. The bytes
differ a little on another computer. No test compares them.
