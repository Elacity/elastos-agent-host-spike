#!/usr/bin/env bash
# The gate of this example: the interfaces it names, the format, the tests, the lint and the planted faults. It needs Rust and no Home.
# make.py and two_homes_test.py need an installed `elastos` and are not part of it.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

python3 - "$here" <<'PY'
import hashlib
import json
import pathlib
import sys

here = pathlib.Path(sys.argv[1])
# The app calls Home itself, in the earlier form of the interfaces (docs/BUS_V2.md). The reader uses the app library.
for name, form in (("app", "packages-earlier"), ("reader", "packages")):
    packages = here.parents[1] / "elastos/wit" / form
    for package, digest in json.loads((here / name / "capsule.json").read_text())["wit_interfaces"].items():
        file = packages / package.split(":")[1].replace("@", "-") / "package.wit"
        if hashlib.sha256(file.read_bytes()).hexdigest() != digest:
            raise SystemExit(f"{name}/capsule.json names another {package} than {file}")
PY

# The documented command must prepare both projects against today's kit.
python3 -B - "$here" <<'PY'
import json
import shutil
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, sys.argv[1])
import make


def both_previews_use_the_current_interfaces():
    class Kit:
        def do(self, command, init, name, cwd):
            assert (command, init) == ("capsule", "init")
            shutil.copytree(make.ROOT / "elastos/wit/packages", cwd / name / "wit")

    with tempfile.TemporaryDirectory() as folder:
        into = Path(folder)
        app = make.make_project(Kit(), into, make.APP, "preview")
        reader = make.make_project(Kit(), into, make.HELPER, "reader")
        for project in (app, reader):
            pins = json.loads((project / "capsule.json").read_text())["wit_interfaces"]
            assert set(pins) == ({"elastos:core@0.1", "elastos:ui@0.2"} |
                                 ({"elastos:modules@0.1"} if project == app else set()))
        assert "export_app!" in (app / "src/home.rs").read_text()
        assert (app / "src/app.rs").read_bytes() == (make.HERE / "app/src/app.rs").read_bytes()


both_previews_use_the_current_interfaces()
PY

# When the app could not be shown, make.py does not end as if it had been.
python3 -B - "$here" <<'PY'
import sys

here = sys.argv[1]
sys.path.insert(0, here)
import make

def projects(tools, into, *, source):
    assert source == "preview"
    return make.HERE, make.HERE


make.make_all = projects
sys.argv = ["make.py", "--elastos", "false"]
try:
    make.main()
except SystemExit as ended:
    assert ended.code == 1, ended.code
else:
    raise SystemExit("make.py ends well after `elastos capsule dev` did not")
PY

for crate in threads app reader story; do
  cargo fmt --manifest-path "$here/$crate/Cargo.toml" -- --check
  cargo test --locked --manifest-path "$here/$crate/Cargo.toml"
  cargo clippy --locked --manifest-path "$here/$crate/Cargo.toml" --all-targets --all-features -- -D warnings
done
# The module as it is built for real: it may import nothing.
cargo build --locked --release --lib --target wasm32-unknown-unknown --manifest-path "$here/threads/Cargo.toml"
built="${CARGO_TARGET_DIR:-$here/threads/target}/wasm32-unknown-unknown/release/common_threads.wasm"
python3 - "$built" <<'PY'
import sys

data = open(sys.argv[1], "rb").read()
assert data[:8] == b"\0asm\1\0\0\0", "this is not a core module"


def number(at):
    value = shift = 0
    while True:
        value |= (data[at] & 127) << shift
        shift, at = shift + 7, at + 1
        if data[at - 1] < 128:
            return value, at


at, sections = 8, []
while at < len(data):
    kind = data[at]
    size, at = number(at + 1)
    sections.append(kind)
    at += size
assert 2 not in sections, "the module imports something, so it is not sealed"
PY
python3 -I "$here/falsify.py"
echo "two-shelves verification: OK"
