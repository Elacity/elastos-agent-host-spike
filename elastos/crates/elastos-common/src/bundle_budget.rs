//! Closed ASCII path grammar, PERF-1 budget parsing, and the Bus v2 standard-app
//! predicate shared by the capsule builder.

use serde::Deserialize;
use serde_json::Value;

use crate::manifest::{CapsuleExecution, CapsuleManifest, CapsuleRole, ELASTOS_BUS_V2_CONTRACT};

/// Bundle-walk ceiling shared with admission: 64 MiB.
pub const BUNDLE_WALK_MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
const BYTES_PER_MIB: u64 = 1024 * 1024;
const BAD_BUDGET_MSG: &str =
    "perf-budgets.json must declare standard_app_bundle_mib as a positive whole number";
const REQUIRED_BUDGET_KEYS: [&str; 4] = [
    "capsule_cold_start_ms",
    "confined_worker_rss_overhead_mib",
    "standard_app_bundle_mib",
    "home_idle_ram_mib",
];

/// Strip only ASCII space, tab, LF and CR. Unicode whitespace stays in the path.
pub fn ascii_trim(raw: &str) -> &str {
    raw.trim_matches(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r'))
}

fn is_forbidden_path_char(ch: char) -> bool {
    let code = ch as u32;
    code <= 0x1f
        || code == 0x7f
        || ch == '\\'
        || ch == ':'
        || ch == '\0'
        || ch == '\u{0085}'
        || ch == '\u{00a0}'
        || ch == '\u{2028}'
        || ch == '\u{2029}'
        || ch == '\u{feff}'
}

/// Declared bundle path rule: closed ASCII grammar, no surrounding Unicode
/// whitespace, no `\`, `:`, NUL, `..`, or empty segments.
pub fn check_bundle_path(raw: &str, field: &str, trim: bool) -> Result<Vec<String>, String> {
    if raw.chars().any(is_forbidden_path_char) {
        if raw.contains('\0') {
            return Err(format!("standard app bundle {field} contains a NUL byte"));
        }
        if raw.contains('\\') {
            return Err(format!(
                "standard app bundle {field} must not contain a backslash"
            ));
        }
        if raw.contains(':') {
            return Err(format!("standard app bundle {field} must not contain ':'"));
        }
        return Err(format!(
            "standard app bundle {field} must not contain whitespace, control, or non-ASCII path characters"
        ));
    }
    let value = if trim { ascii_trim(raw) } else { raw };
    if !trim && ascii_trim(raw) != raw {
        return Err(format!(
            "standard app bundle {field} must not contain surrounding whitespace"
        ));
    }
    if value.is_empty() {
        return Err(format!("standard app bundle {field} must not be empty"));
    }
    let drive = {
        let mut chars = value.chars();
        matches!((chars.next(), chars.next()), (Some(c), Some(':')) if c.is_ascii_alphabetic())
    };
    if value.starts_with('/') || value.starts_with('\\') || drive {
        return Err(format!(
            "standard app bundle {field} must be a relative path"
        ));
    }
    let mut parts: Vec<&str> = value.split('/').collect();
    if parts.len() > 1 && parts.last() == Some(&"") {
        parts.pop();
    }
    parts.retain(|part| *part != ".");
    if parts.is_empty()
        || parts
            .iter()
            .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return Err(format!(
            "standard app bundle {field} must not contain empty, '.' or '..' segments"
        ));
    }
    Ok(parts.into_iter().map(str::to_string).collect())
}

/// Apply the closed path grammar to a component capsule entrypoint and icon.
pub fn validate_component_paths(manifest: &CapsuleManifest) -> Result<(), String> {
    let component = manifest.execution == Some(CapsuleExecution::Component)
        || manifest.entrypoint.ends_with(".component.wasm");
    if !component {
        return Ok(());
    }
    check_bundle_path(&manifest.entrypoint, "entrypoint", false)?;
    if let Some(icon) = &manifest.icon {
        check_bundle_path(icon, "icon", true)?;
    }
    Ok(())
}

