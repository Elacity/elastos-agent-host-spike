//! Trusted release sources: configuration, persistence, and CLI handlers.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use elastos_common::localhost::installation_release_head_path;

use crate::ownership;

pub const ALLOWED_RELEASE_CHANNELS: &[&str] = &["stable", "canary", "jetson-test"];

/// Default data directory: `$XDG_DATA_HOME/elastos` or `$HOME/.local/share/elastos`.
pub fn default_data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("elastos")
}

/// The folder of a Home as a whole path. A person may name it from the folder they
/// are in, and the box of a helper takes no such path.
pub fn whole_data_dir(named: Option<PathBuf>) -> PathBuf {
    let folder = named.unwrap_or_else(default_data_dir);
    std::path::absolute(&folder).unwrap_or(folder)
}

pub struct OwnershipRepairGuard {
    path: PathBuf,
}

impl OwnershipRepairGuard {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for OwnershipRepairGuard {
    fn drop(&mut self) {
        let _ = ownership::repair_path_recursive(&self.path);
    }
}

pub fn trusted_sources_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("sources.json")
}

pub fn default_install_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".local/bin/elastos")
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TrustedSource {
    pub name: String,
    #[serde(default)]
    pub publisher_dids: Vec<String>,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub discovery_uri: String,
    #[serde(default)]
    pub connect_ticket: String,
    #[serde(default)]
    pub gateways: Vec<String>,
    #[serde(default)]
    pub install_path: String,
    #[serde(default)]
    pub installed_version: String,
    #[serde(default)]
    pub head_cid: String,
    /// Stable raw Iroh endpoint ID string for durable P2P transport connections.
    #[serde(default)]
    pub publisher_node_id: String,
    /// IPNS name for mutable release head pointer (Kubo peer ID or key name).
    #[serde(default)]
    pub ipns_name: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TrustedSourcesConfig {
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub default_source: String,
    #[serde(default)]
    pub sources: Vec<TrustedSource>,
}

impl TrustedSource {
    /// What follows the install command for a Home in a place of its own. The
    /// installer changes such a Home only when the command names that place.
    pub(crate) fn install_place(&self) -> String {
        let real = |path: &std::path::Path| {
            path.parent()
                .and_then(|place| std::fs::canonicalize(place).ok())
        };
        let recorded = std::path::Path::new(&self.install_path);
        let usual = default_install_path();
        let same = real(recorded).is_some_and(|place| real(&usual) == Some(place));
        match recorded.parent() {
            Some(own) if own.is_absolute() && !same && Some(own) != usual.parent() => {
                let own = own.to_string_lossy().replace('\'', r"'\''");
                format!(" -s -- --install-dir '{own}'")
            }
            _ => String::new(),
        }
    }

    /// What a person does for a new version when this source names no computer that
    /// Home could ask: its releases come with the install command alone.
    pub fn no_server_to_ask(&self) -> Option<String> {
        if !self.connect_ticket.trim().is_empty() || !self.publisher_node_id.trim().is_empty() {
            return None;
        }
        let command = crate::update::install_command(self)?;
        Some(format!(
            say!("cli.home_cannot_look_for_a_new_version_by_itself"),
            command = format!("{command}{}", self.install_place())
        ))
    }
}

impl TrustedSourcesConfig {
    pub fn empty() -> Self {
        Self {
            schema: "elastos.trusted-sources/v1".to_string(),
            default_source: String::new(),
            sources: Vec::new(),
        }
    }

    pub fn default_source(&self) -> Option<&TrustedSource> {
        if !self.default_source.is_empty() {
            self.sources.iter().find(|s| s.name == self.default_source)
        } else {
            self.sources.first()
        }
    }

    pub fn source_named(&self, name: Option<&str>) -> Option<&TrustedSource> {
        match name {
            Some(name) => self.sources.iter().find(|s| s.name == name),
            None => self.default_source(),
        }
    }

    pub fn source_named_mut(&mut self, name: Option<&str>) -> Option<&mut TrustedSource> {
        let name = match name {
            Some(name) => name.to_string(),
            None if !self.default_source.is_empty() => self.default_source.clone(),
            None => self.sources.first().map(|s| s.name.clone())?,
        };
        self.sources.iter_mut().find(|s| s.name == name)
    }

    pub fn upsert_source(&mut self, source: TrustedSource) {
        if let Some(existing) = self.sources.iter_mut().find(|s| s.name == source.name) {
            *existing = source;
        } else {
            self.sources.push(source);
        }
        if self.default_source.is_empty() {
            self.default_source = self.sources[0].name.clone();
        }
    }
}

pub fn infer_install_path() -> PathBuf {
    let default_path = default_install_path();
    if default_path.is_file() {
        default_path
    } else {
        std::env::current_exe().unwrap_or(default_path)
    }
}

pub fn save_trusted_sources(
    data_dir: &std::path::Path,
    config: &TrustedSourcesConfig,
) -> anyhow::Result<()> {
    let _writer = crate::install_transaction::acquire_installed_writer(data_dir)?;
    write_trusted_sources(data_dir, config)
}

/// After a ticket lookup: reload under the writer, keep every other field, and
/// write only the ticket when the named source still matches.
pub fn save_source_ticket_if(
    data_dir: &Path,
    name: &str,
    keep: impl Fn(&TrustedSource) -> bool,
    ticket: &str,
) -> anyhow::Result<()> {
    let _writer = crate::install_transaction::acquire_installed_writer(data_dir)?;
    let mut config = load_trusted_sources(data_dir)?;
    let source = config
        .source_named_mut(Some(name))
        .ok_or_else(|| anyhow::anyhow!(say!("cli.trusted_source_not_found")))?;
    anyhow::ensure!(keep(source), say!("cli.trusted_source_not_found"));
    source.connect_ticket = ticket.to_string();
    write_trusted_sources(data_dir, &config)
}

// Callers hold the installed writer for the complete read/change/save operation.
fn write_trusted_sources(data_dir: &Path, config: &TrustedSourcesConfig) -> anyhow::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let json = serde_json::to_string_pretty(config)?;
    // Every start of Home reads this file. A linked one stays a link.
    let path = trusted_sources_path(data_dir);
    let path = path.canonicalize().unwrap_or(path);
    Ok(elastos_common::durable_file::replace(
        &path,
        json.as_bytes(),
        None,
    )?)
}

