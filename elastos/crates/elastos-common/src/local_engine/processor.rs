//! Which processor libraries of the local engine this computer can run.

/// Whether the engine may get `library`. Its bundle has one library for each kind of
/// processor (`libggml-cpu-<kind>.so`), and it takes the best that the processor knows.
/// It does not ask whether the system lets programs use those instructions. Some virtual
/// computers do not, and Linux without the repair of a faulty processor does not either:
/// there the engine would end at its first calculation. So it sees only what runs here,
/// at the least the two libraries without wide registers.
pub fn runs_here(library: &str) -> bool {
    #[cfg(target_arch = "x86_64")]
    let (wide, widest) = (
        std::arch::is_x86_feature_detected!("avx"),
        std::arch::is_x86_feature_detected!("avx512f"),
    );
    #[cfg(not(target_arch = "x86_64"))]
    let (wide, widest) = (true, true);
    #[cfg(any(test, feature = "test-hooks"))]
    let (wide, widest) = PRETENDED.get().unwrap_or((wide, widest));
    runs_with(library, wide, widest)
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    /// What this test's system allows: AVX, and AVX-512.
    pub static PRETENDED: std::cell::Cell<Option<(bool, bool)>> = const { std::cell::Cell::new(None) };
}

fn runs_with(library: &str, wide: bool, widest: bool) -> bool {
    let kind = library
        .strip_prefix("libggml-cpu-")
        .and_then(|name| name.strip_suffix(".so"));
    match kind {
        None | Some("x64" | "sse42") => true,
        Some("sandybridge" | "ivybridge" | "piledriver" | "haswell" | "alderlake") => wide,
        Some(_) => widest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list of the build. A library that it adds needs its place here first.
    fn kinds() -> Vec<String> {
        let list = include_str!("../../../../../scripts/verify-linux-engine.py");
        let list = list.split_once("PROCESSORS = {\"amd64\": {").unwrap().1;
        let list = list.split_once('}').unwrap().0;
        let names = list.split(',').map(|name| name.trim().trim_matches('"'));
        names.map(String::from).collect()
    }

    #[test]
    fn the_engine_sees_only_libraries_that_the_system_lets_run() {
        let kinds = kinds();
        assert_eq!(kinds.len(), 14, "{kinds:?}");
        let seen = |wide, widest| -> Vec<_> {
            let runs = |kind: &&String| {
                let library = format!("libggml-cpu-{kind}.so");
                runs_with(&library, wide, widest)
            };
            kinds.iter().filter(runs).map(String::as_str).collect()
        };
        // Every computer keeps a library, or it has no local AI at all.
        assert_eq!(seen(false, false), ["x64", "sse42"]);
        let wide = "x64 sse42 sandybridge ivybridge piledriver haswell alderlake";
        assert_eq!(seen(true, false).join(" "), wide);
        assert_eq!(seen(true, true), kinds);
        // A library of a later engine: only where every register may be used.
        assert!(!runs_with("libggml-cpu-zen9.so", true, false));
        // The other libraries of the bundle, and the one library of an engine without kinds.
        for library in ["libggml-base.so.0", "libllama.so", "libggml-cpu.so.0"] {
            assert!(runs_with(library, false, false), "{library}");
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn what_runs_here_is_what_the_system_says() {
        let says = std::fs::read_to_string("/proc/cpuinfo").unwrap();
        let says = |word: &str| says.split_whitespace().any(|flag| flag == word);
        assert_eq!(runs_here("libggml-cpu-haswell.so"), says("avx"));
        assert_eq!(runs_here("libggml-cpu-zen4.so"), says("avx512f"));
    }
}
