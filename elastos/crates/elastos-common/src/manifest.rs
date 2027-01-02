//! Capsule manifest types

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::localhost::{
    canonicalize_resource_uri, is_runtime_system_service_resource, is_supported_resource_scheme,
    is_system_only_backend_resource,
};

pub use crate::pinned_manifest::{CapsuleRequirement, CapsuleRole, CapsuleType, RequirementKind};

// Generate the private wire decoder from the same fields. Only the public
// Deserialize implementation below may hand out a decoded CapsuleManifest.
macro_rules! capsule_manifest {
    ($(#[$doc:meta])* pub struct $name:ident { $($fields:tt)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Serialize)]
        pub struct $name { $($fields)* }

        #[derive(Deserialize)]
        #[serde(remote = "CapsuleManifest", deny_unknown_fields)]
        struct ManifestWire { $($fields)* }
    };
}

capsule_manifest! {
/// The main capsule manifest structure (capsule.json)
///
/// Strict v1 format:
/// - `schema: "elastos.capsule/v1"`
/// - `version: "<semver-like string>"`
pub struct CapsuleManifest {
    /// Schema identifier (must be `elastos.capsule/v1`).
    pub schema: String,

    pub version: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    pub role: CapsuleRole,

    #[serde(rename = "type")]
    pub capsule_type: CapsuleType,

    /// Current capsule execution ABI.
    ///
    /// Runtime uses this field to select the execution provider. `type`
    /// describes the package class and does not grant execution authority.
    #[serde(default)]
    pub runtime_abi: Option<CapsuleRuntimeAbi>,

    /// Runtime bus/interface contract expected by this capsule.
    ///
    /// This is a schema id, not a grant.
    #[serde(default)]
    pub bus_contract: Option<String>,

    /// SHA-256 of the one interface file that an app of ElastOS 2.0.2 was
    /// built against. It must match the checked-in Bus v1.
    #[serde(default)]
    pub wit_world_sha256: Option<String>,

    /// The interface packages a component app uses.
    ///
    /// Keys are canonical pin ids such as `"elastos:core@0.1"`. Values are
    /// lowercase SHA-256 digests of the pinned package bytes. Empty means
    /// that this is no such app, or one of ElastOS 2.0.2. Skipped when empty so every
    /// existing signing message is unchanged; an older Runtime refuses the
    /// field (`deny_unknown_fields`), failing closed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub wit_interfaces: BTreeMap<String, String>,

    /// Current execution shape for this capsule.
    #[serde(default)]
    pub execution: Option<CapsuleExecution>,

    /// Product-visible projection surfaces this capsule declares.
    #[serde(default)]
    pub projections: Vec<CapsuleProjection>,

    /// Optional web-window presentation policy. Absence leaves existing shell
    /// behavior unchanged; this metadata grants no execution or session authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_policy: Option<CapsuleWindowPolicy>,

    /// Descriptive model metadata. The content object manifest owns file sizes
    /// and digests; Runtime separately verifies publisher trust and admission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_content: Option<ModelContentMetadata>,

    pub entrypoint: String,

    /// Typed requirements needed by this capsule.
    /// - `capsule`: another capsule that must be running
    /// - `external`: an external tool/materialized artifact
    #[serde(default)]
    pub requires: Vec<CapsuleRequirement>,

    /// Protocol URI this capsule provides (e.g. "elastos://ipfs/*")
    #[serde(default)]
    pub provides: Option<String>,

    /// Provider-only authority declaration for reviewable service exceptions.
    #[serde(default)]
    pub authority: Option<ProviderAuthority>,

    /// The signer's agent declaration (A5). Admission reads the agent kind only
    /// from here, under the manifest signature, never from a launch request.
    /// Skipped when absent so every existing signing message is unchanged; an
    /// older Runtime refuses the field (`deny_unknown_fields`), failing closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentDeclaration>,

    /// The most this capsule may ever ask for: each entry is a resource and
    /// the actions on it. A ceiling only: an ask grants nothing. Skipped when
    /// empty so every existing signing message is unchanged; an older Runtime
    /// refuses the field (`deny_unknown_fields`), failing closed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<ManifestAsk>,

    /// The chain item a holder must own before this capsule's main module
    /// (the entrypoint) runs. Only a bounded Bus component may declare it. A
    /// condition only: it grants nothing. Skipped when absent so every
    /// existing signing message is unchanged; an older Runtime refuses the
    /// field (`deny_unknown_fields`), failing closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<AccessPolicy>,

    /// The parts of this app that somebody else made: the part's name and its
    /// maker's `did:key`. Such a part has to carry that maker's own signature
    /// for this name, beside its place in the app's signed list. Skipped when
    /// empty so every existing signing message is unchanged; an older Runtime
    /// refuses the field (`deny_unknown_fields`), failing closed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub part_makers: BTreeMap<String, String>,

    /// Capabilities this capsule needs from other capsules (URI list)
    #[serde(default)]
    pub capabilities: Vec<String>,

    /// Typed callable interfaces exposed by this capsule.
    ///
    /// Interface descriptors are discoverability metadata only. They do not
    /// grant authority; runtime grants, approval policy, and audit still decide
    /// who may invoke an affordance.
    #[serde(default)]
    pub interfaces: Vec<CapsuleInterfaceDescriptor>,

    #[serde(default)]
    pub resources: ResourceLimits,

    #[serde(default)]
    pub permissions: Permissions,

    /// Configuration for MicroVM capsules
    #[serde(default)]
    pub microvm: Option<MicroVmConfig>,

    /// Required providers (scheme -> source, e.g. "local" -> "built-in").
    ///
    /// Ordered so the signed serialization does not depend on a hash order.
    #[serde(default)]
    pub providers: Option<BTreeMap<String, String>>,

    /// Capsule-relative directory holding this capsule's own app icon set.
    ///
    /// A capsule owns its icon the same way it owns its entrypoint: the shell
    /// does not keep a central icon table keyed by capsule name. The directory
    /// must contain `icon-32.png`, `icon-64.png`, `icon-128.png` and
    /// `icon-256.png`; the runtime turns this into a bounded read model of
    /// asset routes and never reads the bytes on the capsule's behalf.
    #[serde(default)]
    pub icon: Option<String>,

    /// Viewer capsule: path or CID of a capsule that can display this data capsule
    #[serde(default)]
    pub viewer: Option<String>,

    /// Optional base64-encoded signature
    #[serde(default)]
    pub signature: Option<String>,
}
}

// The release packages capsule.json verbatim. The previous updater ignores
// extensions of permissions but rejects extensions of authority. Use Serde's
// typed field decoder so duplicate keys and malformed rows still fail. Move
// both lists into the single authority used for validation, signing and launch.
impl<'de> Deserialize<'de> for CapsuleManifest {
    fn deserialize<D: serde::Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let mut manifest = ManifestWire::deserialize(reader)?;
        if let Some(claim) = manifest.permissions.confinement.take() {
            let authority = manifest
                .authority
                .as_mut()
                .filter(|_| manifest.role == CapsuleRole::Provider)
                .ok_or_else(|| D::Error::custom("confinement requires provider authority"))?;
            if !authority.rights.is_empty() || !authority.engine_rights.is_empty() {
                return Err(D::Error::custom("provider rights declared in two places"));
            }
            if claim.rights.is_empty() {
                return Err(D::Error::custom(
                    "confinement requires explicit provider rights",
                ));
            }
            authority.rights = claim.rights;
            authority.engine_rights = claim.engine_rights;
        }
        Ok(manifest)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderConfinement {
    rights: Vec<ProviderRight>,
    #[serde(default)]
    engine_rights: Vec<ProviderRight>,
}

fn declared_confinement<'de, D: serde::Deserializer<'de>>(
    reader: D,
) -> Result<Option<ProviderConfinement>, D::Error> {
    // Only omission selects the legacy format. Reject an explicit null.
    ProviderConfinement::deserialize(reader).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelContentMetadata {
    pub format: String,
    pub quantization: String,
    pub engine: String,
    pub consumer_interface: String,
    pub consumer_interface_version: String,
    pub minimum_memory_mb: u32,
    pub license: ModelContentLicense,
    pub provenance: ModelContentProvenance,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelContentLicense {
    pub spdx_id: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelContentProvenance {
    pub base_repository: String,
    pub base_revision: String,
    pub base_license: ModelContentLicense,
    pub quantized_repository: String,
    pub quantized_revision: String,
    pub path: String,
}

impl ModelContentMetadata {
    fn validate(&self, manifest: &CapsuleManifest) -> Result<(), String> {
        if manifest.role != CapsuleRole::Content
            || manifest.capsule_type != CapsuleType::Data
            || manifest.runtime_abi.is_some()
            || manifest.execution.is_some()
            || manifest.bus_contract.is_some()
            || manifest.wit_world_sha256.is_some()
            || !manifest.wit_interfaces.is_empty()
            || manifest.viewer.is_some()
            || manifest.microvm.is_some()
            || manifest.providers.is_some()
            || manifest.authority.is_some()
            || manifest.provides.is_some()
            || !manifest.requires.is_empty()
            || !manifest.capabilities.is_empty()
            || !manifest.asks.is_empty()
            || !manifest.interfaces.is_empty()
            || manifest.access.is_some()
            || !manifest.part_makers.is_empty()
            || manifest.permissions.host_process
            || manifest.permissions.guest_network
            || !manifest.permissions.storage.is_empty()
            || !manifest.permissions.messaging.is_empty()
        {
            return Err(
                "model_content requires passive content/data without execution authority".into(),
            );
        }
        if self.format != "gguf"
            || !matches!(self.quantization.as_str(), "Q1_0" | "Q4_K_M" | "Q8_0")
            || self.engine != "llama.cpp"
            || self.consumer_interface != "elastos.provider.model"
            || self.consumer_interface_version != "0.1.0"
            || !(1..=1_048_576).contains(&self.minimum_memory_mb)
        {
            return Err(
                "unsupported model_content format, engine, interface or resource requirement"
                    .into(),
            );
        }
        validate_model_content_path(&manifest.entrypoint)?;
        validate_descriptor_id("model_content name", &manifest.name)?;
        for (value, limit) in [
            (manifest.version.as_str(), 32),
            (manifest.description.as_deref().unwrap_or(""), 1024),
            (manifest.author.as_deref().unwrap_or(""), 128),
        ] {
            if value.len() > limit || value.chars().any(char::is_control) {
                return Err("model_content display facts exceed their bounds".into());
            }
        }
        if !manifest.entrypoint.ends_with(".gguf") {
            return Err("model_content entrypoint must name its GGUF file".into());
        }
        for license in [&self.license, &self.provenance.base_license] {
            if license.spdx_id != "Apache-2.0" {
                return Err("model_content first profile requires Apache-2.0 license facts".into());
            }
            validate_model_content_path(&license.path)?;
        }
        validate_model_content_path(&self.provenance.path)?;
        for repository in [
            &self.provenance.base_repository,
            &self.provenance.quantized_repository,
        ] {
            validate_model_content_path(repository)?;
            if repository.split('/').count() != 2 {
                return Err(
                    "model_content provenance requires an owner/repository identifier".into(),
                );
            }
        }
        for revision in [
            &self.provenance.base_revision,
            &self.provenance.quantized_revision,
        ] {
            if revision.len() != 40
                || !revision
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err(
                    "model_content provenance requires an exact lowercase Git revision".into(),
                );
            }
        }
        Ok(())
    }
}

/// Portable canonical model-package path; file identity stays in the existing
/// content object manifest. Reject aliases before materialization on any host.
pub fn validate_model_content_path(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path.len() > 256
        || path.split('/').any(|part| {
            part.is_empty()
                || part == "."
                || part == ".."
                || part.ends_with('.')
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        })
    {
        return Err("model_content path must be a bounded canonical relative path".into());
    }
    Ok(())
}

/// Typed callable interface exposed by a capsule.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CapsuleInterfaceDescriptor {
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub methods: Vec<CapsuleAffordanceDescriptor>,
}

impl CapsuleInterfaceDescriptor {
    fn validate(&self) -> Result<(), String> {
        validate_descriptor_id("interface id", &self.id)?;
        if self.version.trim().is_empty() {
            return Err(format!("interface {} version must not be empty", self.id));
        }
        if self.methods.is_empty() {
            return Err(format!(
                "interface {} must declare at least one method",
                self.id
            ));
        }

        let mut method_ids = BTreeSet::new();
        for method in &self.methods {
            method.validate(&self.id)?;
            if !method_ids.insert(method.id.as_str()) {
                return Err(format!(
                    "interface {} declares duplicate method id {}",
                    self.id, method.id
                ));
            }
        }
        Ok(())
    }
}

/// A single user/agent-visible affordance method on an interface.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CapsuleAffordanceDescriptor {
    pub id: String,
    #[serde(default)]
    pub description: Option<String>,
    pub risk: AffordanceRisk,
    pub approval: AffordanceApprovalMode,
    pub audit: AffordanceAuditMode,
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub operation: Option<String>,
    #[serde(default)]
    pub input_schema: Option<Value>,
    #[serde(default)]
    pub output_schema: Option<Value>,
}

impl CapsuleAffordanceDescriptor {
    fn validate(&self, interface_id: &str) -> Result<(), String> {
        validate_descriptor_id("method id", &self.id)?;
        if let Some(resource) = &self.resource {
            if !is_allowed_uri_scheme(resource) {
                return Err(format!(
                    "interface {} method {} resource {} uses an unsupported URI scheme; allowed: elastos://, localhost://",
                    interface_id, self.id, resource
                ));
            }
        }
        if let Some(operation) = &self.operation {
            validate_descriptor_id("method operation", operation)?;
        }
        validate_json_schema(
            &format!("interface {} method {} input", interface_id, self.id),
            self.input_schema.as_ref(),
        )?;
        validate_json_schema(
            &format!("interface {} method {} output", interface_id, self.id),
            self.output_schema.as_ref(),
        )?;
        Ok(())
    }
}

/// Whether Runtime can run the affordance without human approval.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AffordanceApprovalMode {
    None,
    RuntimePolicy,
    User,
}

/// Safety class declared by the capsule for review and policy.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AffordanceRisk {
    Read,
    Write,
    Launch,
    Payment,
    Rights,
    Actuator,
    Privileged,
}

/// Audit detail expected for an affordance invocation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AffordanceAuditMode {
    None,
    Summary,
    Event,
    Full,
}

/// Current schema identifier for v1 manifests
pub const SCHEMA_V1: &str = "elastos.capsule/v1";
pub const ELASTOS_BUS_V1_CONTRACT: &str = "elastos:bus@v1";
pub const ELASTOS_BUS_V1_WORLD: &str = "product-capsule-v1";
/// Test versions of ElastOS 3.0 had one file for all interfaces, and an app
/// named it by this contract. No release had it, and no app can use it.
const WHOLE_BUS_V2_CONTRACT: &str = "elastos:bus@2.0.0";
const NO_WHOLE_BUS_V2: &str = "this app names elastos:bus@2.0.0, the one interface file that only test versions of ElastOS 3.0 had. In its project, run `elastos capsule renew`, then build the app and install it again";
pub const ELASTOS_RUNTIME_PROJECTION_V1_CONTRACT: &str = "elastos.runtime-projection/v1";
/// UTC calendar day when Runtime refuses new and existing `elastos:bus@v1`
/// capsules. `docs/CAPSULE_AUTHORING.md` and `docs/CAPSULE_MODEL.md` state
/// this same day, and `scripts/check-elastos-bus-wit.mjs` checks that.
///
/// Removal day: 2027-03-31. `elastos init --type wasm` scaffolds Bus v1 before
/// this day and refuses that scaffold on or after it. Without `--type`, `init`
/// makes a project that names each interface it uses.
pub const BUS_V1_REMOVAL_DATE: &str = "2027-03-31";

const ELASTOS_BUS_V1_WIT: &[u8] = include_bytes!("../../../wit/elastos-bus-v1.wit");

static BUS_V1_DEPRECATION_WARNED: AtomicBool = AtomicBool::new(false);

pub fn elastos_bus_v1_wit_sha256() -> String {
    hex::encode(Sha256::digest(ELASTOS_BUS_V1_WIT))
}

/// Plain-word notice naming the Bus v1 removal date. Scaffolding and admission
/// print this before the date; user text keeps contract ids only.
pub fn bus_v1_deprecation_notice() -> String {
    format!(
        say!("common.elastos_bus_v1_contract_is_deprecated_and"),
        ELASTOS_BUS_V1_CONTRACT = ELASTOS_BUS_V1_CONTRACT,
        BUS_V1_REMOVAL_DATE = BUS_V1_REMOVAL_DATE,
    )
}

/// Refuse `elastos:bus@v1` when `today_yyyymmdd` is on or after
/// [`BUS_V1_REMOVAL_DATE`]. The argument must be a real UTC `YYYY-MM-DD`
/// day. Lexicographic compare is safe for that form.
pub fn validate_bus_v1_sunset(today_yyyymmdd: &str) -> Result<(), String> {
    if !is_yyyy_mm_dd(today_yyyymmdd) {
        return Err(format!(
            "Bus v1 sunset check needs a UTC YYYY-MM-DD date, got {today_yyyymmdd:?}"
        ));
    }
    if today_yyyymmdd >= BUS_V1_REMOVAL_DATE {
        return Err(format!(
            say!("common.elastos_bus_v1_contract_was_removed_on_bus_v1"),
            ELASTOS_BUS_V1_CONTRACT = ELASTOS_BUS_V1_CONTRACT,
            BUS_V1_REMOVAL_DATE = BUS_V1_REMOVAL_DATE,
        ));
    }
    Ok(())
}

