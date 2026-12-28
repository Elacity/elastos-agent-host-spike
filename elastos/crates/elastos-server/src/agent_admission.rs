//! The checks made when an agent is created or launched. Nothing here starts an
//! agent itself.
//!
//! - Agents stay on their owner's Home. A Runtime whose sign-in store is not
//!   its own data folder is a child of another Runtime and creates none.
//! - The Agent Host an agent is created for is installed from this Home's
//!   signed release, at the path that release records, and it is signed for
//!   agents by the one key that signed that release: in its own manifest, or in
//!   the release's `agent_apps` for exactly this folder. An unsigned package is
//!   refused whatever `dev_mode` says, and so is one the release records but
//!   no key signed for agents. Other configured publisher keys, and keys trusted only by
//!   this Home's own configuration, are not asked. That same release key is
//!   the trust for the host's dependency closure.
//! - The Runtime names the host's bytes itself: one walk, the same one staging
//!   uses, gives both the CID creation stores and the bytes a later launch must
//!   present. No receipt file written by whoever prepares a directory decides
//!   that identity.

use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, VerifyingKey};
use elastos_bundle_identity::{checked_bundle_within_reported, MANIFEST_FILE};
use elastos_common::{CapsuleManifest, PinnedManifest};
use elastos_runtime::signature::{hash_content, SignatureVerifier};
use sha2::Digest;

use crate::agents::Refused;
use crate::auth::{AgentHostPackage, PrincipalKind};
use crate::bundle_admission::{AppFiles, BUNDLE_WALK_BUDGET};

/// The refusal a child Runtime gives.
pub(crate) const NOT_THE_HOME: &str =
    "agents stay on their owner's Home: this Runtime's sign-in store is not its own";

/// An Agent Host package that passed `verify_agent_host`: the package name,
/// the registry CID of its entry in the signed components record, and the
/// directory that check read. A launch starts this directory.
pub(crate) struct VerifiedAgentHost {
    package: AgentHostPackage,
    directory: PathBuf,
}

impl VerifiedAgentHost {
    pub(crate) fn package(&self) -> &AgentHostPackage {
        &self.package
    }

    /// The directory `verify_agent_host` checked. The launch sends this path
    /// and does not resolve the host by name again.
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    /// A package no check has passed, for tests of what follows the check.
    #[cfg(test)]
    pub(crate) fn unchecked_for_test(name: &str, registry_cid: &str, bundle_cid: &str) -> Self {
        Self {
            package: AgentHostPackage {
                name: name.to_string(),
                registry_cid: registry_cid.to_string(),
                bundle_cid: bundle_cid.to_string(),
            },
            directory: PathBuf::new(),
        }
    }
}

/// Refuses unless this Runtime's sign-in store is its own data folder.
pub(crate) fn require_home_runtime(data_dir: &Path, sign_in_store: &Path) -> anyhow::Result<()> {
    if sign_in_store != data_dir {
        return Err(Refused(NOT_THE_HOME.to_string()).into());
    }
    Ok(())
}

/// What one launch was admitted as: the stored agent's principal id and the
/// exact manifest and entrypoint bytes the Runtime walked. The bridge runs as
/// `actor`. Its root comes from the one root rule at the bridge, and its owner
/// and its storage protection are read again from the stored record, so neither
/// is copied here. The loader compiles `entrypoint` and parses `manifest` from
/// these bytes; it reads neither back from the folder.
#[derive(Debug)]
pub(crate) struct AdmissionContext {
    pub(crate) members: crate::bundle_admission::SignedMembers,
    actor: String,
    actor_did: String,
    signer: Option<crate::runtime::Signer>,
    bundle_cid: String,
    manifest: CapsuleManifest,
    entrypoint: Vec<u8>,
    files: AppFiles,
    manifest_bytes: Vec<u8>,
    /// Model-token ceiling from the signed manifest this launch walked.
    /// Absent was recorded as 0. The running guest cannot replace it.
    model_token_ceiling: u64,
}

/// The principal and signing identity verified together by launch admission.
pub(crate) struct AdmittedActor(String, String);

impl AdmittedActor {
    pub(crate) fn identity(&self) -> (&str, &str) {
        (&self.0, &self.1)
    }
}

impl AdmissionContext {
    /// The stored agent id this launch was admitted as. Reading it gives no
    /// authority: the seal is that only `admit_launch` builds this type.
    pub(crate) fn actor(&self) -> &str {
        &self.actor
    }

    pub(crate) fn bundle_cid(&self) -> &str {
        &self.bundle_cid
    }

    /// The model-token ceiling recorded from the signed manifest.
    pub(crate) fn model_token_ceiling(&self) -> u64 {
        self.model_token_ceiling
    }

    /// The exact manifest and entrypoint bytes admission walked, the app's part
    /// files, the manifest's bytes, whose signatures it stands on, and the
    /// verified agent identity. The loader reads none of them back from the
    /// folder. `actor_did` is set only by `admit_launch` after
    /// `verify_agent_signing_key` opens the sealed key and matches the recorded
    /// DID.
    pub(crate) fn into_parts(
        self,
    ) -> (
        CapsuleManifest,
        Vec<u8>,
        AppFiles,
        Vec<u8>,
        crate::bundle_admission::SignedMembers,
        AdmittedActor,
    ) {
        (
            self.manifest,
            self.entrypoint,
            self.files,
            self.manifest_bytes,
            self.members,
            AdmittedActor(self.actor, self.actor_did),
        )
    }

    pub(crate) fn signer(&self) -> Option<crate::runtime::Signer> {
        self.signer.clone()
    }
}

#[cfg(all(test, unix))]
impl AdmissionContext {
    pub(crate) fn with_model_ceiling_for_test(mut self, ceiling: u64) -> Self {
        self.model_token_ceiling = ceiling;
        self
    }

    /// A context for a Start that returns before it reads the manifest.
    pub(crate) fn for_test(actor: &str) -> Self {
        let manifest = format!(
            r#"{{"schema":"elastos.capsule/v1","version":"0.1.0","name":"already-running","role":"app","type":"wasm","runtime_abi":"elastos.component/v1","bus_contract":"{}","wit_world_sha256":"{}","execution":"component","projections":["cli"],"entrypoint":"app.component.wasm"}}"#,
            elastos_common::ELASTOS_BUS_V1_CONTRACT,
            elastos_common::elastos_bus_v1_wit_sha256()
        );
        let test_key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        Self {
            actor: actor.to_string(),
            actor_did: crate::crypto::encode_signing_key_did(&test_key),
            signer: None,
            bundle_cid: "test-cid".to_string(),
            members: Vec::new(),
            manifest: serde_json::from_str(&manifest).expect("test manifest"),
            manifest_bytes: manifest.into_bytes(),
            entrypoint: Vec::new(),
            files: Vec::new(),
            model_token_ceiling: 0,
        }
    }
}

/// The refusal a launch gives when it names an agent and no launcher is.
pub(crate) const NO_LAUNCHER: &str = "an agent launch needs its owner's launch grant";

/// The refusal a launch gives when the capsule it would load is not the Agent
/// Host package the agent was created for.
pub(crate) const NOT_THE_STORED_HOST: &str =
    "this capsule is not the Agent Host this agent was created for";

/// The refusal a launch gives when the stored agent has no byte identity. A
/// record written before the Runtime named the host's bytes carries no CID, and
/// it is not re-derived from a receipt or from the release record: the launch
/// fails closed.
pub(crate) const NO_STORED_BYTES: &str =
    "this agent's stored Agent Host has no recorded byte identity, so no launch can name it";

