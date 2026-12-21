#[cfg(all(unix, not(elastos_unsupported_os_check)))]
mod tests {
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn component_script_checks_inputs_and_signs_sorted_module_pins() {
        use elastos_module_record::{encode_ed25519_did_key, verify_signed_wasm, ModuleDependency};
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../scripts/build-component-capsule.sh");
        let result = Command::new("python3")
            .env("CARGO_NET_OFFLINE", "true")
            .env("REAL_CARGO", env!("CARGO"))
            .env("COMPONENTIZE", env!("CARGO_BIN_EXE_elastos-componentize"))
            .args(["-I", "-c"])
            .arg(
                r##"import json, os, signal, subprocess, sys, tempfile
from pathlib import Path

# Only Cargo metadata needs the guest manifest. Use the pinned Bus v2 core
# and the real componentizer built for this test, even with an empty cache.
scratch = tempfile.TemporaryDirectory()
os.chdir(scratch.name)
cargo_home = Path("Cargo Homes: 🔧").absolute()
Path("cache").mkdir()
cargo_home.symlink_to("cache")
os.environ["CARGO_HOME"] = str(cargo_home)
os.environ["CARGO_TARGET_DIR"] = str(Path("target").absolute())
os.environ["CARGO_BUILD_BUILD_DIR"] = str(Path("build").absolute())
os.environ.pop("COMPONENT_CAPSULE_OUT_DIR", None)
os.environ.pop("SWAP", None)
fixture = Path(sys.argv[2])
project = Path("hello")
(project / "src").mkdir(parents=True)
(project / "src/lib.rs").touch()
(project / "Cargo.toml").write_bytes((fixture / "Cargo.toml").read_bytes())
manifest = json.loads((fixture / "capsule.json").read_bytes())
manifest.update(name="hello", entrypoint="hello.component.wasm")
(project / "capsule.json").write_text(json.dumps(manifest))
os.environ["CORE"] = str(fixture / "bus-v2-core.wasm")
wrapper = Path("cargo-wrapper")
wrapper.write_text("""#!/bin/bash
set -eu
[[ -z ${ELASTOS_SIGN_KEY_FILE+x} ]]
case $1 in
    metadata) exec "$REAL_CARGO" "$@" ;;
    build)
        dest="$CARGO_TARGET_DIR/wasm32-unknown-unknown/release"
        mkdir -p "$dest"
        cp "$CORE" "$dest/elastos_bus_v2_conformance.wasm"
        exit 0 ;;
    run)
        [[ $2 == --quiet && $3 == --locked && $4 == --manifest-path && $6 == -- ]]
        [[ $5 == */elastos/tools/componentize/Cargo.toml ]]
        shift 6 ;;
    *) exit 2 ;;
esac
if [[ -n ${SWAP:-} ]]; then
    mv seed original
    case $SWAP in
        link) ln -s original seed ;;
        fifo) mkfifo seed ;;
    esac
fi
exec "$COMPONENTIZE" "$@"
""")
wrapper.chmod(0o700)
os.environ["CARGO_BIN"] = "./cargo-wrapper"
alias = Path("alias")
alias.symlink_to("hello")
out = alias / "hello.component.wasm"
seed = Path("seed")
secret = "-key path: 🔑"
inline = ("ELASTOS_SIGN_KEY", "ELASTOS_PRIVATE_KEY", "ELASTOS_SIGNING_KEY",
          "ELASTOS_KEY", "SIGN_KEY", "PRIVATE_KEY", "SIGNING_KEY")
for name in inline:
    os.environ.pop(name, None)

def build(error=None, key="seed", **extra):
    env = dict(os.environ, ELASTOS_SIGN_KEY_FILE=key, **extra)
    p = subprocess.Popen(["/bin/bash", "-x", sys.argv[1], "alias"], env=env,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
    try:
        stdout, stderr = p.communicate(timeout=180)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL)
        p.communicate()
        raise
    log = (stdout + stderr).decode()
    assert secret not in log and "inline-value" not in log
    if error:
        assert p.returncode == 1 and error in log.splitlines(), (error, log)
        assert not out.exists()
        if "COMPONENT_CAPSULE_OUT_DIR" in extra:
            assert not Path(extra["COMPONENT_CAPSULE_OUT_DIR"]).exists(), "created output before validation"
    else:
        assert p.returncode == 0 and out.is_file(), log
        print(stdout.decode().strip(), file=sys.stderr)

for name in inline:
    build("pass the signing key in a file with ELASTOS_SIGN_KEY_FILE", **{name: "inline-value"})
regular = "choose a regular signing key file"
build(regular)
seed.write_bytes(bytes(33))
build("Error: signing key file must be 32 bytes")
seed.write_bytes(bytes([7]) * 32)
Path(secret).symlink_to(seed)
build(regular, secret)
Path(secret).unlink()
manifest = alias / "capsule.json"
original = manifest.read_bytes()
manifest.write_text(json.dumps(dict(json.loads(original), name="..")))
build("invalid capsule module name")
manifest.write_bytes(original)
modules = alias / "modules"
assert not modules.exists()
build()
single = out.read_bytes()
out.unlink()
modules.symlink_to("src")
build("Error: modules must be a directory without links")
modules.unlink()
modules.mkdir()
leaf = modules / "first.wasm"
leaf.symlink_to("../capsule.json")
build("Error: modules/first.wasm must be a regular file")
leaf.unlink()
for name in ("a..b", ".bad", "a?", "a#", "[::1]", ""):
    bad = modules / (name + ".wasm")
    bad.touch()
    build("Error: invalid module file name: " + bad.name)
    bad.unlink()
for i in range(33):
    (modules / f"dep{i}.wasm").touch()
build("Error: too many module dependencies")
for dep in modules.iterdir():
    dep.unlink()
with leaf.open("wb") as f:
    f.truncate(64 * 1024 * 1024 + 1)
build("Error: bundle exceeds byte budget")
sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
os.environ["RUSTC_BIN"] = os.environ["RUSTC"] = str(sysroot / "bin/rustc")
paths = [alias.absolute(), alias.resolve(), cargo_home, cargo_home.resolve()]
for key in ("TMPDIR", "RUSTUP_HOME", "CARGO_TARGET_DIR"):
    real = Path("real-" + key).absolute()
    real.mkdir()
    link = Path("Build paths: 🔧 " + key).absolute()
    link.symlink_to(real)
    os.environ[key] = str(link) + "/"
    paths.extend((link, real))
for path in paths:
    leaf.write_bytes(os.fsencode(path))
    build("Error: module first contains an unremapped host path", COMPONENT_CAPSULE_OUT_DIR="refused/nested")
leaf.unlink()
(modules / "zHelpers.wasm").write_bytes(b"second")
(modules / "A.wasm").write_bytes(b"first")
for kind in ("link", "fifo"):
    build("Error: " + regular, SWAP=kind)
    Path("original").replace(seed)
seed.rename(secret)
out = Path("published/nested/hello.component.wasm")
os.environ["COMPONENT_CAPSULE_OUT_DIR"] = str(out.parent)
build(key=secret)
sys.stdout.buffer.write(len(single).to_bytes(4, "little"))
sys.stdout.buffer.write(single)
sys.stdout.buffer.write(out.read_bytes())
"##,
            )
            .arg(script)
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../tests/fixtures/components/bus-v2"),
            )
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        println!("{}", String::from_utf8_lossy(&result.stderr));
        let (size, components) = result.stdout.split_at(4);
        let (single, bytes) =
            components.split_at(u32::from_le_bytes(size.try_into().unwrap()) as usize);
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]).verifying_key();
        let did = encode_ed25519_did_key(key.as_bytes()).unwrap();
        let verified = verify_signed_wasm(single, &[], &[&did]).unwrap();
        assert_eq!(verified.name, "hello");
        assert!(verified.dependencies.is_empty());
        println!("Verified hello without a modules directory");
        let deps = [
            ModuleDependency {
                name: "A",
                bytes: b"first",
            },
            ModuleDependency {
                name: "zHelpers",
                bytes: b"second",
            },
        ];
        let verified = verify_signed_wasm(bytes, &deps, &[&did]).unwrap();
        assert_eq!(verified.name, "hello");
        println!("Verified {} with pins A and zHelpers", verified.name);
    }
}
