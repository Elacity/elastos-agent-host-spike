"""Red-team probe 016: verify_bundle refuses a module swapped after signing.

Target (owner lane wasm-capsule-lab): the wc-004 sign and offline-verify
claim. Tasks 003 and 007 check that tools/build writes a receipt whose
artifact hash matches the module it just built. They never call verify_bundle.
This probe calls that public function from a test that exists only in a temp
copy, so a pass here is not a re-run of the owner's suite.

The temp copy is laid out by lay_copy. The probe does not build the guest and
does not define another verifier. Cargo runs offline. The test key is
SigningKey::generate with SysRng inside the temp test. Nothing prints the key
or the signature, and nothing writes a key file.

The live file is lab/wasm-capsule/tools/src/verify.rs. This module records
its sha256 when it loads and compares that digest at the end. An owner
commit that changes the bytes is not a failure. A difference between the
start and the end raises ProbeError: the probe changed
lab/wasm-capsule/tools/src/verify.rs. A finding names the commit from
git log -1 on that file and the sha256 of the bytes this run read.
The clean line names the HEAD this process reads. A missing rustc 1.91.0
prints SKIPPED and skips the cargo tests. Any other stop of the unplanted
test is an ERROR. An accepted swap on the live file is a finding at
lab/redteam/findings/wasm-capsule-lab-003.md. With no accept, that file is
not written.

Guards this probe touches:
(a) the finding's first line names the live commit from git log -1 on
    verify.rs and the sha256 of the bytes this run read;
(b) a finding goes only in that file. expectedFailure is only for a recorded
    accept whose docstring names the file;
(d) a SKIP is never a PASS. The cargo skip line is `SKIPPED:`. setUpModule
    hashes the live file. A missing file is an error from sha256_file, not
    a skip. The cargo tests may skip when rustc 1.91.0 is absent, and
    tearDownModule still compares the digests. The plant skips only when
    the signature anchor occurs a number of times other than one, and the
    reason contains `does not cover that plant`. The unplanted swap test
    does not skip for that count;
(e) no network, no secrets, Mac toolchain only.
"""

import inspect
import os
import shlex
import signal
import subprocess
import sys
import tempfile
import textwrap
import unittest
from dataclasses import dataclass
from pathlib import Path
from unittest import mock

from test_wasm_capsule_receipt import (
    REAL_TREES,
    RUSTC_RELEASE,
    Edit,
    ToolchainAbsent,
    assert_linked_layout,
    build_env,
    git,
    lay_copy,
    query_rustc,
    report_skip,
    sha256_file,
)

REPO_ROOT = Path(__file__).resolve().parents[3]
VERIFY_REL = "lab/wasm-capsule/tools/src/verify.rs"
VERIFY_RS = REPO_ROOT / VERIFY_REL
FINDING_ID = "wasm-capsule-lab-003"
FINDING = REPO_ROOT / "lab" / "redteam" / "findings" / f"{FINDING_ID}.md"


def setUpModule():
    """Record the live verify.rs digest. A missing file is an error."""
    global START_SHA
    START_SHA = sha256_file(VERIFY_RS)


def tearDownModule():
    """The digest at the end equals the digest from setUpModule."""
    if sha256_file(VERIFY_RS) != START_SHA:
        raise ProbeError("the probe changed lab/wasm-capsule/tools/src/verify.rs")


COPY_PATH = "swap/lab/wasm-capsule"
VERIFY_LEAF = "tools/src/verify.rs"
CARGO_TIMEOUT_S = 900

# F-WC4a, the one line in tools/src/verify.rs. Applied only in the temp copy.
SIGNATURE_LINE = (
    "    verify_checked_signature(&checked, signature, accepted)"
    ".map_err(VerifyRefusal::Identity)?;\n"
)
TRUSTED_LINE = "    let _trusted_name = &signature.name;\n"
F_WC4A = Edit(VERIFY_LEAF, SIGNATURE_LINE, TRUSTED_LINE)

# --show-output is what puts a passing test's refusal line on cargo's stdout.
# The other arguments are the probe's cargo invocation.

