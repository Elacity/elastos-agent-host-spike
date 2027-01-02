//! Canonical localhost:// roots for the WCI-aligned local Home model.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

pub const MY_WEBSITE_URI: &str = "localhost://MyWebSite";
pub const PUBLISHER_ROOT_URI: &str = "localhost://ElastOS/SystemServices/Publisher";
pub const EDGE_ROOT_URI: &str = "localhost://ElastOS/SystemServices/Edge";

pub const FILE_BACKED_ROOTS: &[&str] = &[
    "AppCapsules",
    "ElastOS",
    "Local",
    "MyWebSite",
    "Public",
    "Users",
    "UsersAI",
];

pub const DYNAMIC_ROOTS: &[&str] = &["WebSpaces"];

pub const ALL_ROOTS: &[&str] = &[
    "AppCapsules",
    "ElastOS",
    "Local",
    "MyWebSite",
    "Public",
    "Users",
    "UsersAI",
    "WebSpaces",
];

/// The right to know the public identity of the person an app runs for. An app
/// asks to `read` it like any other right. Until the person allows it, and
/// after they take it back, `identity.context` answers none.
pub const PERSON_IDENTITY_URI: &str = "localhost://people/self/identity";

/// Blockchain and peer namespaces that stay on `elastos://`.
pub const ELASTOS_NETWORK_NAMES: &[&str] = &[
    "availability",
    "carrier",
    "chain",
    "collaboration-custody",
    "collaboration-direct",
    "collaboration-profile",
    // One person's app asks another's: `elastos:carrier/call`.
    "connections",
    "content",
    "messaging",
    "peer",
];

/// What an app asks of Home itself (docs/UI_V03.md): `elastos://home/contacts`
/// and so on, each by this one name. They have no other spelling.
pub const HOME_SERVICE_NAMES: &[&str] = &[
    "contacts",
    "profile",
    "inbox",
    "library",
    "catalog",
    "assistant",
    "settings",
    "wallet",
    "browser",
];

/// First-party local services whose canonical scheme is `localhost://`.
pub const LOCAL_SERVICE_NAMES: &[&str] = &[
    "block-graph",
    "browser",
    "browser-engine",
    "capsules",
    "chat",
    "did",
    "documents",
    "exit",
    "home",
    "inbox",
    "inspect",
    "ipfs",
    "launch",
    "library",
    "model",
    "namespace",
    "net",
    "object",
    "operator-drive-adapter",
    "people",
    "storage",
    "tunnel",
    "wallet",
];

/// The folders of `ElastOS` that Home itself uses.
pub const SYSTEM_FOLDERS: &[&str] = &["Documents", "System", "SystemRegistry", "SystemServices"];

/// What an app hears that asks for a part of `ElastOS` closed to apps.
pub const CLOSED_FOLDER: &str = say!("common.this_folder_is_no_longer_open_to_apps_files");

/// Whether `path_or_uri` lies in `ElastOS` outside `Documents`. The localhost
/// helper's box is what keeps it shut; this only lets Home say why.
pub fn is_closed_to_apps(path_or_uri: &str) -> bool {
    rooted_localhost_uri(path_or_uri).is_some_and(|uri| {
        let mut parts = uri
            .trim_start_matches("localhost://")
            .split('/')
            .filter(|part| !matches!(*part, "" | "."));
        parts.next() == Some("ElastOS") && parts.next() != Some("Documents")
    })
}

pub fn is_supported_resource_scheme(uri: &str) -> bool {
    uri.starts_with("elastos://") || uri.starts_with("localhost://")
}

pub fn is_numbered_exit_scheme(scheme: &str) -> bool {
    scheme
        .split_once(':')
        .is_some_and(|(name, _)| name.eq_ignore_ascii_case("exit"))
}

pub fn is_localhost_root_name(name: &str) -> bool {
    ALL_ROOTS.iter().any(|root| root.eq_ignore_ascii_case(name))
}

pub fn is_elastos_network_name(name: &str) -> bool {
    is_numbered_exit_scheme(name)
        || ELASTOS_NETWORK_NAMES
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(name))
}

fn is_local_service_name_token(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_lowercase()
        && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
}

fn is_home_service(service: &str, remainder: &str) -> bool {
    let name = remainder.strip_prefix('/');
    service == "home" && name.is_some_and(|name| HOME_SERVICE_NAMES.contains(&name))
}

fn resource_authority(uri: &str) -> Option<&str> {
    let rest = uri
        .strip_prefix("localhost://")
        .or_else(|| uri.strip_prefix("elastos://"))?;
    let path = rest.split(['?', '#']).next().unwrap_or("");
    path.split('/')
        .find(|segment| !segment.is_empty() && *segment != ".")
}

/// A `baf` name at least this long is a base32 CIDv1, the same cutoff as `ContentUri::detect_type`.
const BASE32_CIDV1_MIN_LEN: usize = 50;

