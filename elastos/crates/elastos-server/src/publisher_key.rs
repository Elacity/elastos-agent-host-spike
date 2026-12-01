//! The person's publisher key, and the signature it makes over a bundle's name.
//!
//! `elastos keys publisher` opens `<data dir>/publisher/signing.key`. That
//! file is the Ed25519 secret the person signs bundles with. It stays in
//! their ElastOS data folder: the folder is mode 0700, the file is mode
//! 0600, and the command prints the path, the DID, and a fingerprint. It
//! does not print the secret and it does not take a path of its own.
//!
//! `elastos sign-bundle` signs that key over the bundle's CID text and writes
//! the four-field signature file the existing check already accepts.

use std::path::{Component, Path, PathBuf};

use ed25519_dalek::SigningKey;
use sha2::{Digest, Sha256};

use crate::bundle_admission::{BundleRefusal, BUNDLE_SIGNATURE_DOMAIN, BUNDLE_SIGNATURE_SCHEMA};
use crate::crypto::{domain_separated_sign, encode_signing_key_did};
use crate::shares::load_or_create_share_key_at;
use crate::stage_cmd::bundle_cid;

/// What `elastos keys publisher` tells the person.
pub const PUBLISHER_KEY_LINE: &str = "Your publisher key stays in your ElastOS folder.";

/// What `elastos sign-bundle` tells the person.
pub const SIGN_BUNDLE_LINE: &str = "Sign the bundle's name, not its files.";

/// First bytes of the public-key digest that the fingerprint shows.
const FINGERPRINT_BYTES: usize = 8;

/// The publisher key opened from one ElastOS data folder.
pub struct PublisherKey {
    signing_key: SigningKey,
    path: PathBuf,
    did: String,
    fingerprint: String,
}

impl std::fmt::Debug for PublisherKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PublisherKey")
            .field("path", &self.path)
            .field("did", &self.did)
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

impl PublisherKey {
    /// The secret. Callers that sign with it do not print it.
    pub fn signing_key(&self) -> &SigningKey {
        &self.signing_key
    }

    /// Where the secret is stored.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `did:key` of the public half.
    pub fn did(&self) -> &str {
        &self.did
    }

    /// The fingerprint printed for this key.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

/// `<data_dir>/publisher/signing.key`.
pub fn publisher_key_path(data_dir: &Path) -> PathBuf {
    data_dir.join("publisher").join("signing.key")
}

/// Lower-case hex of the first eight bytes of SHA-256 over the Ed25519
/// public key, in groups of four. The same key always prints the same text.
pub fn fingerprint(verifying_key: &ed25519_dalek::VerifyingKey) -> String {
    let digest = Sha256::digest(verifying_key.as_bytes());
    let hex = hex::encode(&digest[..FINGERPRINT_BYTES]);
    let mut grouped = String::with_capacity(hex.len() + hex.len() / 4);
    for (index, byte) in hex.bytes().enumerate() {
        if index > 0 && index.is_multiple_of(4) {
            grouped.push('-');
        }
        grouped.push(char::from(byte));
    }
    grouped
}

/// Open the publisher key, creating it the first time.
///
/// The secret is written only by [`load_or_create_share_key_at`], at
/// [`publisher_key_path`]. A link at that path, or at the `publisher`
/// folder, is refused before any byte is written through it.
pub fn open_publisher_key(data_dir: &Path) -> anyhow::Result<PublisherKey> {
    let path = publisher_key_path(data_dir);
    let directory = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("the publisher key path has no folder"))?;
    std::fs::create_dir_all(directory)?;
    refuse_link(directory)?;
    refuse_link(&path)?;
    set_mode(directory, 0o700)?;
    let signing_key = load_or_create_share_key_at(&path)?;
    set_mode(&path, 0o600)?;
    let did = encode_signing_key_did(&signing_key);
    let fingerprint = fingerprint(&signing_key.verifying_key());
    Ok(PublisherKey {
        signing_key,
        path,
        did,
        fingerprint,
    })
}