/// Bus v2 standard app: role app or viewer, component execution, Bus v2 contract.
pub fn is_standard_app_bundle(manifest: &CapsuleManifest) -> bool {
    matches!(manifest.role, CapsuleRole::App | CapsuleRole::Viewer)
        && manifest.execution == Some(CapsuleExecution::Component)
        && manifest.bus_contract.as_deref() == Some(ELASTOS_BUS_V2_CONTRACT)
}

struct StrictJsonValue;

impl<'de> Deserialize<'de> for StrictJsonValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrictVisitor;

        impl<'de> serde::de::Visitor<'de> for StrictVisitor {
            type Value = StrictJsonValue;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a valid JSON value without duplicate keys")
            }

            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(StrictJsonValue)
            }

            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(StrictJsonValue)
            }

            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(StrictJsonValue)
            }

            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(StrictJsonValue)
            }

            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(StrictJsonValue)
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(StrictJsonValue)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<StrictJsonValue>()?.is_some() {}
                Ok(StrictJsonValue)
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut seen = std::collections::BTreeSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key.clone()) {
                        let msg = format!("duplicate JSON key \"{key}\"");
                        return Err(serde::de::Error::custom(msg));
                    }
                    map.next_value::<StrictJsonValue>()?;
                }
                Ok(StrictJsonValue)
            }
        }

        deserializer.deserialize_any(StrictVisitor)
    }
}

/// Refuse duplicate keys at every nesting level before typed deserialisation.
pub fn reject_duplicate_json_keys(bytes: &[u8], label: &str) -> Result<(), String> {
    serde_json::from_slice::<StrictJsonValue>(bytes).map_err(|err| {
        let text = err.to_string();
        if text.contains("duplicate JSON key") {
            format!("{label}: {text}")
        } else if err.is_syntax() || err.is_eof() || err.is_io() {
            format!("{label}: not valid JSON: {err}")
        } else {
            format!("{label}: {text}")
        }
    })?;
    Ok(())
}

struct PerfBudgets {
    standard_app_bundle_mib: u64,
}

impl<'de> Deserialize<'de> for PerfBudgets {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PerfBudgetsVisitor;

        impl<'de> serde::de::Visitor<'de> for PerfBudgetsVisitor {
            type Value = PerfBudgets;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("perf-budgets.json must be a JSON object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut seen = std::collections::BTreeSet::new();
                let mut values = std::collections::BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key.clone()) {
                        let msg = format!("perf-budgets.json has duplicate JSON key \"{key}\"");
                        return Err(serde::de::Error::custom(msg));
                    }
                    let value: Value = map.next_value()?;
                    values.insert(key, value);
                }
                let mut parsed = std::collections::BTreeMap::new();
                for key in REQUIRED_BUDGET_KEYS {
                    let Some(value) = values.get(key) else {
                        return Err(serde::de::Error::custom(BAD_BUDGET_MSG));
                    };
                    if key != "standard_app_bundle_mib"
                        && value.as_u64().is_none()
                        && value.as_i64().is_none()
                    {
                        return Err(serde::de::Error::custom(
                            "perf-budgets.json numbers must be integers",
                        ));
                    }
                    let Some(number) = value.as_u64() else {
                        return Err(serde::de::Error::custom(BAD_BUDGET_MSG));
                    };
                    if number == 0 {
                        return Err(serde::de::Error::custom(format!(
                            "perf-budgets.json {key} must be positive"
                        )));
                    }
                    parsed.insert(key, number);
                }
                for (key, value) in &values {
                    if REQUIRED_BUDGET_KEYS.contains(&key.as_str()) {
                        continue;
                    }
                    reject_non_integer_value(value).map_err(serde::de::Error::custom)?;
                }
                Ok(PerfBudgets {
                    standard_app_bundle_mib: parsed["standard_app_bundle_mib"],
                })
            }
        }

        deserializer.deserialize_map(PerfBudgetsVisitor)
    }
}

