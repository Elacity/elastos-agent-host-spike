//! The one shape check for a DID that a Bus call is addressed to.
//!
//! A DID here is `did:`, a method of lowercase ASCII letters or digits, `:`,
//! and a non-empty id of printable ASCII without spaces, at most
//! [`MAX_DID_LEN`] bytes in all. This module checks that shape and nothing
//! else: it accepts any method and any issuer, resolves nothing, and grants
//! no authority. Routing chooses a resolver by [`DidShape::method`] later.

/// The longest DID text accepted, in bytes.
pub const MAX_DID_LEN: usize = 240;

/// A DID text that has the shape, split into its method and its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DidShape<'a> {
    method: &'a str,
    id: &'a str,
}

impl<'a> DidShape<'a> {
    /// The DID method, such as `key` in `did:key:z6Mk...`.
    pub fn method(&self) -> &'a str {
        self.method
    }

    /// Everything after the method and its `:`; it may hold more colons.
    pub fn id(&self) -> &'a str {
        self.id
    }
}

/// Why a text does not have the shape of a DID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DidShapeError {
    TooLong,
    NotDid,
    NoMethod,
    BadMethod,
    NoId,
    BadId,
}

impl std::fmt::Display for DidShapeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLong => write!(f, "the DID is longer than {MAX_DID_LEN} characters"),
            Self::NotDid => f.write_str("the DID does not start with did:"),
            Self::NoMethod => f.write_str("the DID has no method after did:"),
            Self::BadMethod => {
                f.write_str("the DID method may hold only lowercase letters and digits")
            }
            Self::NoId => f.write_str("the DID has no id after its method"),
            Self::BadId => {
                f.write_str("the DID id may hold only printable ASCII characters and no spaces")
            }
        }
    }
}

impl std::error::Error for DidShapeError {}

/// The method and id of `text` if it has the shape of a DID; otherwise the
/// first rule it breaks. The length is checked before any other byte is read.
pub fn parse_did_shape(text: &str) -> Result<DidShape<'_>, DidShapeError> {
    if text.len() > MAX_DID_LEN {
        return Err(DidShapeError::TooLong);
    }
    let rest = text.strip_prefix("did:").ok_or(DidShapeError::NotDid)?;
    let (method, id) = rest.split_once(':').unwrap_or((rest, ""));
    if method.is_empty() {
        return Err(DidShapeError::NoMethod);
    }
    if !method
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    {
        return Err(DidShapeError::BadMethod);
    }
    if id.is_empty() {
        return Err(DidShapeError::NoId);
    }
    // 0x21..=0x7e: refuses space, control bytes, DEL and every non-ASCII byte.
    if !id.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(DidShapeError::BadId);
    }
    Ok(DidShape { method, id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn did_shape_accepts_any_method_and_refuses_missing_method_or_id() {
        let at_limit = format!("did:example:{}", "a".repeat(MAX_DID_LEN - 12));
        assert_eq!(at_limit.len(), MAX_DID_LEN);
        let key = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
        for (text, method, id) in [
            (key, "key", &key[8..]),
            ("did:elastos:iXyzAbc123", "elastos", "iXyzAbc123"),
            (
                "did:web:example.com:user:alice",
                "web",
                "example.com:user:alice",
            ),
            ("did:example:123", "example", "123"),
            ("did:m2:!~", "m2", "!~"),
            (at_limit.as_str(), "example", &at_limit[12..]),
        ] {
            let shape = parse_did_shape(text).unwrap_or_else(|error| panic!("{text:?}: {error}"));
            assert_eq!((shape.method(), shape.id()), (method, id), "{text:?}");
        }

        let over_limit = format!("{at_limit}a");
        let long_garbage = "x".repeat(10_000);
        for (text, refusal) in [
            ("", DidShapeError::NotDid),
            ("key:z6Mk", DidShapeError::NotDid),
            ("DID:key:z6Mk", DidShapeError::NotDid),
            (" did:key:z6Mk", DidShapeError::NotDid),
            ("did:", DidShapeError::NoMethod),
            ("did::z6Mk", DidShapeError::NoMethod),
            ("did:Key:z6Mk", DidShapeError::BadMethod),
            ("did:a-b:z6Mk", DidShapeError::BadMethod),
            ("did:k\u{e9}y:z6Mk", DidShapeError::BadMethod),
            ("did:key", DidShapeError::NoId),
            ("did:key:", DidShapeError::NoId),
            ("did:key:z6Mk ", DidShapeError::BadId),
            ("did:key: z6Mk", DidShapeError::BadId),
            ("did:key:z6 Mk", DidShapeError::BadId),
            ("did:key:z6\tMk", DidShapeError::BadId),
            ("did:key:z6Mk\n", DidShapeError::BadId),
            ("did:key:z6\0Mk", DidShapeError::BadId),
            ("did:key:z6\u{1f}Mk", DidShapeError::BadId),
            ("did:key:z6\u{7f}Mk", DidShapeError::BadId),
            ("did:key:z6\u{e9}Mk", DidShapeError::BadId),
            ("did:key:z6\u{a0}Mk", DidShapeError::BadId),
            (over_limit.as_str(), DidShapeError::TooLong),
            (long_garbage.as_str(), DidShapeError::TooLong),
        ] {
            assert_eq!(parse_did_shape(text), Err(refusal), "{text:?}");
        }
        assert_eq!(
            DidShapeError::TooLong.to_string(),
            "the DID is longer than 240 characters"
        );
        assert!(DidShapeError::BadId.to_string().contains("no spaces"));
    }
}