/// The lines `elastos keys publisher` prints. The secret is not among them.
pub fn publisher_key_text(data_dir: &Path) -> anyhow::Result<String> {
    let key = open_publisher_key(data_dir)?;
    Ok(format!(
        "publisher key: {}\nDID: {}\nfingerprint: {}\n{}\n",
        key.path.display(),
        key.did,
        key.fingerprint,
        PUBLISHER_KEY_LINE,
    ))
}

/// Print [`publisher_key_text`] for the person.
pub fn print_publisher_key(data_dir: &Path) -> anyhow::Result<()> {
    let text = publisher_key_text(data_dir)?;
    print!("{text}");
    Ok(())
}

fn refuse_link(path: &Path) -> anyhow::Result<()> {
    if let Ok(metadata) = std::fs::symlink_metadata(path) {
        if metadata.file_type().is_symlink() {
            anyhow::bail!("the publisher key stays in the ElastOS folder");
        }
    }
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

/// A signature written for one bundle.
#[derive(Debug)]
pub struct SignedBundle {
    pub cid: String,
    pub signer_did: String,
    pub fingerprint: String,
    pub signature_file: PathBuf,
}

/// Why `sign_bundle` wrote nothing.
#[derive(Debug)]
pub enum SignBundleError {
    /// `--out` is inside the bundle, so the file would change the CID.
    SignatureInsideBundle,
    /// The walk of the bundle folder refused it.
    Walk(BundleRefusal),
    /// The publisher key could not be opened.
    Key(anyhow::Error),
    /// The signature file could not be written.
    Io(std::io::Error),
}

impl std::fmt::Display for SignBundleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SignatureInsideBundle => {
                write!(
                    formatter,
                    "the signature file would sit inside the bundle and change its name"
                )
            }
            Self::Walk(error) => write!(formatter, "{error}"),
            Self::Key(error) => write!(formatter, "{error}"),
            Self::Io(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for SignBundleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Walk(error) => Some(error),
            Self::Key(error) => Some(error.as_ref()),
            Self::Io(error) => Some(error),
            Self::SignatureInsideBundle => None,
        }
    }
}

#[derive(serde::Serialize)]
struct SignatureFile {
    schema: &'static str,
    cid: String,
    signer_did: String,
    signature: String,
}

#[derive(serde::Serialize)]
struct SignReport<'a> {
    cid: &'a str,
    signer_did: &'a str,
    fingerprint: &'a str,
    signature_file: &'a str,
}

/// Sign the CID of `folder` with the publisher key in `data_dir`.
///
/// The signed bytes are the CID text. The file is the schema
/// [`check_bundle_signature`](crate::bundle_admission::check_bundle_signature)
/// already reads. `out` inside `folder` is refused before the walk, because
/// that file would become part of the CID.
pub fn sign_bundle(
    data_dir: &Path,
    folder: &Path,
    out: Option<&Path>,
) -> Result<SignedBundle, SignBundleError> {
    let signature_file = match out {
        Some(path) => path.to_path_buf(),
        None => default_signature_path(folder)?,
    };
    if signature_inside_bundle(folder, &signature_file) {
        return Err(SignBundleError::SignatureInsideBundle);
    }
    let cid = bundle_cid(folder).map_err(SignBundleError::Walk)?;
    let key = open_publisher_key(data_dir).map_err(SignBundleError::Key)?;
    let (signature, signer_did) =
        domain_separated_sign(key.signing_key(), BUNDLE_SIGNATURE_DOMAIN, cid.as_bytes());
    let bytes = serde_json::to_vec(&SignatureFile {
        schema: BUNDLE_SIGNATURE_SCHEMA,
        cid: cid.clone(),
        signer_did: signer_did.clone(),
        signature,
    })
    .map_err(|error| {
        SignBundleError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    })?;
    if let Some(parent) = signature_file.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(SignBundleError::Io)?;
        }
    }
    std::fs::write(&signature_file, bytes).map_err(SignBundleError::Io)?;
    set_mode(&signature_file, 0o644).map_err(SignBundleError::Io)?;
    Ok(SignedBundle {
        cid,
        signer_did,
        fingerprint: key.fingerprint().to_string(),
        signature_file,
    })
}