pub(crate) const NO_SIGNING_KEY: &str =
    "this agent has no recorded signing key, so no launch can verify its identity";

/// The refusal a launch gives for a package the Runtime cannot compile from the
/// bytes it walked.
pub(crate) const NOT_A_COMPONENT: &str =
    "an agent launch runs only a component capsule the Runtime can name";

/// One walk of a launch directory: its byte CID, the manifest that walk read,
/// and the entrypoint bytes it read. The route authorizes the launch grant from
/// this manifest's name, admission compares this CID with the stored host, and
/// the loader compiles these bytes. Nothing is read from the folder again.
#[derive(Debug)]
pub(crate) struct WalkedLaunch {
    pub(crate) bundle_cid: String,
    pub(crate) manifest: CapsuleManifest,
    pub(crate) entrypoint: Vec<u8>,
    files: AppFiles,
    manifest_bytes: Vec<u8>,
    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    directory: std::path::PathBuf,
    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    proof: LaunchProof,
}

#[cfg(all(unix, not(elastos_unsupported_os_check)))]
#[derive(Debug)]
enum LaunchProof {
    Walked(Box<crate::bundle_admission::WalkedBundle>),
    Closed(anyhow::Result<crate::runtime::Signer>),
}

impl WalkedLaunch {
    /// The manifest bytes the walk read, pins included.
    pub(crate) fn manifest_bytes(&self) -> &[u8] {
        &self.manifest_bytes
    }
}

/// The refusal a launch gives for a capsule whose manifest declares no agent.
pub(crate) const NOT_AN_AGENT: &str =
    "this capsule does not declare an agent, so no stored agent runs it";

/// Walk `capsule_dir` once, under the same limits staging uses, and return its
/// CID, the manifest that walk read, and its entrypoint bytes. The caller
/// carries this one value through the grant check, admission, and the load;
/// nothing reads the folder again.
pub(crate) fn walk_launch(capsule_dir: &Path) -> anyhow::Result<WalkedLaunch> {
    let mut report = elastos_bundle_identity::WalkReport::default();
    let bundle = checked_bundle_within_reported(capsule_dir, BUNDLE_WALK_BUDGET, &mut report)
        .map_err(|refusal| {
            let message = format!("walk the launching capsule: {refusal}");
            anyhow::Error::new(crate::bundle_admission::walk_refusal(refusal)).context(message)
        })?;
    let manifest_bytes = bundle
        .entry(MANIFEST_FILE)
        .ok_or_else(|| anyhow::anyhow!("the launching capsule has no manifest"))?;
    let manifest = crate::bundle_admission::ordinary_manifest(manifest_bytes)
        .map_err(|err| anyhow::anyhow!("parse the launching capsule's manifest: {err}"))?;
    let entrypoint = bundle
        .entry(&manifest.entrypoint)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "the launching capsule has no entrypoint file '{}'",
                manifest.entrypoint
            )
        })?
        .to_vec();
    #[cfg(any(not(unix), elastos_unsupported_os_check))]
    let _ = report;
    Ok(WalkedLaunch {
        bundle_cid: bundle.cid().to_string(),
        manifest,
        entrypoint,
        files: crate::bundle_admission::app_files(&bundle),
        manifest_bytes: manifest_bytes.to_vec(),
        #[cfg(all(unix, not(elastos_unsupported_os_check)))]
        directory: capsule_dir.to_owned(),
        #[cfg(all(unix, not(elastos_unsupported_os_check)))]
        proof: LaunchProof::Walked(Box::new(crate::bundle_admission::WalkedBundle {
            bundle,
            report,
        })),
    })
}

/// Admits a launch that names a stored agent, and leaves every other launch
/// exactly as it was. `None` means no agent was named. Otherwise this Runtime
/// holds its own sign-in store, the launcher is a stored person, the named id
/// is that person's stored agent, the walked capsule is the Agent Host bytes
/// the agent's storage records, and the agent's stored protection opens with
/// that person's key. A launch that cannot meet any of that is refused here,
/// before any provider starts and before any principal is bound.
///
/// `walked` is the one value `walk_launch` produced; the grant check bound
/// this manifest's name and Agent ID, and the loader compiles its entrypoint. Admission
/// opens no file in the launching folder.
pub(crate) fn admit_launch(
    data_dir: &Path,
    sign_in_store: &Path,
    launcher: Option<&str>,
    agent: Option<&str>,
    walked: WalkedLaunch,
) -> anyhow::Result<Option<AdmissionContext>> {
    let Some(agent_id) = agent else {
        return Ok(None);
    };
    crate::agents::require_build()?;
    require_home_runtime(data_dir, sign_in_store)?;
    let Some(launcher) = launcher else {
        return Err(Refused(NO_LAUNCHER.to_string()).into());
    };
    let stored = crate::agents::stored_agent(data_dir, launcher, agent_id)?;
    // The Runtime names the bytes it would run. The stored agent carries the
    // Agent Host package it was created for, with the CID the walk of its
    // installed files gave; this launch's walk must give the same CID and the
    // same manifest name. No receipt file in the launching folder is read.
    let WalkedLaunch {
        bundle_cid,
        manifest,
        entrypoint,
        files,
        manifest_bytes,
        ..
    } = walked;
    if manifest.agent.is_none() {
        return Err(Refused(NOT_AN_AGENT.to_string()).into());
    }
    if !manifest.is_component_capsule() {
        return Err(Refused(NOT_A_COMPONENT.to_string()).into());
    }
    let stored_host = stored.record.agent_host_package.as_ref();
    let Some(host) = stored_host else {
        return Err(Refused(NOT_THE_STORED_HOST.to_string()).into());
    };
    // A record from before the Runtime named host bytes carries an empty CID.
    // It is refused by name rather than re-derived from a file or the release.
    if host.bundle_cid.is_empty() {
        return Err(Refused(NO_STORED_BYTES.to_string()).into());
    }
    if host.name != manifest.name || host.bundle_cid != bundle_cid {
        return Err(Refused(NOT_THE_STORED_HOST.to_string()).into());
    }
    // The root is derived from the id, never read from a field of the record
    // on its own, and the record must hold the root its own id owns.
    let root = crate::auth::principal_kind_localhost_root(agent_id, PrincipalKind::Agent);
    if stored.record.localhost_root != root {
        return Err(Refused("agent record's root is not the root its id owns".to_string()).into());
    }
    // One verified admission path. Signing is a separate helper and is
    // tested on its own, so deleting this verifier fails admission.
    #[cfg(unix)]
    let actor_did = {
        let key = crate::auth::open_agent_root_data_key(data_dir, &stored.protection)?;
        crate::agent_signing_key::verify_agent_signing_key(data_dir, &stored, &key)?
    };
    #[cfg(not(unix))]
    let actor_did =
        crate::agent_signing_key::verify_agent_signing_key(data_dir, &stored, &[0u8; 32])?;
    let model_token_ceiling = manifest.resources.model_token_ceiling();
    Ok(Some(AdmissionContext {
        members: Vec::new(),
        actor: agent_id.to_string(),
        actor_did,
        #[cfg(all(unix, not(elastos_unsupported_os_check)))]
        signer: match walked.proof {
            LaunchProof::Closed(result) => Some(result?),
            LaunchProof::Walked(_) => None,
        },
        #[cfg(any(not(unix), elastos_unsupported_os_check))]
        signer: None,
        bundle_cid,
        manifest,
        entrypoint,
        files,
        manifest_bytes,
        model_token_ceiling,
    }))
}

