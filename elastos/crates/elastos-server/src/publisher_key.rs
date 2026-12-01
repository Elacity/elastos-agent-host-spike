//! The person's publisher key.
//!
//! `elastos keys publisher` opens `<data dir>/publisher/signing.key`. That
//! file is the Ed25519 secret the person signs bundles with. It stays in
//! their ElastOS data folder: the folder is mode 0700, the file is mode
//! 0600, and the command prints the path, the DID, and a fingerprint. It
//! does not print the secret and it does not take a path of its own.

use std::path::{Path, PathBuf};

use ed25519_dalek::SigningKey;
use sha2::{Digest, Sha256};

use crate::crypto::encode_signing_key_did;
use crate::shares::load_or_create_share_key_at;

/// What `elastos keys publisher` tells the person.
pub const PUBLISHER_KEY_LINE: &str = "Your publisher key stays in your ElastOS folder.";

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
}
