use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use sha2::Digest;

use elastos_common::durable_file;
use elastos_common::localhost::{
    edge_binding_path, edge_release_channel_path, edge_release_channels_dir, edge_site_head_path,
    edge_site_history_dir, my_website_root_path, publisher_site_release_path,
    publisher_site_releases_dir, rooted_localhost_fs_path, sanitize_edge_state_name,
    MY_WEBSITE_URI,
};
use elastos_runtime::provider::{BridgeProviderConfig, ProviderBridge};
use elastos_server::crypto::domain_separated_sign;
use elastos_server::shares::load_or_create_share_key;
use elastos_server::sources::default_data_dir;

const DEFAULT_SITE_MODE: &str = "local";
const DEFAULT_SITE_ADDR: &str = "127.0.0.1:8081";
const SITE_HEAD_DOMAIN: &str = "elastos.site.head.v1";
const SITE_RELEASE_DOMAIN: &str = "elastos.site.release.v1";
const SITE_CHANNEL_DOMAIN: &str = "elastos.site.channel.v1";

#[derive(Debug, Serialize)]
struct SiteDomainBinding {
    domain: String,
    target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SiteHeadPayload {
    schema: String,
    target: String,
    #[serde(default)]
    bundle_cid: Option<String>,
    #[serde(default)]
    release_name: Option<String>,
    #[serde(default)]
    channel_name: Option<String>,
    content_digest: String,
    entry_count: u64,
    total_bytes: u64,
    activated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SiteHeadEnvelope {
    payload: SiteHeadPayload,
    signature: String,
    signer_did: String,
}

#[derive(Debug)]
struct SiteDigest {
    digest_hex: String,
    entry_count: u64,
    total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SiteReleaseRecord {
    schema: String,
    target: String,
    release_name: String,
    bundle_cid: String,
    content_digest: String,
    entry_count: u64,
    total_bytes: u64,
    published_at: u64,
}

#[derive(Debug, Serialize)]
struct SiteReleaseEntry {
    release_name: String,
    bundle_cid: String,
    content_digest: String,
    published_at: u64,
    active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SiteReleaseChannelRecord {
    schema: String,
    target: String,
    channel_name: String,
    release_name: String,
    bundle_cid: String,
    promoted_at: u64,
}

#[derive(Debug, Serialize)]
struct SiteReleaseChannelEntry {
    channel_name: String,
    release_name: String,
    bundle_cid: String,
    promoted_at: u64,
    active: bool,
}

#[derive(Debug, Serialize)]
struct SiteHeadHistoryEntry {
    release_name: Option<String>,
    channel_name: Option<String>,
    bundle_cid: Option<String>,
    content_digest: String,
    activated_at: u64,
    signer_did: String,
    current: bool,
}

#[derive(Debug, Default, Deserialize)]
struct TunnelStatus {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    running: bool,
    #[serde(default)]
    last_log: Option<String>,
}

struct TunnelBridge {
    bridge: ProviderBridge,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SiteStatus {
    #[serde(default)]
    local_url: Option<String>,
}

struct SiteBridge {
    bridge: ProviderBridge,
}

impl SiteBridge {
    async fn start(&self, addr: &str) -> anyhow::Result<SiteStatus> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "start",
                "addr": addr,
            }))
            .await
            .map_err(|e| anyhow::anyhow!("site-provider bridge error: {}", e))?;
        parse_site_status_response(resp, "start")
    }

    async fn shutdown(&self) -> anyhow::Result<()> {
        self.bridge
            .send_raw(&serde_json::json!({ "op": "shutdown" }))
            .await
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!("site-provider shutdown failed: {}", e))
    }
}

impl TunnelBridge {
    async fn start(&self, target: &str) -> anyhow::Result<TunnelStatus> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "start",
                "target": target,
            }))
            .await
            .map_err(|e| anyhow::anyhow!("tunnel-provider bridge error: {}", e))?;
        parse_tunnel_status_response(resp, "start")
    }

    async fn status(&self) -> anyhow::Result<TunnelStatus> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({ "op": "status" }))
            .await
            .map_err(|e| anyhow::anyhow!("tunnel-provider bridge error: {}", e))?;
        parse_tunnel_status_response(resp, "status")
    }

    async fn shutdown(&self) -> anyhow::Result<()> {
        self.bridge
            .send_raw(&serde_json::json!({ "op": "stop" }))
            .await
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!("tunnel-provider shutdown failed: {}", e))
    }
}

pub(crate) fn parse_public_site_uri(uri: &str) -> Option<String> {
    if uri == MY_WEBSITE_URI {
        return Some(String::new());
    }
    let rest = uri.strip_prefix(&format!("{}/", MY_WEBSITE_URI))?;
    Some(rest.trim_matches('/').to_string())
}

pub(crate) async fn open_public_site(
    subpath: String,
    addr: String,
    browser: bool,
) -> anyhow::Result<()> {
    serve_site_impl(
        DEFAULT_SITE_MODE,
        &addr,
        None,
        browser,
        60,
        if subpath.is_empty() {
            None
        } else {
            Some(subpath.as_str())
        },
    )
    .await
}

pub(crate) async fn run(cmd: crate::SiteCommand) -> anyhow::Result<()> {
    match cmd {
        crate::SiteCommand::Stage { source } => stage_site(&source)?,
        crate::SiteCommand::Path => print_site_path()?,
        crate::SiteCommand::Publish { target, release } => {
            publish_site(target.as_deref(), release.as_deref()).await?;
        }
        crate::SiteCommand::Releases { target, json } => {
            print_site_releases(target.as_deref(), json)?;
        }
        crate::SiteCommand::Channels { target, json } => {
            print_site_channels(target.as_deref(), json)?;
        }
        crate::SiteCommand::History { target, json } => {
            print_site_history(target.as_deref(), json)?;
        }
        crate::SiteCommand::Activate {
            target,
            release,
            channel,
        } => {
            activate_site(target.as_deref(), release.as_deref(), channel.as_deref()).await?;
        }
        crate::SiteCommand::Rollback { revision, target } => {
            rollback_site(revision.as_deref(), target.as_deref())?;
        }
        crate::SiteCommand::BindDomain { domain, target } => {
            bind_domain(&domain, target.as_deref())?;
        }
        crate::SiteCommand::Promote {
            channel,
            release,
            target,
        } => {
            promote_site_release(&channel, &release, target.as_deref())?;
        }
        crate::SiteCommand::Serve {
            mode,
            addr,
            domain,
            browser,
            public_timeout,
        } => {
            serve_site_impl(
                &mode,
                &addr,
                domain.as_deref(),
                browser,
                public_timeout,
                None,
            )
            .await?;
        }
    }

    Ok(())
}

fn site_root_dir() -> PathBuf {
    my_website_root_path(&default_data_dir())
}

fn ensure_site_root() -> anyhow::Result<()> {
    let root = site_root_dir();
    fs::create_dir_all(&root)?;
    Ok(())
}