/// The JSON object `elastos sign-bundle` prints.
pub fn sign_bundle_json(signed: &SignedBundle) -> anyhow::Result<String> {
    let signature_file = signed.signature_file.display().to_string();
    Ok(serde_json::to_string(&SignReport {
        cid: &signed.cid,
        signer_did: &signed.signer_did,
        fingerprint: &signed.fingerprint,
        signature_file: &signature_file,
    })?)
}

fn default_signature_path(folder: &Path) -> Result<PathBuf, SignBundleError> {
    let folder = normalized(folder)?;
    let name = folder.file_name().ok_or_else(|| {
        SignBundleError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the bundle folder has no name, so pass --out",
        ))
    })?;
    let parent = folder
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            SignBundleError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the bundle folder has no parent, so pass --out",
            ))
        })?;
    let mut file_name = name.to_os_string();
    file_name.push(".sig.json");
    Ok(parent.join(file_name))
}

fn signature_inside_bundle(folder: &Path, signature: &Path) -> bool {
    if link_target_inside(folder, signature) {
        return true;
    }
    lexical_inside(folder, signature)
}

fn link_target_inside(folder: &Path, signature: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(signature) else {
        return false;
    };
    if !metadata.file_type().is_symlink() {
        return false;
    }
    let Ok(target) = std::fs::read_link(signature) else {
        return true;
    };
    let target = if target.is_absolute() {
        target
    } else {
        signature.parent().unwrap_or(Path::new(".")).join(target)
    };
    lexical_inside(folder, &target)
}

fn lexical_inside(folder: &Path, signature: &Path) -> bool {
    match (normalized(folder), normalized(signature)) {
        (Ok(folder), Ok(signature)) => signature.starts_with(&folder),
        _ => true,
    }
}

fn normalized(path: &Path) -> Result<PathBuf, SignBundleError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(SignBundleError::Io)?
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

#[cfg(all(test, unix))]
mod tests {
    use std::collections::BTreeSet;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use super::*;

    struct RemoveNewFiles {
        cwd: PathBuf,
        before: BTreeSet<PathBuf>,
    }

    impl Drop for RemoveNewFiles {
        fn drop(&mut self) {
            let Ok(entries) = std::fs::read_dir(&self.cwd) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !self.before.contains(&path) && path.is_file() {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }

    fn direct_entries(dir: &Path) -> BTreeSet<PathBuf> {
        let mut found = BTreeSet::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return found;
        };
        for entry in entries.flatten() {
            found.insert(entry.path());
        }
        found
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn production_source() -> &'static str {
        let source = include_str!("publisher_key.rs");
        let end = source.find("\n#[cfg(all(test, unix))]\nmod tests").unwrap();
        &source[..end]
    }

    fn function_source(name: &str) -> String {
        let source = production_source();
        let marker = format!("fn {name}(");
        let start = source
            .find(&marker)
            .unwrap_or_else(|| panic!("missing {name}"));
        let rest = &source[start..];
        let mut end = rest.len();
        for needle in ["\nfn ", "\npub fn ", "\npub(crate) fn "] {
            if let Some(found) = rest[marker.len()..].find(needle) {
                end = end.min(marker.len() + found);
            }
        }
        rest[..end].to_string()
    }