fn is_content_address_name(name: &str) -> bool {
    name.starts_with("sha256:") || (name.starts_with("baf") && name.len() >= BASE32_CIDV1_MIN_LEN)
}

/// `localhost://<service>[/<rest>]` for a lowercase name that is not a root, network name, or content address.
pub fn parse_local_service_uri(uri: &str) -> Option<(&str, &str)> {
    let rest = uri.strip_prefix("localhost://")?;
    let (service, remainder) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx + 1..]),
        None => (rest, ""),
    };
    if !is_local_service_name_token(service)
        || is_localhost_root_name(service)
        || is_elastos_network_name(service)
        || is_content_address_name(service)
    {
        return None;
    }
    Some((service, remainder))
}

/// Rewrites v2 `elastos://<service>` local services to `localhost://`. The name ends at `/`, `?`, or `#`.
pub fn canonicalize_resource_uri(uri: &str) -> Cow<'_, str> {
    let Some(rest) = uri.strip_prefix("elastos://") else {
        return Cow::Borrowed(uri);
    };
    let (service, remainder) = match rest.find(['/', '?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if service.is_empty()
        || service == "*"
        || is_localhost_root_name(service)
        || is_elastos_network_name(service)
        || is_content_address_name(service)
        || !is_local_service_name_token(service)
        || is_home_service(service, remainder)
    {
        return Cow::Borrowed(uri);
    }
    Cow::Owned(format!("localhost://{service}{remainder}"))
}

/// The service or peer name a resource names, in either spelling. A Home folder
/// and a whole scheme name none.
pub fn service_name(uri: &str) -> Option<&str> {
    let rest = uri
        .strip_prefix("localhost://")
        .or_else(|| uri.strip_prefix("elastos://"))?;
    let name = rest.split(['/', '?', '#']).next()?;
    (!name.is_empty() && name != "*" && !is_localhost_root_name(name)).then_some(name)
}

/// The one spelling of a name that comes from an app or a manifest. Every such
/// name passes here once, before anything compares it: an old `elastos://` name
/// of a local service becomes its `localhost://` name. A name that only reads
/// like a service, or hides one behind a dot or an empty part, is refused. So
/// is a blockchain name under `localhost://`, and the refusal says what to write.
/// Whether the name exists, and who may use it, is decided later.
pub fn canonical_resource_name(uri: &str) -> Result<Cow<'_, str>, &'static str> {
    const ODD: &str = "a resource name must be spelled exactly, like localhost://did/get_did";
    const NOT_LOCAL: &str = "a name for a blockchain, published content or other people uses \
                             elastos://, not localhost://";
    let Some(rest) = uri
        .strip_prefix("localhost://")
        .or_else(|| uri.strip_prefix("elastos://"))
    else {
        // Not a resource name. Where one is needed, the scheme is checked.
        return Ok(Cow::Borrowed(uri));
    };
    let name = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let is_file = uri.starts_with("localhost://") && ALL_ROOTS.contains(&name);
    if rest.is_empty() || is_file {
        return Ok(Cow::Borrowed(uri));
    }
    let reads_like = |known: &&str| *known != name && known.eq_ignore_ascii_case(name);
    let scheme_word = name.split(':').next().unwrap_or_default();
    if matches!(name, "" | "." | "..")
        || !name.is_ascii()
        || scheme_word.eq_ignore_ascii_case("localhost")
        || scheme_word.eq_ignore_ascii_case("elastos")
        || is_localhost_root_name(name) && uri.starts_with("localhost://")
        || LOCAL_SERVICE_NAMES
            .iter()
            .chain(ELASTOS_NETWORK_NAMES)
            .any(reads_like)
    {
        return Err(ODD);
    }
    if uri.starts_with("localhost://") && is_elastos_network_name(name) {
        return Err(NOT_LOCAL);
    }
    Ok(canonicalize_resource_uri(uri))
}

/// `name` as the app that asked with `asked` writes it. Home decides, records
/// and compares by the one spelling; an answer to an app keeps the app's own.
pub fn spelled_as(asked: &str, name: &str) -> String {
    name.strip_prefix("localhost://")
        .filter(|_| asked.starts_with("elastos://"))
        .map(|rest| format!("elastos://{rest}"))
        .filter(|old| canonicalize_resource_uri(old) == name)
        .unwrap_or_else(|| name.to_string())
}

/// `elastos` for a blockchain or Carrier name, `localhost` for a local service.
pub fn canonical_provider_resource_prefix(scheme: &str) -> &'static str {
    if is_elastos_network_name(scheme) {
        "elastos"
    } else {
        "localhost"
    }
}

