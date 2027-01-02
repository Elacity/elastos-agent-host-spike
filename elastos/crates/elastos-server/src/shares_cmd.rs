use std::sync::Arc;

use elastos_runtime::provider::ProviderRegistry;

pub async fn run_shares(cmd: crate::SharesCommand) -> anyhow::Result<()> {
    match cmd {
        crate::SharesCommand::List => {
            let catalog = elastos_server::shares::load_share_catalog()?;
            if catalog.channels.is_empty() {
                tell!("cli.no_shares_yet_use_elastos_share_to_publish");
            } else {
                tell!(
                    "cli.value_value_2_value_3_cid",
                    value = format_args!("{:<20}", told!("cli.column_channel")),
                    value_2 = format_args!("{:>4}", told!("cli.column_version")),
                    value_3 = format_args!("{:<10}", told!("cli.column_status"))
                );
                for (name, channel) in &catalog.channels {
                    let did_suffix = channel
                        .author_did
                        .as_ref()
                        .or(catalog.author_did.as_ref())
                        .map(|did| {
                            if did.len() > 20 {
                                format!(" [{}...{}]", &did[..12], &did[did.len() - 3..])
                            } else {
                                format!(" [{}]", did)
                            }
                        })
                        .unwrap_or_default();
                    let prov_indicator = channel
                        .history
                        .last()
                        .and_then(|entry| entry.provenance_cid.as_ref())
                        .map(|_| " [attested]")
                        .unwrap_or("");
                    let head_indicator = channel.head_cid.as_ref().map(|_| " [head]").unwrap_or("");
                    println!(
                        "{:<20} {:>4} {:<10} {}{}{}{}",
                        name,
                        channel.latest_version,
                        channel.status,
                        channel.latest_cid,
                        did_suffix,
                        prov_indicator,
                        head_indicator
                    );
                }
            }
        }
        crate::SharesCommand::History { channel } => {
            let catalog = elastos_server::shares::load_share_catalog()?;
            match catalog.channels.get(&channel) {
                Some(share_channel) => {
                    tell!("cli.channel_channel_5", channel = channel);
                    tell!(
                        "cli.value_value_2_cid",
                        value = format_args!("{:>4}", told!("cli.column_version")),
                        value_2 = format_args!("{:>12}", told!("cli.column_created"))
                    );
                    for entry in &share_channel.history {
                        let prov = entry
                            .provenance_cid
                            .as_ref()
                            .map(|cid| {
                                let truncated = if cid.len() > 16 {
                                    &cid[..16]
                                } else {
                                    cid.as_str()
                                };
                                format!("  prov:{}", truncated)
                            })
                            .unwrap_or_default();
                        println!(
                            "{:>4}  {:>12}  {}{}",
                            entry.version, entry.created_at, entry.cid, prov
                        );
                    }
                }
                None => tell!("cli.channel_channel_not_found", channel = channel),
            }
        }
        crate::SharesCommand::DeleteLocal { channel } => {
            let _changing = elastos_server::shares::lock_share_catalog().await?;
            let mut catalog = elastos_server::shares::load_share_catalog()?;
            if catalog.channels.remove(&channel).is_some() {
                elastos_server::shares::save_share_catalog(&catalog)?;
                tell!(
                    "cli.removed_channel_channel_from_local_catalog",
                    channel = channel
                );
                tell!("cli.note_published_content_may_remain_available");
            } else {
                tell!("cli.channel_channel_not_found", channel = channel);
            }
        }
        crate::SharesCommand::Archive { channel } => {
            mutate_channel_status(
                crate::get_content_registry(),
                &channel,
                elastos_server::shares::ChannelStatus::Archived,
                None,
                say!("cli.channel_channel_archived"),
                say!("cli.channel_channel_is_already_archived"),
            )
            .await?;
        }
        crate::SharesCommand::Unarchive { channel } => {
            mutate_channel_status(
                crate::get_content_registry(),
                &channel,
                elastos_server::shares::ChannelStatus::Active,
                None,
                say!("cli.channel_channel_restored_to_active"),
                say!("cli.channel_channel_is_not_archived"),
            )
            .await?;
        }
        crate::SharesCommand::Revoke { channel, reason } => {
            mutate_channel_status(
                crate::get_content_registry(),
                &channel,
                elastos_server::shares::ChannelStatus::Revoked,
                Some(reason),
                say!("cli.channel_channel_is_marked_as_revoked_only"),
                "",
            )
            .await?;
            tell!("cli.note_published_content_may_remain_available");
        }
        crate::SharesCommand::SetDid { did } => {
            if !did.starts_with("did:key:") {
                anyhow::bail!(say!("cli.did_must_start_with_did_key_got_did"), did = did);
            }
            let _changing = elastos_server::shares::lock_share_catalog().await?;
            let mut catalog = elastos_server::shares::load_share_catalog()?;
            catalog.author_did = Some(did.clone());
            elastos_server::shares::save_share_catalog(&catalog)?;
            tell!("cli.default_author_did_set_did", did = did);
        }
        crate::SharesCommand::Head { channel } => {
            let content_registry = crate::get_content_registry().await?;
            let catalog = elastos_server::shares::load_share_catalog()?;
            match catalog.channels.get(&channel) {
                Some(share_channel) => match &share_channel.head_cid {
                    Some(head_cid) => {
                        tell!("cli.fetching_head_head_cid", head_cid = head_cid);
                        let head_bytes = elastos_server::content::fetch_bytes_via_provider(
                            &content_registry,
                            head_cid,
                            None,
                        )
                        .await?;
                        match elastos_server::shares::verify_channel_head(&head_bytes) {
                            Ok(head) => {
                                let expected_did = share_channel
                                    .author_did
                                    .as_deref()
                                    .or(catalog.author_did.as_deref());
                                let trusted = match expected_did {
                                    Some(did) => head.payload.signer_did == did,
                                    None => true,
                                };
                                if trusted {
                                    tell!("cli.head_valid_trusted");
                                } else {
                                    tell!(
                                        "cli.head_valid_untrusted_signer_expected_expected",
                                        expected_did = expected_did.unwrap_or(told!("cli.none_2"))
                                    );
                                }
                                tell!("cli.channel_channel_6", channel = head.payload.channel);
                                tell!(
                                    "cli.latest_cid_latest_cid",
                                    latest_cid = head.payload.latest_cid
                                );
                                tell!(
                                    "cli.latest_version_latest_version",
                                    latest_version = head.payload.latest_version
                                );
                                tell!("cli.status_status", status = head.payload.status);
                                tell!(
                                    "cli.signer_did_signer_did_2",
                                    signer_did = head.payload.signer_did
                                );
                                tell!(
                                    "cli.updated_at_updated_at",
                                    updated_at = head.payload.updated_at
                                );
                                if let Some(ref provenance_cid) = head.payload.provenance_cid {
                                    tell!(
                                        "cli.provenance_cid_provenance_cid",
                                        provenance_cid = provenance_cid
                                    );
                                }
                                if let Some(ref prev_head_cid) = head.payload.prev_head_cid {
                                    tell!(
                                        "cli.prev_head_cid_prev_head_cid",
                                        prev_head_cid = prev_head_cid
                                    );
                                }
                                if let Some(ref revoke_reason) = head.payload.revoke_reason {
                                    tell!(
                                        "cli.revoke_reason_revoke_reason",
                                        revoke_reason = revoke_reason
                                    );
                                }
                            }
                            Err(e) => {
                                tell!("cli.head_invalid_value", value = e);
                                std::process::exit(1);
                            }
                        }
                    }
                    None => tell!(
                        "cli.channel_channel_has_no_published_head",
                        channel = channel
                    ),
                },
                None => tell!("cli.channel_channel_not_found", channel = channel),
            }
        }
    }

    Ok(())
}