fn validate_site_path(site_path: &Path) -> anyhow::Result<()> {
    if !site_path.exists() {
        anyhow::bail!(
            say!("cli.site_not_staged_at_site_path_run_elastos_site"),
            site_path = site_path.display()
        );
    }

    if !site_path.join("index.html").exists() {
        anyhow::bail!("site root {} is missing index.html", site_path.display());
    }

    Ok(())
}

fn stage_site(source: &Path) -> anyhow::Result<()> {
    ensure_site_root()?;

    if !source.exists() {
        anyhow::bail!("source does not exist: {}", source.display());
    }
    if !source.is_dir() {
        anyhow::bail!(
            "site source must be a directory containing index.html: {}",
            source.display()
        );
    }
    if !source.join("index.html").exists() {
        anyhow::bail!("site source is missing index.html: {}", source.display());
    }

    let dest = site_root_dir();
    atomic_copy_dir(source, &dest)?;

    tell!("cli.staged_mywebsite");
    tell!(
        "cli.local_root_my_website_uri",
        my_website_uri = MY_WEBSITE_URI
    );
    tell!("cli.path_dest", dest = dest.display());
    tell!("cli.serve_elastos_site_serve");
    Ok(())
}

fn print_site_path() -> anyhow::Result<()> {
    let path = site_root_dir();
    tell!(
        "cli.site_root_my_website_uri",
        my_website_uri = MY_WEBSITE_URI
    );
    tell!("cli.path_path", path = path.display());
    if !path.exists() {
        tell!("cli.staged_no");
        tell!("cli.hint_elastos_site_stage");
        return Ok(());
    }
    if !path.join("index.html").exists() {
        tell!("cli.staged_incomplete_missing_index_html");
        tell!("cli.hint_elastos_site_stage");
        return Ok(());
    }
    tell!("cli.staged_yes");
    if let Some(head) = load_site_head(MY_WEBSITE_URI)? {
        tell!("cli.active_yes");
        if let Some(channel_name) = head.payload.channel_name.as_deref() {
            tell!("cli.channel_channel_name", channel_name = channel_name);
        }
        if let Some(release_name) = head.payload.release_name.as_deref() {
            tell!("cli.release_release_name", release_name = release_name);
        }
        if let Some(bundle_cid) = head.payload.bundle_cid.as_deref() {
            tell!("cli.cid_bundle_cid", bundle_cid = bundle_cid);
        }
        tell!(
            "cli.digest_content_digest",
            content_digest = head.payload.content_digest
        );
        tell!("cli.signer_signer_did_2", signer_did = head.signer_did);
        let history = load_site_history(MY_WEBSITE_URI)?;
        tell!("cli.history_history_activations", history = history.len());
    } else {
        tell!("cli.active_no");
    }
    Ok(())
}

fn current_unix_millis() -> anyhow::Result<u64> {
    let millis = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    u64::try_from(millis).map_err(|_| anyhow::anyhow!("system time overflow"))
}

fn normalize_release_name(name: &str) -> anyhow::Result<String> {
    let name = name.trim().to_ascii_lowercase();
    if name.is_empty() {
        anyhow::bail!("release name must not be empty");
    }
    if name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
    {
        Ok(name)
    } else {
        anyhow::bail!("release name contains unsupported characters: {}", name);
    }
}

fn normalize_channel_name(name: &str) -> anyhow::Result<String> {
    normalize_release_name(name)
}

async fn publish_site(target: Option<&str>, release: Option<&str>) -> anyhow::Result<()> {
    let (target, target_path) = resolve_site_target(target)?;
    let (bundle_cid, digest) = publish_site_bundle(&target_path).await?;
    let mut published = None;
    if let Some(release) = release {
        let release = normalize_release_name(release)?;
        let record = SiteReleaseRecord {
            schema: SITE_RELEASE_DOMAIN.to_string(),
            target: target.clone(),
            release_name: release.clone(),
            bundle_cid: bundle_cid.clone(),
            content_digest: format!("sha256:{}", digest.digest_hex),
            entry_count: digest.entry_count,
            total_bytes: digest.total_bytes,
            published_at: current_unix_millis()?,
        };
        let release_path = write_site_release(&target, &record)?;
        published = Some((record, release_path));
    }

    tell!("cli.published_site");
    tell!("cli.target_target", target = target);
    tell!("cli.cid_bundle_cid_2", bundle_cid = bundle_cid);
    tell!("cli.uri_elastos_bundle_cid", bundle_cid = bundle_cid);
    tell!(
        "cli.digest_sha256_digest_hex",
        digest_hex = digest.digest_hex
    );
    if let Some((record, release_path)) = published {
        tell!(
            "cli.release_release_name_2",
            release_name = record.release_name
        );
        tell!(
            "cli.state_release_path",
            release_path = release_path.display()
        );
    }
    Ok(())
}

async fn activate_site(
    target: Option<&str>,
    release: Option<&str>,
    channel: Option<&str>,
) -> anyhow::Result<()> {
    let target = resolve_site_target_uri(target)?;
    if release.is_some() && channel.is_some() {
        anyhow::bail!(say!("cli.choose_either_release_or_channel_not_both"));
    }

    let payload = if let Some(channel_name) = channel {
        let channel = load_site_channel(&target, channel_name)?;
        let release = load_site_release(&target, &channel.release_name)?;
        SiteHeadPayload {
            schema: SITE_HEAD_DOMAIN.to_string(),
            target: target.clone(),
            bundle_cid: Some(release.bundle_cid.clone()),
            release_name: Some(release.release_name.clone()),
            channel_name: Some(channel.channel_name.clone()),
            content_digest: release.content_digest.clone(),
            entry_count: release.entry_count,
            total_bytes: release.total_bytes,
            activated_at: current_unix_millis()?,
        }
    } else if let Some(release) = release {
        let release = load_site_release(&target, release)?;
        SiteHeadPayload {
            schema: SITE_HEAD_DOMAIN.to_string(),
            target: target.clone(),
            bundle_cid: Some(release.bundle_cid.clone()),
            release_name: Some(release.release_name.clone()),
            channel_name: None,
            content_digest: release.content_digest.clone(),
            entry_count: release.entry_count,
            total_bytes: release.total_bytes,
            activated_at: current_unix_millis()?,
        }
    } else {
        let (_, target_path) = resolve_site_target(Some(&target))?;
        let (bundle_cid, digest) = publish_site_bundle(&target_path).await?;
        SiteHeadPayload {
            schema: SITE_HEAD_DOMAIN.to_string(),
            target: target.clone(),
            bundle_cid: Some(bundle_cid.clone()),
            release_name: None,
            channel_name: None,
            content_digest: format!("sha256:{}", digest.digest_hex),
            entry_count: digest.entry_count,
            total_bytes: digest.total_bytes,
            activated_at: current_unix_millis()?,
        }
    };
    let envelope = write_site_head(&target, payload)?;
    let head_path = edge_site_head_path(&default_data_dir(), &target);

    tell!("cli.activated_site");
    tell!("cli.target_target", target = target);
    if let Some(channel_name) = envelope.payload.channel_name.as_deref() {
        tell!("cli.channel_channel_name_2", channel_name = channel_name);
    }
    if let Some(release_name) = envelope.payload.release_name.as_deref() {
        tell!("cli.release_release_name_2", release_name = release_name);
    }
    if let Some(bundle_cid) = envelope.payload.bundle_cid.as_deref() {
        tell!("cli.cid_bundle_cid_2", bundle_cid = bundle_cid);
    }
    tell!(
        "cli.digest_content_digest_2",
        content_digest = envelope.payload.content_digest
    );
    tell!("cli.signer_signer_did_3", signer_did = envelope.signer_did);
    tell!("cli.state_head_path", head_path = head_path.display());
    Ok(())
}

