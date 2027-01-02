//! The same free-space reading for System, Inbox and the upload reserve.
//! Only opening Storage walks Trash. Library and Models own removal.
use super::*;
use elastos_common::held_path::{HeldName, NameKind};
use std::path::Path;

#[derive(Serialize)]
pub(super) struct Space {
    total: u64,
    available: u64,
    usable: u64,
    level: &'static str,
}

fn measured(total: u64, available: u64) -> Option<Space> {
    if total == 0 || available > total {
        return None;
    }
    let usable = available.saturating_sub(elastos_common::FREE_SPACE_RESERVE_BYTES);
    let level = if usable == 0 {
        "full"
    } else if available < 10_000_000_000 {
        "low"
    } else {
        "fine"
    };
    Some(Space {
        total,
        available,
        usable,
        level,
    })
}

pub(super) fn space(dir: &Path) -> Option<Space> {
    let (total, available, _) = crate::install_transaction::disk_space_with_unit(dir).ok()?;
    measured(total.try_into().ok()?, available.try_into().ok()?)
}

fn trash_bytes(dir: &Path, root: &str) -> Option<u64> {
    let trash =
        elastos_common::localhost::rooted_localhost_fs_path(dir, &format!("{root}/.Trash"))?;
    // Who has never kept a file here has no folder of their own yet, and an empty Trash.
    if std::fs::symlink_metadata(&trash)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Some(0);
    }
    let mut folders = vec![trash.strip_prefix(dir).ok()?.to_owned()];
    let mut bytes = 0u64;
    let mut budget = 100_000usize;
    while let Some(path) = folders.pop() {
        let folder = HeldName::hold(dir, &path).ok()?;
        if folder.kind().ok()?.is_none() {
            continue;
        }
        for entry in folder.entries().ok()? {
            budget = budget.checked_sub(1)?;
            match entry.kind {
                NameKind::Folder => folders.push(path.join(entry.name)),
                NameKind::File => bytes = bytes.checked_add(entry.size)?,
                _ => {}
            }
        }
    }
    Some(bytes)
}

