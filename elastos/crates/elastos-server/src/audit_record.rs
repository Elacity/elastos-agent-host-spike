//! Offline review of a signed repository snapshot. Trust comes from the caller.
use crate::signature_envelope::{sign_envelope, verify_envelope, SignaturePolicy};
use ed25519_dalek::SigningKey;
use elastos_identity::decode_did_key_public;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fmt, fs::File, io::Read, path::Path};

const DOMAIN: &str = "elastos.security-audit.v1";
const SCHEMA: &str = "elastos.security-audit.record/v1";
const SURFACES: [&str; 5] = [
    "admission",
    "confinement",
    "embedded-loader",
    "enclave-wipe",
    "paid-proof",
];
const FAMILIES: [&str; 4] = ["gemini-carbon", "codex", "grok", "deepseek"];
const REPORTS: &str = "docs/security-audit/reports/";
const FILE_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecurityAuditRecordV1 {
    pub schema: String,
    pub surfaces: [AuditedSurfaceV1; 5],
    pub reviewers: [ReviewerAttestationV1; 4],
    pub findings: Vec<AuditFindingV1>,
    pub human_signoff: HumanSignoffV1,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditedSurfaceV1 {
    pub name: String,
    pub files: Vec<FileDigestV1>,
    pub fix_author_family: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileDigestV1 {
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewerAttestationV1 {
    pub family: String,
    pub model: String,
    pub verdict: String,
    pub authored_exclusion_confirmed: bool,
    pub surfaces: Vec<String>,
    pub report_path: String,
    pub report_sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditFindingV1 {
    pub id: String,
    pub severity: String,
    pub status: String,
    pub regression_test: Option<String>,
    pub tracking_issue: Option<String>,
    pub security: bool,
    pub changed_code: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HumanSignoffV1 {
    pub custodian_did: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AuditRecordError(pub &'static str);

impl fmt::Display for AuditRecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for AuditRecordError {}

pub fn sign_audit_record(
    key: &SigningKey,
    record: &SecurityAuditRecordV1,
) -> Result<Vec<u8>, AuditRecordError> {
    const LARGE: AuditRecordError = AuditRecordError("Audit record is too large to sign");
    let mut bytes = vec![0; crate::signature_envelope::MAX_ENVELOPE_BYTES];
    let mut writer = std::io::Cursor::new(bytes.as_mut_slice());
    serde_json::to_writer(&mut writer, record).map_err(|_| LARGE)?;
    let end = writer.position() as usize;
    sign_envelope(key, &bytes[..end], DOMAIN).map_err(|_| LARGE)
}

fn require(ok: bool, message: &'static str) -> Result<(), AuditRecordError> {
    ok.then_some(()).ok_or(AuditRecordError(message))
}

// Open one component at a time so a directory swap cannot redirect the read.
#[cfg(unix)]
fn open(root: &Path, name: &str) -> std::io::Result<File> {
    use nix::fcntl::{openat, OFlag};
    let mut file = File::open(root)?;
    let flags = OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    for part in name.split('/') {
        file = openat(&file, part, flags, nix::sys::stat::Mode::empty())?.into();
    }
    Ok(file)
}

#[cfg(windows)]
fn open(root: &Path, name: &str) -> std::io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let mut parents = Vec::new();
    let mut path = root.to_owned();
    for part in name.split('/') {
        path.push(part);
        // Backup semantics opens directories, OPEN_REPARSE_POINT exposes links.
        let mut opts = File::options();
        opts.read(true).share_mode(1).custom_flags(0x0220_0000);
        let f = opts.open(&path)?;
        if f.metadata()?.file_attributes() & 0x400 != 0 {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        parents.push(f);
    }
    parents
        .pop()
        .ok_or_else(|| std::io::ErrorKind::InvalidInput.into())
}

#[cfg(windows)]
fn windows_report_id(file: &File) -> Result<(u64, [u8; 16]), AuditRecordError> {
    use std::os::windows::io::{AsRawHandle, RawHandle};

    // FILE_ID_INFO includes the full 128-bit ID, including on ReFS.
    #[repr(C)]
    #[derive(Default)]
    struct FileIdInfo {
        volume: u64,
        id: [u8; 16],
    }
    const FILE_ID_INFO_CLASS: i32 = 18;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            handle: RawHandle,
            class: i32,
            info: *mut FileIdInfo,
            size: u32,
        ) -> i32;
    }
    let mut info = FileIdInfo::default();
    // SAFETY: file owns the live handle. The output matches FileIdInfo's
    // C layout and stays writable for the duration of the synchronous call.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO_CLASS,
            &mut info,
            std::mem::size_of::<FileIdInfo>() as u32,
        )
    };
    require(ok != 0, "Cannot identify audit report file")?;
    Ok((info.volume, info.id))
}

struct Evidence {
    bytes: Vec<u8>,
    #[cfg(unix)]
    identity: (u64, u64),
    #[cfg(windows)]
    file: File,
}

impl Evidence {
    fn digest(&self) -> String {
        hex::encode(Sha256::digest(&self.bytes))
    }
}

fn read(root: &Path, name: &str) -> Result<Evidence, AuditRecordError> {
    let valid = !name.contains(['\\', ':', '?', '#'])
        && name
            .split('/')
            .all(|p| !p.is_empty() && !p.ends_with(['.', ' ']));
    require(valid, "Invalid evidence path")?;
    let failed = |_| AuditRecordError("Cannot read audit evidence");
    let file = open(root, name).map_err(failed)?;
    let meta = file.metadata().map_err(failed)?;
    require(meta.is_file(), "Expected a regular file")?;
    let mut bytes = Vec::new();
    let mut reader = (&file).take(FILE_LIMIT + 1);
    reader.read_to_end(&mut bytes).map_err(failed)?;
    require(bytes.len() as u64 <= FILE_LIMIT, "Evidence exceeds 4 MiB")?;
    Ok(Evidence {
        bytes,
        #[cfg(unix)]
        identity: {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        },
        #[cfg(windows)]
        file,
    })
}

fn leading_word(value: &str) -> &str {
    value
        .trim_start()
        .split(|c: char| !c.is_alphanumeric())
        .next()
        .unwrap_or("")
}

fn closed(root: &Path) -> Result<(), AuditRecordError> {
    let bytes = read(root, "SECURITY.md")?.bytes;
    let text =
        std::str::from_utf8(&bytes).map_err(|_| AuditRecordError("Invalid SECURITY.md text"))?;
    let (mut found, mut active) = (false, false);
    let mut fence: Option<&str> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker)
                && trimmed
                    .trim_matches(marker.as_bytes()[0] as char)
                    .is_empty()
            {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let end = trimmed.trim_start_matches(trimmed.as_bytes()[0] as char);
            // A backtick in the info string rules out a backtick fence.
            if trimmed.starts_with('~') || !end.contains('`') {
                fence = Some(&trimmed[..trimmed.len() - end.len()]);
                continue;
            }
        }
        let words = line.split_whitespace().collect::<Vec<_>>();
        let line = words.join(" ").to_ascii_lowercase();
        if let Some(title) = line.strip_prefix("## ") {
            active = title.trim_end_matches(['#', ' ']) == "open findings";
            found |= active;
            continue;
        }
        if line.starts_with("# ") {
            active = false;
        }
        if !active {
            continue;
        }
        // These older entries require closure even without severity metadata.
        let titles = [
            "capability state and key rotation are not restart safe",
            "i/o bridge line reads are not bounded while reading",
            "whole-object carrier fetch replies are held in memory",
        ];
        let title = line
            .strip_prefix("### ")
            .unwrap_or("")
            .trim_end_matches(['#', ' ']);
        let clean = line.replace(['*', '_', '`'], "");
        let label = clean.trim_start_matches(['#', '-', '+', '>', ' ']);
        let serious = |s: &str| matches!(s.trim(), "critical" | "high");
        // Notes can follow the severity. Check each field, even after a Low one.
        let unsafe_field = label.match_indices("severity").any(|(i, key)| {
            if label[..i].ends_with(char::is_alphanumeric) {
                return false;
            }
            let tail = label[i + key.len()..].trim_start();
            let value = match tail.strip_prefix([':', '=']) {
                Some(value) => value,
                None if i == 0 && !tail.starts_with('|') => tail,
                None => return false,
            };
            !matches!(leading_word(value), "low" | "medium")
        });
        let urgent = unsafe_field
            || (clean.contains('|') && clean.split('|').any(|cell| serious(leading_word(cell))))
            || clean.split(['[', ']', '(', ')']).any(|field| {
                // Allow status notes after a label, but keep "High throughput" as prose.
                let severity = field.split([',', ':', ';', '—', '–']).next().unwrap_or("");
                serious(severity.split(" - ").next().unwrap_or(""))
            })
            || label
                .split([':', ']', ')', '—', '–', '-'])
                .next()
                .is_some_and(|s| serious(s.trim_start_matches(['[', '('])));
        if titles.contains(&title) || urgent {
            return Err(AuditRecordError("A required fix is still open"));
        }
    }
    require(fence.is_none(), "Unclosed code block in SECURITY.md")?;
    require(found, "Missing Open Findings section")
}

// Scan the bounded, digest-checked bytes once. Skip comments and literals so
// examples in the audited code cannot supply a test declaration.
fn token<'a>(input: &mut &'a str) -> Option<&'a str> {
    loop {
        let s = input.trim_start();
        let ch = s.chars().next()?;
        if s.starts_with("//") {
            *input = s.split_once('\n')?.1;
        } else if let Some(mut rest) = s.strip_prefix("/*") {
            let mut depth = 1;
            while depth != 0 {
                rest = &rest[rest.find(['/', '*'])?..];
                if rest.starts_with("/*") {
                    depth += 1;
                    rest = &rest[2..];
                } else if rest.starts_with("*/") {
                    depth -= 1;
                    rest = &rest[2..];
                } else {
                    rest = &rest[1..];
                }
            }
            *input = rest;
        } else if ch == '"' {
            let mut chars = s[1..].chars();
            loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => {
                        chars.next()?;
                    }
                    _ => {}
                }
            }
            *input = chars.as_str();
            return Some("literal");
        } else {
            let ident = |c: char| c.is_alphanumeric() || c == '_';
            let end = if ident(ch) {
                s.find(|c| !ident(c)).unwrap_or(s.len())
            } else {
                ch.len_utf8()
            };
            let (word, tail) = s.split_at(end);
            let raw = if matches!(word, "r" | "br" | "cr") {
                tail.trim_start_matches('#')
            } else {
                ""
            };
            if let Some(body) = raw.strip_prefix('"') {
                let hashes = &tail[..tail.len() - raw.len()];
                *input = body.split_once(&format!("\"{hashes}"))?.1;
                return Some("literal");
            }
            if word == "'" {
                // Consume one scalar or one complete escape. A lifetime such
                // as 'a has no closing quote and stays in the token stream.
                let mut chars = tail.chars();
                let first = chars.next()?;
                let after = if first == '\\' {
                    match chars.next()? {
                        'x' => chars.as_str().get(2..)?,
                        'u' => chars.as_str().strip_prefix('{')?.split_once('}')?.1,
                        _ => chars.as_str(),
                    }
                } else {
                    chars.as_str()
                };
                if let Some(rest) = after.strip_prefix('\'') {
                    *input = rest;
                    return Some("literal");
                }
                if first == '\\' {
                    return None;
                }
            }
            *input = tail;
            return Some(word);
        }
    }
}

