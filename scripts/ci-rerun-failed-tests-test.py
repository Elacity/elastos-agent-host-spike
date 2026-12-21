"""Exercise the command CI runs, including on the parent before the wrapper exists."""
import os
from pathlib import Path
import shlex
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = (ROOT / ".github/workflows/ci.yml").read_text()
JOB = WORKFLOW.split("\n  test-elastos:\n")[1].split("\n  test-capsules:")[0]
UNIT = "cargo test --workspace --no-fail-fast"
FEATURE = "cargo test --locked -p elastos-server --lib --features prototype-agents"
CASE = "CopyTests::walletCopy"


def command(suffix):
    line, = [line.strip() for line in JOB.splitlines() if line.endswith(suffix)]
    return [str(ROOT / "scripts" / Path(arg).name) if arg.startswith("../scripts/") else arg
            for arg in shlex.split(line.split(" | ")[0].replace(' "$name"', " " + CASE))]


def failure(names=(CASE,), target="-p wallet --lib"):
    rows = "".join(f"test {name} ... FAILED\n" for name in names)
    return (f"running {len(names)} tests\n{rows}\nfailures:\n\n"
            f"---- {names[0]} stdout ----\nthread '{names[0]}' (123) panicked at src/lib.rs:1:1:\n"
            f"test result: FAILED. 0 passed; {len(names)} failed; 0 ignored; 0 measured; 0 filtered out\n"
            f"error: test failed, to rerun pass `{target}`\n")


def footer(*targets):
    targets = targets or ("-p wallet --lib",)
    return f"error: {len(targets)} target{'s' if len(targets) > 1 else ''} failed:\n" + "".join(
        f"    `{target}`\n" for target in targets)


