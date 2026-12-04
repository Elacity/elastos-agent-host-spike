//! Shared installed release and trusted-source input admission.
use super::release_admission::admit_pair;
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    fs,
    io::Read,
    path::{Component, Path},
};

/// The installed-release readers share no-follow, owner and hard-link admission.
pub fn open_signed_input(path: &Path, private: bool) -> Result<fs::File> {
    open_input(path, private, 0o7022)
}

fn open_input(path: &Path, private: bool, refused: u32) -> Result<fs::File> {
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .with_context(|| format!("VM helper signed input {} is unavailable", path.display()))?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.nlink() == 1
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & refused == 0
            && (!private || metadata.mode() & 0o7777 == 0o600),
        "Installed signed input has unsafe ownership or permissions"
    );
    Ok(file)
}

pub(super) fn read_json_bytes(path: &Path) -> Result<Vec<u8>> {
    let file = open_signed_input(path, false)?;
    let mut bytes = Vec::new();
    file.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 4 * 1024 * 1024,
        "VM helper signed input is too large"
    );
    Ok(bytes)
}

/// Admit the data root and every release ancestor with one ownership rule.
pub fn check_directory_mode(path: &Path, mask: u32, private: bool) -> Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & mask == 0
            && (!private || meta.mode() & 0o7777 == 0o700),
        "Installed release directory has unsafe ownership or permissions"
    );
    Ok(())
}

pub fn check_parents(data: &Path, root: &Path, private: bool) -> Result<()> {
    check_directory_mode(data, 0o7002, false)?;
    let mut parent = data.to_path_buf();
    for part in root.strip_prefix(data)?.components() {
        ensure!(
            matches!(part, Component::Normal(_)),
            "Invalid installed release directory"
        );
        parent.push(part);
        check_directory_mode(&parent, 0o7022, private)?;
    }
    Ok(())
}

/// Update scratch belongs to the writer; only release files select a consumed pair.
pub fn consumed_present(data: &Path, allow_update_scratch: bool) -> Result<bool> {
    let root = data.join("installation");
    match fs::symlink_metadata(&root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
        Ok(_) => check_directory_mode(&root, 0o7022, true)?,
    }
    let mut count = 0;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if allow_update_scratch
            && (name == ".elastos.update-stage" || name == ".elastos.update-rollback")
        {
            check_directory_mode(&entry.path(), 0o7022, true)?;
        } else {
            ensure!(
                name == "release.json" || name == "release-head.json",
                "Installed release directory contains unexpected state"
            );
            count += 1;
        }
    }
    Ok(count > 0)
}

/// Legacy sources may omit schema and retain owner-group write from umask 002.
/// The owner, no-follow, single-link and byte-bound checks still apply.
pub fn read_sources(data: &Path) -> Result<Value> {
    let file = open_input(&data.join("sources.json"), false, 0o7002)?;
    let mut bytes = Vec::new();
    file.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 4 * 1024 * 1024,
        "Trusted sources metadata is too large"
    );
    let mut sources: Value = serde_json::from_slice(&bytes)?;
    ensure!(sources.is_object(), "Trusted sources metadata is invalid");
    if sources.get("schema").is_none() || sources["schema"] == "" {
        sources["schema"] = Value::String("elastos.trusted-sources/v1".into());
    }
    ensure!(
        sources["schema"] == "elastos.trusted-sources/v1",
        "Trusted sources metadata is invalid"
    );
    Ok(sources)
}

pub fn read_pair(
    data: &Path,
    head: &Path,
    release: &Path,
    private: bool,
) -> Result<(Vec<u8>, Vec<u8>)> {
    check_parents(
        data,
        head.parent()
            .context("Installed release parent is missing")?,
        private,
    )?;
    ensure!(
        head.parent() == release.parent(),
        "Installed release pair has different parents"
    );
    let read = |path: &Path| -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        open_signed_input(path, private)?
            .take(256 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= 256 * 1024,
            "Installed release metadata is too large"
        );
        Ok(bytes)
    };
    Ok((read(head)?, read(release)?))
}

pub fn read_release(data: &Path, source: &Value) -> Result<Value> {
    let private = consumed_present(data, true)?;
    let root = if private {
        data.join("installation")
    } else {
        elastos_common::localhost::publisher_root_path(data)
    };
    let (head, release) = read_pair(
        data,
        &root.join("release-head.json"),
        &root.join("release.json"),
        private,
    )?;
    admit_pair(source, &head, &release, false)
}
