//! A shelf and the goods on it, read from disk and checked.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ed25519_dalek::Signature;
use elastos_bundle_identity::{checked_bundle, CheckedBundle};
use elastos_common::CapsuleManifest;
use elastos_module_record as record;
use serde::{Deserialize, Serialize};
use wasmparser::component_types::ComponentEntityType;

use crate::tape::{self, Line};

/// What `<good>/bundle.sig.json` signs, and how it says so.
const SIGNATURE_DOMAIN: &str = "elastos.capsule.bundle.v1";
const SIGNATURE_SCHEMA: &str = "elastos.capsule.bundle-signature/v1";
/// Where an app keeps the parts it brings along.
const PARTS: &str = "modules/";

/// `shelf.json`: what was frozen, and with which version.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    pub schema: String,
    pub made_with: String,
    /// Each interface package, by the SHA-256 of its file.
    pub interfaces: BTreeMap<String, String>,
    /// The packages that are frozen too, though no good on this shelf uses them
    /// yet. Apps of other people name them.
    #[serde(default)]
    pub promised: BTreeMap<String, String>,
    /// The least that each limit may be. It may be more.
    pub limits: BTreeMap<String, u64>,
    pub goods: BTreeMap<String, Entry>,
}

/// What an app writes to another app with, and what it reads files of other
/// places with: frozen before a good on the shelf uses them.
pub const PROMISED: [&str; 2] = ["elastos:carrier@0.1", "elastos:webspace@0.1"];

pub const INDEX_SCHEMA: &str = "elastos.lasting.shelf/v1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub title: String,
    pub cid: String,
    pub signer_did: String,
    pub tape_sha256: String,
    /// The functions of the interfaces that this app calls.
    pub calls: BTreeSet<String>,
}

impl Index {
    pub fn read(shelf: &Path) -> Result<Self, String> {
        let file = shelf.join("shelf.json");
        let bytes = std::fs::read(&file).map_err(|error| format!("{}: {error}", file.display()))?;
        let index: Self = serde_json::from_slice(&bytes)
            .map_err(|error| format!("{}: {error}", file.display()))?;
        match index.schema == INDEX_SCHEMA {
            true => Ok(index),
            false => Err(format!("{} is no shelf of this kind", file.display())),
        }
    }
}

/// One app as its maker signed it.
pub struct Good {
    pub folder: PathBuf,
    pub bundle: CheckedBundle,
    pub manifest: CapsuleManifest,
    pub signer_did: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignatureFile {
    schema: String,
    cid: String,
    signer_did: String,
    signature: String,
}

/// The maker whose signature over these files holds.
fn signer(bundle: &CheckedBundle, file: &Path) -> Result<String, String> {
    let bytes = std::fs::read(file).map_err(|error| error.to_string())?;
    let signed: SignatureFile = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if signed.schema != SIGNATURE_SCHEMA {
        return Err("it is no signature of a bundle".into());
    }
    let cid = bundle.cid().to_string();
    if signed.cid != cid {
        return Err(format!(
            "it signs {}, and these files are {cid}",
            signed.cid
        ));
    }
    let key = record::decode_canonical_ed25519_did_key(&signed.signer_did)
        .map_err(|error| error.to_string())?;
    let bytes = hex::decode(&signed.signature).map_err(|error| error.to_string())?;
    let signature = Signature::from_slice(&bytes).map_err(|error| error.to_string())?;
    let digest = record::domain_separated_digest(SIGNATURE_DOMAIN, cid.as_bytes());
    key.verify_strict(&digest, &signature)
        .map_err(|_| "the signature does not hold")?;
    Ok(signed.signer_did)
}

impl Good {
    /// Reads `<folder>/bundle` and `<folder>/bundle.sig.json`. An app whose
    /// files or signature changed is refused.
    pub fn open(folder: &Path) -> Result<Self, String> {
        let named = |error: String| format!("{}: {error}", folder.display());
        let bundle = checked_bundle(&folder.join("bundle"))
            .map_err(|error| named(format!("the app's files: {error}")))?;
        let signer_did = signer(&bundle, &folder.join("bundle.sig.json"))
            .map_err(|error| named(format!("the maker's signature: {error}")))?;
        let manifest = bundle.entry("capsule.json").unwrap_or_default();
        let manifest: CapsuleManifest = serde_json::from_slice(manifest)
            .map_err(|error| named(format!("this version cannot read its manifest: {error}")))?;
        manifest
            .validate()
            .map_err(|error| named(format!("this version refuses its manifest: {error}")))?;
        if !manifest.uses_bounded_bus() {
            return Err(named("it is no app of the interfaces of 3.0".into()));
        }
        let good = Self {
            folder: folder.to_path_buf(),
            bundle,
            manifest,
            signer_did,
        };
        good.program().map_err(named)?;
        Ok(good)
    }

    pub fn program(&self) -> Result<&[u8], String> {
        self.bundle
            .entry(&self.manifest.entrypoint)
            .ok_or_else(|| format!("it has no {}", self.manifest.entrypoint))
    }

    /// The programs an app brings along, by name.
    pub fn parts(&self) -> Vec<(&str, &[u8])> {
        let entries = self.bundle.entries().iter();
        let part = |entry: &'_ elastos_bundle_identity::BundleEntry| {
            entry.path.starts_with(PARTS) && entry.path.ends_with(".wasm")
        };
        entries
            .filter(|entry| part(entry))
            .map(|entry| {
                let name = &entry.path[PARTS.len()..entry.path.len() - ".wasm".len()];
                (name, entry.content.as_slice())
            })
            .collect()
    }

    pub fn tape_file(&self) -> PathBuf {
        self.folder.join("tape.jsonl")
    }

    pub fn tape(&self) -> Result<Vec<Line>, String> {
        tape::read(&self.tape_file())
    }

    /// The interface packages this app was built against, each with the SHA-256
    /// it names.
    pub fn names(&self) -> BTreeMap<String, String> {
        self.manifest.wit_interfaces.clone()
    }

    /// Every function that the program asks of Home, such as
    /// `elastos:ui/ui@0.2.0#present`. It is read from the program itself.
    pub fn calls(&self) -> Result<BTreeSet<String>, String> {
        let program = self.program()?;
        let types = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
            .validate_all(program)
            .map_err(|error| error.to_string())?;
        let mut names = Vec::new();
        for payload in wasmparser::Parser::new(0).parse_all(program) {
            use wasmparser::Payload;
            match payload.map_err(|error| error.to_string())? {
                Payload::ComponentImportSection(section) => {
                    for import in section.into_iter_with_offsets() {
                        let (_, import) = import.map_err(|error| error.to_string())?;
                        names.push(import.name.name.to_string());
                    }
                }
                // What follows is inside a program that this one contains.
                Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => break,
                _ => {}
            }
        }
        let mut calls = BTreeSet::new();
        for name in names {
            let item = types.as_ref().component_item_for_import(&name);
            let Some(ComponentEntityType::Instance(id)) = item.map(|item| item.ty) else {
                return Err(format!("it asks for {name}, which is no interface"));
            };
            for (function, item) in &types.as_ref()[id].exports {
                if matches!(item.ty, ComponentEntityType::Func(_)) {
                    calls.insert(format!("{name}#{function}"));
                }
            }
        }
        Ok(calls)
    }
}