/// The refusal a launch gives when an agent's principal reaches it without an
/// admission context.
pub(crate) const UNADMITTED_AGENT_PRINCIPAL: &str =
    "a stored agent's principal reaches only a launch that admitted it";

/// The refusal a VM launch gives for a manifest that declares an agent. The
/// component admission is the only entrance that binds an agent, and a VM
/// launch has no such binding, so it starts nothing under the launcher.
#[cfg(unix)]
pub(crate) const NO_VM_AGENT: &str =
    "an agent-declaring manifest runs only a component launch that admitted it";

/// Refuses an agent's own principal on any entrance that did not admit it. An
/// agent's id reaches a bridge principal only through `admit_launch`, so every
/// other entrance closes rather than guesses. A build without the feature
/// changes nothing, and a launch with no principal passes.
pub(crate) fn refuse_unadmitted_agent_principal(principal_id: Option<&str>) -> anyhow::Result<()> {
    if !crate::agents::build_allows() {
        return Ok(());
    }
    let Some(id) = principal_id.filter(|id| crate::auth::validate_agent_id(id).is_ok()) else {
        return Ok(());
    };
    anyhow::bail!("{UNADMITTED_AGENT_PRINCIPAL}: {id}")
}

pub(crate) fn manifest_has_pins(bytes: &[u8]) -> bool {
    PinnedManifest::parse(bytes).is_ok_and(|pinned| !pinned.pins().is_empty())
}

/// Manifest JSON with the signature cleared and each requires cid put back.
pub(crate) fn signing_json(bytes: &[u8]) -> Result<String, String> {
    let pinned = PinnedManifest::parse(bytes).map_err(|error| format!("{error:?}"))?;
    let mut manifest =
        crate::bundle_admission::ordinary_manifest(bytes).map_err(|error| error.to_string())?;
    manifest.signature = None;
    let mut value = serde_json::to_value(&manifest).map_err(|error| error.to_string())?;
    if let Some(list) = value
        .get_mut("requires")
        .and_then(|list| list.as_array_mut())
    {
        for item in list.iter_mut() {
            let Some(object) = item.as_object_mut() else {
                continue;
            };
            let name = object
                .get("name")
                .and_then(|name| name.as_str())
                .unwrap_or("");
            if let Some((_, cid)) = pinned.pins().iter().find(|(pin_name, _)| pin_name == name) {
                object.insert("cid".to_string(), serde_json::Value::String(cid.clone()));
            }
        }
    }
    serde_json::to_string(&value).map_err(|error| error.to_string())
}

/// The key that signed `bytes`. A pin is verified over [`signing_json`].
pub(crate) fn manifest_signed_by_release(
    verifier: &SignatureVerifier,
    bytes: &[u8],
    content_hash: &[u8],
    release_keys: Option<&[VerifyingKey]>,
) -> Option<VerifyingKey> {
    let pinned = PinnedManifest::parse(bytes).ok()?;
    if pinned.pins().is_empty() {
        let manifest = crate::bundle_admission::ordinary_manifest(bytes).ok()?;
        return verifier
            .verify_capsule(&manifest, content_hash)
            .ok()
            .flatten();
    }
    let json = signing_json(bytes).ok()?;
    let manifest = crate::bundle_admission::ordinary_manifest(bytes).ok()?;
    let signature = manifest.signature.as_deref()?;
    let sig_bytes =
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, signature).ok()?;
    let signature = Signature::from_slice(&sig_bytes).ok()?;
    let manifest_hash = sha2::Sha256::digest(json.as_bytes());
    let mut message = Vec::with_capacity(manifest_hash.len() + content_hash.len());
    message.extend_from_slice(&manifest_hash);
    message.extend_from_slice(content_hash);
    let Some(release_keys) = release_keys else {
        return verifier.verify_signed_message(&message, &signature);
    };
    release_keys
        .iter()
        .copied()
        .find(|key| key.verify_strict(&message, &signature).is_ok())
}

/// Close the original walk before the grant. A source signature error follows
/// the grant and stored-host checks, as it did when the loader verified it.
///
/// In a Home with a signed release the walked folder has to be that release's
/// installed copy of this manifest name. A name the release does not list is
/// not a member, whatever else the release holds.
#[cfg(all(unix, not(elastos_unsupported_os_check)))]
pub(crate) async fn close_walked_launch(
    data: &Path,
    mut walked: WalkedLaunch,
    runtime_trust: &SignatureVerifier,
) -> anyhow::Result<(WalkedLaunch, crate::bundle_admission::SignedMembers)> {
    use crate::bundle_admission::{admit_capsule, AdmissionPolicy, BundleRefusal, CapsuleSource};
    let LaunchProof::Walked(held) = walked.proof else {
        anyhow::bail!("agent walk already closed");
    };
    elastos_runtime::capsule::check_entrypoint_file(&walked.directory, &walked.manifest.entrypoint)
        .await?;
    let pins = crate::setup::installed_launch_release_pins(data)?;
    let row;
    let policy = if let Some(pins) = &pins {
        let name = walked.manifest.name.as_str();
        if pins.component(name).is_none() {
            anyhow::bail!("bundle_not_release_row: {name}");
        }
        row = pins
            .resolve_installed_path(data, &walked.directory)
            .filter(|row| row.name() == name)
            .ok_or_else(|| Refused(NOT_THE_STORED_HOST.to_string()))?;
        AdmissionPolicy::Release { pins, row: &row }
    } else {
        AdmissionPolicy::Agent(runtime_trust)
    };
    let source = CapsuleSource::HeldWalk(&walked.directory, held);
    let result = admit_capsule(data, source, policy, BUNDLE_WALK_BUDGET, data).await;
    let mut members = Vec::new();
    let signer = match result {
        Err(BundleRefusal::SignatureNotAccepted) if pins.is_none() => {
            Err(BundleRefusal::SignatureNotAccepted.into())
        }
        Err(error) => return Err(error.into()),
        Ok(folder) => {
            members = folder.members;
            let did = folder
                .publisher
                .ok_or(BundleRefusal::SignatureNotAccepted)?;
            if let Some(pins) = pins {
                let name = walked.manifest.name.as_str();
                let signer = match pins.agent_app_signer(name, &walked.bundle_cid) {
                    Some(publisher) => publisher.to_string(),
                    None => {
                        let key = manifest_signed_by_release(
                            &pins.trust()?,
                            &walked.manifest_bytes,
                            &hash_content(&walked.entrypoint),
                            None,
                        )
                        .ok_or(BundleRefusal::SignatureNotAccepted)?;
                        crate::crypto::encode_did_key(&key)?
                    }
                };
                anyhow::ensure!(signer == did, BundleRefusal::SignatureNotAccepted);
            }
            Ok(crate::runtime::Signer::Key { did })
        }
    };
    walked.proof = LaunchProof::Closed(signer);
    Ok((walked, members))
}