fn reject_non_integer_value(value: &Value) -> Result<(), String> {
    match value {
        Value::Number(number) => {
            if number.as_u64().is_none() && number.as_i64().is_none() {
                Err("perf-budgets.json numbers must be integers".to_string())
            } else {
                Ok(())
            }
        }
        Value::Array(items) => {
            for item in items {
                reject_non_integer_value(item)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for nested in map.values() {
                reject_non_integer_value(nested)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Parse `standard_app_bundle_mib` from the canonical PERF-1 table.
pub fn parse_standard_app_bundle_mib(json: &str) -> Result<u64, String> {
    reject_duplicate_json_keys(json.as_bytes(), "perf-budgets.json")?;
    let budgets: PerfBudgets = serde_json::from_str(json).map_err(|err| {
        if err.is_syntax() || err.is_eof() || err.is_io() {
            format!("perf-budgets.json is not valid JSON: {err}")
        } else {
            err.to_string()
        }
    })?;
    Ok(budgets.standard_app_bundle_mib)
}

/// Byte limit and MiB label for a standard app bundle.
pub fn parse_standard_app_bundle_limit(json: &str) -> Result<(u64, u64), String> {
    let mib = parse_standard_app_bundle_mib(json)?;
    let bytes = mib
        .checked_mul(BYTES_PER_MIB)
        .ok_or_else(|| "standard_app_bundle_mib overflows a byte budget".to_string())?;
    if bytes > BUNDLE_WALK_MAX_TOTAL_BYTES {
        return Err(format!(
            "standard_app_bundle_mib ({mib} MiB) exceeds bundle walk byte budget ({BUNDLE_WALK_MAX_TOTAL_BYTES} bytes)"
        ));
    }
    Ok((bytes, mib))
}

/// Byte budget for this manifest: 2 MiB for a Bus v2 standard app, else the walk cap.
pub fn bundle_limit_for_manifest(
    manifest: &CapsuleManifest,
    budgets_json: &str,
) -> Result<(u64, Option<u64>), String> {
    if is_standard_app_bundle(manifest) {
        let (bytes, mib) = parse_standard_app_bundle_limit(budgets_json)?;
        Ok((bytes, Some(mib)))
    } else {
        Ok((BUNDLE_WALK_MAX_TOTAL_BYTES, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_path_refuses_unicode_whitespace_and_keeps_ascii_icon_trim() {
        check_bundle_path("  icons  ", "icon", true).unwrap();
        check_bundle_path("hello.component.wasm", "entrypoint", false).unwrap();
        for bad in [
            "\u{0085}icons",
            "icons\u{00a0}",
            "\u{feff}icons",
            "a\tb",
            "a\nb",
        ] {
            assert!(check_bundle_path(bad, "icon", true).is_err(), "{bad:?}");
            assert!(
                check_bundle_path(bad, "entrypoint", false).is_err(),
                "{bad:?}"
            );
        }
        assert!(check_bundle_path("  hello.component.wasm", "entrypoint", false).is_err());
    }

    #[test]
    fn shared_vectors_match_rust_path_and_budget_decisions() {
        let raw = include_str!("../../../tests/fixtures/standard-app-bundle-vectors.json");
        let vectors: serde_json::Value = serde_json::from_str(raw).unwrap();
        for row in vectors["paths"].as_array().unwrap() {
            let path = row["raw"].as_str().unwrap();
            let field = row["field"].as_str().unwrap();
            let trim = row["trim"].as_bool().unwrap();
            let accept = row["accept"].as_bool().unwrap();
            let result = check_bundle_path(path, field, trim);
            assert_eq!(result.is_ok(), accept, "{path:?} {field} trim={trim}");
        }
        for row in vectors["budgets"].as_array().unwrap() {
            let json = row["json"].as_str().unwrap();
            let accept = row["accept"].as_bool().unwrap();
            let result = parse_standard_app_bundle_limit(json);
            assert_eq!(result.is_ok(), accept, "{json}");
            if accept {
                assert_eq!(result.unwrap().1, row["mib"].as_u64().unwrap());
            }
        }
    }
}