fn find_tests(path: &str, mut text: &str, missing: &mut HashSet<&str>) {
    let stem = path.trim_end_matches(".rs").trim_end_matches("/mod");
    let mut modules = stem.split('/').collect::<Vec<_>>();
    let mut depth = 0usize;
    let (mut test, mut ignored) = (false, false);
    while let Some(word) = token(&mut text) {
        if depth == 0 && word == "#" {
            let mut rest = text;
            if token(&mut rest) == Some("[") {
                let mut head = rest;
                let mut name = token(&mut head);
                if name == Some("r") && head.starts_with('#') {
                    head = &head[1..];
                    name = token(&mut head);
                }
                match name {
                    Some("ignore") => ignored = true,
                    Some("test") => test |= token(&mut head) == Some("]"),
                    Some("tokio") => {
                        test |= token(&mut head) == Some(":")
                            && token(&mut head) == Some(":")
                            && token(&mut head) == Some("test")
                            && matches!(token(&mut head), Some("]" | "("));
                    }
                    _ => {}
                }
                // Skip the whole attribute, including nested brackets and
                // quoted ']' characters. Every token advances within FILE_LIMIT.
                let mut brackets = 1;
                while brackets != 0 {
                    match token(&mut rest) {
                        Some("[") => brackets += 1,
                        Some("]") => brackets -= 1,
                        None => return,
                        _ => {}
                    }
                }
                text = rest;
                continue;
            }
        }
        if word == "async" && depth == 0 {
            continue;
        }
        let declared = test && !ignored;
        (test, ignored) = (false, false);
        match word {
            "{" | "(" | "[" => depth += 1,
            "}" if depth == 0 => {
                modules.pop();
            }
            "}" | ")" | "]" => depth = depth.saturating_sub(1),
            "mod" if depth == 0 => {
                if let Some(name) = token(&mut text) {
                    if token(&mut text) == Some("{") {
                        modules.push(name);
                    }
                }
            }
            "fn" if depth == 0 && declared => {
                let mut rest = text;
                let Some(name) = token(&mut rest) else {
                    continue;
                };
                if token(&mut rest) != Some("(")
                    || token(&mut rest) != Some(")")
                    || !matches!(token(&mut rest), Some("{" | "-"))
                {
                    continue;
                }
                missing.retain(|wanted| {
                    let mut parts = wanted.rsplit("::");
                    let mut parents = modules.iter().rev();
                    parts.next() != Some(name)
                        || parts.any(|m| m.is_empty() || parents.next() != Some(&m))
                });
            }
            _ => {}
        }
    }
}

