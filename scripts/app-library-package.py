#!/usr/bin/env python3
"""Make the app library a download of its own.

    scripts/app-library-package.py FOLDER

FOLDER gets the two packages of the library, `elastos-frame-rules` and `elastos-capsule-os`, from the same files that
`elastos capsule init` writes into `lib/` and `wit/` of a new project, under the version of this elastos:

    FOLDER/source/        what `cargo publish --workspace` would send, to read before
    FOLDER/*.crate        the packages; Cargo unpacked and compiled each of them
    FOLDER/SHA256SUMS

Nothing is published here. The crates of this repository keep `publish = false`."""
import hashlib
import os
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ELASTOS = ROOT / "elastos"
RULES, LIBRARY = "elastos-frame-rules", "elastos-capsule-os"
TEXTS = {
    RULES: ("The limits of an ElastOS app's screen, as Home checks them.",
            "The app library, `elastos-capsule-os`, uses this package. An app does not name it itself.\n"),
    LIBRARY: ("The library for an ElastOS app: its screen, what a person did, and the calls that Home answers.", """\
An app is a type with two functions: `screen` says what it shows, and `on_event` says what a press or a text changes.

`elastos capsule init my-app` makes a whole project, with a copy of this library in `lib/`. To use the download instead
of the copy, name it in `Cargo.toml`, delete `lib/`, and write a new `Cargo.lock`:

```toml
[dependencies]
elastos-capsule-os = "={version}"
wit-bindgen = {{ version = "=0.60.0", default-features = false, features = ["macros", "async", "realloc"] }}

[dev-dependencies]
elastos-capsule-os = {{ version = "={version}", features = ["fake"] }}
```

```sh
cargo generate-lockfile
```

The project keeps its folder `wit/`. This package has the same folder, `wit/`, for a project that has none.
`elastos capsule build`, `sign` and `dev` work as before. The app gets another ID than with the copy, also when you
changed nothing else: its file says where the source of the library stood. To renew the library, take the version of your elastos.
"""),
}


def text(path):
    return path.read_text(encoding="utf-8")


def packages(out):
    """The sources of both packages, in one workspace."""
    workspace = tomllib.loads(text(ELASTOS / "Cargo.toml"))["workspace"]["package"]
    version, source = workspace["version"], out / "source"
    source.mkdir()
    (source / "Cargo.toml").write_text(f'[workspace]\nresolver = "2"\nmembers = ["{RULES}", "{LIBRARY}"]\n')
    # Cargo builds them with the packages of others that this repository is tested with, also with one that its maker
    # has taken back since (serde 1.0.229, 8 December 2026). Without this it chooses anew, and refuses such a one.
    shutil.copyfile(ELASTOS / "Cargo.lock", source / "Cargo.lock")
    for name in (RULES, LIBRARY):
        crate, folder = ELASTOS / "crates" / name, source / name
        ours = tomllib.loads(text(crate / "Cargo.toml"))
        needs = ours.get("dependencies", {})
        expected = ({"serde": {"version": "1.0", "features": ["derive"], "optional": True}}
                    if name == RULES else {RULES: {"path": f"../{RULES}"}})
        features = {"serde": ["dep:serde"]} if name == RULES else {"fake": []}
        if needs != expected or ours.get("features") != features:
            sys.exit(f"{crate}/Cargo.toml has other dependencies or features than this script writes. Add them here too.")
        # Match the project copy. Unit tests need Home's crates and fixtures.
        for path in (crate / "src").rglob("*"):
            if path.is_file() and path.name != "tests.rs":
                dest = folder / path.relative_to(crate)
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(path, dest)
        shutil.copytree(crate / "tests", folder / "tests")
        shutil.copy(ELASTOS / "LICENSE", folder / "LICENSE")
        title, how = TEXTS[name]
        manifest = [f'[package]\nname = "{name}"\nversion = "{version}"\nedition = "{workspace["edition"]}"',
                    f'license = "{workspace["license"]}"\ndescription = "{title}"\nreadme = "README.md"',
                    f'repository = "{workspace["repository"]}"\nrust-version = "{workspace["rust-version"]}"']
        # The download runs the standalone integration tests in tests/ against the public libraries.
        manifest.append("\n[lib]\ntest = false")
        if name == RULES:
            manifest.append('\n[dependencies]\nserde = { version = "1.0", features = ["derive"], optional = true }')
            manifest.append('\n[features]\nserde = ["dep:serde"]')
        else:
            # The command set is separate from PINNED_WIT_PACKAGES in wit_pins.rs.
            for package in (ELASTOS / "wit/packages").iterdir():
                if package.is_dir() and package.name != "commands-0.1":
                    shutil.copytree(package, folder / "wit" / package.name)
            manifest.append(f'\n[dependencies]\n{RULES} = {{ version = "={version}", path = "../{RULES}" }}')
            manifest.append("\n[features]\n# A host for tests that run on your computer.\nfake = []")
            how = how.format(version=version)
        (folder / "Cargo.toml").write_text("\n".join(manifest) + "\n")
        (folder / "README.md").write_text(f"# {name}\n\n{title}\n\n{how}")
    return version


def main():
    if len(sys.argv) != 2 or sys.argv[1].startswith("-"):
        sys.exit(__doc__)
    out = Path(sys.argv[1]).resolve()
    if out.exists():
        sys.exit(f"{out} is there already. Choose a new folder.")
    out.mkdir(parents=True)
    version = packages(out)
    # Cargo compiles each package from its finished file, not from the folder it was made of.
    build = out / "build"
    env = dict(os.environ, CARGO_TARGET_DIR=str(build))
    subprocess.run(["cargo", "package", "--workspace", "--offline"], cwd=out / "source", env=env, check=True)
    sums = []
    for name in (RULES, LIBRARY):
        made = f"{name}-{version}.crate"
        shutil.copy(build / "package" / made, out / made)
        sums.append(f"{hashlib.sha256((out / made).read_bytes()).hexdigest()}  {made}\n")
    (out / "SHA256SUMS").write_text("".join(sums))
    shutil.rmtree(build)
    print("".join(sums), end="")


if __name__ == "__main__":
    main()