fn print_site_channels(target: Option<&str>, json: bool) -> anyhow::Result<()> {
    let target = resolve_site_target_uri(target)?;
    let current = load_site_head(&target)?;
    let rows: Vec<SiteReleaseChannelEntry> = load_site_channels(&target)?
        .into_iter()
        .map(|channel| SiteReleaseChannelEntry {
            active: current.as_ref().is_some_and(|head| {
                head.payload.channel_name.as_deref() == Some(channel.channel_name.as_str())
                    && head.payload.release_name.as_deref() == Some(channel.release_name.as_str())
                    && head.payload.bundle_cid.as_deref() == Some(channel.bundle_cid.as_str())
            }),
            channel_name: channel.channel_name,
            release_name: channel.release_name,
            bundle_cid: channel.bundle_cid,
            promoted_at: channel.promoted_at,
        })
        .collect();

    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    if rows.is_empty() {
        tell!("cli.no_site_release_channels_for_target", target = target);
        return Ok(());
    }

    tell!("cli.site_release_channels");
    tell!("cli.target_target", target = target);
    for row in rows {
        let marker = if row.active { "*" } else { " " };
        println!(
            "{} {}  {:<12}  {:<18}  {}",
            marker, row.promoted_at, row.channel_name, row.release_name, row.bundle_cid
        );
    }
    Ok(())
}

fn print_site_releases(target: Option<&str>, json: bool) -> anyhow::Result<()> {
    let target = resolve_site_target_uri(target)?;
    let current = load_site_head(&target)?;
    let rows: Vec<SiteReleaseEntry> = load_site_releases(&target)?
        .into_iter()
        .map(|release| SiteReleaseEntry {
            active: current.as_ref().is_some_and(|head| {
                head.payload.release_name.as_deref() == Some(release.release_name.as_str())
                    && head.payload.bundle_cid.as_deref() == Some(release.bundle_cid.as_str())
            }),
            release_name: release.release_name,
            bundle_cid: release.bundle_cid,
            content_digest: release.content_digest,
            published_at: release.published_at,
        })
        .collect();

    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    if rows.is_empty() {
        tell!("cli.no_named_site_releases_for_target", target = target);
        return Ok(());
    }

    tell!("cli.named_site_releases");
    tell!("cli.target_target", target = target);
    for row in rows {
        let marker = if row.active { "*" } else { " " };
        println!(
            "{} {}  {}  {}",
            marker, row.published_at, row.release_name, row.bundle_cid
        );
    }
    Ok(())
}

fn print_site_history(target: Option<&str>, json: bool) -> anyhow::Result<()> {
    let target = resolve_site_target_uri(target)?;
    let current = load_site_head(&target)?;
    let history = load_site_history(&target)?;
    let rows: Vec<SiteHeadHistoryEntry> = history
        .iter()
        .map(|entry| SiteHeadHistoryEntry {
            release_name: entry.payload.release_name.clone(),
            channel_name: entry.payload.channel_name.clone(),
            bundle_cid: entry.payload.bundle_cid.clone(),
            content_digest: entry.payload.content_digest.clone(),
            activated_at: entry.payload.activated_at,
            signer_did: entry.signer_did.clone(),
            current: current.as_ref().is_some_and(|head| {
                head.signature == entry.signature
                    && head.payload.activated_at == entry.payload.activated_at
            }),
        })
        .collect();

    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    if rows.is_empty() {
        tell!("cli.no_site_activation_history_for_target", target = target);
        return Ok(());
    }

    tell!("cli.site_activation_history");
    tell!("cli.target_target", target = target);
    for row in rows {
        let marker = if row.current { "*" } else { " " };
        println!(
            "{} {}  {:<12}  {:<18}  {}  {}",
            marker,
            row.activated_at,
            row.channel_name.as_deref().unwrap_or("-"),
            row.release_name.as_deref().unwrap_or("-"),
            row.bundle_cid.as_deref().unwrap_or("-"),
            row.signer_did
        );
    }
    Ok(())
}

fn rollback_site(revision: Option<&str>, target: Option<&str>) -> anyhow::Result<()> {
    let target = resolve_site_target_uri(target)?;
    let current = load_site_head(&target)?
        .ok_or_else(|| anyhow::anyhow!("no active site head for {}", target))?;
    let history = load_site_history(&target)?;
    let selected = select_history_entry_for_rollback(&history, &current, revision)?;

    let payload = SiteHeadPayload {
        schema: SITE_HEAD_DOMAIN.to_string(),
        target: target.to_string(),
        bundle_cid: selected.payload.bundle_cid.clone(),
        release_name: selected.payload.release_name.clone(),
        channel_name: selected.payload.channel_name.clone(),
        content_digest: selected.payload.content_digest.clone(),
        entry_count: selected.payload.entry_count,
        total_bytes: selected.payload.total_bytes,
        activated_at: current_unix_millis()?,
    };
    let envelope = write_site_head(&target, payload)?;
    tell!("cli.rolled_back_site");
    tell!("cli.target_target", target = target);
    if let Some(channel_name) = envelope.payload.channel_name.as_deref() {
        tell!("cli.channel_channel_name_2", channel_name = channel_name);
    }
    if let Some(release_name) = envelope.payload.release_name.as_deref() {
        tell!("cli.release_release_name_2", release_name = release_name);
    }
    if let Some(bundle_cid) = envelope.payload.bundle_cid.as_deref() {
        tell!("cli.cid_bundle_cid_2", bundle_cid = bundle_cid);
    }
    tell!(
        "cli.digest_content_digest_2",
        content_digest = envelope.payload.content_digest
    );
    tell!("cli.signer_signer_did_3", signer_did = envelope.signer_did);
    Ok(())
}

fn resolve_site_target(target: Option<&str>) -> anyhow::Result<(String, PathBuf)> {
    let target = resolve_site_target_uri(target)?;
    let target_path = rooted_localhost_fs_path(&default_data_dir(), &target).ok_or_else(|| {
        anyhow::anyhow!(
            "site target must be a rooted file-backed localhost path, got: {}",
            target
        )
    })?;
    validate_site_path(&target_path)?;
    Ok((target, target_path))
}

fn resolve_site_target_uri(target: Option<&str>) -> anyhow::Result<String> {
    let target = target.unwrap_or(MY_WEBSITE_URI).to_string();
    rooted_localhost_fs_path(&default_data_dir(), &target).ok_or_else(|| {
        anyhow::anyhow!(
            "site target must be a rooted file-backed localhost path, got: {}",
            target
        )
    })?;
    Ok(target)
}