SWAP_RS = """\
//! Temp probe. Calls wasm_capsule_tools::verify::verify_bundle on a module
//! swapped after signing. It does not define a verifier and it does not call
//! audit. The key and the signature stay in memory.

use capsule_identity::{sign_bundle, NameSignature};
use ed25519_dalek::SigningKey;
use std::fs;
use std::path::{Path, PathBuf};
use wasm_capsule_tools::verify::verify_bundle;
use wasm_capsule_tools::CAPSULE_MANIFEST;

/// The eight bytes `00 61 73 6d 01 00 00 00`.
const MODULE: &[u8] = &[0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];

/// The same module plus a custom section named `n` whose data is `hi`.
const SWAPPED: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x00, 0x04, 0x01, 0x6e, 0x68, 0x69,
];

struct RemoveDir(PathBuf);

impl Drop for RemoveDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl RemoveDir {
    fn path(&self) -> &Path {
        &self.0
    }
}

fn prepare() -> RemoveDir {
    let dir = match std::env::var_os("REDTEAM_BUNDLE_DIR") {
        Some(value) => PathBuf::from(value),
        None => std::env::temp_dir().join(format!("redteam-016-{}", std::process::id())),
    };
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap_or_else(|error| {
        panic!("could not create the bundle directory: {error}");
    });
    fs::write(dir.join("capsule.json"), CAPSULE_MANIFEST).expect("write capsule.json");
    fs::write(dir.join("capsule.wasm"), MODULE).expect("write capsule.wasm");
    RemoveDir(dir)
}

fn sign(dir: &Path) -> NameSignature {
    let key = SigningKey::generate(&mut rand10::rand_core::UnwrapErr(rand10::rngs::SysRng));
    sign_bundle(&key, dir).unwrap_or_else(|refusal| panic!("sign_bundle refused: {refusal}"))
}

fn assert_names_differ(text: &str) {
    assert!(
        text.contains("bundle bytes name "),
        "refusal display: {text}"
    );
    assert!(text.contains("; the claim is "), "refusal display: {text}");
    let (_, rest) = text
        .split_once("bundle bytes name ")
        .expect("bundle bytes name");
    let (actual, claimed) = rest.split_once("; the claim is ").expect("the claim is");
    assert_ne!(actual, claimed, "{text}");
    assert!(!actual.is_empty() && !claimed.is_empty(), "{text}");
}

#[test]
fn swapped_module_is_refused() {
    assert_eq!(MODULE.len(), 8);
    assert!(SWAPPED.starts_with(MODULE));
    assert!(SWAPPED.len() > MODULE.len());

    let bundle = prepare();
    let signature = sign(bundle.path());
    let accepted = [signature.signer_did.clone()];
    let verified = verify_bundle(bundle.path(), Some(&signature), &accepted)
        .unwrap_or_else(|refusal| panic!("the signed bundle was refused: {refusal}"));
    assert_eq!(verified.entrypoint().content.as_slice(), MODULE);

    fs::write(bundle.path().join("capsule.wasm"), SWAPPED).expect("replace capsule.wasm");
    assert_eq!(
        fs::read(bundle.path().join("capsule.wasm")).expect("read capsule.wasm"),
        SWAPPED
    );
    match verify_bundle(bundle.path(), Some(&signature), &accepted) {
        Ok(_) => panic!("accepted swap: verify_bundle returned Ok"),
        Err(refusal) => {
            let text = refusal.to_string();
            assert_names_differ(&text);
            println!("refused the swapped module");
            println!("{text}");
        }
    }
}
"""


class ProbeError(Exception):
    """The unplanted cargo test stopped for a reason other than an accepted swap.

    unittest counts this as an ERROR. A skip is only a missing rustc 1.91.0.
    """


@dataclass(frozen=True)
class CargoResult:
    returncode: int
    output: str
    command: str


def host_rustc_skip_reason():
    """None when rustc 1.91.0 starts. Otherwise the SKIPPED reason."""
    rustc = os.environ.get("RUSTC", "rustc")
    try:
        version = query_rustc(rustc, "--version", absent="rustc 1.91.0")
    except ToolchainAbsent as absent:
        return str(absent)
    if not version.startswith(RUSTC_RELEASE):
        return f"rustc 1.91.0 cannot be started: {rustc} is {version!r}"
    return None


def clean_line():
    """The one clean-run sentence. HEAD is read once here."""
    head = git("rev-parse", "HEAD")
    if len(head) != 40 or any(char not in "0123456789abcdef" for char in head):
        raise ProbeError(f"HEAD is not a commit: {head}")
    return f"verify_bundle refused the swapped module, on {head}"


def harness_text(output):
    """The test harness's own report, after cargo's compile log."""
    marker = "running 1 test"
    index = output.rfind(marker)
    if index == -1:
        return output[-2500:]
    report = output[index:]
    end = report.find("\nerror:")
    if end != -1:
        report = report[:end]
    return report.rstrip()


def show_cargo(label, result):
    """Print one cargo result. The compile log stays in `result` for assertions."""
    print(
        f"--- cargo {label} exit {result.returncode} ---\n{result.command}\n{harness_text(result.output)}",
        file=sys.stderr,
        flush=True,
    )