pub fn verify_signed_audit_record(
    envelope_bytes: &[u8],
    pins: &[&str],
    root: &Path,
) -> Result<SecurityAuditRecordV1, AuditRecordError> {
    let policy = SignaturePolicy {
        required: &["ed25519"],
        optional: &[],
    };
    let (payload, signer) = verify_envelope(envelope_bytes, DOMAIN, &policy)
        .map_err(|_| AuditRecordError("Invalid signed envelope"))?;
    require(pins.len() <= 64, "Too many custodians")?;
    let canonical = pins.iter().all(|d| decode_did_key_public(d).is_ok());
    require(!pins.is_empty() && canonical, "Invalid custodian list")?;
    require(pins.contains(&signer.as_str()), "Untrusted custodian")?;
    let record: SecurityAuditRecordV1 =
        serde_json::from_slice(&payload).map_err(|_| AuditRecordError("Invalid audit fields"))?;
    require(record.schema == SCHEMA, "Wrong audit schema")?;
    let signoff = &record.human_signoff;
    require(signer == signoff.custodian_did, "Signoff mismatch")?;
    let reviewers = &record.reviewers;
    let mut reports = HashSet::new();
    let mut report_files = HashSet::new();
    let families = reviewers.each_ref().map(|r| r.family.as_str());
    let complete = FAMILIES.iter().all(|f| families.contains(f));
    require(complete, "Missing reviewer family")?;
    for r in reviewers {
        require(r.verdict == "PASS", "Review did not pass")?;
        require(!r.model.trim().is_empty(), "Missing review model")?;
        require(r.authored_exclusion_confirmed, "Unconfirmed independence")?;
        // Compare names independently of volume case sensitivity. Read the signed spelling.
        let valid =
            r.report_path.starts_with(REPORTS) && reports.insert(r.report_path.to_lowercase());
        require(valid, "Invalid report path")?;
        let report = read(root, &r.report_path)?;
        // Hard links, short names and Unicode aliases can name the same file.
        // Use the handle that supplied the bytes, without reopening the path.
        #[cfg(unix)]
        let identity = report.identity;
        #[cfg(windows)]
        let identity = windows_report_id(&report.file)?;
        require(
            report_files.insert(identity),
            "Reviewers share a report file",
        )?;
        require(report.digest() == r.report_sha256, "Report digest mismatch")?;
        let known = r.surfaces.iter().all(|s| SURFACES.contains(&s.as_str()));
        require(known && !r.surfaces.is_empty(), "Invalid review scope")?;
    }
    let surfaces = &record.surfaces;
    let names = surfaces.each_ref().map(|s| s.name.as_str());
    let complete = SURFACES.iter().all(|s| names.contains(s));
    require(complete, "Incomplete audit scope")?;
    let mut missing: HashSet<_> = record
        .findings
        .iter()
        .filter(|f| matches!(f.severity.as_str(), "Critical" | "High"))
        .filter_map(|f| f.regression_test.as_deref())
        .collect();
    for s in surfaces {
        require(!s.files.is_empty(), "Missing audited files")?;
        for f in &s.files {
            let source = read(root, &f.path)?;
            require(source.digest() == f.sha256, "Source digest mismatch")?;
            if !missing.is_empty() && f.path.ends_with(".rs") {
                let text = std::str::from_utf8(&source.bytes)
                    .map_err(|_| AuditRecordError("Invalid Rust source text"))?;
                find_tests(&f.path, text, &mut missing);
            }
        }
        let covers = |r: &ReviewerAttestationV1| r.surfaces.contains(&s.name);
        let count = reviewers.iter().filter(|r| covers(r)).count();
        let complete = match &s.fix_author_family {
            None => count == 4,
            Some(author) => {
                count >= 2 && reviewers.iter().any(|r| r.family == *author && !covers(r))
            }
        };
        require(complete, "Incomplete independent review")?;
    }
    for f in &record.findings {
        require(!f.id.trim().is_empty(), "Missing finding id")?;
        let present = |s: &Option<String>| s.as_ref().is_some_and(|v| !v.trim().is_empty());
        let follow =
            f.severity == "Low" || (f.severity == "Medium" && !f.security && !f.changed_code);
        match (f.status.as_str(), f.severity.as_str()) {
            ("Fixed", "Critical" | "High") => {
                require(present(&f.regression_test), "Missing regression test")?;
            }
            ("Fixed", "Medium" | "Low") => (),
            ("AcceptedFollowUp", _) if follow => {
                require(present(&f.tracking_issue), "Missing tracking issue")?
            }
            _ => return Err(AuditRecordError("Finding requires a fix")),
        }
    }
    require(
        missing.is_empty(),
        "Regression test not found in audited source",
    )?;
    closed(root)?;
    Ok(record)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use elastos_identity::encode_signing_key_did as did;
    use serde_json::{json, Value};
    use std::fs;
    fn key() -> SigningKey {
        SigningKey::from_bytes(&[61; 32])
    }
    pub(crate) fn setup() -> (tempfile::TempDir, Value) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("SECURITY.md"), "## Open Findings").unwrap();
        fs::create_dir_all(root.join(REPORTS)).unwrap();
        let path = "source 📄.rs";
        let source = r##"#[cfg(test)]
