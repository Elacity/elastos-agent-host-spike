//! The built-in Carrier owns Home's www switch and exact host list.
use std::collections::HashMap;
use std::fs::{self, File};
use std::future::Future;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use anyhow::{ensure, Context};
use nix::fcntl::{open, openat, renameat, OFlag};
use nix::sys::stat::Mode;
use nix::unistd::{unlinkat, UnlinkatFlags};
use tokio::sync::watch;
use url::Url;

use crate::host_lock::FileLock;
use crate::sources::{load_trusted_sources, TrustedSourcesConfig};

const SCHEMA: &str = "elastos.carrier.www-policy/v1";
const FILE: &str = "www-policy.json";
pub(crate) const LIMIT: u64 = 64 * 1024;

#[derive(Debug)]
pub(crate) struct InvalidPolicy;

impl std::fmt::Display for InvalidPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid www policy")
    }
}

pub(crate) type CarrierWwwUnavailable = WwwRefusal;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WwwRefusal {
    WwwOff,
    HostNotAllowed,
    PolicyUnavailable,
}
use WwwRefusal::*;

type Refusals = Vec<(String, WwwRefusal, u64)>;
static RECENT: LazyLock<Mutex<HashMap<PathBuf, Refusals>>> = LazyLock::new(Mutex::default);

pub(crate) fn recent_refusals(home: &Path) -> Refusals {
    let key = crate::auth_state_files::home_key(home);
    RECENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
        .unwrap_or_default()
}

impl std::fmt::Display for CarrierWwwUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("carrier_www_unavailable")
    }
}
impl std::error::Error for CarrierWwwUnavailable {}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Policy {
    schema: String,
    pub enabled: bool,
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    pub allowed_hosts: Option<Vec<String>>,
}

impl Policy {
    fn normalize(&mut self) -> anyhow::Result<()> {
        ensure!(self.schema == SCHEMA);
        let hosts = self.allowed_hosts.as_deref_mut().unwrap_or_default();
        ensure!(hosts.len() <= 64);
        for host in hosts {
            host.make_ascii_lowercase();
            ensure!(host.len() <= 253);
            for label in host.split('.') {
                ensure!((1..=63).contains(&label.len()));
                ensure!(!label.starts_with('-') && !label.ends_with('-'));
                let valid = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
                ensure!(label.bytes().all(valid));
            }
        }
        if let Some(hosts) = &mut self.allowed_hosts {
            hosts.sort_unstable();
            hosts.dedup();
        }
        Ok(())
    }
}

fn private(file: &File) -> anyhow::Result<()> {
    let meta = file.metadata()?;
    ensure!(
        meta.uid() == nix::unistd::geteuid().as_raw() && meta.mode() & 0o077 == 0,
        say!("server.only_the_home_user_can_own_and_access_the_web"),
        is_dir = if meta.is_dir() { "folder" } else { "file" }
    );
    Ok(())
}

pub(crate) fn read_policy_bytes(dir: &Path, name: &str) -> anyhow::Result<Option<Vec<u8>>> {
    let flags = OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let folder = match open(dir, flags | OFlag::O_DIRECTORY, Mode::empty()) {
        Err(nix::errno::Errno::ENOENT) => return Ok(None),
        other => File::from(other?),
    };
    private(&folder)?;
    let file = match openat(&folder, name, flags, Mode::empty()) {
        Err(nix::errno::Errno::ENOENT) => return Ok(None),
        other => File::from(other?),
    };
    ensure!(
        file.metadata()?.is_file(),
        say!("server.web_settings_require_a_regular_file")
    );
    private(&file)?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= LIMIT,
        say!("server.web_access_settings_exceed_64_kib")
    );
    Ok(Some(bytes))
}

fn read_policy(dir: &Path) -> anyhow::Result<Option<Policy>> {
    let Some(bytes) = read_policy_bytes(dir, FILE)? else {
        return Ok(None);
    };
    let mut policy: Policy = serde_json::from_slice(&bytes)?;
    policy.normalize()?;
    Ok(Some(policy))
}

