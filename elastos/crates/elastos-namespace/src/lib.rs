//! ElastOS Namespace
//!
//! Content-addressed storage resolution and namespace (path → CID) mapping.
//!
//! This crate is transport-agnostic — content fetching is injected via the
//! `ContentFetcher` trait. Audit logging is injected via the `AuditSink` trait.

mod namespace;
mod resolver;
mod store;

pub use namespace::{ContentId, Namespace, NamespaceEntry, NamespaceError};
pub use resolver::{
    AuditSink, ContentFetcher, ContentResolver, ContentUri, FetchError, FetchResult, FetchSource,
    NullAuditSink, NullFetcher, ResolverConfig,
};
pub use store::*;

/// Verify one raw or UnixFS file block against its SHA-256 CID, including CIDv0.
/// Metadata publishers use both encodings; multi-block content needs a DAG walk.
pub fn verify_single_block_cid(cid_text: &str, bytes: &[u8]) -> Result<(), String> {
    use sha2::{Digest as _, Sha256};
    let cid = cid::Cid::try_from(cid_text)
        .map_err(|err| format!("Invalid release metadata CID {cid_text}: {err}"))?;
    if cid.hash().code() != 0x12 || cid.hash().digest().len() != 32 {
        return Err(format!("Unsupported release metadata CID hash: {cid_text}"));
    }
    let encoded = match cid.codec() {
        0x55 => bytes.to_vec(),
        0x70 => {
            if bytes.is_empty() || bytes.len() > 256 * 1024 {
                return Err(
                    "Release metadata is outside the supported single-block UnixFS size".into(),
                );
            }
            let mut unixfs = vec![0x08, 0x02, 0x12];
            append_varint(&mut unixfs, bytes.len());
            unixfs.extend_from_slice(bytes);
            unixfs.push(0x18);
            append_varint(&mut unixfs, bytes.len());
            let mut node = vec![0x0a];
            append_varint(&mut node, unixfs.len());
            node.extend_from_slice(&unixfs);
            node
        }
        codec => {
            return Err(format!(
                "Unsupported release metadata CID codec {codec}: {cid_text}"
            ))
        }
    };
    if Sha256::digest(encoded).as_slice() != cid.hash().digest() {
        return Err(format!(
            "Release metadata bytes do not match requested CID {cid_text}"
        ));
    }
    Ok(())
}

fn append_varint(target: &mut Vec<u8>, mut value: usize) {
    while value >= 0x80 {
        target.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    target.push(value as u8);
}
