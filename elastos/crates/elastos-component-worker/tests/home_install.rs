#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::process::Command;

#[test]
fn linux_home_fixtures_stage_the_built_worker() {
    // Run the native staging blocks without starting a Home or fetching the other assets.
    let stage = r#"
import hashlib, json, os, pathlib, re, shutil, sys, tempfile

script = pathlib.Path(sys.argv[1])
source = script.read_text()
block = source[source.index('def platform_info('):source.index('media_info = platform_info(')]
worker = 'elastos-component-worker'
binary = pathlib.Path(sys.argv[2])
for key in re.findall(r'os.environ\["(\w+_BIN)"\]', block):
    os.environ[key] = str(script)  # Distinct stand-in for unrelated binaries.
os.environ['COMPONENT_WORKER_BIN'] = str(binary)
manifest = json.loads(pathlib.Path('components.json').read_text())
assert worker in manifest['profiles']['home']['components']
for platform in ('linux-amd64', 'linux-arm64'):
    with tempfile.TemporaryDirectory() as directory:
        artifacts_dir = pathlib.Path(directory)
        exec(compile(block, str(script), 'exec'))
        row = platform_info(worker)
        staged = artifacts_dir / row['release_path']
        assert staged.is_file(), f'{script}: missing {staged.name}'
        assert staged.read_bytes() == binary.read_bytes()
        assert row['size'] == binary.stat().st_size
        assert row['checksum'] == 'sha256:' + hashlib.sha256(binary.read_bytes()).hexdigest()
"#;
    for script in ["local-carrier-setup-smoke.sh", "home-frontdoor-smoke.sh"] {
        let status = Command::new("python3")
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.."))
            .args(["-I", "-c", stage, &format!("scripts/{script}")])
            .arg(env!("CARGO_BIN_EXE_elastos-component-worker"))
            .status()
            .unwrap();
        assert!(status.success(), "{script}");
    }
}
