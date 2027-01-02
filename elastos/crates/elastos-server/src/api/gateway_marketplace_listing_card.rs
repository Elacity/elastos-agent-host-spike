use super::*;

/// Advisory, from the shared document only (D8, R12).
pub(super) fn market_listing_readability(metadata: &serde_json::Value) -> &'static str {
    if !metadata.is_object() {
        return "unverified";
    }
    let mut elastos_scheme = false;
    for entry in metadata
        .pointer("/asset/protections")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let scheme = entry
            .get("protectionType")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if PROTECTION.registry().is_listed_scheme(scheme)
            && ELASTOS_PROTECTION_IDENTITIES
                .iter()
                .all(|field| is_canonical_base64(entry.get(*field)))
        {
            return "verified";
        }
        elastos_scheme |= scheme.starts_with(ELASTOS_PROTECTION_SCHEME_PREFIX);
    }
    let media = metadata.pointer("/media/protectionType");
    let media_schemes: Vec<&str> = match media {
        Some(serde_json::Value::Array(values)) => {
            values.iter().filter_map(|v| v.as_str()).collect()
        }
        Some(serde_json::Value::String(value)) => vec![value.as_str()],
        _ => Vec::new(),
    };
    elastos_scheme |= media_schemes
        .iter()
        .any(|scheme| scheme.starts_with(ELASTOS_PROTECTION_SCHEME_PREFIX));
    if elastos_scheme {
        "unverified"
    } else {
        "foreign"
    }
}

fn is_canonical_base64(value: Option<&serde_json::Value>) -> bool {
    use base64::Engine as _;
    let Some(text) = value.and_then(serde_json::Value::as_str) else {
        return false;
    };
    !text.is_empty()
        && base64::engine::general_purpose::STANDARD
            .decode(text)
            .is_ok_and(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes) == text)
}

/// Text from the shared document, bounded by the same bound as
/// `bounded_directory_text` bounds index text. Control characters become
/// spaces: a description with lines is still one line of text on a card, and
/// the page refuses them.
pub(super) fn market_listing_text(value: Option<&serde_json::Value>) -> String {
    bounded_market_text(
        value
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim(),
    )
}

fn bounded_market_text(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(MARKET_DIRECTORY_MAX_TEXT_CHARS)
        .collect()
}

/// `properties.category`, else `media.contentType`, lowercased BEFORE it is
/// bounded (Q-M1): lowercasing can lengthen text, and a category cut first
/// could come out longer than the bound the page holds it to.
pub(super) fn market_listing_category(metadata: &serde_json::Value) -> String {
    let category = metadata
        .pointer("/properties/category")
        .or_else(|| metadata.pointer("/media/contentType"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    bounded_market_text(&category)
}

/// `ipfs://<cid>` or a bare CID. Anything else -- a URL, a path inside a
/// folder, an empty string -- is no cover, never a guess.
pub(super) fn market_listing_cover_cid(value: Option<&serde_json::Value>) -> Option<String> {
    let text = value.and_then(serde_json::Value::as_str)?.trim();
    let cid = text.strip_prefix("ipfs://").unwrap_or(text);
    is_market_folder_cid(cid).then(|| cid.to_string())
}