    #[test]
    fn publisher_key_leaves_no_file_in_the_project() {
        let cwd = std::env::current_dir().unwrap();
        let before = direct_entries(&cwd);
        let _cleanup = RemoveNewFiles {
            cwd: cwd.clone(),
            before: before.clone(),
        };
        let project = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();

        let text = publisher_key_text(data.path()).unwrap();
        let after = direct_entries(&cwd);
        let created: Vec<_> = after.difference(&before).collect();
        assert!(
            created.is_empty(),
            "the publisher key was written into the current folder: {created:?}"
        );
        assert!(
            project.path().read_dir().unwrap().next().is_none(),
            "the publisher key was written into the project folder"
        );

        let path = publisher_key_path(data.path());
        assert_eq!(path, data.path().join("publisher").join("signing.key"));
        assert!(text.contains(&format!("publisher key: {}", path.display())));
        assert!(text.contains(&format!("\n{PUBLISHER_KEY_LINE}\n")));
        assert!(text.contains("DID: did:key:z"));
        let key = open_publisher_key(data.path()).unwrap();
        let secret = hex::encode(key.signing_key().to_bytes());
        assert!(!text.contains(&secret), "the publisher key was printed");
        assert!(
            !format!("{key:?}").contains(&secret),
            "the publisher key was printed"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), secret);
        assert_eq!(secret.len(), 64);
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(mode_of(path.parent().unwrap()), 0o700);
        assert_eq!(
            key.fingerprint(),
            fingerprint(&key.signing_key().verifying_key())
        );
        assert!(text.contains(&format!("fingerprint: {}", key.fingerprint())));
        let groups: Vec<_> = key.fingerprint().split('-').collect();
        assert_eq!(groups.len(), 4);
        assert!(groups.iter().all(|group| {
            group.len() == 4
                && group
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        }));

        let stored = std::fs::read(&path).unwrap();
        let mut widened = std::fs::metadata(&path).unwrap().permissions();
        widened.set_mode(0o644);
        std::fs::set_permissions(&path, widened).unwrap();
        let again = publisher_key_text(data.path()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), stored);
        assert!(!again.contains(&secret));
        assert_eq!(mode_of(&path), 0o600);

        let other = fingerprint(&SigningKey::from_bytes(&[7; 32]).verifying_key());
        assert_ne!(key.fingerprint(), other);

        for name in [
            "publisher_key_path",
            "fingerprint",
            "open_publisher_key",
            "publisher_key_text",
            "print_publisher_key",
            "refuse_link",
            "set_mode",
        ] {
            let body = function_source(name);
            assert!(
                !body.contains("current_dir")
                    && !body.contains("fs::write")
                    && !body.contains("File::create"),
                "{name} writes the publisher key into the current folder"
            );
        }

        let linked_project = tempfile::tempdir().unwrap();
        let linked_data = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(linked_project.path(), linked_data.path().join("publisher"))
            .unwrap();
        let refused = open_publisher_key(linked_data.path()).unwrap_err();
        assert!(refused.to_string().contains("ElastOS folder"), "{refused}");
        assert!(linked_project.path().read_dir().unwrap().next().is_none());