// Kept in this unit: a day that is not a real UTC date, and a clock that
// cannot name one, refuse Bus v1. The test clock is compiled only for tests
// and the test-hooks feature. Product builds read the host clock.
fn is_yyyy_mm_dd(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes[..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let Ok(year) = value[0..4].parse::<u16>() else {
        return false;
    };
    let Ok(month) = value[5..7].parse::<u8>() else {
        return false;
    };
    let Ok(day) = value[8..10].parse::<u8>() else {
        return false;
    };
    (1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day)
}

fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_gregorian_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_gregorian_leap_year(year: u16) -> bool {
    let year = u32::from(year);
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

/// Refuse `elastos:bus@v1` for today's UTC date. This prints nothing.
/// [`enforce_bus_v1_sunset_for_today`] is the admission path, which also warns
/// once before the removal day.
pub fn validate_bus_v1_sunset_for_today() -> Result<(), String> {
    validate_bus_v1_sunset(&utc_ymd_today()?)
}

/// Apply the Bus v1 sunset gate for today's UTC date: warn once before the
/// removal day, refuse on or after it. A clock that cannot name a UTC day
/// refuses admission.
pub fn enforce_bus_v1_sunset_for_today() -> Result<(), String> {
    enforce_bus_v1_sunset_as_of(&utc_ymd_today()?)
}

fn enforce_bus_v1_sunset_as_of(today_yyyymmdd: &str) -> Result<(), String> {
    validate_bus_v1_sunset(today_yyyymmdd)?;
    if !BUS_V1_DEPRECATION_WARNED.swap(true, Ordering::Relaxed) {
        eprintln!("{}", bus_v1_deprecation_notice());
    }
    Ok(())
}

/// Day before [`BUS_V1_REMOVAL_DATE`]. A test build uses this when the test
/// does not pin a clock, so existing Bus v1 fixtures do not follow the wall
/// clock.
#[cfg(any(test, feature = "test-hooks"))]
const BUS_V1_TEST_DAY_BEFORE_REMOVAL: &str = "2027-03-30";

/// Today's UTC `YYYY-MM-DD`, or a refusal when the host clock is before
/// 1970-01-01 UTC or does not yield that form. A test build that does not
/// pin a clock uses the day before removal. A product build reads the host
/// clock.
fn utc_ymd_today() -> Result<String, String> {
    #[cfg(any(test, feature = "test-hooks"))]
    {
        if let Some(clock) = test_clock_override() {
            match clock {
                TestClock::Ymd(date) => Ok(date),
                TestClock::Instant(now) => utc_ymd_from_system_time(now),
            }
        } else {
            Ok(BUS_V1_TEST_DAY_BEFORE_REMOVAL.to_string())
        }
    }
    #[cfg(not(any(test, feature = "test-hooks")))]
    {
        utc_ymd_from_system_time(SystemTime::now())
    }
}

fn utc_ymd_from_system_time(now: SystemTime) -> Result<String, String> {
    let secs = now.duration_since(UNIX_EPOCH).map_err(|_| {
        "host clock is before 1970-01-01 UTC; Bus v1 admission is refused".to_string()
    })?;
    let ymd = utc_ymd_from_unix_secs(secs.as_secs());
    if !is_yyyy_mm_dd(&ymd) {
        return Err(
            "host clock did not yield a UTC YYYY-MM-DD date; Bus v1 admission is refused"
                .to_string(),
        );
    }
    Ok(ymd)
}

/// Civil YYYY-MM-DD from Unix seconds (UTC), Howard Hinnant algorithm.
fn utc_ymd_from_unix_secs(secs: u64) -> String {
    let z = (secs / 86_400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let mut y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!("{y:04}-{m:02}-{d:02}")
}

/// Tests pin either a calendar day or a host clock. Product builds compile
/// neither this hook nor its call.
#[cfg(any(test, feature = "test-hooks"))]
#[derive(Clone)]
enum TestClock {
    Ymd(String),
    Instant(SystemTime),
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static TEST_CLOCK: std::cell::RefCell<Option<TestClock>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(any(test, feature = "test-hooks"))]
fn test_clock_override() -> Option<TestClock> {
    TEST_CLOCK.with(|slot| slot.borrow().clone())
}

#[cfg(any(test, feature = "test-hooks"))]
struct RestoreTestClock {
    previous: Option<TestClock>,
}

#[cfg(any(test, feature = "test-hooks"))]
impl Drop for RestoreTestClock {
    fn drop(&mut self) {
        let previous = self.previous.take();
        TEST_CLOCK.with(|slot| {
            *slot.borrow_mut() = previous;
        });
    }
}

#[cfg(any(test, feature = "test-hooks"))]
fn with_test_clock<R>(clock: TestClock, body: impl FnOnce() -> R) -> R {
    let previous = TEST_CLOCK.with(|slot| slot.borrow_mut().replace(clock));
    let _restore = RestoreTestClock { previous };
    body()
}

/// Run `body` as if today's UTC date were `date`.
///
/// This clock exists for tests. Product builds do not compile it. A test
/// that does not call it reads the day before [`BUS_V1_REMOVAL_DATE`].
#[cfg(any(test, feature = "test-hooks"))]
pub fn with_utc_ymd_override<R>(date: &str, body: impl FnOnce() -> R) -> R {
    with_test_clock(TestClock::Ymd(date.to_string()), body)
}

/// Run `body` as if `SystemTime::now` were `now`.
#[cfg(any(test, feature = "test-hooks"))]
pub fn with_system_time_override<R>(now: SystemTime, body: impl FnOnce() -> R) -> R {
    with_test_clock(TestClock::Instant(now), body)
}

impl CapsuleManifest {
    /// The fields that make this manifest something other than passive
    /// content: bytes that are described, with no code to run, no authority
    /// and no tie to another capsule. Empty for passive content. Each entry
    /// is the manifest's key, in this fixed order. This is the one list of
    /// that condition: the installed-capsule check and the start by CID both
    /// ask here.
    pub fn active_fields(&self) -> Vec<&'static str> {
        let permissions = &self.permissions;
        let fields = [
            ("role", self.role != CapsuleRole::Content),
            ("type", self.capsule_type != CapsuleType::Data),
            ("runtime_abi", self.runtime_abi.is_some()),
            ("execution", self.execution.is_some()),
            ("bus_contract", self.bus_contract.is_some()),
            ("wit_world_sha256", self.wit_world_sha256.is_some()),
            ("wit_interfaces", !self.wit_interfaces.is_empty()),
            ("viewer", self.viewer.is_some()),
            ("microvm", self.microvm.is_some()),
            ("providers", self.providers.is_some()),
            ("authority", self.authority.is_some()),
            ("provides", self.provides.is_some()),
            ("requires", !self.requires.is_empty()),
            ("capabilities", !self.capabilities.is_empty()),
            ("asks", !self.asks.is_empty()),
            ("interfaces", !self.interfaces.is_empty()),
            ("access", self.access.is_some()),
            ("part_makers", !self.part_makers.is_empty()),
            ("permissions.host_process", permissions.host_process),
            ("permissions.guest_network", permissions.guest_network),
            ("permissions.storage", !permissions.storage.is_empty()),
            ("permissions.messaging", !permissions.messaging.is_empty()),
        ];
        let active = fields.into_iter().filter(|(_, active)| *active);
        active.map(|(key, _)| key).collect()
    }

    /// Resource ceilings a capsule may ask Runtime to authorize at launch time.
    ///
    /// A manifest with `asks` is bounded by them and by nothing else: each
    /// ask is a resource and the actions that may be asked for on it.
    /// Without asks, `capabilities` covers provider/capsule authority and
    /// `permissions.storage` covers localhost/object storage authority, for
    /// any action. All are upper bounds only; explicit Runtime grants and
    /// audit still decide actual use.
    pub fn resource_authority_bounds(&self) -> Vec<AuthorityBound> {
        // One ceiling, not two: a manifest that has asks is held to them
        // alone. Decided here as well as in `validate()`, so that it holds
        // for every caller of this function.
        if !self.asks.is_empty() {
            let asked = |ask: &ManifestAsk| AuthorityBound {
                resource: ask.resource.clone(),
                actions: Some(ask.actions.clone()),
            };
            return self.asks.iter().map(asked).collect();
        }
        let mut bounds = BTreeSet::new();
        bounds.extend(self.capabilities.iter().cloned());
        bounds.extend(self.permissions.storage.iter().cloned());
        bounds.into_iter().map(AuthorityBound::from).collect()
    }

    /// Name-only launch paths cannot establish the identity of a pinned dependency.
    pub fn has_pinned_requirements(&self) -> bool {
        self.requires.iter().any(|req| req.cid.is_some())
    }

    /// Validate manifest fields after deserialization.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_installed_record()?;
        crate::wit_pins::form_of(&self.wit_interfaces)?;
        if self.is_component_capsule() && !self.uses_bounded_bus() {
            enforce_bus_v1_sunset_for_today()?;
        }
        Ok(())
    }

    /// Check stored fields even if this Runtime no longer offers a package or
    /// Bus v1. Admission and launch need what `validate` checks as well.
    pub fn validate_installed_record(&self) -> Result<(), String> {
        if let Some(model) = &self.model_content {
            model.validate(self)?;
        }
        if self.schema != SCHEMA_V1 {
            return Err(format!(
                "unsupported schema \"{}\", expected \"{}\"",
                self.schema, SCHEMA_V1
            ));
        }

        if self.version.trim().is_empty() {
            return Err("manifest version must not be empty".to_string());
        }

        if self.agent.is_some() && self.role != CapsuleRole::App {
            return Err("an agent declaration requires role \"app\"".to_string());
        }

        if self.window_policy.is_some()
            && (!matches!(self.role, CapsuleRole::App | CapsuleRole::Viewer)
                || !(matches!(
                    (&self.execution_type(), &self.execution),
                    (CapsuleType::Wasm, Some(CapsuleExecution::Component))
                ) || (self.execution_type() == CapsuleType::WebProjection
                    && self.execution == Some(CapsuleExecution::WebProjection)
                    && self.projections.contains(&CapsuleProjection::Web))))
        {
            return Err("window_policy requires an app or viewer with component execution or a web projection".to_string());
        }

        // Reject path traversal and absolute paths in entrypoint
        if self.entrypoint.contains("..") {
            return Err(format!(
                "entrypoint \"{}\" contains path traversal (\"..\" is not allowed)",
                self.entrypoint
            ));
        }
        if self.entrypoint.starts_with('/') || self.entrypoint.starts_with('\\') {
            return Err(format!(
                "entrypoint \"{}\" must be a relative path",
                self.entrypoint
            ));
        }

        if let Some(icon) = &self.icon {
            let icon = icon.trim();
            if icon.is_empty() {
                return Err("icon must not be empty when declared".to_string());
            }
            if icon.contains("..") {
                return Err(format!(
                    "icon \"{icon}\" contains path traversal (\"..\" is not allowed)"
                ));
            }
            if icon.starts_with('/') || icon.starts_with('\\') {
                return Err(format!("icon \"{icon}\" must be a relative path"));
            }
        }

        // An app's own kernel is one of its files. The machine starts it by
        // this path, so it cannot name a file of the computer.
        let kernel = self.microvm.as_ref().and_then(|vm| vm.kernel.as_deref());
        if let Some(kernel) = kernel {
            if kernel.trim().is_empty()
                || kernel.contains("..")
                || kernel.contains('\\')
                || kernel.starts_with('/')
            {
                return Err(format!(
                    "microvm.kernel \"{kernel}\" must be a file inside the capsule"
                ));
            }
        }

        if self.name.trim().is_empty() {
            return Err("manifest name must not be empty".to_string());
        }

        self.validate_execution_metadata()?;

        if self.role == CapsuleRole::Content && self.capsule_type != CapsuleType::Data {
            return Err("content capsules must use type=data".to_string());
        }
        if self.role.is_app_viewer_or_content() {
            if self.permissions.guest_network {
                return Err(format!(
                    "{} capsules cannot request guest_network; use a provider capsule for raw network backends",
                    self.role.as_str()
                ));
            }
            if self.permissions.host_process {
                return Err(format!(
                    "{} capsules cannot request host-process execution; use a provider capsule for host services",
                    self.role.as_str()
                ));
            }
            if self.provides.is_some() {
                return Err(format!(
                    "{} capsules cannot provide protocol namespaces",
                    self.role.as_str()
                ));
            }
            if self
                .requires
                .iter()
                .any(|req| req.kind == RequirementKind::External)
            {
                return Err(format!(
                    "{} capsules cannot require external host dependencies; put protocol/tool adapters behind provider capsules",
                    self.role.as_str()
                ));
            }
            if self
                .providers
                .as_ref()
                .is_some_and(|providers| !providers.is_empty())
            {
                return Err(format!(
                    "{} capsules cannot choose provider implementations; the runtime/provider layer owns local vs network routing",
                    self.role.as_str()
                ));
            }
            if self
                .microvm
                .as_ref()
                .and_then(|microvm| microvm.http_port)
                .is_some()
            {
                return Err(format!(
                    "{} capsules cannot expose microVM HTTP ports; use a host adapter or a provider capsule",
                    self.role.as_str()
                ));
            }
        }
        if self.permissions.host_process
            && (self.role != CapsuleRole::Provider || self.provides.is_none())
        {
            return Err(
                "host-process execution requires a provider capsule with an explicit provides namespace"
                    .to_string(),
            );
        }
        if self.permissions.guest_network
            && (self.role != CapsuleRole::Provider || self.provides.is_none())
        {
            return Err(
                "guest_network requires a provider capsule with an explicit provides namespace"
                    .to_string(),
            );
        }
        if self.provides.is_some() && self.role != CapsuleRole::Provider {
            return Err("only provider capsules can provide protocol namespaces".to_string());
        }
        if self.role == CapsuleRole::Provider && self.provides.is_none() {
            return Err("provider capsules must declare a provides namespace".to_string());
        }
        if self.role == CapsuleRole::Provider {
            let authority = self
                .authority
                .as_ref()
                .ok_or_else(|| "provider capsules must declare authority metadata".to_string())?;
            authority.validate()?;
        } else if self.authority.is_some() {
            return Err("authority metadata is only valid on provider capsules".to_string());
        }

        // Reject path traversal in viewer field (same rules as entrypoint)
        if let Some(viewer) = &self.viewer {
            if self.role != CapsuleRole::Content {
                return Err("viewer is only valid on content capsules".to_string());
            }
            if viewer.contains("..") {
                return Err(format!(
                    "viewer \"{}\" contains path traversal (\"..\" is not allowed)",
                    viewer
                ));
            }
            if viewer.starts_with('/') || viewer.starts_with('\\') {
                return Err(format!(
                    "viewer \"{}\" must be a relative path or capsule name",
                    viewer
                ));
            }
        }

        if self.requires.iter().any(|req| req.name.trim().is_empty()) {
            return Err("requirement name must not be empty".to_string());
        }
        crate::pinned_manifest::validate_pins(self.requires.iter().map(|req| {
            (
                req.name.as_str(),
                req.kind == RequirementKind::Capsule,
                req.cid.as_deref(),
            )
        }))
        .map_err(|(code, name)| format!("{code}: {name}"))?;

        if let Some(provides) = &self.provides {
            if !is_allowed_uri_scheme(provides) {
                return Err(format!(
                    "unsupported URI scheme in provides \"{}\"; allowed: elastos://, localhost://",
                    provides
                ));
            }
        }

        // An ask's resource passes the same checks as a capability: one
        // loop, so `asks` is never a way round a role rule. Every ask's
        // resource is therefore checked here, before any ask's actions.
        let asked = self.asks.iter().map(|ask| &ask.resource);
        for cap in self.capabilities.iter().chain(asked) {
            if !is_allowed_uri_scheme(cap) {
                return Err(format!(
                    "unsupported URI scheme in capability \"{}\"; allowed: elastos://, localhost://",
                    cap
                ));
            }
            if self.role.is_app_viewer_or_content() {
                if is_system_only_backend_resource(cap) {
                    return Err(format!(
                        "{} capsules cannot request system-only backend capability \"{}\"; use the product/provider contract instead",
                        self.role.as_str(),
                        cap
                    ));
                }
                if is_runtime_system_service_resource(cap) {
                    return Err(format!(
                        "{} capsules cannot request runtime system-service storage \"{}\"",
                        self.role.as_str(),
                        cap
                    ));
                }
            }
        }

        self.validate_interfaces()?;
        self.validate_asks()?;
        self.validate_access()?;
        self.validate_part_makers()?;
        self.resources.validate()?;

        for storage in &self.permissions.storage {
            if !is_allowed_uri_scheme(storage) {
                return Err(format!(
                    "unsupported URI scheme in storage permission \"{}\"; allowed: elastos://, localhost://",
                    storage
                ));
            }
            if self.role.is_app_viewer_or_content() && is_runtime_system_service_resource(storage) {
                return Err(format!(
                    "{} capsules cannot request runtime system-service storage \"{}\"",
                    self.role.as_str(),
                    storage
                ));
            }
            if self.role.is_app_viewer_or_content() && is_system_only_backend_resource(storage) {
                return Err(format!(
                    "{} capsules cannot request system-only backend storage \"{}\"; use the product/provider contract instead",
                    self.role.as_str(),
                    storage
                ));
            }
        }

        Ok(())
    }

    /// Each ask in the list's order, then the rule that a manifest has one
    /// ceiling: `asks`, or `capabilities` and storage permissions, not both.
    fn validate_asks(&self) -> Result<(), String> {
        let mut resources = BTreeSet::new();
        for ask in &self.asks {
            if ask.actions.is_empty() {
                return Err(format!(
                    "ask_invalid: the ask for \"{}\" lists no action",
                    ask.resource
                ));
            }
            let mut actions = BTreeSet::new();
            for action in &ask.actions {
                if !actions.insert(*action) {
                    return Err(format!(
                        "ask_invalid: the ask for \"{}\" repeats the action \"{}\"",
                        ask.resource,
                        action.as_str()
                    ));
                }
            }
            if !resources.insert(canonicalize_resource_uri(&ask.resource)) {
                return Err(format!(
                    "ask_invalid: \"{}\" is asked for twice",
                    ask.resource
                ));
            }
        }
        let other_ceiling = !self.capabilities.is_empty() || !self.permissions.storage.is_empty();
        if !self.asks.is_empty() && other_ceiling {
            return Err(
                "asks_conflict: a manifest with asks may not also declare capabilities or storage permissions"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// A paid item's policy: on a bounded Bus component, or on a connection
    /// module as its pass, each field in its one spelling.
    fn validate_access(&self) -> Result<(), String> {
        let Some(access) = &self.access else {
            return crate::wit_pins::without_a_paid_item(&self.wit_interfaces);
        };
        // A component is already held to type wasm and its contract's WIT.
        let module = self.runtime_abi == Some(CapsuleRuntimeAbi::CarrierLibraryV1);
        if !module && (!self.is_component_capsule() || !self.uses_bounded_bus()) {
            return Err(format!(
                "access_policy_not_allowed_for_role: only a bounded Bus component may declare access, not a {} {:?} capsule",
                self.role.as_str(),
                self.execution_type()
            ));
        }
        let chain = access.chain.as_bytes();
        let chain_byte = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-';
        if !(1..=64).contains(&chain.len()) || !chain.iter().all(chain_byte) {
            return Err(format!(
                "access_policy_invalid_chain: {:?} is not 1 to 64 of a-z, 0-9 and -",
                access.chain
            ));
        }
        let hex = access.contract.strip_prefix("0x").unwrap_or_default();
        let lower_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if hex.len() != 40 || !hex.bytes().all(lower_hex) {
            return Err(format!(
                "access_policy_invalid_contract: {:?} is not 0x and 40 lowercase hex digits",
                access.contract
            ));
        }
        let id = access.item_id.as_str();
        let too_big = id.len() == UINT256_MAX.len() && id > UINT256_MAX;
        if !(1..=UINT256_MAX.len()).contains(&id.len())
            || !id.bytes().all(|b| b.is_ascii_digit())
            || (id.len() > 1 && id.starts_with('0'))
            || too_big
        {
            return Err(format!(
                "access_policy_invalid_item_id: {:?} is not a uint256 in decimal without leading zeros",
                access.item_id
            ));
        }
        crate::access_witness::check(&access.witnesses)
    }

    /// Only an app that can bring parts names their makers, each one with a
    /// name and a key in its one spelling. Home checks the signature itself.
    fn validate_part_makers(&self) -> Result<(), String> {
        if self.part_makers.is_empty() {
            return Ok(());
        }
        if !self.is_component_capsule() || !self.uses_bounded_bus() {
            return Err(
                "part_makers_not_allowed: only an app that brings parts names their makers".into(),
            );
        }
        if self.part_makers.len() > 32 {
            return Err("part_makers_too_many: an app has at most 32 parts".into());
        }
        for (part, maker) in &self.part_makers {
            let part_byte = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
            if !(1..=128).contains(&part.len()) || !part.bytes().all(part_byte) {
                return Err(format!(
                    "part_makers_invalid_part: {part:?} is not the name of a part"
                ));
            }
            let key = maker.strip_prefix("did:key:z6Mk").unwrap_or_default();
            if maker.len() != 56 || !key.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err(format!(
                    "part_makers_invalid_maker: {maker:?} is not a maker's did:key"
                ));
            }
        }
        Ok(())
    }

    /// Returns true if this manifest uses the v1 schema format.
    pub fn is_v1(&self) -> bool {
        self.schema == SCHEMA_V1
    }

    pub fn is_component_capsule(&self) -> bool {
        self.runtime_abi.as_ref() == Some(&CapsuleRuntimeAbi::ElastosComponentV1)
            || self.execution.as_ref() == Some(&CapsuleExecution::Component)
            || self.bus_contract.as_deref() == Some(ELASTOS_BUS_V1_CONTRACT)
            || self.bus_contract.as_deref() == Some(WHOLE_BUS_V2_CONTRACT)
    }

    /// How this app names a right: see [`crate::Form`]. One that mixes the two
    /// forms never comes this far.
    pub fn form(&self) -> crate::Form {
        crate::wit_pins::form_of(&self.wit_interfaces).unwrap_or(crate::Form::Earlier)
    }

    /// True when this app names each interface package that it uses. An app of
    /// ElastOS 2.0.2 names Bus v1 as a whole instead.
    pub fn uses_bounded_bus(&self) -> bool {
        !self.wit_interfaces.is_empty()
    }

    pub fn is_runtime_projection(&self) -> bool {
        self.runtime_abi.as_ref() == Some(&CapsuleRuntimeAbi::RuntimeProjectionV1)
            || self.execution.as_ref() == Some(&CapsuleExecution::WebProjection)
            || self.bus_contract.as_deref() == Some(ELASTOS_RUNTIME_PROJECTION_V1_CONTRACT)
    }

    /// Actual Runtime boundary, independent of legacy on-wire type labels.
    /// Keep the original fields unchanged for signatures and older update clients.
    pub fn execution_type(&self) -> CapsuleType {
        if self.is_runtime_projection() {
            return CapsuleType::WebProjection;
        }
        if self.role == CapsuleRole::Provider
            && matches!(self.capsule_type, CapsuleType::Wasm | CapsuleType::MicroVM)
            && !self.is_component_capsule()
        {
            return CapsuleType::NativeProvider;
        }
        if self.role == CapsuleRole::Shell
            && self.name == "shell"
            && self.capsule_type == CapsuleType::MicroVM
            && self.entrypoint == "rootfs.ext4"
        {
            return CapsuleType::NativeHost;
        }
        self.capsule_type.clone()
    }

    pub fn effective_execution(&self) -> Option<CapsuleExecution> {
        match self.execution_type() {
            CapsuleType::WebProjection => Some(CapsuleExecution::WebProjection),
            CapsuleType::NativeProvider => Some(CapsuleExecution::NativeProvider),
            CapsuleType::NativeHost => Some(CapsuleExecution::NativeHost),
            _ => self.execution.clone(),
        }
    }

    fn validate_interfaces(&self) -> Result<(), String> {
        let mut interface_ids = BTreeSet::new();
        for interface in &self.interfaces {
            interface.validate()?;
            if !interface_ids.insert(interface.id.as_str()) {
                return Err(format!(
                    "manifest declares duplicate interface id {}",
                    interface.id
                ));
            }
        }
        Ok(())
    }

    fn validate_execution_metadata(&self) -> Result<(), String> {
        if let Some(bus_contract) = &self.bus_contract {
            validate_descriptor_id("bus_contract", bus_contract)?;
        }
        if let Some(wit_world_sha256) = &self.wit_world_sha256 {
            validate_sha256_hex("wit_world_sha256", wit_world_sha256)?;
        }
        if self.runtime_abi.as_ref() == Some(&CapsuleRuntimeAbi::WasiPreview1) {
            return Err(
                "WASI Preview 1 is not a supported product capsule ABI; use elastos.component/v1 or elastos.runtime-projection/v1"
                    .to_string(),
            );
        }
        if matches!(
            self.execution.as_ref(),
            Some(CapsuleExecution::WasiReceipt | CapsuleExecution::WasiApp)
        ) {
            return Err(
                "WASI Preview 1 execution metadata is not supported for product capsules"
                    .to_string(),
            );
        }

        let mut projections = BTreeSet::new();
        for projection in &self.projections {
            if !projections.insert(projection.as_str()) {
                return Err(format!(
                    "manifest declares duplicate projection {}",
                    projection.as_str()
                ));
            }
        }

        if self.role == CapsuleRole::Content
            && self
                .projections
                .iter()
                .any(|projection| projection != &CapsuleProjection::Content)
        {
            return Err(
                "content capsules may only declare content projection metadata".to_string(),
            );
        }

        if !self.is_component_capsule() && self.uses_bounded_bus() {
            return Err("wit_interfaces is only allowed on component capsules".to_string());
        }

        if self.is_component_capsule() {
            if self.capsule_type != CapsuleType::Wasm {
                return Err("component capsules must use type=wasm".to_string());
            }
            if self.runtime_abi.as_ref() != Some(&CapsuleRuntimeAbi::ElastosComponentV1) {
                return Err(
                    "component capsules must declare runtime_abi=\"elastos.component/v1\""
                        .to_string(),
                );
            }
            if self.execution.as_ref() != Some(&CapsuleExecution::Component) {
                return Err("component capsules must declare execution=\"component\"".to_string());
            }
            if self.uses_bounded_bus() {
                self.validate_modular_wit_shape()?;
            } else {
                self.validate_whole_component_wit()?;
            }
        }
        if self.capsule_type == CapsuleType::WebProjection || self.is_runtime_projection() {
            if !matches!(
                self.capsule_type,
                CapsuleType::Wasm | CapsuleType::WebProjection
            ) {
                return Err(
                    "web projection capsules must use type=wasm (legacy) or web-projection"
                        .to_string(),
                );
            }
            if !matches!(
                self.role,
                CapsuleRole::App | CapsuleRole::Viewer | CapsuleRole::Shell
            ) {
                return Err(
                    "web projection capsules require an app, viewer or shell role".to_string(),
                );
            }
            if self.execution.as_ref() != Some(&CapsuleExecution::WebProjection) {
                return Err(
                    "web projection capsules must declare execution=web-projection".to_string(),
                );
            }
            if self.microvm.is_some() || self.wit_world_sha256.is_some() {
                return Err(
                    "web projection capsules cannot declare microVM or component metadata"
                        .to_string(),
                );
            }
            if self.runtime_abi.as_ref() != Some(&CapsuleRuntimeAbi::RuntimeProjectionV1) {
                return Err(
                    "web projection capsules must declare runtime_abi=\"elastos.runtime-projection/v1\""
                        .to_string(),
                );
            }
            if self.bus_contract.as_deref() != Some(ELASTOS_RUNTIME_PROJECTION_V1_CONTRACT) {
                return Err(format!(
                    "web projection capsules must declare bus_contract=\"{}\"",
                    ELASTOS_RUNTIME_PROJECTION_V1_CONTRACT
                ));
            }
            if !self.projections.contains(&CapsuleProjection::Web) {
                return Err("web projection capsules must declare a web projection".to_string());
            }
        }

        let carrier_library = self.runtime_abi == Some(CapsuleRuntimeAbi::CarrierLibraryV1);
        let native_provider_abi =
            carrier_library || self.runtime_abi == Some(CapsuleRuntimeAbi::ProviderStdioV1);
        if self.capsule_type == CapsuleType::NativeProvider
            || self.execution.as_ref() == Some(&CapsuleExecution::NativeProvider)
            || native_provider_abi
        {
            if self.capsule_type != CapsuleType::NativeProvider
                || self.role != CapsuleRole::Provider
                || self.execution.as_ref() != Some(&CapsuleExecution::NativeProvider)
                || !native_provider_abi
            {
                return Err("native providers require role=provider, type=native-provider, execution=native-provider and runtime_abi=elastos.provider-stdio/v1 or elastos.carrier-library/v1".to_string());
            }
            if carrier_library
                && !matches!(
                    self.provides.as_deref(),
                    Some("elastos://carrier" | "elastos://carrier/*")
                )
            {
                return Err(
                    "Carrier libraries require provides=elastos://carrier or elastos://carrier/*"
                        .to_string(),
                );
            }
            if self.microvm.is_some()
                || self.bus_contract.is_some()
                || self.wit_world_sha256.is_some()
            {
                return Err("native providers cannot declare microVM, component or projection execution metadata".to_string());
            }
        }
        if (self.capsule_type == CapsuleType::NativeHost
            || self.execution.as_ref() == Some(&CapsuleExecution::NativeHost)
            || self.runtime_abi.as_ref() == Some(&CapsuleRuntimeAbi::NativeHost))
            && (self.capsule_type != CapsuleType::NativeHost
                || self.execution.as_ref() != Some(&CapsuleExecution::NativeHost)
                || self.runtime_abi.as_ref() != Some(&CapsuleRuntimeAbi::NativeHost)
                || self.role != CapsuleRole::Shell
                || self.name != "shell"
                || self.entrypoint != "shell"
                || self.microvm.is_some()
                || self.bus_contract.is_some()
                || self.wit_world_sha256.is_some()
                || !self.projections.is_empty())
        {
            return Err("native-host metadata describes only the existing trusted shell helper: role=shell, name=shell, entrypoint=shell, type/execution/runtime_abi=native-host".to_string());
        }
        if (self.execution.as_ref() == Some(&CapsuleExecution::Microvm)
            || self.runtime_abi.as_ref() == Some(&CapsuleRuntimeAbi::MicrovmLinux)
            || self.microvm.is_some())
            && self.capsule_type != CapsuleType::MicroVM
        {
            return Err("microVM execution metadata requires type=microvm".to_string());
        }
        if (self.execution.as_ref() == Some(&CapsuleExecution::Data)
            || self.runtime_abi.as_ref() == Some(&CapsuleRuntimeAbi::Data))
            && self.capsule_type != CapsuleType::Data
        {
            return Err("data execution metadata requires type=data".to_string());
        }

        Ok(())
    }

    /// An app of ElastOS 2.0.2 names its one interface file. A failed package
    /// check never reaches this path.
    fn validate_whole_component_wit(&self) -> Result<(), String> {
        match self.bus_contract.as_deref() {
            Some(ELASTOS_BUS_V1_CONTRACT) => {}
            Some(WHOLE_BUS_V2_CONTRACT) => return Err(NO_WHOLE_BUS_V2.to_string()),
            _ => {
                return Err(
                    "component capsules must name their interfaces in wit_interfaces".to_string(),
                );
            }
        }
        let expected_hash = elastos_bus_v1_wit_sha256();
        if self.wit_world_sha256.as_deref() != Some(expected_hash.as_str()) {
            return Err(format!(
                "component capsules must declare wit_world_sha256=\"{expected_hash}\" for {ELASTOS_BUS_V1_WORLD}"
            ));
        }
        Ok(())
    }

    /// Modular pins replace the whole-file WIT hash.
    fn validate_modular_wit_shape(&self) -> Result<(), String> {
        if self.wit_world_sha256.is_some() {
            return Err("modular component capsules cannot declare wit_world_sha256".to_string());
        }
        if let Some(contract) = self.bus_contract.as_deref() {
            return Err(format!(
                "modular component capsules cannot declare bus_contract=\"{contract}\""
            ));
        }
        if ["elastos:ui@0.2", "elastos:ui@0.3"]
            .iter()
            .all(|id| self.wit_interfaces.contains_key(*id))
        {
            return Err("wit_interfaces names two screens; an app has one".to_string());
        }
        if self.wit_interfaces.contains_key(crate::HOME_VIEW_PIN) && self.role != CapsuleRole::Shell
        {
            let id = crate::HOME_VIEW_PIN;
            return Err(format!("only a view of Home may name \"{id}\""));
        }
        if !self.wit_interfaces.contains_key("elastos:core@0.1") {
            return Err("modular component capsules must pin \"elastos:core@0.1\"".to_string());
        }
        for (id, digest) in &self.wit_interfaces {
            validate_descriptor_id("wit_interfaces id", id)?;
            if !valid_wit_pin_id(id) {
                return Err(format!("wit_interfaces names invalid interface \"{id}\""));
            }
            validate_sha256_hex(&format!("wit_interfaces digest for \"{id}\""), digest)?;
        }
        Ok(())
    }
}

fn valid_wit_pin_id(id: &str) -> bool {
    let Some((name, version)) = id.strip_prefix("elastos:").and_then(|s| s.split_once('@')) else {
        return false;
    };
    let Some((major, minor)) = version.split_once('.') else {
        return false;
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    name.split('-').all(|word| {
        word.starts_with(|c: char| c.is_ascii_lowercase())
            && word
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    }) && digits(major)
        && digits(minor)
}

fn is_allowed_uri_scheme(uri: &str) -> bool {
    is_supported_resource_scheme(uri)
}

fn validate_descriptor_id(kind: &str, value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{} must not be empty", kind));
    }
    if trimmed != value {
        return Err(format!("{} must not contain surrounding whitespace", kind));
    }
    if value.len() > 128 {
        return Err(format!("{} must be 128 bytes or shorter", kind));
    }
    if value
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(format!(
            "{} must not contain whitespace or control characters",
            kind
        ));
    }
    Ok(())
}

fn validate_sha256_hex(kind: &str, value: &str) -> Result<(), String> {
    if value.len() != 64 {
        return Err(format!(
            "{} must be a 64-character SHA-256 hex digest",
            kind
        ));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(format!("{} must use lowercase SHA-256 hex", kind));
    }
    Ok(())
}

fn validate_json_schema(kind: &str, schema: Option<&Value>) -> Result<(), String> {
    let Some(schema) = schema else {
        return Ok(());
    };
    if schema.is_object() || schema.is_boolean() {
        return Ok(());
    }
    Err(format!("{} schema must be a JSON object or boolean", kind))
}

/// One entry of a capsule's ceiling: a resource pattern and the actions that
/// may be asked for on it. `actions` is `None` for a manifest without asks,
/// whose `capabilities` and storage permissions name resources only: any
/// action, as before asks existed. An entry grants nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityBound {
    pub resource: String,
    pub actions: Option<Vec<AskAction>>,
}

impl AuthorityBound {
    /// Whether this entry lets `action`, one of the Runtime's seven action
    /// words in lower case, be asked for on a resource its pattern covers.
    pub fn allows_action(&self, action: &str) -> bool {
        let listed = |actions: &Vec<AskAction>| actions.iter().any(|it| it.as_str() == action);
        self.actions.as_ref().is_none_or(listed)
    }
}

/// The pattern, and after it the actions when the entry states them:
/// `elastos://did/* [read, write]`.
impl std::fmt::Display for AuthorityBound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.resource)?;
        if let Some(actions) = &self.actions {
            let words: Vec<&str> = actions.iter().map(|action| action.as_str()).collect();
            write!(f, " [{}]", words.join(", "))?;
        }
        Ok(())
    }
}

