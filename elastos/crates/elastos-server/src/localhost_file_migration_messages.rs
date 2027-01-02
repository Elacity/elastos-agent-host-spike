use super::MIGRATION_ROOT;
use std::path::{Path, PathBuf};

#[cfg(unix)]
pub(super) fn relative_os_path(path: &Path) -> PathBuf {
    MIGRATION_ROOT.with(|root| {
        let root = root.borrow();
        if path == root.as_path() {
            PathBuf::from(root.file_name().unwrap_or(path.as_os_str()))
        } else {
            path.strip_prefix(root.as_path())
                .unwrap_or(path)
                .to_path_buf()
        }
    })
}

#[cfg(unix)]
fn display_os(os: &std::ffi::OsStr) -> String {
    use std::os::unix::ffi::OsStrExt;
    if let Some(text) = os.to_str() {
        return text.to_string();
    }
    let mut out = String::new();
    for byte in os.as_bytes() {
        if byte.is_ascii_graphic() || *byte == b' ' {
            out.push(char::from(*byte));
        } else {
            out.push_str(&format!("\\x{byte:02x}"));
        }
    }
    out
}

#[cfg(unix)]
pub(super) fn relative_path(path: &Path) -> String {
    relative_os_path(path)
        .components()
        .map(|component| display_os(component.as_os_str()))
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(unix)]
pub(super) fn localhost_refused(path: &Path, why: &str) -> anyhow::Error {
    let rel = relative_path(path);
    if why == "forged" {
        return anyhow::anyhow!(
            say!("cli.rel_is_not_the_migration_record_delete_rel"),
            rel = rel
        );
    }
    if why == "cannot be sealed" {
        return anyhow::anyhow!(
            say!("cli.rel_cannot_be_sealed_remove_it_then_restart"),
            rel = rel
        );
    }
    if why == "mismatch" {
        return anyhow::anyhow!(
            say!("cli.rel_does_not_match_this_home_restored_or"),
            rel = rel
        );
    }
    if why == "escapes" {
        return anyhow::anyhow!(
            say!("cli.rel_names_a_path_outside_the_home_folder_move"),
            rel = rel
        );
    }
    let (cause, remedy) = if why.contains("directory link") {
        (
            "a directory link",
            say!("cli.replace_the_link_with_a_directory_then"),
        )
    } else if why.contains("changed") {
        (
            "changed while read",
            say!("cli.leave_it_unchanged_then_restart"),
        )
    } else if why.contains("marker link") {
        ("linked", say!("cli.remove_the_link_then_restart"))
    } else if why.contains("decrypt") {
        return anyhow::anyhow!(
            say!("cli.rel_does_not_decrypt_restore_identity_device"),
            rel = rel
        );
    } else if why.contains("socket") {
        ("a socket", say!("cli.remove_the_socket_then_restart"))
    } else if why.contains("not a directory") {
        (
            "not a directory",
            say!("cli.replace_it_with_a_directory_then_restart"),
        )
    } else if why.contains("pipe") {
        ("a pipe", say!("cli.remove_the_pipe_then_restart"))
    } else if why.contains("locked") {
        ("locked", say!("cli.stop_the_other_home_then_restart"))
    } else if why.contains("not a file") {
        ("not a file", say!("cli.remove_the_directory_then_restart"))
    } else if why.contains("not a regular") {
        (
            "not a regular file",
            say!("cli.replace_it_with_a_regular_file_then_restart"),
        )
    } else if why.contains("cut off") {
        (
            "cut off or damaged",
            say!("cli.move_it_out_of_the_folder_then_restart"),
        )
    } else if why.contains("another path") {
        (
            "linked from another path",
            say!("cli.remove_the_other_names_for_this_file_or_copy"),
        )
    } else if why.contains("link") {
        (
            "linked",
            say!("cli.replace_the_link_with_a_regular_file_then"),
        )
    } else {
        ("not readable", say!("cli.make_it_readable_then_restart"))
    };
    anyhow::anyhow!("{rel} is {cause}. {remedy}")
}

#[cfg(unix)]
pub(super) fn localhost_write_refused(path: &Path, io_text: &str) -> anyhow::Error {
    let rel = relative_path(path);
    anyhow::anyhow!(
        say!("cli.rel_could_not_be_written_io_text_free_space"),
        rel = rel,
        io_text = io_text
    )
}

#[cfg(unix)]
pub(super) fn localhost_volume_refused(path: &Path) -> anyhow::Error {
    let rel = relative_path(path);
    anyhow::anyhow!(
        say!("cli.rel_could_not_be_written_it_and_identity"),
        rel = rel
    )
}