fn bind_domain(domain: &str, target: Option<&str>) -> anyhow::Result<()> {
    let domain = normalize_domain(domain)?;
    let target = target.unwrap_or(MY_WEBSITE_URI);
    let target_path = rooted_localhost_fs_path(&default_data_dir(), target).ok_or_else(|| {
        anyhow::anyhow!(
            "domain target must be a rooted file-backed localhost path, got: {}",
            target
        )
    })?;
    validate_site_path(&target_path)?;

    let binding_path = edge_binding_path(&default_data_dir(), &domain);
    if let Some(parent) = binding_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let binding = SiteDomainBinding {
        domain: domain.clone(),
        target: target.to_string(),
    };
    durable_file::replace(&binding_path, &serde_json::to_vec_pretty(&binding)?, None)?;

    tell!("cli.bound_public_domain");
    tell!("cli.domain_domain", domain = domain);
    tell!("cli.target_target", target = target);
    tell!(
        "cli.state_binding_path",
        binding_path = binding_path.display()
    );
    Ok(())
}

fn promote_site_release(channel: &str, release: &str, target: Option<&str>) -> anyhow::Result<()> {
    let target = resolve_site_target_uri(target)?;
    let channel_name = normalize_channel_name(channel)?;
    let release = load_site_release(&target, release)?;
    let record = SiteReleaseChannelRecord {
        schema: SITE_CHANNEL_DOMAIN.to_string(),
        target: target.clone(),
        channel_name: channel_name.clone(),
        release_name: release.release_name.clone(),
        bundle_cid: release.bundle_cid.clone(),
        promoted_at: current_unix_millis()?,
    };
    let channel_path = write_site_channel(&target, &record)?;

    tell!("cli.promoted_site_release");
    tell!("cli.target_target_2", target = target);
    tell!(
        "cli.channel_channel_name_2",
        channel_name = record.channel_name
    );
    tell!(
        "cli.release_release_name_2",
        release_name = record.release_name
    );
    tell!("cli.cid_bundle_cid_3", bundle_cid = record.bundle_cid);
    tell!(
        "cli.state_channel_path",
        channel_path = channel_path.display()
    );
    Ok(())
}

fn load_site_head(target: &str) -> anyhow::Result<Option<SiteHeadEnvelope>> {
    let head_path = edge_site_head_path(&default_data_dir(), target);
    if !head_path.exists() {
        return Ok(None);
    }
    let read = || -> anyhow::Result<SiteHeadEnvelope> {
        Ok(serde_json::from_slice(&fs::read(&head_path)?)?)
    };
    let head = read().with_context(|| {
        format!(
            say!("cli.the_file_that_names_the_published_version_is"),
            head_path = head_path.display()
        )
    })?;
    Ok(Some(head))
}

fn write_site_release(target: &str, record: &SiteReleaseRecord) -> anyhow::Result<PathBuf> {
    let release_path =
        publisher_site_release_path(&default_data_dir(), target, &record.release_name);
    if let Some(parent) = release_path.parent() {
        fs::create_dir_all(parent)?;
    }
    durable_file::replace(&release_path, &serde_json::to_vec_pretty(record)?, None)?;
    Ok(release_path)
}

fn load_site_release(target: &str, release_name: &str) -> anyhow::Result<SiteReleaseRecord> {
    let release_name = normalize_release_name(release_name)?;
    let release_path = publisher_site_release_path(&default_data_dir(), target, &release_name);
    let bytes = fs::read(&release_path).with_context(|| {
        format!(
            say!("cli.named_site_release_release_name_not_found_for"),
            release_name = release_name,
            target = target
        )
    })?;
    let release: SiteReleaseRecord = serde_json::from_slice(&bytes)?;
    Ok(release)
}

/// A write that was stopped can leave its second file in the folder. Its name
/// does not end in `.json`.
fn is_site_record(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "json")
        && path.is_file()
}

fn load_site_releases(target: &str) -> anyhow::Result<Vec<SiteReleaseRecord>> {
    let releases_dir = publisher_site_releases_dir(&default_data_dir(), target);
    if !releases_dir.exists() {
        return Ok(Vec::new());
    }

    let mut entries = Vec::new();
    for entry in fs::read_dir(&releases_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !is_site_record(&path) {
            continue;
        }
        let bytes = fs::read(&path)?;
        let release: SiteReleaseRecord = serde_json::from_slice(&bytes)?;
        entries.push(release);
    }
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.published_at));
    Ok(entries)
}

fn write_site_channel(target: &str, record: &SiteReleaseChannelRecord) -> anyhow::Result<PathBuf> {
    let channel_path = edge_release_channel_path(&default_data_dir(), target, &record.channel_name);
    if let Some(parent) = channel_path.parent() {
        fs::create_dir_all(parent)?;
    }
    durable_file::replace(&channel_path, &serde_json::to_vec_pretty(record)?, None)?;
    Ok(channel_path)
}

fn load_site_channel(target: &str, channel_name: &str) -> anyhow::Result<SiteReleaseChannelRecord> {
    let channel_name = normalize_channel_name(channel_name)?;
    let channel_path = edge_release_channel_path(&default_data_dir(), target, &channel_name);
    let bytes = fs::read(&channel_path).with_context(|| {
        format!(
            say!("cli.site_release_channel_channel_name_not_found"),
            channel_name = channel_name,
            target = target
        )
    })?;
    let channel: SiteReleaseChannelRecord = serde_json::from_slice(&bytes)?;
    Ok(channel)
}

fn load_site_channels(target: &str) -> anyhow::Result<Vec<SiteReleaseChannelRecord>> {
    let channels_dir = edge_release_channels_dir(&default_data_dir(), target);
    if !channels_dir.exists() {
        return Ok(Vec::new());
    }

    let mut entries = Vec::new();
    for entry in fs::read_dir(&channels_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !is_site_record(&path) {
            continue;
        }
        let bytes = fs::read(&path)?;
        let channel: SiteReleaseChannelRecord = serde_json::from_slice(&bytes)?;
        entries.push(channel);
    }
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.promoted_at));
    Ok(entries)
}

fn load_site_history(target: &str) -> anyhow::Result<Vec<SiteHeadEnvelope>> {
    let history_dir = edge_site_history_dir(&default_data_dir(), target);
    if !history_dir.exists() {
        return Ok(Vec::new());
    }

    let mut entries = Vec::new();
    for entry in fs::read_dir(&history_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !is_site_record(&path) {
            continue;
        }
        let bytes = fs::read(&path)?;
        let head: SiteHeadEnvelope = serde_json::from_slice(&bytes)?;
        entries.push(head);
    }
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.payload.activated_at));
    Ok(entries)
}

