//! What Home keeps of a phone wallet between two starts: sealed with the
//! person's own key, so that it opens only while Home is unlocked.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use zeroize::Zeroizing;

/// A folder of its own: whoever reads the file can ask the phone.
const PLACE: &str = ".AppData/ElastOS/PhoneWallet/connection.json";
const FORMAT: &str = "elastos.phone-wallet.home/v1";
const MAX_KEPT: usize = 2 * 1024 * 1024;

/// The person's connection is there, and nobody can read it. That is not the
/// same as none.
#[derive(Debug)]
pub(super) struct Unreadable;
impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.home_cannot_read_your_walletconnect"))
    }
}
impl std::error::Error for Unreadable {}

#[derive(Serialize)]
struct Out<'a> {
    format: &'a str,
    /// The permission for the internet under which it was made.
    consent: &'a str,
    talk: &'a str,
    asked: &'a [Asked],
    news: &'a [News],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct In<'a> {
    format: String,
    consent: String,
    /// Borrowed, so that no second copy of the keys stays behind.
    talk: &'a str,
    asked: Vec<Asked>,
    news: Vec<News>,
}

pub(crate) fn protected_object(
    localhost_root: &str,
) -> crate::auth::PrincipalRootProtectedObjectDeclarationV1 {
    crate::auth::PrincipalRootProtectedObjectDeclarationV1::exact(format!(
        "{localhost_root}/{PLACE}"
    ))
}

fn place(
    data: &FsPath,
    root: &crate::auth::ResolvedPrincipalRoot,
) -> anyhow::Result<(String, PathBuf)> {
    let uri = format!("{}/{PLACE}", root.localhost_root());
    let path = rooted_localhost_fs_path(data, &uri)
        .ok_or_else(|| anyhow::anyhow!("invalid WalletConnect connection path"))?;
    Ok((uri, path))
}

fn metadata(path: &FsPath) -> anyhow::Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The talk, the requests, the news, and the mark of these bytes.
type Kept = (Talk, Vec<Asked>, Vec<News>, [u8; 32]);

/// `None`: nothing is kept, or what is kept belongs to a permission that was
/// turned off since.
pub(super) fn load(
    data: &FsPath,
    root: &crate::auth::ResolvedPrincipalRoot,
    consent: &str,
) -> anyhow::Result<Option<Kept>> {
    let (uri, path) = place(data, root)?;
    let Some(metadata) = metadata(&path)? else {
        return Ok(None);
    };
    // The sealed form is longer than what it holds, by a third and a little.
    if metadata.len() > 2 * MAX_KEPT as u64 {
        return Err(Unreadable.into());
    }
    let bytes = crate::auth::read_principal_root_object_resolved(data, root, &uri, &path)
        .map(Zeroizing::new)
        .map_err(|error: anyhow::Error| -> anyhow::Error {
            #[cfg(unix)]
            if error.is::<crate::home_key_custody::HomeLockedError>() {
                return error;
            }
            tracing::warn!("the kept WalletConnect connection cannot be opened: {error:#}");
            Unreadable.into()
        })?;
    let kept: In = serde_json::from_slice(&bytes).map_err(|_| Unreadable)?;
    if kept.format != FORMAT || kept.asked.len() > MAX_ASKED || kept.news.len() > MAX_NEWS {
        return Err(Unreadable.into());
    }
    if kept.consent != consent {
        forget(data, root)?;
        return Ok(None);
    }
    let talk = STANDARD
        .decode(kept.talk)
        .map(Zeroizing::new)
        .map_err(|_| Unreadable)?;
    let talk = Talk::restore(&talk, chains(), now()).map_err(|_| Unreadable)?;
    let digest = Sha256::digest(&*bytes).into();
    Ok(Some((talk, kept.asked, kept.news, digest)))
}

/// The bytes as they are kept. The caller writes them only when they changed.
pub(super) fn bytes(
    consent: &str,
    talk: &Talk,
    asked: &[Asked],
    news: &[News],
) -> anyhow::Result<Zeroizing<Vec<u8>>> {
    let talk = talk.save()?;
    let talk = Zeroizing::new(STANDARD.encode(&*talk));
    let out = Out {
        format: FORMAT,
        consent,
        talk: &talk,
        asked,
        news,
    };
    let mut bytes = Zeroizing::new(Vec::with_capacity(talk.len() + 64 * 1024));
    serde_json::to_writer(&mut *bytes, &out)?;
    anyhow::ensure!(
        bytes.len() <= MAX_KEPT,
        "the WalletConnect connection is too large to keep"
    );
    Ok(bytes)
}

/// Refuses where the person's files have no key of their own: this one is
/// never written in the open.
pub(super) fn write(
    data: &FsPath,
    root: &crate::auth::ResolvedPrincipalRoot,
    bytes: &[u8],
) -> anyhow::Result<()> {
    let (uri, path) = place(data, root)?;
    crate::auth::write_protected_principal_root_object_resolved(data, root, &uri, &path, bytes)
}

pub(super) fn forget(
    data: &FsPath,
    root: &crate::auth::ResolvedPrincipalRoot,
) -> anyhow::Result<()> {
    let (_, path) = place(data, root)?;
    let Some(metadata) = metadata(&path)? else {
        return Ok(());
    };
    anyhow::ensure!(
        metadata.is_file(),
        "the WalletConnect connection requires a regular file"
    );
    remove_session_file(data, &path, &metadata)
}

/// Turn Off ends the connection of everybody on this Home, also of a person who
/// is not signed in.
pub(in crate::api::gateway::gateway_walletconnect) fn forget_all(
    data: &FsPath,
) -> anyhow::Result<()> {
    let state = crate::auth::load_auth_state(&home_launch_auth_data_dir(data))?;
    let people: BTreeSet<_> = (state.principals.iter())
        .map(|person| person.principal_id.as_str())
        .collect();
    for person in people {
        // Without a root nothing can be found. A connection that stays behind is
        // void all the same: the next permission has another number.
        if let Ok(root) = gateway_home_token::wallet_principal_root(data, person) {
            forget(data, &root)?;
        }
    }
    Ok(())
}