pub fn is_system_only_backend_resource(uri: &str) -> bool {
    let Some(name) = resource_authority(uri) else {
        return false;
    };

    if name.eq_ignore_ascii_case("exit") || is_numbered_exit_scheme(name) {
        return true;
    }
    name.eq_ignore_ascii_case("elacity")
        || name.eq_ignore_ascii_case("elacity-sdk")
        || name.eq_ignore_ascii_case("net")
        || name.eq_ignore_ascii_case("gateway")
        || name.eq_ignore_ascii_case("ipfs")
        || name.eq_ignore_ascii_case("ipfs-cluster")
        || name.eq_ignore_ascii_case("ipfs-provider")
        || name.eq_ignore_ascii_case("kubo")
}

/// Whether the backend that `uri` names has a pinned interface of its own.
/// An app reaches such a backend only through that interface, so the pin is
/// what admits it. The generic provider call refuses it. A package that is
/// pinned later is refused there without another entry.
pub fn has_own_interface(uri: &str) -> bool {
    if crate::command_set::is_about_people(uri) {
        return true;
    }
    let Some(name) = resource_authority(uri) else {
        return false;
    };
    name.eq_ignore_ascii_case("connections")
        || crate::PINNED_WIT_PACKAGES
            .iter()
            .filter_map(|package| package.pin_id.strip_prefix("elastos:")?.split('@').next())
            .any(|package| package != "core" && name.eq_ignore_ascii_case(package))
}

/// Files, by the first part of their name.
const FILES_IN_THE_GENERAL_CALL: &[&str] = &["Local", "Public", "Users", "UsersAI", "WebSpaces"];
/// What Home itself answers, or one of its services that has no interface of
/// its own yet: what an app was started for, a file the person chose, objects,
/// AI models, what runs here, and what Home's own apps of these names show.
const SERVICES_IN_THE_GENERAL_CALL: &[&str] = &[
    "assistant",
    "chat",
    "inspect",
    "launch",
    "model",
    "object",
    "people",
    "picker",
    "services",
    "system",
];

/// Whether an app that holds handles reaches this name with the general call.
/// The list is closed: a new service gets an interface of its own, and not a
/// line here. No name of a network, a chain, a wallet, a key or an identity is
/// on it. `docs/BUS_V2.md` has the same list.
pub fn is_in_the_general_call(uri: &str) -> bool {
    let name = canonicalize_resource_uri(uri);
    if let Some((root, _)) = parse_localhost_uri(&name) {
        return FILES_IN_THE_GENERAL_CALL.contains(&root);
    }
    let name = service_name(&name);
    name.is_some_and(|name| {
        SERVICES_IN_THE_GENERAL_CALL.contains(&name) || crate::outside_service::claims_to_be(name)
    })
}

pub fn is_runtime_system_service_resource(uri: &str) -> bool {
    uri.strip_prefix("localhost://").is_some_and(|rest| {
        rest == "ElastOS/SystemServices" || rest.starts_with("ElastOS/SystemServices/")
    })
}

pub fn parse_localhost_uri(uri: &str) -> Option<(&str, &str)> {
    let rest = uri.strip_prefix("localhost://")?;
    parse_localhost_path(rest)
}

/// Whether `uri` names one object in a WebSpace: a path below
/// `localhost://WebSpaces/` with no empty, `.` or `..` part.
pub fn is_webspace_object(uri: &str) -> bool {
    matches!(parse_localhost_uri(uri), Some(("WebSpaces", path))
        if path.split('/').all(|part| !matches!(part.trim(), "" | "." | "..")))
}

pub fn parse_localhost_path(path: &str) -> Option<(&str, &str)> {
    let trimmed = path.trim().trim_start_matches('/').trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }

    match trimmed.find('/') {
        Some(idx) => {
            let root = &trimmed[..idx];
            let remainder = &trimmed[idx + 1..];
            ALL_ROOTS.contains(&root).then_some((root, remainder))
        }
        None => ALL_ROOTS.contains(&trimmed).then_some((trimmed, "")),
    }
}

pub fn rooted_localhost_uri(path_or_uri: &str) -> Option<String> {
    if let Some((root, rest)) = parse_localhost_uri(path_or_uri) {
        return Some(if rest.is_empty() {
            format!("localhost://{}", root)
        } else {
            format!("localhost://{}/{}", root, rest)
        });
    }

    let (root, rest) = parse_localhost_path(path_or_uri)?;
    Some(if rest.is_empty() {
        format!("localhost://{}", root)
    } else {
        format!("localhost://{}/{}", root, rest)
    })
}

pub fn is_file_backed_root(root: &str) -> bool {
    FILE_BACKED_ROOTS.contains(&root)
}

pub fn is_plaintext_root(root: &str) -> bool {
    matches!(root, "MyWebSite" | "Public")
}

/// Roots a v2 read may name. The bridge and the localhost provider both use
/// this list, so the two processes cannot drift. MyWebSite stays on v1.
pub const V2_READ_ROOTS: &[&str] = &["Local", "Public", "Users"];

pub fn v2_read_offers(root: &str) -> bool {
    V2_READ_ROOTS.contains(&root)
}

pub fn file_backed_prefixes() -> Vec<String> {
    FILE_BACKED_ROOTS
        .iter()
        .map(|root| (*root).to_string())
        .collect()
}