fn write_site_head(target: &str, payload: SiteHeadPayload) -> anyhow::Result<SiteHeadEnvelope> {
    let canonical = serde_json::to_string(&serde_json::to_value(&payload)?)?;
    crate::security_cmd::ask_for_signing_keys_here();
    let signing_key = load_or_create_share_key()?;
    let (signature, signer_did) =
        domain_separated_sign(&signing_key, SITE_HEAD_DOMAIN, canonical.as_bytes());
    let envelope = SiteHeadEnvelope {
        payload,
        signature,
        signer_did,
    };

    let head_path = edge_site_head_path(&default_data_dir(), target);
    if let Some(parent) = head_path.parent() {
        fs::create_dir_all(parent)?;
    }
    durable_file::replace(&head_path, &serde_json::to_vec_pretty(&envelope)?, None)?;

    let history_dir = edge_site_history_dir(&default_data_dir(), target);
    fs::create_dir_all(&history_dir)?;
    let history_name = format!(
        "{:020}-{}.json",
        envelope.payload.activated_at,
        site_history_key(&envelope)
    );
    durable_file::replace(
        &history_dir.join(history_name),
        &serde_json::to_vec_pretty(&envelope)?,
        None,
    )?;

    Ok(envelope)
}

fn site_history_key(head: &SiteHeadEnvelope) -> String {
    let label = head
        .payload
        .channel_name
        .as_deref()
        .or(head.payload.release_name.as_deref())
        .or(head.payload.bundle_cid.as_deref())
        .unwrap_or(&head.payload.content_digest);
    let mut key = sanitize_edge_state_name(label)
        .chars()
        .take(16)
        .collect::<String>();
    let suffix = sanitize_edge_state_name(&head.signature)
        .chars()
        .take(12)
        .collect::<String>();
    if !suffix.is_empty() {
        key.push('-');
        key.push_str(&suffix);
    }
    if !key.is_empty() {
        return key;
    }
    let fallback = head
        .payload
        .bundle_cid
        .as_deref()
        .unwrap_or(&head.payload.content_digest);
    sanitize_edge_state_name(fallback)
        .chars()
        .take(24)
        .collect()
}

fn select_history_entry_for_rollback<'a>(
    history: &'a [SiteHeadEnvelope],
    current: &SiteHeadEnvelope,
    revision: Option<&str>,
) -> anyhow::Result<&'a SiteHeadEnvelope> {
    if let Some(revision) = revision {
        let revision = revision.trim();
        let matches_revision = |entry: &SiteHeadEnvelope| {
            entry.payload.channel_name.as_deref() == Some(revision)
                || entry
                    .payload
                    .channel_name
                    .as_deref()
                    .is_some_and(|name| name.starts_with(revision))
                || entry.payload.release_name.as_deref() == Some(revision)
                || entry
                    .payload
                    .release_name
                    .as_deref()
                    .is_some_and(|name| name.starts_with(revision))
                || entry
                    .payload
                    .bundle_cid
                    .as_deref()
                    .is_some_and(|cid| cid == revision || cid.starts_with(revision))
        };
        let is_current = |entry: &SiteHeadEnvelope| {
            entry.signature == current.signature
                && entry.payload.activated_at == current.payload.activated_at
        };

        if let Some(selected) = history
            .iter()
            .find(|entry| matches_revision(entry) && !is_current(entry))
        {
            return Ok(selected);
        }
        if history.iter().any(matches_revision) {
            anyhow::bail!("selected site revision is already active: {}", revision);
        }
        anyhow::bail!("no historical site head matches {}", revision);
    }

    history
        .iter()
        .find(|entry| {
            entry.signature != current.signature
                || entry.payload.activated_at != current.payload.activated_at
        })
        .ok_or_else(|| anyhow::anyhow!("no previous site activation available"))
}

fn compute_site_digest(entries: &[(String, Vec<u8>)]) -> SiteDigest {
    let mut manifest_hasher = sha2::Sha256::new();
    let mut total_bytes = 0u64;
    for (rel_path, bytes) in entries {
        let file_digest = sha2::Sha256::digest(bytes);
        manifest_hasher.update(rel_path.as_bytes());
        manifest_hasher.update(b"\0");
        manifest_hasher.update(file_digest);
        manifest_hasher.update(b"\0");
        total_bytes += bytes.len() as u64;
    }

    SiteDigest {
        digest_hex: hex::encode(manifest_hasher.finalize()),
        entry_count: entries.len() as u64,
        total_bytes,
    }
}

fn collect_site_files(
    root: &Path,
    current: &Path,
    entries: &mut Vec<(String, Vec<u8>)>,
) -> anyhow::Result<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            anyhow::bail!(
                "site activation does not allow symlinks: {}",
                path.display()
            );
        }
        if file_type.is_dir() {
            collect_site_files(root, &path, entries)?;
        } else if file_type.is_file() {
            let rel = path
                .strip_prefix(root)
                .ok()
                .and_then(|p| p.to_str())
                .ok_or_else(|| anyhow::anyhow!("invalid site path: {}", path.display()))?;
            let bytes = elastos_server::ipfs::read_collected_file(root, Path::new(rel))?;
            entries.push((rel.replace('\\', "/"), bytes));
        }
    }
    Ok(())
}

fn collect_site_entries(root: &Path) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
    let mut entries = Vec::new();
    let root = &root.canonicalize()?;
    collect_site_files(root, root, &mut entries)?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn materialize_site_bundle(entries: &[(String, Vec<u8>)]) -> anyhow::Result<tempfile::TempDir> {
    let bundle_dir = tempfile::Builder::new().prefix("elastos-site-").tempdir()?;
    for (rel_path, bytes) in entries {
        let dest = bundle_dir.path().join(rel_path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(dest, bytes)?;
    }
    Ok(bundle_dir)
}

async fn publish_site_bundle(target_path: &Path) -> anyhow::Result<(String, SiteDigest)> {
    let entries = collect_site_entries(target_path)?;
    let digest = compute_site_digest(&entries);
    let bundle_dir = materialize_site_bundle(&entries)?;
    let registry = crate::get_content_registry().await?;
    let bundle_cid = elastos_server::content::publish_directory_via_provider_with_kind(
        &registry,
        bundle_dir.path(),
        "site",
        Some(MY_WEBSITE_URI),
        None,
    )
    .await?;
    Ok((bundle_cid, digest))
}

fn normalize_domain(domain: &str) -> anyhow::Result<String> {
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if domain.is_empty() {
        anyhow::bail!("domain must not be empty");
    }
    if domain
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '-')
    {
        Ok(domain)
    } else {
        anyhow::bail!("domain contains unsupported characters: {}", domain);
    }
}

