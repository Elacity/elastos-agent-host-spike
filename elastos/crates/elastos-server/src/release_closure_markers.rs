use super::{ArtifactFiles, MarkerReceipts, MARKER_MAX_BYTES};
use std::path::Path;

pub(super) fn marker_name(relative: &str) -> bool {
    matches!(
        relative,
        ".elastos-cid" | ".elastos-artifact-sha256" | ".elastos-executable-sha256"
    )
}

pub(super) fn read_bounded_marker(
    path: &Path,
    metadata: &std::fs::Metadata,
    relative: &str,
) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    anyhow::ensure!(
        metadata.is_file(),
        "artifact marker is not a regular file: {relative}"
    );
    anyhow::ensure!(
        metadata.len() <= MARKER_MAX_BYTES,
        "artifact marker exceeds its bound: {relative}"
    );
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "artifact marker is not a regular file: {relative}"
    );
    let mut bytes = Vec::new();
    file.take(MARKER_MAX_BYTES + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 == metadata.len(),
        "artifact marker changed during verification: {relative}"
    );
    Ok(bytes)
}

fn require_marker(
    found: &std::collections::BTreeMap<String, Vec<u8>>,
    name: &str,
    expected: &str,
) -> anyhow::Result<()> {
    if expected.is_empty() {
        return Ok(());
    }
    let Some(bytes) = found.get(name) else {
        anyhow::bail!("artifact marker {name} is missing");
    };
    anyhow::ensure!(
        bytes.as_slice() == format!("{expected}\n").as_bytes(),
        "artifact marker {name} differs from the signed record"
    );
    Ok(())
}

pub(super) fn check_markers(
    found: &std::collections::BTreeMap<String, Vec<u8>>,
    receipts: &MarkerReceipts,
    files: &ArtifactFiles,
) -> anyhow::Result<()> {
    // A receipt the record hashes and that is absent is not the signed folder.
    // Repair treats that as a byte difference and writes the receipt again.
    require_marker(found, ".elastos-cid", &receipts.cid)?;
    require_marker(found, ".elastos-artifact-sha256", &receipts.sha256)?;
    if let Some(bytes) = found.get(".elastos-executable-sha256") {
        let hex_digit = |byte: u8| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase();
        anyhow::ensure!(
            bytes.len() == 65 && bytes[64] == b'\n' && bytes[..64].iter().copied().all(hex_digit),
            "artifact marker .elastos-executable-sha256 is not a sha256 receipt"
        );
        let text = std::str::from_utf8(&bytes[..64]).unwrap_or("");
        anyhow::ensure!(
            files
                .values()
                .any(|&(len, digest)| len != u64::MAX && hex::encode(digest) == text),
            "artifact marker .elastos-executable-sha256 does not name an installed file"
        );
    }
    Ok(())
}