/// A resource pattern alone: any action on it.
impl From<String> for AuthorityBound {
    fn from(resource: String) -> Self {
        AuthorityBound {
            resource,
            actions: None,
        }
    }
}

impl From<&str> for AuthorityBound {
    fn from(resource: &str) -> Self {
        resource.to_string().into()
    }
}

/// Equal to a bare resource pattern only when it bounds no action.
impl PartialEq<str> for AuthorityBound {
    fn eq(&self, resource: &str) -> bool {
        self.actions.is_none() && self.resource == resource
    }
}

impl PartialEq<&str> for AuthorityBound {
    fn eq(&self, resource: &&str) -> bool {
        self == *resource
    }
}

impl PartialEq<String> for AuthorityBound {
    fn eq(&self, resource: &String) -> bool {
        self == resource.as_str()
    }
}

/// One entry of a manifest's `asks`: a resource and the actions asked on it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ManifestAsk {
    pub resource: String,
    pub actions: Vec<AskAction>,
}

/// The Runtime's seven action words. They are spelled here because the
/// Runtime's own `Action` lives in a crate that depends on this one; a test
/// in that crate fails if the two lists differ.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase", try_from = "String")]
pub enum AskAction {
    Read,
    Write,
    Execute,
    Message,
    Delete,
    Admin,
    Buy,
}

impl AskAction {
    pub const ALL: [AskAction; 7] = [
        AskAction::Read,
        AskAction::Write,
        AskAction::Execute,
        AskAction::Message,
        AskAction::Delete,
        AskAction::Admin,
        AskAction::Buy,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AskAction::Read => "read",
            AskAction::Write => "write",
            AskAction::Execute => "execute",
            AskAction::Message => "message",
            AskAction::Delete => "delete",
            AskAction::Admin => "admin",
            AskAction::Buy => "buy",
        }
    }
}

impl TryFrom<String> for AskAction {
    type Error = String;

    fn try_from(word: String) -> Result<Self, Self::Error> {
        AskAction::ALL
            .into_iter()
            .find(|action| action.as_str() == word)
            .ok_or_else(|| format!("ask_invalid: \"{word}\" is not a Runtime action"))
    }
}

/// A paid item's signed policy: the chain, the item contract and the item
/// id a holder must own. Read only from the signed manifest.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AccessPolicy {
    /// The chain-provider id, as `base-mainnet`.
    pub chain: String,
    /// `0x` and 40 hex digits; read in either case and kept lowercase.
    #[serde(deserialize_with = "lowercase_hex")]
    pub contract: String,
    /// A uint256 in decimal, as a string.
    pub item_id: String,
    /// The nodes whose word the app takes about its item, instead of Home's.
    /// Without any, the app believes its Home, and the policy signs the bytes
    /// it signed before this field existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub witnesses: Vec<crate::access_witness::AccessWitness>,
}

impl AccessPolicy {
    /// Canonical paid-item id as `chain:contract:item_id`.
    ///
    /// `validate_access` forbids `:` in each field, so this mapping is
    /// injective and matches the item id format used by access proofs.
    pub fn canonical_item_id(&self) -> String {
        format!("{}:{}:{}", self.chain, self.contract, self.item_id)
    }
}

/// 2^256 - 1 in decimal: the largest item id.
const UINT256_MAX: &str =
    "115792089237316195423570985008687907853269984665640564039457584007913129639935";

/// Lowercases the hex digits after a `0x`, so one address has one spelling
/// in the signed text. Any other text is kept for `validate` to refuse.
fn lowercase_hex<'de, D: serde::Deserializer<'de>>(reader: D) -> Result<String, D::Error> {
    let text = String::deserialize(reader)?;
    Ok(match text.strip_prefix("0x") {
        Some(hex) => format!("0x{}", hex.to_ascii_lowercase()),
        None => text,
    })
}

/// What a capsule's signer declares about it as an agent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentDeclaration {
    pub kind: AgentKind,
}

/// Declared agent kinds. An unknown kind fails to parse.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Agent,
}

/// Provider-only authority metadata.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProviderAuthority {
    pub reason: String,
    pub capabilities: Vec<ProviderCapabilitySchema>,
    pub audit_events: Vec<String>,
    /// Approved confinement rights (I-B3-5), in the declared-rights contract
    /// shape: an id, then the confinement rules that id grants.
    ///
    /// The Runtime grants only declared rights: a confined provider that names
    /// none does not start. Release manifests carry them in
    /// permissions.confinement.
    #[serde(default)]
    pub rights: Vec<ProviderRight>,
    /// Signed engine-only rights; absence grants no engine authority.
    /// Omitted rights keep existing manifests' signing bytes stable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub engine_rights: Vec<ProviderRight>,
}

/// One approved confinement right in provider authority metadata.
///
/// The id comes from the Runtime's approved right list; the manifest never
/// widens that list (`ProviderAuthority::validate` refuses an unknown id).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProviderRight {
    pub id: String,
    pub rules: Vec<String>,
}

/// The right ids the Runtime's confinement generator approves.
pub const APPROVED_RIGHT_IDS: [&str; 4] = ["storage", "bound-executable", "model-gpu", "engine"];

impl ProviderAuthority {
    fn validate(&self) -> Result<(), String> {
        if self.reason.trim().is_empty() {
            return Err("provider authority reason must not be empty".to_string());
        }
        if self.capabilities.is_empty() {
            return Err(
                "provider authority must declare at least one capability schema".to_string(),
            );
        }
        if self.audit_events.is_empty() {
            return Err("provider authority must declare expected audit events".to_string());
        }
        for capability in &self.capabilities {
            capability.validate()?;
        }
        for event in &self.audit_events {
            if event.trim().is_empty() {
                return Err("provider authority audit event must not be empty".to_string());
            }
        }
        for rights in [&self.rights, &self.engine_rights] {
            let mut seen_ids: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
            for right in rights {
                if !APPROVED_RIGHT_IDS.contains(&right.id.as_str()) {
                    return Err(format!(
                        "provider authority right \"{}\" is not an approved right id",
                        right.id
                    ));
                }
                if !seen_ids.insert(right.id.as_str()) {
                    return Err(format!(
                        "provider authority right \"{}\" is declared more than once",
                        right.id
                    ));
                }
                if right.rules.is_empty() {
                    return Err(format!(
                        "provider authority right \"{}\" must declare its rules",
                        right.id
                    ));
                }
                if right.rules.iter().any(|rule| rule.trim().is_empty()) {
                    return Err(format!(
                        "provider authority right \"{}\" must not declare an empty rule",
                        right.id
                    ));
                }
                let mut rules: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
                for rule in &right.rules {
                    if !rules.insert(rule.trim()) {
                        return Err(format!(
                            "provider authority right \"{}\" declares the same rule more than once",
                            right.id
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

/// A reviewable provider capability surface.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProviderCapabilitySchema {
    pub resource: String,
    pub actions: Vec<String>,
    pub operations: Vec<String>,
}

impl ProviderCapabilitySchema {
    fn validate(&self) -> Result<(), String> {
        if !is_allowed_uri_scheme(&self.resource) {
            return Err(format!(
                "unsupported URI scheme in provider authority resource \"{}\"; allowed: elastos://, localhost://",
                self.resource
            ));
        }
        if self.actions.is_empty() {
            return Err("provider authority capability must declare actions".to_string());
        }
        if self.operations.is_empty() {
            return Err("provider authority capability must declare operations".to_string());
        }
        for action in &self.actions {
            if !matches!(
                action.as_str(),
                "read" | "write" | "execute" | "delete" | "message" | "admin" | "buy"
            ) {
                return Err(format!(
                    "unsupported provider authority action \"{}\"",
                    action
                ));
            }
        }
        for operation in &self.operations {
            if operation.trim().is_empty() {
                return Err("provider authority operation must not be empty".to_string());
            }
        }
        Ok(())
    }
}

/// Current capsule execution ABI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum CapsuleRuntimeAbi {
    #[serde(rename = "native-host")]
    NativeHost,
    #[serde(rename = "elastos.provider-stdio/v1")]
    ProviderStdioV1,
    /// Identifies a Carrier library for bundle naming. Staging requires stdio.
    #[serde(rename = "elastos.carrier-library/v1")]
    CarrierLibraryV1,
    #[serde(rename = "wasi-preview1")]
    WasiPreview1,
    #[serde(rename = "elastos.runtime-projection/v1")]
    RuntimeProjectionV1,
    #[serde(rename = "elastos.component/v1")]
    ElastosComponentV1,
    #[serde(rename = "microvm-linux")]
    MicrovmLinux,
    #[serde(rename = "data")]
    Data,
}

/// Current execution shape for a capsule.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum CapsuleExecution {
    NativeHost,
    NativeProvider,
    WasiReceipt,
    WasiApp,
    WebProjection,
    Component,
    Microvm,
    Data,
}

/// Presentation within one Home GUI session, independent of Runtime authority.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CapsuleWindowPolicy {
    /// Ordinary Open focuses the existing window; Home omits blank New Window.
    Single,
    /// Each Open may create an independent window. The capsule owns any
    /// selection-aware New Window command; Home supplies no blank command.
    Multiple,
    /// Query-free Open reuses a window; Home supplies blank New Window even
    /// with capsule-owned menus. Explicit and content launches are independent.
    Hybrid,
}

/// Product-visible projection surface declared by a capsule manifest.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum CapsuleProjection {
    Web,
    Cli,
    Terminal,
    Facts,
    Affordances,
    Gates,
    AuditMirror,
    Carrier,
    Content,
}

impl CapsuleProjection {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Cli => "cli",
            Self::Terminal => "terminal",
            Self::Facts => "facts",
            Self::Affordances => "affordances",
            Self::Gates => "gates",
            Self::AuditMirror => "audit-mirror",
            Self::Carrier => "carrier",
            Self::Content => "content",
        }
    }
}

/// The most model tokens a signed manifest may name. An absent ask is none.
pub const MAX_MODEL_TOKENS: u64 = 1_000_000_000_000;

/// Resource limits for a capsule
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceLimits {
    #[serde(default = "default_memory")]
    pub memory_mb: u32,

    #[serde(default = "default_cpu")]
    pub cpu_shares: u32,

    #[serde(default)]
    pub gpu: bool,

    /// Model-token ceiling. Absent asks for none, and the bytes are signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_tokens: Option<u64>,
}

impl ResourceLimits {
    /// The model-token ceiling this manifest asks for. Absent asks for none.
    pub fn model_token_ceiling(&self) -> u64 {
        self.model_tokens.unwrap_or(0)
    }

