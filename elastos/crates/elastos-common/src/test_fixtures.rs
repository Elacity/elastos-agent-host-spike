//! Fixtures shared by tests in several workspaces (feature `test-fixtures`).

use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Runs a program and gives what it said, as `Command::output` does. A program
/// that has not ended after `limit` is stopped and collected, and the answer is
/// `TimedOut`.
pub fn output_within(command: &mut Command, limit: Duration) -> std::io::Result<Output> {
    let end = Instant::now() + limit;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    crate::test_process::finish_until(&mut child, None, end, || {
        std::io::ErrorKind::TimedOut.into()
    })
}

/// For a test that changes its whole process, or needs one without other tests.
/// `test` is the name of the calling test and `module` its `module_path!()`.
/// The first call runs that one test again in a process of its own, checks that
/// it passed there and gives false. In that process the answer is true.
pub fn alone(module: &str, test: &str) -> bool {
    const ALONE: &str = "ELASTOS_TEST_ALONE";
    let name = match module.split_once("::") {
        Some((_, module)) => format!("{module}::{test}"),
        None => test.to_string(),
    };
    if std::env::var(ALONE).is_ok_and(|alone| alone == name) {
        return true;
    }
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", &name]).env(ALONE, &name);
    let ran = output_within(&mut command, Duration::from_secs(60))
        .unwrap_or_else(|error| panic!("{name} in a process of its own: {error}"));
    let said = String::from_utf8_lossy(&ran.stdout);
    assert!(
        ran.status.success() && said.contains("1 passed"),
        "{said}{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    false
}

/// File paths whose characters URL, query, filesystem or Unicode handling could
/// change on the way to the content store: reserved URL characters, names that
/// read as a query, case variants, NFC and NFD forms, and names built from
/// those pieces with a fixed seed. Every path is a valid relative content path
/// without `.` or `..` segments, and no two are equal.
pub fn literal_content_paths() -> Vec<String> {
    let mut paths: Vec<String> = [
        "a&offset=1",
        "file&offset=1&length=2",
        "q?x=1",
        "hash#frag",
        "100%",
        "pct%41",
        "a=b",
        "plus+sign",
        "semi;colon",
        "space name",
        " lead and trail ",
        "it's",
        "quote\"d",
        "caf\u{e9}",
        "cafe\u{301}",
        "Case.txt",
        "case.txt",
        "CASE.TXT",
        "\u{65e5}\u{672c}.md",
        "dir/sub file&x=1",
        "dir/Sub File",
        "tab\tname",
    ]
    .iter()
    .map(|path| path.to_string())
    .collect();
    let pieces = [
        "%", "&", "?", "#", "=", "+", ";", " ", "'", "\"", "a", "B", "\u{e9}", "e\u{301}", "%2F",
        "%20", "x",
    ];
    let mut state: u64 = 0x5eed_c1d5_0000_0001;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    while paths.len() < 64 {
        let segments: Vec<String> = (0..1 + next() % 3)
            .map(|_| {
                (0..1 + next() % 6)
                    .map(|_| pieces[(next() % pieces.len() as u64) as usize])
                    .collect()
            })
            .collect();
        let path = segments.join("/");
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_program_says_all_it_has_to_say_or_is_stopped_in_time() {
        let mut talks = Command::new("sh");
        talks.args(["-c", "head -c 300000 /dev/zero; echo no >&2; exit 3"]);
        let ran = output_within(&mut talks, Duration::from_secs(20)).unwrap();
        assert_eq!(ran.status.code(), Some(3));
        assert_eq!((ran.stdout.len(), &ran.stderr[..]), (300_000, &b"no\n"[..]));

        for stands_still in ["exec sleep 30", "sleep 30 & exit 0"] {
            let begun = Instant::now();
            let mut command = Command::new("sh");
            command.args(["-c", stands_still]);
            let error = output_within(&mut command, Duration::from_millis(300)).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::TimedOut, "{stands_still}");
            assert!(begun.elapsed() < Duration::from_secs(20), "{stands_still}");
        }
    }

    #[test]
    fn a_test_runs_in_a_process_of_its_own() {
        let there = std::env::var_os("ELASTOS_TEST_ALONE").is_some();
        let answer = alone(module_path!(), "a_test_runs_in_a_process_of_its_own");
        assert_eq!(answer, there);
        if there {
            return;
        }
        let unknown = std::panic::catch_unwind(|| alone(module_path!(), "no_such_test"));
        assert!(unknown.is_err(), "a test that did not run passed");
    }
}
