#!/usr/bin/env python3
"""The shell builder preserves the caller's Cargo network policy."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


BUILD_SCRIPTS = (
    "build-component-capsule.sh", "setup-source-home.sh", "publish-release.sh",
    "prepare-release-platform.sh", "check-bus-v2-fixture-drift.sh",
    "ci-installed-journeys.sh", "test-source-gate.sh", "test-behaviour.sh",
    "vendor-ui-tokens.sh",
)


class NetworkPolicy(unittest.TestCase):
    def test_installed_documents_gate_runs_parity(self):
        source = (ROOT / "scripts/ci-installed-journeys.sh").read_text()
        documents = source.split("    documents)", 1)[1].split("        ;;", 1)[0]
        self.assertIn('build-component-parity-test.py --runtime "$DATA/bin/elastos"', documents)

    def test_documents_identity_records_cto_ruling(self):
        import runpy
        pin = runpy.run_path(str(ROOT / "scripts/build-component-parity-test.py"))
        self.assertEqual(pin["PREVIOUS_DOCUMENTS_BYTES"], 129744)
        self.assertEqual(pin["PREVIOUS_DOCUMENTS_SHA256"], "24e37cb4796bd59af6d5fe69c87def4a298a17716b558babe86a748bef53ee4b")
        self.assertEqual(pin["ACCEPTED_DOCUMENTS_RECORD"], "docs/DOCUMENTS_COMPONENT_IDENTITY.md")
        self.assertEqual(pin["PREVIOUS_DOCUMENTS_RECORD"], pin["ACCEPTED_DOCUMENTS_RECORD"])
        record = (ROOT / pin["ACCEPTED_DOCUMENTS_RECORD"]).read_text()
        for name in ("PREVIOUS_DOCUMENTS_SHA256", "ACCEPTED_DOCUMENTS_SHA256"):
            self.assertIn(pin[name], record)
        for host, (digest, size) in pin["ACCEPTED_DOCUMENTS_BY_HOST"].items():
            self.assertIn(host, record)
            self.assertIn(digest, record)
            self.assertIn(str(size), record)
        self.assertIn("1.95.0", pin["ACCEPTED_DOCUMENTS_REASON"])
        self.assertIn("Cargo source identities", pin["ACCEPTED_DOCUMENTS_REASON"])
        self.assertIn("elastos-bus-v2.wit", pin["ACCEPTED_DOCUMENTS_REASON"])
        self.assertIn("typed entry", pin["ACCEPTED_DOCUMENTS_REASON"])
        self.assertIn("capsules/documents", pin["ACCEPTED_DOCUMENTS_REASON"])
        self.assertEqual(pin["ACCEPTED_DOCUMENTS_SHA256"], "49d3d6dbbbdd99d44d3588af1fdad15fff3f362fa3986a56de9dd7b5baaa6c70")
        self.assertEqual(pin["ACCEPTED_DOCUMENTS_BYTES"], 130059)
        self.assertEqual(pin["ACCEPTED_DOCUMENTS_APPROVAL"],
                         "AP5 slice 7 on refreshed slice 6: per-host identities, each measured twice by the CTO "
                         "on 8 Dec 2026; slice 7 identity is the pinned 1.95.0 output")
        self.assertEqual(set(pin["ACCEPTED_DOCUMENTS_BY_HOST"]),
                         {"aarch64-apple-darwin", "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"})

    def test_documents_identity_selects_exact_host_and_refuses_unknown(self):
        import runpy
        pin = runpy.run_path(str(ROOT / "scripts/build-component-parity-test.py"))
        select = pin["accepted_documents_identity"]
        identities = pin["ACCEPTED_DOCUMENTS_BY_HOST"]
        for host, identity in identities.items():
            self.assertEqual(select(pin["BASELINE_RUSTC"], host), identity)
        from unittest.mock import patch
        # Distinct synthetic measurements prove selection by host, even before
        # the CTO has completed the real Linux measurements.
        with patch.dict(identities, {"test-host-a": ("a" * 64, 1), "test-host-b": ("b" * 64, 2)}):
            self.assertEqual(select(pin["BASELINE_RUSTC"], "test-host-a"), ("a" * 64, 1))
            self.assertEqual(select(pin["BASELINE_RUSTC"], "test-host-b"), ("b" * 64, 2))
        for host in ("unknown", "aarch64-unknown-linux-musl", ""):
            with self.subTest(host=host), self.assertRaisesRegex(SystemExit, "unmeasured build host"):
                select(pin["BASELINE_RUSTC"], host)
        with self.assertRaisesRegex(SystemExit, "compiler needs reviewed"):
            select("rustc 1.95.0 (other build)", "aarch64-apple-darwin")

    def test_system_bash_parses_build_scripts(self):
        for script in BUILD_SCRIPTS:
            with self.subTest(script=script):
                result = subprocess.run(["/bin/bash", "-n", str(ROOT / "scripts" / script)],
                                        capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_builder_heredocs_are_plain_commands(self):
        # Each Python heredoc starts on its plain command line, outside $(...).
        for script in BUILD_SCRIPTS:
            source = (ROOT / "scripts" / script).read_text()
            for line in source.splitlines():
                if "<<" in line:
                    self.assertNotIn("$(", line, script)

    def test_incomplete_build_fails_and_cleans_scratch(self):
        import shutil
        for fault in ("noop", "early-success", "early-error", "syntax"):
            for stale in (False, True):
                with self.subTest(fault=fault, stale=stale), tempfile.TemporaryDirectory() as tmp:
                    scratch = Path(tmp)
                    source = scratch / "source"
                    (source / "scripts").mkdir(parents=True)
                    (source / "elastos/wit").mkdir(parents=True)
                    shutil.copy(ROOT / "elastos/wit/elastos-bus-v1.wit", source / "elastos/wit")
                    script = source / "scripts/build-component-capsule.sh"
                    text = (ROOT / "scripts/build-component-capsule.sh").read_text()
                    if fault != "noop":
                        injection = {"early-success": "exit 0", "early-error": "exit 37",
                                     "syntax": "if then"}[fault]
                        # Insert after the EXIT trap, as a later parse unit.
                        lines = text.splitlines(keepends=True)
                        trap = next(i for i, line in enumerate(lines) if line.startswith("trap "))
                        lines.insert(trap + 1, injection + "\n")
                        text = "".join(lines)
                    script.write_text(text)
                    stub = scratch / "cargo"
                    stub.write_text('''#!/usr/bin/env python3
import json, os, pathlib, sys
args = sys.argv[1:]
if args[0] == 'metadata':
    manifest = args[args.index('--manifest-path') + 1]
    print(json.dumps({'packages': [{'manifest_path': manifest, 'source': None,
          'targets': [{'crate_types': ['cdylib'], 'name': 'guest'}]}]}))
elif args[0] == 'build':
    core = pathlib.Path(os.environ['CARGO_TARGET_DIR']) / 'wasm32-unknown-unknown/release/guest.wasm'
    core.parent.mkdir(parents=True, exist_ok=True)
    core.write_bytes(b'guest')
# componentize deliberately succeeds without writing output.
''')
                    stub.chmod(0o755)
                    out = scratch / "out"
                    out.mkdir()
                    entry = out / "agent-conformance-probe.component.wasm"
                    if stale:
                        entry.write_bytes(b'stale')
                    builds = scratch / "builds"
                    builds.mkdir()
                    env = dict(os.environ, CARGO_BIN=str(stub), TMPDIR=str(builds),
                               COMPONENT_CAPSULE_OUT_DIR=str(out))
                    result = subprocess.run(["/bin/bash", str(script),
                        str(ROOT / "lab/agent-conformance/probe")], env=env,
                        capture_output=True, text=True)
                    self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                    if fault == "early-error":
                        self.assertEqual(result.returncode, 37, result.stderr)
                    elif fault == "noop":
                        self.assertIn("missing built component", result.stderr)
                    elif fault == "early-success":
                        self.assertIn("exited before writing component", result.stderr)
                    else:
                        self.assertIn("syntax error", result.stderr)
                    self.assertEqual(list(builds.glob("elastos-component-build.*")), [], result.stderr)
                    if stale:
                        self.assertEqual(entry.read_bytes(), b'stale')
                    else:
                        self.assertFalse(entry.exists())

    def test_caller_policy_reaches_cargo(self):
        for offline in (None, "true", "false"):
            with self.subTest(offline=offline), tempfile.TemporaryDirectory() as tmp:
                stub = Path(tmp) / "cargo"
                stub.write_text('''#!/usr/bin/env python3
import os, sys
if '--offline' in sys.argv or os.environ.get('CARGO_NET_OFFLINE') != os.environ.get('EXPECTED_OFFLINE'):
    sys.exit('builder changed caller network policy')
sys.exit('caller policy preserved')
''')
                stub.chmod(0o755)
                env = dict(os.environ, CARGO_BIN=str(stub))
                env.pop("CARGO_NET_OFFLINE", None)
                env.pop("EXPECTED_OFFLINE", None)
                if offline is not None:
                    env.update(CARGO_NET_OFFLINE=offline, EXPECTED_OFFLINE=offline)
                result = subprocess.run(["/bin/bash", str(ROOT / "scripts/build-component-capsule.sh"),
                                         str(ROOT / "lab/agent-conformance/probe")],
                                        env=env, capture_output=True, text=True, check=False)
                self.assertIn("caller policy preserved", result.stderr)
                self.assertNotIn("builder changed", result.stderr)

    def test_release_gate_runs_network_policy(self):
        release = (ROOT / "scripts/test-source-gate.sh").read_text().split("release() {", 1)[1].split("\n}", 1)[0]
        self.assertIn("python3 scripts/build-component-network-test.py", release)

    def test_bus_v1_uses_only_shallow_metadata_and_scopes_guest_flags(self):
        for capsule, build_dir in ((capsule, build_dir) for capsule in ("examples/archive-viewer", "examples/docs-viewer",
                        "examples/photo-viewer", "lab/agent-conformance/probe") for build_dir in (None, "build")):
            with self.subTest(capsule=capsule), tempfile.TemporaryDirectory() as tmp:
                scratch = Path(tmp)
                stub = scratch / "cargo"
                stub.write_text('''#!/usr/bin/env python3
import json, os, pathlib, sys
args = sys.argv[1:]
manifest = pathlib.Path(args[args.index('--manifest-path') + 1])
if any(os.environ.get(key) != 'caller-wrapper' for key in ('RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER')):
    sys.exit('Bus v1 changed caller wrappers')
if args[0] == 'metadata':
    if '--no-deps' not in args:
        sys.exit('Bus v1 requested full workspace metadata')
    if os.environ.get('RUSTFLAGS'):
        sys.exit('guest flags reached metadata')
    print(json.dumps({'packages': [{'manifest_path': str(manifest), 'source': None,
          'targets': [{'crate_types': ['cdylib'], 'name': 'guest'}]}]}))
elif args[0] == 'build':
    if str(pathlib.Path.cwd()) != os.environ['EXPECTED_CWD']:
        sys.exit('Bus v1 changed caller working directory')
    flags = os.environ.get('RUSTFLAGS', '')
    if not flags.startswith('-Dwarnings --cfg feature="network" --remap-path-prefix='):
        sys.exit('guest selectors were dropped')
    if os.environ.get('CARGO_BUILD_BUILD_DIR', '') != os.environ['EXPECTED_BUILD_DIR']:
        sys.exit('Bus v1 changed caller build directory')
    core = pathlib.Path(os.environ['CARGO_TARGET_DIR']) / 'wasm32-unknown-unknown/release/guest.wasm'
    core.parent.mkdir(parents=True, exist_ok=True)
    core.write_bytes(b'guest')
elif args[0] == 'run':
    if 'componentize' not in str(manifest):
        sys.exit('Bus v1 invoked Runtime staging')
    if os.environ.get('RUSTFLAGS'):
        sys.exit('guest flags reached componentize')
    core, component = args[args.index('--') + 1:]
    pathlib.Path(component).write_bytes(pathlib.Path(core).read_bytes())
else:
    sys.exit('unexpected Cargo call')
''')
                stub.chmod(0o755)
                env = dict(os.environ, CARGO_BIN=str(stub),
                           RUSTFLAGS='-Dwarnings --cfg feature="network"',
                           CARGO_BUILD_BUILD_DIR=str(scratch / "build"),
                           EXPECTED_BUILD_DIR=str(scratch / "build") if build_dir else "",
                           RUSTC_WRAPPER="caller-wrapper", RUSTC_WORKSPACE_WRAPPER="caller-wrapper",
                           EXPECTED_CWD=str(scratch.resolve()),
                           COMPONENT_CAPSULE_OUT_DIR=str(scratch / "out"))
                if build_dir is None:
                    env.pop("CARGO_BUILD_BUILD_DIR", None)
                result = subprocess.run(["/bin/bash", str(ROOT / "scripts/build-component-capsule.sh"),
                                         str(ROOT / capsule)], cwd=scratch, env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_bus_v1_relative_target_and_cargo_home(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = Path(tmp).resolve()
            (scratch / "cache-parent").mkdir()
            (scratch / "source-alias").symlink_to(ROOT, target_is_directory=True)
            (scratch / "capsule-alias").symlink_to(ROOT / "lab/agent-conformance/probe", target_is_directory=True)
            stub = scratch / "cargo"
            stub.write_text('''#!/usr/bin/env python3
import json, os, pathlib, sys
args = sys.argv[1:]
manifest = args[args.index('--manifest-path') + 1]
if args[0] == 'metadata':
    print(json.dumps({'packages': [{'manifest_path': manifest, 'source': None,
          'targets': [{'crate_types': ['cdylib'], 'name': 'guest'}]}]}))
elif args[0] == 'build':
    caller = pathlib.Path.cwd()
    assert os.environ['CARGO_HOME'] == str(caller / 'asm-cache')
    assert os.environ['CARGO_TARGET_DIR'] == str(caller / 'asm')
    assert '--remap-path-prefix=' + str(caller / 'asm-cache') + '=/cargo' in os.environ['RUSTFLAGS']
    core = pathlib.Path(os.environ['CARGO_TARGET_DIR']) / 'wasm32-unknown-unknown/release/guest.wasm'
    core.parent.mkdir(parents=True, exist_ok=True)
    core.write_bytes(bytes.fromhex('0061736d01000000'))
elif args[0] == 'run':
    core, component = args[args.index('--') + 1:]
    leak = os.environ.get('LEAK_ROOT')
    pathlib.Path(component).write_bytes(pathlib.Path(core).read_bytes() +
        (os.environ[leak].encode() if leak else b''))
''')
            stub.chmod(0o755)
            env = dict(os.environ, CARGO_BIN=str(stub), CARGO_TARGET_DIR="asm",
                       CARGO_HOME="cache-parent/../asm-cache", COMPONENT_CAPSULE_OUT_DIR="out",
                       ROOT_ALIAS=str(scratch / "source-alias"), CAPSULE_ALIAS=str(scratch / "capsule-alias"))
            for leak in (None, "CARGO_TARGET_DIR", "CARGO_HOME", "ROOT_ALIAS", "CAPSULE_ALIAS"):
                with self.subTest(leak=leak):
                    if leak:
                        env['LEAK_ROOT'] = leak
                    result = subprocess.run(["/bin/bash", str(scratch / "source-alias/scripts/build-component-capsule.sh"),
                        str(scratch / "capsule-alias")], cwd=scratch, env=env,
                        capture_output=True, text=True)
                    if leak:
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn("contains an unremapped host path", result.stderr)
                    else:
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertEqual((scratch / "out/agent-conformance-probe.component.wasm").read_bytes(),
                                         b"\x00asm\x01\x00\x00\x00")

    def test_bus_v2_verifies_local_wit_file(self):
        import shutil
        for fault in ("modified", "missing", "symlink", "extra", "directory-symlink", "fifo", "large"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as tmp:
                capsule = Path(tmp) / "documents"
                capsule.mkdir()
                for name in ("capsule.json", "Cargo.toml"):
                    shutil.copy(ROOT / "capsules/documents" / name, capsule / name)
                shutil.copytree(ROOT / "capsules/documents/wit", capsule / "wit")
                wit = capsule / "wit/elastos-bus-v2.wit"
                if fault == "modified":
                    wit.write_bytes(wit.read_bytes() + b"tampered")
                elif fault == "extra":
                    (wit.parent / "extra").touch()
                elif fault == "directory-symlink":
                    wit.parent.rename(capsule / "real-wit")
                    (capsule / "wit").symlink_to(capsule / "real-wit", target_is_directory=True)
                else:
                    wit.unlink()
                    if fault == "symlink":
                        wit.symlink_to(ROOT / "elastos/wit-bus-v2/elastos-bus-v2.wit")
                    elif fault == "fifo":
                        os.mkfifo(wit)
                    elif fault == "large":
                        with wit.open("wb") as output:
                            output.truncate(1024 * 1024 * 1024)
                result = subprocess.run(["/bin/bash", str(ROOT / "scripts/build-component-capsule.sh"),
                    str(capsule)], env=dict(os.environ, CARGO_BIN="/usr/bin/false"),
                    capture_output=True, text=True, timeout=10)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("local Bus v2 WIT", result.stderr)

    def test_bus_v2_caller_paths_home_and_encoded_flags(self):
        for home, relative, linked_output in ((None, True, False), ("", True, False), ("home with spaces", True, False), (None, False, False), ("", False, False), ("home with spaces", False, False), (None, True, True)):
            with self.subTest(home=home, relative=relative, linked_output=linked_output), tempfile.TemporaryDirectory() as tmp:
                scratch = Path(tmp).resolve()
                (scratch / "cache-parent").mkdir()
                stub = scratch / "cargo"
                stub.write_text('''#!/usr/bin/env python3
import json, os, pathlib, sys
args = sys.argv[1:]
manifest = pathlib.Path(args[args.index('--manifest-path') + 1])
caller = pathlib.Path(os.environ['EXPECTED_CWD'])
if any(key in os.environ for key in ('RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER', 'RUSTC', 'CARGO_BUILD_RUSTC', 'CARGO_PROFILE_RELEASE_LTO')):
    sys.exit('Bus v2 inherited wrappers')
if os.environ.get('CARGO_HOME') != str(caller / 'cache'):
    sys.exit('relative CARGO_HOME changed identity')
if args[0] == 'metadata':
    if os.environ.get('RUSTUP_TOOLCHAIN') != '1.95.0':
        sys.exit('ambient toolchain reached metadata')
    if '--no-deps' not in args and '--filter-platform' not in args:
        sys.exit('missing platform filter')
    print(json.dumps({'workspace_root': str(manifest.parent), 'packages': [
        {'id': 'app', 'source': None, 'manifest_path': str(manifest),
         'targets': [{'crate_types': ['cdylib'], 'name': 'guest'}]}],
        'resolve': {'root': 'app', 'nodes': [{'id': 'app', 'dependencies': []}]}}))
elif args[0] == 'build':
    if not os.environ.get('CARGO_BUILD_BUILD_DIR') or os.environ['CARGO_BUILD_BUILD_DIR'] == 'caller-build':
        sys.exit('Bus v2 needs isolated build directory')
    flags = os.environ.get('CARGO_ENCODED_RUSTFLAGS', '').split(chr(31))
    if len(flags) != 4 or os.environ.get('RUSTFLAGS'):
        sys.exit('Bus v2 needs four encoded remaps')
    if flags[2] != '--remap-path-prefix=' + str(manifest.parent) + '=/src/elastos-runtime':
        sys.exit('unstaged workspace remap missing')
    if os.environ['CARGO_TARGET_DIR'] != str(caller / 'target'):
        sys.exit('relative target moved')
    core = pathlib.Path(os.environ['CARGO_TARGET_DIR']) / 'wasm32-unknown-unknown/release/guest.wasm'
    core.parent.mkdir(parents=True, exist_ok=True)
    core.write_bytes(b'guest')
elif args[0] == 'run':
    if os.environ.get('RUSTUP_TOOLCHAIN') != 'wrong':
        sys.exit('capsule toolchain leaked to componentize')
    if pathlib.Path.cwd() != caller:
        sys.exit('componentize changed caller cwd')
    core, component, contract = args[args.index('--') + 1:]
    pathlib.Path(component).write_bytes(pathlib.Path(core).read_bytes())
''')
                stub.chmod(0o755)
                rustc = scratch / "rustc"
                rustc.write_text('#!/bin/sh\nif [ "$1" = "--version" ]; then printf "release: 1.95.0\\nhost: aarch64-apple-darwin\\n"; else printf "%s\\n" "/tool chain"; fi\n')
                rustc.chmod(0o755)
                env = dict(os.environ, CARGO_BIN="./cargo", RUSTC_BIN="./rustc",
                           CARGO_HOME="cache-parent/../cache", CARGO_TARGET_DIR="target",
                           COMPONENT_CAPSULE_OUT_DIR="out", EXPECTED_CWD=str(scratch),
                           RUSTC_WRAPPER="caller-wrapper", RUSTC_WORKSPACE_WRAPPER="caller-wrapper",
                           RUSTUP_TOOLCHAIN="wrong", RUSTC="wrong", CARGO_BUILD_RUSTC="wrong",
                           CARGO_PROFILE_RELEASE_LTO="false",
                           CARGO_BUILD_BUILD_DIR="caller-build")
                if not relative:
                    for key in ("CARGO_BIN", "RUSTC_BIN", "CARGO_HOME", "CARGO_TARGET_DIR", "COMPONENT_CAPSULE_OUT_DIR"):
                        env[key] = str(scratch / env[key])
                env.pop("HOME", None)
                if home is not None:
                    env["HOME"] = str(scratch / home) if home else ""
                if linked_output:
                    (scratch / "out").mkdir()
                    (scratch / "victim").write_bytes(b"keep")
                    (scratch / "out/documents.component.wasm").symlink_to(scratch / "victim")
                result = subprocess.run(["/bin/bash", str(ROOT / "scripts/build-component-capsule.sh"),
                                         str(ROOT / "capsules/documents")], cwd=scratch, env=env,
                                        capture_output=True, text=True)
                if linked_output:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("entrypoint", result.stderr)
                    self.assertEqual((scratch / "victim").read_bytes(), b"keep")
                else:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual((scratch / 'out/documents.component.wasm').read_bytes(), b'guest')

    def test_shell_refuses_wrong_compiler_and_unsafe_pins(self):
        import shutil
        for fault in ("version", "symlink", "fifo", "large", "floating", "empty", "malformed", "utf8", "missing-table", "non-table", "non-string-channel", "path-override"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp).resolve()
                capsule = root / "capsule"
                shutil.copytree(ROOT / "capsules/documents/wit", capsule / "wit")
                shutil.copy2(ROOT / "capsules/documents/capsule.json", capsule / "capsule.json")
                (capsule / "Cargo.toml").touch()
                pin = root / "rust-toolchain.toml"
                pin.write_text("[toolchain]\nchannel='1.95.0'\n")
                if fault == "symlink":
                    pin.rename(root / "real-pin")
                    pin.symlink_to(root / "real-pin")
                elif fault == "fifo":
                    pin.unlink()
                    os.mkfifo(pin)
                elif fault == "large":
                    pin.write_bytes(b"x" * 65537)
                elif fault == "floating":
                    pin.write_text("[toolchain]\nchannel='stable'\n")
                elif fault == "empty":
                    pin.write_text("")
                elif fault == "malformed":
                    pin.write_text("[toolchain]\nchannel='1.95.0'\nbroken\n")
                elif fault == "utf8":
                    pin.write_bytes(b"\xff")
                elif fault == "missing-table":
                    pin.write_text("channel='1.95.0'\n")
                elif fault == "non-table":
                    pin.write_text("toolchain='1.95.0'\n")
                elif fault == "non-string-channel":
                    pin.write_text("[toolchain]\nchannel=1950\n")
                elif fault == "path-override":
                    pin.write_text("[toolchain]\nchannel='1.95.0'\npath='/tmp/toolchain'\n")
                cargo = root / "cargo"
                cargo.write_text('''#!/usr/bin/env python3
import json, os, pathlib, sys
assert os.environ['RUSTUP_TOOLCHAIN'] == '1.95.0'
assert not any(k.startswith('CARGO_PROFILE_') for k in os.environ)
assert 'RUSTC' not in os.environ and 'CARGO_BUILD_RUSTC' not in os.environ
assert sys.argv[1] == 'metadata', 'wrong compiler reached build'
m = pathlib.Path(sys.argv[sys.argv.index('--manifest-path')+1])
print(json.dumps({'workspace_root': str(m.parent), 'packages': [{'id':'app','source':None,'manifest_path':str(m),'targets':[{'crate_types':['cdylib'],'name':'guest'}]}], 'resolve':{'root':'app','nodes':[{'id':'app','dependencies':[]}]}}))
''')
                cargo.chmod(0o755)
                rustc = root / "rustc"
                rustc.write_text('''#!/usr/bin/env python3
import os, pathlib
assert pathlib.Path.cwd() == pathlib.Path(os.environ['EXPECTED_CAPSULE'])
assert os.environ['RUSTUP_TOOLCHAIN'] == '1.95.0'
assert 'RUSTC' not in os.environ and 'CARGO_BUILD_RUSTC' not in os.environ
print('release: 1.97.1\\nhost: aarch64-apple-darwin')
''')
                rustc.chmod(0o755)
                env = dict(os.environ, CARGO_BIN=str(cargo), RUSTC_BIN=str(rustc),
                           RUSTUP_TOOLCHAIN="wrong", RUSTC="wrong", CARGO_BUILD_RUSTC="wrong",
                           CARGO_PROFILE_RELEASE_LTO="false", EXPECTED_CAPSULE=str(capsule))
                result = subprocess.run(["/bin/bash", str(ROOT / "scripts/build-component-capsule.sh"), str(capsule)],
                                        env=env, cwd=root, capture_output=True, text=True, timeout=10)
                self.assertNotEqual(result.returncode, 0)
                self.assertNotIn("Traceback", result.stderr)
                if fault == "version":
                    self.assertIn("expected rustc 1.95.0, actual release 1.97.1", result.stderr)
                else:
                    self.assertIn("toolchain", result.stderr)

    def test_explicit_invalid_bus_v2_builder_is_refused(self):
        for variable in ("RUNTIME", "ELASTOS"):
            env = dict(os.environ, CARGO_BIN="/usr/bin/false", **{variable: "/absent-builder"})
            result = subprocess.run(["/bin/bash", str(ROOT / "scripts/build-component-capsule.sh"),
                str(ROOT / "capsules/documents")], env=env, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("must name an executable builder", result.stderr)

    def test_bus_v2_source_remap_keeps_cargo_cache_private(self):
        with tempfile.TemporaryDirectory() as tmp:
            stub = Path(tmp) / "cargo"
            stub.write_text('''#!/usr/bin/env python3
import json, pathlib, sys
args = sys.argv[1:]
if args[0] != 'metadata':
    sys.exit('unsafe guest build reached')
manifest = pathlib.Path(args[args.index('--manifest-path') + 1])
print(json.dumps({'workspace_root': str(manifest.parent), 'packages': [
    {'id': 'app', 'source': None, 'manifest_path': str(manifest),
     'targets': [{'crate_types': ['cdylib'], 'name': 'guest'}]}],
    'resolve': {'root': 'app', 'nodes': [{'id': 'app', 'dependencies': []}]}}))
''')
            stub.chmod(0o755)
            env = dict(os.environ, CARGO_BIN=str(stub),
                       CARGO_HOME=str(ROOT / "capsules/documents/uncreated-cache"))
            result = subprocess.run(["/bin/bash", str(ROOT / "scripts/build-component-capsule.sh"),
                str(ROOT / "capsules/documents")], env=env, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("source root is too broad to remap", result.stderr)

    def test_bus_v1_unset_or_empty_home_has_a_real_remap(self):
        for home in (None, ""):
            with self.subTest(home=home), tempfile.TemporaryDirectory() as tmp:
                stub = Path(tmp) / "cargo"
                stub.write_text('''#!/usr/bin/env python3
import json, os, pathlib, sys
args = sys.argv[1:]
if args[0] == 'metadata':
    manifest = pathlib.Path(args[args.index('--manifest-path') + 1])
    print(json.dumps({'packages': [{'manifest_path': str(manifest), 'source': None,
        'targets': [{'crate_types': ['cdylib'], 'name': 'guest'}]}]}))
else:
    if '--remap-path-prefix==' in os.environ['RUSTFLAGS']:
        sys.exit('empty home remap reached guest')
    sys.exit('home remap resolved')
''')
                stub.chmod(0o755)
                env = dict(os.environ, CARGO_BIN=str(stub))
                env.pop("HOME", None)
                if home is not None:
                    env["HOME"] = home
                result = subprocess.run(["/bin/bash", str(ROOT / "scripts/build-component-capsule.sh"),
                    str(ROOT / "lab/agent-conformance/probe")], env=env, capture_output=True, text=True)
                self.assertIn("home remap resolved", result.stderr)

    def test_parity_reads_only_bounded_exact_toolchain_pins(self):
        import runpy
        read = runpy.run_path(str(ROOT / "scripts/build-component-parity-test.py"))["read_pinned_toolchain"]
        for fault in ("valid", "symlink", "fifo", "large", "utf8", "malformed", "missing-table", "non-table", "non-string-channel", "floating", "path"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                pin = root / "rust-toolchain.toml"
                pin.write_text("[toolchain]\nchannel='1.95.0'\ncomponents=['rustfmt', 'clippy']\n")
                if fault == "symlink":
                    pin.rename(root / "real"); pin.symlink_to(root / "real")
                elif fault == "fifo":
                    pin.unlink(); os.mkfifo(pin)
                elif fault == "large": pin.write_bytes(b"x" * 65537)
                elif fault == "utf8": pin.write_bytes(b"\xff")
                elif fault == "malformed": pin.write_text("[toolchain]\nchannel='1.95.0'\nbroken\n")
                elif fault == "missing-table": pin.write_text("channel='1.95.0'\n")
                elif fault == "non-table": pin.write_text("toolchain='1.95.0'\n")
                elif fault == "non-string-channel": pin.write_text("[toolchain]\nchannel=1950\n")
                elif fault == "floating": pin.write_text("[toolchain]\nchannel='stable'\n")
                elif fault == "path": pin.write_text("[toolchain]\nchannel='1.95.0'\npath='/tmp/compiler'\n")
                if fault == "valid": self.assertEqual(read(root), "1.95.0")
                else:
                    with self.assertRaisesRegex(SystemExit, "toolchain"):
                        read(root)

    def test_parity_refuses_unpinned_active_compiler_before_build(self):
        import importlib.util
        import sys
        from unittest.mock import patch
        spec = importlib.util.spec_from_file_location("parity", ROOT / "scripts/build-component-parity-test.py")
        parity = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(parity)
        for fault in ("version", "missing-pin", "bad-rustc", "failed-probe", "cargo-rustc", "rustup", "path"):
            for override in (False, True):
                with self.subTest(fault=fault, override=override), tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    if fault != "missing-pin":
                        (root / "rust-toolchain.toml").write_text("[toolchain]\nchannel='1.95.0'\n")
                    argv = ["parity"]
                    if override:
                        argv += ["--expected-sha256", "a" * 64, "--expected-bytes", "1"]
                    controls = {"PATH": os.environ["PATH"]}
                    if fault == "rustup":
                        controls["RUSTUP_TOOLCHAIN"] = "1.97.1"
                    if fault == "version":
                        controls["RUSTC"] = "/alternate-rustc"
                    if fault == "path":
                        controls["PATH"] = "/alternate-bin"
                    if fault == "bad-rustc":
                        controls["RUSTC"] = "/absent-rustc"
                    if fault == "cargo-rustc":
                        controls["CARGO_BUILD_RUSTC"] = "/alternate-rustc"
                    def output(command, **kwargs):
                        self.assertEqual(command, [controls.get("RUSTC") or controls.get("CARGO_BUILD_RUSTC") or "rustc", "--version", "--verbose"])
                        self.assertEqual(kwargs["env"].get("RUSTUP_TOOLCHAIN"), controls.get("RUSTUP_TOOLCHAIN"))
                        self.assertEqual(kwargs["env"]["PATH"], controls["PATH"])
                        self.assertEqual(kwargs["env"]["RUSTUP_AUTO_INSTALL"], "0")
                        if fault == "bad-rustc":
                            raise FileNotFoundError("absent compiler")
                        if fault == "failed-probe":
                            raise subprocess.CalledProcessError(1, command, stderr="toolchain 1.97.1 unavailable")
                        return "rustc 1.97.1 (test)\nrelease: 1.97.1\nhost: aarch64-apple-darwin\n"
                    with patch.object(parity, "ROOT", root), patch.object(sys, "argv", argv), \
                            patch.dict(os.environ, controls, clear=True), \
                            patch.object(parity.subprocess, "check_output", side_effect=output), \
                            patch.object(parity.subprocess, "run") as build:
                        with self.assertRaisesRegex(SystemExit, "toolchain|pinned.*1.95.0"):
                            parity.main()
                        build.assert_not_called()

    def test_parity_unknown_host_refuses_even_with_command_line_baseline(self):
        import importlib.util
        import sys
        from unittest.mock import patch
        spec = importlib.util.spec_from_file_location("parity", ROOT / "scripts/build-component-parity-test.py")
        parity = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(parity)
        for override in (False, True):
            with self.subTest(override=override):
                argv = ["parity"]
                if override:
                    argv += ["--expected-sha256", "a" * 64, "--expected-bytes", "1"]
                compiler = parity.BASELINE_RUSTC + "\nrelease: 1.95.0\nhost: unmeasured-host\n"
                with patch.object(sys, "argv", argv), \
                        patch.object(parity.subprocess, "check_output", return_value=compiler), \
                        patch.object(parity.subprocess, "run") as build:
                    with self.assertRaisesRegex(SystemExit, "unmeasured build host"):
                        parity.main()
                    build.assert_not_called()

    def test_parity_refuses_six_identical_unexpected_components(self):
        import importlib.util
        from unittest.mock import patch
        import sys
        spec = importlib.util.spec_from_file_location("component_parity", ROOT / "scripts/build-component-parity-test.py")
        parity = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(parity)
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = base / "source"
            (source / "scripts").mkdir(parents=True)
            (source / "rust-toolchain.toml").write_text("[toolchain]\nchannel='1.95.0'\n")
            (source / "capsules/documents").mkdir(parents=True)
            (source / "capsules/documents/capsule.json").write_text("{}")
            writer = "import pathlib,sys\np=pathlib.Path(sys.argv[-1])/'documents.component.wasm'\np.write_bytes(b'unexpected identical component')\n"
            runtime = base / "runtime"
            runtime.write_text("#!/usr/bin/env python3\n" + writer)
            runtime.chmod(0o755)
            (source / "scripts/build-component-capsule.sh").write_text(
                'python3 - "$1" <<\'PY\'\n' + writer + 'PY\n')
            def output(command, **kwargs):
                if command[0] == "git":
                    return b"scripts/build-component-capsule.sh\0capsules/documents/capsule.json\0"
                self.assertEqual(command, ["rustc", "--version", "--verbose"])
                self.assertEqual(kwargs.get("env", {}).get("RUSTUP_AUTO_INSTALL"), "0")
                return "rustc 1.95.0 (59807616e 2026-04-14)\nrelease: 1.95.0\nhost: aarch64-apple-darwin\n"
            with patch.object(parity, "ROOT", source), patch.object(sys, "argv",
                    ["parity", "--runtime", str(runtime)]), patch.object(
                    parity.subprocess, "check_output", side_effect=output):
                with self.assertRaisesRegex(AssertionError, "unexpected Documents identity"):
                    parity.main()
                # A reviewed digest alone cannot waive the recorded byte length.
                import hashlib
                digest = hashlib.sha256(b"unexpected identical component").hexdigest()
                with patch.object(sys, "argv", ["parity", "--runtime", str(runtime),
                        "--expected-sha256", digest, "--expected-bytes", "129363"]):
                    with self.assertRaisesRegex(AssertionError, "unexpected Documents size"):
                        parity.main()

    def test_parity_checks_each_fresh_isolated_build(self):
        import hashlib
        import importlib.util
        import sys
        from unittest.mock import patch
        spec = importlib.util.spec_from_file_location("component_parity", ROOT / "scripts/build-component-parity-test.py")
        parity = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(parity)
        for fault in ("none", "stale", "environment", "reason", *range(6), *(f"leak-{i}" for i in range(6))):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp)
                source = base / "source"
                (source / "capsules/documents").mkdir(parents=True)
                (source / "rust-toolchain.toml").write_text("[toolchain]\nchannel='1.95.0'\n")
                component = source / "capsules/documents/documents.component.wasm"
                component.write_bytes(b"accepted")
                runtime = base / "runtime"
                runtime.touch()
                calls = []
                def output(command, **kwargs):
                    if command[0] == "git":
                        self.assertFalse(any(key.startswith("GIT_") for key in kwargs['env']))
                        return b"capsules/documents/documents.component.wasm\0"
                    return parity.BASELINE_RUSTC + "\nrelease: 1.95.0\n" + parity.BASELINE_HOST + "\n"
                def build(command, **kwargs):
                    index = len(calls)
                    calls.append(command)
                    target = Path(command[-1]) / "documents.component.wasm"
                    if fault == "environment":
                        for key in controls:
                            self.assertNotIn(key, kwargs['env'])
                    if fault != "stale":
                        self.assertFalse(target.exists(), "stale output reached build")
                        data = b"diverged" if fault == index else b"accepted"
                        if fault == f"leak-{index}":
                            data += str(kwargs['cwd']).encode()
                        target.write_bytes(data)
                    return subprocess.CompletedProcess(command, 0, b"", b"")
                controls = ("CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR", "COMPONENT_CAPSULE_OUT_DIR",
                            "RUSTFLAGS", "CARGO_BUILD_RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS",
                            "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "RUSTC", "CARGO_BUILD_RUSTC",
                            "RUSTUP_TOOLCHAIN", "CARGO_PROFILE_RELEASE_LTO", "CARGO_PROFILE_RELEASE_CODEGEN_UNITS")
                with patch.object(parity, "ROOT", source), patch.object(sys, "argv", ["parity", "--runtime", str(runtime)]), \
                        patch.object(parity, "ACCEPTED_DOCUMENTS_SHA256", hashlib.sha256(b"accepted").hexdigest()), \
                        patch.object(parity, "ACCEPTED_DOCUMENTS_BY_HOST", {"aarch64-apple-darwin": (hashlib.sha256(b"accepted").hexdigest(), 8)}), \
                        patch.object(parity.subprocess, "check_output", side_effect=output), \
                        patch.object(parity.subprocess, "run", side_effect=build), \
                        patch.dict(os.environ, {**dict.fromkeys(controls, "hostile-control"), "GIT_DIR": "/hostile"}):
                    if fault == "reason":
                        with patch.object(parity, "ACCEPTED_DOCUMENTS_REASON", "", create=True):
                            with self.assertRaisesRegex(AssertionError, "acceptance reason"):
                                parity.main()
                    elif fault == "stale":
                        with self.assertRaises(FileNotFoundError):
                            parity.main()
                    elif isinstance(fault, int):
                        with self.assertRaisesRegex(AssertionError, "unexpected Documents identity"):
                            parity.main()
                        self.assertEqual(len(calls), fault + 1)
                    elif str(fault).startswith("leak-"):
                        with self.assertRaisesRegex(AssertionError, "leaked"):
                            parity.main()
                    else:
                        parity.main()
                        self.assertEqual(len(calls), 6)
                self.assertEqual(component.read_bytes(), b"accepted")

    def test_all_cargo_calls_inherit_policy(self):
        source = (ROOT / "scripts/build-component-capsule.sh").read_text()
        self.assertNotIn("--offline", source)
        self.assertNotIn("CARGO_NET_OFFLINE=", source)


if __name__ == "__main__":
    unittest.main()