    fn validate(&self) -> Result<(), String> {
        if self.model_token_ceiling() > MAX_MODEL_TOKENS {
            return Err(format!("model_tokens exceeds {MAX_MODEL_TOKENS}"));
        }
        Ok(())
    }
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            memory_mb: default_memory(),
            cpu_shares: default_cpu(),
            gpu: false,
            model_tokens: None,
        }
    }
}

fn default_memory() -> u32 {
    64
}

fn default_cpu() -> u32 {
    100
}

/// Permissions requested by a capsule
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Permissions {
    /// Host-process provider execution: runs as a host process (not in a VM).
    /// Used by WebSpace providers that need real network/system access.
    #[serde(default)]
    pub host_process: bool,

    /// Request explicit guest IP networking (TAP) for the microVM.
    /// Default: false — capsules use the serial Carrier bridge (rootless).
    /// Set to true only for compatibility capsules that genuinely need a guest
    /// NIC (for example, a provider exposing a TCP port). Requires
    /// CAP_NET_ADMIN on the runtime.
    #[serde(default)]
    pub guest_network: bool,

    #[serde(default)]
    pub storage: Vec<String>,

    #[serde(default)]
    pub messaging: Vec<String>,

    #[serde(default, deserialize_with = "declared_confinement", skip_serializing)]
    confinement: Option<ProviderConfinement>,
}

/// Configuration for MicroVM capsules (crosvm)
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MicroVmConfig {
    /// Path to the vmlinux kernel (relative to capsule directory)
    #[serde(default)]
    pub kernel: Option<String>,

    /// Kernel boot arguments
    #[serde(default = "default_boot_args")]
    pub boot_args: String,

    /// HTTP port to forward for browser access
    #[serde(default)]
    pub http_port: Option<u16>,

    /// Number of vCPUs (default: 1)
    #[serde(default)]
    pub vcpu_count: Option<u8>,

    /// CID of the rootfs image for content-addressed loading
    #[serde(default)]
    pub rootfs_cid: Option<String>,

    /// CID of the kernel image for content-addressed loading
    #[serde(default)]
    pub kernel_cid: Option<String>,

    /// Size of the rootfs in bytes (for progress display during download)
    #[serde(default)]
    pub rootfs_size: Option<u64>,

    /// Persistent data disk size in MB (survives VM restarts)
    #[serde(default)]
    pub persistent_storage_mb: Option<u32>,
}