async fn serve_site_impl(
    mode: &str,
    addr: &str,
    domain: Option<&str>,
    browser: bool,
    public_timeout: u64,
    open_subpath: Option<&str>,
) -> anyhow::Result<()> {
    let site_path = site_root_dir();
    validate_site_path(&site_path)?;

    let requested_addr = if addr.trim().is_empty() {
        DEFAULT_SITE_ADDR
    } else {
        addr
    };
    let site = get_site_bridge(&site_path).await?;
    let status = site.start(requested_addr).await?;
    let base_local_url = status
        .local_url
        .clone()
        .ok_or_else(|| anyhow::anyhow!("site-provider start response missing local_url"))?;
    let local_url = format!(
        "{}{}",
        base_local_url.trim_end_matches('/'),
        suffix_path(open_subpath)?
    );

    tell!("cli.serving_mywebsite");
    tell!(
        "cli.local_root_my_website_uri_2",
        my_website_uri = MY_WEBSITE_URI
    );
    tell!("cli.path_site_path", site_path = site_path.display());
    tell!("cli.gateway_mode_mode", mode = mode);
    tell!("cli.local_url_local_url", local_url = local_url);

    if mode == "local" {
        if let Some(domain) = domain {
            tell!(
                "cli.domain_hint_domain",
                domain = format_domain_hint(domain)
            );
        }
        if browser {
            crate::open_browser(&local_url);
        }
        println!();
        tell!("cli.site_is_live_press_ctrl_c_to_stop");
        wait_for_stop_signal().await?;
        let _ = site.shutdown().await;
        return Ok(());
    }

    if mode != "ephemeral" {
        let _ = site.shutdown().await;
        anyhow::bail!(
            say!("cli.unsupported_site_mode_mode_expected_local"),
            mode = mode
        );
    }

    let target = base_local_url.trim_end_matches('/').to_string();
    let tunnel = get_tunnel_bridge().await?;
    let public_url = start_public_tunnel(&tunnel, &target, public_timeout).await?;
    let public_url = format!("{}{}", public_url, suffix_path(open_subpath)?);
    tell!("cli.public_url_public_url_2", public_url = public_url);

    if browser {
        crate::open_browser(&public_url);
    }

    println!();
    tell!("cli.site_is_live_press_ctrl_c_to_stop");
    wait_for_stop_signal().await?;
    let _ = tunnel.shutdown().await;
    let _ = site.shutdown().await;
    Ok(())
}

fn suffix_path(subpath: Option<&str>) -> anyhow::Result<String> {
    let Some(path) = subpath else {
        return Ok("/".to_string());
    };
    if path.is_empty() {
        return Ok("/".to_string());
    }

    for component in std::path::Path::new(path).components() {
        match component {
            std::path::Component::Normal(_) => {}
            _ => anyhow::bail!("invalid local site path '{}'", path),
        }
    }

    Ok(format!("/{}/", path.trim_matches('/')))
}

fn format_domain_hint(domain: &str) -> String {
    if domain.starts_with("http://") || domain.starts_with("https://") {
        domain.to_string()
    } else {
        format!("http://{}", domain)
    }
}

/// What to do when a program for websites is missing. A release has these programs
/// for Linux only, so on another system no setup command brings them.
pub(crate) fn missing_site_program(os: &str, name: &str, setup: &str) -> String {
    if os == "linux" {
        format!("{name} not found. Run:\n\n  elastos setup --with {setup}")
    } else {
        format!(
            say!("cli.name_is_there_for_linux_only_so_this_command"),
            name = name
        )
    }
}

fn get_tunnel_binary() -> anyhow::Result<elastos_runtime::provider::CheckedExecutable> {
    // The checked start pins cloudflared and places it beside the provider.
    crate::resolve_verified_provider_binary(
        "tunnel-provider",
        &missing_site_program(
            std::env::consts::OS,
            "tunnel-provider",
            "cloudflared,tunnel-provider",
        ),
    )
}

fn get_site_binary() -> anyhow::Result<elastos_runtime::provider::CheckedExecutable> {
    crate::resolve_verified_provider_binary(
        "site-provider",
        &missing_site_program(std::env::consts::OS, "site-provider", "site-provider"),
    )
}

async fn get_site_bridge(site_path: &Path) -> anyhow::Result<SiteBridge> {
    let binary = get_site_binary()?;
    let config = BridgeProviderConfig {
        base_path: site_path.display().to_string(),
        extra: serde_json::json!({
            "site_root": site_path.display().to_string(),
        }),
        ..BridgeProviderConfig::default()
    };
    let bridge = ProviderBridge::spawn_site(&binary, config)
        .await
        .map_err(|e| anyhow::anyhow!(say!("cli.failed_to_spawn_site_provider_value"), value = e))?;
    Ok(SiteBridge { bridge })
}

async fn get_tunnel_bridge() -> anyhow::Result<TunnelBridge> {
    let binary = get_tunnel_binary()?;
    let bridge = ProviderBridge::spawn_tunnel(&binary, BridgeProviderConfig::default())
        .await
        .map_err(|e| {
            anyhow::anyhow!(say!("cli.failed_to_spawn_tunnel_provider_value"), value = e)
        })?;
    Ok(TunnelBridge { bridge })
}

async fn start_public_tunnel(
    tunnel: &TunnelBridge,
    target: &str,
    timeout_secs: u64,
) -> anyhow::Result<String> {
    let start_status = match tunnel.start(target).await {
        Ok(status) => status,
        Err(err) => {
            let _ = tunnel.shutdown().await;
            return Err(err);
        }
    };

    if let Some(url) = start_status.url.as_deref() {
        return Ok(url.trim_end_matches('/').to_string());
    }
    if !start_status.running {
        let detail = tunnel_status_detail(&start_status);
        let _ = tunnel.shutdown().await;
        anyhow::bail!(
            "tunnel-provider exited before publishing a public URL.{}",
            detail
        );
    }

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if Instant::now() >= deadline {
            let last = tunnel.status().await.unwrap_or_default();
            let detail = tunnel_status_detail(&last);
            let _ = tunnel.shutdown().await;
            anyhow::bail!(
                "timed out after {}s waiting for a public URL.{}",
                timeout_secs,
                detail
            );
        }

        tokio::time::sleep(Duration::from_millis(500)).await;
        let status = match tunnel.status().await {
            Ok(status) => status,
            Err(err) => {
                let _ = tunnel.shutdown().await;
                return Err(err);
            }
        };

        if let Some(url) = status.url.as_deref() {
            return Ok(url.trim_end_matches('/').to_string());
        }
        if !status.running {
            let detail = tunnel_status_detail(&status);
            let _ = tunnel.shutdown().await;
            anyhow::bail!(
                "tunnel-provider exited before publishing a public URL.{}",
                detail
            );
        }
    }
}

fn parse_tunnel_status_response(resp: serde_json::Value, op: &str) -> anyhow::Result<TunnelStatus> {
    if let Some(status) = resp.get("status").and_then(|s| s.as_str()) {
        if status == "error" {
            let code = resp
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown_error");
            let message = resp
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown error");
            anyhow::bail!("tunnel-provider {} failed [{}]: {}", op, code, message);
        }
    }

    let data = resp.get("data").cloned().unwrap_or(serde_json::Value::Null);
    serde_json::from_value(data).map_err(|e| {
        anyhow::anyhow!(
            say!("cli.invalid_tunnel_provider_op_response_value"),
            op = op,
            value = e
        )
    })
}

fn parse_site_status_response(resp: serde_json::Value, op: &str) -> anyhow::Result<SiteStatus> {
    if let Some(status) = resp.get("status").and_then(|s| s.as_str()) {
        if status == "error" {
            let code = resp
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown_error");
            let message = resp
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown error");
            anyhow::bail!("site-provider {} failed [{}]: {}", op, code, message);
        }
    }

    let data = resp.get("data").cloned().unwrap_or(serde_json::Value::Null);
    serde_json::from_value(data).map_err(|e| {
        anyhow::anyhow!(
            say!("cli.invalid_site_provider_op_response_value"),
            op = op,
            value = e
        )
    })
}