pub(super) async fn read(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[SYSTEM_CAPSULE_ID]) {
            Ok(value) => value,
            Err(error) => return system_error_response(error),
        };
    let context = authority.home_launch_context();
    let root = context.root().localhost_root().to_string();
    #[cfg(unix)]
    let has_store = state.provider_registry.is_some();
    #[cfg(unix)]
    let admin = require_admin_principal(&state.data_dir, &context).is_ok();
    let dir = state.data_dir.clone();
    let Some(space) = space(&dir) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let read = tokio::task::spawn_blocking(move || {
        let mut view = serde_json::json!(space);
        view["trash"] = serde_json::json!(trash_bytes(&dir, &root));
        #[cfg(unix)]
        if admin {
            if let Ok((size, busy)) =
                crate::api::capsule_inventory::preparation::storage_usage(&dir)
            {
                view["models"] = size.into();
                view["cache_available"] =
                    (has_store && !busy && dir.join("ipfs-repo/blocks").is_dir()).into();
            }
        }
        view
    })
    .await;
    match read {
        Ok(view) => (
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(view),
        )
            .into_response(),
        _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

pub(super) async fn check(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    copies(&state, &headers, false).await
}

pub(super) async fn clear(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(choice): Json<serde_json::Value>,
) -> Response {
    if choice != serde_json::json!({"clear":true}) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    copies(&state, &headers, true).await
}

async fn copies(state: &GatewayState, headers: &HeaderMap, clear: bool) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, headers, &[SYSTEM_CAPSULE_ID]) {
            Ok(value) => value,
            Err(error) => return system_error_response(error),
        };
    if require_admin_principal(&state.data_dir, &authority.home_launch_context()).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(registry) = state
        .provider_registry
        .as_ref()
        .filter(|_| state.data_dir.join("ipfs-repo/blocks").is_dir())
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    #[cfg(unix)]
    let guard = {
        use crate::api::capsule_inventory::preparation::storage_guard;
        let dir = &state.data_dir;
        let guard = match storage_guard(dir, clear) {
            // The first Clear makes the file of its lock, and a full disk has no room
            // for it. Work that goes on refuses before the kept room is given up.
            Err(error) if clear && crate::library::is_full_disk(&error) => {
                storage_guard(dir, false).and_then(|_| {
                    crate::disk_reserve::give_up_when_full(dir);
                    storage_guard(dir, clear)
                })
            }
            guard => guard,
        };
        match guard {
            Ok(guard) => guard,
            Err(_) => return StatusCode::CONFLICT.into_response(),
        }
    };
    let result = if clear {
        crate::disk_reserve::give_up_when_full(&state.data_dir);
        // The bridge finishes a dispatched request even if the HTTP caller leaves.
        // Keep the collection lock with that work until the provider answers.
        let registry = Arc::clone(registry);
        let dir = state.data_dir.clone();
        let Ok(result) = tokio::spawn(async move {
            #[cfg(unix)]
            let _guard = guard;
            let result = registry.spare_local_ipfs_content(clear).await;
            crate::disk_reserve::keep(&dir);
            result
        })
        .await
        else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        result
    } else {
        registry.spare_local_ipfs_content(clear).await
    };
    match result {
        Ok(bytes) => (
            [(CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({"bytes":bytes})),
        )
            .into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

// Repeated polls share one notice. Keep acknowledgements in memory so
// reading it works even when there is no room left for a write.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, Mutex};

struct Warning {
    level: &'static str,
    since: u64,
    readers: BTreeSet<String>,
}
static WARNINGS: LazyLock<Mutex<BTreeMap<std::path::PathBuf, Warning>>> =
    LazyLock::new(Mutex::default);

pub(super) fn notice(dir: &Path, principal: &str) -> Option<HomeNotificationEntrySummary> {
    warning(dir, principal, space(dir)?.level)
}

fn warning(
    dir: &Path,
    principal: &str,
    level: &'static str,
) -> Option<HomeNotificationEntrySummary> {
    let mut warnings = WARNINGS.lock().ok()?;
    if level == "fine" {
        warnings.remove(dir);
        return None;
    }
    let current = warnings.entry(dir.to_owned()).or_insert_with(|| Warning {
        level,
        since: now_ts(),
        readers: BTreeSet::new(),
    });
    if current.level != level {
        current.since = now_ts();
        current.level = level;
        if level == "full" {
            current.readers.clear();
        }
    }
    Some(HomeNotificationEntrySummary {
        id: format!("home-storage:{level}"),
        source_app: SYSTEM_CAPSULE_ID.into(),
        kind: "home_storage_low".into(),
        title: if level == "full" {
            say!("server.storage_full")
        } else {
            say!("server.storage_low")
        }
        .into(),
        body: say!("server.storage_help").into(),
        severity: "info".into(),
        created_at: current.since,
        read: current.readers.contains(principal),
        ..Default::default()
    })
}

pub(super) fn mark_read(dir: &Path, principal: &str, id: &str, seen: Option<u64>) -> bool {
    let Ok(mut warnings) = WARNINGS.lock() else {
        return false;
    };
    let Some(current) = warnings.get_mut(dir) else {
        return false;
    };
    id.strip_prefix("home-storage:") == Some(current.level)
        && seen.is_none_or(|when| when == current.since)
        && current.readers.insert(principal.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_space_warns_once_per_person_then_again_at_the_reserve() {
        let dir = tempfile::tempdir().unwrap();
        let card = |who, level| warning(dir.path(), who, level).unwrap();
        let low = card("a", "low");
        assert!(!low.read);
        assert!(mark_read(dir.path(), "a", &low.id, Some(low.created_at)));
        assert!(card("a", "low").read);
        assert!(!card("b", "low").read);
        assert!(!card("a", "full").read);
        assert!(!mark_read(dir.path(), "a", &low.id, Some(low.created_at)));
        assert!(warning(dir.path(), "a", "fine").is_none());
        assert!(!card("a", "low").read);
    }

    #[test]
    fn storage_warns_before_an_upload_and_uses_its_reserve() {
        let total = 20_000_000_000;
        let reserve = elastos_common::FREE_SPACE_RESERVE_BYTES;
        assert!(measured(0, 0).is_none());
        assert!(measured(total, total + 1).is_none());
        assert_eq!(measured(total, 10_000_000_000).unwrap().level, "fine");
        for left in [reserve - 1, reserve, reserve + 1, 9_999_999_999] {
            let space = measured(total, left).unwrap();
            assert_eq!(space.level, if left <= reserve { "full" } else { "low" });
            if left >= reserve {
                assert!(
                    elastos_common::require_free_space(left.into(), space.usable.into()).is_ok()
                );
            }
            assert!(
                elastos_common::require_free_space(left.into(), (space.usable + 1).into()).is_err()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn storage_counts_only_this_trash_and_leaves_it_intact() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::auth::principal_localhost_root("person:storage");
        let trash = elastos_common::localhost::rooted_localhost_fs_path(
            dir.path(),
            &format!("{root}/.Trash"),
        )
        .unwrap();
        assert_eq!(trash_bytes(dir.path(), &root), Some(0));
        std::fs::create_dir_all(trash.join("album")).unwrap();
        let photo = trash.join("album/a.jpg");
        std::fs::write(&photo, b"photo").unwrap();
        std::os::unix::fs::symlink(&photo, trash.join("link")).unwrap();
        assert_eq!(trash_bytes(dir.path(), &root), Some(5));
        assert_eq!(std::fs::read(photo).unwrap(), b"photo");
    }
}
