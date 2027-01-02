#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for source in tests/file_events.c src/libc.c; do
    "${CLANG:-clang}" --target=wasm32 -mbulk-memory -std=c11 -O1 -Wall -Wextra -Werror \
        -nostdinc -Iinclude -c "$source" -o "$work/${source##*/}.o"
done
"$(rustc --print target-libdir)/../bin/rust-lld" -flavor wasm --no-entry "$work"/*.o -o "$work/check.wasm"
node - "$work/check.wasm" <<'JS'
const { test } = require("node:test");
const wasm = new WebAssembly.Module(require("node:fs").readFileSync(process.argv[2]));
const imports = {};
for (const {module, name} of WebAssembly.Module.imports(wasm)) {
    (imports[module] ??= {})[name] = () => { throw Error(name); };
}
for (const name of ["files", "full"]) {
    test(name, () => {
        const line = new WebAssembly.Instance(wasm, imports).exports[name]();
        if (line) throw Error("file_events.c:" + line);
    });
}
JS