fn tunnel_status_detail(status: &TunnelStatus) -> String {
    status
        .last_log
        .as_deref()
        .map(|log| format!(" Last status: {}", log))
        .unwrap_or_default()
}

async fn wait_for_stop_signal() -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};

        let mut sigterm = signal(SignalKind::terminate())
            .map_err(|e| anyhow::anyhow!("failed to install SIGTERM handler: {}", e))?;

        tokio::select! {
            result = tokio::signal::ctrl_c() => {
                result?;
            }
            _ = sigterm.recv() => {}
        }
        Ok(())
    }

    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await?;
        Ok(())
    }
}

fn atomic_copy_dir(src: &Path, dest: &Path) -> anyhow::Result<()> {
    let parent = dest
        .parent()
        .ok_or_else(|| anyhow::anyhow!("destination has no parent: {}", dest.display()))?;
    fs::create_dir_all(parent)?;

    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let tmp = parent.join(format!(
        ".{}.site-tmp-{}-{}",
        dest.file_name().and_then(|n| n.to_str()).unwrap_or("site"),
        std::process::id(),
        millis
    ));

    if tmp.exists() {
        fs::remove_dir_all(&tmp)?;
    }
    copy_site_folder(&src.canonicalize()?, Path::new(""), &tmp)?;
    if dest.exists() {
        fs::remove_dir_all(dest)?;
    }
    fs::rename(&tmp, dest)?;
    Ok(())
}

