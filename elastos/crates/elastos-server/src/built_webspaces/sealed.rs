//! A WebSpace as one signed file: the program, its description inside it, and
//! the signature over both.

use anyhow::{anyhow, ensure, Context, Result};
use ed25519_dalek::{Signer as _, SigningKey};
use elastos_compute::providers::check_part;
use elastos_module_record as record;
use elastos_webspace::{about_in, with_section, About, SECTION};

pub(super) const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Sealed {
    pub about: About,
    /// Who signed it. That is the operator.
    pub operator: String,
    pub sha256: String,
    pub wasm: Vec<u8>,
}

impl Sealed {
    /// The operator's step: put the description in and sign the whole.
    pub fn seal(program: &[u8], about: &[u8], key: &SigningKey) -> Result<Vec<u8>> {
        let named = About::read(about).map_err(anyhow::Error::msg)?;
        check_part(program).map_err(|why| anyhow!("this program cannot be a WebSpace: {why}"))?;
        ensure!(
            about_in(program).is_err()
                && record::module_record_sections(program).map_err(|e| anyhow!(e.text()))? == 0,
            "this program is sealed already; give the one that cargo built"
        );
        let whole = with_section(program, SECTION, about);
        let operator = record::encode_ed25519_did_key(key.verifying_key().as_bytes())
            .map_err(|error| anyhow!(error.text()))?;
        let payload = record::canonical_payload_for_module(&named.name, &operator, &whole, &[])
            .map_err(|error| anyhow!(error.text()))?;
        let digest = record::domain_separated_digest(record::DOMAIN, &payload);
        let signature = key.sign(&digest).to_bytes();
        let signed =
            record::canonical_record_for_module(&named.name, &operator, &whole, &[], &signature)
                .map_err(|error| anyhow!(error.text()))?;
        let whole = with_section(&whole, record::SCHEMA, &signed);
        Self::read(whole).map(|sealed| sealed.wasm)
    }

    /// Check everything the file says of itself. Whether the owner wants this
    /// operator is the owner's to say, not decided here.
    pub fn read(wasm: Vec<u8>) -> Result<Self> {
        ensure!(
            wasm.len() as u64 <= MAX_BYTES,
            "a WebSpace is a file of at most 1 MB"
        );
        check_part(&wasm).map_err(|why| anyhow!("this program cannot be a WebSpace: {why}"))?;
        let bad = |error: record::ModuleRecordError| {
            anyhow!("the signature is not good: {}", error.text())
        };
        let (_, signed) = record::split_module_record(&wasm).map_err(bad)?;
        ensure!(
            signed.len() <= record::MAX_RECORD_BYTES,
            "the signature is too large"
        );
        let signed: serde_json::Value =
            serde_json::from_slice(signed).context("the signature cannot be read")?;
        let operator = signed["creator_did"].as_str().unwrap_or_default();
        // Proves that this operator signed exactly this, whoever that is.
        let signed = record::verify_signed_wasm(&wasm, &[], &[operator]).map_err(bad)?;
        let about = about_in(&wasm).map_err(anyhow::Error::msg)?;
        let about = About::read(about).map_err(anyhow::Error::msg)?;
        ensure!(
            signed.name == about.name,
            "the signature is for another name than {}",
            about.name
        );
        Ok(Self {
            about,
            operator: signed.creator_did,
            sha256: hex::encode(record::content_sha256(&wasm)),
            wasm,
        })
    }
}