/// The installed apps that an owner can make an agent from: each declares an
/// agent and passes every check of [`verify_agent_host`].
pub(crate) fn installed_agent_apps(data_dir: &Path) -> Vec<String> {
    let Ok(folders) = std::fs::read_dir(data_dir.join("capsules")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = folders
        .flatten()
        .filter_map(|folder| folder.file_name().into_string().ok())
        .filter(|name| {
            let folder = data_dir.join("capsules").join(name);
            crate::api::capsule_inventory::load_capsule_manifest(&folder, name)
                .is_some_and(|manifest| manifest.agent.is_some())
                && verify_agent_host(data_dir, name).is_ok()
        })
        .collect();
    names.sort();
    names
}

/// Checks the Agent Host named by a create request. See the module rules.
pub(crate) fn verify_agent_host(
    data_dir: &Path,
    agent_host: &str,
) -> anyhow::Result<VerifiedAgentHost> {
    let refuse =
        |why: &str| anyhow::Error::new(Refused(format!("agent host '{agent_host}' {why}")));
    let Some(source) = crate::setup::installed_release_source(data_dir)? else {
        return Err(refuse("is not from an installed signed release"));
    };
    let binary = std::fs::canonicalize(&source.install_path)?;
    // The release envelope and its components, read and verified against the
    // configured publisher keys. Its `signer_did` is the key that verified it.
    let (release, component_bytes) =
        crate::installed_release::read_signed_release(data_dir, &binary, &source, false, false)?;
    let release: serde_json::Value = serde_json::from_slice(&release)?;
    let Some(release_signer) = release["signer_did"].as_str() else {
        return Err(refuse("is from a release with no signer"));
    };
    let components: crate::setup::ComponentsManifest = serde_json::from_slice(&component_bytes)?;
    #[cfg(unix)]
    let pins = crate::setup::installed_release_pins(data_dir)?;
    #[cfg(not(unix))]
    let pins: Option<std::sync::Arc<crate::capsule_record::ReleasePins>> = None;
    let (dir, registry_cid) = if let Some(pins) = &pins {
        let named =
            |error: anyhow::Error| refuse(&format!("is not in the signed release: {error:#}"));
        let row = pins.resolve(agent_host, false).map_err(named)?;
        let info = row.info();
        let path = info.install_path.clone();
        let path = path.ok_or_else(|| refuse("has no signed install path"))?;
        let cid = info.cid.clone();
        let cid = cid.ok_or_else(|| refuse("has no signed package id"))?;
        (data_dir.join(path), cid)
    } else {
        let (Some(component), Some(entry)) = (
            components.external.get(agent_host),
            components.capsules.get(agent_host),
        ) else {
            return Err(refuse("has no entry in the signed components record"));
        };
        let platform = crate::setup::detect_platform();
        let info = crate::setup::resolve_platform_info(component, &platform);
        let path = crate::setup::resolve_install_path(component, info)
            .ok_or_else(|| refuse("has no signed install path"))?;
        (data_dir.join(path), entry.cid.clone())
    };
    if let Err(error) = crate::setup::verify_installed_release_capsule(data_dir, agent_host, &dir) {
        return Err(refuse(&format!(
            "is not installed as its signed release records: {error:#}"
        )));
    }

    // The release signer is the trust for the host and for every bundle it
    // pins. The walk reads the installed folder and writes nothing.
    let mut verifier = SignatureVerifier::new();
    let release_key = crate::crypto::decode_did_key(release_signer)?;
    verifier.add_trusted_key(release_key)?;
    let bundle = crate::bundle_admission::verify_bundle_closure(
        &dir,
        &verifier,
        BUNDLE_WALK_BUDGET,
        Some(data_dir),
        crate::bundle_admission::RequirementRelease::from_pins(pins.as_deref(), false),
    )
    .map_err(|refusal| refuse(&format!("is not closed over its dependencies: {refusal}")))?
    .bundle;
    let Some(manifest_bytes) = bundle.entry(MANIFEST_FILE) else {
        return Err(refuse("has no manifest"));
    };
    let manifest_value: serde_json::Value = serde_json::from_slice(manifest_bytes)
        .map_err(|_| refuse("has a manifest that does not parse"))?;
    let Some(entrypoint_name) = manifest_value.get("entrypoint").and_then(|it| it.as_str()) else {
        return Err(refuse("has a manifest that is not valid for it"));
    };
    let Some(content) = bundle.entry(entrypoint_name) else {
        return Err(refuse("has no entrypoint file"));
    };
    // The release's own statement names this folder by its CID. Without one,
    // the signature covers the manifest as signed, including any requires
    // cid, before the ordinary manifest takes that cid off.
    let bundle_cid = bundle.cid().to_string();
    let named = pins
        .as_deref()
        .is_some_and(|pins| pins.agent_app_signer(agent_host, &bundle_cid).is_some());
    if !named
        && manifest_signed_by_release(
            &verifier,
            manifest_bytes,
            &hash_content(content),
            Some(&[release_key]),
        )
        .is_none()
    {
        return Err(refuse(
            "is not signed by the key that signed its installed release",
        ));
    }
    let Ok(manifest) = crate::bundle_admission::ordinary_manifest(manifest_bytes) else {
        return Err(refuse("has a manifest that does not parse"));
    };
    let entrypoint = Path::new(&manifest.entrypoint);
    if manifest.name != agent_host
        || manifest.validate().is_err()
        || manifest.entrypoint.contains("..")
        || entrypoint.is_absolute()
    {
        return Err(refuse("has a manifest that is not valid for it"));
    }
    Ok(VerifiedAgentHost {
        package: AgentHostPackage {
            name: agent_host.to_string(),
            registry_cid,
            bundle_cid,
        },
        directory: dir,
    })
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::installed_release::tests::Fixture;
    use sha2::Digest;

    pub(crate) const AGENT_HOST: &str = "agent-host";
    pub(crate) const AGENT_HOST_CID: &str = "bafkreiagenthost";
    const ENTRYPOINT: &[u8] = b"agent host entrypoint";

    /// How the Agent Host's manifest is signed in a fixture.
    #[derive(Clone, Copy)]
    pub(crate) enum Signed {
        /// By the fixture release's publisher key.
        ByPublisher,
        /// By a key the release does not name.
        ByStranger,
        /// Not at all: the release records the package and no key signed it.
        No,
    }

    /// An installed signed release whose components record lists the Agent
    /// Host, with the package installed at its recorded path.
    pub(crate) fn installed_agent_host(signed: Signed) -> Fixture {
        let mut home = Fixture::new();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1/capsule.json");
        let mut manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
        manifest.name = AGENT_HOST.to_string();
        manifest.agent = Some(elastos_common::AgentDeclaration {
            kind: elastos_common::AgentKind::Agent,
        });
        manifest.signature = None;
        let key = |value: u8| elastos_runtime::signature::SigningKey::from_bytes(&[value; 32]);
        let mut sign = |value: u8| {
            let hash = hash_content(ENTRYPOINT);
            elastos_runtime::signature::sign_capsule(&key(value), &mut manifest, &hash).unwrap()
        };
        match signed {
            // The fixture release is signed by key 71.
            Signed::ByPublisher => sign(71),
            Signed::ByStranger => sign(9),
            Signed::No => {}
        }
        let sha256 = "ab".repeat(32);
        std::fs::write(
            home.data.join("components.json"),
            serde_json::to_vec(&serde_json::json!({
                "external": {(AGENT_HOST): {
                    "install_path": format!("capsules/{AGENT_HOST}"),
                    "platforms": {(crate::setup::detect_platform()): {
                        "cid": AGENT_HOST_CID, "checksum": format!("sha256:{sha256}"),
                        "extract_path": format!("capsules/{AGENT_HOST}")
                    }}
                }},
                "capsules": {(AGENT_HOST): {"cid": AGENT_HOST_CID, "sha256": sha256}},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();
        let dir = home.data.join("capsules").join(AGENT_HOST);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join(&manifest.entrypoint), ENTRYPOINT).unwrap();
        std::fs::write(dir.join(".elastos-cid"), AGENT_HOST_CID).unwrap();
        std::fs::write(dir.join(".elastos-artifact-sha256"), &sha256).unwrap();
        publish_agent_folders(&mut home);
        home
    }

    /// Freeze each fixture folder as a v2 release member. A manifest mutation
    /// in a signature test gets a new release record, so that test reaches the
    /// signature boundary instead of failing the installed-folder check first.
    /// The dependency's record and detached signature name its installed folder.
    pub(crate) fn publish_agent_folders(home: &mut Fixture) {
        publish_agent_folders_with(home, |_| serde_json::json!({}));
    }

    /// The same, with more fields in the release. `more` gets the CID of the
    /// Agent Host's folder.
    fn publish_agent_folders_with(home: &mut Fixture, more: impl Fn(&str) -> serde_json::Value) {
        let publisher = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        let mut external = serde_json::Map::new();
        let mut records = Vec::new();
        for name in [AGENT_HOST, "pinned-dep"] {
            let folder = home.data.join("capsules").join(name);
            if !folder.is_dir() {
                continue;
            }
            let temp = tempfile::tempdir().unwrap();
            let source = temp.path().join("pkg");
            crate::setup::copy_dir_recursive(&folder, &source).unwrap();
            for marker in [
                ".elastos-cid",
                ".elastos-artifact-sha256",
                ".elastos-executable-sha256",
            ] {
                let path = source.join(marker);
                if path.exists() {
                    std::fs::remove_file(path).unwrap();
                }
            }
            // Re-signing the host must leave the dependency's archive receipts stable.
            let archive = crate::setup::tests::pack_tree(&source, "pkg");
            let sha = hex::encode(sha2::Sha256::digest(&archive));
            let cid = crate::setup::catalog_head_cid(&archive).unwrap();
            let info: crate::setup::PlatformInfo = serde_json::from_value(serde_json::json!({
                "install_path":format!("capsules/{name}"), "extract_path":"pkg",
                "release_path":format!("{name}.tar.gz"), "cid":cid,
                "checksum":format!("sha256:{sha}"), "size":archive.len()
            }))
            .unwrap();
            crate::setup::write_platform_cache_metadata(&info, &folder).unwrap();
            let row = crate::capsule_record::AdmittedRow::for_test(name, &info);
            crate::setup::atomic_write_file(
                &crate::release_closure::archive_path(&home.data, &row).unwrap(),
                &archive,
            )
            .unwrap();
            records.push(crate::capsule_record::signed_record_v2(&publisher, serde_json::json!({
                "schema":crate::capsule_record::SCHEMA_V2, "name":name, "platform":"*",
                "capsule_version":null, "sha256":sha, "size":archive.len(), "cid":cid,
                "bundle_cid":crate::stage_cmd::bundle_cid(&folder).unwrap(),
                "release_path":info.release_path, "signer_did":crate::crypto::encode_signing_key_did(&publisher)
            })));
            external.insert(
                name.to_string(),
                serde_json::json!({"platforms":{"*":info}}),
            );
        }
        let components = serde_json::to_vec(
            &serde_json::json!({"profiles":{}, "capsules":{}, "external":external}),
        )
        .unwrap();
        std::fs::write(home.data.join("components.json"), &components).unwrap();
        let host = crate::stage_cmd::bundle_cid(&home.data.join("capsules").join(AGENT_HOST));
        let release = crate::capsule_record::with_record_fields(
            serde_json::json!({"schema":"elastos.release/v1", "version":"0.7.0", "channel":"stable",
            "platforms":{(crate::update::detect_release_platform()):{
                "binary":descriptor(&std::fs::read(home.data.join("runtime")).unwrap()), "components":descriptor(&components)}}}),
            crate::capsule_record::record_release_fields(&publisher, records),
        );
        let release = signed_release(
            crate::capsule_record::with_record_fields(release, more(&host.unwrap())),
            "elastos.release.v1",
        );
        let head = signed_release(
            serde_json::json!({"schema":"elastos.release.head/v1", "version":"0.7.0", "channel":"stable",
            "latest_release_cid":crate::setup::catalog_head_cid(&release).unwrap(),
            "release_sha256":hex::encode(sha2::Sha256::digest(&release))}),
            "elastos.release.head.v1",
        );
        home.publish_exact("0.7.0", head, release);
    }

    fn refusal(data_dir: &Path, agent_host: &str) -> String {
        match verify_agent_host(data_dir, agent_host) {
            Ok(_) => panic!("the agent host was admitted"),
            Err(error) => error
                .downcast_ref::<Refused>()
                .map(|refused| refused.0.clone())
                .unwrap_or_else(|| panic!("not a named refusal: {error:#}")),
        }
    }

    #[test]
    fn an_agent_host_installed_from_the_release_and_signed_by_its_publisher_is_admitted() {
        let home = installed_agent_host(Signed::ByPublisher);
        let host = verify_agent_host(&home.data, AGENT_HOST).unwrap();
        assert_eq!(host.package().name, AGENT_HOST);
        let pins = crate::setup::installed_release_pins(&home.data)
            .unwrap()
            .unwrap();
        assert_eq!(
            host.package().registry_cid,
            pins.resolve(AGENT_HOST, false)
                .unwrap()
                .info()
                .cid
                .as_deref()
                .unwrap()
        );
    }

    #[test]
    fn a_home_with_no_installed_signed_release_admits_no_agent_host() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            refusal(dir.path(), AGENT_HOST),
            "agent host 'agent-host' is not from an installed signed release"
        );
    }

    #[test]
    fn a_package_with_no_components_entry_is_refused() {
        let home = installed_agent_host(Signed::ByPublisher);
        assert!(refusal(&home.data, "other-host")
            .starts_with("agent host 'other-host' is not in the signed release:"));
    }

    #[test]
    fn a_package_no_key_signed_is_refused_even_with_dev_mode_on() {
        let home = installed_agent_host(Signed::No);
        std::fs::write(home.data.join("config.toml"), "dev_mode = true\n").unwrap();
        // The release records this package and its receipts match.
        let dir = home.data.join("capsules").join(AGENT_HOST);
        crate::setup::verify_installed_release_capsule(&home.data, AGENT_HOST, &dir).unwrap();
        assert_eq!(
            refusal(&home.data, AGENT_HOST),
            "agent host 'agent-host' is not signed by the key that signed its installed release"
        );
    }

    /// The release's builders have no key, so the package they pack carries no
    /// signature of its own. The publisher signs for it in the release.
    #[tokio::test]
    async fn a_release_can_sign_that_an_agent_runs_as_exactly_this_folder() {
        const DOMAIN: &str = "elastos.capsule.agent.v1";
        let statement = |key: u8, domain: &str, change: &dyn Fn(&mut serde_json::Value)| {
            let key = elastos_runtime::signature::SigningKey::from_bytes(&[key; 32]);
            let did = crate::crypto::encode_signing_key_did(&key);
            let mut payload = serde_json::json!({
                "schema": "elastos.capsule.agent/v1", "name": AGENT_HOST,
                "bundle_cid": "", "signer_did": did,
            });
            change(&mut payload);
            let bytes = serde_json::to_vec(&payload).unwrap();
            let (signature, signer) = crate::crypto::domain_separated_sign(&key, domain, &bytes);
            serde_json::json!({"payload": payload, "signature": signature, "signer_did": signer})
        };
        let mut home = installed_agent_host(Signed::No);
        #[cfg(not(elastos_unsupported_os_check))]
        let dir = home.data.join("capsules").join(AGENT_HOST);
        publish_agent_folders_with(&mut home, |cid| {
            let right = statement(71, DOMAIN, &|app| app["bundle_cid"] = cid.into());
            // One that is not read takes nothing from the others.
            serde_json::json!({"agent_apps": [{"payload": 7}, right]})
        });
        let host = verify_agent_host(&home.data, AGENT_HOST).unwrap();
        assert_eq!(host.package().name, AGENT_HOST);
        #[cfg(not(elastos_unsupported_os_check))]
        {
            let walked = walk_launch(&dir).unwrap();
            assert_eq!(host.package().bundle_cid, walked.bundle_cid);
            let (_, members) = close_walked_launch(&home.data, walked, &SignatureVerifier::new())
                .await
                .expect("the launch stands on the same statement");
            assert!(!members.is_empty());
        }

        type Change = fn(&mut serde_json::Value, &str);
        let wrong: [(&str, u8, &str, Change); 6] = [
            ("another key", 9, DOMAIN, |app, cid| {
                app["bundle_cid"] = cid.into()
            }),
            (
                "a record's domain",
                71,
                "elastos.capsule.record.v2",
                |app, cid| app["bundle_cid"] = cid.into(),
            ),
            ("another folder", 71, DOMAIN, |app, _| {
                app["bundle_cid"] = AGENT_HOST_CID.into()
            }),
            ("another name", 71, DOMAIN, |app, cid| {
                app["bundle_cid"] = cid.into();
                app["name"] = "agent-hosts".into();
            }),
            ("another schema", 71, DOMAIN, |app, cid| {
                app["bundle_cid"] = cid.into();
                app["schema"] = "elastos.capsule.record/v2".into();
            }),
            ("a field nobody knows", 71, DOMAIN, |app, cid| {
                app["bundle_cid"] = cid.into();
                app["more"] = true.into();
            }),
        ];
        for (what, key, domain, change) in wrong {
            publish_agent_folders_with(&mut home, |cid| {
                let said = statement(key, domain, &|app| change(app, cid));
                serde_json::json!({"agent_apps": [said]})
            });
            assert_eq!(
                refusal(&home.data, AGENT_HOST),
                "agent host 'agent-host' is not signed by the key that signed its installed release",
                "{what}"
            );
            #[cfg(not(elastos_unsupported_os_check))]
            {
                let walked = walk_launch(&dir).unwrap();
                let trust = SignatureVerifier::new();
                let closed = close_walked_launch(&home.data, walked, &trust).await;
                assert!(closed.is_err(), "{what}");
            }
        }
    }

    #[test]
    fn a_package_signed_by_a_key_the_release_does_not_name_is_refused() {
        let home = installed_agent_host(Signed::ByStranger);
        assert_eq!(
            refusal(&home.data, AGENT_HOST),
            "agent host 'agent-host' is not signed by the key that signed its installed release"
        );
    }

    #[test]
    fn a_key_added_to_the_configuration_that_did_not_sign_the_release_is_refused() {
        let home = installed_agent_host(Signed::ByStranger);
        // Key 9 signed the Agent Host. It joins the configured publisher keys;
        // the installed release is still the one key 71 signed.
        let mut sources = crate::sources::load_trusted_sources(&home.data).unwrap();
        let stranger = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
        sources.sources[0]
            .publisher_dids
            .push(crate::crypto::encode_signing_key_did(&stranger));
        crate::sources::save_trusted_sources(&home.data, &sources).unwrap();
        let dir = home.data.join("capsules").join(AGENT_HOST);
        crate::setup::verify_installed_release_capsule(&home.data, AGENT_HOST, &dir).unwrap();
        assert_eq!(
            refusal(&home.data, AGENT_HOST),
            "agent host 'agent-host' is not signed by the key that signed its installed release"
        );
    }

    #[test]
    fn a_package_whose_receipts_differ_from_the_release_is_refused() {
        let home = installed_agent_host(Signed::ByPublisher);
        let dir = home.data.join("capsules").join(AGENT_HOST);
        std::fs::write(dir.join(".elastos-cid"), "bafkreiother").unwrap();
        let reason = refusal(&home.data, AGENT_HOST);
        assert!(
            reason.starts_with(
                "agent host 'agent-host' is not installed as its signed release records:"
            ),
            "{reason}"
        );
    }

    #[test]
    fn only_a_runtime_on_its_own_sign_in_store_is_the_home() {
        let (home, parent) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        require_home_runtime(home.path(), home.path()).unwrap();
        let error = require_home_runtime(home.path(), parent.path()).unwrap_err();
        assert_eq!(error.to_string(), NOT_THE_HOME);
    }

    /// Row 5d at the one refusal every launch entrance shares: an agent's own
    /// principal is refused by name, and no other principal is touched.
    #[test]
    fn an_agents_principal_reaches_only_a_launch_that_admitted_it() {
        let agent = "agent:v2:0123456789abcdef0123456789abcdef";
        let refusal = |id: Option<&str>| {
            refuse_unadmitted_agent_principal(id)
                .err()
                .map(|err| err.to_string())
        };
        let expected = "a stored agent's principal reaches only a launch that admitted it: \
                        agent:v2:0123456789abcdef0123456789abcdef";
        if crate::agents::build_allows() {
            assert_eq!(refusal(Some(agent)).unwrap(), expected);
        } else {
            assert_eq!(
                refusal(Some(agent)),
                None,
                "a build without the feature refuses no principal"
            );
        }
        assert_eq!(refusal(Some("person:local:a5-owner")), None);
        assert_eq!(refusal(None), None);
    }

    use std::str::FromStr;

    fn directory_snapshot(root: &std::path::Path) -> Vec<String> {
        let mut found = Vec::new();
        fn walk(root: &std::path::Path, dir: &std::path::Path, found: &mut Vec<String>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap())
                .collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let path = entry.path();
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                if path.is_dir() {
                    found.push(format!("{rel}/"));
                    walk(root, &path, found);
                } else {
                    let bytes = std::fs::read(&path).unwrap();
                    found.push(format!(
                        "{rel}:{}",
                        hex::encode(sha2::Sha256::digest(&bytes))
                    ));
                }
            }
        }
        walk(root, root, &mut found);
        found
    }

    /// An Agent Host whose manifest pins `pinned-dep`, signed by the release
    /// key. `dep_signer` signs the dependency bundle.
    fn host_pinning(dep_signer: u8) -> (Fixture, String) {
        let mut home = installed_agent_host(Signed::ByPublisher);
        let folder = home.data.join("capsules/pinned-dep");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("payload.bin"), b"pinned").unwrap();
        std::fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "pinned-dep",
                "version": "0.1.0",
                "role": "content",
                "type": "data",
                "projections": ["content"],
                "entrypoint": "payload.bin"
            }))
            .unwrap(),
        )
        .unwrap();
        // Write the release receipts before signing the dependency and pinning
        // its installed CID in the host manifest.
        publish_agent_folders(&mut home);
        let trust = SignatureVerifier::new();
        let walked = crate::bundle_admission::verify_bundle_closure(
            &folder,
            &trust,
            BUNDLE_WALK_BUDGET,
            None,
            crate::bundle_admission::RequirementRelease::UnpinnedRefused,
        )
        .unwrap();
        let cid = walked.bundle.cid().to_string();
        let parsed = elastos_bundle_identity::LabCid::from_str(&cid).unwrap();
        crate::setup::copy_dir_recursive(
            &folder,
            &crate::bundle_admission::bundle_slot(&home.data, &parsed),
        )
        .unwrap();
        let key = crate::bundle_admission::tests::key(dep_signer);
        std::fs::write(
            crate::bundle_admission::bundle_signature_path(&home.data, &parsed),
            crate::bundle_admission::tests::signed(&cid, &key),
        )
        .unwrap();
        let dir = home.data.join("capsules").join(AGENT_HOST);
        let mut manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(dir.join("capsule.json")).unwrap()).unwrap();
        manifest.signature = None;
        manifest.requires.push(elastos_common::CapsuleRequirement {
            name: "pinned-dep".to_string(),
            kind: elastos_common::RequirementKind::Capsule,
            cid: None,
        });
        let release_key = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        let mut value = serde_json::to_value(&manifest).unwrap();
        value["requires"][0]["cid"] = serde_json::json!(cid);
        let json = serde_json::to_string(&value).unwrap();
        let manifest_hash = sha2::Sha256::digest(json.as_bytes());
        let content_hash = hash_content(ENTRYPOINT);
        let mut message = Vec::with_capacity(manifest_hash.len() + content_hash.len());
        message.extend_from_slice(&manifest_hash);
        message.extend_from_slice(&content_hash);
        let signature = ed25519_dalek::Signer::sign(&release_key, &message);
        value["signature"] = serde_json::json!(base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            signature.to_bytes(),
        ));
        let bytes = serde_json::to_vec(&value).unwrap();
        assert_eq!(super::signing_json(&bytes).unwrap(), json);
        std::fs::write(dir.join("capsule.json"), bytes).unwrap();
        let stranger = crate::bundle_admission::tests::key(9);
        let config = format!(
            "trusted_keys = [\"{}\"]\n",
            hex::encode(stranger.verifying_key().to_bytes())
        );
        std::fs::write(home.data.join("config.toml"), &config).unwrap();
        publish_agent_folders(&mut home);
        assert_eq!(crate::stage_cmd::bundle_cid(&folder).unwrap(), cid);
        (home, config)
    }

    #[cfg(not(elastos_unsupported_os_check))]
    #[tokio::test]
    async fn a_copied_agent_host_is_outside_the_signed_release() -> anyhow::Result<()> {
        let trust = SignatureVerifier::new();
        let home = installed_agent_host(Signed::ByPublisher);
        let installed = home.data.join("capsules").join(AGENT_HOST);
        let copy = home.data.join("copy");
        crate::setup::copy_dir_recursive(&installed, &copy)?;
        let (original, _) =
            close_walked_launch(&home.data, walk_launch(&installed)?, &trust).await?;
        let walked = walk_launch(&copy)?;
        assert_eq!(walked.bundle_cid, original.bundle_cid);
        let error = close_walked_launch(&home.data, walked, &trust)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(NOT_THE_STORED_HOST), "{error}");
        Ok(())
    }

    /// The release lists only another capsule, so this host is not its member.
    /// Before CORE-1 the walk passed here and only the stored host's name and
    /// bytes were compared later.
    #[cfg(not(elastos_unsupported_os_check))]
    #[tokio::test]
    async fn a_release_that_lists_another_capsule_refuses_the_walked_host() -> anyhow::Result<()> {
        let home = installed_agent_host(Signed::ByPublisher);
        let installed = home.data.join("capsules").join(AGENT_HOST);
        let other = home.data.join("other-host");
        crate::setup::copy_dir_recursive(&installed, &other)?;
        let manifest_path = other.join("capsule.json");
        let mut manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(&manifest_path)?)?;
        manifest.name = "route-capsule".to_string();
        std::fs::write(&manifest_path, serde_json::to_vec(&manifest)?)?;
        let walked = walk_launch(&other)?;
        assert_eq!(walked.manifest.name, "route-capsule");
        let error = close_walked_launch(&home.data, walked, &SignatureVerifier::new())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "bundle_not_release_row: route-capsule");
        Ok(())
    }

    #[tokio::test]
    async fn an_agent_host_with_a_pinned_dependency_uses_the_release_trust() {
        let (home, config) = host_pinning(71);
        let before = directory_snapshot(&home.data);
        let host = verify_agent_host(&home.data, AGENT_HOST).unwrap();
        assert_eq!(host.package().name, AGENT_HOST);
        let walked = walk_launch(host.directory()).unwrap();
        assert!(!walked.manifest.requires.is_empty());
        #[cfg(all(unix, not(elastos_unsupported_os_check)))]
        close_walked_launch(&home.data, walked, &SignatureVerifier::new())
            .await
            .unwrap();
        assert_eq!(directory_snapshot(&home.data), before);
        assert_eq!(
            std::fs::read(home.data.join("config.toml")).unwrap(),
            config.as_bytes()
        );
    }

    #[test]
    fn a_cid_written_after_the_signature_is_refused() {
        let (mut home, _) = host_pinning(71);
        let path = home
            .data
            .join("capsules")
            .join(AGENT_HOST)
            .join("capsule.json");
        let existing: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let cid = existing["requires"][0]["cid"].as_str().unwrap().to_string();
        let mut manifest =
            crate::bundle_admission::ordinary_manifest(&std::fs::read(&path).unwrap()).unwrap();
        manifest.signature = None;
        elastos_runtime::signature::sign_capsule(
            &elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]),
            &mut manifest,
            &hash_content(ENTRYPOINT),
        )
        .unwrap();
        let mut value = serde_json::to_value(&manifest).unwrap();
        value["requires"][0]["cid"] = serde_json::json!(cid);
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        publish_agent_folders(&mut home);
        let reason = refusal(&home.data, AGENT_HOST);
        assert!(reason.contains("not signed by the key"), "{reason}");
    }

    #[test]
    fn an_agent_host_pin_signed_only_by_a_config_key_is_refused() {
        let (home, config) = host_pinning(9);
        let before = directory_snapshot(&home.data);
        let reason = refusal(&home.data, AGENT_HOST);
        assert!(reason.contains("pinned-dep"), "{reason}");
        assert!(reason.contains("bundle_signature_not_accepted"), "{reason}");
        assert_eq!(directory_snapshot(&home.data), before);
        assert_eq!(
            std::fs::read(home.data.join("config.toml")).unwrap(),
            config.as_bytes()
        );
    }

    impl AdmissionContext {
        fn pinned_for_test(
            bundle_cid: String,
            manifest: CapsuleManifest,
            entrypoint: Vec<u8>,
            manifest_bytes: Vec<u8>,
        ) -> Self {
            let test_key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
            Self {
                members: Vec::new(),
                actor: "agent".to_string(),
                actor_did: crate::crypto::encode_signing_key_did(&test_key),
                signer: None,
                bundle_cid,
                manifest_bytes,
                manifest,
                entrypoint,
                files: Vec::new(),
                model_token_ceiling: 0,
            }
        }
    }

    #[tokio::test]
    async fn a_pinned_agent_host_starts() {
        let (mut home, _) = host_pinning(71);
        let dir = home.data.join("capsules").join(AGENT_HOST);
        let wasm = crate::runtime::tests::quiet_component();
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&crate::runtime::tests::component_manifest_json(AGENT_HOST))
                .unwrap();
        manifest.requires.push(elastos_common::CapsuleRequirement {
            name: "pinned-dep".to_string(),
            kind: elastos_common::RequirementKind::Capsule,
            cid: None,
        });
        let existing: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("capsule.json")).unwrap()).unwrap();
        let cid = existing["requires"][0]["cid"].as_str().unwrap().to_string();
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        let mut value = serde_json::to_value(&manifest).unwrap();
        value["requires"][0]["cid"] = serde_json::json!(cid);
        let json = serde_json::to_string(&value).unwrap();
        let manifest_hash = sha2::Sha256::digest(json.as_bytes());
        let content_hash = hash_content(&wasm);
        let mut message = Vec::with_capacity(manifest_hash.len() + content_hash.len());
        message.extend_from_slice(&manifest_hash);
        message.extend_from_slice(&content_hash);
        let signature = ed25519_dalek::Signer::sign(&key, &message);
        value["signature"] = serde_json::json!(base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            signature.to_bytes(),
        ));
        std::fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("app.component.wasm"), &wasm).unwrap();
        publish_agent_folders(&mut home);
        let walked = walk_launch(&dir).unwrap();
        #[cfg(all(unix, not(elastos_unsupported_os_check)))]
        let (walked, _) = close_walked_launch(&home.data, walked, &SignatureVerifier::new())
            .await
            .unwrap();
        assert!(
            crate::runtime::component_folder_requires_refusal(true, &walked.manifest).is_none()
        );
        let runtime = crate::runtime::Runtime::with_providers_and_component(
            std::sync::Arc::new(
                elastos_storage::providers::LocalFSProvider::new(home.data.clone())
                    .await
                    .unwrap(),
            ),
            Vec::new(),
            Some(std::sync::Arc::new(
                elastos_compute::providers::ComponentProvider::new(),
            )),
        );
        runtime
            .configure_capsule_admission(&home.data, &[], false)
            .await
            .unwrap();
        let admission = AdmissionContext::pinned_for_test(
            walked.bundle_cid,
            walked.manifest,
            walked.entrypoint,
            walked.manifest_bytes,
        );
        let (handle, _) = runtime
            .run_local_admitted(&dir, Vec::new(), admission)
            .await
            .expect("a pinned agent host starts");
        assert_eq!(handle.manifest.name, AGENT_HOST);
    }

    fn signed_release(payload: serde_json::Value, domain: &str) -> Vec<u8> {
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            &key,
            domain,
            &serde_json::to_vec(&payload).unwrap(),
        );
        serde_json::to_vec(&serde_json::json!({
            "payload": payload,
            "signature": signature,
            "signer_did": signer_did
        }))
        .unwrap()
    }

    fn descriptor(bytes: &[u8]) -> serde_json::Value {
        serde_json::json!({
            "cid": crate::setup::catalog_head_cid(bytes).unwrap(),
            "sha256": hex::encode(sha2::Sha256::digest(bytes)),
            "size": bytes.len()
        })
    }

    /// An installed release whose signed capsule records name the Agent Host.
    fn pinned_agent_home() -> crate::installed_release::tests::Fixture {
        let mut home = crate::installed_release::tests::Fixture::new();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1/capsule.json");
        let mut manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
        manifest.name = AGENT_HOST.to_string();
        manifest.agent = Some(elastos_common::AgentDeclaration {
            kind: elastos_common::AgentKind::Agent,
        });
        manifest.requires.clear();
        manifest.signature = None;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        elastos_runtime::signature::sign_capsule(&key, &mut manifest, &hash_content(ENTRYPOINT))
            .unwrap();
        let entrypoint = format!("pkg/{}", manifest.entrypoint);
        let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut archive = tar::Builder::new(encoder);
        for (name, bytes) in [
            ("pkg/capsule.json", manifest_bytes.as_slice()),
            (entrypoint.as_str(), ENTRYPOINT),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            archive.append_data(&mut header, name, bytes).unwrap();
        }
        let archive = archive.into_inner().unwrap().finish().unwrap();
        let sha = hex::encode(sha2::Sha256::digest(&archive));
        let cid = crate::setup::catalog_head_cid(&archive).unwrap();
        let platform = crate::setup::detect_platform();
        let components = serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.components/v1",
            "external": { (AGENT_HOST): { "platforms": { (platform.clone()): {
                "release_path": format!("{AGENT_HOST}-capsule.tar.gz"),
                "install_path": format!("capsules/{AGENT_HOST}"),
                "extract_path": "pkg",
                "cid": cid,
                "checksum": format!("sha256:{sha}"),
                "size": archive.len()
            }}}},
            "capsules": {},
            "profiles": {}
        }))
        .unwrap();
        std::fs::write(home.data.join("components.json"), &components).unwrap();
        let did = crate::crypto::encode_signing_key_did(&key);
        let record = crate::capsule_record::CapsuleRecord {
            schema: crate::capsule_record::SCHEMA_V2.to_string(),
            name: AGENT_HOST.to_string(),
            platform,
            capsule_version: None,
            sha256: sha.clone(),
            size: archive.len() as u64,
            cid: cid.clone(),
            bundle_cid: {
                let temp = tempfile::tempdir().unwrap();
                tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()))
                    .unpack(temp.path())
                    .unwrap();
                crate::setup::write_platform_cache_metadata(&serde_json::from_value(serde_json::json!({"extract_path": "pkg", "cid": cid, "checksum": format!("sha256:{}", sha)})).unwrap(), &temp.path().join("pkg")).unwrap();
                crate::stage_cmd::bundle_cid(&temp.path().join("pkg")).unwrap()
            },
            release_path: format!("{AGENT_HOST}-capsule.tar.gz"),
            signer_did: did,
        };
        let binary = std::fs::read(home.data.join("runtime")).unwrap();
        let release = signed_release(
            crate::capsule_record::with_record_fields(
                serde_json::json!({
                    "schema": "elastos.release/v1",
                    "version": "0.7.0",
                    "channel": "stable",
                    "platforms": { (crate::update::detect_release_platform()): {
                        "binary": descriptor(&binary),
                        "components": descriptor(&components)
                    }}
                }),
                crate::capsule_record::record_release_fields(
                    &key,
                    vec![crate::capsule_record::signed_record_v2(
                        &key,
                        serde_json::to_value(&record).unwrap(),
                    )],
                ),
            ),
            "elastos.release.v1",
        );
        let head = signed_release(
            serde_json::json!({
                "schema": "elastos.release.head/v1",
                "version": "0.7.0",
                "channel": "stable",
                "latest_release_cid": crate::setup::catalog_head_cid(&release).unwrap(),
                "release_sha256": hex::encode(sha2::Sha256::digest(&release))
            }),
            "elastos.release.head.v1",
        );
        home.publish_exact("0.7.0", head, release);
        let pins = crate::setup::installed_release_pins(&home.data)
            .unwrap()
            .unwrap();
        let row = pins.resolve(AGENT_HOST, false).unwrap();
        let dest = home.data.join(row.info().install_path.as_ref().unwrap());
        let (_temp, folder) = crate::release_closure::unpack(&archive, &row).unwrap();
        crate::setup::atomic_copy_dir(&folder, &dest).unwrap();
        crate::setup::write_platform_cache_metadata(row.info(), &dest).unwrap();
        crate::setup::atomic_write_file(
            &crate::release_closure::archive_path(&home.data, &row).unwrap(),
            &archive,
        )
        .unwrap();
        home
    }

    #[test]
    fn a_release_pin_admits_the_agent_host() {
        let home = pinned_agent_home();
        let host = verify_agent_host(&home.data, AGENT_HOST).unwrap();
        assert_eq!(host.package().name, AGENT_HOST);
        assert_eq!(
            host.package().registry_cid,
            crate::setup::installed_release_pins(&home.data)
                .unwrap()
                .unwrap()
                .resolve(AGENT_HOST, false)
                .unwrap()
                .info()
                .cid
                .clone()
                .unwrap()
        );
    }

    #[test]
    fn a_wrong_release_pin_is_refused_by_name() {
        let home = pinned_agent_home();
        let reason = refusal(&home.data, "other-host");
        assert!(
            reason.starts_with("agent host 'other-host' is not in the signed release:"),
            "{reason}"
        );
    }
}
