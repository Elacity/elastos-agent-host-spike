//! Offline review of a signed repository snapshot. Trust comes from the caller.
use crate::signature_envelope::{
    sign_envelope, verify_envelope, SignaturePolicy, MAX_REVIEW_BYTES, REVIEW_DOMAIN as DOMAIN,
};
use ed25519_dalek::SigningKey;
use elastos_identity::decode_did_key_public;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    fs::File,
    io::Read,
    path::Path,
};

const SCHEMA: &str = "elastos.security-audit.record/v1";
const SURFACES: [&str; 6] = [
    "admission",
    "confinement",
    "embedded-loader",
    "enclave-wipe",
    "paid-proof",
    "sign-in-and-updates",
];
/// What no review of these surfaces speaks for. A person reads it before signing.
pub const NOT_COVERED: &str = "messages between Homes";
const FAMILIES: [&str; 6] = ["claude", "codex", "deepseek", "gemini", "glm", "grok"];
/// A family that wrote more of a surface than this does not judge it.
const JUDGE_WROTE_AT_MOST: u8 = 10;
const REPORTS: &str = "docs/security-audit/reports/";
const SCOPE: &str = "docs/security-audit/SCOPE.json";
const TRUSTED: &str = "elastos/trusted-code.json";
/// The digest of the file lists in SCOPE.json, sorted, in the order of [`SURFACES`].
/// Only a deliberate change here can take a file out of the review. A file leaves when it
/// leaves the code, never because the record grew too large: then the record gets shorter
/// words or more room.
const REVIEWED: &str = "d9e6e6631b10e1cfd7321c76249094dec945d9379dae68ad2a1255762e699109";
/// Decision files that trusted-code.json cannot list, because they use `include!`.
const DECISIONS: [&str; 2] = [
    "elastos/crates/elastos-server/src/api/capsule_inventory/preparation.rs",
    "elastos/crates/elastos-server/src/api/gateway.rs",
];
/// Findings that must be closed, whatever severity they carry.
const MUST_BE_CLOSED: [&str; 3] = [
    "capability state and key rotation are not restart safe",
    "i/o bridge line reads are not bounded while reading",
    "whole-object carrier fetch replies are held in memory",
];
/// The one security finding of medium severity that may stay open. It describes how
/// Runtime and the programs it starts divide their work, and the signer accepts it by name.
const HOST_PLANE_NOTE: &str = "Runtime owns Carrier admission";
const FILE_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecurityAuditRecordV1 {
    pub schema: String,
    /// The commit every family reviewed, in lowercase hex.
    pub commit: String,
    pub surfaces: [AuditedSurfaceV1; 6],
    pub reviewers: Vec<ReviewerAttestationV1>,
    /// Families that were asked and declined to review.
    pub declined: Vec<String>,
    pub findings: Vec<AuditFindingV1>,
    pub human_signoff: HumanSignoffV1,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditedSurfaceV1 {
    pub name: String,
    pub files: Vec<FileDigestV1>,
}

/// The path of a file and the SHA-256 of its bytes, as a list of two texts. A record holds
/// hundreds of them, so it does not repeat the names of the two fields for each.
#[derive(Debug, Serialize, Deserialize)]
pub struct FileDigestV1(pub String, pub String);

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewerAttestationV1 {
    pub family: String,
    pub model: String,
    pub verdict: String,
    pub read: Vec<SurfaceReadV1>,
    pub report_path: String,
    pub report_sha256: String,
}

/// One surface that a family read, and what the family itself wrote there.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceReadV1 {
    pub surface: String,
    /// Its share of the product code, in percent.
    pub written_percent: u8,
    /// It wrote a repair of a finding of this review there.
    pub repaired: bool,
}

impl SurfaceReadV1 {
    /// Only a family that did not write the code can judge it.
    pub fn is_judge(&self) -> bool {
        self.written_percent <= JUDGE_WROTE_AT_MOST && !self.repaired
    }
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

impl SecurityAuditRecordV1 {
    /// Every family that read `surface`, with what it wrote there.
    pub fn readers<'a>(
        &'a self,
        surface: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a SurfaceReadV1)> {
        self.reviewers.iter().flat_map(move |r| {
            let rows = r.read.iter().filter(move |row| row.surface == surface);
            rows.map(|row| (r.family.as_str(), row))
        })
    }

    /// The families whose PASS counts for `surface`.
    fn judges<'a>(&'a self, surface: &'a str) -> impl Iterator<Item = &'a str> {
        let judges = self.readers(surface).filter(|(_, row)| row.is_judge());
        judges.map(|(family, _)| family)
    }

    /// What a person reads before signing cannot move the cursor or hide text.
    fn is_printable(&self) -> bool {
        let clean = |text: &str| !text.chars().any(|c| c.is_control() || is_direction_mark(c));
        let mut reports = self.reviewers.iter();
        reports.all(|r| clean(&r.model) && clean(&r.report_path))
            && self.findings.iter().all(|f| {
                [&f.regression_test, &f.tracking_issue]
                    .into_iter()
                    .flatten()
                    .chain([&f.id])
                    .all(|text| clean(text))
            })
    }
}

