//! Worker-frame screening before a JSON value is built.

use std::collections::HashSet;

#[derive(Debug)]
pub enum ScanError {
    Json(String),
    Unknown(String),
    Duplicate(String),
    Depth(String),
}
impl From<&str> for ScanError {
    fn from(text: &str) -> Self {
        Self::Json(text.to_string())
    }
}
impl From<String> for ScanError {
    fn from(text: String) -> Self {
        Self::Json(text)
    }
}
impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(text) | Self::Depth(text) => f.write_str(text),
            Self::Unknown(key) => write!(f, "unknown key {key:?}"),
            Self::Duplicate(key) => write!(f, "duplicate key {key:?}"),
        }
    }
}
/// Depth, duplicate keys, and unknown keys, before a JSON value is built.
/// `allow` refuses a key that is not part of that document.
pub fn reject_closed_json(
    bytes: &[u8],
    max_depth: usize,
    allow: fn(&str) -> bool,
) -> Result<(), ScanError> {
    reject_json(bytes, max_depth, Some(allow))
}

fn reject_json(
    bytes: &[u8],
    max_depth: usize,
    allow: Option<fn(&str) -> bool>,
) -> Result<(), ScanError> {
    let mut i = 0;
    scan_value(bytes, &mut i, 1, max_depth, allow)?;
    skip_ws(bytes, &mut i);
    if i != bytes.len() {
        return Err(ScanError::Json("document is not JSON".to_string()));
    }
    Ok(())
}

/// Keys of one flat object, and the text of each string value. Nested values
/// are refused. The caller has already applied its depth and key rules.
pub fn root_string_fields(
    bytes: &[u8],
    max_depth: usize,
) -> Result<Vec<(String, Option<String>)>, ScanError> {
    root_fields_with(bytes, max_depth, |_| true, |_| false)
}

/// Root fields with explicitly named nested payloads; all others stay scalar.
pub fn root_fields_with(
    bytes: &[u8],
    max_depth: usize,
    allowed: fn(&str) -> bool,
    nested: fn(&str) -> bool,
) -> Result<Vec<(String, Option<String>)>, ScanError> {
    let mut i = 0;
    skip_ws(bytes, &mut i);
    if bytes.get(i) != Some(&b'{') {
        return Err(ScanError::Json("document is not JSON".to_string()));
    }
    i += 1;
    let mut fields = Vec::new();
    loop {
        skip_ws(bytes, &mut i);
        if bytes.get(i) == Some(&b'}') {
            i += 1;
            break;
        }
        if !fields.is_empty() {
            if bytes.get(i) != Some(&b',') {
                return Err(ScanError::Json("document is not JSON".to_string()));
            }
            i += 1;
            skip_ws(bytes, &mut i);
        }
        let key = scan_string(bytes, &mut i)?;
        if !allowed(&key) {
            return Err(ScanError::Unknown(key));
        }
        skip_ws(bytes, &mut i);
        if bytes.get(i) != Some(&b':') {
            return Err(ScanError::Json("document is not JSON".to_string()));
        }
        i += 1;
        skip_ws(bytes, &mut i);
        let text = if bytes.get(i) == Some(&b'"') {
            Some(scan_string(bytes, &mut i)?)
        } else if matches!(bytes.get(i), Some(b'{') | Some(b'[')) && !nested(&key) {
            return Err(ScanError::Json("nested value".to_string()));
        } else {
            scan_value(bytes, &mut i, 2, max_depth, None)?;
            None
        };
        fields.push((key, text));
    }
    skip_ws(bytes, &mut i);
    if i != bytes.len() {
        return Err(ScanError::Json("document is not JSON".to_string()));
    }
    Ok(fields)
}

fn skip_ws(bytes: &[u8], i: &mut usize) {
    while bytes.get(*i).is_some_and(|byte| byte.is_ascii_whitespace()) {
        *i += 1;
    }
}