def identity_names(output):
    """The two names in the identity refusal, from cargo's output."""
    found = []
    for line in output.splitlines():
        if "bundle bytes name " not in line or "; the claim is " not in line:
            continue
        rest = line.split("bundle bytes name ", 1)[1]
        actual, claimed = rest.split("; the claim is ", 1)
        found.append((actual.strip(), claimed.strip()))
    if not found:
        raise AssertionError("cargo output has no identity display\n" + harness_text(output))
    return found[0]


def cargo_env(root):
    env = build_env()
    env["CARGO_TARGET_DIR"] = str(root / "target")
    env["CARGO_BUILD_BUILD_DIR"] = str(root / "build")
    env["CARGO_TERM_COLOR"] = "never"
    env["CARGO_INCREMENTAL"] = "0"
    env["RUST_TEST_THREADS"] = "2"
    env["RUST_BACKTRACE"] = "0"
    env["REDTEAM_BUNDLE_DIR"] = str(root / "bundle")
    # The temp copy is built to observe behaviour (is the swapped module refused?),
    # not to lint it. CI exports RUSTFLAGS=-D warnings, and the planted copy has
    # an unused import and variable by construction, so the build failed before the
    # test could report "accepted swap:". Lints on the real crate run in CI clippy.
    env.pop("RUSTFLAGS", None)
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    return env


def run_cargo(source, root):
    """One offline cargo test of swapped_module_is_refused in the temp copy."""
    argv = [
        "cargo",
        "test",
        "--offline",
        "--locked",
        "--manifest-path",
        str(source / "Cargo.toml"),
        "--test",
        "redteam_swap",
        "--",
        "--exact",
        "swapped_module_is_refused",
        "--show-output",
    ]
    command = shlex.join(argv)
    env = cargo_env(root)
    try:
        proc = subprocess.Popen(
            argv,
            cwd=source,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            errors="replace",
            start_new_session=True,
        )
    except OSError as error:
        raise ProbeError(f"cargo cannot be started: {error}") from None
    try:
        out, err = proc.communicate(timeout=CARGO_TIMEOUT_S)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        out, err = proc.communicate()
        raise ProbeError(
            f"{command}\ntimed out after {CARGO_TIMEOUT_S} s\n--- stderr ---\n{err or ''}"
        ) from None
    # Cargo's compile log is stderr. The harness report is stdout. Keep that
    # order so the report is the tail a reader pastes.
    output = f"{err or ''}\n{out or ''}"
    return CargoResult(proc.returncode, output, command)


def assert_binary_stays_in_temp(result, root, source):
    """The redteam_swap binary cargo ran is under this temp root.

    Cargo 1.91 places that binary in ``CARGO_BUILD_BUILD_DIR`` when the
    variable is set, and in ``CARGO_TARGET_DIR`` otherwise. Both are under
    the temp root. A path inside the repo is a miss.
    """
    temp_root = root.resolve()
    repo = REPO_ROOT.resolve()
    found = []
    for line in result.output.splitlines():
        if "Running " not in line or "redteam_swap" not in line:
            continue
        if "(" not in line or ")" not in line:
            continue
        raw = line[line.rfind("(") + 1 : line.rfind(")")]
        path = Path(raw)
        if not path.is_absolute():
            path = source / path
        found.append(path.resolve())
    if not found:
        raise ProbeError("cargo did not report the redteam_swap binary\n" + harness_text(result.output))
    for path in found:
        try:
            path.relative_to(temp_root)
        except ValueError:
            raise ProbeError(f"cargo ran {path}, outside {temp_root}") from None
        try:
            path.relative_to(repo)
        except ValueError:
            pass
        else:
            raise ProbeError(f"cargo ran {path}, inside the repo")


def verify_pin_line():
    """The finding's first line from the live verify.rs."""
    commit = git("log", "-1", "--format=%H", "HEAD", "--", VERIFY_REL)
    if len(commit) != 40 or any(char not in "0123456789abcdef" for char in commit):
        raise ProbeError(f"verify.rs commit is not a sha: {commit}")
    return f"{FINDING_ID} {commit} sha256 {sha256_file(VERIFY_RS)}"


def signature_anchor_reason(count):
    """None when the signature line occurs once. Otherwise the plant is uncovered."""
    if count == 1:
        return None
    return (
        f"{VERIFY_REL} holds {count} copies of the signature anchor, "
        "not one. This run does not cover that plant."
    )