/// An older version wrote the list in place, so a power cut could leave a part
/// of it. The publisher's installer writes a new one.
#[cfg(unix)]
fn only_zeros(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| bytes.iter().all(|byte| *byte == 0))
}

#[cfg(unix)]
fn explain_cut_sources(path: &Path, error: anyhow::Error) -> anyhow::Error {
    // Only content that ends too early counts. A file that was refused for its
    // owner, its rights or a link keeps that reason.
    let cut = error
        .downcast_ref::<serde_json::Error>()
        .is_some_and(|error| error.is_eof() || error.is_syntax() && only_zeros(path));
    if !cut {
        return error;
    }
    error.context(format!(
        say!("cli.the_file_path_was_not_saved_completely_so"),
        path = path.display()
    ))
}

pub fn load_trusted_sources(data_dir: &std::path::Path) -> anyhow::Result<TrustedSourcesConfig> {
    load_trusted_sources_with_policy(data_dir, false)
}

pub(crate) fn load_catalogue_sources(data_dir: &Path) -> anyhow::Result<TrustedSourcesConfig> {
    load_trusted_sources_with_policy(data_dir, true)
}

fn load_trusted_sources_with_policy(
    data_dir: &Path,
    catalogue: bool,
) -> anyhow::Result<TrustedSourcesConfig> {
    let path = trusted_sources_path(data_dir);
    if path.exists() {
        // Catalogue presentation can read a linked source, but still checks
        // the resolved file. Installed starts open the original path no-follow.
        let path = if catalogue {
            path.canonicalize()?
        } else {
            path
        };
        #[cfg(unix)]
        let mut config: TrustedSourcesConfig = serde_json::from_value(
            elastos_runtime::provider::installed_release::read_sources(&path)
                .map_err(|error| explain_cut_sources(&path, error))?,
        )?;
        #[cfg(windows)]
        let mut config: TrustedSourcesConfig = serde_json::from_slice(&std::fs::read(&path)?)?;
        if config.schema.is_empty() {
            config.schema = "elastos.trusted-sources/v1".to_string();
        }
        if config.default_source.is_empty() && !config.sources.is_empty() {
            config.default_source = config.sources[0].name.clone();
        }
        return Ok(config);
    }

    Ok(TrustedSourcesConfig::empty())
}

pub fn source_discovery_uri(publisher_did: &str, channel: &str) -> String {
    use sha2::Digest;
    let channel = normalize_release_channel(channel);
    let mut hasher = sha2::Sha256::new();
    hasher.update(publisher_did.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("elastos://source/{}/{}", channel, &digest[..32])
}

fn normalize_release_channel(channel: &str) -> String {
    let mut normalized = String::new();
    for ch in channel.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            normalized.push(ch);
        } else {
            normalized.push('-');
        }
    }
    if normalized.is_empty() {
        "stable".to_string()
    } else {
        normalized
    }
}

pub fn normalize_gateways(gateways: &[String]) -> Vec<String> {
    let mut normalized = Vec::new();
    for gateway in gateways {
        let trimmed = gateway.trim().trim_end_matches('/').to_string();
        if !trimmed.is_empty() && !normalized.iter().any(|g| g == &trimmed) {
            normalized.push(trimmed);
        }
    }
    normalized
}

fn validate_release_channel(channel: &str) -> anyhow::Result<()> {
    if ALLOWED_RELEASE_CHANNELS.contains(&channel) {
        Ok(())
    } else {
        anyhow::bail!(
            say!("cli.unsupported_release_channel_channel_allowed"),
            channel = channel,
            allowed_release_channels = ALLOWED_RELEASE_CHANNELS.join(", ")
        );
    }
}

pub fn validate_update_channel(channel: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        matches!(channel, "stable" | "canary"),
        say!("cli.unsupported_update_channel_choose_stable_or")
    );
    Ok(())
}

/// Change only a source's subscription and its canonical discovery route.
/// Keep installation metadata under the same writer lock as installed updates.
pub fn switch_source_channel(
    data_dir: &Path,
    name: Option<&str>,
    channel: &str,
    discovery_uri: fn(&str, &str) -> String,
) -> anyhow::Result<TrustedSource> {
    validate_update_channel(channel)?;
    let _writer = crate::install_transaction::acquire_installed_writer(data_dir)?;
    let mut config = load_trusted_sources(data_dir)?;
    let source = config
        .source_named_mut(name)
        .ok_or_else(|| anyhow::anyhow!(say!("cli.trusted_source_not_found")))?;
    source.channel = channel.to_string();
    if source.discovery_uri.is_empty() || source.discovery_uri.starts_with("elastos://source/") {
        if let Some(publisher) = source.publisher_dids.first() {
            source.discovery_uri = discovery_uri(publisher, channel);
        }
    }
    let source = source.clone();
    write_trusted_sources(data_dir, &config)?;
    Ok(source)
}

pub fn local_session_owner(data_dir: &std::path::Path) -> anyhow::Result<String> {
    let did = elastos_identity::runtime_did(data_dir)?;
    Ok(did)
}

/// Run a trusted-source subcommand.
///
/// `source_discovery_uri_fn` resolves the discovery URI from (publisher_did, channel).
pub fn run_source_command(
    cmd: SourceCommand,
    source_discovery_uri_fn: fn(&str, &str) -> String,
) -> anyhow::Result<()> {
    let data_dir = default_data_dir();
    run_source_command_with_confirmation(
        cmd,
        source_discovery_uri_fn,
        &data_dir,
        confirm_signer_change,
    )
}

fn confirm_signer_change(
    previous: &TrustedSource,
    replacement: &TrustedSource,
) -> anyhow::Result<bool> {
    confirm_signer_change_with_io(
        previous,
        replacement,
        &mut std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
    )
}

