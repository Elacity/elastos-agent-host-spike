# A desk in C

An example of an app in C. It works out sums and counts words. The program draws
the screen, and two parts do the work: `sums` and `words`. This is a first version
for review and switched off by default. [What it is](../../docs/CAPSULE_LANGUAGES.md).

## Start it

You need an installed `elastos`, `clang` with its WebAssembly part, and Rust 1.95.0
(`rustup toolchain install 1.95.0`).

```bash
elastos setup                          # once, for the preview
elastos config set c_apps true         # switch apps in C on
examples/c-app/start.sh my-desk        # make, build, sign and open it
```

The app opens in your browser. Ctrl-C ends it. `my-desk` is now a project of your
own: change `src/app.c`, then run `elastos capsule build --replace`, `sign` and
`dev`.

## Show it in five minutes

1. **It is C.** Open `src/app.c`: a `main`, `strncpy`, a loop. Write
   `(2 + 3) * 4.5` into the first field. The answer is `22.5`.
2. **It brings its own library.** Open `lib/elastos-c` in the project. The C
   library, the calls to Home and the loader are source, and a part of the app.
3. **The loader checks every part by name.** Switch on "Show the parts of this
   app". Compare the fingerprints with `shasum -a 256 dist/bundle/modules/*.wasm`.
4. **A changed part does not run.** Stop the preview. Add a byte to a part and
   start it again:

   ```bash
   printf 'x' >> dist/bundle/modules/sums.wasm
   elastos capsule dev
   ```

   Home refuses the app. `elastos capsule build --replace` makes it whole again.
5. **The same app on another computer.** Copy the project without `dist` and build
   it on a computer of another kind. `c.lock` holds, and `sha256` of each file in
   `dist/bundle/modules` is the same. The content ID is the same too when the same
   key signs, because an app with parts holds its maker's signature.

Do not say that it is delivered, or that JavaScript and Java work. They do not:
see [the plan](../../docs/CAPSULE_JAVASCRIPT.md).

## Test it

`verify.py` goes the whole way with an `elastos` program that has its app worker
beside it, uses the app, and breaks it on purpose. Its last step mixes C and Rust in
one app, so it needs `rustup target add wasm32-unknown-unknown` too:

```bash
python3 examples/c-app/verify.py path/to/elastos
```