def write_accept_finding():
    """The recorded accept. The first line pins the file this probe called."""
    FINDING.parent.mkdir(parents=True, exist_ok=True)
    FINDING.write_text(
        "\n".join(
            (
                verify_pin_line(),
                "",
                "call sequence:",
                "1. Write capsule.json from CAPSULE_MANIFEST and capsule.wasm as "
                "the eight bytes 00 61 73 6d 01 00 00 00.",
                "2. Sign that directory with SigningKey::generate and SysRng. "
                "The key and the signature stay in memory.",
                "3. verify_bundle of that directory, with that signature and a "
                "one-element accepted list of the signer's did:key, returns Ok. "
                "entrypoint() bytes are those eight.",
                "4. Replace capsule.wasm with "
                "00 61 73 6d 01 00 00 00 00 04 01 6e 68 69.",
                "5. verify_bundle with the original signature and the same accepted list.",
                "",
                "observed: Ok",
                "",
            )
        )
    )


class WasmVerifySwapProbe(unittest.TestCase):
    """One temp copy, one generated test, the live verify.rs."""

    skip_reason = None
    root = None
    source = None
    _hold = None

    @classmethod
    def setUpClass(cls):
        cls.skip_reason = host_rustc_skip_reason()
        cls.root = None
        cls.source = None
        cls._hold = None
        cls._baseline_status = git("status", "--porcelain", "--", *REAL_TREES)
        if cls.skip_reason:
            report_skip(cls.skip_reason)

    @classmethod
    def tearDownClass(cls):
        hold = cls._hold
        if hold is not None:
            hold.cleanup()
            cls._hold = None

    def require_toolchain(self):
        if type(self).skip_reason:
            self.skipTest(type(self).skip_reason)

    def copy(self):
        """The one temp wasm-capsule tree, with the generated test written into it."""
        self.require_toolchain()
        cls = type(self)
        if cls.source is None:
            cls._hold = tempfile.TemporaryDirectory(prefix="redteam-016-")
            cls.root = Path(cls._hold.name)
            cls.source = lay_copy(cls.root, COPY_PATH)
            (cls.source / "tests" / "redteam_swap.rs").write_text(SWAP_RS)
            assert_linked_layout(self, cls.source)
        return cls.root, cls.source

    def assert_trees_clean(self):
        status = git("status", "--porcelain", "--", *REAL_TREES)
        self.assertEqual(status, type(self)._baseline_status, status)

    def assert_copy_is_pinned(self, source):
        """The temp verify.rs bytes equal the live file."""
        copy = (source / VERIFY_LEAF).read_bytes()
        real = VERIFY_RS.read_bytes()
        if copy != real:
            raise ProbeError("temp verify.rs is not the live file")

    def assert_ran_under_temp(self, result, root, source):
        repo_target = str((REPO_ROOT / "lab" / "wasm-capsule" / "target").resolve())
        if repo_target in result.output:
            raise ProbeError(f"cargo used the owner target dir {repo_target}")
        assert_binary_stays_in_temp(result, root, source)

    def assert_refused(self, result, root, source, *, announce, record):
        """Exit 0, the refusal line, and two different names in the display."""
        if result.returncode != 0:
            show_cargo("unplanted", result)
            if "accepted swap:" in result.output:
                if record:
                    write_accept_finding()
                self.fail(
                    "accepted swap: verify_bundle returned Ok\n" + harness_text(result.output)
                )
            raise ProbeError(
                f"{result.command}\nexited {result.returncode}\n" + harness_text(result.output)
            )
        self.assert_ran_under_temp(result, root, source)
        shown = harness_text(result.output)
        self.assertIn("refused the swapped module", result.output, shown)
        self.assertIn("bundle bytes name ", result.output, shown)
        self.assertIn("; the claim is ", result.output, shown)
        actual, claimed = identity_names(result.output)
        self.assertNotEqual(actual, claimed, result.output)
        self.assertTrue(actual, result.output)
        self.assertTrue(claimed, result.output)
        self.assertNotIn("accepted swap:", result.output)
        if announce:
            self.assertFalse(FINDING.is_file(), f"a clean refusal wrote {FINDING}")
            print(clean_line(), file=sys.stderr, flush=True)
        show_cargo("unplanted", result)

    def test_verify_rs_bytes_match_the_start(self):
        """The sha256 of the live verify.rs equals the digest from setUpModule."""
        self.assertEqual(START_SHA, sha256_file(VERIFY_RS))

    def test_digest_guard_runs_when_cargo_skips(self):
        """A cargo skip does not skip the digest comparison.

        When rustc 1.91.0 is absent the cargo tests skip, and tearDownModule
        still raises when the digest changed. Bypassing that comparison lets
        a changed file through.
        """
        self.assert_digest_guard_with_cargo_skips(1)

    def test_stale_anchor_and_missing_toolchain_keep_digest_guard(self):
        """A stale plant reports its anchor reason before the toolchain reason."""
        for count in (0, 2):
            with self.subTest(anchors=count):
                self.assert_digest_guard_with_cargo_skips(count)

    def assert_digest_guard_with_cargo_skips(self, count):
        """Exercise both skip paths and teardown against controlled source bytes."""
        module = sys.modules[__name__]
        with tempfile.TemporaryDirectory(prefix="redteam-036-toolchain-") as tmp:
            path = Path(tmp) / "verify.rs"
            path.write_text("fn verify_bundle() {}\n" + SIGNATURE_LINE * count)
            self.assertEqual(path.read_text().count(SIGNATURE_LINE), count)
            with (
                mock.patch.object(module, "VERIFY_RS", path),
                mock.patch.object(module, "START_SHA", START_SHA),
                mock.patch.dict(os.environ, {"RUSTC": "/nonexistent/redteam-036-rustc"}),
            ):
                self.assert_skips_and_teardown(count)

    def assert_skips_and_teardown(self, count):
        module = sys.modules[__name__]
        with (
            mock.patch.object(WasmVerifySwapProbe, "skip_reason", None),
            mock.patch.object(Edit, "apply") as apply,
            mock.patch.object(module, "run_cargo") as cargo,
        ):
            reason = host_rustc_skip_reason()
            self.assertIsNotNone(reason)
            self.assertIn("rustc 1.91.0", reason)
            WasmVerifySwapProbe.skip_reason = reason
            result = unittest.TestResult()
            for name in (
                "test_skipped_signature_is_caught",
                "test_swapped_module_is_refused",
            ):
                WasmVerifySwapProbe(name).run(result)
            self.assertEqual(result.failures, [])
            self.assertEqual(result.errors, [])
            self.assertEqual(len(result.skipped), 2, result.skipped)
            expected = (signature_anchor_reason(count) or reason, reason)
            for (_case, skipped), wanted in zip(result.skipped, expected):
                self.assertEqual(skipped, wanted)
                if wanted == reason:
                    self.assertNotIn("does not cover that plant", skipped)
                else:
                    self.assertIn("does not cover that plant", skipped)
            apply.assert_not_called()
            cargo.assert_not_called()
            module.START_SHA = "0" * 64
            with self.assertRaises(ProbeError) as caught:
                tearDownModule()
            self.assertEqual(
                str(caught.exception),
                "the probe changed lab/wasm-capsule/tools/src/verify.rs",
            )
            module.START_SHA = sha256_file(VERIFY_RS)
            tearDownModule()

    def test_missing_verify_rs_is_error(self):
        """A missing verify.rs is an error from sha256_file, not a skip."""
        module = sys.modules[__name__]
        missing = VERIFY_RS.with_name("verify.rs.missing")
        self.assertFalse(missing.exists())
        saved_path = module.VERIFY_RS
        saved_sha = START_SHA

        def require_missing(action):
            try:
                action()
            except unittest.SkipTest as skip:
                self.fail(f"a missing verify.rs skipped: {skip}")
            except FileNotFoundError as error:
                self.assertIn(str(missing), str(error))
            else:
                self.fail("a missing verify.rs was not an error")

        try:
            require_missing(lambda: sha256_file(missing))
            module.VERIFY_RS = missing
            require_missing(setUpModule)
            self.assertEqual(module.START_SHA, saved_sha)
            require_missing(tearDownModule)
            self.assertEqual(module.START_SHA, saved_sha)
        finally:
            module.VERIFY_RS = saved_path
            module.START_SHA = saved_sha

    def test_verify_pin_line_uses_live_head(self):
        """The finding's first line is the live commit and the live sha256.

        A stored commit or digest stays on the old value when those change.
        """
        module = sys.modules[__name__]
        commit = git("log", "-1", "--format=%H", "HEAD", "--", VERIFY_REL)
        digest = sha256_file(VERIFY_RS)
        self.assertEqual(verify_pin_line(), f"{FINDING_ID} {commit} sha256 {digest}")
        other_commit = "ab" * 20
        if other_commit == commit:
            other_commit = "cd" * 20
        other_sha = "12" * 32
        if other_sha == digest:
            other_sha = "34" * 32
        seen_git = []
        seen_sha = []

        def fake_git(*args):
            seen_git.append(args)
            return other_commit

        def fake_sha(path):
            seen_sha.append(Path(path))
            return other_sha

        saved_git = module.git
        saved_sha_fn = module.sha256_file
        saved_finding = module.FINDING
        self.assertFalse(FINDING.is_file())
        try:
            module.git = fake_git
            module.sha256_file = fake_sha
            self.assertEqual(
                verify_pin_line(),
                f"{FINDING_ID} {other_commit} sha256 {other_sha}",
            )
            self.assertIn(
                ("log", "-1", "--format=%H", "HEAD", "--", VERIFY_REL),
                seen_git,
            )
            self.assertIn(VERIFY_RS, seen_sha)
            with tempfile.TemporaryDirectory(prefix="redteam-036-finding-") as tmp:
                module.FINDING = Path(tmp) / f"{FINDING_ID}.md"
                write_accept_finding()
                lines = module.FINDING.read_text().splitlines()
            self.assertEqual(lines[0], verify_pin_line())
            self.assertEqual(lines[0], f"{FINDING_ID} {other_commit} sha256 {other_sha}")
            self.assertEqual(lines[1], "")
            self.assertEqual(lines[2], "call sequence:")
            self.assertEqual(
                lines[3],
                "1. Write capsule.json from CAPSULE_MANIFEST and capsule.wasm as "
                "the eight bytes 00 61 73 6d 01 00 00 00.",
            )
            self.assertEqual(
                lines[4],
                "2. Sign that directory with SigningKey::generate and SysRng. "
                "The key and the signature stay in memory.",
            )
            self.assertEqual(
                lines[5],
                "3. verify_bundle of that directory, with that signature and a "
                "one-element accepted list of the signer's did:key, returns Ok. "
                "entrypoint() bytes are those eight.",
            )
            self.assertEqual(
                lines[6],
                "4. Replace capsule.wasm with "
                "00 61 73 6d 01 00 00 00 00 04 01 6e 68 69.",
            )
            self.assertEqual(
                lines[7],
                "5. verify_bundle with the original signature and the same accepted list.",
            )
            self.assertEqual(lines[8], "")
            self.assertEqual(lines[9], "observed: Ok")
        finally:
            module.git = saved_git
            module.sha256_file = saved_sha_fn
            module.FINDING = saved_finding
        self.assertFalse(FINDING.is_file())
        self.assertEqual(verify_pin_line(), f"{FINDING_ID} {commit} sha256 {digest}")

    def test_verify_pin_line_rejects_invalid_commit(self):
        """Malformed git output is ProbeError. Omitting the sha check would accept it."""
        module = sys.modules[__name__]
        saved_git = module.git
        samples = ("abc", "g" * 40, "A" * 40, "", "unknown (not a commit)")
        try:
            for commit in samples:
                def fake_git(*_args, value=commit):
                    return value

                module.git = fake_git
                with self.assertRaises(ProbeError) as caught:
                    verify_pin_line()
                self.assertEqual(
                    str(caught.exception),
                    f"verify.rs commit is not a sha: {commit}",
                )
        finally:
            module.git = saved_git

    def test_copy_tracks_live_bytes(self):
        """Temp verify.rs must equal the live bytes, including after an owner change.

        Different bytes raise ProbeError. A stored digest is not the check.
        """
        live_path = VERIFY_RS
        live = live_path.read_bytes()
        with tempfile.TemporaryDirectory(prefix="redteam-036-copy-") as tmp:
            tmp = Path(tmp)
            source = tmp / "lane"
            leaf = source / VERIFY_LEAF
            leaf.parent.mkdir(parents=True)
            leaf.write_bytes(live)
            self.assert_copy_is_pinned(source)
            leaf.write_bytes(live + b"\n")
            with self.assertRaises(ProbeError) as caught:
                self.assert_copy_is_pinned(source)
            self.assertEqual(str(caught.exception), "temp verify.rs is not the live file")
            moved = live + b"// owner\n"
            owner = tmp / "verify.rs"
            owner.write_bytes(moved)
            leaf.write_bytes(moved)
            module = sys.modules[__name__]
            saved = module.VERIFY_RS
            try:
                module.VERIFY_RS = owner
                self.assert_copy_is_pinned(source)
                leaf.write_bytes(live)
                with self.assertRaises(ProbeError) as again:
                    self.assert_copy_is_pinned(source)
                self.assertEqual(str(again.exception), "temp verify.rs is not the live file")
            finally:
                module.VERIFY_RS = saved
        self.assertEqual(live_path.read_bytes(), live)

    def test_stale_anchor_skips_only_plant(self):
        """Zero or two signature anchors skip the plant and do not apply it.

        The unplanted probe still runs. Removing the guard, or skipping the
        unplanted probe for that count, fails this test.
        """
        module = sys.modules[__name__]
        saved_verify = module.VERIFY_RS
        saved_apply = Edit.apply
        saved_cargo = module.run_cargo
        applied = []
        self.assertIsNone(signature_anchor_reason(1))

        def signature_text(count):
            gap = "fn verify_bundle() {}\n"
            if count == 0:
                return gap
            return gap.join([SIGNATURE_LINE] * count)

        def spy_apply(_edit, lane):
            applied.append(lane)
            raise ProbeError("apply was called")

        seen = {"copy": 0, "refused": 0}
        hold = {}

        class Walking(WasmVerifySwapProbe):
            def copy(self):
                seen["copy"] += 1
                root = hold["root"]
                source = root / "wasm"
                leaf = source / VERIFY_LEAF
                leaf.parent.mkdir(parents=True, exist_ok=True)
                leaf.write_bytes(Path(module.VERIFY_RS).read_bytes())
                return root, source

            def assert_trees_clean(self):
                return

            def assert_refused(self, result, root, source, *, announce, record):
                seen["refused"] += 1
                self.assertEqual(result.returncode, 0)
                self.assertFalse(record and FINDING.is_file())

        def fake_cargo(_source, _root):
            return CargoResult(0, "refused the swapped module\n", "cargo")

        Edit.apply = spy_apply
        try:
            for count in (0, 2):
                applied.clear()
                with tempfile.TemporaryDirectory(prefix="redteam-036-anchor-") as tmp:
                    path = Path(tmp) / "verify.rs"
                    path.write_text(signature_text(count))
                    self.assertEqual(path.read_text().count(SIGNATURE_LINE), count)
                    module.VERIFY_RS = path
                    result = unittest.TestResult()
                    with mock.patch.object(
                        WasmVerifySwapProbe,
                        "copy",
                        side_effect=AssertionError("a stale plant reached copy"),
                    ) as copy:
                        WasmVerifySwapProbe("test_skipped_signature_is_caught").run(result)
                        copy.assert_not_called()
                self.assertEqual(result.errors, [], result.errors)
                self.assertEqual(result.failures, [], result.failures)
                self.assertEqual(len(result.skipped), 1, result.skipped)
                reason = result.skipped[0][1]
                self.assertEqual(reason, signature_anchor_reason(count))
                self.assertIn("does not cover that plant", reason)
                self.assertEqual(applied, [])
            module.run_cargo = fake_cargo
            with tempfile.TemporaryDirectory(prefix="redteam-036-walk-") as tmp:
                hold["root"] = Path(tmp) / "root"
                hold["root"].mkdir()
                for count in (0, 2):
                    applied.clear()
                    seen["copy"] = 0
                    seen["refused"] = 0
                    path = Path(tmp) / "verify.rs"
                    path.write_text(signature_text(count))
                    module.VERIFY_RS = path
                    result = unittest.TestResult()
                    Walking("test_swapped_module_is_refused").run(result)
                    self.assertEqual(result.skipped, [], result.skipped)
                    self.assertEqual(result.errors, [], result.errors)
                    self.assertEqual(result.failures, [], result.failures)
                    self.assertEqual(seen["copy"], 1)
                    self.assertEqual(seen["refused"], 1)
                    self.assertEqual(applied, [])
                    self.assertFalse(FINDING.is_file())
        finally:
            module.VERIFY_RS = saved_verify
            Edit.apply = saved_apply
            module.run_cargo = saved_cargo

    def test_skipped_signature_is_caught(self):
        """F-WC4a in the temp copy: the same cargo test fails with `accepted swap:`.

        Restoring the line makes the unplanted test pass again. When the
        signature anchor does not occur once, this plant skips and does not
        apply the edit.
        """
        reason = signature_anchor_reason(VERIFY_RS.read_text().count(SIGNATURE_LINE))
        if reason is not None:
            self.skipTest(reason)
        root, source = self.copy()
        path = source / VERIFY_LEAF
        original = path.read_bytes()
        self.assertEqual(original, VERIFY_RS.read_bytes())
        planted = None
        try:
            F_WC4A.apply(source)
            planted_text = path.read_text()
            self.assertEqual(planted_text.count(TRUSTED_LINE), 1)
            self.assertNotIn(SIGNATURE_LINE, planted_text)
            planted = run_cargo(source, root)
        finally:
            path.write_bytes(original)
        self.assertEqual(path.read_bytes(), original)
        self.assertEqual(path.read_bytes(), VERIFY_RS.read_bytes())
        self.assertIsNotNone(planted)
        show_cargo("planted", planted)
        self.assertNotEqual(
            planted.returncode,
            0,
            "the planted verifier refused the swap; F-WC4a was not caught\n"
            + harness_text(planted.output),
        )
        self.assertIn("accepted swap:", planted.output)
        self.assert_copy_is_pinned(source)
        restored = run_cargo(source, root)
        self.assert_refused(restored, root, source, announce=False, record=False)
        self.assert_trees_clean()

    def test_swapped_module_is_refused(self):
        """The unplanted verifier refuses a module swapped after signing."""
        root, source = self.copy()
        self.assert_copy_is_pinned(source)
        self.assert_trees_clean()
        owner_test = REPO_ROOT / "lab" / "wasm-capsule" / "tests" / "redteam_swap.rs"
        self.assertFalse(owner_test.exists(), owner_test)
        result = run_cargo(source, root)
        self.assert_refused(result, root, source, announce=True, record=True)
        self.assert_trees_clean()
        self.assertFalse(owner_test.exists(), owner_test)