pub(crate) fn get_policy(home: &Path) -> anyhow::Result<Policy> {
    let current = read_policy(&home.join("carrier"))?;
    Ok(current.unwrap_or_else(|| Policy {
        schema: SCHEMA.into(),
        enabled: false,
        allowed_hosts: Some(Vec::new()),
    }))
}

// All validation, send and cancellation checks pass here. Keep only the host.
pub(crate) fn check_allowed(home: &Path, url: &Url) -> Result<(), CarrierWwwUnavailable> {
    let host = url.host_str().filter(|h| {
        h.len() <= 253
            && h.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
    });
    let reason = match (read_policy(&home.join("carrier")), host) {
        (Err(_) | Ok(None), _) => PolicyUnavailable,
        (Ok(Some(p)), _) if !p.enabled => WwwOff,
        (Ok(Some(p)), Some(h))
            if p.allowed_hosts
                .as_ref()
                .is_none_or(|list| list.iter().any(|s| s == h)) =>
        {
            return Ok(())
        }
        _ => HostNotAllowed,
    };
    let host = host.unwrap_or("unknown");
    let key = crate::auth_state_files::home_key(home);
    let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    let rows = recent.entry(key).or_default();
    rows.retain(|(h, r, _)| h != host || *r != reason);
    rows.insert(0, (host.into(), reason, crate::auth::now_ts()));
    rows.truncate(32);
    Err(reason)
}

/// Whether the owner allows this host now. Asking is not a refusal to report.
pub(crate) fn allows_host(home: &Path, host: &str) -> bool {
    let listed = |hosts: &Vec<String>| hosts.iter().any(|allowed| allowed == host);
    read_policy(&home.join("carrier"))
        .ok()
        .flatten()
        .is_some_and(|p| p.enabled && p.allowed_hosts.as_ref().is_none_or(listed))
}

/// Whether the list can hold this host at all. It holds names, no `[::1]`.
pub(crate) fn can_list(host: &str) -> bool {
    let mut one = Policy {
        schema: SCHEMA.into(),
        enabled: true,
        allowed_hosts: Some(vec![host.into()]),
    };
    one.normalize().is_ok()
}

/// Whether this Home ever saved the owner's choice, readable or not.
pub(crate) fn was_saved(home: &Path) -> bool {
    fs::symlink_metadata(home.join("carrier").join(FILE)).is_ok()
}

type Signal = watch::Sender<u64>;
fn signal(home: &Path) -> Arc<Signal> {
    static HOMES: LazyLock<Mutex<HashMap<PathBuf, Weak<Signal>>>> = LazyLock::new(Mutex::default);
    let key = crate::auth_state_files::home_key(home);
    let mut homes = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    homes.retain(|_, s| s.strong_count() > 0);
    let entry = homes.entry(key).or_default();
    entry.upgrade().unwrap_or_else(|| {
        let signal = Arc::new(watch::channel(0).0);
        *entry = Arc::downgrade(&signal);
        signal
    })
}

/// Replace the owner's www policy. None permits all otherwise approved hosts.
pub fn set_policy(
    home: &Path,
    enabled: bool,
    allowed_hosts: Option<Vec<String>>,
) -> anyhow::Result<()> {
    set_policy_if(home, enabled, allowed_hosts, || Ok(true)).map(|_| ())
}

pub(crate) struct SavedPolicy {
    pub policy: Policy,
    pub publisher_list_skipped: bool,
}

pub(crate) fn set_policy_if(
    home: &Path,
    enabled: bool,
    allowed_hosts: Option<Vec<String>>,
    approve: impl FnOnce() -> anyhow::Result<bool>,
) -> anyhow::Result<Option<SavedPolicy>> {
    change_policy(home, |_| (enabled, allowed_hosts), &[], approve)
}

