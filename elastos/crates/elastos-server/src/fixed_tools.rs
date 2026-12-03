//! OS-owned tools resolve only through the caller's fixed absolute locations.
use std::process::Command;

/// Try fixed locations in order. If all are absent, spawning the first path
/// reports the OS error. An existing tool's execution error stays with that tool.
pub fn command(candidates: &[&str]) -> Command {
    assert!(!candidates.is_empty());
    assert!(candidates.iter().all(|path| path.starts_with('/')));
    let path = candidates
        .iter()
        .find(|path| std::path::Path::new(path).is_file())
        .unwrap_or(&candidates[0]);
    Command::new(path)
}

#[cfg(all(test, unix))]
mod tests {
    use super::command;

    #[test]
    fn falls_back_only_to_fixed_locations() {
        let temp = tempfile::tempdir().unwrap();
        let absent = temp.path().join("absent-system-tool");
        let absent = absent.to_str().unwrap();
        let mut tool = command(&[absent, "/bin/sh"]);
        assert_eq!(tool.get_program(), "/bin/sh");
        assert!(tool.args(["-c", "exit 0"]).status().unwrap().success());
        let error = command(&[absent]).status().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    #[should_panic]
    fn refuses_path_search_names() {
        command(&["sh"]);
    }
}