fn scan_value(
    bytes: &[u8],
    i: &mut usize,
    depth: usize,
    max_depth: usize,
    allow: Option<fn(&str) -> bool>,
) -> Result<(), ScanError> {
    // Checked before any further call. The caller names the cap.
    if depth > max_depth {
        return Err(ScanError::Depth(format!("depth cap {max_depth}")));
    }
    skip_ws(bytes, i);
    match bytes.get(*i).copied() {
        Some(b'{') => scan_object(bytes, i, depth, max_depth, allow),
        Some(b'[') => scan_array(bytes, i, depth, max_depth, allow),
        Some(b'"') => {
            scan_string(bytes, i)?;
            Ok(())
        }
        Some(b't') => scan_lit(bytes, i, b"true"),
        Some(b'f') => scan_lit(bytes, i, b"false"),
        Some(b'n') => scan_lit(bytes, i, b"null"),
        Some(b'-') | Some(b'0'..=b'9') => scan_number(bytes, i),
        _ => Err(ScanError::Json("document is not JSON".to_string())),
    }
}

fn scan_object(
    bytes: &[u8],
    i: &mut usize,
    depth: usize,
    max_depth: usize,
    allow: Option<fn(&str) -> bool>,
) -> Result<(), ScanError> {
    *i += 1;
    let mut keys = HashSet::new();
    loop {
        skip_ws(bytes, i);
        if bytes.get(*i) == Some(&b'}') {
            *i += 1;
            return Ok(());
        }
        if !keys.is_empty() {
            if bytes.get(*i) != Some(&b',') {
                return Err(ScanError::Json("document is not JSON".to_string()));
            }
            *i += 1;
            skip_ws(bytes, i);
        }
        let key = scan_string(bytes, i)?;
        if let Some(allow) = allow {
            if !allow(&key) {
                return Err(ScanError::Unknown(key));
            }
        }
        if !keys.insert(key.clone()) {
            return Err(ScanError::Duplicate(key));
        }
        skip_ws(bytes, i);
        if bytes.get(*i) != Some(&b':') {
            return Err(ScanError::Json("document is not JSON".to_string()));
        }
        *i += 1;
        scan_value(bytes, i, depth + 1, max_depth, allow)?;
    }
}

fn scan_array(
    bytes: &[u8],
    i: &mut usize,
    depth: usize,
    max_depth: usize,
    allow: Option<fn(&str) -> bool>,
) -> Result<(), ScanError> {
    *i += 1;
    let mut seen = false;
    loop {
        skip_ws(bytes, i);
        if bytes.get(*i) == Some(&b']') {
            *i += 1;
            return Ok(());
        }
        if seen {
            if bytes.get(*i) != Some(&b',') {
                return Err(ScanError::Json("document is not JSON".to_string()));
            }
            *i += 1;
        }
        scan_value(bytes, i, depth + 1, max_depth, allow)?;
        seen = true;
    }
}

fn scan_string(bytes: &[u8], i: &mut usize) -> Result<String, ScanError> {
    if bytes.get(*i) != Some(&b'"') {
        return Err(ScanError::Json("document is not JSON".to_string()));
    }
    *i += 1;
    let mut raw = Vec::new();
    while let Some(byte) = bytes.get(*i).copied() {
        *i += 1;
        match byte {
            b'"' => {
                return String::from_utf8(raw)
                    .map_err(|_| ScanError::Json("document is not JSON".to_string()));
            }
            b'\\' => {
                let esc = bytes.get(*i).copied().ok_or("document is not JSON")?;
                *i += 1;
                let ch = match esc {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'/' => '/',
                    b'b' => '\u{0008}',
                    b'f' => '\u{000c}',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    b'u' => {
                        let hex = bytes.get(*i..*i + 4).ok_or("document is not JSON")?;
                        *i += 4;
                        let text = std::str::from_utf8(hex).map_err(|_| "document is not JSON")?;
                        let code = u32::from_str_radix(text, 16)
                            .map_err(|_| "document is not JSON".to_string())?;
                        char::from_u32(code).ok_or("document is not JSON")?
                    }
                    _ => return Err(ScanError::Json("document is not JSON".to_string())),
                };
                raw.extend(ch.encode_utf8(&mut [0; 4]).as_bytes());
            }
            byte if byte < 0x20 => return Err(ScanError::Json("document is not JSON".to_string())),
            byte => raw.push(byte),
        }
    }
    Err(ScanError::Json("document is not JSON".to_string()))
}