/// Adds these hosts to what the owner allows. When access was off, only these
/// are allowed afterwards: turning it on must not bring older hosts back.
pub(crate) fn allow_hosts_if(
    home: &Path,
    hosts: Vec<String>,
    approve: impl FnOnce() -> anyhow::Result<bool>,
) -> anyhow::Result<Option<Policy>> {
    let add = |current: Option<Policy>| match current.filter(|policy| policy.enabled) {
        Some(Policy {
            allowed_hosts: None,
            ..
        }) => (true, None),
        Some(Policy {
            allowed_hosts: Some(mut list),
            ..
        }) => {
            for host in &hosts {
                if !list.contains(host) {
                    list.push(host.clone());
                }
            }
            (true, Some(list))
        }
        None => (true, Some(hosts.clone())),
    };
    Ok(change_policy(home, add, &hosts, approve)?.map(|saved| saved.policy))
}

fn open_folder(dir: &Path) -> anyhow::Result<File> {
    let flags = OFlag::O_NOFOLLOW | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC;
    let folder = File::from(open(dir, flags, Mode::empty())?);
    private(&folder)?;
    Ok(folder)
}

// Home and the CLI replace the files, so lock their stable private folder.
fn policy_lock(home: &Path) -> anyhow::Result<FileLock> {
    let dir = home.join("carrier");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    Ok(FileLock::exclusive(open_folder(&dir)?)?)
}

enum GatewayUpdate {
    Unchanged,
    Replace(Vec<u8>),
    Skipped,
}

/// A source change requires a usable list. Home can still change Web access
/// when the saved list is unreadable, leaving that list refused.
fn gateways_to_sign(
    home: &Path,
    policy: &Policy,
    candidate: Option<&TrustedSourcesConfig>,
) -> anyhow::Result<GatewayUpdate> {
    use crate::carrier::web_gateway_policy::{with_trusted_gateways, TooManyGateways};
    if !policy.enabled {
        return Ok(GatewayUpdate::Unchanged);
    }
    let hosts = policy.allowed_hosts.as_deref();
    let allows = |host: &str| hosts.is_none_or(|list| list.iter().any(|h| h == host));
    let update = match candidate {
        Some(sources) => with_trusted_gateways(home, sources, allows),
        None => load_trusted_sources(home)
            .and_then(|sources| with_trusted_gateways(home, &sources, allows)),
    };
    match update {
        Ok(Some(list)) => Ok(GatewayUpdate::Replace(list)),
        Ok(None) => Ok(GatewayUpdate::Unchanged),
        Err(error) if candidate.is_none() && !error.is::<TooManyGateways>() => {
            tracing::warn!(%error, "the web gateway list was not updated");
            Ok(GatewayUpdate::Skipped)
        }
        Err(error) => Err(error),
    }
}

/// At startup, sign only the gateways the owner already allows.
pub(crate) fn sign_allowed_gateways(home: &Path) -> anyhow::Result<()> {
    sign_gateways(home, None).map(drop)
}

/// Keep the lock through publication of the sources that name these gateways.
pub(crate) fn sign_gateways(
    home: &Path,
    candidate: Option<&TrustedSourcesConfig>,
) -> anyhow::Result<FileLock> {
    let folder = policy_lock(home)?;
    if let Some(policy) = read_policy(&home.join("carrier"))? {
        if let GatewayUpdate::Replace(list) = gateways_to_sign(home, &policy, candidate)? {
            save_gateways(home, &folder, &list)?;
        }
    }
    Ok(folder)
}

fn save_gateways(home: &Path, folder: &File, list: &[u8]) -> anyhow::Result<()> {
    use crate::carrier::web_gateway_policy::{signed_with_trusted_gateways, FILE};
    replace_file(folder, FILE, &signed_with_trusted_gateways(home, list)?)
}

