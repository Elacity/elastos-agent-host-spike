use super::*;

pub(super) fn carrier_local_holder_announcements_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir
        .join("ElastOS")
        .join("SystemServices")
        .join("Content")
        .join("local-holder-announcements.json")
}

pub(super) fn load_local_holder_announcements(
    data_dir: &std::path::Path,
) -> Vec<LocalHolderAnnouncement> {
    let path = carrier_local_holder_announcements_path(data_dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    let Ok(store) = serde_json::from_slice::<LocalHolderAnnouncementStore>(&bytes) else {
        debug!(
            "carrier local holder announcements decode failed: {}",
            path.display()
        );
        return Vec::new();
    };
    if store.schema != CARRIER_LOCAL_HOLDER_ANNOUNCEMENTS_SCHEMA {
        debug!(
            "carrier local holder announcements schema mismatch at {}: {}",
            path.display(),
            store.schema
        );
        return Vec::new();
    }
    store
        .holders
        .into_iter()
        .filter(|holder| validate_content_cid(&holder.cid).is_ok())
        .take(MAX_TOPICS)
        .collect()
}

fn save_local_holder_announcements(
    data_dir: &std::path::Path,
    store: &LocalHolderAnnouncementStore,
) -> Result<()> {
    let path = carrier_local_holder_announcements_path(data_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(store)?;
    Ok(elastos_common::durable_file::replace(&path, &bytes, None)?)
}

pub(super) fn record_local_holder_announcement(
    data_dir: &std::path::Path,
    announcement: LocalHolderAnnouncement,
) -> Result<()> {
    if validate_content_cid(&announcement.cid).is_err() {
        anyhow::bail!("local holder announcement requires a valid CID");
    }
    let mut holders = load_local_holder_announcements(data_dir);
    holders.retain(|holder| holder.cid != announcement.cid);
    holders.push(announcement);
    if holders.len() > MAX_TOPICS {
        let drop_count = holders.len() - MAX_TOPICS;
        holders.drain(0..drop_count);
    }
    save_local_holder_announcements(
        data_dir,
        &LocalHolderAnnouncementStore {
            schema: CARRIER_LOCAL_HOLDER_ANNOUNCEMENTS_SCHEMA.to_string(),
            holders,
        },
    )
}

pub(super) fn forget_local_holder_announcement(
    data_dir: &std::path::Path,
    cid: &str,
) -> Result<()> {
    let mut holders = load_local_holder_announcements(data_dir);
    let before = holders.len();
    holders.retain(|holder| holder.cid != cid);
    if holders.len() == before {
        return Ok(());
    }
    save_local_holder_announcements(
        data_dir,
        &LocalHolderAnnouncementStore {
            schema: CARRIER_LOCAL_HOLDER_ANNOUNCEMENTS_SCHEMA.to_string(),
            holders,
        },
    )
}