class Retry(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        tmp = tmp.name
        self.report = self.root / "flaky-tests.txt"
        self.env = dict(os.environ, RUNNER_TEMP=tmp, CARGO_TARGET_DIR=tmp + "/target",
                        PATH=tmp + os.pathsep + os.environ["PATH"])
        cargo = self.root / "cargo"
        cargo.write_text("""#!/bin/bash
echo "$*" >> calls
if [ ! -e started ]; then
  touch started
  cat output
  exit "$STATUS"
fi
if [ -f timeout ]; then
  (sleep 2; touch survived) &
  wait
fi
if [ -f retry ]; then cat retry; exit 0; fi
case "$*" in
  *"$FAIL "*) exit 101 ;;
esac
echo 'running 1 test'
echo "test ${@: -2:1} ... ok"
echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out'
""")
        cargo.chmod(0o755)

    def invoke(self, output, suffix=UNIT, status=101, fail="NONE"):
        for name in ("started", "calls"):
            (self.root / name).unlink(missing_ok=True)
        (self.root / "output").write_text(output)
        args = command(suffix)
        if (self.root / "timeout").exists():
            # Scale the actual 120s alarm to 1s inside the 15s fixture deadline.
            args[2:2] = ["-c", "import signal,runpy,sys; alarm=signal.alarm; "
                         "signal.alarm=lambda n: alarm(1 if n==120 else n); "
                         "sys.argv.pop(0); runpy.run_path(sys.argv[0],run_name='__main__')"]
        self.result = subprocess.run(args, cwd=self.root, timeout=15,
                                     env=dict(self.env, STATUS=str(status), FAIL=fail),
                                     stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if (self.root / "calls").exists():
            self.calls = (self.root / "calls").read_text().splitlines()

    def test_one_retry(self):
        self.invoke(failure() + footer())
        self.assertEqual(self.result.returncode, 0, self.result.stdout)
        self.assertEqual(self.calls, [UNIT[6:], f"test -p wallet --lib -- --exact {CASE} --test-threads=1"])
        self.assertIn(f"FLAKY: wallet {CASE}\n", self.result.stdout)
        self.assertEqual(self.report.read_text(), f"FLAKY: wallet {CASE}\n")

    def test_fails_twice(self):
        self.invoke(failure() + footer(), fail=CASE)
        self.assertEqual(self.result.returncode, 101)
        self.assertEqual(len(self.calls), 2)
        self.assertIn(f"Retry did not pass exactly one test: wallet {CASE}", self.result.stdout)
        self.assertFalse(self.report.exists())

    def test_clean_or_timeout(self):
        for status in (0, 124, 137):
            self.invoke(failure() + footer(), status=status)
            self.assertEqual(self.result.returncode, status)
            self.assertEqual(self.calls, [UNIT[6:]])
            self.assertFalse(self.report.exists())

    def test_compile_error_panic_or_incomplete_run(self):
        compile_error = "error[E1234]: could not compile\n"
        for output in (compile_error, failure() + compile_error + footer(),
                       failure() + "thread 'main' panicked at file.rs:4\n" + footer(),
                       failure() + "process didn't exit successfully: signal: 6\n" + footer(),
                       failure() + "running 1 test\n" + footer(),
                       failure(), failure() + footer("-p wrong --lib"),
                       failure() + failure() + footer("-p wallet --lib", "-p wallet --lib"),
                       failure().replace("1 failed", "2 failed") + footer()):
            with self.subTest(output=output):
                self.invoke(output)
                self.assertEqual(self.result.returncode, 101)
                self.assertEqual(self.calls, [UNIT[6:]])
                self.assertIn("Cargo did not report a complete set of test failures", self.result.stdout)
                self.assertFalse(self.report.exists())

    def test_six_failures(self):
        self.invoke(failure(["f" + str(i) for i in range(6)]) + footer())
        self.assertEqual(self.result.returncode, 101)
        self.assertEqual(self.calls, [UNIT[6:]])
        self.assertIn("More than five tests failed. Retry limit exceeded.", self.result.stdout)
        self.assertFalse(self.report.exists())

    def test_five_across_targets(self):
        a, b, c = "-p wallet --lib", "-p wallet --bin cli", "-p other-crate --test flows"
        self.invoke(failure(["broken", CASE, "OK"], a) + failure([CASE], b) + failure([CASE], c)
                    + footer(a, b, c), fail="broken")
        self.assertEqual(self.result.returncode, 101)
        self.assertEqual(self.calls[1:], [f"test {target} -- --exact {name} --test-threads=1"
                         for target, name in [(a, "broken"), (a, CASE), (a, "OK"), (b, CASE), (c, CASE)]])
        self.assertEqual(self.report.read_text().splitlines(),
                         [f"FLAKY: wallet {CASE}", "FLAKY: wallet OK", f"FLAKY: wallet {CASE}",
                          f"FLAKY: other-crate {CASE}"])

    def test_feature_selection(self):
        self.invoke(failure(target="-p elastos-server --lib"), FEATURE)
        self.assertEqual(self.result.returncode, 0, self.result.stdout)
        self.assertEqual(self.calls[1:], ["test --locked --features prototype-agents -p elastos-server "
                                         f"--lib -- --exact {CASE} --test-threads=1"])

    def test_zero_wrong_or_extra_tests(self):
        for rows in ("running 0 tests\n", "running 1 test\ntest other ... ok\n",
                     f"running 1 test\ntest {CASE} ... ok\ntest other ... ok\n", f"test {CASE} ... ok\n"):
            (self.root / "retry").write_text(rows + "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;\n")
            self.invoke(failure() + footer())
            self.assertEqual(self.result.returncode, 101)
            self.assertIn(f"Retry did not pass exactly one test: wallet {CASE}", self.result.stdout)
            self.assertFalse(self.report.exists())

    def test_timeout_stops_group(self):
        (self.root / "timeout").touch()
        self.invoke(failure() + footer())
        self.assertEqual(self.result.returncode, 101)
        self.assertIn(f"Retry timed out: wallet {CASE}", self.result.stdout)
        self.assertFalse((self.root / "survived").exists())
        self.assertFalse(self.report.exists())

    def test_log_limit(self):
        log = failure() + footer()
        self.invoke("x" * (16 * 1024 * 1024 - len(log)) + "\n" + log)
        self.assertEqual(self.result.returncode, 101)
        self.assertEqual(self.calls, [UNIT[6:]])
        self.assertIn("Retry log exceeds 16 MiB", self.result.stdout)
        self.assertFalse(self.report.exists())

    def test_exact_steps(self):
        for flag in ("--no-default-features ", ""):
            suffix = f'cargo test --locked -p elastos-server --lib {flag}"$name" -- --exact | tee "$log"'
            self.invoke(failure(target="-p elastos-server --lib"), suffix)
            self.assertEqual(self.result.returncode, 0, self.result.stdout)
            self.assertEqual(self.calls[1:], [f"test --locked {flag}-p elastos-server --lib -- --exact {CASE} --test-threads=1"])
            self.invoke(failure(["another"], "-p elastos-server --lib"), suffix)
            self.assertEqual(self.result.returncode, 101)
            self.assertEqual(len(self.calls), 1)

    def test_name_and_target_syntax(self):
        for name in ("", "?", "#", ".", "..", "a::", "::1", "x/y", "a b", 'a:"key"', "🙂"):
            self.invoke(failure([name]) + footer())
            self.assertEqual(self.result.returncode, 101)
            self.assertEqual(len(self.calls), 1)
        for target in ("-p wallet --test ../a", "-p wallet --bin --help", "-p wallet --doc", "-p -x --lib"):
            self.invoke(failure(target=target) + footer(target))
            self.assertEqual(self.result.returncode, 101)
            self.assertEqual(len(self.calls), 1)

    def test_behaviour_preserves_non_cargo_failure(self):
        job = WORKFLOW.split("\n  test-behaviour:\n")[1].split("\n  cargo-audit:")[0]
        line, = [s for s in job.splitlines() if s.endswith(" ./scripts/test-behaviour.sh")]
        args = shlex.split(line.split("run: ")[1])
        self.assertEqual(args[:3], ["python3", "-I", "scripts/ci-rerun-failed-tests.py"])
        args[2] = str(ROOT / args[2])
        stub = self.root / args[3]
        stub.parent.mkdir()
        stub.write_text("#!/bin/bash\ncat output\nexit 101\n")
        stub.chmod(0o755)
        (self.root / "output").write_text(failure())
        result = subprocess.run(args, cwd=self.root, env=self.env, capture_output=True, timeout=15)
        self.assertEqual(result.returncode, 101)
        self.assertFalse((self.root / "calls").exists())

    def test_real_cargo(self):
        # Two packages make Cargo include -p in its selectors, as in CI.
        (self.root / "cargo").unlink()
        (self.root / "Cargo.toml").write_text('[workspace]\nmembers=["first","other"]\nresolver="2"\n')
        for package in ("first", "other"):
            src = self.root / package / "src"
            src.mkdir(parents=True)
            (src.parent / "Cargo.toml").write_text(f'[package]\nname="{package}"\nversion="0.1.0"\nedition="2021"\n')
            (src / "lib.rs").write_text("""
#[test] fn once() { std::fs::OpenOptions::new().write(true).create_new(true).open("ran").unwrap(); }
""")
        (self.root / "first/src/lib.rs").write_text("""
#[test] fn once() {
    if !std::path::Path::new("ran").exists() {
        std::fs::write("ran", "").unwrap();
        panic!("first attempt");
    }
}
#[test] fn sibling() { std::fs::OpenOptions::new().write(true).create_new(true).open("sibling").unwrap(); }
""")
        self.invoke("")
        self.assertEqual(self.result.returncode, 0, self.result.stdout)
        self.assertEqual(self.report.read_text(), "FLAKY: first once\n")
        self.assertIn("test once ... FAILED", self.result.stdout)
        self.assertIn("1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out", self.result.stdout)


if __name__ == "__main__":
    unittest.main()