/// Marks that reorder the text around them on a screen.
fn is_direction_mark(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{2028}' | '\u{2029}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub fn sign_audit_record(
    key: &SigningKey,
    record: &SecurityAuditRecordV1,
) -> Result<Vec<u8>, AuditRecordError> {
    const LARGE: AuditRecordError = AuditRecordError("Audit record is too large to sign");
    let mut bytes = vec![0; MAX_REVIEW_BYTES];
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
pub(crate) fn open(root: &Path, name: &str) -> std::io::Result<File> {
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

fn squeezed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn leading_word(value: &str) -> &str {
    value
        .trim_start()
        .split(|c: char| !c.is_alphanumeric())
        .next()
        .unwrap_or("")
}

/// Whether a line gives a severity other than Low or Medium, in any of the forms
/// people use: a field, a heading, a list item or a table cell.
fn is_urgent(line: &str) -> bool {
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
    unsafe_field
        || (clean.contains('|') && clean.split('|').any(|cell| serious(leading_word(cell))))
        || clean.split(['[', ']', '(', ')']).any(|field| {
            // Allow status notes after a label, but keep "High throughput" as prose.
            let severity = field.split([',', ':', ';', '—', '–']).next().unwrap_or("");
            serious(severity.split(" - ").next().unwrap_or(""))
        })
        || label
            .split([':', ']', ')', '—', '–', '-'])
            .next()
            .is_some_and(|s| serious(s.trim_start_matches(['[', '('])))
}

/// Every entry under `## Open Findings` has a heading and one severity, is neither Critical
/// nor High, and is accepted by name in the signed record. A Critical or High in any other
/// form refuses too.
fn closed(root: &Path, findings: &[AuditFindingV1]) -> Result<(), AuditRecordError> {
    let bytes = read(root, "SECURITY.md")?.bytes;
    let text =
        std::str::from_utf8(&bytes).map_err(|_| AuditRecordError("Invalid SECURITY.md text"))?;
    let (mut found, mut active, mut urgent) = (false, false, false);
    let mut fence: Option<(char, usize)> = None;
    let mut open: Vec<(String, Vec<String>)> = Vec::new();
    for raw in text.lines() {
        let line = squeezed(raw);
        // Four columns make a line code, and so does a fence: neither can end the section.
        let indent = raw.len() - raw.trim_start_matches(' ').len();
        let indented = indent > 3 || raw[indent..].starts_with('\t');
        let code = indented || fence.is_some();
        let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = mark.map_or(0, |mark| line.chars().take_while(|c| *c == mark).count());
        // A backtick after the opening run makes the line text, not a fence.
        let opens = !indented && run > 2 && (mark != Some('`') || !line[run..].contains('`'));
        match (fence, mark) {
            (None, Some(mark)) if opens => fence = Some((mark, run)),
            (Some((begun, length)), Some(mark))
                if !indented && mark == begun && run >= length && run == line.chars().count() =>
            {
                fence = None
            }
            _ => (),
        }
        require(
            !active || !line.contains("<!--"),
            "Open Findings hides text in a comment",
        )?;
        let lower = line.to_ascii_lowercase();
        if !code && (lower.starts_with("# ") || lower.starts_with("## ")) {
            active = lower.trim_matches(['#', ' ']) == "open findings";
            found |= active;
            continue;
        }
        if !active {
            continue;
        }
        urgent |= fence.is_none() && is_urgent(&lower);
        let required = MUST_BE_CLOSED.iter().any(|title| lower.contains(title));
        require(!required, "A required fix is still open")?;
        if let Some(title) = line.strip_prefix("### ") {
            open.push((title.trim_end_matches(['#', ' ']).to_string(), Vec::new()));
        } else if let Some(severity) = lower.strip_prefix("**severity:**") {
            let word = severity.split_whitespace().next().unwrap_or("");
            let entry = open.last_mut();
            entry
                .ok_or(AuditRecordError("An open finding has no heading"))?
                .1
                .push(word.to_string());
        } else {
            let numbered = lower.trim_start_matches(|c: char| c.is_ascii_digit());
            let item = lower.starts_with(['-', '*', '+'])
                || (numbered.len() < lower.len() && numbered.starts_with(['.', ')']));
            require(!item || !open.is_empty(), "An open finding has no heading")?;
        }
    }
    require(fence.is_none(), "Unclosed code block in SECURITY.md")?;
    require(found, "Missing Open Findings section")?;
    for (title, severity) in open {
        let [severity] = severity.as_slice() else {
            return Err(AuditRecordError("An open finding has no clear severity"));
        };
        match severity.as_str() {
            "critical" | "high" => {
                return Err(AuditRecordError("A Critical or High finding is open"))
            }
            "low" => (),
            // This section lists findings that affect security, so no other Medium may stay.
            "medium" if title == HOST_PLANE_NOTE => (),
            "medium" => return Err(AuditRecordError("A Medium finding is open")),
            _ => return Err(AuditRecordError("An open finding has no clear severity")),
        }
        let accepted = findings.iter().any(|f| {
            f.id == title
                && f.status == "AcceptedFollowUp"
                && f.severity.eq_ignore_ascii_case(severity)
        });
        require(
            accepted,
            "An open finding is not accepted in the signed record",
        )?;
    }
    require(!urgent, "A required fix is still open")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Scope {
    admission: Vec<String>,
    confinement: Vec<String>,
    embedded_loader: Vec<String>,
    enclave_wipe: Vec<String>,
    paid_proof: Vec<String>,
    sign_in_and_updates: Vec<String>,
    /// Trusted files that belong to no surface, each named under its reason.
    outside: Outside,
}

type Outside = BTreeMap<String, Vec<String>>;
/// The sorted files of each surface, and the trusted files outside of them by reason.
type ScopeLists = ([Vec<String>; 6], Outside);

#[derive(Deserialize)]
struct Trusted {
    schema: String,
    files: Vec<String>,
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

/// The files each surface must cover, in the order of [`SURFACES`]. A trusted-code
/// file that belongs to a surface but is not listed there is refused, and so is one
/// that stands neither in a surface nor in the list of files outside.
fn coverage(
    root: &Path,
    manifest: &[u8],
    inventory: &[u8],
) -> Result<ScopeLists, AuditRecordError> {
    let object = |bytes: &[u8]| bytes.trim_ascii_start().starts_with(b"{");
    require(object(manifest), "Expected a scope object")?;
    require(object(inventory), "Expected a trusted code object")?;
    let scope: Scope = serde_json::from_slice(manifest)
        .map_err(|_| AuditRecordError("Invalid audit scope fields"))?;
    let trusted: Trusted = serde_json::from_slice(inventory)
        .map_err(|_| AuditRecordError("Invalid trusted code fields"))?;
    require(
        trusted.schema == "elastos.trusted-code/v1",
        "Unknown trusted code schema",
    )?;
    require(!trusted.files.is_empty(), "Empty trusted code list")?;
    require(trusted.files.len() <= 1024, "Too many trusted files")?;
    let mut groups = [
        scope.admission,
        scope.confinement,
        scope.embedded_loader,
        scope.enclave_wipe,
        scope.paid_proof,
        scope.sign_in_and_updates,
    ];
    // Crate prefixes omit elastos/crates/elastos-. Keep this policy independent of SCOPE.json.
    let prefixes: [&str; 6] = [
        "bundle-identity runtime/src/signature/ server/src/bundle_admission
         server/src/release_closure server/src/release_program server/src/installed_release
         server/src/provider_install
         server/src/bundle_revocation server/src/api/gateway_home_publisher_trust
         server/src/provider_claims server/src/stage_cmd
         server/src/agent_admission server/src/runtime.rs server/src/loader_census
         server/src/runtime_activation_end.rs server/src/runtime_retention.rs server/src/api/gateway_home_apps.rs
         server/src/app_catalog server/src/app_install server/src/third_party_install
         server/src/app_update_news server/src/api/gateway_app_news
         server/src/marketplace_capsule server/src/carrier_bundle_transfer
         server/src/connection_module server/src/carrier_module server/src/api/gateway_home_connection
         server/src/connection_lines server/src/carrier_lines
         server/src/connection_addresses server/src/connection_pass direct-line/
         server/src/api/gateway_marketplace_capsules",
        "runtime/src/provider/ provider-fence/ component-worker/ compile-threads/ common/src/worker_load
         common/src/local_engine
         compute/src/providers/component/worker.rs server/src/server_infra
         compute/src/providers/component/app_bus.rs compute/src/providers/component/app_bus/ server/src/worker_
         compute/src/providers/space_program.rs server/src/built_webspaces/
         server/src/confine_helper",
        "module-record/ elastos/tests/fixtures/module-record-guest/",
        "server/src/enclave/ server/src/home_key_custody server/src/wallet_key_custody
         server/src/home_key_slot server/src/home_key_store
         server/src/home_secrets server/src/home_opens_itself server/src/api/browser_profile_reset/
         server/src/key_keeper/
         server/src/api/gateway_guest_saves",
        "protected-content- server/src/protected_content_ server/src/access_gate
         server/src/runtime.rs server/src/runtime_activation_end.rs server/src/runtime_retention.rs
         compute/src/providers/component/access.rs
         server/src/paid_witness server/src/api/gateway_paid_witness",
        "identity/ auth/ runtime/src/capability/ runtime/src/session/ runtime/src/auth
         server/src/auth server/src/home_audit server/src/audit_record server/src/crypto server/src/signature_envelope
         server/src/update server/src/api/auth_ server/src/api/recovery_kit_password server/src/api/middleware
         server/src/recovery_kit_transfer server/src/api/gateway_local_control
         server/src/api/gateway_passkey_ server/src/api/gateway_wallet_signin
         server/src/api/gateway_walletconnect server/src/api/gateway_phone_wallet phone-wallet/
         server/src/api/routes.rs server/src/api/routes/
         server/src/capsule_record server/src/setup.rs server/src/setup/ common/src/localhost.rs
         server/src/provider_resource server/src/resource_bridge
         server/src/api/gateway_home_system.rs server/src/api/handlers/provider
         server/src/api/gateway_home_desktop_objects.rs server/src/api/gateway_home_layout_targets.rs
         server/src/api/handlers/storage server/src/api/handlers/namespace
         server/src/api/home_lock_gateway server/src/api/home_key_store_gateway
         server/src/api/gateway_home_token server/src/api/gateway_home_device_grant
         server/src/api/gateway_home_session_cookies server/src/api/gateway_home_signed_in
         server/src/api/gateway_home_known_homes
         server/src/api/gateway_home_cli_mint server/src/api/gateway_home_key_command
         server/src/api/gateway_frontdoor
         server/src/api/gateway_home_update server/src/api/gateway_update_notice
         server/src/api/handlers/capability
         server/src/api/handlers/settle server/src/api/handlers/attach
         server/src/principal_did server/src/app_grant_id",
    ];
    for (paths, rules) in groups.iter_mut().zip(prefixes) {
        require(!paths.is_empty(), "Empty audit surface")?;
        require(paths.len() <= 256, "Too many files on one surface")?;
        paths.sort_unstable();
        let unique = paths.windows(2).all(|pair| pair[0] != pair[1]);
        require(unique, "Duplicate audit path")?;
        for path in paths.iter() {
            read(root, path)?;
        }
        for file in &trusted.files {
            let relative = file.strip_prefix("elastos/crates/elastos-").unwrap_or(file);
            if rules
                .split_ascii_whitespace()
                .any(|p| relative.starts_with(p))
            {
                require(
                    paths.binary_search(file).is_ok(),
                    "Trusted file missing from its surface",
                )?;
            }
        }
    }
    for decision in DECISIONS {
        require(
            groups[0].iter().any(|p| p == decision),
            "Missing admission decision file",
        )?;
    }
    let mut outside = scope.outside;
    outside.values_mut().for_each(|files| files.sort_unstable());
    let mut named: Vec<&String> = outside.values().flatten().collect();
    named.sort_unstable();
    let mut left_over: Vec<&String> = trusted.files.iter().collect();
    left_over.retain(|file| !groups.iter().any(|paths| paths.binary_search(file).is_ok()));
    left_over.sort_unstable();
    require(
        left_over == named,
        "A trusted file has no place in the scope",
    )?;
    Ok((groups, outside))
}

/// How many trusted files stand in no surface, by reason. For a checked record these
/// are the lists that this program carries.
pub fn outside(root: &Path) -> Result<Vec<(String, usize)>, AuditRecordError> {
    let lists = coverage(root, &read(root, SCOPE)?.bytes, &read(root, TRUSTED)?.bytes)?;
    require(
        scope_digest(&lists) == REVIEWED,
        "Audit scope membership changed",
    )?;
    let rows = lists.1.into_iter();
    Ok(rows.map(|(reason, files)| (reason, files.len())).collect())
}

fn scope_digest(scope: &ScopeLists) -> String {
    let lists = serde_json::to_vec(scope).unwrap_or_default();
    hex::encode(Sha256::digest(lists))
}

pub fn verify_signed_audit_record(
    envelope_bytes: &[u8],
    pins: &[&str],
    root: &Path,
) -> Result<SecurityAuditRecordV1, AuditRecordError> {
    verify_record(envelope_bytes, pins, root, REVIEWED)
}

fn verify_record(
    envelope_bytes: &[u8],
    pins: &[&str],
    root: &Path,
    scope_pin: &str,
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
    check_record(&payload, &signer, root, scope_pin)
}

/// Everything but the signature: the record that `signer` signs, or is about to
/// sign, holds for the files under `root`.
pub fn check_audit_record(
    payload: &[u8],
    signer: &str,
    root: &Path,
) -> Result<SecurityAuditRecordV1, AuditRecordError> {
    check_record(payload, signer, root, REVIEWED)
}

fn check_record(
    payload: &[u8],
    signer: &str,
    root: &Path,
    scope_pin: &str,
) -> Result<SecurityAuditRecordV1, AuditRecordError> {
    let record: SecurityAuditRecordV1 =
        serde_json::from_slice(payload).map_err(|_| AuditRecordError("Invalid audit fields"))?;
    require(record.schema == SCHEMA, "Wrong audit schema")?;
    let hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
    let commit = record.commit.len() == 40 && record.commit.chars().all(hex);
    require(commit, "Invalid reviewed commit")?;
    require(record.is_printable(), "Audit record has unprintable text")?;
    let signoff = &record.human_signoff;
    require(signer == signoff.custodian_did, "Signoff mismatch")?;
    require(decode_did_key_public(signer).is_ok(), "Invalid signoff key")?;
    let reviewers = &record.reviewers;
    let mut reports = HashSet::new();
    let mut report_files = HashSet::new();
    let mut families = HashSet::new();
    for r in reviewers {
        let family = FAMILIES.iter().find(|f| **f == r.family);
        let once = family.is_some_and(|f| families.insert(*f));
        require(once, "Invalid reviewer family")?;
        require(r.verdict == "PASS", "Review did not pass")?;
        require(!r.model.trim().is_empty(), "Missing review model")?;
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
        let text = std::str::from_utf8(&report.bytes)
            .map_err(|_| AuditRecordError("A report is not text"))?;
        let title = format!("# SEC-AUD / {}", r.family);
        let own = text.lines().next() == Some(title.as_str());
        require(own, "A report belongs to another family")?;
        let named = text.contains(&record.commit);
        require(named, "A report does not name the reviewed commit")?;
        let known = r.read.iter().enumerate().all(|(index, row)| {
            SURFACES.contains(&row.surface.as_str())
                && row.written_percent <= 100
                && r.read[..index]
                    .iter()
                    .all(|other| other.surface != row.surface)
        });
        require(known && !r.read.is_empty(), "Invalid review scope")?;
    }
    // A family either reviews or declines, and no family is named twice.
    let declined = record.declined.iter().all(|name| {
        let family = FAMILIES.iter().find(|f| *f == name);
        family.is_some_and(|f| families.insert(*f))
    });
    require(declined, "Invalid declined family")?;
    let surfaces = &record.surfaces;
    let names = surfaces.each_ref().map(|s| s.name.as_str());
    let complete = SURFACES.iter().all(|s| names.contains(s));
    require(complete, "Incomplete audit scope")?;
    let scope = coverage(root, &read(root, SCOPE)?.bytes, &read(root, TRUSTED)?.bytes)?;
    require(
        scope_digest(&scope) == scope_pin,
        "Audit scope membership changed",
    )?;
    let mut missing: HashSet<_> = record
        .findings
        .iter()
        .filter(|f| matches!(f.severity.as_str(), "Critical" | "High"))
        .filter_map(|f| f.regression_test.as_deref())
        .collect();
    for s in surfaces {
        require(!s.files.is_empty(), "Missing audited files")?;
        let mut signed: Vec<&str> = s.files.iter().map(|f| f.0.as_str()).collect();
        signed.sort_unstable();
        let expected = SURFACES
            .iter()
            .zip(&scope.0)
            .find(|(name, _)| **name == s.name);
        let same = expected.is_some_and(|(_, paths)| signed.iter().eq(paths.iter()));
        require(same, "Audited files differ from the audit scope")?;
        for FileDigestV1(path, sha256) in &s.files {
            let source = read(root, path)?;
            require(source.digest() == *sha256, "Source digest mismatch")?;
            if !missing.is_empty() && path.ends_with(".rs") {
                let text = std::str::from_utf8(&source.bytes)
                    .map_err(|_| AuditRecordError("Invalid Rust source text"))?;
                find_tests(path, text, &mut missing);
            }
        }
        require(
            record.judges(&s.name).count() >= 2,
            "Incomplete independent review",
        )?;
    }
    for f in &record.findings {
        require(!f.id.trim().is_empty(), "Missing finding id")?;
        let present = |s: &Option<String>| s.as_ref().is_some_and(|v| !v.trim().is_empty());
        let medium = (!f.security && !f.changed_code) || f.id == HOST_PLANE_NOTE;
        let follow = f.severity == "Low" || (f.severity == "Medium" && medium);
        match (f.status.as_str(), f.severity.as_str()) {
            ("Fixed", "Critical" | "High") => {
                require(present(&f.regression_test), "Missing regression test")?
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
    closed(root, &record.findings)?;
    Ok(record)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::signature_envelope::sign_envelope;
    use elastos_identity::encode_signing_key_did as did;
    use serde_json::{json, Value};
    use std::fs;
    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    fn said(family: &str) -> String {
        format!("# SEC-AUD / {family}\n{COMMIT}")
    }
    /// The digest that a program with this scope would carry.
    fn pin(root: &Path) -> String {
        let bytes = |name| read(root, name).map(|file| file.bytes);
        let scope = bytes(SCOPE).and_then(|scope| coverage(root, &scope, &bytes(TRUSTED)?));
        scope.map_or_else(|_| REVIEWED.to_string(), |scope| scope_digest(&scope))
    }
    fn key() -> SigningKey {
        SigningKey::from_bytes(&[61; 32])
    }
    pub(crate) fn setup() -> (tempfile::TempDir, Value) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("SECURITY.md"), "## Open Findings").unwrap();
        fs::create_dir_all(root.join(REPORTS)).unwrap();
        let path = "source 📄.rs";
        let paths = [&[path][..], &DECISIONS].concat();
        for path in &paths {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), b"source").unwrap();
        }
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
        let files = paths
            .iter()
            .map(|path| {
                let bytes = fs::read(root.join(path)).unwrap();
                json!([path, hex::encode(Sha256::digest(bytes))])
            })
            .collect::<Vec<_>>();
        let surfaces = SURFACES.map(|name| json!({"name":name,"files":files}));
        let read =
            SURFACES.map(|name| json!({"surface":name,"written_percent":0,"repaired":false}));
        let scope = SURFACES.map(|name| (name.to_string(), json!(paths)));
        let mut scope = Value::from_iter(scope);
        scope["outside"] = json!({});
        fs::write(root.join(SCOPE), scope.to_string()).unwrap();
        let trusted = json!({"schema":"elastos.trusted-code/v1","files":[path]});
        fs::write(root.join(TRUSTED), trusted.to_string()).unwrap();
        let reviewers = ["gemini", "codex", "grok", "deepseek"].map(|family| {
            let report = format!("{REPORTS}{family}.md");
            let text = said(family);
            fs::write(root.join(&report), &text).unwrap();
            json!({"family":family,"model":"Review: v1 📋","verdict":"PASS","read":read,
                "report_path":report,
                "report_sha256":hex::encode(Sha256::digest(text))})
        });
        let v = json!({"schema":SCHEMA,"commit":COMMIT,"surfaces":surfaces,"reviewers":reviewers,"declined":[],
            "human_signoff":{"custodian_did":did(&key())},"findings":[{"id":"A: 1","severity":"High",
            "status":"Fixed","regression_test":"tests::case","tracking_issue":null,"security":true,"changed_code":true}]});
        (dir, v)
    }

    pub(crate) fn check(root: &Path, v: &Value) -> Result<SecurityAuditRecordV1, AuditRecordError> {
        let payload = serde_json::to_vec(v).unwrap();
        let signed = sign_envelope(&key(), &payload, "elastos.security-audit.v1").unwrap();
        verify_record(&signed, &[&did(&key())], root, &pin(root))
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
        let serious = "A Critical or High finding is open";
        let (unclear, untitled) = (
            "An open finding has no clear severity",
            "An open finding has no heading",
        );
        for (finding, refusal) in [
            (
                "### New name\n**Severity:** Critical\n**Status:** Open",
                serious,
            ),
            ("### Other\n**Severity:** hIgH", serious),
            ("- [HIGH] Another finding", untitled),
            ("### Name (Critical)", unclear),
            ("### Critical: new issue", unclear),
            (
                "~~~\n## Resolved Findings\n~~~\n### Still open\nSeverity: High",
                unclear,
            ),
            ("### Another\nSeverity = HIGH", unclear),
            ("### Another\nSeverity: unknown", unclear),
            ("- Issue 5: Severity: High", untitled),
            ("| New | Critical | Open |", "A required fix is still open"),
            (
                "### Low\nSeverity: Low\n### New\n**Severity**: **High**",
                unclear,
            ),
        ] {
            assert_eq!(verify(finding), Some(refusal), "{finding}");
        }
        assert_eq!(verify("```md\nSeverity: High\n```"), None);
        assert_eq!(verify("~~~"), Some("Unclosed code block in SECURITY.md"));
        // An accepted Low entry does not cover a High that its text names in another form.
        let mut record = record;
        let low = json!({"id":"High throughput","severity":"Low","status":"AcceptedFollowUp",
            "regression_test":null,"tracking_issue":"#5","security":true,"changed_code":false});
        record["findings"].as_array_mut().unwrap().push(low);
        for (more, refusal) in [
            ("", None),
            (
                "| New | Critical | Open |",
                Some("A required fix is still open"),
            ),
            ("Severity: High", Some("A required fix is still open")),
        ] {
            let text = format!("## Open Findings\n### High throughput\n**Severity:** Low\n{more}");
            fs::write(dir.path().join("SECURITY.md"), text).unwrap();
            let refused = check(dir.path(), &record).err().map(|e| e.0);
            assert_eq!(refused, refusal, "{more}");
        }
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
        let (dir, mut record) = setup();
        let low = json!({"id":"Slow requests","severity":"Low","status":"AcceptedFollowUp",
            "regression_test":null,"tracking_issue":"#5","security":true,"changed_code":false});
        record["findings"].as_array_mut().unwrap().push(low);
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
            // The words stand under an accepted Low entry, so only they can refuse.
            let words = finding.trim_start_matches("### ");
            let severity = if words.starts_with("**Severity:**") {
                ""
            } else {
                "**Severity:** Low\n"
            };
            let text = format!("## Open Findings\n### Slow requests\n{severity}{words}");
            fs::write(dir.path().join("SECURITY.md"), text).unwrap();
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
            surface["files"][0][1] = json!(hex::encode(Sha256::digest(source)));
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
            surface["files"][0][1] = json!(hex::encode(Sha256::digest([255])));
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
        let scope = pin(dir.path());
        let verify = |b: &[u8], pins: &[&str]| verify_record(b, pins, dir.path(), &scope);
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
        record.schema = "x".repeat(MAX_REVIEW_BYTES + 1);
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
        for commit in [
            "",
            "0123456789ABCDEF0123456789abcdef01234567",
            "0123456789abcdef",
        ] {
            reject!("/commit", commit => "Invalid reviewed commit");
        }
        let other = "f".repeat(40);
        reject!("/commit", other => "A report does not name the reviewed commit");
        for text in ["a\u{1b}[2J", "a\nb", "a\u{202e}b"] {
            reject!("/reviewers/1/model", text => "Audit record has unprintable text");
            reject!("/findings/0/id", text => "Audit record has unprintable text");
            reject!("/findings/0/regression_test", text => "Audit record has unprintable text");
            reject!("/findings/0/tracking_issue", text => "Audit record has unprintable text");
        }
        reject!("/human_signoff/custodian_did", "other" => "Signoff mismatch");
        reject!("/surfaces/0/name", "paid-proof" => "Incomplete audit scope");
        reject!("/surfaces/0/files", [] => "Missing audited files");
        for file in [
            json!(["a"]),
            json!(["a", "b", "c"]),
            json!(["a", null]),
            json!({"path": "a", "sha256": "b"}),
        ] {
            reject!("/surfaces/0/files/0", file => "Invalid audit fields");
        }
        reject!("/reviewers/0/family", "grok" => "A report belongs to another family");
        reject!("/reviewers/0/verdict", "HOLD" => "Review did not pass");
        reject!("/reviewers/0/model", " " => "Missing review model");
        reject!("/reviewers/0/report_sha256", "" => "Report digest mismatch");
        reject!("/reviewers/0/report_path", "source 📄.rs" => "Invalid report path");
        reject!("/reviewers/0/read", [] => "Invalid review scope");
        reject!("/reviewers/0/read/0/written_percent", 256 => "Invalid audit fields");
        reject!("/reviewers/0/read/0/written_percent", null => "Invalid audit fields");
        reject!("/reviewers/0/read/0/repaired", null => "Invalid audit fields");
        reject!("/findings/0/status", "Open" => "Finding requires a fix");
        reject!("/findings/0/id", "  " => "Missing finding id");
        reject!("/findings/0/regression_test", " " => "Missing regression test");
        reject!("/findings/0/severity", "Unknown" => "Finding requires a fix");
        let mut critical = v.clone();
        critical["findings"][0]["severity"] = json!("Critical");
        check(dir.path(), &critical).unwrap();
        critical["findings"][0]["regression_test"] = json!("  ");
        assert_eq!(
            check(dir.path(), &critical).unwrap_err().0,
            "Missing regression test"
        );
        for name in ["ADMISSION", "AdMission", "admissions", "paidProof"] {
            reject!("/reviewers/0/read/0/surface", name => "Invalid review scope");
        }
        reject!("/reviewers/3/report_path", "docs/security-audit/reports/grok.md" => "Invalid report path");
        reject!("/reviewers", [] => "Incomplete independent review");
        let mut five = v["reviewers"].as_array().unwrap().clone();
        five.push(five[0].clone());
        reject!("/reviewers", five => "Invalid reviewer family");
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
        fs::write(root.join(&path), said("deepseek")).unwrap();
        v["reviewers"][3]["report_path"] = json!(path);
        assert_eq!(check(root, &v).unwrap().reviewers[3].report_path, path);
        let distinct = format!("{REPORTS}gro\u{308}k.md");
        fs::write(root.join(&distinct), said("grok")).unwrap();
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
            fs::write(root.join(&report), said("grok")).unwrap();
            fs::write(root.join(&alias), said("grok")).unwrap();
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
        fs::write(root.join(&path), said("grok")).unwrap();
        v["reviewers"][2]["report_path"] = json!(path);
        check(root, &v).unwrap();
        v["reviewers"][3]["report_sha256"] = v["reviewers"][2]["report_sha256"].clone();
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
        let scope_file = dir.path().join(SCOPE);
        let mut scope: Value = serde_json::from_slice(&fs::read(&scope_file).unwrap()).unwrap();
        let mut scoped = |path: &str| {
            scope["admission"][0] = json!(path);
            fs::write(&scope_file, scope.to_string()).unwrap();
        };
        for path in [
            "", "/a", "a//b", "./a", "a/../b", "a\\b", "C:/a", "x?", "a#", "[::1]", "grok.md.",
            "grok.md ", "dir./a", "dir /a",
        ] {
            report["reviewers"][2]["report_path"] = json!(format!("{REPORTS}{path}"));
            let err = check(dir.path(), &report).unwrap_err();
            assert_eq!(err.0, "Invalid evidence path", "{path}");
            v["surfaces"][0]["files"][0][0] = json!(path);
            scoped(path);
            let err = check(dir.path(), &v).unwrap_err();
            assert_eq!(err.0, "Invalid evidence path", "{path}");
        }
        symlink_dir(dir.path(), dir.path().join("link")).unwrap();
        v["surfaces"][0]["files"][0][0] = json!("link/source 📄.rs");
        scoped("link/source 📄.rs");
        let err = check(dir.path(), &v).unwrap_err();
        assert_eq!(err.0, "Cannot read audit evidence");
        symlink_file("grok.md", dir.path().join(REPORTS).join("link.md")).unwrap();
        report["reviewers"][2]["report_path"] = json!(format!("{REPORTS}link.md"));
        let err = check(dir.path(), &report).unwrap_err();
        assert_eq!(err.0, "Cannot read audit evidence");
    }

    #[test]
    fn signed_files_match_the_scope() {
        let (dir, v) = setup();
        let root = dir.path();
        let differ = "Audited files differ from the audit scope";
        let mut row = v.clone();
        row["surfaces"][1]["files"].as_array_mut().unwrap().pop();
        assert_eq!(check(root, &row).unwrap_err().0, differ);
        let mut row = v.clone();
        let files = row["surfaces"][1]["files"].as_array_mut().unwrap();
        files.push(files[0].clone());
        assert_eq!(check(root, &row).unwrap_err().0, differ);
        let trusted = root.join(TRUSTED);
        let listed = fs::read(&trusted).unwrap();
        let file = "elastos/crates/elastos-server/src/enclave/key.rs";
        let more = json!({"schema":"elastos.trusted-code/v1","files":[file]});
        fs::write(&trusted, more.to_string()).unwrap();
        assert_eq!(
            check(root, &v).unwrap_err().0,
            "Trusted file missing from its surface"
        );
        fs::write(&trusted, listed).unwrap();
        check(root, &v).unwrap();
        fs::remove_file(root.join(SCOPE)).unwrap();
        assert_eq!(check(root, &v).unwrap_err().0, "Cannot read audit evidence");
    }

    #[test]
    fn two_families_that_did_not_write_an_area_judge_it() {
        let (dir, mut v) = setup();
        let mut read = |shares: &[(usize, u8, bool)]| {
            for (index, reviewer) in v["reviewers"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .enumerate()
            {
                let mut rows = reviewer["read"].as_array().unwrap().clone();
                rows.retain(|row| row["surface"] != "admission");
                for (_, percent, repaired) in shares.iter().filter(|share| share.0 == index) {
                    rows.push(json!({"surface":"admission","written_percent":percent,"repaired":repaired}));
                }
                reviewer["read"] = json!(rows);
            }
            check(dir.path(), &v).err().map(|e| e.0)
        };
        let error = Some("Incomplete independent review");
        assert_eq!(read(&[(0, 10, false), (3, 0, false)]), None);
        assert_eq!(
            read(&[(0, 10, false), (1, 62, true), (2, 32, false), (3, 0, false)]),
            None
        );
        // One percent too much, a repair, one judge alone, nobody.
        assert_eq!(read(&[(0, 11, false), (3, 0, false)]), error);
        assert_eq!(read(&[(0, 0, true), (3, 0, false)]), error);
        assert_eq!(read(&[(3, 0, false)]), error);
        assert_eq!(read(&[]), error);
        // The same family twice is one judge, and the entry is refused.
        let invalid = Some("Invalid review scope");
        assert_eq!(
            read(&[(0, 0, false), (0, 0, false), (3, 0, false)]),
            invalid
        );
        assert_eq!(
            read(&[(0, 101, false), (2, 0, false), (3, 0, false)]),
            invalid
        );
    }

    #[test]
    fn any_families_of_the_closed_list_can_review() {
        let (dir, v) = setup();
        let with = |names: &[&str]| {
            let mut row = v.clone();
            let reviewers = row["reviewers"].as_array_mut().unwrap();
            reviewers.truncate(names.len());
            for (reviewer, name) in reviewers.iter_mut().zip(names) {
                let text = said(name);
                let path = reviewer["report_path"].as_str().unwrap();
                fs::write(dir.path().join(path), &text).unwrap();
                reviewer["family"] = json!(name);
                reviewer["report_sha256"] = json!(hex::encode(Sha256::digest(text)));
            }
            check(dir.path(), &row).err().map(|e| e.0)
        };
        assert_eq!(with(&["claude", "glm"]), None);
        assert_eq!(with(&["gemini", "grok", "deepseek"]), None);
        assert_eq!(with(&["claude"]), Some("Incomplete independent review"));
        for names in [
            &["claude", "claude"][..],
            &["claude", "Claude"],
            &["claude", "human"],
        ] {
            assert_eq!(with(names), Some("Invalid reviewer family"));
        }
    }

    #[test]
    fn a_report_counts_only_for_the_family_in_its_title() {
        let (dir, v) = setup();
        let other = Some("A report belongs to another family");
        let mut renamed = v.clone();
        renamed["reviewers"][0]["family"] = json!("claude");
        assert_eq!(check(dir.path(), &renamed).err().map(|e| e.0), other);
        let path = dir.path().join(format!("{REPORTS}gemini.md"));
        for text in [
            format!("# SEC-AUD / codex\n{COMMIT}"),
            format!("# SEC-AUD / gemini and codex\n{COMMIT}"),
            format!("\n# SEC-AUD / gemini\n{COMMIT}"),
            COMMIT.to_string(),
        ] {
            fs::write(&path, &text).unwrap();
            let mut row = v.clone();
            row["reviewers"][0]["report_sha256"] = json!(hex::encode(Sha256::digest(&text)));
            assert_eq!(check(dir.path(), &row).err().map(|e| e.0), other, "{text}");
        }
    }

    #[test]
    fn this_program_accepts_only_the_scope_it_knows() {
        let (dir, v) = setup();
        check(dir.path(), &v).unwrap();
        let payload = serde_json::to_vec(&v).unwrap();
        let refused = check_audit_record(&payload, &did(&key()), dir.path()).unwrap_err();
        assert_eq!(refused.0, "Audit scope membership changed");
    }

    #[test]
    fn a_family_that_declined_is_named_and_does_not_review() {
        let (dir, mut v) = setup();
        let mut with = |names: Value| {
            v["declined"] = names;
            check(dir.path(), &v).err().map(|e| e.0)
        };
        assert_eq!(with(json!(["claude", "glm"])), None);
        for names in [json!(["codex"]), json!(["glm", "glm"]), json!(["human"])] {
            assert_eq!(with(names), Some("Invalid declined family"));
        }
        assert_eq!(with(json!(null)), Some("Invalid audit fields"));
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
        // One entry is named as an exception, by its exact heading and only up to Medium.
        v["findings"][0]["tracking_issue"] = json!("#22");
        for (id, severity, ok) in [
            (HOST_PLANE_NOTE, "Medium", true),
            (HOST_PLANE_NOTE, "High", false),
            ("runtime owns carrier admission", "Medium", false),
        ] {
            let f = &mut v["findings"][0];
            (f["id"], f["severity"]) = (json!(id), json!(severity));
            (f["security"], f["changed_code"]) = (json!(true), json!(true));
            assert_eq!(check(dir.path(), &v).is_ok(), ok, "{id} {severity}");
        }
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;
    use serde_json::{json, Value};

    fn repo() -> &'static Path {
        let server = Path::new(env!("CARGO_MANIFEST_DIR"));
        server.ancestors().nth(3).unwrap()
    }

    fn coverage(root: &Path, manifest: &[u8], inventory: &[u8]) -> Result<(), AuditRecordError> {
        let groups = super::coverage(root, manifest, inventory)?;
        let unchanged = scope_digest(&groups) == REVIEWED;
        require(unchanged, "Audit scope membership changed")
    }

    #[test]
    fn verify_scope_coverage() {
        let root = repo();
        let trusted = read(root, TRUSTED).unwrap();
        let scope = read(root, SCOPE);
        assert!(scope.is_ok(), "Cannot read {SCOPE}");
        assert_eq!(
            coverage(root, &scope.unwrap().bytes, &trusted.bytes),
            Ok(())
        );
    }

    /// scripts/trusted-code.py cannot follow gateway.rs to its parts, so this notices a new
    /// part that decides what only the owner may do.
    #[test]
    fn a_part_of_the_gateway_that_asks_for_the_owner_is_on_both_lists() {
        // These only choose what a person sees on a screen.
        const SHOWS: [&str; 3] = [
            "gateway_catalog_service.rs",
            "gateway_owned_copies.rs",
            "gateway_system_app.rs",
        ];
        // Every way in which api/ asks whether a person is the owner.
        const ASKS: [&str; 7] = [
            "admin(",
            "admin_context",
            "admin_principal",
            "admin_signin_principal",
            "owner_passkey",
            "owner_with_passkey",
            "owner_setup_completed",
        ];
        const API: &str = "elastos/crates/elastos-server/src/api";
        let list = |path| String::from_utf8(read(repo(), path).unwrap().bytes).unwrap();
        let (scope, trusted) = (list(SCOPE), list(TRUSTED));
        let mut folders = vec![API.to_owned()];
        let (mut asks, mut wrong) = (0, Vec::new());
        while let Some(folder) = folders.pop() {
            for part in std::fs::read_dir(repo().join(&folder)).unwrap() {
                let part = part.unwrap();
                let name = part.file_name().into_string().unwrap();
                let path = format!("{folder}/{name}");
                if part.file_type().unwrap().is_dir() {
                    if !name.ends_with("tests") {
                        folders.push(path);
                    }
                    continue;
                }
                if !name.ends_with(".rs") || name.ends_with("tests.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(part.path()).unwrap();
                if !ASKS.iter().any(|ask| text.contains(ask)) {
                    continue;
                }
                asks += 1;
                let quoted = format!("\"{path}\"");
                let counted = trusted.contains(&quoted) || DECISIONS.contains(&&*path);
                let decides = !SHOWS.contains(&&*name);
                if scope.contains(&quoted) != decides || counted != decides {
                    wrong.push(path);
                }
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
        assert!(asks > SHOWS.len());
    }

    /// The longest texts that this repository gives a finding: a heading of SECURITY.md with a
    /// reason of SCOPE.json, a test that SECURITY.md names, and a link to an issue.
    fn longest_texts() -> [String; 3] {
        let bytes = read(repo(), "SECURITY.md").unwrap().bytes;
        let text = String::from_utf8(bytes).unwrap();
        fn longest<'a>(texts: impl Iterator<Item = &'a str>) -> &'a str {
            texts.max_by_key(|t| t.len()).unwrap()
        }
        let heading = longest(text.lines().filter_map(|l| l.strip_prefix("### ")));
        let (scope, _) = lists();
        let reasons = scope["outside"].as_object().unwrap().keys();
        let reason = longest(reasons.map(String::as_str));
        let is_test = |t: &&str| t.matches('_').count() > 2 && !t.contains([' ', '/', '.']);
        let test = longest(text.split('`').filter(is_test));
        let links = text.split(['(', ')']).filter(|t| t.contains("/issues/"));
        [
            format!("{heading}: {reason}"),
            format!("tests::{test}"),
            longest(links).to_string(),
        ]
    }

    /// A record of every file in the scope, read by every family, with 60 findings in the
    /// longest real texts, fits in one signed envelope.
    #[test]
    fn a_record_of_the_whole_scope_can_be_signed() {
        let (_dir, mut record) = super::tests::setup();
        let (scope, _) = lists();
        for (surface, name) in SURFACES.iter().enumerate() {
            let files = scope[name].as_array().unwrap().iter();
            let files = files.map(|path| json!([path, "0".repeat(64)]));
            record["surfaces"][surface]["files"] = files.collect();
        }
        let reviewer = record["reviewers"][0].clone();
        let reviewers = FAMILIES.map(|family| {
            let mut reviewer = reviewer.clone();
            reviewer["family"] = json!(family);
            reviewer["model"] = json!("Claude Opus 5.6 (claude-opus-5-6), 26 December 2026");
            reviewer["report_path"] = json!(format!("{REPORTS}{family}-v3.md"));
            reviewer
        });
        record["reviewers"] = json!(reviewers);
        let [id, test, issue] = longest_texts();
        // Short texts would prove nothing about a real record.
        assert!(id.len() > 90 && test.len() > 60 && issue.len() > 50);
        let finding = json!({"id":id,"severity":"Medium","status":"AcceptedFollowUp",
            "regression_test":test,"tracking_issue":issue,"security":false,"changed_code":false});
        record["findings"] = json!(vec![finding; 60]);
        let record = serde_json::from_value(record).unwrap();
        let signed = sign_audit_record(&SigningKey::from_bytes(&[61; 32]), &record)
            .expect("make room in the record, and take no file out of the scope for its size");
        println!("a full record takes {} bytes", signed.len());
    }

    fn lists() -> (Value, Value) {
        let load = |name| serde_json::from_slice(&read(repo(), name).unwrap().bytes).unwrap();
        (load(SCOPE), load(TRUSTED))
    }

    fn reject(scope: &Value, trusted: &Value, reason: &str) {
        let encode = |v| serde_json::to_vec(v).unwrap();
        let err = coverage(repo(), &encode(scope), &encode(trusted)).unwrap_err();
        assert_eq!(err.0, reason);
    }

    #[test]
    fn scope_removals() {
        let (scope, trusted) = lists();
        let files = trusted["files"].as_array().unwrap();
        for name in SURFACES {
            let mut row = scope.clone();
            row.as_object_mut().unwrap().remove(name);
            reject(&row, &trusted, "Invalid audit scope fields");
            row[name] = json!([]);
            reject(&row, &trusted, "Empty audit surface");
            for (index, path) in scope[name].as_array().unwrap().iter().enumerate() {
                let reason = if files.contains(path) {
                    "Trusted file missing from its surface"
                } else if path.as_str().unwrap().ends_with("/preparation.rs")
                    || path.as_str().unwrap().ends_with("/gateway.rs")
                {
                    "Missing admission decision file"
                } else {
                    "Audit scope membership changed"
                };
                let mut row = scope.clone();
                row[name].as_array_mut().unwrap().remove(index);
                reject(&row, &trusted, reason);
            }
        }
    }

    #[test]
    fn every_trusted_file_has_a_place() {
        let (scope, trusted) = lists();
        let refusal = "A trusted file has no place in the scope";
        let reasons = scope["outside"].as_object().unwrap();
        assert!(!reasons.is_empty());
        for reason in reasons.keys() {
            let change = |edit: fn(&mut Vec<Value>)| {
                let mut row = scope.clone();
                edit(row["outside"][reason].as_array_mut().unwrap());
                reject(&row, &trusted, refusal);
            };
            change(|files| drop(files.pop()));
            // No file twice, and none that is not trusted or that a surface covers.
            change(|files| files.push(files[0].clone()));
            change(|files| files.push(json!("README.md")));
            change(|files| {
                files.push(json!(
                    "elastos/crates/elastos-server/src/bundle_admission.rs"
                ))
            });
            let mut renamed = scope.clone();
            let files = renamed["outside"].as_object_mut().unwrap().remove(reason);
            renamed["outside"]["another reason"] = files.unwrap();
            reject(&renamed, &trusted, "Audit scope membership changed");
        }
        let mut trusted = trusted;
        trusted["files"]
            .as_array_mut()
            .unwrap()
            .push(json!("elastos/new.rs"));
        reject(&scope, &trusted, refusal);
    }

    #[test]
    fn scope_replacement() {
        let (mut scope, trusted) = lists();
        let paths = scope["confinement"].as_array_mut().unwrap();
        let entry = "elastos/crates/elastos-runtime/src/provider/os_entry.rs";
        let index = paths.iter().position(|p| p == entry).unwrap();
        paths[index] = json!("README.md");
        reject(&scope, &trusted, "Audit scope membership changed");
    }

    #[test]
    fn scope_fields_and_limits() {
        let (mut scope, mut trusted) = lists();
        for key in "ADMISSION AdMission admissions paidProof ? # . .. [::1] ".split(' ') {
            let mut row = scope.clone();
            row[key] = row["admission"].clone();
            reject(&row, &trusted, "Invalid audit scope fields");
        }
        reject(&json!([]), &trusted, "Expected a scope object");
        reject(&scope, &json!([]), "Expected a trusted code object");
        reject(&scope, &json!({}), "Invalid trusted code fields");
        trusted["source"] = json!({"details":{"label":"File: 📄", "commit":"a".repeat(40), "sha256":"b".repeat(64)}});
        scope["paid-proof"].as_array_mut().unwrap().reverse();
        let encode = |v: &Value| serde_json::to_vec(v).unwrap();
        assert_eq!(coverage(repo(), &encode(&scope), &encode(&trusted)), Ok(()));
        for prefix in [
            "elastos/crates/elastos-runtime/src/provider/",
            "elastos/crates/elastos-provider-fence/src/",
            "elastos/crates/elastos-protected-content-rights/src/",
            "elastos/crates/elastos-server/src/server_infra/",
            "elastos/tests/fixtures/module-record-guest/",
            "elastos/crates/elastos-runtime/src/capability/",
            "elastos/crates/elastos-server/src/auth/",
            "elastos/crates/elastos-server/src/update_controller/",
        ] {
            trusted["files"] = json!([format!("{prefix}newFile.rs")]);
            reject(&scope, &trusted, "Trusted file missing from its surface");
        }
        trusted["files"] = json!(vec!["a"; 1025]);
        reject(&scope, &trusted, "Too many trusted files");
        trusted["files"] = json!([]);
        reject(&scope, &trusted, "Empty trusted code list");
        trusted["schema"] = json!("v2");
        reject(&scope, &trusted, "Unknown trusted code schema");
        let (_, trusted) = lists();
        scope["admission"] = json!(vec!["a"; 257]);
        reject(&scope, &trusted, "Too many files on one surface");
    }

    #[test]
    fn scope_paths() {
        let (mut scope, trusted) = lists();
        let file = scope["admission"][0].clone();
        scope["admission"].as_array_mut().unwrap().insert(0, file);
        reject(&scope, &trusted, "Duplicate audit path");
        for path in ["", "/a", "a//b", "./a", "a/../b", "a?", "a#", "[::1]"] {
            scope["admission"][0] = json!(path);
            reject(&scope, &trusted, "Invalid evidence path");
        }
        scope["admission"][0] = json!("missing source 📄.rs");
        reject(&scope, &trusted, "Cannot read audit evidence");
        scope["admission"][0] = json!("elastos");
        reject(&scope, &trusted, "Expected a regular file");
    }
}