fn change_policy(
    home: &Path,
    change: impl FnOnce(Option<Policy>) -> (bool, Option<Vec<String>>),
    app_hosts: &[String],
    approve: impl FnOnce() -> anyhow::Result<bool>,
) -> anyhow::Result<Option<SavedPolicy>> {
    let folder = policy_lock(home)?;
    let current = read_policy(&home.join("carrier")).ok().flatten();
    let (enabled, allowed_hosts) = change(current);
    let mut policy = Policy {
        schema: SCHEMA.into(),
        enabled,
        allowed_hosts,
    };
    policy.normalize().context(InvalidPolicy)?;
    // Before the approval, so that a list with no room costs no passkey.
    let gateways = gateways_to_sign(home, &policy, None)?;
    // System can report a partial save. An app's Allow promises every
    // requested publisher is usable, so leave both lists alone on failure.
    if matches!(gateways, GatewayUpdate::Skipped) {
        for host in app_hosts {
            ensure!(
                !crate::carrier::web_gateway_policy::gateways_on(home, host).usable,
                "the web gateway list was not updated"
            );
        }
    }
    if !approve()? {
        return Ok(None);
    }
    // Name the gateways first: without the host permission below they stay
    // unused.
    if let GatewayUpdate::Replace(list) = &gateways {
        save_gateways(home, &folder, list)?;
    }
    replace_policy(&folder, &policy)?;
    signal(home).send_modify(|epoch| *epoch = epoch.wrapping_add(1));
    Ok(Some(SavedPolicy {
        policy,
        publisher_list_skipped: matches!(gateways, GatewayUpdate::Skipped),
    }))
}

fn replace_policy(folder: &File, policy: &Policy) -> anyhow::Result<()> {
    replace_file(folder, FILE, &serde_json::to_vec(policy)?)
}

fn replace_file(folder: &File, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
    let temp = format!(".{name}.{:016x}.tmp", rand::random::<u64>());
    let flags =
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let mode = Mode::S_IRUSR | Mode::S_IWUSR;
    let mut file = File::from(openat(folder, temp.as_str(), flags, mode)?);
    let mut commit = || -> anyhow::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        renameat(folder, temp.as_str(), folder, name)?;
        Ok(())
    };
    if let Err(error) = commit() {
        let _ = unlinkat(folder, temp.as_str(), UnlinkatFlags::NoRemoveDir);
        return Err(error);
    }
    folder.sync_all()?;
    Ok(())
}

pub(crate) async fn cancelled(
    home: &Path,
    url: &Url,
    mut ended: watch::Receiver<u64>,
) -> anyhow::Error {
    let signal = signal(home);
    let mut changed = signal.subscribe();
    loop {
        if let Err(error) = check_allowed(home, url) {
            return error.into();
        }
        tokio::select! {
            _ = ended.changed() => return anyhow::anyhow!("hosted access ended during send"),
            _ = changed.changed() => (),
            _ = tokio::time::sleep(Duration::from_millis(250)) => (),
        }
    }
}

/// Waits until the owner withdraws one of these addresses, and names it.
pub(crate) async fn withdrawn(home: &Path, urls: &[Url]) -> Url {
    let url = until_withdrawn(home, urls).await;
    let _ = check_allowed(home, &url); // reported in Inbox like any refusal
    url
}

/// `withdrawn` for a caller that reports the refusal itself.
pub(crate) async fn until_withdrawn(home: &Path, urls: &[Url]) -> Url {
    let signal = signal(home);
    let mut changed = signal.subscribe();
    let refused = |url: &&Url| !url.host_str().is_some_and(|host| allows_host(home, host));
    loop {
        if let Some(url) = urls.iter().find(refused) {
            return url.clone();
        }
        tokio::select! {
            _ = changed.changed() => (),
            _ = tokio::time::sleep(Duration::from_millis(250)) => (),
        }
    }
}