fn scan_lit(bytes: &[u8], i: &mut usize, lit: &[u8]) -> Result<(), ScanError> {
    if bytes.get(*i..).is_some_and(|rest| rest.starts_with(lit)) {
        *i += lit.len();
        Ok(())
    } else {
        Err(ScanError::Json("document is not JSON".to_string()))
    }
}

fn scan_number(bytes: &[u8], i: &mut usize) -> Result<(), ScanError> {
    if bytes.get(*i) == Some(&b'-') {
        *i += 1;
    }
    if !take_digits(bytes, i) {
        return Err(ScanError::Json("document is not JSON".to_string()));
    }
    if bytes.get(*i) == Some(&b'.') {
        *i += 1;
        if !take_digits(bytes, i) {
            return Err(ScanError::Json("document is not JSON".to_string()));
        }
    }
    if matches!(bytes.get(*i), Some(b'e' | b'E')) {
        *i += 1;
        if matches!(bytes.get(*i), Some(b'+' | b'-')) {
            *i += 1;
        }
        if !take_digits(bytes, i) {
            return Err(ScanError::Json("document is not JSON".to_string()));
        }
    }
    Ok(())
}

fn take_digits(bytes: &[u8], i: &mut usize) -> bool {
    let start = *i;
    while bytes.get(*i).is_some_and(|byte| byte.is_ascii_digit()) {
        *i += 1;
    }
    *i > start
}

#[cfg(test)]
mod tests {
    use super::{reject_closed_json, root_string_fields};

    #[test]
    fn duplicate_keys_are_compared_after_escapes_in_each_object() {
        for body in [
            br#"{"v":1,"\u0076":2}"#.as_slice(),
            br#"{"v":{"v":1,"\u0076":2}}"#.as_slice(),
        ] {
            let err = reject_closed_json(body, 32, |key| key == "v").unwrap_err();
            assert!(err.to_string().contains("duplicate key"), "{err}");
        }
        assert!(reject_closed_json(br#"{"v":{"v":1}}"#, 32, |key| key == "v").is_ok());
    }

    #[test]
    fn unknown_keys_are_refused_at_each_depth() {
        for body in [
            br#"{"extra":1}"#.as_slice(),
            br#"{"v":{"extra":1}}"#.as_slice(),
        ] {
            let err = reject_closed_json(body, 32, |key| key == "v").unwrap_err();
            assert!(err.to_string().contains("unknown key"), "{err}");
        }
    }

    #[test]
    fn root_fields_decode_strings_and_refuse_nested_values() {
        let fields = root_string_fields(br#"{"op":"st\u006fp","v":1,"end":true}"#, 32).unwrap();
        assert_eq!(
            fields,
            vec![
                ("op".into(), Some("stop".into())),
                ("v".into(), None),
                ("end".into(), None),
            ]
        );
        for body in [br#"{"v":{}}"#.as_slice(), br#"{"v":[]}"#.as_slice()] {
            assert_eq!(
                root_string_fields(body, 32).unwrap_err().to_string(),
                "nested value"
            );
        }
    }

    #[test]
    fn depth_is_checked_before_recursing_into_hostile_input() {
        let body = "[".repeat(16 * 1024);
        assert_eq!(
            reject_closed_json(body.as_bytes(), 32, |_| true)
                .unwrap_err()
                .to_string(),
            "depth cap 32"
        );
        assert!(reject_closed_json(b"[[0]]", 3, |_| true).is_ok());
        assert_eq!(
            reject_closed_json(b"[[0]]", 2, |_| true)
                .unwrap_err()
                .to_string(),
            "depth cap 2"
        );
    }
}
