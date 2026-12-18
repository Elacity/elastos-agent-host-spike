//! Calls a capsule may make. The host performs each one.

use std::future::Future;

use crate::ui::Document;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grant {
    pub id: String,
    pub resource: String,
    pub actions: Vec<String>,
    pub expires_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeInfo {
    pub abi: String,
    pub runtime_version: String,
    pub capsule_cid: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IdentityContext {
    pub principal: Option<String>,
    pub capsule: String,
    pub session: String,
    pub device: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    Invalid(String),
    Denied(String),
}

/// `localhost://` or `elastos://`, one root, and segments under that root.
pub fn check_rooted_uri(uri: &str) -> Result<(), &'static str> {
    let Some((scheme, rest)) = uri.split_once("://") else {
        return Err("a resource uri names one root");
    };
    if !matches!(scheme, "localhost" | "elastos") || rest.contains("://") {
        return Err("a resource uri names one root");
    }
    let mut segments = rest.split('/');
    if !segment_ok(segments.next().unwrap_or("")) {
        return Err("a resource uri names one root");
    }
    if segments.any(|segment| !segment_ok(segment)) {
        return Err("a resource uri stays under its root");
    }
    Ok(())
}

fn segment_ok(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.chars().any(|ch| {
            // Ordinary ElastOS paths use space and ':' (DID segments). Reject
            // control and every other whitespace (tab, newline, …).
            (ch.is_whitespace() && ch != ' ')
                || ch.is_control()
                || matches!(ch, '\\' | '?' | '#' | '%')
        })
}

/// UTF-8 text under the shared control and length rules.
pub fn check_utf8_text(bytes: &[u8]) -> Result<&str, String> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| "the bytes are not utf-8 text".to_string())?;
    if let Some(why) = elastos_frame_rules::control_refusal(text) {
        return Err(why.to_string());
    }
    let max = elastos_frame_rules::MAX_TEXT_BYTES;
    if text.len() > max {
        return Err(format!("a text has at most {max} bytes"));
    }
    Ok(text)
}

pub trait Bus {
    fn request_grant<'a>(
        &'a mut self,
        resource: &'a str,
        actions: &'a [&'a str],
        reason: &'a str,
    ) -> impl Future<Output = Result<Grant, HostError>> + 'a;

    fn read_bytes<'a>(
        &'a mut self,
        grant: &'a str,
        max_bytes: usize,
    ) -> impl Future<Output = Result<Vec<u8>, HostError>> + 'a;

    fn present<'a>(
        &'a mut self,
        document: &'a Document,
    ) -> impl Future<Output = Result<(), HostError>> + 'a;

    fn now_ms(&self) -> u64;
    fn random_fill(&mut self, len: u32) -> Vec<u8>;
    fn runtime_info(&self) -> RuntimeInfo;
    fn identity_context(&self) -> IdentityContext;
}