fn copy_site_folder(root: &Path, below: &Path, dest: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(root.join(below))? {
        let entry = entry?;
        let path = entry.path();
        let rel = below.join(entry.file_name());
        let target = dest.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            anyhow::bail!("site staging does not allow symlinks: {}", path.display());
        }
        if file_type.is_dir() {
            copy_site_folder(root, &rel, &target)?;
        } else if file_type.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut from = elastos_server::ipfs::open_collected_file(root, &rel)?;
            fs::File::create(&target)
                .and_then(|mut to| {
                    std::io::copy(&mut from, &mut to)?;
                    to.set_permissions(from.metadata()?.permissions())
                })
                .with_context(|| format!("copy {} -> {}", path.display(), target.display()))?;
        } else {
            anyhow::bail!("unsupported site entry type: {}", path.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_parse_public_site_uri() {
        let parsed = parse_public_site_uri("localhost://MyWebSite/docs");
        assert_eq!(parsed, Some("docs".to_string()));
        assert_eq!(
            parse_public_site_uri("localhost://MyWebSite"),
            Some(String::new())
        );
        assert_eq!(parse_public_site_uri("elastos://Qm123"), None);
    }

    #[test]
    fn a_missing_site_program_names_a_setup_command_only_where_setup_has_it() {
        for (name, setup) in [
            ("site-provider", "site-provider"),
            ("tunnel-provider", "cloudflared,tunnel-provider"),
        ] {
            let linux = missing_site_program("linux", name, setup);
            assert_eq!(
                linux,
                format!("{name} not found. Run:\n\n  elastos setup --with {setup}")
            );
            let mac = missing_site_program("macos", name, setup);
            assert!(mac.starts_with(&format!("{name} is there for Linux only")));
            assert!(!mac.contains("elastos setup"), "{mac}");
        }
    }

    #[test]
    fn test_suffix_path_validation() {
        assert_eq!(suffix_path(None).unwrap(), "/");
        assert_eq!(suffix_path(Some("")).unwrap(), "/");
        assert_eq!(suffix_path(Some("docs")).unwrap(), "/docs/");
        assert!(suffix_path(Some("../etc")).is_err());
    }

    #[test]
    fn test_normalize_domain() {
        assert_eq!(
            normalize_domain("Elastos.ElacityLabs.com.").unwrap(),
            "elastos.elacitylabs.com"
        );
        assert!(normalize_domain("bad host").is_err());
    }

    #[test]
    fn test_normalize_release_name() {
        assert_eq!(
            normalize_release_name("Weekend-Demo").unwrap(),
            "weekend-demo"
        );
        assert!(normalize_release_name("bad release").is_err());
    }

    #[test]
    fn test_normalize_channel_name() {
        assert_eq!(normalize_channel_name("Live").unwrap(), "live");
        assert!(normalize_channel_name("bad channel").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_staged_site_is_a_copy_of_its_own_files_with_their_rights() {
        use std::os::unix::fs::{symlink, PermissionsExt as _};
        let work = tempfile::tempdir().unwrap();
        let (site, dest) = (work.path().join("site"), work.path().join("staged"));
        fs::create_dir_all(site.join("notes")).unwrap();
        fs::write(site.join("index.html"), "home").unwrap();
        let page = site.join("notes/a.html");
        fs::write(&page, "a").unwrap();
        fs::set_permissions(&page, fs::Permissions::from_mode(0o640)).unwrap();
        // The person may name the site's folder by a link.
        symlink(&site, work.path().join("named")).unwrap();
        atomic_copy_dir(&work.path().join("named"), &dest).unwrap();
        let entries = collect_site_entries(&dest).unwrap();
        assert_eq!(entries, collect_site_entries(&site).unwrap());
        assert_eq!(entries.len(), 2);
        let staged = fs::metadata(dest.join("notes/a.html")).unwrap();
        assert_eq!(staged.permissions().mode() & 0o777, 0o640);

        fs::write(work.path().join("other"), "other").unwrap();
        symlink(work.path().join("other"), site.join("b.html")).unwrap();
        let refused = atomic_copy_dir(&site, &dest).unwrap_err().to_string();
        assert!(refused.contains("symlinks"), "{refused}");
        assert_eq!(collect_site_entries(&dest).unwrap(), entries);
    }

    #[test]
    fn test_compute_site_digest_is_stable() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("index.html"), "<html>ok</html>").unwrap();
        fs::create_dir_all(dir.path().join("assets")).unwrap();
        fs::write(
            dir.path().join("assets").join("app.js"),
            "console.log('ok');",
        )
        .unwrap();

        let entries_a = collect_site_entries(dir.path()).unwrap();
        let entries_b = collect_site_entries(dir.path()).unwrap();
        let digest_a = compute_site_digest(&entries_a);
        let digest_b = compute_site_digest(&entries_b);

        assert_eq!(digest_a.digest_hex, digest_b.digest_hex);
        assert_eq!(digest_a.entry_count, 2);
        assert!(digest_a.total_bytes > 0);
    }

    /// A stop between any two steps of an activation leaves the version before
    /// or the new one, never a file that names none.
    #[test]
    fn an_activation_that_stops_keeps_a_whole_published_version() {
        use crate::home_cmd::{tests::HOME_CMD_ENV_LOCK, ScopedEnvVar};
        let _guard = HOME_CMD_ENV_LOCK.blocking_lock();
        let temp = tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", temp.path());
        let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", temp.path());
        let activate = |cid: &str| {
            write_site_head(
                MY_WEBSITE_URI,
                SiteHeadPayload {
                    schema: SITE_HEAD_DOMAIN.to_string(),
                    target: MY_WEBSITE_URI.to_string(),
                    bundle_cid: Some(cid.to_string()),
                    release_name: None,
                    channel_name: None,
                    content_digest: "sha256:test".to_string(),
                    entry_count: 1,
                    total_bytes: 1,
                    activated_at: 1,
                },
            )
        };
        let published = || {
            let head = load_site_head(MY_WEBSITE_URI).unwrap().unwrap();
            head.payload.bundle_cid.unwrap()
        };
        activate("bafy-one").unwrap();

        // Whoever has the file open reads the version before to its end.
        let head_path = edge_site_head_path(&default_data_dir(), MY_WEBSITE_URI);
        let whole = fs::read(&head_path).unwrap();
        let mut open = fs::File::open(&head_path).unwrap();
        activate("bafy-two").unwrap();
        let mut seen = Vec::new();
        std::io::Read::read_to_end(&mut open, &mut seen).unwrap();
        assert_eq!(seen, whole);

        for steps in 0.. {
            activate("bafy-two").unwrap();
            let done = durable_file::stop_after(steps, || activate("bafy-three"));
            let now = published();
            if let Some(done) = done {
                done.unwrap();
                assert_eq!(now, "bafy-three");
                assert!(steps > 0, "the activation wrote without a step");
                break;
            }
            assert!(now == "bafy-two" || now == "bafy-three", "{steps}: {now}");
        }
        assert!(!load_site_history(MY_WEBSITE_URI).unwrap().is_empty());

        fs::write(&head_path, b"").unwrap();
        let error = load_site_head(MY_WEBSITE_URI).err().unwrap().to_string();
        assert!(error.contains("elastos site activate"), "{error}");
        activate("bafy-four").unwrap();
        assert_eq!(published(), "bafy-four");
    }

    /// Whoever has one of these files open reads the old one to its end, and a
    /// write that stops leaves a whole file that is still found.
    #[test]
    fn the_records_of_a_site_are_replaced_whole() {
        use crate::home_cmd::{tests::HOME_CMD_ENV_LOCK, ScopedEnvVar};
        let _guard = HOME_CMD_ENV_LOCK.blocking_lock();
        let temp = tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", temp.path());
        let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", temp.path());
        let data_dir = default_data_dir();
        let site = my_website_root_path(&data_dir);
        fs::create_dir_all(&site).unwrap();
        fs::write(site.join("index.html"), "<html>ok</html>").unwrap();

        let release = |cid: &str| -> anyhow::Result<()> {
            let record = SiteReleaseRecord {
                schema: SITE_RELEASE_DOMAIN.to_string(),
                target: MY_WEBSITE_URI.to_string(),
                release_name: "v1".to_string(),
                bundle_cid: cid.to_string(),
                content_digest: "sha256:test".to_string(),
                entry_count: 1,
                total_bytes: 1,
                published_at: 1,
            };
            write_site_release(MY_WEBSITE_URI, &record).map(|_| ())
        };
        let channel = |cid: &str| -> anyhow::Result<()> {
            let record = SiteReleaseChannelRecord {
                schema: SITE_CHANNEL_DOMAIN.to_string(),
                target: MY_WEBSITE_URI.to_string(),
                channel_name: "live".to_string(),
                release_name: "v1".to_string(),
                bundle_cid: cid.to_string(),
                promoted_at: 1,
            };
            write_site_channel(MY_WEBSITE_URI, &record).map(|_| ())
        };
        let binding = |_: &str| bind_domain("docs.example.com", None);
        type Write<'a> = &'a dyn Fn(&str) -> anyhow::Result<()>;
        let files: [(PathBuf, Write<'_>); 3] = [
            (
                publisher_site_release_path(&data_dir, MY_WEBSITE_URI, "v1"),
                &release,
            ),
            (
                edge_release_channel_path(&data_dir, MY_WEBSITE_URI, "live"),
                &channel,
            ),
            (edge_binding_path(&data_dir, "docs.example.com"), &binding),
        ];
        for (path, write) in files {
            let name = path.display();
            write("bafy-one").unwrap();
            let whole = fs::read(&path).unwrap();
            let mut open = fs::File::open(&path).unwrap();
            write("bafy-two").unwrap();
            let mut seen = Vec::new();
            std::io::Read::read_to_end(&mut open, &mut seen).unwrap();
            // The binding is the same both times, so the files are compared too.
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let now = fs::metadata(&path).unwrap().ino();
                assert_ne!(open.metadata().unwrap().ino(), now, "{name}");
            }
            assert_eq!(seen, whole, "{name}");
            // The second file has its name, and not yet all its bytes.
            assert!(durable_file::stop_after(2, || write("bafy-three")).is_none());
            serde_json::from_slice::<serde_json::Value>(&fs::read(&path).unwrap()).unwrap();
        }
        let releases = load_site_releases(MY_WEBSITE_URI).unwrap();
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].bundle_cid, "bafy-two");
        let channels = load_site_channels(MY_WEBSITE_URI).unwrap();
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].bundle_cid, "bafy-two");
    }

    #[test]
    fn test_select_history_entry_for_rollback_prefers_previous() {
        let current = SiteHeadEnvelope {
            payload: SiteHeadPayload {
                schema: SITE_HEAD_DOMAIN.to_string(),
                target: MY_WEBSITE_URI.to_string(),
                bundle_cid: Some("bafy-current".to_string()),
                release_name: Some("live".to_string()),
                channel_name: Some("live".to_string()),
                content_digest: "sha256:current".to_string(),
                entry_count: 1,
                total_bytes: 10,
                activated_at: 20,
            },
            signature: "sig-current".to_string(),
            signer_did: "did:key:current".to_string(),
        };
        let previous = SiteHeadEnvelope {
            payload: SiteHeadPayload {
                schema: SITE_HEAD_DOMAIN.to_string(),
                target: MY_WEBSITE_URI.to_string(),
                bundle_cid: Some("bafy-prev".to_string()),
                release_name: Some("v1".to_string()),
                channel_name: Some("live".to_string()),
                content_digest: "sha256:prev".to_string(),
                entry_count: 1,
                total_bytes: 10,
                activated_at: 10,
            },
            signature: "sig-prev".to_string(),
            signer_did: "did:key:prev".to_string(),
        };
        let history = vec![current.clone(), previous.clone()];

        let selected = select_history_entry_for_rollback(&history, &current, None).unwrap();
        assert_eq!(selected.payload.bundle_cid.as_deref(), Some("bafy-prev"));

        let selected =
            select_history_entry_for_rollback(&history, &current, Some("bafy-prev")).unwrap();
        assert_eq!(selected.signature, "sig-prev");

        let selected = select_history_entry_for_rollback(&history, &current, Some("v1")).unwrap();
        assert_eq!(selected.payload.bundle_cid.as_deref(), Some("bafy-prev"));
    }
}