fn confirm_signer_change_with_io(
    previous: &TrustedSource,
    replacement: &TrustedSource,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> anyhow::Result<bool> {
    let publisher = &replacement.publisher_dids[0];
    writeln!(
        output,
        say!("cli.replace_the_release_signer_for_source_name"),
        name = previous.name
    )?;
    writeln!(
        output,
        say!("cli.current_signer_publisher_dids"),
        publisher_dids = previous.publisher_dids.join(", ")
    )?;
    writeln!(
        output,
        say!("cli.new_signer_publisher"),
        publisher = publisher
    )?;
    writeln!(output, say!("cli.compare_the_new_did_with_the_publishers"))?;
    write!(
        output,
        say!("cli.type_the_complete_new_key_to_confirm_or_press")
    )?;
    output.flush()?;
    let mut response = String::new();
    input.read_line(&mut response)?;
    Ok(response.trim() == publisher)
}

fn run_source_command_with_confirmation(
    cmd: SourceCommand,
    source_discovery_uri_fn: fn(&str, &str) -> String,
    data_dir: &Path,
    confirm: impl FnOnce(&TrustedSource, &TrustedSource) -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
    let mut config = load_trusted_sources(data_dir)?;

    match cmd {
        SourceCommand::FetchFile { .. } => {
            anyhow::bail!(say!("cli.this_file_fetch_requires_the_asynchronous"))
        }
        SourceCommand::Add {
            name,
            publisher,
            channel,
            discovery_uri,
            connect_ticket,
            gateways,
            install_path,
            head_cid,
            publisher_node_id,
            ipns_name,
        } => {
            crate::crypto::decode_did_key(&publisher)?;
            let previous = config.source_named(Some(&name));
            if let Some(channel) = &channel {
                validate_release_channel(channel)?;
            }
            let channel = channel
                .or_else(|| previous.map(|source| source.channel.clone()))
                .unwrap_or_else(|| "stable".to_string());
            validate_release_channel(if channel.is_empty() {
                "stable"
            } else {
                &channel
            })?;
            let resolved_discovery_uri = discovery_uri
                .filter(|uri| !uri.trim().is_empty())
                .or_else(|| {
                    previous
                        .filter(|source| {
                            !source.discovery_uri.is_empty()
                                && source.discovery_uri
                                    != source_discovery_uri_fn(
                                        source
                                            .publisher_dids
                                            .first()
                                            .map(String::as_str)
                                            .unwrap_or(""),
                                        &source.channel,
                                    )
                        })
                        .map(|source| source.discovery_uri.clone())
                })
                .unwrap_or_else(|| source_discovery_uri_fn(&publisher, &channel));
            let source = TrustedSource {
                name: name.clone(),
                publisher_dids: vec![publisher],
                channel,
                discovery_uri: resolved_discovery_uri,
                connect_ticket: connect_ticket
                    .or_else(|| previous.map(|source| source.connect_ticket.clone()))
                    .unwrap_or_default(),
                gateways: if gateways.is_empty() {
                    previous
                        .map(|source| source.gateways.clone())
                        .unwrap_or_default()
                } else {
                    normalize_gateways(&gateways)
                },
                install_path: install_path
                    .map(|path| path.display().to_string())
                    .or_else(|| previous.map(|source| source.install_path.clone()))
                    .unwrap_or_else(|| infer_install_path().display().to_string()),
                installed_version: previous
                    .map(|s| s.installed_version.clone())
                    .unwrap_or_default(),
                head_cid: head_cid
                    .unwrap_or_else(|| previous.map(|s| s.head_cid.clone()).unwrap_or_default()),
                publisher_node_id: publisher_node_id.unwrap_or_else(|| {
                    previous
                        .map(|s| s.publisher_node_id.clone())
                        .unwrap_or_default()
                }),
                ipns_name: ipns_name
                    .unwrap_or_else(|| previous.map(|s| s.ipns_name.clone()).unwrap_or_default()),
            };
            if let Some(previous) = previous {
                if previous.publisher_dids != source.publisher_dids && !confirm(previous, &source)?
                {
                    anyhow::bail!(say!("cli.release_signer_change_cancelled_trusted"));
                }
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let has_gateways = !source.gateways.is_empty();
            config.upsert_source(source);
            if config.default_source.is_empty() {
                config.default_source = name.clone();
            }
            let _writer = crate::install_transaction::acquire_installed_writer(data_dir)?;
            // A new port on an approved host needs its own entry before the next read.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let _policy = has_gateways
                .then(|| crate::carrier_www::sign_gateways(data_dir, Some(&config)))
                .transpose()?;
            write_trusted_sources(data_dir, &config)?;

            tell!("cli.trusted_source_name_saved", name = name);
        }
        SourceCommand::List => {
            if config.sources.is_empty() {
                tell!("cli.no_trusted_sources_configured");
            } else {
                tell!("cli.trusted_sources");
                for source in &config.sources {
                    let marker = if config.default_source == source.name {
                        " [default]"
                    } else {
                        ""
                    };
                    let publisher = source.publisher_dids.first().cloned().unwrap_or_default();
                    tell!(
                        "cli.name_marker_publisher_publisher_channel",
                        name = source.name,
                        marker = marker,
                        publisher = publisher,
                        channel = if source.channel.is_empty() {
                            told!("cli.stable")
                        } else {
                            &source.channel
                        },
                        installed_version = if source.installed_version.is_empty() {
                            told!("cli.unknown")
                        } else {
                            &source.installed_version
                        }
                    );
                }
            }
        }
        SourceCommand::Show { name } => {
            let source = config
                .source_named(name.as_deref())
                .ok_or_else(|| anyhow::anyhow!(say!("cli.trusted_source_not_found")))?;
            tell!("cli.source_name", name = source.name);
            tell!(
                "cli.publisher_publisher_dids",
                publisher_dids = source.publisher_dids.first().cloned().unwrap_or_default()
            );
            tell!(
                "cli.channel_channel_7",
                channel = if source.channel.is_empty() {
                    told!("cli.stable")
                } else {
                    &source.channel
                }
            );
            tell!(
                "cli.version_installed_version",
                installed_version = if source.installed_version.is_empty() {
                    told!("cli.unknown")
                } else {
                    &source.installed_version
                }
            );
            tell!(
                "cli.discovery_discovery_uri",
                discovery_uri = if source.discovery_uri.is_empty() {
                    told!("cli.unknown")
                } else {
                    &source.discovery_uri
                }
            );
            tell!(
                "cli.bootstrap_connect_ticket",
                connect_ticket = if source.connect_ticket.is_empty() {
                    told!("cli.none")
                } else {
                    told!("cli.peer_ticket_configured")
                }
            );
            tell!(
                "cli.head_cid_head_cid",
                head_cid = if source.head_cid.is_empty() {
                    told!("cli.unknown")
                } else {
                    &source.head_cid
                }
            );
            tell!(
                "cli.install_install_path",
                install_path = if source.install_path.is_empty() {
                    told!("cli.unknown")
                } else {
                    &source.install_path
                }
            );
            tell!(
                "cli.node_id_publisher_node_id",
                publisher_node_id = if source.publisher_node_id.is_empty() {
                    told!("cli.none")
                } else {
                    &source.publisher_node_id
                }
            );
            tell!(
                "cli.ipns_ipns_name",
                ipns_name = if source.ipns_name.is_empty() {
                    told!("cli.none")
                } else {
                    &source.ipns_name
                }
            );
            if source.gateways.is_empty() {
                tell!("cli.gateways_none");
            } else {
                tell!(
                    "cli.gateways_gateways",
                    gateways = source.gateways.join(", ")
                );
            }
        }
        SourceCommand::SwitchChannel { name, channel } => {
            let source = switch_source_channel(
                data_dir,
                name.as_deref(),
                &channel,
                source_discovery_uri_fn,
            )?;
            tell!(
                "cli.trusted_source_name_now_tracks_channel",
                name = source.name,
                channel = source.channel
            );
        }
        SourceCommand::Verify { name } => {
            let source = config
                .source_named(name.as_deref())
                .ok_or_else(|| anyhow::anyhow!(say!("cli.trusted_source_not_found")))?;
            let binary = Path::new(&source.install_path);
            let parent = std::fs::canonicalize(binary.parent().ok_or_else(|| {
                anyhow::anyhow!(say!("cli.installed_binary_parent_is_unavailable"))
            })?)?;
            let binary = parent.join(binary.file_name().ok_or_else(|| {
                anyhow::anyhow!(say!("cli.installed_binary_basename_is_unavailable"))
            })?);
            let guard = crate::install_transaction::InstallationGuard::acquire(&parent)?;
            let installed =
                crate::installed_release::load_or_migrate(data_dir, &binary, source, &guard)?;
            let head_path = installation_release_head_path(data_dir);
            if !head_path.exists() {
                anyhow::bail!(
                    say!("cli.no_local_release_head_found_at_head_path"),
                    head_path = head_path.display()
                );
            }
            let head_bytes = installed.head;
            let (head, signer) = crate::crypto::verify_release_envelope_against_dids(
                &head_bytes,
                "elastos.release.head.v1",
                &source.publisher_dids,
            )?;
            let payload = &head["payload"];
            tell!("cli.trusted_source_name_verified", name = source.name);
            tell!("cli.signer_signer", signer = signer);
            tell!(
                "cli.channel_channel_8",
                channel = payload["channel"].as_str().unwrap_or(told!("cli.unknown"))
            );
            tell!(
                "cli.version_version_4",
                version = payload["version"].as_str().unwrap_or(told!("cli.unknown"))
            );
            tell!(
                "cli.release_latest_release_cid",
                latest_release_cid = payload["latest_release_cid"]
                    .as_str()
                    .unwrap_or(told!("cli.unknown"))
            );
        }
    }

    Ok(())
}

fn validate_file_pins(cid: &str, sha256: &str, size: u64) -> anyhow::Result<()> {
    let parsed: cid::Cid = cid.parse()?;
    anyhow::ensure!(
        parsed.to_string() == cid,
        say!("cli.artifact_cid_must_use_its_canonical_spelling")
    );
    anyhow::ensure!(
        sha256.len() == 64
            && sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        say!("cli.artifact_sha_256_must_be_lowercase")
    );
    anyhow::ensure!(
        size > 0 && size <= 16 * 1024 * 1024 * 1024,
        say!("cli.artifact_size_must_be_1_16_gib")
    );
    Ok(())
}

async fn admit_file_download(
    file: &mut tokio::fs::File,
    sha256: &str,
    size: u64,
) -> anyhow::Result<()> {
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    anyhow::ensure!(
        file.metadata().await?.len() == size,
        say!("cli.artifact_length_differs_from_its_pin")
    );
    file.rewind().await?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    anyhow::ensure!(
        hex::encode(digest.finalize()) == sha256,
        say!("cli.artifact_checksum_differs_from_its_pin")
    );
    file.sync_all().await?;
    Ok(())
}

/// Build-time artifact acquisition uses the normal bounded Carrier file stream.
/// Publisher identity and independently supplied bytes pins remain separate inputs.
pub async fn fetch_source_file(
    data: &Path,
    name: &str,
    cid: &str,
    sha256: &str,
    size: u64,
    output: &Path,
) -> anyhow::Result<()> {
    validate_file_pins(cid, sha256, size)?;
    let config = load_trusted_sources(data)?;
    let source = config
        .sources
        .iter()
        .find(|source| source.name == name)
        .ok_or_else(|| anyhow::anyhow!(say!("cli.named_artifact_source_is_absent")))?;
    let peer: iroh::PublicKey = source.publisher_node_id.parse()?;
    anyhow::ensure!(
        peer.to_string() == source.publisher_node_id,
        say!("cli.artifact_source_requires_one_canonical_node")
    );
    anyhow::ensure!(
        !output.exists() && output.symlink_metadata().is_err(),
        say!("cli.artifact_output_already_exists")
    );
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    crate::install_transaction::require_controller_update_space(parent, size)?;
    let temporary = tempfile::NamedTempFile::new_in(parent)?;
    let mut file = tokio::fs::File::from_std(temporary.as_file().try_clone()?);
    let mut displayed = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let mut checked = 0;
    let mut progress = |received: u64, total: u64| -> anyhow::Result<()> {
        if received == 0
            || received == total
            || received.saturating_sub(checked) >= 16 * 1024 * 1024
        {
            crate::install_transaction::require_controller_update_space(
                parent,
                total.saturating_sub(received),
            )?;
            checked = received;
        }
        if received == 0
            || received == total
            || displayed.elapsed() >= std::time::Duration::from_secs(1)
        {
            tell_error!(
                "cli.artifact_download_received_total_bytes",
                received = received,
                total = total
            );
            displayed = std::time::Instant::now();
        }
        Ok(())
    };
    crate::carrier::fetch_file_from_trusted_source_to_bound(
        source,
        cid,
        &mut file,
        size,
        &mut progress,
        None,
    )
    .await?;
    admit_file_download(&mut file, sha256, size).await?;
    drop(file);
    temporary.persist_noclobber(output)?;
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// The SourceCommand enum — CLI definition for `elastos source` subcommand.
/// Kept here so that the handler can reference it directly.
#[derive(clap::Subcommand)]
pub enum SourceCommand {
    #[command(about = say!("cli.stream_a_pinned_immutable_artifact_from_an"))]
    FetchFile {
        #[arg(long)]
        source: String,
        #[arg(help = say!("cli.canonical_cid_served_as_the_publishers"))]
        #[arg(long)]
        cid: String,
        #[arg(long)]
        sha256: String,
        #[arg(long)]
        size: u64,
        #[arg(long)]
        output: PathBuf,
    },
    #[command(about = say!("cli.add_or_update_a_trusted_release_source"))]
    Add {
        #[arg(help = say!("cli.source_name_unique_identifier"))]
        #[arg(long, default_value = "default")]
        name: String,
        #[arg(help = say!("cli.trusted_publisher_did"))]
        #[arg(long)]
        publisher: String,
        #[arg(help = say!("cli.release_channel_keeps_the_existing_channel_or"))]
        #[arg(long)]
        channel: Option<String>,
        #[arg(help = say!("cli.explicit_elastos_discovery_uri_for_this"))]
        #[arg(long)]
        discovery_uri: Option<String>,
        #[arg(help = say!("cli.peer_ticket_used_to_bootstrap_directly_to_the"))]
        #[arg(long)]
        connect_ticket: Option<String>,
        #[arg(help = say!("cli.preferred_gateway_url_repeatable"))]
        #[arg(long = "gateway")]
        gateways: Vec<String>,
        #[arg(help = say!("cli.installed_binary_path_for_future_updates"))]
        #[arg(long)]
        install_path: Option<PathBuf>,
        #[arg(help = say!("cli.known_head_cid_for_this_source"))]
        #[arg(long)]
        head_cid: Option<String>,
        #[arg(help = say!("cli.publishers_stable_raw_iroh_endpoint_id_for"))]
        #[arg(long)]
        publisher_node_id: Option<String>,
        #[arg(help = say!("cli.ipns_name_for_mutable_release_head_pointer"))]
        #[arg(long)]
        ipns_name: Option<String>,
    },
    #[command(about = say!("cli.list_trusted_release_sources"))]
    List,
    #[command(about = say!("cli.show_details_for_a_trusted_source"))]
    Show {
        #[arg(help = say!("cli.source_name_defaults_to_the_current_default"))]
        name: Option<String>,
    },
    #[command(about = say!("cli.change_the_subscribed_channel_for_a_source"))]
    SwitchChannel {
        #[arg(help = say!("cli.source_name_defaults_to_the_current_default"))]
        #[arg(long)]
        name: Option<String>,
        #[arg(help = say!("cli.new_channel_name"))]
        channel: String,
    },
    #[command(about = say!("cli.verify_the_locally_saved_release_head_against"))]
    Verify {
        #[arg(help = say!("cli.source_name_defaults_to_the_current_default"))]
        name: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Power goes at every step of a channel change. The next start reads the
    /// old list or the new one, also when the name is a link.
    #[cfg(unix)]
    #[test]
    fn a_stop_during_a_channel_change_leaves_a_whole_source_list() {
        use elastos_common::durable_file::stop_after;
        for steps in 0.. {
            assert!(steps < 20, "the list has no place to stop it");
            let home = tempfile::tempdir().unwrap();
            let mut config = TrustedSourcesConfig::empty();
            config.default_source = "old".into();
            write_trusted_sources(home.path(), &config).unwrap();
            config.default_source = "new".into();
            let done = stop_after(steps, || write_trusted_sources(home.path(), &config));
            let now = load_trusted_sources(home.path()).unwrap().default_source;
            assert!(now == "new" || (done.is_none() && now == "old"), "{now}");
            if let Some(done) = done {
                done.unwrap();
                assert!(steps >= 4);
                break;
            }
        }
        let home = tempfile::tempdir().unwrap();
        let target = home.path().join("elsewhere.json");
        std::fs::write(&target, "the old list").unwrap();
        std::os::unix::fs::symlink(&target, trusted_sources_path(home.path())).unwrap();
        write_trusted_sources(home.path(), &TrustedSourcesConfig::empty()).unwrap();
        assert!(std::fs::read(&target).unwrap().starts_with(b"{"));
        assert!(trusted_sources_path(home.path()).is_symlink());
    }

    /// What an older version could leave. The sentence says what to do.
    #[cfg(unix)]
    #[test]
    fn a_cut_source_list_is_explained() {
        let home = tempfile::tempdir().unwrap();
        for cut in ["", "\0\0\0\0", "{\"schema\": \"elastos.trusted"] {
            std::fs::write(trusted_sources_path(home.path()), cut).unwrap();
            let error = load_trusted_sources(home.path()).unwrap_err().to_string();
            assert!(error.contains("was not saved completely"), "{error}");
            assert!(error.contains("run install.sh again"), "{error}");
        }
        // An empty file that everybody may write is refused for that.
        use std::os::unix::fs::PermissionsExt;
        let path = trusted_sources_path(home.path());
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        let error = load_trusted_sources(home.path()).unwrap_err().to_string();
        assert!(!error.contains("was not saved completely"), "{error}");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        for changed_by_hand in ["[]", "{\"schema\" \"elastos\"}"] {
            std::fs::write(trusted_sources_path(home.path()), changed_by_hand).unwrap();
            let error = load_trusted_sources(home.path()).unwrap_err().to_string();
            assert!(!error.contains("was not saved completely"), "{error}");
        }
    }

    #[test]
    fn file_pins_require_canonical_content_identity_and_bounded_bytes() {
        let multihash = cid::multihash::Multihash::<64>::wrap(0x12, &[1u8; 32]).unwrap();
        let cid = cid::Cid::new_v1(0x55, multihash).to_string();
        let hash = "ab".repeat(32);
        validate_file_pins(&cid, &hash, 1).unwrap();
        for (id, checksum, size) in [
            ("../file", hash.as_str(), 1),
            (cid.as_str(), "ABCDEF", 1),
            (cid.as_str(), hash.as_str(), 0),
            (cid.as_str(), hash.as_str(), 16 * 1024 * 1024 * 1024 + 1),
        ] {
            assert!(validate_file_pins(id, checksum, size).is_err());
        }
    }

    #[tokio::test]
    async fn file_admission_checks_actual_bytes_and_size_before_publication() {
        use sha2::{Digest, Sha256};
        let temporary = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(temporary.path(), b"verified artifact").unwrap();
        let mut file = tokio::fs::File::from_std(temporary.as_file().try_clone().unwrap());
        let hash = hex::encode(Sha256::digest(b"verified artifact"));
        admit_file_download(&mut file, &hash, 17).await.unwrap();
        assert!(admit_file_download(&mut file, &hash, 18).await.is_err());
        assert!(admit_file_download(&mut file, &"00".repeat(32), 17)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn file_fetch_requires_an_explicit_named_source_before_creating_output() {
        let dir = tempfile::tempdir().unwrap();
        let multihash = cid::multihash::Multihash::<64>::wrap(0x12, &[1u8; 32]).unwrap();
        let cid = cid::Cid::new_v1(0x55, multihash).to_string();
        let output = dir.path().join("artifact");
        let error = fetch_source_file(dir.path(), "missing", &cid, &"00".repeat(32), 1, &output)
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("Named artifact source is absent"));
        assert!(!output.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    // RFC 8032 public DID and a disposable pre-signed envelope from install-bootstrap-test.py.
    // These tests use public verification data only.
    const OLD_DID: &str = "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw";
    const NEW_DID: &str = "did:key:z6MkvDqGT54cXesYGvABpF1UapVNwjCqRcafi4Px6Thv5T3Z";

    fn discovery_uri(publisher: &str, channel: &str) -> String {
        format!("elastos://source/{channel}/{publisher}")
    }

    fn fixture_install_path() -> String {
        // The installed-writer check admits only an absolute path. This
        // directory is absent, so the check holds no writer and the save
        // still writes the source file. A leading slash is not absolute
        // on Windows.
        let unix_path = "/fixture/bin/elastos";
        if std::path::Path::new(unix_path).is_absolute() {
            unix_path.to_string()
        } else {
            r"C:\fixture\bin\elastos".to_string()
        }
    }

    fn fixture_source() -> TrustedSource {
        TrustedSource {
            name: "fixture".into(),
            publisher_dids: vec![OLD_DID.into()],
            channel: "canary".into(),
            discovery_uri: discovery_uri(OLD_DID, "canary"),
            connect_ticket: "fixture-ticket".into(),
            gateways: vec!["https://fixture.invalid".into()],
            install_path: fixture_install_path(),
            installed_version: "0.7.1".into(),
            head_cid: "fixture-head".into(),
            publisher_node_id: "fixture-delivery-node".into(),
            ipns_name: "fixture-ipns".into(),
        }
    }

    fn source_add(publisher: &str) -> SourceCommand {
        SourceCommand::Add {
            name: "fixture".into(),
            publisher: publisher.into(),
            channel: None,
            discovery_uri: None,
            connect_ticket: None,
            gateways: Vec::new(),
            install_path: None,
            head_cid: None,
            publisher_node_id: None,
            ipns_name: None,
        }
    }

    fn save_fixture(data_dir: &Path, source: TrustedSource) {
        let mut config = TrustedSourcesConfig::empty();
        config.upsert_source(source);
        let mut other = fixture_source();
        other.name = "other".into();
        config.upsert_source(other);
        config.default_source = "other".into();
        save_trusted_sources(data_dir, &config).unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn bus2_rejected_gateway_change_preserves_both_files() -> anyhow::Result<()> {
        use crate::carrier::web_gateway_policy::{TooManyGateways, FILE};

        let dir = tempfile::tempdir()?;
        let home = dir.path();
        elastos_identity::load_or_create_did(home)?;
        let mut source = fixture_source();
        source.publisher_node_id = crate::carrier::did_to_public_key(OLD_DID)
            .unwrap()
            .to_string();
        source.gateways = (1..=16)
            .map(|port| format!("https://fixture.invalid:{port}"))
            .collect();
        save_fixture(home, source.clone());
        crate::carrier_www::set_policy(home, true, None)?;
        let saved = || -> anyhow::Result<_> {
            Ok((
                std::fs::read(trusted_sources_path(home))?,
                std::fs::read(home.join("carrier").join(FILE))?,
            ))
        };
        let before = saved()?;
        let change = |mut origins: Vec<String>| {
            let mut add = source_add(NEW_DID);
            let SourceCommand::Add { gateways, .. } = &mut add else {
                unreachable!()
            };
            origins.push("https://fixture.invalid:8443".into());
            *gateways = origins;
            run_source_command_with_confirmation(add, discovery_uri, home, |_, _| Ok(true))
        };
        assert!(change(source.gateways).unwrap_err().is::<TooManyGateways>());
        assert_eq!(saved()?, before);
        crate::carrier_www::set_policy(home, true, None)?;
        std::fs::write(home.join("carrier/www-policy.json"), "{")?;
        assert!(change(Vec::new()).is_err());
        assert_eq!(saved()?, before);
        crate::carrier_www::set_policy(home, true, None)?;
        std::fs::remove_file(home.join("identity/device.key"))?;
        assert!(change(Vec::new()).is_err());
        assert_eq!(saved()?, before);
        Ok(())
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn bus2_web_access_holds_the_carrier_folder_during_approval() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        crate::carrier_www::set_policy(home, false, None)?;
        let other = std::fs::File::open(home.join("carrier"))?;
        crate::carrier_www::set_policy_if(home, true, None, || {
            assert!(matches!(
                other.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
            Ok(true)
        })?;
        other.try_lock().unwrap();
        Ok(())
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn bus2_gateway_port_changes_without_restarting_home() -> anyhow::Result<()> {
        use crate::carrier::web_gateway_policy::{load_from_data_dir, with_trusted_gateways};

        let dir = tempfile::tempdir()?;
        let home = dir.path();
        elastos_identity::load_or_create_did(home)?;
        let mut source = fixture_source();
        source.publisher_node_id = crate::carrier::did_to_public_key(OLD_DID)
            .unwrap()
            .to_string();
        save_fixture(home, source);
        let host = "fixture.invalid";
        crate::carrier_www::set_policy(home, true, Some(vec![host.into()]))?;
        let before = load_from_data_dir(home)?;
        assert_eq!(before.len(), 1);
        let pending =
            || with_trusted_gateways(home, &load_trusted_sources(home)?, |name| name == host);
        assert!(pending()?.is_none());

        let mut add = source_add(OLD_DID);
        let SourceCommand::Add { gateways, .. } = &mut add else {
            unreachable!()
        };
        let new = "https://fixture.invalid:8443";
        gateways.push(new.into());
        run_source_command_with_confirmation(add, discovery_uri, home, |_, _| Ok(false))?;
        let saved = load_trusted_sources(home)?;
        assert_eq!(saved.source_named(Some("fixture")).unwrap().gateways, [new]);
        assert_ne!(load_from_data_dir(home)?, before);
        assert!(
            pending()?.is_none(),
            "the new port still needs to be signed"
        );
        Ok(())
    }

    #[test]
    fn retrust_preserves_settings_and_other_sources_after_reload() {
        let dir = tempfile::tempdir().unwrap();
        save_fixture(dir.path(), fixture_source());
        let before = load_trusted_sources(dir.path()).unwrap();
        run_source_command_with_confirmation(
            source_add(NEW_DID),
            discovery_uri,
            dir.path(),
            |old, new| {
                assert_eq!(old.publisher_dids, [OLD_DID]);
                assert_eq!(new.publisher_dids, [NEW_DID]);
                Ok(true)
            },
        )
        .unwrap();
        let after = load_trusted_sources(dir.path()).unwrap();
        let mut expected = serde_json::to_value(&before).unwrap();
        expected["sources"][0]["publisher_dids"] = serde_json::json!([NEW_DID]);
        expected["sources"][0]["discovery_uri"] = discovery_uri(NEW_DID, "canary").into();
        assert_eq!(serde_json::to_value(after).unwrap(), expected);
    }

    #[test]
    fn retrust_cancel_eof_and_wrong_confirmation_preserve_original_bytes() {
        let dir = tempfile::tempdir().unwrap();
        save_fixture(dir.path(), fixture_source());
        let before = std::fs::read(trusted_sources_path(dir.path())).unwrap();
        for response in ["\n", "", OLD_DID, "yes\n"] {
            let mut input = std::io::Cursor::new(response.as_bytes());
            let mut output = Vec::new();
            let result = run_source_command_with_confirmation(
                source_add(NEW_DID),
                discovery_uri,
                dir.path(),
                |old, new| confirm_signer_change_with_io(old, new, &mut input, &mut output),
            );
            assert!(result.unwrap_err().to_string().contains("cancelled"));
            assert_eq!(
                std::fs::read(trusted_sources_path(dir.path())).unwrap(),
                before
            );
            let prompt = String::from_utf8(output).unwrap();
            assert!(prompt.contains(OLD_DID));
            assert!(prompt.contains(NEW_DID));
        }
    }

    #[test]
    fn retrust_accepts_only_exact_public_did_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        save_fixture(dir.path(), fixture_source());
        let mut input = std::io::Cursor::new(format!("{NEW_DID}\n"));
        run_source_command_with_confirmation(
            source_add(NEW_DID),
            discovery_uri,
            dir.path(),
            |old, new| confirm_signer_change_with_io(old, new, &mut input, &mut Vec::new()),
        )
        .unwrap();
        assert_eq!(
            load_trusted_sources(dir.path()).unwrap().sources[0].publisher_dids,
            [NEW_DID]
        );
    }

    #[test]
    fn retrust_refuses_invalid_did_and_channel_before_confirmation_or_write() {
        let dir = tempfile::tempdir().unwrap();
        save_fixture(dir.path(), fixture_source());
        let before = std::fs::read(trusted_sources_path(dir.path())).unwrap();
        for publisher in [
            "did:key:invalid".to_string(),
            format!("{NEW_DID}#key"),
            format!(" {NEW_DID}"),
            format!("{OLD_DID},{NEW_DID}"),
        ] {
            assert!(run_source_command_with_confirmation(
                source_add(&publisher),
                discovery_uri,
                dir.path(),
                |_, _| panic!("invalid DID reached confirmation")
            )
            .is_err());
            assert_eq!(
                std::fs::read(trusted_sources_path(dir.path())).unwrap(),
                before
            );
        }
        for channel_value in ["nightly", ""] {
            let mut cmd = source_add(NEW_DID);
            if let SourceCommand::Add { channel, .. } = &mut cmd {
                *channel = Some(channel_value.into());
            }
            assert!(run_source_command_with_confirmation(
                cmd,
                discovery_uri,
                dir.path(),
                |_, _| panic!("invalid channel reached confirmation")
            )
            .is_err());
            assert_eq!(
                std::fs::read(trusted_sources_path(dir.path())).unwrap(),
                before
            );
        }
    }

    #[test]
    fn retrust_preserves_custom_discovery_and_applies_explicit_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let mut source = fixture_source();
        source.discovery_uri = "elastos://custom/fixture".into();
        save_fixture(dir.path(), source);
        run_source_command_with_confirmation(
            source_add(NEW_DID),
            discovery_uri,
            dir.path(),
            |_, _| Ok(true),
        )
        .unwrap();
        assert_eq!(
            load_trusted_sources(dir.path()).unwrap().sources[0].discovery_uri,
            "elastos://custom/fixture"
        );
        let mut cmd = source_add(NEW_DID);
        if let SourceCommand::Add {
            channel,
            discovery_uri,
            connect_ticket,
            gateways,
            install_path,
            head_cid,
            publisher_node_id,
            ipns_name,
            ..
        } = &mut cmd
        {
            *channel = Some("jetson-test".into());
            *discovery_uri = Some("elastos://custom/replacement".into());
            *connect_ticket = Some("replacement-ticket".into());
            *gateways = vec![" https://replacement.invalid/ ".into()];
            *install_path = Some(PathBuf::from("/fixture/new/elastos"));
            *head_cid = Some("replacement-head".into());
            *publisher_node_id = Some("replacement-delivery-node".into());
            *ipns_name = Some("replacement-ipns".into());
        }
        run_source_command_with_confirmation(cmd, discovery_uri, dir.path(), |_, _| {
            panic!("unchanged signer reached confirmation")
        })
        .unwrap();
        let reloaded = load_trusted_sources(dir.path()).unwrap();
        let source = &reloaded.sources[0];
        assert_eq!(source.channel, "jetson-test");
        assert_eq!(source.discovery_uri, "elastos://custom/replacement");
        assert_eq!(source.connect_ticket, "replacement-ticket");
        assert_eq!(source.gateways, ["https://replacement.invalid"]);
        assert_eq!(source.install_path, "/fixture/new/elastos");
        assert_eq!(source.head_cid, "replacement-head");
        assert_eq!(source.publisher_node_id, "replacement-delivery-node");
        assert_eq!(source.ipns_name, "replacement-ipns");
        assert_eq!(source.installed_version, "0.7.1");
    }

    #[test]
    fn retrust_fresh_source_defaults_stable_and_existing_legacy_channel_stays_empty() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = source_add(NEW_DID);
        if let SourceCommand::Add { install_path, .. } = &mut cmd {
            *install_path = Some(dir.path().join("bin/elastos"));
        }
        run_source_command_with_confirmation(cmd, discovery_uri, dir.path(), |_, _| {
            panic!("fresh source reached confirmation")
        })
        .unwrap();
        let source = load_trusted_sources(dir.path()).unwrap().sources.remove(0);
        assert_eq!(source.channel, "stable");
        assert_eq!(source.discovery_uri, discovery_uri(NEW_DID, "stable"));
        let mut source = fixture_source();
        source.channel.clear();
        save_fixture(dir.path(), source);
        run_source_command_with_confirmation(
            source_add(NEW_DID),
            discovery_uri,
            dir.path(),
            |_, _| Ok(true),
        )
        .unwrap();
        assert_eq!(
            load_trusted_sources(dir.path()).unwrap().sources[0].channel,
            ""
        );
    }

    #[test]
    fn retrust_replaces_multiple_signers_with_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut source = fixture_source();
        source.publisher_dids.push(NEW_DID.into());
        save_fixture(dir.path(), source);
        run_source_command_with_confirmation(
            source_add(NEW_DID),
            discovery_uri,
            dir.path(),
            |_, _| Ok(true),
        )
        .unwrap();
        assert_eq!(
            load_trusted_sources(dir.path()).unwrap().sources[0].publisher_dids,
            [NEW_DID]
        );
    }

    #[test]
    fn retrust_accepts_new_public_signature_and_refuses_old_anchor_before_signature_check() {
        let dir = tempfile::tempdir().unwrap();
        save_fixture(dir.path(), fixture_source());
        let signed_release = serde_json::to_vec(&serde_json::json!({
            "payload": {"schema": "elastos.release/v1", "version": "0.7.1", "channel": "stable",
                "platforms": {"x86_64-linux": {
                    "binary": {"cid": "binary-a", "sha256": "a".repeat(64)},
                    "components": {"cid": "components", "sha256": "b".repeat(64)}}}},
            "signer_did": NEW_DID,
            "signature": "e976be583f98da06863071e4f2006dc2ea97fd77451fbc278ef23fcc3e1f97bad27abe6f617c11b262994838b49896b2ded44b57531f62d3bcea70e2cefd2b06"
        })).unwrap();
        run_source_command_with_confirmation(
            source_add(NEW_DID),
            discovery_uri,
            dir.path(),
            |_, _| Ok(true),
        )
        .unwrap();
        let persisted = std::fs::read(trusted_sources_path(dir.path())).unwrap();
        let config = load_trusted_sources(dir.path()).unwrap();
        let trusted_dids = &config.sources[0].publisher_dids;
        assert_eq!(trusted_dids, &[NEW_DID]);
        crate::crypto::verify_release_envelope_against_dids(
            &signed_release,
            "elastos.release.v1",
            trusted_dids,
        )
        .unwrap();

        // An independently signed OLD_DID fixture is unavailable. This envelope
        // proves that the old anchor is refused before signature validation;
        // the NEW_DID envelope above separately proves signature acceptance.
        let old_signer_envelope = serde_json::to_vec(&serde_json::json!({
            "signer_did": OLD_DID,
            "payload": {},
            "signature": "invalid-signature"
        }))
        .unwrap();
        let error = crate::crypto::verify_release_envelope_against_dids(
            &old_signer_envelope,
            "elastos.release.v1",
            trusted_dids,
        )
        .unwrap_err();
        assert!(error.to_string().contains("Signer key mismatch"));
        assert_eq!(
            std::fs::read(trusted_sources_path(dir.path())).unwrap(),
            persisted
        );
    }

    #[test]
    fn system_channel_choice_cli_preserves_other_settings_and_rejects_retired_destination() {
        let dir = tempfile::tempdir().unwrap();
        save_fixture(dir.path(), fixture_source());
        let before = load_trusted_sources(dir.path()).unwrap();
        let switch = |channel: &str| {
            run_source_command_with_confirmation(
                SourceCommand::SwitchChannel {
                    name: Some("fixture".into()),
                    channel: channel.into(),
                },
                discovery_uri,
                dir.path(),
                |_, _| panic!("channel changes keep the publisher"),
            )
        };
        assert!(switch("jetson-test").is_err());
        switch("stable").unwrap();
        let mut expected = serde_json::to_value(&before).unwrap();
        expected["sources"][0]["channel"] = serde_json::json!("stable");
        expected["sources"][0]["discovery_uri"] = discovery_uri(OLD_DID, "stable").into();
        assert_eq!(
            serde_json::to_value(load_trusted_sources(dir.path()).unwrap()).unwrap(),
            expected
        );
    }

    #[test]
    fn test_validate_release_channel_accepts_supported_channels() {
        for channel in ["stable", "canary", "jetson-test"] {
            validate_release_channel(channel).unwrap();
        }
    }

    #[test]
    fn test_validate_release_channel_rejects_unknown_channels() {
        let err = validate_release_channel("nightly").unwrap_err();
        assert!(err.to_string().contains("Allowed channels"));
    }
}