fn default_boot_args() -> String {
    "console=ttyS0 reboot=k panic=1 init=/init".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_engine_rights_default_and_malformed_rows() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../capsules/model-provider/capsule.json"
        );
        let manifest: CapsuleManifest =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        manifest.validate().unwrap();
        let authority = manifest.authority.unwrap();
        for (id, rules, reason) in [
            ("unknown-engine", vec!["rule"], "unknown-engine"),
            ("engine", vec![], "must declare its rules"),
            ("engine", vec![" "], "empty rule"),
            ("engine", vec!["rule", "rule"], "same rule"),
        ] {
            let mut changed = authority.clone();
            changed.engine_rights = vec![ProviderRight {
                id: id.into(),
                rules: rules.into_iter().map(str::to_string).collect(),
            }];
            assert!(changed.validate().unwrap_err().contains(reason));
        }
        let mut duplicate = authority.clone();
        duplicate
            .engine_rights
            .push(duplicate.engine_rights[0].clone());
        assert!(duplicate.validate().unwrap_err().contains("more than once"));
        let mut raw = serde_json::to_value(&authority).unwrap();
        raw.as_object_mut().unwrap().remove("engine_rights");
        let old: ProviderAuthority = serde_json::from_value(raw.clone()).unwrap();
        assert!(old.engine_rights.is_empty());
        raw["engine_rights"] =
            serde_json::json!([{"id":"engine", "rules":["rule"], "linux_syscalls":"socket"}]);
        assert!(serde_json::from_value::<ProviderAuthority>(raw)
            .unwrap_err()
            .to_string()
            .contains("linux_syscalls"));
    }
    #[test]
    fn manifest_engine_rights_schema_plant() {
        let raw = serde_json::json!({
            "reason": "engine fixture", "capabilities": [], "audit_events": [],
            "engine_rights": [{"id": "engine", "rules": ["engine row"]}]
        });
        let authority: ProviderAuthority = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(authority).unwrap()["engine_rights"],
            raw["engine_rights"]
        );
        assert!(APPROVED_RIGHT_IDS.contains(&"engine"));
    }

    fn agent_app_fixture() -> Value {
        serde_json::json!({
            "schema": "elastos.capsule/v1", "version": "0.1.0", "name": "agent-fixture",
            "role": "app", "type": "wasm", "entrypoint": "main.wasm", "agent": {"kind": "agent"}
        })
    }

    /// A5-S2: the declaration parses as a known kind on an app; an unknown kind,
    /// an extra field or another role is refused.
    #[test]
    fn agent_declaration_parses_only_as_a_known_kind_on_an_app() {
        let manifest: CapsuleManifest = serde_json::from_value(agent_app_fixture()).unwrap();
        manifest.validate().unwrap();
        let declared = Some(AgentDeclaration {
            kind: AgentKind::Agent,
        });
        assert_eq!(manifest.agent, declared);
        let mut unknown_kind = agent_app_fixture();
        unknown_kind["agent"]["kind"] = serde_json::json!("human");
        assert!(serde_json::from_value::<CapsuleManifest>(unknown_kind).is_err());
        let mut extra = agent_app_fixture();
        extra["agent"]["principal"] = serde_json::json!("localhost://UsersAI/other");
        assert!(serde_json::from_value::<CapsuleManifest>(extra).is_err());
        let mut viewer = agent_app_fixture();
        viewer["role"] = serde_json::json!("viewer");
        let manifest: CapsuleManifest = serde_json::from_value(viewer).unwrap();
        assert!(manifest
            .validate()
            .unwrap_err()
            .contains("agent declaration"));
    }

    /// An undeclared manifest serializes with no `agent` key, so existing
    /// signatures still verify.
    #[test]
    fn undeclared_manifest_serializes_without_an_agent_key() {
        let mut value = agent_app_fixture();
        value.as_object_mut().unwrap().remove("agent");
        let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
        assert!(serde_json::to_value(&manifest)
            .unwrap()
            .get("agent")
            .is_none());
    }

    // ── Core parse/validation tests (strict v1 schema) ──────────────

    fn model_content_fixture() -> Value {
        // Synthetic metadata only; this fixture is not a published model package.
        serde_json::json!({
            "schema": "elastos.capsule/v1", "version": "0.1.0",
            "name": "model-fixture", "role": "content", "type": "data",
            "entrypoint": "weights.gguf", "projections": ["content"],
            "model_content": {
                "format": "gguf", "quantization": "Q4_K_M", "engine": "llama.cpp",
                "consumer_interface": "elastos.provider.model",
                "consumer_interface_version": "0.1.0", "minimum_memory_mb": 8192,
                "license": {"spdx_id": "Apache-2.0", "path": "LICENSE"},
                "provenance": {
                    "base_repository": "fixture/base", "base_revision": "a".repeat(40),
                    "base_license": {"spdx_id": "Apache-2.0", "path": "LICENSE.base"},
                    "quantized_repository": "fixture/quantized",
                    "quantized_revision": "b".repeat(40), "path": "PROVENANCE.md"
                }
            }
        })
    }

    #[test]
    fn model_content_metadata_accepts_bounded_gguf() {
        let value = model_content_fixture();
        let manifest: CapsuleManifest = serde_json::from_value(value.clone()).unwrap();
        manifest.validate().unwrap();
        assert_eq!(
            serde_json::to_value(manifest).unwrap()["model_content"],
            value["model_content"]
        );
        for quantization in ["Q1_0", "Q8_0"] {
            let mut model = value.clone();
            model["model_content"]["quantization"] = serde_json::json!(quantization);
            serde_json::from_value::<CapsuleManifest>(model)
                .unwrap()
                .validate()
                .unwrap();
        }
    }

    #[test]
    fn model_content_metadata_rejects_unknown_fields_and_authority() {
        for field in ["extra", "payload_sha256", "payload_size", "provider_route"] {
            let mut value = model_content_fixture();
            value["model_content"][field] = serde_json::json!("untrusted");
            assert!(serde_json::from_value::<CapsuleManifest>(value).is_err());
        }
        for (field, invalid) in [
            ("role", serde_json::json!("app")),
            ("type", serde_json::json!("wasm")),
            ("viewer", serde_json::json!("assistant")),
            ("capabilities", serde_json::json!(["elastos://model/*"])),
            (
                "permissions",
                serde_json::json!({"storage": ["localhost://*"]}),
            ),
        ] {
            let mut value = model_content_fixture();
            value[field] = invalid;
            assert!(serde_json::from_value::<CapsuleManifest>(value)
                .unwrap()
                .validate()
                .is_err());
        }
    }

    #[test]
    fn model_content_metadata_rejects_paths_compatibility_and_unbounded_facts() {
        for (pointer, invalid) in [
            ("/entrypoint", serde_json::json!("../weights.gguf")),
            ("/entrypoint", serde_json::json!("models//weights.gguf")),
            ("/model_content/license/path", serde_json::json!("/LICENSE")),
            (
                "/model_content/provenance/path",
                serde_json::json!("docs/./notice"),
            ),
            (
                "/model_content/provenance/base_revision",
                serde_json::json!("main"),
            ),
            (
                "/model_content/provenance/base_repository",
                serde_json::json!("a".repeat(257)),
            ),
            (
                "/model_content/license/spdx_id",
                serde_json::json!("unknown"),
            ),
            (
                "/model_content/consumer_interface",
                serde_json::json!("elastos.provider.other"),
            ),
            (
                "/model_content/consumer_interface_version",
                serde_json::json!("9.0.0"),
            ),
            ("/model_content/engine", serde_json::json!("ambient")),
            ("/model_content/format", serde_json::json!("executable")),
            ("/model_content/quantization", serde_json::json!("unknown")),
            ("/model_content/minimum_memory_mb", serde_json::json!(0)),
            (
                "/model_content/minimum_memory_mb",
                serde_json::json!(1_048_577),
            ),
            ("/description", serde_json::json!("x".repeat(1025))),
        ] {
            let mut value = model_content_fixture();
            if pointer == "/description" {
                value["description"] = invalid;
            } else {
                *value.pointer_mut(pointer).unwrap() = invalid;
            }
            assert!(
                serde_json::from_value::<CapsuleManifest>(value)
                    .unwrap()
                    .validate()
                    .is_err(),
                "{pointer}"
            );
        }
    }

    /// P8-a: `access` is for a Bus v2 component only, and each of its
    /// fields has one spelling. The contract is read in either case and
    /// kept lowercase; an unknown key in the policy is refused.
    #[test]
    fn access_policy_is_for_a_bus_v2_component_and_each_field_has_one_spelling() {
        let contract = format!("0x{}", "aB".repeat(20));
        let paid = serde_json::json!({
            "schema": SCHEMA_V1, "version": "0.1.0", "name": "paid",
            "role": "app", "type": "wasm", "runtime_abi": "elastos.component/v1",
            "execution": "component", "entrypoint": "main.component.wasm",
            "wit_interfaces": crate::app_interfaces(),
            "access": {"chain": "base-mainnet", "contract": contract, "item_id": "7"}
        });
        let manifest: CapsuleManifest = serde_json::from_value(paid.clone()).unwrap();
        manifest.validate().unwrap();
        let access = manifest.access.as_ref().unwrap();
        assert_eq!(access.contract, format!("0x{}", "ab".repeat(20)));
        assert_eq!(
            manifest.active_fields(),
            [
                "role",
                "type",
                "runtime_abi",
                "execution",
                "wit_interfaces",
                "access"
            ]
        );
        let mut extra = paid.clone();
        extra["access"]["holder"] = serde_json::json!("0x00");
        assert!(serde_json::from_value::<CapsuleManifest>(extra).is_err());

        let refused = |value: Value| {
            let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
            let error = manifest.validate().unwrap_err();
            error.split(':').next().unwrap().to_string()
        };
        let mut v1 = paid.clone();
        v1.as_object_mut().unwrap().remove("wit_interfaces");
        v1["bus_contract"] = serde_json::json!(ELASTOS_BUS_V1_CONTRACT);
        v1["wit_world_sha256"] = serde_json::json!(elastos_bus_v1_wit_sha256());
        let mut page = paid.clone();
        for (key, value) in [
            ("type", "web-projection"),
            ("runtime_abi", ELASTOS_RUNTIME_PROJECTION_V1_CONTRACT),
            ("bus_contract", ELASTOS_RUNTIME_PROJECTION_V1_CONTRACT),
            ("execution", "web-projection"),
            ("entrypoint", "index.html"),
        ] {
            page[key] = serde_json::json!(value);
        }
        page["projections"] = serde_json::json!(["web"]);
        page.as_object_mut().unwrap().remove("wit_interfaces");
        let mut content = model_content_fixture();
        content["access"] = paid["access"].clone();
        let mut plain_content = content.clone();
        plain_content
            .as_object_mut()
            .unwrap()
            .remove("model_content");
        assert_eq!(refused(v1), "access_policy_not_allowed_for_role");
        assert_eq!(refused(page), "access_policy_not_allowed_for_role");
        assert_eq!(refused(plain_content), "access_policy_not_allowed_for_role");
        assert!(refused(content).starts_with("model_content requires passive"));

        let with = |field: &str, value: String| {
            let mut changed = paid.clone();
            changed["access"][field] = serde_json::json!(value);
            changed
        };
        for (field, good) in [
            ("chain", "0".to_string()),
            ("chain", "a".repeat(64)),
            ("item_id", "0".to_string()),
            ("item_id", UINT256_MAX.to_string()),
        ] {
            let manifest: CapsuleManifest = serde_json::from_value(with(field, good)).unwrap();
            manifest.validate().unwrap();
        }
        let mut too_big: Vec<u8> = UINT256_MAX.bytes().collect();
        *too_big.last_mut().unwrap() += 1;
        let too_big = String::from_utf8(too_big).unwrap();
        for (field, bad) in [
            ("chain", String::new()),
            ("chain", "a".repeat(65)),
            ("chain", "Base".to_string()),
            ("chain", "base_mainnet".to_string()),
            ("chain", "base\n".to_string()),
            ("contract", "ab".repeat(20)),
            ("contract", format!("0X{}", "ab".repeat(20))),
            ("contract", format!("0x{}", "a".repeat(39))),
            ("contract", format!("0x{}", "a".repeat(41))),
            ("contract", format!("0x{}g", "a".repeat(39))),
            ("item_id", String::new()),
            ("item_id", "01".to_string()),
            ("item_id", "-1".to_string()),
            ("item_id", "1a".to_string()),
            ("item_id", " 1".to_string()),
            ("item_id", "1".repeat(79)),
            ("item_id", too_big.clone()),
        ] {
            let code = format!("access_policy_invalid_{field}");
            assert_eq!(refused(with(field, bad.clone())), code, "{bad:?}");
        }

        let witnesses = [
            ("did:key:z6MkrzEPjDQjBMrTLPmefeBNeL2QayEaiGbftBM8DyJNF32L", "a"),
            ("did:key:z6MkjC4vxyhE6h3mY9WCMQFRjthF1du1HySeH3sMqNz7Ggkv", "b"),
            ("did:key:z6MksYbwh9BreY1Yq2ec7ikrtkjHLjBg6QqXWdUuFp1dFmGi", "c"),
        ]
        .map(|(key, host)| {
            serde_json::json!({"key": key, "address": format!("https://{host}.example")})
        });
        let mut witnessed = paid.clone();
        witnessed["access"]["witnesses"] = witnesses.clone().into();
        let manifest: CapsuleManifest = serde_json::from_value(witnessed).unwrap();
        manifest.validate().unwrap();
        let text = serde_json::to_value(&manifest).unwrap();
        assert_eq!(text["access"]["witnesses"], serde_json::json!(witnesses));
        // Without witnesses the policy is written as before there were any.
        let free =
            serde_json::to_value(serde_json::from_value::<CapsuleManifest>(paid.clone()).unwrap())
                .unwrap();
        assert!(free["access"].get("witnesses").is_none(), "{free}");
        let mut two = paid.clone();
        two["access"]["witnesses"] = witnesses[..2].to_vec().into();
        assert_eq!(refused(two), "access_policy_invalid_witnesses");
    }

    /// The largest item id is 2^256 - 1: doubled from 1 in decimal here,
    /// not typed twice.
    #[test]
    fn the_largest_item_id_is_two_to_the_256_minus_one() {
        let mut digits = vec![1u8]; // least significant first
        for _ in 0..256 {
            let mut carry = 0;
            for digit in digits.iter_mut() {
                let doubled = *digit * 2 + carry;
                *digit = doubled % 10;
                carry = doubled / 10;
            }
            if carry > 0 {
                digits.push(carry);
            }
        }
        digits[0] -= 1; // 2^256 ends in 6, so no borrow
        let text: String = digits.iter().rev().map(|d| char::from(b'0' + d)).collect();
        assert_eq!(text, UINT256_MAX);
    }

    #[test]
    fn window_policy_validates_presentation_contract() {
        let base = serde_json::json!({
            "schema": "elastos.capsule/v1", "version": "0.1.0", "name": "window-fixture",
            "role": "app", "type": "web-projection", "entrypoint": "browser/index.html",
            "runtime_abi": "elastos.runtime-projection/v1",
            "bus_contract": "elastos.runtime-projection/v1",
            "execution": "web-projection", "projections": ["web"]
        });
        let absent: CapsuleManifest = serde_json::from_value(base.clone()).unwrap();
        absent.validate().unwrap();
        assert!(serde_json::to_value(absent)
            .unwrap()
            .get("window_policy")
            .is_none());
        for role in ["app", "viewer"] {
            for policy in ["single", "multiple", "hybrid"] {
                let mut value = base.clone();
                value["role"] = serde_json::json!(role);
                value["window_policy"] = serde_json::json!(policy);
                let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
                manifest.validate().unwrap();
                assert_eq!(
                    serde_json::to_value(manifest).unwrap()["window_policy"],
                    policy
                );
            }
        }
        let mut component = base.clone();
        component["type"] = serde_json::json!("wasm");
        component["runtime_abi"] = serde_json::json!("elastos.component/v1");
        component["bus_contract"] = serde_json::json!(ELASTOS_BUS_V1_CONTRACT);
        component["wit_world_sha256"] = serde_json::json!(elastos_bus_v1_wit_sha256());
        component["execution"] = serde_json::json!("component");
        component["window_policy"] = serde_json::json!("hybrid");
        component["projections"] = serde_json::json!([]);
        serde_json::from_value::<CapsuleManifest>(component)
            .unwrap()
            .validate()
            .unwrap();
        for invalid in [
            serde_json::json!("singleton"),
            serde_json::json!({"mode": "single"}),
            serde_json::json!(1),
        ] {
            let mut value = base.clone();
            value["window_policy"] = invalid;
            assert!(serde_json::from_value::<CapsuleManifest>(value).is_err());
        }
        for (field, invalid) in [
            ("role", serde_json::json!("provider")),
            ("role", serde_json::json!("content")),
            ("role", serde_json::json!("shell")),
            ("execution", serde_json::Value::Null),
            ("execution", serde_json::json!("microvm")),
            ("projections", serde_json::json!(["facts"])),
        ] {
            let mut value = base.clone();
            value[field] = invalid;
            value["window_policy"] = serde_json::json!("single");
            let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
            assert!(
                manifest.validate().unwrap_err().contains("window_policy"),
                "wrong rejection for {field}"
            );
        }
    }

    #[test]
    fn test_parse_manifest() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "test-capsule",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm"
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert_eq!(manifest.name, "test-capsule");
        assert_eq!(manifest.capsule_type, CapsuleType::Wasm);
        assert_eq!(manifest.resources.memory_mb, 64);
        assert_eq!(manifest.resources.model_token_ceiling(), 0);
        assert!(manifest.is_v1());
    }

    #[test]
    fn model_tokens_absent_is_zero_and_out_of_range_is_refused() {
        let mut value: serde_json::Value = serde_json::from_str(&format!(
            r#"{{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "component-capsule",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "bus_contract": "{}",
            "wit_world_sha256": "{}",
            "execution": "component",
            "projections": ["cli"],
            "entrypoint": "main.component.wasm"
        }}"#,
            ELASTOS_BUS_V1_CONTRACT,
            elastos_bus_v1_wit_sha256()
        ))
        .unwrap();
        let absent: CapsuleManifest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(absent.resources.model_token_ceiling(), 0);
        assert!(serde_json::to_value(&absent).unwrap()["resources"]
            .get("model_tokens")
            .is_none());
        absent.validate().unwrap();

        value["resources"] = serde_json::json!({"model_tokens": 0});
        let zero: CapsuleManifest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(zero.resources.model_tokens, Some(0));
        assert_eq!(zero.resources.model_token_ceiling(), 0);
        zero.validate().unwrap();

        value["resources"]["model_tokens"] = serde_json::json!(MAX_MODEL_TOKENS);
        serde_json::from_value::<CapsuleManifest>(value.clone())
            .unwrap()
            .validate()
            .unwrap();

        value["resources"]["model_tokens"] = serde_json::json!(MAX_MODEL_TOKENS + 1);
        let over = serde_json::from_value::<CapsuleManifest>(value.clone()).unwrap();
        assert!(over.validate().unwrap_err().contains("model_tokens"));

        value["resources"]["model_tokens"] = serde_json::json!(-1);
        assert!(serde_json::from_value::<CapsuleManifest>(value).is_err());
    }

    #[test]
    fn test_parse_full_manifest() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "full-capsule",
            "description": "A test capsule",
            "author": "test",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm",
            "resources": {
                "memory_mb": 128,
                "cpu_shares": 200
            },
            "permissions": {
                "storage": ["read", "write"],
                "messaging": ["other-capsule"]
            }
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert_eq!(manifest.resources.memory_mb, 128);
        assert_eq!(manifest.permissions.storage, vec!["read", "write"]);
    }

    #[test]
    fn test_parse_manifest_with_execution_metadata() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "browser",
            "role": "app",
            "type": "web-projection",
            "runtime_abi": "elastos.runtime-projection/v1",
            "bus_contract": "elastos.runtime-projection/v1",
            "execution": "web-projection",
            "projections": ["web", "affordances", "gates"],
            "entrypoint": "browser/index.html"
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        manifest.validate().unwrap();
        assert_eq!(
            manifest.runtime_abi,
            Some(CapsuleRuntimeAbi::RuntimeProjectionV1)
        );
        assert_eq!(
            manifest.bus_contract.as_deref(),
            Some("elastos.runtime-projection/v1")
        );
        assert_eq!(manifest.execution, Some(CapsuleExecution::WebProjection));
        assert_eq!(
            manifest.projections,
            vec![
                CapsuleProjection::Web,
                CapsuleProjection::Affordances,
                CapsuleProjection::Gates
            ]
        );

        let component_abi: CapsuleRuntimeAbi =
            serde_json::from_str(r#""elastos.component/v1""#).unwrap();
        assert_eq!(component_abi, CapsuleRuntimeAbi::ElastosComponentV1);
    }

    #[test]
    fn test_validate_rejects_wasi_preview1_product_metadata() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "old-wasi-capsule",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "wasi-preview1",
            "execution": "wasi-app",
            "entrypoint": "main.wasm"
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let error = manifest.validate().unwrap_err();
        assert!(error.contains("WASI Preview 1"));
    }

    #[test]
    fn test_parse_component_manifest_with_wit_hash() {
        let json = format!(
            r#"{{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "component-capsule",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "bus_contract": "{}",
            "wit_world_sha256": "{}",
            "execution": "component",
            "projections": ["cli", "facts"],
            "entrypoint": "main.component.wasm"
        }}"#,
            ELASTOS_BUS_V1_CONTRACT,
            elastos_bus_v1_wit_sha256()
        );

        let manifest: CapsuleManifest = serde_json::from_str(&json).unwrap();
        manifest.validate().unwrap();
        assert!(manifest.is_component_capsule());
        assert_eq!(
            manifest.runtime_abi,
            Some(CapsuleRuntimeAbi::ElastosComponentV1)
        );
        assert_eq!(
            manifest.bus_contract.as_deref(),
            Some(ELASTOS_BUS_V1_CONTRACT)
        );
        assert_eq!(
            manifest.wit_world_sha256.as_deref(),
            Some(elastos_bus_v1_wit_sha256().as_str())
        );
    }

    #[test]
    fn bus_v1_sunset_refuses_on_and_after_removal_date() {
        assert_eq!(BUS_V1_REMOVAL_DATE, "2027-03-31");
        assert!(validate_bus_v1_sunset("2027-03-30").is_ok());
        let on_date = validate_bus_v1_sunset(BUS_V1_REMOVAL_DATE).unwrap_err();
        assert!(on_date.contains(BUS_V1_REMOVAL_DATE), "{on_date}");
        assert!(on_date.contains(ELASTOS_BUS_V1_CONTRACT), "{on_date}");
        assert!(on_date.contains("elastos capsule init"), "{on_date}");
        let after = validate_bus_v1_sunset("2027-04-01").unwrap_err();
        assert!(after.contains(BUS_V1_REMOVAL_DATE), "{after}");
        assert!(validate_bus_v1_sunset("bad-date").is_err());
        assert!(bus_v1_deprecation_notice().contains(BUS_V1_REMOVAL_DATE));
        assert_eq!(utc_ymd_from_unix_secs(0), "1970-01-01");
        assert_eq!(utc_ymd_from_unix_secs(1_766_016_000), "2025-12-18");
        assert_eq!(utc_ymd_from_unix_secs(1_797_552_000), "2026-12-18");
    }

    #[test]
    fn validate_bus_v1_sunset_refuses_impossible_calendar_days() {
        for day in [
            "2027-00-00",
            "2027-00-01",
            "2027-13-01",
            "2027-02-29",
            "2027-04-31",
            "2027-03-00",
            "1900-02-29",
            "2100-02-29",
        ] {
            let err = validate_bus_v1_sunset(day).unwrap_err();
            assert!(
                err.contains("YYYY-MM-DD"),
                "{day} must be refused as a calendar day, got {err}"
            );
            assert!(
                !err.contains("was removed"),
                "{day} is not a removal-day refusal: {err}"
            );
        }
        assert!(validate_bus_v1_sunset("2024-02-29").is_ok());
        assert!(validate_bus_v1_sunset("2000-02-29").is_ok());
        let leap_after = validate_bus_v1_sunset("2028-02-29").unwrap_err();
        assert!(
            leap_after.contains("was removed"),
            "2028-02-29 is a real day after removal: {leap_after}"
        );
    }

    #[test]
    fn utc_ymd_today_refuses_a_clock_before_unix_epoch() {
        let before = UNIX_EPOCH
            .checked_sub(std::time::Duration::from_secs(1))
            .expect("one second before 1970-01-01");
        let err = utc_ymd_from_system_time(before).unwrap_err();
        assert!(err.contains("1970-01-01"), "{err}");
        assert!(err.contains("refused"), "{err}");
        let admitted = with_system_time_override(before, enforce_bus_v1_sunset_for_today);
        let admitted = admitted.unwrap_err();
        assert!(admitted.contains("1970-01-01"), "{admitted}");
        assert!(admitted.contains("refused"), "{admitted}");
        let far_secs = 253_402_300_800u64;
        let formatted = utc_ymd_from_unix_secs(far_secs);
        assert_ne!(formatted.len(), 10, "{formatted}");
        let far = UNIX_EPOCH
            .checked_add(std::time::Duration::from_secs(far_secs))
            .expect("year 10000 instant");
        let far_err = utc_ymd_from_system_time(far).unwrap_err();
        assert!(far_err.contains("YYYY-MM-DD"), "{far_err}");
        assert!(far_err.contains("refused"), "{far_err}");
    }

    #[test]
    fn nested_utc_ymd_override_restores_the_outer_date() {
        // The outer day is not the unset-test day. A drop that clears the
        // clock would return that day and this assertion would fail.
        with_utc_ymd_override("2027-03-29", || {
            assert_eq!(utc_ymd_today().unwrap(), "2027-03-29");
            with_utc_ymd_override(BUS_V1_REMOVAL_DATE, || {
                assert_eq!(utc_ymd_today().unwrap(), BUS_V1_REMOVAL_DATE);
            });
            assert_eq!(
                utc_ymd_today().unwrap(),
                "2027-03-29",
                "the outer UTC date must return after the inner override"
            );
        });
        assert!(
            test_clock_override().is_none(),
            "the clock override must not leak"
        );
    }

    #[test]
    fn unpinned_bus_v1_tests_stay_on_the_day_before_removal() {
        assert!(
            test_clock_override().is_none(),
            "this test must read the unset test clock"
        );
        let today = utc_ymd_today().unwrap();
        assert_eq!(today, "2027-03-30", "{today}");
        assert!(today.as_str() < BUS_V1_REMOVAL_DATE, "{today}");
        assert_eq!(BUS_V1_REMOVAL_DATE, "2027-03-31");
    }

    #[test]
    fn capsule_manifest_validate_refuses_bus_v1_when_the_clock_is_before_unix_epoch() {
        let manifest = bus_v1_component_manifest();
        let before = UNIX_EPOCH
            .checked_sub(std::time::Duration::from_secs(1))
            .expect("one second before 1970-01-01");
        let err = with_system_time_override(before, || manifest.validate().unwrap_err());
        assert!(err.contains("1970-01-01"), "{err}");
        assert!(err.contains("refused"), "{err}");
    }

    #[test]
    fn enforce_bus_v1_sunset_as_of_warns_once_before_removal_and_not_on_or_after() {
        const CHILD: &str = "ELASTOS_BUS_V1_SUNSET_NOTICE_CHILD";
        if let Ok(phase) = std::env::var(CHILD) {
            match phase.as_str() {
                "before" => {
                    enforce_bus_v1_sunset_as_of("2027-03-30").unwrap();
                    enforce_bus_v1_sunset_as_of("2027-03-30").unwrap();
                }
                "on" => {
                    let err = enforce_bus_v1_sunset_as_of(BUS_V1_REMOVAL_DATE).unwrap_err();
                    assert!(err.contains(BUS_V1_REMOVAL_DATE), "{err}");
                    assert!(err.contains("elastos capsule init"), "{err}");
                }
                "after" => {
                    let err = enforce_bus_v1_sunset_as_of("2027-04-01").unwrap_err();
                    assert!(err.contains(BUS_V1_REMOVAL_DATE), "{err}");
                }
                other => panic!("unknown sunset notice phase {other}"),
            }
            return;
        }
        let notice = bus_v1_deprecation_notice();
        let test = concat!(
            "manifest::tests::",
            "enforce_bus_v1_sunset_as_of_warns_once_before_removal_and_not_on_or_after"
        );
        let run = |phase: &str| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([test, "--exact", "--nocapture"])
                .env(CHILD, phase)
                .output()
                .unwrap()
        };
        let before = run("before");
        let before_err = String::from_utf8_lossy(&before.stderr);
        assert!(
            before.status.success(),
            "{}\n{before_err}",
            String::from_utf8_lossy(&before.stdout)
        );
        assert_eq!(
            before_err.matches(notice.as_str()).count(),
            1,
            "{before_err}"
        );
        for phase in ["on", "after"] {
            let output = run(phase);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "{phase}\n{}\n{stderr}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert_eq!(
                stderr.matches(notice.as_str()).count(),
                0,
                "{phase}: {stderr}"
            );
        }
    }

    fn bus_v1_component_manifest() -> CapsuleManifest {
        let json = format!(
            r#"{{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "component-capsule",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "bus_contract": "{}",
            "wit_world_sha256": "{}",
            "execution": "component",
            "entrypoint": "main.component.wasm"
        }}"#,
            ELASTOS_BUS_V1_CONTRACT,
            elastos_bus_v1_wit_sha256()
        );
        serde_json::from_str(&json).unwrap()
    }

    #[test]
    fn capsule_manifest_validate_refuses_bus_v1_on_removal_date() {
        let json = format!(
            r#"{{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "component-capsule",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "bus_contract": "{}",
            "wit_world_sha256": "{}",
            "execution": "component",
            "entrypoint": "main.component.wasm"
        }}"#,
            ELASTOS_BUS_V1_CONTRACT,
            elastos_bus_v1_wit_sha256()
        );
        let manifest: CapsuleManifest = serde_json::from_str(&json).unwrap();
        with_utc_ymd_override("2027-03-30", || {
            manifest.validate().unwrap();
        });
        let refused =
            with_utc_ymd_override(BUS_V1_REMOVAL_DATE, || manifest.validate().unwrap_err());
        assert!(refused.contains(BUS_V1_REMOVAL_DATE), "{refused}");
        assert!(refused.contains("elastos capsule init"), "{refused}");
        let later = with_utc_ymd_override("2027-06-30", || manifest.validate().unwrap_err());
        assert!(later.contains(BUS_V1_REMOVAL_DATE), "{later}");
    }

    /// Only test versions of 3.0 had one file for everything. An app that names
    /// it is refused whatever its digest says, and hears what to do.
    #[test]
    fn an_app_that_names_the_whole_interface_file_is_told_to_name_each_one() {
        let whole = |digest: &str| {
            let app = serde_json::json!({
                "schema": SCHEMA_V1, "version": "0.1.0", "name": "whole-app",
                "role": "app", "type": "wasm", "runtime_abi": "elastos.component/v1",
                "execution": "component", "entrypoint": "main.component.wasm",
                "bus_contract": "elastos:bus@2.0.0", "wit_world_sha256": digest
            });
            serde_json::from_value::<CapsuleManifest>(app).unwrap()
        };
        let earlier = "b4b374a595db6eaa8723aa6df8d5e9886620b46a07f599b94cf49053a75f2e28";
        for digest in [earlier, &elastos_bus_v1_wit_sha256()] {
            let app = whole(digest);
            assert!(app.is_component_capsule() && !app.uses_bounded_bus());
            let refused = app.validate().unwrap_err();
            assert_eq!(refused, NO_WHOLE_BUS_V2);
            assert!(refused.contains("`elastos capsule renew`"), "{refused}");
        }

        let mut contract_only = whole(earlier);
        contract_only.runtime_abi = None;
        contract_only.execution = None;
        assert!(contract_only.is_component_capsule());
        assert_eq!(
            contract_only.validate().unwrap_err(),
            "component capsules must declare runtime_abi=\"elastos.component/v1\""
        );

        let mut unknown = whole(earlier);
        for contract in [None, Some("elastos:bus@unknown".to_string())] {
            unknown.bus_contract = contract;
            assert_eq!(
                unknown.validate().unwrap_err(),
                "component capsules must name their interfaces in wit_interfaces"
            );
        }

        // An app of 2.0.2 with another digest than its own interface.
        let mut v1 = whole(earlier);
        v1.bus_contract = Some(ELASTOS_BUS_V1_CONTRACT.into());
        let error = v1.validate().unwrap_err();
        assert!(error.contains(ELASTOS_BUS_V1_WORLD), "{error}");
        assert!(error.contains(&elastos_bus_v1_wit_sha256()), "{error}");
    }

    /// BUS-1 unit 1A: modular WIT packages exist with independent digests.
    #[test]
    fn modular_wit_packages_exist_with_distinct_digests() {
        fn first_package_line(bytes: &[u8]) -> String {
            String::from_utf8_lossy(bytes)
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty() && !line.starts_with("//"))
                .unwrap_or("")
                .to_string()
        }

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../wit/packages");
        let core_path = root.join("core-0.1/package.wit");
        let ui_path = root.join("ui-0.2/package.wit");
        assert!(
            core_path.is_file(),
            "missing modular core package at {}",
            core_path.display()
        );
        assert!(
            ui_path.is_file(),
            "missing modular ui package at {}",
            ui_path.display()
        );
        let core_bytes = std::fs::read(&core_path).expect("read core package.wit");
        let ui_bytes = std::fs::read(&ui_path).expect("read ui package.wit");
        assert_eq!(
            first_package_line(&core_bytes),
            "package elastos:core@0.1.0;"
        );
        assert_eq!(first_package_line(&ui_bytes), "package elastos:ui@0.2.0;");
        let core_digest = hex::encode(Sha256::digest(&core_bytes));
        let ui_digest = hex::encode(Sha256::digest(&ui_bytes));
        assert_ne!(core_digest, ui_digest);
        assert_ne!(core_digest, elastos_bus_v1_wit_sha256());
        assert_ne!(ui_digest, elastos_bus_v1_wit_sha256());
        assert_eq!(
            crate::wit_interface_sha256("elastos:core@0.1").as_deref(),
            Some(core_digest.as_str())
        );
        assert_eq!(
            crate::wit_interface_sha256("elastos:ui@0.2").as_deref(),
            Some(ui_digest.as_str())
        );
        assert!(crate::wit_interface_sha256("elastos:unknown@0.1").is_none());
    }

    /// BUS-1 unit 2: a component capsule may pin modular WIT interfaces.
    /// On the parent this compiles and fails: `wit_interfaces` is an unknown
    /// field (`deny_unknown_fields`).
    #[test]
    fn modular_component_manifest_accepts_wit_interfaces() {
        let core = crate::wit_interface_sha256("elastos:core@0.1").expect("core pin");
        let raw = format!(
            r#"{{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "modular-capsule",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "execution": "component",
            "entrypoint": "main.component.wasm",
            "wit_interfaces": {{ "elastos:core@0.1": "{core}" }}
        }}"#
        );
        let parsed = serde_json::from_str::<CapsuleManifest>(&raw);
        assert!(
            parsed.is_ok(),
            "modular manifest must parse: {:?}",
            parsed.as_ref().err()
        );
        let manifest = parsed.expect("parsed modular manifest");
        assert!(
            manifest.validate().is_ok(),
            "modular manifest must validate: {}",
            manifest.validate().unwrap_err()
        );
        assert!(manifest.is_component_capsule());
    }

    /// Extra modular coverage that uses the new predicates: core plus ui,
    /// a legacy v2 manifest that still omits `wit_interfaces` on the wire,
    /// and a paid modular component.
    #[test]
    fn modular_component_manifest_covers_ui_and_access() {
        let core = crate::wit_interface_sha256("elastos:core@0.1").expect("core pin");
        let raw = format!(
            r#"{{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "modular-capsule",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "execution": "component",
            "entrypoint": "main.component.wasm",
            "wit_interfaces": {{ "elastos:core@0.1": "{core}" }}
        }}"#
        );
        let manifest: CapsuleManifest = serde_json::from_str(&raw).unwrap();
        manifest.validate().unwrap();
        assert!(manifest.uses_bounded_bus());

        let ui = crate::wit_interface_sha256("elastos:ui@0.2").expect("ui pin");
        let mut with_ui: serde_json::Value = serde_json::from_str(&raw).unwrap();
        with_ui["wit_interfaces"]["elastos:ui@0.2"] = serde_json::json!(ui);
        let with_ui: CapsuleManifest = serde_json::from_value(with_ui).unwrap();
        with_ui.validate().unwrap();

        let mut paid: serde_json::Value = serde_json::from_str(&raw).unwrap();
        paid["access"] = serde_json::json!({
            "chain": "base-mainnet",
            "contract": format!("0x{}", "ab".repeat(20)),
            "item_id": "7"
        });
        let paid: CapsuleManifest = serde_json::from_value(paid).unwrap();
        paid.validate().unwrap();
    }

    /// The proof is a package of its own. Only an app that names the item it
    /// sells may name it, and such an app need not.
    #[test]
    fn the_access_package_is_only_for_an_app_that_names_its_item() {
        let mut value = serde_json::json!({
            "schema": SCHEMA_V1, "version": "0.1.0", "name": "paid-app",
            "role": "app", "type": "wasm", "runtime_abi": "elastos.component/v1",
            "execution": "component", "entrypoint": "main.component.wasm",
            "wit_interfaces": crate::named_interfaces(&["elastos:core@0.1", "elastos:access@0.1"]),
            "access": {
                "chain": "base-mainnet",
                "contract": format!("0x{}", "ab".repeat(20)),
                "item_id": "7"
            }
        });
        let check = |value: &serde_json::Value| {
            let manifest: CapsuleManifest = serde_json::from_value(value.clone()).unwrap();
            manifest.validate()
        };
        assert_eq!(check(&value), Ok(()));
        value.as_object_mut().unwrap().remove("access");
        assert_eq!(
            check(&value),
            Err(crate::ACCESS_PACKAGE_WITHOUT_ITEM.to_string())
        );
        let pins = value["wit_interfaces"].as_object_mut().unwrap();
        pins.remove("elastos:access@0.1");
        assert_eq!(check(&value), Ok(()));
    }

    /// Companion refusals for modular pins: wrong digest, unknown id, missing
    /// core, mixed whole-file hash, and pins on a non-component capsule.
    #[test]
    fn modular_component_manifest_refuses_bad_wit_interfaces() {
        let core = crate::wit_interface_sha256("elastos:core@0.1").expect("core pin");
        let ui = crate::wit_interface_sha256("elastos:ui@0.2").expect("ui pin");
        let base = serde_json::json!({
            "schema": SCHEMA_V1, "version": "0.1.0", "name": "modular-capsule",
            "role": "app", "type": "wasm", "runtime_abi": "elastos.component/v1",
            "execution": "component", "entrypoint": "main.component.wasm",
            "wit_interfaces": { "elastos:core@0.1": core }
        });
        let refused = |value: serde_json::Value| {
            let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
            manifest.validate().unwrap_err()
        };

        let mut wrong = base.clone();
        wrong["wit_interfaces"]["elastos:core@0.1"] = serde_json::json!("0".repeat(64));
        let error = refused(wrong);
        assert!(error.contains("elastos:core@0.1"), "{error}");

        let mut malformed = base.clone();
        malformed["wit_interfaces"]["elastos:core@0.1"] = serde_json::json!("ABC");
        let error = refused(malformed);
        assert!(error.contains("SHA-256"), "{error}");
        assert!(error.contains("elastos:core@0.1"), "{error}");

        let mut uppercase = base.clone();
        uppercase["wit_interfaces"]["elastos:core@0.1"] = serde_json::json!("A".repeat(64));
        let error = refused(uppercase);
        assert!(error.contains("lowercase"), "{error}");
        assert!(error.contains("elastos:core@0.1"), "{error}");

        let mut unknown = base.clone();
        unknown["wit_interfaces"]["elastos:unknown@0.1"] = serde_json::json!("0".repeat(64));
        let error = refused(unknown);
        assert!(error.contains("elastos:unknown@0.1"), "{error}");

        let ui3 = crate::wit_interface_sha256("elastos:ui@0.3").expect("ui 0.3 pin");
        let mut larger = base.clone();
        larger["wit_interfaces"]["elastos:ui@0.3"] = serde_json::json!(ui3);
        let manifest: CapsuleManifest = serde_json::from_value(larger.clone()).unwrap();
        manifest.validate().unwrap();
        larger["wit_interfaces"]["elastos:ui@0.2"] = serde_json::json!(ui);
        let manifest: CapsuleManifest = serde_json::from_value(larger).unwrap();
        assert_eq!(
            manifest.validate().unwrap_err(),
            "wit_interfaces names two screens; an app has one"
        );

        let desk = crate::wit_interface_sha256(crate::HOME_VIEW_PIN).expect("home view pin");
        let mut view = base.clone();
        view["wit_interfaces"][crate::HOME_VIEW_PIN] = serde_json::json!(desk);
        let error = refused(view.clone());
        assert!(error.contains("only a view of Home"), "{error}");
        view["role"] = serde_json::json!("shell");
        let manifest: CapsuleManifest = serde_json::from_value(view).unwrap();
        manifest.validate().unwrap();

        let mut missing = base.clone();
        missing["wit_interfaces"] = serde_json::json!({ "elastos:ui@0.2": ui });
        let error = refused(missing);
        assert!(error.contains("elastos:core@0.1"), "{error}");

        let mut mixed_hash = base.clone();
        mixed_hash["wit_world_sha256"] = serde_json::json!(elastos_bus_v1_wit_sha256());
        let error = refused(mixed_hash);
        assert!(error.contains("wit_world_sha256"), "{error}");

        let mut mixed_contract = base.clone();
        mixed_contract["bus_contract"] = serde_json::json!(WHOLE_BUS_V2_CONTRACT);
        let error = refused(mixed_contract);
        assert!(error.contains("bus_contract"), "{error}");

        let mut page = serde_json::json!({
            "schema": SCHEMA_V1, "version": "0.1.0", "name": "page",
            "role": "app", "type": "web-projection",
            "runtime_abi": "elastos.runtime-projection/v1",
            "bus_contract": "elastos.runtime-projection/v1",
            "execution": "web-projection", "projections": ["web"],
            "entrypoint": "index.html"
        });
        page["wit_interfaces"] = base["wit_interfaces"].clone();
        let error = refused(page);
        assert!(error.contains("wit_interfaces"), "{error}");

        let mut content = serde_json::json!({
            "schema": SCHEMA_V1, "version": "0.1.0", "name": "pictures",
            "role": "content", "type": "data", "entrypoint": "images/01.png",
            "projections": ["content"]
        });
        content["wit_interfaces"] = base["wit_interfaces"].clone();
        let error = refused(content);
        assert!(error.contains("wit_interfaces"), "{error}");

        let mut model = model_content_fixture();
        model["wit_interfaces"] = base["wit_interfaces"].clone();
        let error = refused(model);
        assert!(error.contains("model_content"), "{error}");
    }

    /// Modular capsules omit `bus_contract`. Any present value is refused,
    /// including legacy v1, v2, mixed case, and an unknown descriptor.
    #[test]
    fn modular_component_manifest_refuses_any_bus_contract() {
        let core = crate::wit_interface_sha256("elastos:core@0.1").expect("core pin");
        let base = serde_json::json!({
            "schema": SCHEMA_V1, "version": "0.1.0", "name": "modular-capsule",
            "role": "app", "type": "wasm", "runtime_abi": "elastos.component/v1",
            "execution": "component", "entrypoint": "main.component.wasm",
            "wit_interfaces": { "elastos:core@0.1": core }
        });
        for contract in [
            ELASTOS_BUS_V1_CONTRACT,
            WHOLE_BUS_V2_CONTRACT,
            "elastos:bus@unknown",
            "elastos:bus@1.0.0",
            "Elastos:Bus@v1",
            "ELASTOS:BUS@V1",
        ] {
            let mut value = base.clone();
            value["bus_contract"] = serde_json::json!(contract);
            let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
            let error = manifest.validate().unwrap_err();
            assert!(
                error.contains("bus_contract"),
                "contract {contract:?} must be refused: {error}"
            );
            assert!(
                error.contains(contract),
                "refusal must name {contract:?}: {error}"
            );
        }
        let mut unknown = base;
        unknown["bus_contract"] = serde_json::json!("elastos:bus@unknown");
        let bytes = serde_json::to_vec(&unknown).unwrap();
        match crate::PinnedManifest::parse(&bytes) {
            Err(crate::PinnedManifestError::Invalid(text)) => {
                assert!(text.contains("bus_contract"), "{text}");
            }
            other => panic!("pinned parse must refuse unknown bus_contract: {other:?}"),
        }
    }

    #[test]
    fn capsule_authoring_templates_validate() {
        for json in [
            include_str!("../../../../templates/capsules/component-app/capsule.json"),
            include_str!("../../../../templates/capsules/web-app/capsule.json"),
            include_str!("../../../../templates/capsules/viewer-content/viewer.capsule.json"),
            include_str!("../../../../templates/capsules/viewer-content/content.capsule.json"),
            include_str!("../../../../templates/capsules/provider-contract/capsule.json"),
        ] {
            let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
            manifest.validate().unwrap();
        }
    }

    #[test]
    fn first_party_manifests_keep_legacy_wire_types_and_report_actual_execution() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut checked = 0;
        // A sealed app can stand in a folder of its package, such as library/sealed.
        let below = |directory: &std::path::Path| -> Vec<std::path::PathBuf> {
            let entries = std::fs::read_dir(directory).unwrap();
            let paths = entries.map(|entry| entry.unwrap().path());
            paths.filter(|path| path.is_dir()).collect()
        };
        for directory in [root.join("capsules"), root.join("elastos/capsules")] {
            let packages = below(&directory);
            let inside: Vec<_> = packages.iter().flat_map(|path| below(path)).collect();
            for folder in packages.into_iter().chain(inside) {
                let path = folder.join("capsule.json");
                if !path.is_file() {
                    continue;
                }
                let manifest: CapsuleManifest =
                    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                manifest
                    .validate()
                    .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
                if manifest.is_component_capsule() {
                    assert!(manifest.uses_bounded_bus(), "{}", path.display());
                }
                if manifest.is_runtime_projection() {
                    assert_eq!(
                        manifest.execution_type(),
                        CapsuleType::WebProjection,
                        "{}",
                        path.display()
                    );
                }
                if manifest.role == CapsuleRole::Provider {
                    assert_eq!(
                        manifest.execution_type(),
                        CapsuleType::NativeProvider,
                        "{}",
                        path.display()
                    );
                    assert_eq!(
                        manifest.capsule_type,
                        CapsuleType::MicroVM,
                        "{}",
                        path.display()
                    );
                    assert!(manifest.execution.is_none(), "{}", path.display());
                    assert!(manifest.runtime_abi.is_none(), "{}", path.display());
                }
                checked += 1;
            }
        }
        assert!(checked >= 46, "first-party manifest coverage was lost");
    }

    #[test]
    fn committed_provider_manifests_hold_their_declared_rights() {
        for (name, manifest_json, fixture_json) in [
            (
                "did-provider",
                include_str!("../../../../capsules/did-provider/capsule.json"),
                include_str!(
                    "../../../../capsules/did-provider/tests/fixtures/confine/declared-rights.json"
                ),
            ),
            (
                "wallet-provider",
                include_str!("../../../../capsules/wallet-provider/capsule.json"),
                include_str!(
                    "../../../../capsules/wallet-provider/tests/fixtures/confine/declared-rights.json"
                ),
            ),
            (
                "model-provider",
                include_str!("../../../../capsules/model-provider/capsule.json"),
                include_str!(
                    "../../../../capsules/model-provider/tests/fixtures/manifest-rights.json"
                ),
            ),
        ] {
            let manifest: CapsuleManifest = serde_json::from_str(manifest_json)
                .unwrap_or_else(|err| panic!("{name} capsule.json: {err}"));
            manifest
                .validate()
                .unwrap_or_else(|err| panic!("{name} capsule.json: {err}"));
            let authority = manifest
                .authority
                .as_ref()
                .unwrap_or_else(|| panic!("{name} capsule.json: provider authority is missing"));
            let fixture: Value = serde_json::from_str(fixture_json)
                .unwrap_or_else(|err| panic!("{name} declared-rights.json: {err}"));
            let fixture_rights: Vec<ProviderRight> =
                serde_json::from_value(fixture["rights"].clone())
                    .unwrap_or_else(|err| panic!("{name} declared-rights.json: {err}"));
            assert_eq!(authority.rights, fixture_rights, "{name}");
        }
    }

    #[test]
    fn packaged_confinement_is_signed_once_and_rejects_conflicting_sources() {
        let source = include_str!("../../../../capsules/model-provider/capsule.json");
        let packaged: CapsuleManifest = serde_json::from_str(source).unwrap();
        let mut legacy: Value = serde_json::from_str(source).unwrap();
        let claim = legacy["permissions"]
            .as_object_mut()
            .unwrap()
            .remove("confinement")
            .unwrap();
        for key in ["rights", "engine_rights"] {
            legacy["authority"][key] = claim[key].clone();
            let mut mixed: Value = serde_json::from_str(source).unwrap();
            mixed["authority"][key] = claim[key].clone();
            assert!(serde_json::from_value::<CapsuleManifest>(mixed).is_err());
        }
        let original: CapsuleManifest = serde_json::from_value(legacy).unwrap();
        assert_eq!(packaged.authority, original.authority);
        assert_eq!(
            serde_json::to_vec(&packaged).unwrap(),
            serde_json::to_vec(&original).unwrap()
        );
    }

    #[test]
    fn malformed_confinement_cannot_select_the_default_grant() {
        let source = include_str!("../../../../capsules/model-provider/capsule.json");
        for invalid in [
            Value::Null,
            serde_json::json!({}),
            serde_json::json!({"rights":[]}),
        ] {
            let mut raw: Value = serde_json::from_str(source).unwrap();
            raw["permissions"]["confinement"] = invalid;
            assert!(serde_json::from_value::<CapsuleManifest>(raw).is_err());
        }
        let mut raw: Value = serde_json::from_str(source).unwrap();
        raw["permissions"]["confinement"]["unknown"] = true.into();
        assert!(serde_json::from_value::<CapsuleManifest>(raw).is_err());
        let repeated = source.replace(r#""rights":"#, r#""rights": [], "rights":"#);
        assert!(serde_json::from_str::<CapsuleManifest>(&repeated).is_err());
    }

    #[test]
    fn provider_authority_without_rights_parses_to_no_rights() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "rights-less-provider",
            "version": "0.1.0",
            "role": "provider",
            "type": "microvm",
            "entrypoint": "rights-less-provider",
            "provides": "elastos://rights-less/*",
            "authority": {
                "reason": "A provider that declares no confinement rights.",
                "capabilities": [{
                    "resource": "elastos://rights-less/*",
                    "actions": ["read"],
                    "operations": ["status"]
                }],
                "audit_events": ["rights-less.status"]
            },
            "capabilities": []
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        manifest.validate().unwrap();
        let rights = &manifest.authority.as_ref().unwrap().rights;
        assert!(rights.is_empty());
        let with_empty: Value = serde_json::from_str(
            &json.replace(r#""audit_events""#, r#""rights": [], "audit_events""#),
        )
        .unwrap();
        let manifest: CapsuleManifest = serde_json::from_value(with_empty).unwrap();
        manifest.validate().unwrap();
        assert!(manifest.authority.as_ref().unwrap().rights.is_empty());
    }

    #[test]
    fn provider_authority_rights_reject_unknown_fields() {
        let mut value: Value = serde_json::from_str(include_str!(
            "../../../../capsules/did-provider/capsule.json"
        ))
        .unwrap();
        let authority = value["authority"].as_object_mut().unwrap();
        authority.insert("rights_extra".to_string(), serde_json::json!([]));
        assert!(serde_json::from_value::<CapsuleManifest>(value).is_err());

        let mut value: Value = serde_json::from_str(include_str!(
            "../../../../capsules/did-provider/capsule.json"
        ))
        .unwrap();
        value["permissions"]["confinement"]["rights"][0]["scope"] = serde_json::json!("home");
        assert!(serde_json::from_value::<CapsuleManifest>(value).is_err());

        let mut value: Value = serde_json::from_str(include_str!(
            "../../../../capsules/did-provider/capsule.json"
        ))
        .unwrap();
        value["permissions"]["confinement"]["rights"][1]["id"] = serde_json::json!("network");
        let err = serde_json::from_value::<CapsuleManifest>(value)
            .unwrap()
            .validate()
            .unwrap_err();
        assert!(
            err.contains("\"network\" is not an approved right id"),
            "{err}"
        );
    }

    #[test]
    fn provider_authority_rights_reject_empty_rules() {
        let mut value: Value = serde_json::from_str(include_str!(
            "../../../../capsules/did-provider/capsule.json"
        ))
        .unwrap();
        value["permissions"]["confinement"]["rights"][0]["rules"] = serde_json::json!([]);
        let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("\"storage\" must declare its rules"), "{err}");

        let mut value: Value = serde_json::from_str(include_str!(
            "../../../../capsules/did-provider/capsule.json"
        ))
        .unwrap();
        value["permissions"]["confinement"]["rights"][0]["rules"] = serde_json::json!(["   "]);
        let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(
            err.contains("\"storage\" must not declare an empty rule"),
            "{err}"
        );
    }

    #[test]
    fn provider_authority_rights_reject_duplicates() {
        let unmodified: CapsuleManifest = serde_json::from_str(include_str!(
            "../../../../capsules/did-provider/capsule.json"
        ))
        .unwrap();
        unmodified.validate().unwrap();

        let mut value = serde_json::to_value(&unmodified).unwrap();
        let rights = value["authority"]["rights"].as_array_mut().unwrap();
        rights.push(rights[0].clone());
        assert_eq!(rights[0], rights[2], "duplicate copy must be identical");
        assert_eq!(rights[1]["id"], serde_json::json!("bound-executable"));
        let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("declared more than once"), "{err}");
        assert!(err.contains("\"storage\""), "{err}");

        let mut value = serde_json::to_value(&unmodified).unwrap();
        let rules = value["authority"]["rights"][0]["rules"]
            .as_array_mut()
            .unwrap();
        assert_eq!(rules.len(), 2);
        let first = rules[0].as_str().unwrap().to_string();
        rules.push(serde_json::json!(format!("  {}  ", first)));
        assert!(rules[0].as_str().unwrap().trim() == rules[2].as_str().unwrap().trim());
        let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("same rule more than once"), "{err}");
        assert!(err.contains("\"storage\""), "{err}");
        assert!(!err.contains("\"bound-executable\""), "{err}");

        unmodified.validate().unwrap();
    }

    #[test]
    fn manifest_accepts_old_and_new_provider_formats() {
        let old: CapsuleManifest = serde_json::from_str(include_str!(
            "../../../../capsules/model-provider/capsule.json"
        ))
        .unwrap();
        old.validate().unwrap();
        assert_eq!(old.capsule_type, CapsuleType::MicroVM);
        assert_eq!(old.execution_type(), CapsuleType::NativeProvider);
        let mut new = old.clone();
        new.capsule_type = CapsuleType::NativeProvider;
        new.execution = Some(CapsuleExecution::NativeProvider);
        new.runtime_abi = Some(CapsuleRuntimeAbi::ProviderStdioV1);
        new.entrypoint = new.name.clone();
        let new: CapsuleManifest =
            serde_json::from_str(&serde_json::to_string(&new).unwrap()).unwrap();
        new.validate().unwrap();
        assert_eq!(old.execution_type(), new.execution_type());
        assert_eq!(old.effective_execution(), new.effective_execution());
    }

    #[test]
    fn manifest_accepts_old_and_new_projection_types() {
        let mut manifest: CapsuleManifest =
            serde_json::from_str(include_str!("../../../../capsules/home/capsule.json")).unwrap();
        assert_eq!(manifest.capsule_type, CapsuleType::Wasm);
        manifest.validate().unwrap();
        assert_eq!(manifest.execution_type(), CapsuleType::WebProjection);
        manifest.capsule_type = CapsuleType::WebProjection;
        manifest.validate().unwrap();
    }

    #[test]
    fn execution_types_reject_contradictory_metadata() {
        let projection: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../templates/capsules/web-app/capsule.json"
        ))
        .unwrap();
        for (field, invalid) in [
            ("type", serde_json::json!("microvm")),
            ("type", serde_json::json!("native-provider")),
            ("role", serde_json::json!("provider")),
            ("role", serde_json::json!("content")),
            ("execution", serde_json::Value::Null),
            ("execution", serde_json::json!("microvm")),
            ("execution", serde_json::json!("component")),
            ("runtime_abi", serde_json::Value::Null),
            (
                "runtime_abi",
                serde_json::json!("elastos.provider-stdio/v1"),
            ),
            ("bus_contract", serde_json::Value::Null),
            ("microvm", serde_json::json!({})),
        ] {
            let mut value = projection.clone();
            value[field] = invalid;
            assert!(
                serde_json::from_value::<CapsuleManifest>(value)
                    .unwrap()
                    .validate()
                    .is_err(),
                "projection {field}"
            );
        }
        let provider: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../templates/capsules/provider-contract/capsule.json"
        ))
        .unwrap();
        for (field, invalid) in [
            ("type", serde_json::json!("wasm")),
            ("type", serde_json::json!("microvm")),
            ("role", serde_json::json!("app")),
            ("role", serde_json::json!("shell")),
            ("execution", serde_json::Value::Null),
            ("execution", serde_json::json!("microvm")),
            ("execution", serde_json::json!("web-projection")),
            ("runtime_abi", serde_json::Value::Null),
            ("runtime_abi", serde_json::json!("microvm-linux")),
            ("runtime_abi", serde_json::json!("elastos.component/v1")),
            (
                "bus_contract",
                serde_json::json!("elastos.runtime-projection/v1"),
            ),
            ("microvm", serde_json::json!({})),
        ] {
            let mut value = provider.clone();
            value[field] = invalid;
            assert!(
                serde_json::from_value::<CapsuleManifest>(value)
                    .unwrap()
                    .validate()
                    .is_err(),
                "provider {field}"
            );
        }
    }

    #[test]
    fn native_host_metadata_is_limited_to_existing_shell_helper() {
        let mut base: serde_json::Value =
            serde_json::from_str(include_str!("../../../capsules/shell/capsule.json")).unwrap();
        base["type"] = serde_json::json!("native-host");
        base["execution"] = serde_json::json!("native-host");
        base["runtime_abi"] = serde_json::json!("native-host");
        base["entrypoint"] = serde_json::json!("shell");
        serde_json::from_value::<CapsuleManifest>(base.clone())
            .unwrap()
            .validate()
            .unwrap();
        for (field, invalid) in [
            ("name", serde_json::json!("arbitrary-native-app")),
            ("entrypoint", serde_json::json!("arbitrary-program")),
            ("role", serde_json::json!("app")),
            ("type", serde_json::json!("wasm")),
            ("execution", serde_json::Value::Null),
            ("runtime_abi", serde_json::Value::Null),
            ("microvm", serde_json::json!({})),
            ("projections", serde_json::json!(["web"])),
        ] {
            let mut value = base.clone();
            value[field] = invalid;
            assert!(
                serde_json::from_value::<CapsuleManifest>(value)
                    .unwrap()
                    .validate()
                    .is_err(),
                "native host {field}"
            );
        }
    }

    #[test]
    fn test_component_manifest_rejects_missing_wit_hash() {
        let json = format!(
            r#"{{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "component-capsule",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "bus_contract": "{}",
            "execution": "component",
            "projections": ["cli"],
            "entrypoint": "main.component.wasm"
        }}"#,
            ELASTOS_BUS_V1_CONTRACT
        );

        let manifest: CapsuleManifest = serde_json::from_str(&json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("wit_world_sha256"));
        assert!(err.contains(ELASTOS_BUS_V1_WORLD));
    }

    #[test]
    fn test_component_manifest_rejects_partial_declaration() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "component-capsule",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "entrypoint": "main.component.wasm"
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("execution=\"component\""));
    }

    #[test]
    fn test_manifest_rejects_bad_wit_hash_metadata() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-wit-hash",
            "role": "app",
            "type": "wasm",
            "wit_world_sha256": "ABC",
            "entrypoint": "main.wasm"
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("64-character SHA-256"));
    }

    #[test]
    fn test_manifest_rejects_duplicate_projection_metadata() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "duplicate-projection",
            "role": "app",
            "type": "web-projection",
            "runtime_abi": "elastos.runtime-projection/v1",
            "bus_contract": "elastos.runtime-projection/v1",
            "execution": "web-projection",
            "projections": ["web", "web"],
            "entrypoint": "browser/index.html"
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("duplicate projection web"));
    }

    #[test]
    fn test_manifest_rejects_bad_bus_contract_metadata() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-bus-contract",
            "role": "app",
            "type": "web-projection",
            "runtime_abi": "elastos.runtime-projection/v1",
            "bus_contract": "not a descriptor",
            "execution": "web-projection",
            "projections": ["web"],
            "entrypoint": "browser/index.html"
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("bus_contract must not contain whitespace"));
    }

    #[test]
    fn test_parse_manifest_with_typed_interfaces() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "documents",
            "description": "Document viewer",
            "author": "elastos",
            "role": "viewer",
            "type": "web-projection",
            "runtime_abi": "elastos.runtime-projection/v1",
            "bus_contract": "elastos.runtime-projection/v1",
            "execution": "web-projection",
            "projections": ["web", "affordances"],
            "entrypoint": "browser/index.html",
            "interfaces": [{
                "id": "elastos.documents.viewer",
                "version": "0.1.0",
                "description": "Open and preview document objects.",
                "methods": [{
                    "id": "document.open",
                    "description": "Open a document object in the viewer.",
                    "risk": "read",
                    "approval": "runtime_policy",
                    "audit": "event",
                    "resource": "localhost://Users/self/Documents/*",
                    "operation": "open",
                    "input_schema": {
                        "type": "object",
                        "properties": {
                            "uri": { "type": "string" }
                        },
                        "required": ["uri"]
                    },
                    "output_schema": {
                        "type": "object"
                    }
                }]
            }]
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        manifest.validate().unwrap();
        assert_eq!(manifest.interfaces.len(), 1);
        let interface = &manifest.interfaces[0];
        assert_eq!(interface.id, "elastos.documents.viewer");
        assert_eq!(interface.methods[0].id, "document.open");
        assert_eq!(interface.methods[0].risk, AffordanceRisk::Read);
        assert_eq!(
            interface.methods[0].approval,
            AffordanceApprovalMode::RuntimePolicy
        );
    }

    #[test]
    fn test_typed_interface_rejects_duplicate_interface_ids() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "duplicate-interface",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm",
            "interfaces": [
                {
                    "id": "elastos.test",
                    "version": "0.1.0",
                    "methods": [{
                        "id": "test.read",
                        "risk": "read",
                        "approval": "runtime_policy",
                        "audit": "event"
                    }]
                },
                {
                    "id": "elastos.test",
                    "version": "0.1.0",
                    "methods": [{
                        "id": "test.write",
                        "risk": "write",
                        "approval": "user",
                        "audit": "full"
                    }]
                }
            ]
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("duplicate interface id"));
    }

    #[test]
    fn test_typed_interface_rejects_duplicate_method_ids() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "duplicate-method",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm",
            "interfaces": [{
                "id": "elastos.test",
                "version": "0.1.0",
                "methods": [
                    {
                        "id": "test.read",
                        "risk": "read",
                        "approval": "runtime_policy",
                        "audit": "event"
                    },
                    {
                        "id": "test.read",
                        "risk": "read",
                        "approval": "runtime_policy",
                        "audit": "event"
                    }
                ]
            }]
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("duplicate method id"));
    }

    #[test]
    fn test_typed_interface_rejects_unknown_method_fields() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "unknown-method-field",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm",
            "interfaces": [{
                "id": "elastos.test",
                "version": "0.1.0",
                "methods": [{
                    "id": "test.read",
                    "risk": "read",
                    "approval": "runtime_policy",
                    "audit": "event",
                    "ambient_host_access": true
                }]
            }]
        }"#;

        let err = serde_json::from_str::<CapsuleManifest>(json).unwrap_err();
        assert!(err.to_string().contains("unknown field"));
    }

    #[test]
    fn test_typed_interface_rejects_unsupported_resource_scheme() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "unsupported-resource-scheme",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm",
            "interfaces": [{
                "id": "elastos.test",
                "version": "0.1.0",
                "methods": [{
                    "id": "test.fetch",
                    "risk": "read",
                    "approval": "runtime_policy",
                    "audit": "event",
                    "resource": "https://example.invalid/object"
                }]
            }]
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("unsupported URI scheme"));
    }

    #[test]
    fn test_typed_interface_rejects_non_schema_json_values() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-schema-shape",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm",
            "interfaces": [{
                "id": "elastos.test",
                "version": "0.1.0",
                "methods": [{
                    "id": "test.read",
                    "risk": "read",
                    "approval": "runtime_policy",
                    "audit": "event",
                    "input_schema": "string"
                }]
            }]
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("schema must be a JSON object or boolean"));
    }

    #[test]
    fn test_typed_interface_rejects_whitespace_in_descriptor_ids() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-method-id",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm",
            "interfaces": [{
                "id": "elastos.test",
                "version": "0.1.0",
                "methods": [{
                    "id": "test read",
                    "risk": "read",
                    "approval": "runtime_policy",
                    "audit": "event"
                }]
            }]
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("must not contain whitespace"));
    }

    #[test]
    fn test_parse_microvm_manifest() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "fixture-microvm",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "resources": {
                "memory_mb": 512,
                "cpu_shares": 200
            },
            "permissions": {
                "storage": ["localhost://Users/self/Documents/*"]
            },
            "microvm": {
                "kernel": "kernel/vmlinux",
                "http_port": 4100,
                "vcpu_count": 2
            }
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert_eq!(manifest.name, "fixture-microvm");
        assert_eq!(manifest.capsule_type, CapsuleType::MicroVM);
        assert_eq!(manifest.entrypoint, "rootfs.ext4");
        assert_eq!(manifest.resources.memory_mb, 512);

        let microvm = manifest.microvm.unwrap();
        assert_eq!(microvm.kernel, Some("kernel/vmlinux".to_string()));
        assert_eq!(microvm.http_port, Some(4100));
        assert_eq!(microvm.vcpu_count, Some(2));
        assert_eq!(
            microvm.boot_args,
            "console=ttyS0 reboot=k panic=1 init=/init"
        );
    }

    #[test]
    fn test_parse_microvm_manifest_with_cids() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "fixture-microvm-cid",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "resources": {
                "memory_mb": 512
            },
            "microvm": {
                "http_port": 4100,
                "rootfs_cid": "QmXoypizjW3WknFiJnKLwHCnL72vedxjQkDDP1mXWo6uco",
                "kernel_cid": "QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG",
                "rootfs_size": 2147483648
            }
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert_eq!(manifest.name, "fixture-microvm-cid");
        assert_eq!(manifest.capsule_type, CapsuleType::MicroVM);

        let microvm = manifest.microvm.unwrap();
        assert_eq!(
            microvm.rootfs_cid,
            Some("QmXoypizjW3WknFiJnKLwHCnL72vedxjQkDDP1mXWo6uco".to_string())
        );
        assert_eq!(
            microvm.kernel_cid,
            Some("QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG".to_string())
        );
        assert_eq!(microvm.rootfs_size, Some(2147483648));
    }

    #[test]
    fn test_parse_microvm_persistent_storage() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "fixture-microvm",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "microvm": {
                "http_port": 4100,
                "vcpu_count": 2,
                "persistent_storage_mb": 2048
            }
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let microvm = manifest.microvm.unwrap();
        assert_eq!(microvm.persistent_storage_mb, Some(2048));
    }

    #[test]
    fn test_parse_manifest_with_providers() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "test-capsule",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "providers": {
                "local": "built-in",
                "cloud": "elastos://QmProviderCID"
            }
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let providers = manifest.providers.unwrap();
        assert_eq!(providers.get("local").unwrap(), "built-in");
        assert_eq!(providers.get("cloud").unwrap(), "elastos://QmProviderCID");
    }

    #[test]
    fn test_parse_manifest_without_providers() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "test-capsule",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm"
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.providers.is_none());
    }

    /// S0: provider keys serialize in map order, so the signed bytes have one spelling.
    #[test]
    fn test_providers_serialize_in_key_order() {
        let json = r#"{"schema":"elastos.capsule/v1","version":"0.1.0","name":"ordered","role":"app","type":"wasm","entrypoint":"main.wasm","providers":{"zeta":"z","mu":"m","beta":"b","alpha":"a"}}"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let serialized = serde_json::to_string(manifest.providers.as_ref().unwrap()).unwrap();
        assert_eq!(
            serialized,
            r#"{"alpha":"a","beta":"b","mu":"m","zeta":"z"}"#
        );
    }

    #[test]
    fn test_parse_microvm_no_persistent_storage() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "test",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "microvm": {
                "http_port": 4100
            }
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let microvm = manifest.microvm.unwrap();
        assert_eq!(microvm.persistent_storage_mb, None);
    }

    #[test]
    fn content_manifest_validates_pinned_viewer_cid() {
        const ROOT: &str = "bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy";
        const OTHER: &str = "bafybeialfcatqw2f3lxgz7epy2jarcfbv6sdz3kwmiurhjm3khj4lvtwdm";
        const RAW: &str = "bafkreiexeojjebb246sivqmgnpofipuzhepe3t5c656s34piqcdkr5doxa";
        let mut value = serde_json::json!({
            "schema": "elastos.capsule/v1", "version": "0.1.0",
            "name": "gba-ucity", "role": "content", "type": "data",
            "entrypoint": "ucity.gba", "viewer": "gba-emulator",
            "requires": [{"name": "gba-emulator", "kind": "capsule", "cid": ROOT}]
        });
        let parsed = serde_json::from_value::<CapsuleManifest>(value.clone());
        assert!(parsed.is_ok(), "{parsed:?}");
        let manifest = parsed.unwrap();
        assert!(manifest.validate().is_ok(), "{manifest:?}");
        assert_eq!(
            serde_json::to_value(&manifest).unwrap()["requires"],
            value["requires"]
        );

        for cid in [
            "not-a-cid",
            RAW,
            "bafkreiexeojjebb246sivqmgnpofipuzhepe3t5c656s34piqcdkr5doxb",
        ] {
            value["requires"][0]["cid"] = serde_json::json!(cid);
            let invalid: CapsuleManifest = serde_json::from_value(value.clone()).unwrap();
            let err = invalid.validate().unwrap_err();
            assert!(err.contains("pin_form_invalid"), "{cid}: {err}");
        }

        // A content role refuses `external` before the pin rule. A shell
        // reaches that rule, so dropping the kind check lets this pin through.
        let shell = serde_json::json!({
            "schema": "elastos.capsule/v1", "version": "0.1.0",
            "name": "shell-pin", "role": "shell", "type": "data",
            "entrypoint": "index.html",
            "requires": [{"name": "tool", "kind": "external", "cid": ROOT}]
        });
        let external: CapsuleManifest = serde_json::from_value(shell).unwrap();
        let err = external.validate().unwrap_err();
        assert!(err.contains("pin_form_invalid"), "{err}");

        value["requires"][0]["cid"] = serde_json::json!(ROOT);
        value["requires"] = serde_json::json!([
            {"name": "gba-emulator", "kind": "capsule", "cid": ROOT},
            {"name": "gba-emulator", "kind": "capsule", "cid": OTHER}
        ]);
        let named: CapsuleManifest = serde_json::from_value(value.clone()).unwrap();
        let err = named.validate().unwrap_err();
        assert!(err.contains("requirement_duplicate"), "{err}");

        value["requires"] = serde_json::json!([
            {"name": "gba-emulator", "kind": "capsule", "cid": ROOT},
            {"name": "other-viewer", "kind": "capsule", "cid": ROOT}
        ]);
        let same_cid: CapsuleManifest = serde_json::from_value(value.clone()).unwrap();
        let err = same_cid.validate().unwrap_err();
        assert!(err.contains("requirement_duplicate"), "{err}");

        value["requires"][0]["cid"] = Value::Null;
        assert!(serde_json::from_value::<CapsuleManifest>(value).is_err());
    }

    #[test]
    fn test_parse_data_capsule_with_viewer() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "gba-ucity",
            "role": "content",
            "type": "data",
            "entrypoint": "ucity.gba",
            "viewer": "gba-emulator",
            "permissions": { "storage": ["localhost://Users/self/.AppData/LocalHost/GBA/gba-ucity/*"] }
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert_eq!(manifest.name, "gba-ucity");
        assert_eq!(manifest.capsule_type, CapsuleType::Data);
        assert_eq!(manifest.viewer, Some("gba-emulator".to_string()));
        manifest.validate().unwrap();
    }

    #[test]
    fn test_viewer_path_traversal_rejected() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "evil",
            "role": "content",
            "type": "data",
            "entrypoint": "data.bin",
            "viewer": "../../../etc/passwd"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(
            err.contains("path traversal"),
            "expected traversal error: {}",
            err
        );
    }

    #[test]
    fn test_viewer_rejected_for_non_content_role() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-viewer",
            "role": "viewer",
            "type": "data",
            "entrypoint": "index.html",
            "viewer": "documents"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("viewer is only valid on content capsules"));
    }

    #[test]
    fn test_content_role_requires_data_type() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-content",
            "role": "content",
            "type": "wasm",
            "entrypoint": "main.wasm"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("content capsules must use type=data"));
    }

    #[test]
    fn test_parse_manifest_without_viewer() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "test",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.viewer.is_none());
    }

    #[test]
    fn test_validate_version_ok() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "test",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.validate().is_ok());
    }

    #[test]
    fn test_validate_version_empty() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "   ",
            "name": "test",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("version must not be empty"));
    }

    #[test]
    fn test_reject_missing_schema_field() {
        let json = r#"{
            "version": "0.1.0",
            "name": "test",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm"
        }"#;
        let err = serde_json::from_str::<CapsuleManifest>(json).unwrap_err();
        assert!(err.to_string().contains("missing field `schema`"));
    }

    #[test]
    fn test_validate_entrypoint_traversal() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "evil",
            "role": "app",
            "type": "wasm",
            "entrypoint": "../../../etc/passwd"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("path traversal"));
    }

    #[test]
    fn an_apps_own_kernel_is_a_file_inside_the_app() {
        let with = |kernel: &str| -> Result<(), String> {
            let manifest: CapsuleManifest = serde_json::from_value(serde_json::json!({
                "schema": "elastos.capsule/v1", "version": "0.1.0", "name": "machine",
                "role": "app", "type": "microvm", "entrypoint": "rootfs.ext4",
                "microvm": {"kernel": kernel},
            }))
            .unwrap();
            manifest.validate()
        };
        with("boot/vmlinux").unwrap();
        for kernel in [
            "/boot/vmlinuz",
            "../vmlinux",
            "boot/../../vmlinux",
            "a\\b",
            " ",
        ] {
            let refusal = with(kernel).unwrap_err();
            assert!(refusal.contains("inside the capsule"), "{refusal}");
        }
    }

    #[test]
    fn test_validate_entrypoint_absolute_path() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "evil",
            "role": "app",
            "type": "wasm",
            "entrypoint": "/etc/passwd"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("relative path"));
    }

    #[test]
    fn test_validate_entrypoint_ok() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "test",
            "role": "app",
            "type": "wasm",
            "entrypoint": "my-capsule.wasm"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.validate().is_ok());
    }

    // ── v1 schema format tests ───────────────────────────────────────

    #[test]
    fn test_parse_v1_manifest() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "ipfs-provider",
            "version": "0.1.0",
            "role": "provider",
            "type": "microvm",
            "entrypoint": "ipfs-provider",
            "requires": [{"name":"kubo","kind":"external"}],
            "provides": "elastos://ipfs/*",
            "authority": {
                "reason": "Low-level content availability backend owned by the runtime.",
                "capabilities": [{
                    "resource": "elastos://ipfs/*",
                    "actions": ["read", "write", "delete", "admin"],
                    "operations": ["add_bytes", "cat", "download_directory", "unpin", "status"]
                }],
                "audit_events": ["ipfs.publish", "ipfs.fetch", "ipfs.unpin"]
            },
            "capabilities": ["localhost://ElastOS/SystemServices/IPFS/*"],
            "resources": { "memory_mb": 128, "gpu": false }
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.is_v1());
        assert!(manifest.validate().is_ok());
        assert_eq!(manifest.name, "ipfs-provider");
        assert_eq!(manifest.version, "0.1.0");
        assert_eq!(manifest.capsule_type, CapsuleType::MicroVM);
        assert_eq!(
            manifest.requires,
            vec![CapsuleRequirement {
                name: "kubo".to_string(),
                kind: RequirementKind::External,
                cid: None,
            }]
        );
        assert_eq!(manifest.provides, Some("elastos://ipfs/*".to_string()));
        assert_eq!(
            manifest.capabilities,
            vec!["localhost://ElastOS/SystemServices/IPFS/*"]
        );
        assert_eq!(manifest.resources.memory_mb, 128);
        assert!(!manifest.resources.gpu);
    }

    #[test]
    fn resource_authority_bounds_include_capabilities_and_storage() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "storage-app",
            "version": "0.1.0",
            "role": "app",
            "type": "wasm",
            "entrypoint": "app.wasm",
            "capabilities": ["elastos://did/*", "localhost://Users/self/Documents/*"],
            "permissions": {
                "storage": ["localhost://Users/self/Documents/*", "localhost://Users/self/.AppData/App/*"]
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();

        assert_eq!(
            manifest.resource_authority_bounds(),
            vec![
                "elastos://did/*".to_string(),
                "localhost://Users/self/.AppData/App/*".to_string(),
                "localhost://Users/self/Documents/*".to_string(),
            ]
        );
    }

    #[test]
    fn test_v1_with_gpu() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "gpu-provider",
            "version": "0.1.0",
            "role": "provider",
            "type": "microvm",
            "entrypoint": "gpu-provider",
            "resources": { "memory_mb": 4096, "gpu": true }
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.resources.gpu);
    }

    #[test]
    fn test_v1_validate_bad_schema() {
        let json = r#"{
            "schema": "elastos.capsule/v99",
            "name": "test",
            "version": "0.1.0",
            "role": "app",
            "type": "microvm",
            "entrypoint": "test"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("v99"));
        assert!(err.contains("elastos.capsule/v1"));
    }

    #[test]
    fn test_v1_reject_disallowed_provides_scheme() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "bad-provides",
            "version": "0.1.0",
            "role": "provider",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "provides": "https://example.com/*",
            "authority": {
                "reason": "Bad provider authority.",
                "capabilities": [{
                    "resource": "elastos://bad/*",
                    "actions": ["execute"],
                    "operations": ["status"]
                }],
                "audit_events": ["bad.status"]
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("unsupported URI scheme"));
        assert!(err.contains("provides"));
    }

    #[test]
    fn test_v1_reject_disallowed_capability_scheme() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "bad-capability",
            "version": "0.1.0",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "capabilities": ["ftp://example.com/resource"]
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("unsupported URI scheme"));
        assert!(err.contains("capability"));
    }

    #[test]
    fn review559_app_roles_reject_network_capabilities_and_storage() {
        for role in ["app", "viewer", "content"] {
            for scheme in ["exit", "net"] {
                for permission in [
                    serde_json::json!({"capabilities":[format!("elastos://{scheme}/*")]}),
                    serde_json::json!({"permissions":{"storage":[format!("elastos://{scheme}/*")]}}),
                ] {
                    let mut value = serde_json::json!({"schema":"elastos.capsule/v1", "name":"network-fixture", "version":"0.1.0", "role":role, "type":"data", "entrypoint":"index.html"});
                    value
                        .as_object_mut()
                        .unwrap()
                        .extend(permission.as_object().unwrap().clone());
                    let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
                    assert!(manifest
                        .validate()
                        .unwrap_err()
                        .contains("system-only backend"));
                }
            }
        }
    }

    #[test]
    fn test_app_capsule_rejects_system_backend_capability() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "bad-backend-capability",
            "version": "0.1.0",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "capabilities": ["elastos://ipfs/add"]
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("system-only backend capability"));
    }

    #[test]
    fn test_viewer_capsule_allows_content_contract_capability() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "content-aware-viewer",
            "version": "0.1.0",
            "role": "viewer",
            "type": "data",
            "entrypoint": "index.html",
            "capabilities": ["elastos://content/fetch"]
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.validate().is_ok());
    }

    #[test]
    fn test_content_capsule_rejects_runtime_system_service_storage() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "bad-system-service-capability",
            "version": "0.1.0",
            "role": "content",
            "type": "data",
            "entrypoint": "asset.bin",
            "permissions": {
                "storage": ["localhost://ElastOS/SystemServices/IPFS/*"]
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("runtime system-service storage"));
    }

    #[test]
    fn test_app_capsule_rejects_system_backend_storage() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "bad-system-backend-storage",
            "version": "0.1.0",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm",
            "permissions": {
                "storage": ["elastos://ipfs-provider/add"]
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("system-only backend storage"));
    }

    #[test]
    fn test_v1_reject_disallowed_storage_permission_scheme() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "bad-storage-permission",
            "version": "0.1.0",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "permissions": {
                "storage": ["../host"]
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("unsupported URI scheme in storage permission"));
    }

    #[test]
    fn test_v1_defaults() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "minimal",
            "version": "0.1.0",
            "role": "app",
            "type": "microvm",
            "entrypoint": "minimal"
        }"#;

        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.validate().is_ok());
        assert!(manifest.requires.is_empty());
        assert!(manifest.provides.is_none());
        assert!(manifest.capabilities.is_empty());
        assert!(!manifest.resources.gpu);
    }

    #[test]
    fn test_reject_legacy_dependencies_field() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "name": "bad",
            "version": "0.1.0",
            "role": "app",
            "type": "microvm",
            "entrypoint": "bad",
            "dependencies": ["kubo"]
        }"#;
        let err = serde_json::from_str::<CapsuleManifest>(json).unwrap_err();
        assert!(err.to_string().contains("unknown field `dependencies`"));
    }

    #[test]
    fn test_guest_network_defaults_false() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "chat",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(!manifest.permissions.guest_network);
    }

    #[test]
    fn test_guest_network_explicit_true() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "my-provider",
            "role": "provider",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "provides": "elastos://my/*",
            "authority": {
                "reason": "Test provider authority.",
                "capabilities": [{
                    "resource": "elastos://my/*",
                    "actions": ["execute"],
                    "operations": ["status"]
                }],
                "audit_events": ["my.status"]
            },
            "permissions": {
                "guest_network": true
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.permissions.guest_network);
        assert!(manifest.validate().is_ok());
    }

    #[test]
    fn test_guest_network_explicit_false() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "chat",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "permissions": {
                "guest_network": false
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(!manifest.permissions.guest_network);
    }

    #[test]
    fn test_app_capsule_is_bridge_only() {
        // Regular app capsule: no provides, no guest_network, no host_process
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "chat",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "permissions": {
                "messaging": ["*"]
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(
            !manifest.permissions.guest_network,
            "app capsules do not request guest networking by default"
        );
        assert!(
            !manifest.permissions.host_process,
            "app capsules don't run on the host"
        );
        assert!(manifest.validate().is_ok());
    }

    #[test]
    fn test_app_capsule_guest_network_rejected() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-app",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "permissions": {
                "guest_network": true
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("app capsules cannot request guest_network"));
    }

    #[test]
    fn test_app_capsule_external_requirement_rejected() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-app",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "requires": [{"name": "kubo", "kind": "external"}]
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("app capsules cannot require external host dependencies"));
    }

    #[test]
    fn test_viewer_capsule_provider_source_override_rejected() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-viewer",
            "role": "viewer",
            "type": "data",
            "entrypoint": "index.html",
            "providers": {
                "content": "elastos://QmProviderCID"
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("viewer capsules cannot choose provider implementations"));
    }

    #[test]
    fn test_app_capsule_microvm_http_port_rejected() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-app",
            "role": "app",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "microvm": {
                "http_port": 4100
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("app capsules cannot expose microVM HTTP ports"));
    }

    #[test]
    fn test_viewer_capsule_host_process_permission_rejected() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-viewer",
            "role": "viewer",
            "type": "wasm",
            "entrypoint": "viewer.wasm",
            "permissions": {
                "host_process": true
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("viewer capsules cannot request host-process execution"));
    }

    #[test]
    fn test_content_capsule_provides_rejected() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-content",
            "role": "content",
            "type": "data",
            "entrypoint": "asset.bin",
            "provides": "elastos://bad/*"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("content capsules cannot provide protocol namespaces"));
    }

    #[test]
    fn test_host_process_permission_requires_provider_with_namespace() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-provider",
            "role": "provider",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "permissions": {
                "host_process": true
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("host-process execution requires a provider capsule"));
    }

    #[test]
    fn test_provider_requires_provides_namespace() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "webspace-provider",
            "role": "provider",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "capabilities": ["localhost://WebSpaces/*"]
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("provider capsules must declare a provides namespace"));
    }

    #[test]
    fn test_provider_requires_authority_metadata() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "thin-provider",
            "role": "provider",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "provides": "elastos://thin/*"
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("provider capsules must declare authority metadata"));
    }

    #[test]
    fn test_authority_metadata_rejected_for_app_capsules() {
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "bad-app-authority",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm",
            "authority": {
                "reason": "not allowed",
                "capabilities": [{
                    "resource": "elastos://peer/*",
                    "actions": ["execute"],
                    "operations": ["connect"]
                }],
                "audit_events": ["peer.connect"]
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        let err = manifest.validate().unwrap_err();
        assert!(err.contains("authority metadata is only valid on provider capsules"));
    }

    #[test]
    fn test_provider_with_guest_network() {
        // Provider capsule that explicitly requests guest IP networking
        let json = r#"{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "localhost-provider",
            "role": "provider",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "provides": "localhost://Users/*",
            "authority": {
                "reason": "Test localhost provider authority.",
                "capabilities": [{
                    "resource": "localhost://Users/*",
                    "actions": ["read", "write", "delete"],
                    "operations": ["read", "write", "delete"]
                }],
                "audit_events": ["localhost.read", "localhost.write"]
            },
            "permissions": {
                "guest_network": true,
                "storage": ["localhost://Users/"]
            }
        }"#;
        let manifest: CapsuleManifest = serde_json::from_str(json).unwrap();
        assert!(
            manifest.permissions.guest_network,
            "provider capsule explicitly requests TAP"
        );
        assert!(manifest.provides.is_some());
        assert!(manifest.validate().is_ok());
    }

    // ---- `asks` (upstream #464): a signed ceiling that grants nothing ----

    fn asks_fixture(role: &str, extra: serde_json::Value) -> serde_json::Value {
        let mut value = serde_json::json!({"schema":"elastos.capsule/v1", "name":"asks-fixture", "version":"0.1.0", "role":role, "type":"data", "entrypoint":"index.html"});
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        value
    }

    fn asks_manifest(extra: serde_json::Value) -> CapsuleManifest {
        serde_json::from_value(asks_fixture("app", extra)).unwrap()
    }

    #[test]
    fn asks_parse_validate_and_round_trip() {
        let manifest = asks_manifest(serde_json::json!({"asks":[
            {"resource":"elastos://did/*","actions":["read","message"]},
            {"resource":"localhost://Users/self/Documents/*","actions":["read","write","delete"]},
        ]}));
        manifest.validate().unwrap();
        assert_eq!(manifest.asks.len(), 2);
        assert_eq!(
            manifest.asks[0].actions,
            vec![AskAction::Read, AskAction::Message]
        );
        let again: CapsuleManifest =
            serde_json::from_str(&serde_json::to_string(&manifest).unwrap()).unwrap();
        assert_eq!(again.asks, manifest.asks);
    }

    #[test]
    fn an_empty_asks_list_is_the_same_manifest_as_no_asks_key() {
        let without = asks_manifest(serde_json::json!({}));
        let with_empty = asks_manifest(serde_json::json!({"asks":[]}));
        let text = serde_json::to_string(&without).unwrap();
        assert_eq!(serde_json::to_string(&with_empty).unwrap(), text);
        assert!(
            !text.contains("\"asks\""),
            "an empty asks list must not be serialised: {text}"
        );
    }

    #[test]
    fn an_ask_with_no_action_a_repeated_action_or_a_repeated_resource_is_ask_invalid() {
        for (asks, expected) in [
            (
                serde_json::json!([{"resource":"elastos://did/*","actions":[]}]),
                "ask_invalid: the ask for \"elastos://did/*\" lists no action",
            ),
            (
                serde_json::json!([{"resource":"elastos://did/*","actions":["read","read"]}]),
                "ask_invalid: the ask for \"elastos://did/*\" repeats the action \"read\"",
            ),
            (
                serde_json::json!([
                    {"resource":"elastos://did/*","actions":["read"]},
                    {"resource":"elastos://did/*","actions":["write"]},
                ]),
                "ask_invalid: \"elastos://did/*\" is asked for twice",
            ),
        ] {
            let manifest = asks_manifest(serde_json::json!({ "asks": asks }));
            assert_eq!(manifest.validate().unwrap_err(), expected);
        }
    }

    #[test]
    fn an_unknown_action_word_is_refused_by_name_when_the_manifest_is_parsed() {
        for word in ["edit", "Read", "READ", ""] {
            let value = asks_fixture(
                "app",
                serde_json::json!({"asks":[{"resource":"elastos://did/*","actions":[word]}]}),
            );
            let error = serde_json::from_value::<CapsuleManifest>(value)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&format!("ask_invalid: \"{word}\" is not a Runtime action")),
                "{word:?}: {error}"
            );
        }
    }

    #[test]
    fn an_ask_with_an_unknown_key_is_refused() {
        let value = asks_fixture(
            "app",
            serde_json::json!({"asks":[{"resource":"elastos://did/*","actions":["read"],"grant":true}]}),
        );
        let error = serde_json::from_value::<CapsuleManifest>(value)
            .unwrap_err()
            .to_string();
        assert!(error.contains("unknown field `grant`"), "{error}");
    }

    #[test]
    fn an_asks_resource_passes_the_checks_a_capability_passes() {
        let bad_scheme = asks_manifest(
            serde_json::json!({"asks":[{"resource":"https://example.org/*","actions":["read"]}]}),
        );
        assert!(bad_scheme
            .validate()
            .unwrap_err()
            .contains("unsupported URI scheme"));
        for role in ["app", "viewer", "content"] {
            for scheme in ["exit", "net"] {
                let value = asks_fixture(
                    role,
                    serde_json::json!({"asks":[{"resource":format!("elastos://{scheme}/*"),"actions":["read"]}]}),
                );
                let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
                assert!(
                    manifest
                        .validate()
                        .unwrap_err()
                        .contains("system-only backend"),
                    "{role} {scheme}"
                );
            }
            let service = "localhost://ElastOS/SystemServices/IPFS/*";
            let value = asks_fixture(
                role,
                serde_json::json!({"asks":[{"resource":service,"actions":["read"]}]}),
            );
            let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
            assert!(
                manifest
                    .validate()
                    .unwrap_err()
                    .contains("runtime system-service storage"),
                "{role}"
            );
        }
    }

    #[test]
    fn asks_with_capabilities_or_storage_is_asks_conflict() {
        let ask = serde_json::json!([{"resource":"elastos://did/*","actions":["read"]}]);
        for other in [
            serde_json::json!({"capabilities":["elastos://did/*"]}),
            serde_json::json!({"permissions":{"storage":["localhost://Users/self/Documents/*"]}}),
        ] {
            let mut extra = serde_json::json!({ "asks": ask });
            extra
                .as_object_mut()
                .unwrap()
                .extend(other.as_object().unwrap().clone());
            let error = asks_manifest(extra).validate().unwrap_err();
            assert!(error.starts_with("asks_conflict:"), "{error}");
        }
    }

    #[test]
    fn an_ask_that_is_invalid_and_also_conflicts_is_reported_as_ask_invalid() {
        let manifest = asks_manifest(serde_json::json!({
            "capabilities":["elastos://did/*"],
            "asks":[{"resource":"elastos://did/*","actions":[]}],
        }));
        let error = manifest.validate().unwrap_err();
        assert!(error.starts_with("ask_invalid:"), "{error}");
    }

    /// The order between two asks that are each wrong in a different way:
    /// the resources of all asks are checked first (in the one loop they
    /// share with capabilities), then each ask's actions in the list's order.
    #[test]
    fn every_asks_resource_is_checked_before_any_asks_actions() {
        let manifest = asks_manifest(serde_json::json!({"asks":[
            {"resource":"elastos://did/*","actions":[]},
            {"resource":"https://example.org/*","actions":["read"]},
        ]}));
        let error = manifest.validate().unwrap_err();
        assert!(error.contains("unsupported URI scheme"), "{error}");
        let manifest = asks_manifest(serde_json::json!({"asks":[
            {"resource":"elastos://did/*","actions":[]},
            {"resource":"elastos://did/second/*","actions":["read","read"]},
        ]}));
        assert_eq!(
            manifest.validate().unwrap_err(),
            "ask_invalid: the ask for \"elastos://did/*\" lists no action"
        );
    }

    /// The one list of what makes a manifest something other than passive
    /// content. Passive content has none of them; each of the twenty-one, set
    /// alone, is named, by its key; two set together are named in the list's
    /// order. Each row is parsed from text, without validation: the list
    /// reads fields, and what a field may hold is not its business.
    #[test]
    fn the_fields_that_make_a_manifest_not_passive_content_are_one_list() {
        let passive = serde_json::json!({
            "schema": "elastos.capsule/v1", "name": "pictures", "version": "0.1.0",
            "role": "content", "type": "data", "entrypoint": "images/01.png",
            "description": "a description is not an active field",
            "projections": ["content"], "resources": {"memory_mb": 16}
        });
        let active = |extra: &[(&str, serde_json::Value)]| {
            let mut value = passive.clone();
            for (key, field) in extra {
                value[*key] = field.clone();
            }
            let manifest: CapsuleManifest = serde_json::from_value(value).unwrap();
            manifest.active_fields()
        };
        assert_eq!(active(&[]), Vec::<&str>::new());

        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        let interface = r#"[{"id": "elastos.photos.viewer", "version": "0.1.0"}]"#;
        let authority = r#"{"reason": "r", "capabilities": [], "audit_events": []}"#;
        let rows = [
            ("role", "role", json(r#""app""#)),
            ("type", "type", json(r#""wasm""#)),
            (
                "runtime_abi",
                "runtime_abi",
                json(r#""elastos.component/v1""#),
            ),
            ("execution", "execution", json(r#""data""#)),
            ("bus_contract", "bus_contract", json(r#""elastos:bus@v1""#)),
            ("wit_world_sha256", "wit_world_sha256", json(r#""00""#)),
            (
                "wit_interfaces",
                "wit_interfaces",
                json(r#"{"elastos:core@0.1":"00"}"#),
            ),
            ("viewer", "viewer", json(r#""image-viewer""#)),
            ("microvm", "microvm", json("{}")),
            ("providers", "providers", json(r#"{"did": "did-provider"}"#)),
            ("authority", "authority", json(authority)),
            ("provides", "provides", json(r#""elastos://x/*""#)),
            (
                "requires",
                "requires",
                json(r#"[{"name": "x", "kind": "capsule"}]"#),
            ),
            (
                "capabilities",
                "capabilities",
                json(r#"["elastos://did/*"]"#),
            ),
            (
                "asks",
                "asks",
                json(r#"[{"resource": "elastos://did/*", "actions": ["read"]}]"#),
            ),
            ("interfaces", "interfaces", json(interface)),
            (
                "access",
                "access",
                json(r#"{"chain": "c", "contract": "", "item_id": ""}"#),
            ),
            (
                "permissions.host_process",
                "permissions",
                json(r#"{"host_process": true}"#),
            ),
            (
                "permissions.guest_network",
                "permissions",
                json(r#"{"guest_network": true}"#),
            ),
            (
                "permissions.storage",
                "permissions",
                json(r#"{"storage": ["shared"]}"#),
            ),
            (
                "permissions.messaging",
                "permissions",
                json(r#"{"messaging": ["chat"]}"#),
            ),
        ];
        for (named, key, value) in &rows {
            assert_eq!(active(&[(key, value.clone())]), [*named], "{named}");
        }
        let names: Vec<&str> = rows.iter().map(|(named, _, _)| *named).collect();
        assert_eq!(names.len(), 21);

        let (asks, role) = (rows[14].2.clone(), rows[0].2.clone());
        assert_eq!(active(&[("asks", asks), ("role", role)]), ["role", "asks"]);
        // Every row at once, the permissions as one object: the whole list,
        // in its order.
        let all_permissions = json(
            r#"{"host_process": true, "guest_network": true, "storage": ["shared"], "messaging": ["chat"]}"#,
        );
        let mut every: Vec<(&str, serde_json::Value)> = rows[..17]
            .iter()
            .map(|(_, key, value)| (*key, value.clone()))
            .collect();
        every.push(("permissions", all_permissions));
        assert_eq!(active(&every), names);
    }

    /// The asks of a manifest are its whole ceiling, each with its actions,
    /// whatever else the manifest holds; without asks the ceiling is the
    /// capabilities and storage permissions, for any action.
    #[test]
    fn a_manifest_with_asks_is_bounded_by_them_whatever_else_it_holds() {
        let asked = vec![
            AuthorityBound {
                resource: "elastos://did/*".to_string(),
                actions: Some(vec![AskAction::Read]),
            },
            AuthorityBound {
                resource: "localhost://Users/self/Documents/*".to_string(),
                actions: Some(vec![AskAction::Read, AskAction::Write]),
            },
        ];
        let asks = serde_json::json!([
            {"resource":"elastos://did/*","actions":["read"]},
            {"resource":"localhost://Users/self/Documents/*","actions":["read","write"]},
        ]);
        let asks_only = asks_manifest(serde_json::json!({"asks": asks}));
        asks_only.validate().unwrap();
        assert_eq!(asks_only.resource_authority_bounds(), asked);
        // Not a valid manifest; the bounds function itself must still
        // give the asks and nothing beside them, whoever calls it.
        let with_capability = asks_manifest(serde_json::json!({
            "capabilities":["elastos://content/*"],
            "permissions":{"storage":["localhost://Users/self/Pictures/*"]},
            "asks": asks,
        }));
        assert!(with_capability.validate().is_err());
        assert_eq!(with_capability.resource_authority_bounds(), asked);
        let no_asks = asks_manifest(serde_json::json!({"capabilities":["elastos://did/*"]}));
        assert_eq!(
            no_asks.resource_authority_bounds(),
            vec!["elastos://did/*".to_string()]
        );

        // An entry with actions lets exactly those words through; one
        // without lets any word through; and an entry with actions is never
        // equal to a bare pattern.
        let words = [
            "read", "write", "execute", "message", "delete", "admin", "buy",
        ];
        let passing = |bound: &AuthorityBound| -> Vec<&str> {
            let all = words.into_iter().chain(["no-such-action", "READ"]);
            all.filter(|word| bound.allows_action(word)).collect()
        };
        assert_eq!(passing(&asked[0]), ["read"]);
        assert_eq!(passing(&asked[1]), ["read", "write"]);
        let bare = AuthorityBound::from("elastos://did/*");
        assert_eq!(passing(&bare).len(), 9);
        assert_ne!(asked[0], "elastos://did/*");
        assert_eq!(bare, "elastos://did/*");
        assert_eq!(
            asked[1].to_string(),
            "localhost://Users/self/Documents/* [read, write]"
        );
        assert_eq!(bare.to_string(), "elastos://did/*");
    }

    /// The folder signature is over the manifest serialised again from the
    /// parsed type. These digests were captured from the unchanged code
    /// before `asks` existed, so a new field that serialised when empty
    /// would break every existing signature and turn this row red. When a
    /// shipped manifest changes, run its new text through that same code
    /// (commit 64ca5f7f0) for the new digest, never through today's.
    #[test]
    fn shipped_manifests_keep_the_signing_message_they_had_before_asks() {
        for (manifest_json, digest_before) in [
            (
                include_str!("../../../../scripts/fixtures/former-pages/assistant/capsule.json"),
                "ddd6ecf9233d450279371eeaf1d2795181d4472328058f6d6ff4233463c5c46a",
            ),
            (
                // As Archive was while it was a web page. Now it has asks.
                include_str!("../tests/fixtures/archive-as-a-web-page.json"),
                "385caaf8e9ff427ab3f06679bf270b12184a8ff65d5f3e45a4455635762d0540",
            ),
            (
                include_str!("../../../../capsules/availability-provider/capsule.json"),
                "7685bb38410aca8a33d9dac66d6fc48afd20bb641624fb90b56e834a324a7f0f",
            ),
        ] {
            let mut manifest: CapsuleManifest = serde_json::from_str(manifest_json).unwrap();
            manifest.signature = None;
            let signed_text = serde_json::to_string(&manifest).unwrap();
            let digest: String = Sha256::digest(signed_text.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            assert_eq!(digest, digest_before, "{}", manifest.name);
        }
    }

    #[test]
    fn model_content_with_an_ask_is_not_passive() {
        let passive: CapsuleManifest = serde_json::from_value(model_content_fixture()).unwrap();
        passive.validate().unwrap();
        let mut value = model_content_fixture();
        value["asks"] = serde_json::json!([{"resource":"elastos://did/*","actions":["read"]}]);
        let with_ask: CapsuleManifest = serde_json::from_value(value).unwrap();
        // Compared as a `Result`, so that when the rule is missing the
        // failure shows the rule's own message as what was expected.
        let expected = "model_content requires passive content/data without execution authority";
        assert_eq!(with_ask.validate(), Err(expected.to_string()));
    }

    #[test]
    fn the_six_ask_action_words_are_lowercase_and_distinct() {
        let words: Vec<&str> = AskAction::ALL
            .iter()
            .map(|action| action.as_str())
            .collect();
        assert_eq!(
            words,
            ["read", "write", "execute", "message", "delete", "admin", "buy"]
        );
        for action in AskAction::ALL {
            assert_eq!(
                serde_json::to_string(&action).unwrap(),
                format!("\"{}\"", action.as_str())
            );
        }
        // No wildcard arm: a variant added to the type stops this compiling
        // until it is given an arm here, which points whoever adds it at the
        // list. It does not prove the new variant was added to `ALL`: with a
        // eighth arm and `ALL` left at seven, this still passes.
        let place = |action: AskAction| match action {
            AskAction::Read => 0,
            AskAction::Write => 1,
            AskAction::Execute => 2,
            AskAction::Message => 3,
            AskAction::Delete => 4,
            AskAction::Admin => 5,
            AskAction::Buy => 6,
        };
        let places: Vec<usize> = AskAction::ALL.into_iter().map(place).collect();
        assert_eq!(places, [0, 1, 2, 3, 4, 5, 6]);
    }
}
