//! Test-only source inventory shared with the stand-in lab.
use std::path::{Path, PathBuf};
#[path = "../../../../lab/third-party-standin/tests/common/scan.rs"]
pub mod scan;
pub use scan::scheme_mutation_sites;
pub fn join(parts: &[&str]) -> String {
    parts.concat()
}
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|path| path.join("elastos/crates").is_dir())
        .unwrap()
        .to_path_buf()
}
pub fn server_file(relative: &str) -> String {
    std::fs::read_to_string(repo_root().join(relative)).unwrap()
}
pub fn walk_text_files(root: &Path) -> Vec<(PathBuf, String)> {
    let mut found = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        if matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some("target" | "target-build" | ".git")
        ) {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            stack.extend(
                std::fs::read_dir(path)
                    .unwrap()
                    .map(|item| item.unwrap().path()),
            );
        } else if let Ok(text) = std::fs::read_to_string(&path) {
            found.push((path, text));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}