/// What a person reads when an address is not on the owner's list.
pub(crate) fn refusal_text(url: &Url) -> String {
    format!(
        say!("server.this_home_does_not_allow_web_access_to_host"),
        host_str = url.host_str().unwrap_or("this address")
    )
}

/// Runs one outside request only while the owner allows its address.
pub(crate) async fn while_allowed<T>(
    home: &Path,
    url: &str,
    send: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    let url = Url::parse(url)?;
    tokio::select! {
        biased;
        url = withdrawn(home, std::slice::from_ref(&url)) => anyhow::bail!(refusal_text(&url)),
        answer = send => answer,
    }
}

/// The broker supplies a lazy, route-specific resolver and TLS pinning future.
/// The result can include the admission guard acquired after lookup.
pub(crate) async fn client<T>(
    home: &Path,
    url: &Url,
    pre_lookup: impl Fn() -> anyhow::Result<()>,
    resolve: impl Future<Output = io::Result<T>>,
    cancelled: impl Future<Output = anyhow::Error>,
) -> anyhow::Result<T> {
    let check = || {
        check_allowed(home, url)?;
        pre_lookup()
    };
    check()?;
    let client = tokio::select! {
        biased;
        error = cancelled => return Err(error),
        client = resolve => client?,
    };
    check()?;
    Ok(client)
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn carrier_www_private_policy_interrupts_lookup() -> anyhow::Result<()> {
    use std::os::unix::fs::{symlink, PermissionsExt};
    use tokio::time::timeout;
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let url = &Url::parse("https://example.org/")?;
    assert_eq!(check_allowed(home, url), Err(PolicyUnavailable));
    set_policy(home, true, Some(vec!["EXAMPLE.org".into()]))?;
    check_allowed(home, url)?;
    let (_end, rx) = watch::channel(0);
    let stop = cancelled(home, url, rx);
    let wait = client(
        home,
        url,
        || Ok(()),
        std::future::pending::<io::Result<()>>(),
        stop,
    );
    tokio::pin!(wait);
    assert!(timeout(Duration::from_millis(1), &mut wait).await.is_err());
    set_policy(home, false, None)?;
    let error = timeout(Duration::from_millis(10), wait).await?.unwrap_err();
    assert!(error.is::<CarrierWwwUnavailable>());
    set_policy(home, true, None)?;
    let file = home.join("carrier").join(FILE);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
    assert!(check_allowed(home, url).is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    let mut bytes = fs::read(&file)?;
    bytes.resize(LIMIT as usize + 1, b' ');
    for bad in [bytes, vec![b'{']] {
        fs::write(&file, bad)?;
        assert!(check_allowed(home, url).is_err());
    }
    fs::remove_file(&file)?;
    symlink("missing", &file)?;
    assert!(check_allowed(home, url).is_err());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn web1_requires_a_saved_policy() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let url = Url::parse("https://Example.org/?q#frag")?;
        let check = || check_allowed(home.path(), &url);
        assert_eq!(check(), Err(PolicyUnavailable));
        assert!(!get_policy(home.path())?.enabled);
        set_policy(home.path(), true, Some(vec!["EXAMPLE.org".into()]))?;
        check()?;
        fs::remove_file(home.path().join("carrier").join(FILE))?;
        assert_eq!(check(), Err(PolicyUnavailable));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_request_runs_only_while_its_address_is_allowed() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let home = home.path();
        let url = "https://example.org/prices";
        let text = "This Home does not allow web access to example.org. A Home owner can allow it in System > Models > Web access.";
        let unsent = async { panic!("the request left before the owner allowed it") };
        let error = while_allowed::<()>(home, url, unsent).await.unwrap_err();
        assert_eq!(error.to_string(), text);
        set_policy(home, true, Some(vec!["other.example".into()]))?;
        let unsent = async { panic!("another address must not open this one") };
        assert!(while_allowed::<()>(home, url, unsent).await.is_err());
        set_policy(home, true, Some(vec!["example.org".into()]))?;
        assert_eq!(while_allowed(home, url, async { Ok(7) }).await?, 7);
        let open = while_allowed::<()>(home, url, std::future::pending());
        tokio::pin!(open);
        assert!(futures_util::poll!(&mut open).is_pending());
        set_policy(home, false, None)?;
        let ended = tokio::time::timeout(Duration::from_millis(10), open).await?;
        assert_eq!(ended.unwrap_err().to_string(), text);
        Ok(())
    }

    #[test]
    fn allowing_a_host_adds_it_and_brings_no_older_host_back() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let home = home.path();
        let allow = |host: &str| allow_hosts_if(home, vec![host.into()], || Ok(true));
        let list = || get_policy(home).map(|policy| policy.allowed_hosts);
        assert!(!was_saved(home));
        assert!(allow_hosts_if(home, vec!["a.example".into()], || Ok(false))?.is_none());
        assert!(!was_saved(home) && !allows_host(home, "a.example"));
        allow("a.example")?;
        allow("b.example")?;
        assert_eq!(list()?, Some(vec!["a.example".into(), "b.example".into()]));
        assert!(was_saved(home) && allows_host(home, "b.example"));
        set_policy(home, false, Some(vec!["a.example".into()]))?;
        assert!(!allows_host(home, "a.example"));
        allow("c.example")?;
        assert_eq!(list()?, Some(vec!["c.example".into()]));
        set_policy(home, true, None)?;
        allow("d.example")?;
        assert_eq!(list()?, None, "every host stays allowed");
        assert!(recent_refusals(home).is_empty(), "asking reports nothing");
        Ok(())
    }

    #[test]
    fn invalid_policy_leaves_approval_unused() {
        let home = tempfile::tempdir().unwrap();
        let result = set_policy_if(home.path(), true, Some(vec!["bad..org".into()]), || {
            panic!("invalid hosts must be rejected before approval")
        });
        assert!(result.is_err());
    }

    #[test]
    fn refused_approval_leaves_the_policy_unwritten() {
        let home = tempfile::tempdir().unwrap();
        let policy = set_policy_if(home.path(), true, Some(vec!["example.org".into()]), || {
            Ok(false)
        })
        .unwrap();
        assert!(policy.is_none());
        assert!(!home.path().join("carrier").join(FILE).exists());
    }

    #[test]
    fn host_limits_and_labels() -> anyhow::Result<()> {
        let normalize = |hosts| {
            Policy {
                schema: SCHEMA.into(),
                enabled: true,
                allowed_hosts: Some(hosts),
            }
            .normalize()
        };
        let prefix = format!("{}.", "a".repeat(63)).repeat(3);
        let max = format!("{prefix}{}", "b".repeat(61));
        normalize(vec![max.clone(); 64])?;
        assert!(normalize(vec![max.clone(); 65]).is_err());
        for host in [
            format!("{max}b"),
            "*.example.org".into(),
            "example.org:443".into(),
            "bad..org".into(),
            "-bad.org".into(),
            "bad-.org".into(),
            "a".repeat(64),
        ] {
            assert!(normalize(vec![host.clone()]).is_err(), "{host}");
        }
        Ok(())
    }

    #[test]
    fn unknown_fields_and_schema_cannot_enable_access() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let url = Url::parse("https://example.org")?;
        set_policy(home.path(), true, None)?;
        let file = home.path().join("carrier").join(FILE);
        for policy in [
            serde_json::json!({"schema": SCHEMA, "enabled": true}),
            serde_json::json!({"schema": SCHEMA, "enabled": true, "allowed_hosts": null, "unknown": true}),
            serde_json::json!({"schema": "elastos.carrier.www-policy/v2", "enabled": true, "allowed_hosts": null}),
        ] {
            fs::write(&file, policy.to_string())?;
            assert!(check_allowed(home.path(), &url).is_err(), "{policy}");
        }
        Ok(())
    }

    #[test]
    fn saved_policy_reports_a_skipped_publisher_list_only_for_that_save() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let sources = crate::sources::trusted_sources_path(home);
        let save = || set_policy_if(home, true, None, || Ok(true));
        fs::write(&sources, "{")?;
        assert!(save()?.unwrap().publisher_list_skipped);
        assert!(get_policy(home)?.enabled);
        fs::write(&sources, "{}")?;
        assert!(!save()?.unwrap().publisher_list_skipped);
        Ok(())
    }

    #[test]
    fn owner_can_replace_unreadable_policy() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let url = Url::parse("https://example.org")?;
        set_policy(home.path(), true, None)?;
        let file = home.path().join("carrier").join(FILE);
        for old in [
            "{",
            r#"{"schema":"elastos.carrier.www-policy/v2","enabled":false}"#,
        ] {
            fs::write(&file, old)?;
            set_policy(home.path(), true, None)?;
            check_allowed(home.path(), &url)?;
        }
        Ok(())
    }

    #[test]
    fn replacement_stays_in_checked_folder_after_swap() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        set_policy(home.path(), true, None)?;
        let dir = home.path().join("carrier");
        let folder = File::open(&dir)?;
        private(&folder)?;
        let original = home.path().join("original");
        fs::rename(&dir, &original)?;
        fs::create_dir(&dir)?;
        let mut policy = read_policy(&original)?.unwrap();
        policy.enabled = false;
        replace_policy(&folder, &policy)?;
        assert_eq!(fs::read_dir(&dir)?.count(), 0);
        assert!(!read_policy(&original)?.unwrap().enabled);
        Ok(())
    }

    #[test]
    fn failed_policy_rename_cleans_up_staged_file() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path().join("carrier");
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        fs::create_dir(dir.join(FILE))?;
        assert!(set_policy(home.path(), false, None).is_err());
        assert!(dir.join(FILE).is_dir());
        assert_eq!(fs::read_dir(dir)?.count(), 1);
        Ok(())
    }

    #[test]
    fn reads_and_resets_require_a_private_real_folder() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let url = Url::parse("https://example.org")?;
        set_policy(home.path(), true, None)?;
        let dir = home.path().join("carrier");
        let refused = || {
            assert!(check_allowed(home.path(), &url).is_err());
            assert!(set_policy(home.path(), false, None).is_err());
        };
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o750))?;
        refused();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        let real = home.path().join("real");
        fs::rename(&dir, &real)?;
        symlink(&real, &dir)?;
        refused();
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn file_rewrite_cancels_stream_at_next_poll() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let url = Url::parse("https://example.org")?;
        set_policy(home.path(), true, None)?;
        let (_end, rx) = watch::channel(0);
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut server, mut upstream) = tokio::io::duplex(64);
        server.write_all(b"data: ok\n\n").await?;
        let cancel = cancelled(home.path(), &url, rx);
        let stop = async move {
            let mut line = [0; 10];
            upstream.read_exact(&mut line).await.unwrap();
            tokio::select! {
                error = cancel => error,
                _ = upstream.read_u8() => panic!("upstream should remain silent"),
            }
        };
        tokio::pin!(stop);
        assert!(futures_util::poll!(&mut stop).is_pending());
        fs::write(
            home.path().join("carrier").join(FILE),
            serde_json::json!({"schema": SCHEMA, "enabled": false, "allowed_hosts": null})
                .to_string(),
        )?;
        tokio::time::advance(Duration::from_millis(249)).await;
        assert!(futures_util::poll!(&mut stop).is_pending());
        tokio::time::advance(Duration::from_millis(1)).await;
        let std::task::Poll::Ready(error) = futures_util::poll!(stop) else {
            panic!("the next poll must cancel the stream");
        };
        assert_eq!(error.downcast_ref::<WwwRefusal>(), Some(&WwwOff));
        assert_eq!(server.read(&mut [0]).await?, 0);
        Ok(())
    }
}