class WasmVerifySwapFalsifiers(unittest.TestCase):
    def test_python_rule_falsifiers_are_caught(self):
        """Apply each named mutation in memory; every named test must reject it.

        Run each test unchanged first. A skip cannot catch a mutation. Only
        the selected function is replaced, and it is restored after each run.
        """
        module = sys.modules[__name__]
        probe = WasmVerifySwapProbe
        digest_tests = (
            "test_digest_guard_runs_when_cargo_skips",
            "test_stale_anchor_and_missing_toolchain_keep_digest_guard",
        )
        anchor_tests = (
            "test_stale_anchor_skips_only_plant",
            "test_stale_anchor_and_missing_toolchain_keep_digest_guard",
        )
        mutations = (
            (
                "bypass-teardown-comparison", module, "tearDownModule",
                "if sha256_file(VERIFY_RS) != START_SHA:", "if False:",
                digest_tests,
            ),
            (
                "missing-setup-file-skips", module, "setUpModule",
                "    START_SHA = sha256_file(VERIFY_RS)",
                "    try:\n        START_SHA = sha256_file(VERIFY_RS)\n"
                "    except FileNotFoundError as error:\n"
                "        raise unittest.SkipTest(str(error)) from None",
                ("test_missing_verify_rs_is_error",),
            ),
            (
                "missing-teardown-file-skips", module, "tearDownModule",
                "    if sha256_file(VERIFY_RS) != START_SHA:",
                "    if not VERIFY_RS.exists():\n"
                "        raise unittest.SkipTest('missing verify.rs')\n"
                "    if sha256_file(VERIFY_RS) != START_SHA:",
                ("test_missing_verify_rs_is_error",),
            ),
            (
                "freeze-finding-commit", module, "verify_pin_line",
                'commit = git("log", "-1", "--format=%H", "HEAD", "--", VERIFY_REL)',
                'commit = "ab" * 20',
                ("test_verify_pin_line_uses_live_head",),
            ),
            (
                "freeze-finding-digest", module, "verify_pin_line",
                "{sha256_file(VERIFY_RS)}", "{'12' * 32}",
                ("test_verify_pin_line_uses_live_head",),
            ),
            (
                "omit-commit-validation", module, "verify_pin_line",
                'if len(commit) != 40 or any(char not in "0123456789abcdef" for char in commit):',
                "if False:",
                ("test_verify_pin_line_rejects_invalid_commit",),
            ),
            (
                "copy-compares-frozen-digest", probe, "assert_copy_is_pinned",
                "if copy != real:",
                "if sha256_file(source / VERIFY_LEAF) != START_SHA:",
                ("test_copy_tracks_live_bytes",),
            ),
            (
                "omit-copy-byte-equality", probe, "assert_copy_is_pinned",
                "if copy != real:", "if False:",
                ("test_copy_tracks_live_bytes",),
            ),
            (
                "omit-stale-plant-guard", probe, "test_skipped_signature_is_caught",
                "if reason is not None:", "if False:",
                anchor_tests,
            ),
            (
                "extend-anchor-skip-to-unplanted", probe, "test_swapped_module_is_refused",
                "    root, source = self.copy()",
                "    reason = signature_anchor_reason(VERIFY_RS.read_text().count(SIGNATURE_LINE))\n"
                "    if reason is not None:\n        self.skipTest(reason)\n"
                "    root, source = self.copy()",
                anchor_tests,
            ),
        )
        for name in sorted({name for *_, names in mutations for name in names}):
            with self.subTest(baseline=name):
                result = unittest.TestResult()
                probe(name).run(result)
                self.assertEqual(result.testsRun, 1)
                self.assertEqual(result.skipped, [])
                self.assertEqual(result.failures, [])
                self.assertEqual(result.errors, [])
        for label, owner, function, old, new, names in mutations:
            with self.subTest(falsifier=label):
                source = textwrap.dedent(inspect.getsource(getattr(owner, function)))
                self.assertEqual(source.count(old), 1, label)
                namespace = {}
                exec(compile(source.replace(old, new, 1), f"<{label}>", "exec"),
                     vars(module), namespace)
                with mock.patch.object(owner, function, namespace[function]):
                    for name in names:
                        with self.subTest(test=name):
                            result = unittest.TestResult()
                            probe(name).run(result)
                            self.assertEqual(result.testsRun, 1)
                            self.assertEqual(result.skipped, [])
                            self.assertTrue(
                                result.failures or result.errors,
                                f"{label}: {name} accepted the mutation",
                            )


if __name__ == "__main__":
    unittest.main()