/// Roots holding per-person protected data. Protected writes refuse a parent
/// anyone else can read, so these must be owner-only from the moment they
/// exist — and healed if an earlier boot created them with the process umask,
/// or no one on that Home can ever save protected state.
#[cfg(unix)]
const OWNER_ONLY_ROOTS: &[&str] = &["Users", "UsersAI"];

#[cfg(windows)]
pub fn ensure_file_backed_roots(_base_dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "protected localhost roots require owner-only Windows ACL support",
    ))
}

#[cfg(all(test, windows))]
#[test]
fn windows_refuses_roots_without_owner_only_acl() {
    let error = ensure_file_backed_roots(Path::new("unused-windows-root")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

#[cfg(unix)]
pub fn ensure_file_backed_roots(base_dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut created = Vec::new();
    for root in FILE_BACKED_ROOTS {
        let path = base_dir.join(root);
        std::fs::create_dir_all(&path)?;
        #[cfg(unix)]
        if OWNER_ONLY_ROOTS.contains(root) {
            use std::os::unix::fs::PermissionsExt;
            let metadata = std::fs::symlink_metadata(&path)?;
            if metadata.is_dir() && metadata.permissions().mode() & 0o077 != 0 {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        created.push(path);
    }
    Ok(created)
}

pub fn rooted_localhost_fs_path(base_dir: &Path, path_or_uri: &str) -> Option<PathBuf> {
    let (root, rest) = if path_or_uri.starts_with("localhost://") {
        parse_localhost_uri(path_or_uri)?
    } else {
        parse_localhost_path(path_or_uri)?
    };
    if !is_file_backed_root(root) {
        return None;
    }

    let mut path = base_dir.join(root);
    if !rest.is_empty() {
        for segment in rest.split('/') {
            if segment.is_empty() {
                continue;
            }
            if segment == "." || segment == ".." || segment.contains('\\') {
                return None;
            }
            path.push(segment);
        }
    }
    Some(path)
}

pub fn my_website_root_path(base_dir: &Path) -> PathBuf {
    rooted_localhost_fs_path(base_dir, MY_WEBSITE_URI).expect("MyWebSite must be file-backed")
}

pub fn publisher_root_path(base_dir: &Path) -> PathBuf {
    rooted_localhost_fs_path(base_dir, PUBLISHER_ROOT_URI).expect("Publisher root must exist")
}

pub fn publisher_artifacts_path(base_dir: &Path) -> PathBuf {
    publisher_root_path(base_dir).join("artifacts")
}

pub fn publisher_site_releases_root_path(base_dir: &Path) -> PathBuf {
    publisher_root_path(base_dir).join("SiteReleases")
}

pub fn publisher_release_head_path(base_dir: &Path) -> PathBuf {
    publisher_root_path(base_dir).join("release-head.json")
}

pub fn publisher_release_manifest_path(base_dir: &Path) -> PathBuf {
    publisher_root_path(base_dir).join("release.json")
}

/// Installed signed inputs belong to Runtime, independently of Publisher output.
pub fn installation_release_head_path(base_dir: &Path) -> PathBuf {
    base_dir.join("installation/release-head.json")
}

pub fn installation_release_manifest_path(base_dir: &Path) -> PathBuf {
    base_dir.join("installation/release.json")
}

pub fn publisher_install_script_path(base_dir: &Path) -> PathBuf {
    publisher_root_path(base_dir).join("install.sh")
}

pub fn publisher_publish_state_path(base_dir: &Path) -> PathBuf {
    publisher_root_path(base_dir).join("publish-state.json")
}

pub fn publisher_site_releases_dir(base_dir: &Path, target_uri: &str) -> PathBuf {
    publisher_site_releases_root_path(base_dir).join(sanitize_edge_state_name(target_uri))
}

pub fn publisher_site_release_path(
    base_dir: &Path,
    target_uri: &str,
    release_name: &str,
) -> PathBuf {
    publisher_site_releases_dir(base_dir, target_uri)
        .join(format!("{}.json", sanitize_edge_state_name(release_name)))
}

pub fn edge_root_path(base_dir: &Path) -> PathBuf {
    rooted_localhost_fs_path(base_dir, EDGE_ROOT_URI).expect("Edge root must exist")
}

pub fn edge_bindings_path(base_dir: &Path) -> PathBuf {
    edge_root_path(base_dir).join("Bindings")
}

pub fn edge_site_heads_path(base_dir: &Path) -> PathBuf {
    edge_root_path(base_dir).join("SiteHeads")
}

pub fn edge_release_channels_root_path(base_dir: &Path) -> PathBuf {
    edge_root_path(base_dir).join("ReleaseChannels")
}

pub fn edge_site_history_root_path(base_dir: &Path) -> PathBuf {
    edge_root_path(base_dir).join("SiteHistory")
}

pub fn edge_browser_apps_root_path(base_dir: &Path) -> PathBuf {
    edge_root_path(base_dir).join("BrowserApps")
}

pub fn sanitize_edge_state_name(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

pub fn sanitize_edge_binding_name(domain: &str) -> String {
    sanitize_edge_state_name(domain.trim().trim_end_matches('.'))
}

pub fn edge_binding_path(base_dir: &Path, domain: &str) -> PathBuf {
    edge_bindings_path(base_dir).join(format!("{}.json", sanitize_edge_binding_name(domain)))
}

pub fn edge_site_head_path(base_dir: &Path, target_uri: &str) -> PathBuf {
    edge_site_heads_path(base_dir).join(format!("{}.json", sanitize_edge_state_name(target_uri)))
}

pub fn edge_site_history_dir(base_dir: &Path, target_uri: &str) -> PathBuf {
    edge_site_history_root_path(base_dir).join(sanitize_edge_state_name(target_uri))
}

pub fn edge_release_channels_dir(base_dir: &Path, target_uri: &str) -> PathBuf {
    edge_release_channels_root_path(base_dir).join(sanitize_edge_state_name(target_uri))
}

pub fn edge_release_channel_path(base_dir: &Path, target_uri: &str, channel_name: &str) -> PathBuf {
    edge_release_channels_dir(base_dir, target_uri)
        .join(format!("{}.json", sanitize_edge_state_name(channel_name)))
}

pub fn edge_browser_app_path(base_dir: &Path, app_name: &str) -> PathBuf {
    edge_browser_apps_root_path(base_dir)
        .join(format!("{}.json", sanitize_edge_state_name(app_name)))
}

#[cfg(unix)]
pub fn private_dir(path: &Path, relative: &str, create: bool) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let refuse = |err: std::io::Error| {
        format!("provider start is refused: {relative} could not be created: {err}")
    };
    if create {
        if let Err(err) = std::fs::DirBuilder::new().mode(0o700).create(path) {
            if err.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(refuse(err));
            }
        }
    }
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .map_err(refuse)?;
    if unsafe { libc::fchmod(dir.as_raw_fd(), 0o700) } < 0 {
        return Err(refuse(std::io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_documents_of_the_system_folder_are_open_to_apps() {
        for closed in [
            "ElastOS",
            "localhost://ElastOS/Notes/a.txt",
            "ElastOS/./SystemServices/Wallet",
            "ElastOS//DocumentsOld/a",
        ] {
            assert!(is_closed_to_apps(closed), "{closed}");
        }
        for open in [
            "localhost://ElastOS/Documents",
            "ElastOS/Documents/a",
            "Public/ElastOS/a",
            "Local/a",
        ] {
            assert!(!is_closed_to_apps(open), "{open}");
        }
    }

    #[test]
    fn v2_read_roots_are_local_public_and_users() {
        assert_eq!(V2_READ_ROOTS, ["Local", "Public", "Users"]);
        assert!(v2_read_offers("Local"));
        assert!(v2_read_offers("Public"));
        assert!(v2_read_offers("Users"));
        assert!(!v2_read_offers("MyWebSite"));
        assert!(!v2_read_offers("UsersAI"));
    }

    #[test]
    fn test_parse_localhost_uri() {
        assert_eq!(
            parse_localhost_uri("localhost://Users/self/Documents"),
            Some(("Users", "self/Documents"))
        );
        assert_eq!(
            parse_localhost_uri("localhost://MyWebSite"),
            Some(("MyWebSite", ""))
        );
        assert_eq!(parse_localhost_uri("localhost://UnknownRoot/test"), None);
    }

    #[test]
    fn system_only_backends_cover_localhost_scheme() {
        assert!(is_system_only_backend_resource("localhost://ipfs/add"));
        assert!(is_system_only_backend_resource("localhost://net/stream"));
        assert!(is_system_only_backend_resource(
            "localhost://exit/open_stream"
        ));
        assert!(is_system_only_backend_resource("elastos://ipfs/add"));
        assert!(is_system_only_backend_resource(
            "localhost://exit:1/open_stream"
        ));
        assert!(!is_system_only_backend_resource("localhost://model/offers"));
        assert!(
            rooted_localhost_fs_path(Path::new("/tmp/home"), "localhost://model/offers").is_none()
        );
    }

    #[test]
    fn system_only_backends_close_disguised_localhost_paths() {
        for uri in [
            "localhost:///ipfs/*",
            "localhost://./net/*",
            "localhost://./exit/*",
            "localhost://IPFS/add",
            "localhost://NET/stream",
            "elastos://IPFS/add",
        ] {
            assert!(is_system_only_backend_resource(uri), "{uri}");
        }
    }

    #[test]
    fn local_service_uri_rejects_roots_and_network_names() {
        assert_eq!(
            parse_local_service_uri("localhost://model/offers"),
            Some(("model", "offers"))
        );
        assert_eq!(
            parse_local_service_uri("localhost://demo-service"),
            Some(("demo-service", ""))
        );
        for uri in [
            "localhost://Users/self/note.md",
            "localhost://users/self/note.md",
            "localhost://chain/esc/get_balance",
            "localhost://*",
            "elastos://model/offers",
            "localhost://Model/offers",
        ] {
            assert_eq!(parse_local_service_uri(uri), None, "{uri}");
        }
    }

    #[test]
    fn canonicalize_aliases_local_services_only() {
        let cases = [
            ("elastos://model/offers", "localhost://model/offers"),
            ("elastos://object/list", "localhost://object/list"),
            ("elastos://demo-bundle/ping", "localhost://demo-bundle/ping"),
            ("localhost://model/offers", "localhost://model/offers"),
            ("elastos://*", "elastos://*"),
            (
                "elastos://chain/esc/get_balance",
                "elastos://chain/esc/get_balance",
            ),
            ("elastos://peer/model", "elastos://peer/model"),
            ("elastos://carrier/dial", "elastos://carrier/dial"),
            (
                "elastos://exit:1/open_stream",
                "elastos://exit:1/open_stream",
            ),
            (
                "elastos://Users/self/note.md",
                "elastos://Users/self/note.md",
            ),
            (
                "elastos://users/self/note.md",
                "elastos://users/self/note.md",
            ),
            (
                "elastos://elastos/SystemServices",
                "elastos://elastos/SystemServices",
            ),
            ("elastos://webspaces/demo", "elastos://webspaces/demo"),
            ("elastos://exit/open_stream", "localhost://exit/open_stream"),
            ("elastos://home/contacts", "elastos://home/contacts"),
            (
                "elastos://home/contacts/ann",
                "localhost://home/contacts/ann",
            ),
            ("elastos://home/status", "localhost://home/status"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                canonicalize_resource_uri(input).as_ref(),
                expected,
                "{input}"
            );
        }
        let digest = format!("elastos://sha256:{}", "0".repeat(64));
        assert_eq!(canonicalize_resource_uri(&digest).as_ref(), digest);
    }

    #[test]
    fn canonicalize_resource_uri_splits_query_and_fragment() {
        assert_eq!(
            canonicalize_resource_uri("elastos://wallet?x").as_ref(),
            "localhost://wallet?x"
        );
        assert_eq!(
            canonicalize_resource_uri("elastos://wallet#x").as_ref(),
            "localhost://wallet#x"
        );
        for uri in ["elastos://*?x", "elastos://chain?x"] {
            assert_eq!(canonicalize_resource_uri(uri).as_ref(), uri);
        }
        assert_eq!(parse_local_service_uri("localhost://wallet?x"), None);
        assert_eq!(parse_local_service_uri("localhost://wallet#x"), None);
    }

    #[test]
    fn raw_and_dag_cbor_cidv1_names_are_not_local_services() {
        const RAW_CID: &str = "bafkreiexeojjebb246sivqmgnpofipuzhepe3t5c656s34piqcdkr5doxa";
        const DAG_CBOR_CID: &str = "bafyreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
        const DAG_PB_CID: &str = "bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy";

        for cid in [RAW_CID, DAG_CBOR_CID, DAG_PB_CID] {
            let elastos = format!("elastos://{cid}");
            assert_eq!(canonicalize_resource_uri(&elastos).as_ref(), elastos);
            assert_eq!(parse_local_service_uri(&format!("localhost://{cid}")), None);
            assert_eq!(
                parse_local_service_uri(&format!("localhost://{cid}/blob")),
                None
            );
        }

        let under = format!("baf{}", "a".repeat(46));
        assert_eq!(under.len(), 49);
        let under_uri = format!("elastos://{under}/ping");
        assert_eq!(
            canonicalize_resource_uri(&under_uri).as_ref(),
            format!("localhost://{under}/ping")
        );
        assert_eq!(
            parse_local_service_uri(&format!("localhost://{under}/ping"))
                .map(|(service, _)| service),
            Some(under.as_str())
        );
        let cutoff = format!("baf{}", "a".repeat(47));
        assert_eq!(cutoff.len(), 50);
        let cutoff_uri = format!("elastos://{cutoff}");
        assert_eq!(canonicalize_resource_uri(&cutoff_uri).as_ref(), cutoff_uri);
        assert_eq!(
            parse_local_service_uri(&format!("localhost://{cutoff}")),
            None
        );
        let ordinary = "m".repeat(50);
        let ordinary_uri = format!("elastos://{ordinary}/ping");
        assert_eq!(
            canonicalize_resource_uri(&ordinary_uri).as_ref(),
            format!("localhost://{ordinary}/ping")
        );
    }

    #[test]
    fn provider_prefix_follows_taxonomy_tables() {
        assert_eq!(canonical_provider_resource_prefix("model"), "localhost");
        assert_eq!(canonical_provider_resource_prefix("wallet"), "localhost");
        assert_eq!(canonical_provider_resource_prefix("chain"), "elastos");
        assert_eq!(canonical_provider_resource_prefix("peer"), "elastos");
        assert_eq!(canonical_provider_resource_prefix("content"), "elastos");
        assert_eq!(canonical_provider_resource_prefix("exit:2"), "elastos");
        assert!(is_localhost_root_name("WebSpaces"));
        assert!(is_localhost_root_name("users"));
        assert!(!is_localhost_root_name("model"));
        assert!(is_elastos_network_name("CHAIN"));
        assert!(!is_elastos_network_name("model"));
        assert!(LOCAL_SERVICE_NAMES.contains(&"did"));
        assert!(ELASTOS_NETWORK_NAMES.contains(&"availability"));
        for name in [
            "collaboration-custody",
            "collaboration-direct",
            "collaboration-profile",
            "messaging",
        ] {
            assert!(ELASTOS_NETWORK_NAMES.contains(&name), "{name}");
        }
        for name in ELASTOS_NETWORK_NAMES {
            assert_eq!(
                canonical_provider_resource_prefix(name),
                "elastos",
                "{name}"
            );
            let spelled = format!("elastos://{name}/probe");
            assert_eq!(
                canonicalize_resource_uri(&spelled).as_ref(),
                spelled,
                "{name}"
            );
            assert_eq!(
                parse_local_service_uri(&format!("localhost://{name}/probe")),
                None,
                "{name}"
            );
        }
    }

    #[test]
    fn the_general_call_reaches_a_closed_list_of_names() {
        for uri in [
            "localhost://Users/self/Documents/a.txt",
            "localhost://Local/Shared/a",
            "localhost://Public/a.pdf",
            "localhost://WebSpaces/Drive/a",
            "localhost://picker/selection",
            "elastos://picker/selection",
            "localhost://launch/opened",
            "localhost://object/list",
            "localhost://model/offers",
        ] {
            assert!(is_in_the_general_call(uri), "{uri}");
        }
        for uri in [
            "localhost://wallet/status",
            "localhost://chain/networks",
            "elastos://chain/esc/status",
            "localhost://did/get_did",
            "localhost://ipfs/cat",
            "localhost://net/http",
            "localhost://exit/quote",
            "localhost://browser-engine/launch",
            "localhost://content/fetch",
            "localhost://tunnel/start",
            "localhost://operator-drive-adapter/status",
            "localhost://messaging/inbox/send",
            "elastos://messaging/inbox/send",
            "elastos://home/library",
            "elastos://peer/list",
            "localhost://ElastOS/System/Auth",
            "localhost://MyWebSite/a",
            "https://example.org/a",
            "localhost://something-new/a",
            "localhost://",
            "",
        ] {
            assert!(!is_in_the_general_call(uri), "{uri}");
        }
    }

    #[test]
    fn a_name_has_one_spelling() {
        for (given, name) in [
            ("elastos://did/get_did", "localhost://did/get_did"),
            ("localhost://did/get_did", "localhost://did/get_did"),
            ("elastos://my-service/*", "localhost://my-service/*"),
            ("elastos://did?x", "localhost://did?x"),
            ("elastos://peer/did:key:z6Mk", "elastos://peer/did:key:z6Mk"),
            (
                "elastos://exit:1-2/open_stream",
                "elastos://exit:1-2/open_stream",
            ),
            ("elastos://sha256:0a", "elastos://sha256:0a"),
            (
                "elastos://QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG/a",
                "elastos://QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG/a",
            ),
            (
                "localhost://Users/self/A b/../é",
                "localhost://Users/self/A b/../é",
            ),
            ("localhost://", "localhost://"),
            ("localhost://*", "localhost://*"),
            ("https://did/get_did", "https://did/get_did"),
        ] {
            assert_eq!(
                canonical_resource_name(given).as_deref(),
                Ok(name),
                "{given}"
            );
            assert_eq!(canonical_resource_name(name).as_deref(), Ok(name), "{name}");
        }
        for (asked, name, answer) in [
            (
                "elastos://launch/content/a",
                "localhost://launch/content/a",
                "elastos://launch/content/a",
            ),
            (
                "localhost://did/*",
                "localhost://did/get_did",
                "localhost://did/get_did",
            ),
            (
                "elastos://did/*",
                "localhost://Users/a",
                "localhost://Users/a",
            ),
            ("elastos://did/*", "elastos://chain/x", "elastos://chain/x"),
        ] {
            assert_eq!(spelled_as(asked, name), answer);
        }
        for odd in [
            "elastos://Did/get_did",
            "localhost://DID/get_did",
            "elastos://PEER/x",
            "elastos://d\u{131}d/get_did",
            "localhost://d\u{456}d/get_did",
            "elastos://./did/get_did",
            "elastos://../did/get_did",
            "elastos:///did/get_did",
            "localhost://./did/get_did",
            "localhost://users/a",
            "elastos://localhost/did",
            "elastos://localhost:did/x",
            "elastos://ElastOS/x",
        ] {
            assert!(canonical_resource_name(odd).is_err(), "{odd}");
        }
        for (uri, name) in [
            ("localhost://did/*", Some("did")),
            ("elastos://did?x", Some("did")),
            ("localhost://WebSpaces/*", None),
            ("localhost://*", None),
            ("localhost://", None),
        ] {
            assert_eq!(service_name(uri), name, "{uri}");
        }
    }

    #[test]
    fn test_rooted_localhost_uri() {
        assert_eq!(
            rooted_localhost_uri("Users/self/.AppData/LocalHost/Chat/history.json"),
            Some("localhost://Users/self/.AppData/LocalHost/Chat/history.json".to_string())
        );
        assert_eq!(
            rooted_localhost_uri("localhost://Public/demo.txt"),
            Some("localhost://Public/demo.txt".to_string())
        );
        assert_eq!(rooted_localhost_uri("chat/history.json"), None);
    }

    #[test]
    fn test_rooted_localhost_fs_path() {
        let base = Path::new("/tmp/elastos");
        assert_eq!(
            rooted_localhost_fs_path(base, "localhost://ElastOS/SystemServices/Publisher").unwrap(),
            PathBuf::from("/tmp/elastos/ElastOS/SystemServices/Publisher")
        );
        assert_eq!(
            rooted_localhost_fs_path(base, "Users/self/Documents").unwrap(),
            PathBuf::from("/tmp/elastos/Users/self/Documents")
        );
        assert!(rooted_localhost_fs_path(base, "localhost://Public/../Users").is_none());
    }

    #[test]
    fn test_edge_binding_path() {
        let base = Path::new("/tmp/elastos");
        assert_eq!(
            edge_binding_path(base, "Elastos.ElacityLabs.com:443"),
            PathBuf::from(
                "/tmp/elastos/ElastOS/SystemServices/Edge/Bindings/elastos.elacitylabs.com_443.json"
            )
        );
    }

    #[test]
    fn test_edge_site_head_path() {
        let base = Path::new("/tmp/elastos");
        assert_eq!(
            edge_site_head_path(base, "localhost://MyWebSite"),
            PathBuf::from(
                "/tmp/elastos/ElastOS/SystemServices/Edge/SiteHeads/localhost___mywebsite.json"
            )
        );
    }

    #[test]
    fn test_edge_site_history_dir() {
        let base = Path::new("/tmp/elastos");
        assert_eq!(
            edge_site_history_dir(base, "localhost://MyWebSite"),
            PathBuf::from(
                "/tmp/elastos/ElastOS/SystemServices/Edge/SiteHistory/localhost___mywebsite"
            )
        );
    }

    #[test]
    fn test_edge_release_channel_path() {
        let base = Path::new("/tmp/elastos");
        assert_eq!(
            edge_release_channel_path(base, "localhost://MyWebSite", "live"),
            PathBuf::from(
                "/tmp/elastos/ElastOS/SystemServices/Edge/ReleaseChannels/localhost___mywebsite/live.json"
            )
        );
    }

    #[test]
    fn test_edge_browser_app_path() {
        let base = Path::new("/tmp/elastos");
        assert_eq!(
            edge_browser_app_path(base, "demo-app"),
            PathBuf::from("/tmp/elastos/ElastOS/SystemServices/Edge/BrowserApps/demo-app.json")
        );
    }

    #[cfg(unix)]
    #[test]
    fn ensure_private_directory_is_0700_and_does_not_follow_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let held = tempfile::tempdir().unwrap();
        let mode = |path: &Path| {
            std::fs::symlink_metadata(path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        let existing = held.path().join("existing");
        std::fs::create_dir(&existing).unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o755)).unwrap();
        private_dir(&existing, "ElastOS/System", false).unwrap();
        assert_eq!(mode(&existing), 0o700);
        let fresh = held.path().join("fresh");
        private_dir(&fresh, "ElastOS/System", true).unwrap();
        assert_eq!(mode(&fresh), 0o700);
        std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o755)).unwrap();
        private_dir(&fresh, "ElastOS/System", true).unwrap();
        assert_eq!(mode(&fresh), 0o700);
        let target = held.path().join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        let link = held.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let refused = private_dir(&link, "ElastOS/System", false).unwrap_err();
        assert!(
            refused.contains("provider start is refused"),
            "a link was followed or accepted: {refused}"
        );
        assert_eq!(mode(&target), 0o755);
    }

    #[test]
    fn test_publisher_site_release_path() {
        let base = Path::new("/tmp/elastos");
        assert_eq!(
            publisher_site_release_path(base, "localhost://MyWebSite", "weekend-demo"),
            PathBuf::from(
                "/tmp/elastos/ElastOS/SystemServices/Publisher/SiteReleases/localhost___mywebsite/weekend-demo.json"
            )
        );
    }
}