/// `connect` runs only for a channel that is there and changes.
pub(crate) async fn mutate_channel_status(
    connect: impl std::future::Future<Output = anyhow::Result<Arc<ProviderRegistry>>>,
    channel: &str,
    new_status: elastos_server::shares::ChannelStatus,
    revoke_reason: Option<String>,
    success_message: &str,
    no_op_message: &str,
) -> anyhow::Result<()> {
    let _changing = elastos_server::shares::lock_share_catalog().await?;
    let mut catalog = elastos_server::shares::load_share_catalog()?;

    match catalog.channels.get_mut(channel) {
        Some(share_channel) => {
            anyhow::ensure!(
                new_status != elastos_server::shares::ChannelStatus::Archived
                    || share_channel.status != elastos_server::shares::ChannelStatus::Revoked,
                say!("cli.you_revoked_the_channel_channel_so_it_stays"),
                channel = channel
            );
            let already_no_op = match new_status {
                elastos_server::shares::ChannelStatus::Archived => {
                    share_channel.status == elastos_server::shares::ChannelStatus::Archived
                }
                elastos_server::shares::ChannelStatus::Active => {
                    share_channel.status != elastos_server::shares::ChannelStatus::Archived
                }
                elastos_server::shares::ChannelStatus::Revoked => false,
            };
            if already_no_op {
                println!(
                    "{}",
                    elastos_server::words::again(no_op_message).replace("{channel}", channel)
                );
                return Ok(());
            }

            share_channel.status = new_status.clone();
            if let Some(reason) = revoke_reason.as_ref() {
                share_channel.revoke_reason = Some(reason.clone());
            }
            let cid = share_channel.latest_cid.clone();
            let version = share_channel.latest_version;
            let provenance = share_channel
                .history
                .last()
                .and_then(|entry| entry.provenance_cid.clone());
            let prev_head = share_channel.head_cid.clone();
            let author_did = share_channel.author_did.clone();

            let content_registry = connect.await?;
            crate::security_cmd::ask_for_signing_keys_here();
            let signing_key = elastos_server::shares::load_or_create_share_key()?;
            let head_cid = elastos_server::shares::publish_channel_head_via_provider(
                &content_registry,
                channel,
                &cid,
                version,
                &new_status,
                provenance.as_deref(),
                prev_head.as_deref(),
                revoke_reason.as_deref(),
                author_did.as_deref(),
                &signing_key,
            )
            .await;

            let published = head_cid.is_some();
            if let Some(new_head_cid) = head_cid {
                if let Some(share_channel) = catalog.channels.get_mut(channel) {
                    share_channel.head_cid = Some(new_head_cid);
                }
            }

            elastos_server::shares::save_share_catalog(&catalog)?;
            anyhow::ensure!(
                published || new_status != elastos_server::shares::ChannelStatus::Revoked,
                say!("cli.this_home_marks_the_channel_channel_as"),
                channel = channel
            );
            println!(
                "{}",
                elastos_server::words::again(success_message).replace("{channel}", channel)
            );
        }
        None => anyhow::bail!(
            say!("cli.channel_channel_not_found_see_elastos_shares"),
            channel = channel
        ),
    }

    Ok(())
}
