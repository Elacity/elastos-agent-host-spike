//! Windows keeps no Recovery Kit archives in Home: the private folder needs the
//! file rights of Unix. Nothing is there to list or remove, and every use of a
//! reference to one is refused.
use serde_json::Value;
use std::path::Path;

pub(crate) struct SavedLocalArchive {
    pub(crate) folder: &'static str,
    pub(crate) sha256: String,
    pub(crate) filename: String,
    pub(crate) bytes: u64,
    pub(crate) kind: String,
    pub(crate) encrypted: bool,
    pub(crate) has_profile: bool,
}

/// No permit exists here.
pub(crate) enum TransferPermit {}

impl TransferPermit {
    pub(crate) fn file_budget(&self) -> usize {
        match *self {}
    }
}

/// Whatever follows `elastos recovery-kit` gets the same answer here.
#[derive(clap::Subcommand)]
pub enum Command {
    #[command(external_subcommand)]
    Any(Vec<String>),
}

fn refused() -> anyhow::Error {
    anyhow::anyhow!("Home keeps no Recovery Kit archives on Windows")
}

pub fn run(_command: Command, _data_dir: &Path) -> anyhow::Result<()> {
    Err(refused())
}

pub(crate) fn is_reference(value: &Value) -> bool {
    value["schema"].as_str() == Some("elastos.full-recovery-bundle.local-reference/v1")
}

pub(crate) fn export_available(_data_dir: &Path) -> bool {
    false
}

pub(crate) fn begin_export(_data_dir: &Path) -> anyhow::Result<TransferPermit> {
    Err(refused())
}

pub(crate) fn open_reference(
    _data_dir: &Path,
    _value: &Value,
) -> anyhow::Result<(Value, TransferPermit)> {
    Err(refused())
}

pub(crate) fn save_export(
    _data_dir: &Path,
    _doc: &Value,
    permit: &TransferPermit,
) -> anyhow::Result<Value> {
    match *permit {}
}

pub(crate) fn validate_archive_sha256(_sha256: &str) -> anyhow::Result<[u8; 32]> {
    Err(refused())
}

pub(crate) fn list_saved_archives(
    _data_dir: &Path,
    _owner_filter: Option<(&str, &str)>,
) -> anyhow::Result<Vec<SavedLocalArchive>> {
    Ok(Vec::new())
}

pub(crate) fn remove_saved_archive(
    _data_dir: &Path,
    _sha256: &str,
    _expected_owner: Option<(&str, &str)>,
) -> anyhow::Result<bool> {
    Err(refused())
}

pub(crate) fn remove_all_saved_archives(
    _data_dir: &Path,
    _expected_owner: Option<(&str, &str)>,
) -> anyhow::Result<usize> {
    Ok(0)
}