mod tests {
    fn helper() {}
    // #[test] fn comment() {}
    /* /* nested */ #[test] fn block() {} */
    const CODE: &str = "quoted \" #[test] fn quoted() {}";
    const SAMPLE: &str = r#"
    #[test] fn example() {}
    "#;
    #[test] fn case() {}
    #[tokio::test(start_paused = true)]
    async fn async_case() {}
}"##;
        fs::write(root.join(path), source).unwrap();
        let files = json!([{"path":path, "sha256":hex::encode(Sha256::digest(source))}]);
        let surfaces = SURFACES.map(|name| json!({"name":name,"files":files}));
        let reviewers = FAMILIES.map(|family| {
            let report = format!("{REPORTS}{family}.md");
            fs::write(root.join(&report), family).unwrap();
            json!({"family":family,"model":"Review: v1 📋","verdict":"PASS","surfaces":SURFACES,
                "authored_exclusion_confirmed":true,"report_path":report,
                "report_sha256":hex::encode(Sha256::digest(family))})
        });
        let v = json!({"schema":SCHEMA,"surfaces":surfaces,"reviewers":reviewers,
            "human_signoff":{"custodian_did":did(&key())},"findings":[{"id":"A: 1","severity":"High",
            "status":"Fixed","regression_test":"tests::case","security":true,"changed_code":true}]});
        (dir, v)
    }

    pub(crate) fn check(root: &Path, v: &Value) -> Result<SecurityAuditRecordV1, AuditRecordError> {
        let payload = serde_json::to_vec(v).unwrap();
        let signed = sign_envelope(&key(), &payload, "elastos.security-audit.v1").unwrap();
        verify_signed_audit_record(&signed, &[&did(&key())], root)
    }

    #[test]
    fn auditmed_open_severity_is_independent_of_title() {
        let (dir, record) = setup();
        let verify = |section: &str| {
            let resolved = "## Resolved Findings\n### Old\n**Severity:** High";
            let text = format!("##  oPeN Findings ##\n{section}\n{resolved}");
            fs::write(dir.path().join("SECURITY.md"), text).unwrap();
            check(dir.path(), &record).err().map(|e| e.0)
        };
        for finding in [
            "### New name\n**Severity:** Critical\n**Status:** Open",
            "### Other\n**Severity:** hIgH",
            "- [HIGH] Another finding",
            "### Name (Critical)",
            "### Critical: new issue",
            "~~~\n## Resolved Findings\n~~~\n### Still open\nSeverity: High",
            "### Another\nSeverity = HIGH",
            "### Another\nSeverity: unknown",
            "- Issue 5: Severity: High",
            "| New | Critical | Open |",
            "### Low\nSeverity: Low\n### New\n**Severity**: **High**",
        ] {
            assert_eq!(
                verify(finding),
                Some("A required fix is still open"),
                "{finding}"
            );
        }
        assert_eq!(verify("```md\nSeverity: High\n```"), None);
        assert_eq!(verify("~~~"), Some("Unclosed code block in SECURITY.md"));
        assert_eq!(
            verify("### High throughput\n**Severity:** Medium\n### Other\nSeverity: Low"),
            None
        );
    }

    #[test]
    fn auditmed_inline_backticks_do_not_hide_open_findings() {
        let (dir, record) = setup();
        let verify = |section: &str| {
            fs::write(
                dir.path().join("SECURITY.md"),
                format!("## Open Findings\n{section}"),
            )
            .unwrap();
            check(dir.path(), &record).err().map(|e| e.0)
        };
        // Only the last three lines form a code block.
        assert_eq!(
            verify("```foo```\nSeverity: High\n```\n```bar```\n```"),
            Some("A required fix is still open")
        );
        assert_eq!(verify("```Ada: review 📋```\nSeverity: Low"), None);
        assert_eq!(verify("~~~example `a`\nSeverity: Critical\n~~~"), None);
        assert_eq!(verify("````md\n```\nSeverity: High\n````"), None);
    }

    #[test]
    fn auditmed_annotated_open_severity() {
        let (dir, record) = setup();
        for (finding, allowed) in [
            ("### Issue (High, open)", false),
            ("- Issue [**cRiTiCaL**: pending]", false),
            ("### Issue (HIGH — open)", false),
            ("### Issue (High; pending)", false),
            ("### Issue (Critical - pending)", false),
            ("### Issue (Highs, open)", true),
            ("### Issue (highPriority, open)", true),
            ("### Issue (High-speed read)", true),
            ("### Issue (High throughput)", true),
            ("### Issue [Highlighter: 📋]", true),
            ("### Issue (Medium, formerly High)", true),
            ("- Issue 5: Severity: High (open)", false),
            ("- Issue 5: **Severity:** Critical, **Status:** Open", false),
            ("- Issue 5: Severity = hIgH: pending", false),
            ("Severity: Low; Severity: Critical (open)", false),
            ("| #5 | High (open) |", false),
            ("Critical, pending | #5", false),
            ("| #5 | **CrItIcAl**: open |", false),
            ("- Issue: severity=unknown", false),
            ("Issue: severity: ", false),
            ("**Severity:** Low (reduced from Medium)", true),
            ("- Issue: severity = Medium, formerly High", true),
            ("| #5 | Low (reduced from High) |", true),
            ("### High throughput\nSeverity: Medium (open)", true),
            ("| Highlighter | Low |", true),
            ("Severity | Issue\n--- | ---\nMedium (open) | #5", true),
            ("Issue: severity: MediumHigh", false),
            ("Issue: severity: LowRisk", false),
            ("Issue: prioritySeverity: High", true),
        ] {
            fs::write(
                dir.path().join("SECURITY.md"),
                format!("## Open Findings\n{finding}"),
            )
            .unwrap();
            assert_eq!(
                check(dir.path(), &record).err().map(|e| e.0),
                (!allowed).then_some("A required fix is still open"),
                "{finding}"
            );
        }
    }

    fn check_source(source: &str, name: &str, allowed: bool) {
        let (dir, mut record) = setup();
        fs::write(dir.path().join("source 📄.rs"), source).unwrap();
        for surface in record["surfaces"].as_array_mut().unwrap() {
            surface["files"][0]["sha256"] = json!(hex::encode(Sha256::digest(source)));
        }
        record["findings"][0]["regression_test"] = json!(name);
        assert_eq!(
            check(dir.path(), &record).err().map(|e| e.0),
            (!allowed).then_some("Regression test not found in audited source"),
            "{name} in {source}"
        );
    }

    #[test]
    fn auditmed_char_literals_preserve_test_boundaries() {
        let quote = r##"const QUOTE: char = '\"';
            const EXAMPLE: &str = "#[test] fn example() {}";
            #[test] fn real() {}"##;
        check_source(quote, "example", false);
        check_source(quote, "real", true);
        for value in [
            r#"'\"'"#,
            r"'\n'",
            r"'\''",
            r"'\\'",
            r"'\x22'",
            r"'\u{1_f600}'",
            "'📄'",
        ] {
            let source = format!(
                r##"mod tests {{
                const PAIR: [char; 2] = [{value},'"'];
                const SAMPLE: &str = "#[test] fn example() {{}}";
                fn borrow<'a>(s: &'a str) -> &'a str {{ s }}
                #[test] fn real() {{}}
            }}"##
            );
            check_source(&source, "tests::example", false);
            check_source(&source, "tests::real", true);
        }
    }

    #[test]
    fn auditmed_stacked_test_attributes() {
        let source = r##"mod tests {
            #[test] #[cfg(unix)] fn native() {}
            #[test] #[should_panic(expected = "]")] fn panic_case() { panic!("]") }
            #[tokio::test(flavor = "current_thread")] #[cfg(any(unix, windows))]
            async fn task() {}
            #[test] fn previous() {}
            fn helper() {}
            #[doc = "#[test]"] fn example() {}
        }"##;
        for name in ["tests::native", "tests::panic_case", "tests::task"] {
            check_source(source, name, true);
        }
        for name in ["tests::helper", "tests::example"] {
            check_source(source, name, false);
        }
        check_source(
            "#[test] #[doc = concat!(\"[\", \"]\")] fn valid() {}",
            "valid",
            true,
        );
        check_source(
            "#[test] #[cfg(unix) fn incomplete() {}",
            "incomplete",
            false,
        );
        check_source("#[test] fn takes_arg(x: i32) {}", "takes_arg", false);
        check_source(
            r#"#[test] #[doc = concat!["ok"]] fn nested() {}"#,
            "nested",
            true,
        );
        check_source(
            r#"#[test] #[doc = concat!["ok"] fn unclosed() {}"#,
            "unclosed",
            false,
        );
        // live_bytes exercises the refusal at FILE_LIMIT + 1.
        let prefix = "#[test] #[doc = \"";
        let suffix = "\"] fn at_limit() {}";
        let padding = "]".repeat(FILE_LIMIT as usize - prefix.len() - suffix.len());
        check_source(&format!("{prefix}{padding}{suffix}"), "at_limit", true);
    }

    #[test]
    fn auditmed_ignored_tests_cannot_supply_evidence() {
        for attrs in [
            "#[ ignore ] #[test]",
            "#[r#ignore] #[test]",
            "#[test] #[ignore = \"pending\"]",
            "#[ ignore ] #[cfg(unix)] #[tokio::test] async",
        ] {
            let source = format!("{attrs} fn skipped() {{}} #[test] fn active() {{}}");
            check_source(&source, "skipped", false);
            check_source(&source, "active", true);
        }
    }

    #[test]
    fn auditmed_requires_a_declared_regression_test() {
        let (dir, mut v) = setup();
        for severity in ["Critical", "High"] {
            v["findings"][0]["severity"] = json!(severity);
            let bad = "tests::missing tests::cas tests::helper tests::comment tests::block tests::quoted tests::example other::case \
                tests::case# tests::case? tests::CASE tests::Case tests::cases tests::caseTest . .. ::1";
            for name in bad.split_whitespace() {
                v["findings"][0]["regression_test"] = json!(name);
                assert_eq!(
                    check(dir.path(), &v).err().map(|e| e.0),
                    Some("Regression test not found in audited source"),
                    "{name}"
                );
            }
            for name in ["case", "tests::async_case"] {
                v["findings"][0]["regression_test"] = json!(name);
                check(dir.path(), &v).unwrap();
            }
        }
        fs::write(dir.path().join("source 📄.rs"), [255]).unwrap();
        for surface in v["surfaces"].as_array_mut().unwrap() {
            surface["files"][0]["sha256"] = json!(hex::encode(Sha256::digest([255])));
        }
        assert_eq!(
            check(dir.path(), &v).unwrap_err().0,
            "Invalid Rust source text"
        );
    }

    #[test]
    fn custodian_and_domain() {
        let (dir, v) = setup();
        let mut record: SecurityAuditRecordV1 = serde_json::from_value(v).unwrap();
        let b = sign_audit_record(&key(), &record).unwrap();
        let verify = |b: &[u8], pins: &[&str]| verify_signed_audit_record(b, pins, dir.path());
        let other = did(&SigningKey::from_bytes(&[7; 32]));
        let accepted = verify(&b, &[&other, &did(&key())]).unwrap();
        assert_eq!(accepted.reviewers[0].model, "Review: v1 📋");
        assert_eq!(accepted.findings[0].id, "A: 1");
        let wrong = sign_envelope(&key(), &serde_json::to_vec(&record).unwrap(), "other").unwrap();
        let err = |b: &[u8], pins: &[&str]| verify(b, pins).unwrap_err().0;
        assert_eq!(err(&wrong, &[&did(&key())]), "Invalid signed envelope");
        assert_eq!(err(&b, &[other.as_str(); 65]), "Too many custodians");
        assert_eq!(err(&b, &[]), "Invalid custodian list");
        assert_eq!(err(&b, &[&did(&key()), "bad"]), "Invalid custodian list");
        assert_eq!(err(&b, &[&other]), "Untrusted custodian");
        let malformed = sign_envelope(&key(), b"{}", DOMAIN).unwrap();
        assert_eq!(err(&malformed, &[&other]), "Untrusted custodian");
        assert_eq!(err(&malformed, &[&did(&key())]), "Invalid audit fields");
        record.schema = "x".repeat(65537);
        let refusal = sign_audit_record(&key(), &record).unwrap_err();
        assert_eq!(refusal.0, "Audit record is too large to sign");
    }

    #[test]
    fn signed_fields() {
        let (dir, v) = setup();
        macro_rules! reject {
            ($path:literal, $value:tt => $error:literal) => {{
                let mut row = v.clone();
                *row.pointer_mut($path).unwrap() = json!($value);
                assert_eq!(check(dir.path(), &row).unwrap_err().0, $error, $path);
            }};
        }
        reject!("/schema", "v2" => "Wrong audit schema");
        reject!("/human_signoff/custodian_did", "other" => "Signoff mismatch");
        reject!("/surfaces/0/name", "paid-proof" => "Incomplete audit scope");
        reject!("/surfaces/0/files", [] => "Missing audited files");
        reject!("/reviewers/0/family", "grok" => "Missing reviewer family");
        reject!("/reviewers/0/verdict", "HOLD" => "Review did not pass");
        reject!("/reviewers/0/model", " " => "Missing review model");
        reject!("/reviewers/0/authored_exclusion_confirmed", false => "Unconfirmed independence");
        reject!("/reviewers/0/report_sha256", "" => "Report digest mismatch");
        reject!("/reviewers/0/report_path", "source 📄.rs" => "Invalid report path");
        reject!("/reviewers/0/surfaces", ["admission"] => "Incomplete independent review");
        reject!("/reviewers/0/surfaces", [] => "Invalid review scope");
        reject!("/findings/0/status", "Open" => "Finding requires a fix");
        reject!("/findings/0/id", " \t" => "Missing finding id");
        reject!("/findings/0/regression_test", " " => "Missing regression test");
        reject!("/findings/0/severity", "Unknown" => "Finding requires a fix");
        let mut critical = v.clone();
        critical["findings"][0]["severity"] = json!("Critical");
        check(dir.path(), &critical).unwrap();
        critical["findings"][0]["regression_test"] = json!(" \t");
        assert_eq!(
            check(dir.path(), &critical).unwrap_err().0,
            "Missing regression test"
        );
        for name in ["ADMISSION", "AdMission", "admissions", "paidProof"] {
            reject!("/reviewers/0/surfaces", [name] => "Invalid review scope");
        }
        reject!("/reviewers/3/report_path", "docs/security-audit/reports/grok.md" => "Invalid report path");
        reject!("/reviewers", [] => "Invalid audit fields");
        let mut five = v["reviewers"].as_array().unwrap().clone();
        five.push(five[0].clone());
        reject!("/reviewers", five => "Invalid audit fields");
        reject!("/surfaces", [] => "Invalid audit fields");
        let mut extra = v;
        extra["reviewers"][0]["modelName"] = json!(true);
        let err = check(dir.path(), &extra).unwrap_err();
        assert_eq!(err.0, "Invalid audit fields");
    }

    #[test]
    fn report_path_case() {
        let (dir, mut v) = setup();
        let root = dir.path();
        let path = format!("{REPORTS}GrökReviews 📋.md");
        fs::write(root.join(&path), "deepseek").unwrap();
        v["reviewers"][3]["report_path"] = json!(path);
        assert_eq!(check(root, &v).unwrap().reviewers[3].report_path, path);
        let distinct = format!("{REPORTS}gro\u{308}k.md");
        fs::write(root.join(&distinct), "grok").unwrap();
        v["reviewers"][2]["report_path"] = json!(distinct);
        let accepted = check(root, &v).unwrap();
        assert_eq!(accepted.reviewers[2].report_path, distinct);
        assert_eq!(accepted.reviewers[3].report_path, path);

        // Match both the bytes and the digest, even on case-sensitive volumes.
        v["reviewers"][3]["report_sha256"] = v["reviewers"][2]["report_sha256"].clone();
        for (original, name) in [
            ("grok.md", "Grok.md"),
            ("grok.md", "GROK.MD"),
            ("grok.md", "gRoK.Md"),
            ("grök.md", "grÖk.md"),
        ] {
            let report = format!("{REPORTS}{original}");
            let alias = format!("{REPORTS}{name}");
            fs::write(root.join(&report), "grok").unwrap();
            fs::write(root.join(&alias), "grok").unwrap();
            v["reviewers"][2]["report_path"] = json!(report);
            v["reviewers"][3]["report_path"] = json!(alias);
            assert_eq!(
                check(root, &v).unwrap_err().0,
                "Invalid report path",
                "{name}"
            );
        }
    }

    #[test]
    fn report_file_identity() {
        let (dir, mut v) = setup();
        let root = dir.path();
        let path = format!("{REPORTS}grök.md");
        fs::write(root.join(&path), "grok").unwrap();
        v["reviewers"][2]["report_path"] = json!(path);
        v["reviewers"][3]["report_sha256"] = v["reviewers"][2]["report_sha256"].clone();
        fs::write(root.join(REPORTS).join("deepseek.md"), "grok").unwrap();
        check(root, &v).unwrap();
        for name in ["another.md", "gro\u{308}k.md"] {
            let alias = format!("{REPORTS}{name}");
            // APFS resolves the decomposed spelling directly. Use the same
            // file via a hard link where the two spellings are distinct.
            if !root.join(&alias).try_exists().unwrap() {
                fs::hard_link(root.join(&path), root.join(&alias)).unwrap();
            }
            v["reviewers"][3]["report_path"] = json!(alias);
            assert_eq!(
                check(root, &v).unwrap_err().0,
                "Reviewers share a report file"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn report_id_unavailable() {
        let device = File::open("NUL").unwrap();
        assert_eq!(
            windows_report_id(&device).unwrap_err().0,
            "Cannot identify audit report file"
        );
    }

    #[test]
    fn live_bytes() {
        let (dir, v) = setup();
        let root = dir.path();
        let error = || check(root, &v).unwrap_err().0;
        let file = root.join("source 📄.rs");
        fs::write(&file, b"sourcE").unwrap();
        assert_eq!(error(), "Source digest mismatch");
        // Windows evidence reads require the writer to be closed.
        File::create(&file)
            .unwrap()
            .set_len(FILE_LIMIT + 1)
            .unwrap();
        assert_eq!(error(), "Evidence exceeds 4 MiB");
        fs::remove_file(&file).unwrap();
        assert_eq!(error(), "Cannot read audit evidence");
        fs::create_dir(&file).unwrap();
        assert_eq!(error(), "Expected a regular file");
        fs::write(root.join(format!("{REPORTS}codex.md")), b"Codex").unwrap();
        assert_eq!(error(), "Report digest mismatch");
    }

    #[test]
    fn paths() {
        #[cfg(unix)]
        use std::os::unix::fs::{symlink as symlink_dir, symlink as symlink_file};
        #[cfg(windows)]
        use std::os::windows::fs::{symlink_dir, symlink_file};

        let (dir, mut v) = setup();
        let mut report = v.clone();
        for path in [
            "", "/a", "a//b", "./a", "a/../b", "a\\b", "C:/a", "x?", "a#", "[::1]", "grok.md.",
            "grok.md ", "dir./a", "dir /a",
        ] {
            report["reviewers"][2]["report_path"] = json!(format!("{REPORTS}{path}"));
            let err = check(dir.path(), &report).unwrap_err();
            assert_eq!(err.0, "Invalid evidence path", "{path}");
            v["surfaces"][0]["files"][0]["path"] = json!(path);
            let err = check(dir.path(), &v).unwrap_err();
            assert_eq!(err.0, "Invalid evidence path", "{path}");
        }
        symlink_dir(dir.path(), dir.path().join("link")).unwrap();
        v["surfaces"][0]["files"][0]["path"] = json!("link/source 📄.rs");
        let err = check(dir.path(), &v).unwrap_err();
        assert_eq!(err.0, "Cannot read audit evidence");
        symlink_file("grok.md", dir.path().join(REPORTS).join("link.md")).unwrap();
        report["reviewers"][2]["report_path"] = json!(format!("{REPORTS}link.md"));
        let err = check(dir.path(), &report).unwrap_err();
        assert_eq!(err.0, "Cannot read audit evidence");
    }

    #[test]
    fn fix_author() {
        let (dir, mut v) = setup();
        v["surfaces"][0]["fix_author_family"] = json!("codex");
        let error = "Incomplete independent review";
        assert_eq!(check(dir.path(), &v).unwrap_err().0, error);
        let rest = json!(&SURFACES[1..]);
        v["reviewers"][1]["surfaces"] = rest.clone();
        v["reviewers"][2]["surfaces"] = rest.clone();
        check(dir.path(), &v).unwrap();
        v["reviewers"][0]["surfaces"] = rest;
        assert_eq!(check(dir.path(), &v).unwrap_err().0, error);
    }

    #[test]
    fn follow_up() {
        let (dir, mut v) = setup();
        v["findings"][0]["status"] = json!("AcceptedFollowUp");
        v["findings"][0]["tracking_issue"] = json!("#22");
        for (severity, security, changed, ok) in [
            ("Critical", false, false, false),
            ("High", false, false, false),
            ("Medium", true, false, false),
            ("Medium", false, true, false),
            ("Medium", false, false, true),
            ("Low", true, true, true),
        ] {
            let f = &mut v["findings"][0];
            f["severity"] = json!(severity);
            f["security"] = json!(security);
            f["changed_code"] = json!(changed);
            let outcome = check(dir.path(), &v).err().map(|e| e.0);
            assert_eq!(outcome, (!ok).then_some("Finding requires a fix"));
        }
        v["findings"][0]["tracking_issue"] = json!(" ");
        let err = check(dir.path(), &v).unwrap_err();
        assert_eq!(err.0, "Missing tracking issue");
    }
}