        let file_project = tempfile::tempdir().unwrap();
        let file_data = tempfile::tempdir().unwrap();
        let publisher = file_data.path().join("publisher");
        std::fs::create_dir(&publisher).unwrap();
        let stolen = file_project.path().join("signing.key");
        std::os::unix::fs::symlink(&stolen, publisher.join("signing.key")).unwrap();
        let refused = open_publisher_key(file_data.path()).unwrap_err();
        assert!(refused.to_string().contains("ElastOS folder"), "{refused}");
        assert!(!stolen.exists());
    }

    fn web_app() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../lab/capsule-identity/fixtures/web-app")
    }

    fn copy_tree(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let dest = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &dest);
            } else {
                std::fs::copy(entry.path(), dest).unwrap();
            }
        }
    }

    fn trust_publisher(data: &Path) -> elastos_runtime::signature::SignatureVerifier {
        let key = open_publisher_key(data).unwrap();
        let mut verifier = elastos_runtime::signature::SignatureVerifier::new();
        verifier
            .add_trusted_key(key.signing_key().verifying_key())
            .unwrap();
        verifier
    }

    #[test]
    fn sign_bundle_output_passes_the_existing_check() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let folder = work.path().join("web-app");
        copy_tree(&web_app(), &folder);
        let out = work.path().join("explicit.sig.json");
        let signed = sign_bundle(data.path(), &folder, Some(&out)).unwrap();
        assert_eq!(signed.signature_file, out);
        assert!(!out.starts_with(&folder));
        assert_eq!(mode_of(&out), 0o644);

        let raw = std::fs::read(&out).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(
            value["schema"],
            crate::bundle_admission::BUNDLE_SIGNATURE_SCHEMA
        );
        assert_eq!(value["cid"], signed.cid);
        assert_eq!(value["signer_did"], signed.signer_did);
        let signature = value["signature"].as_str().unwrap();
        assert_eq!(signature.len(), 128);
        assert!(signature
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
        assert_eq!(value.as_object().unwrap().len(), 4);
        let secret = hex::encode(
            open_publisher_key(data.path())
                .unwrap()
                .signing_key()
                .to_bytes(),
        );
        assert!(!String::from_utf8(raw).unwrap().contains(&secret));

        let cid: elastos_bundle_identity::LabCid = signed.cid.parse().unwrap();
        let accepted = crate::bundle_admission::check_bundle_signature(
            &out,
            &cid,
            &trust_publisher(data.path()),
        )
        .expect("the existing signature check accepts a signature over the bundle's name");
        assert_eq!(accepted.signer_did, signed.signer_did);

        let json = sign_bundle_json(&signed).unwrap();
        let report: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(report["cid"], signed.cid);
        assert_eq!(report["signer_did"], signed.signer_did);
        assert_eq!(report["fingerprint"], signed.fingerprint);
        assert_eq!(report["signature_file"], out.display().to_string());
        assert!(!json.contains(&secret));
        assert_eq!(SIGN_BUNDLE_LINE, "Sign the bundle's name, not its files.");
        let command = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/trust_cmd.rs"),
        )
        .unwrap();
        assert!(command.contains("SIGN_BUNDLE_LINE"));
    }

    #[test]
    fn sign_bundle_writes_beside_the_folder() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let folder = work.path().join("web-app");
        copy_tree(&web_app(), &folder);
        let signed = sign_bundle(data.path(), &folder, None).unwrap();
        let expected = work.path().join("web-app.sig.json");
        assert_eq!(signed.signature_file, expected);
        assert!(!expected.starts_with(&folder));
        let cid: elastos_bundle_identity::LabCid = signed.cid.parse().unwrap();
        crate::bundle_admission::check_bundle_signature(
            &expected,
            &cid,
            &trust_publisher(data.path()),
        )
        .expect("the signature beside the folder passes the existing check");
    }

    #[test]
    fn sign_bundle_refuses_a_signature_inside_the_folder() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let inside = folder.path().join("sig.json");
        let error = sign_bundle(data.path(), folder.path(), Some(&inside)).unwrap_err();
        assert!(
            matches!(&error, SignBundleError::SignatureInsideBundle),
            "{error}"
        );
        assert!(!inside.exists());
        assert!(!data.path().join("publisher").exists());

        let relative = sign_bundle(
            data.path(),
            Path::new("web-app"),
            Some(Path::new("web-app/sig.json")),
        )
        .unwrap_err();
        assert!(
            matches!(&relative, SignBundleError::SignatureInsideBundle),
            "{relative}"
        );

        let beside = folder.path().join("../beside.sig.json");
        let walked = sign_bundle(data.path(), folder.path(), Some(&beside)).unwrap_err();
        assert!(
            !matches!(&walked, SignBundleError::SignatureInsideBundle),
            "{walked}"
        );
        let beside_file = folder.path().parent().unwrap().join("beside.sig.json");
        assert!(!beside_file.exists());

        let work = tempfile::tempdir().unwrap();
        let bundle = work.path().join("bundle");
        std::fs::create_dir(&bundle).unwrap();
        let link = work.path().join("outside.sig.json");
        std::os::unix::fs::symlink(bundle.join("inside.sig.json"), &link).unwrap();
        let linked = sign_bundle(data.path(), &bundle, Some(&link)).unwrap_err();
        assert!(
            matches!(&linked, SignBundleError::SignatureInsideBundle),
            "{linked}"
        );
        assert!(!bundle.join("inside.sig.json").exists());
    }
}
