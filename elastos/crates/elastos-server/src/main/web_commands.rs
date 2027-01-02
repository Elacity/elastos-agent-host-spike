//! The commands for a site and for web spaces.

use super::*;

#[derive(Subcommand)]
pub(crate) enum SiteCommand {
    #[command(about = say!("cli.stage_a_local_static_site_into_localhost"))]
    Stage {
        #[arg(help = say!("cli.source_directory_containing_the_static_site"))]
        source: PathBuf,
    },
    #[command(about = say!("cli.show_the_local_root_and_filesystem_path_for"))]
    Path,
    #[command(about = say!("cli.publish_the_current_site_root_as_an_immutable"))]
    Publish {
        #[arg(help = say!("cli.rooted_localhost_target_defaults_to_localhost"))]
        target: Option<String>,
        #[arg(help = say!("cli.optional_friendly_release_name_to_store_under"))]
        #[arg(long)]
        release: Option<String>,
    },
    #[command(about = say!("cli.list_named_site_releases_for_a_site_root"))]
    Releases {
        #[arg(help = say!("cli.rooted_localhost_target_defaults_to_localhost"))]
        target: Option<String>,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.list_named_release_channels_for_a_site_root"))]
    Channels {
        #[arg(help = say!("cli.rooted_localhost_target_defaults_to_localhost"))]
        target: Option<String>,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.show_activation_history_for_a_site_root"))]
    History {
        #[arg(help = say!("cli.rooted_localhost_target_defaults_to_localhost"))]
        target: Option<String>,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.sign_and_activate_the_current_site_root_into"))]
    Activate {
        #[arg(help = say!("cli.rooted_localhost_target_defaults_to_localhost"))]
        target: Option<String>,
        #[arg(help = say!("cli.activate_an_existing_named_release_instead_of"))]
        #[arg(long)]
        release: Option<String>,
        #[arg(help = say!("cli.activate_the_named_release_currently_promoted"))]
        #[arg(long)]
        channel: Option<String>,
    },
    #[command(about = say!("cli.roll_back_the_active_site_head_to_a_previous"))]
    Rollback {
        #[arg(help = say!("cli.previously_published_site_bundle_cid_prefix"))]
        revision: Option<String>,
        #[arg(help = say!("cli.rooted_localhost_target_defaults_to_localhost"))]
        target: Option<String>,
    },
    #[command(about = say!("cli.bind_a_public_domain_to_a_rooted_local_site"))]
    BindDomain {
        #[arg(help = say!("cli.public_domain_name_for_example_elastos"))]
        domain: String,
        #[arg(help = say!("cli.rooted_localhost_target_defaults_to_localhost"))]
        target: Option<String>,
    },
    #[command(about = say!("cli.promote_a_named_release_into_an_edge_release"))]
    Promote {
        #[arg(help = say!("cli.channel_name_for_example_live_or_staging"))]
        channel: String,
        #[arg(help = say!("cli.existing_named_release_to_promote_into_that"))]
        release: String,
        #[arg(help = say!("cli.rooted_localhost_target_defaults_to_localhost"))]
        target: Option<String>,
    },
    #[command(about = say!("cli.serve_localhost_mywebsite_in_local_or"))]
    Serve {
        #[arg(help = say!("cli.gateway_mode_local_bind_directly_or_ephemeral"))]
        #[arg(long, default_value = "local", value_parser = ["local", "ephemeral"])]
        mode: String,
        #[arg(help = say!("cli.address_to_bind_to"))]
        #[arg(short, long, default_value = "127.0.0.1:8081")]
        addr: String,
        #[arg(help = say!("cli.optional_domain_hint_for_local_static_ip_mode"))]
        #[arg(long)]
        domain: Option<String>,
        #[arg(help = say!("cli.open_the_served_site_in_a_browser"))]
        #[arg(long)]
        browser: bool,
        #[arg(help = say!("cli.seconds_to_wait_for_an_ephemeral_public_url"))]
        #[arg(long, default_value_t = 60)]
        public_timeout: u64,
    },
}

#[derive(Subcommand)]
pub(crate) enum WebspaceCommand {
    #[command(about = say!("cli.webspaces_that_people_build_a_first_version"))]
    #[command(subcommand)]
    Built(webspace_built_cmd::BuiltCommand),
    #[command(about = say!("cli.show_the_persistent_webspace_mount_table_and"))]
    Mounts {
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.show_registered_external_webspace_resolver"))]
    Adapters {
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.register_or_update_an_external_webspace"))]
    RegisterAdapter(RegisterAdapterArgs),
    #[command(about = say!("cli.remove_an_external_webspace_resolver_adapter"))]
    UnregisterAdapter {
        #[arg(help = say!("cli.resolver_provider_identifier_to_remove"))]
        resolver: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.record_a_safe_external_webspace_resolver"))]
    CheckAdapter(CheckAdapterArgs),
    #[command(about = say!("cli.show_webspace_resolver_metadata_health"))]
    Health {
        #[arg(help = say!("cli.optional_webspace_moniker_to_inspect"))]
        moniker: Option<String>,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.persistently_mount_an_external_namespace"))]
    Mount(MountArgs),
    #[command(about = say!("cli.remove_a_persistent_webspace_mount"))]
    Unmount {
        #[arg(help = say!("cli.local_webspace_moniker_to_remove"))]
        moniker: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.replace_resolver_discovered_child_metadata"))]
    Index {
        #[arg(help = say!("cli.local_webspace_moniker_to_index"))]
        moniker: String,
        #[arg(help = say!("cli.json_file_containing_an_array_of_path_kind"))]
        entries_json: PathBuf,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.refresh_resolver_metadata_for_a_webspace"))]
    Refresh {
        #[arg(help = say!("cli.moniker_or_handle_path_to_refresh_for_example"))]
        target: String,
        #[arg(help = say!("cli.optional_json_file_containing_a_replacement"))]
        #[arg(long)]
        entries_json: Option<PathBuf>,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.list_the_currently_known_webspace_monikers_or"))]
    List {
        #[arg(help = say!("cli.optional_moniker_or_handle_path_for_example"))]
        path: Option<String>,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.resolve_a_webspace_moniker_or_handle_path"))]
    Resolve {
        #[arg(help = say!("cli.moniker_or_handle_path_for_example_elastos_or"))]
        target: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.persist_or_inspect_the_current_provider_owned"))]
    Head {
        #[arg(help = say!("cli.moniker_or_handle_path_for_example_elastos"))]
        target: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.show_metadata_cache_status_for_a_webspace"))]
    CacheStatus {
        #[arg(help = say!("cli.moniker_or_handle_path_for_example_cloud"))]
        target: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.refresh_provider_owned_metadata_cache_state"))]
    Cache {
        #[arg(help = say!("cli.moniker_or_handle_path_for_example_cloud"))]
        target: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.show_sync_dirty_status_for_a_webspace_handle"))]
    SyncStatus {
        #[arg(help = say!("cli.moniker_or_handle_path_for_example_cloud"))]
        target: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.mark_provider_owned_webspace_metadata_fork"))]
    Sync {
        #[arg(help = say!("cli.moniker_or_handle_path_for_example"))]
        target: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.create_a_mutable_metadata_fork_of_a_webspace"))]
    Fork(ForkArgs),
}

// The fields of the larger commands, each in a type of its own. As parts of one enum
// they made the parser of a debug build larger than the stack of a test thread.
#[derive(clap::Args)]
pub(crate) struct RegisterAdapterArgs {
    #[arg(help = say!("cli.resolver_provider_identifier_used_by_mounted"))]
    pub(super) resolver: String,
    #[arg(help = say!("cli.human_label_for_operator_ux"))]
    #[arg(long)]
    pub(super) label: Option<String>,
    #[arg(help = say!("cli.endpoint_uri_or_provider_qualified_route"))]
    #[arg(long)]
    pub(super) endpoint_uri: Option<String>,
    #[arg(help = say!("cli.provider_id_that_owns_this_adapter_when"))]
    #[arg(long)]
    pub(super) provider: Option<String>,
    #[arg(help = say!("cli.adapter_state_configured_connected"))]
    #[arg(long)]
    pub(super) state: Option<String>,
    #[arg(help = say!("cli.adapter_capability_label_repeatable_defaults"))]
    #[arg(long = "capability")]
    pub(super) capabilities: Vec<String>,
    #[arg(help = say!("cli.mark_new_mounts_through_this_adapter_mutable"))]
    #[arg(long)]
    pub(super) mutable_default: bool,
    #[arg(help = say!("cli.operator_facing_description"))]
    #[arg(long)]
    pub(super) description: Option<String>,
    #[arg(help = say!("cli.emit_machine_readable_json"))]
    #[arg(long)]
    pub(super) json: bool,
}

#[derive(clap::Args)]
pub(crate) struct CheckAdapterArgs {
    #[arg(help = say!("cli.resolver_provider_identifier_to_check"))]
    pub(super) resolver: String,
    #[arg(help = say!("cli.health_result_ok_failed_skipped_or_unknown"))]
    #[arg(long)]
    pub(super) result: Option<String>,
    #[arg(help = say!("cli.optional_adapter_state_override_configured"))]
    #[arg(long)]
    pub(super) state: Option<String>,
    #[arg(help = say!("cli.short_opaque_failure_code_credentials"))]
    #[arg(long)]
    pub(super) error_code: Option<String>,
    #[arg(help = say!("cli.adapter_capability_label_repeatable_updates"))]
    #[arg(long = "capability")]
    pub(super) capabilities: Vec<String>,
    #[arg(help = say!("cli.emit_machine_readable_json"))]
    #[arg(long)]
    pub(super) json: bool,
}

#[derive(clap::Args)]
pub(crate) struct MountArgs {
    #[arg(help = say!("cli.local_webspace_moniker_for_example_cloud"))]
    pub(super) moniker: String,
    #[arg(help = say!("cli.external_target_uri_for_example_cloud_drive"))]
    pub(super) target_uri: String,
    #[arg(help = say!("cli.optional_namespace_uri_override_for_example"))]
    #[arg(long)]
    pub(super) namespace_uri: Option<String>,
    #[arg(help = say!("cli.resolver_provider_identifier_required_for"))]
    #[arg(long)]
    pub(super) resolver: Option<String>,
    #[arg(help = say!("cli.operator_facing_description"))]
    #[arg(long)]
    pub(super) description: Option<String>,
    #[arg(help = say!("cli.mark_the_mount_mutable_content_writes_still"))]
    #[arg(long)]
    pub(super) mutable: bool,
    #[arg(help = say!("cli.cache_policy_label_for_example_metadata_only"))]
    #[arg(long)]
    pub(super) cache_policy: Option<String>,
    #[arg(help = say!("cli.sync_policy_label_for_example_manual"))]
    #[arg(long)]
    pub(super) sync_policy: Option<String>,
    #[arg(help = say!("cli.emit_machine_readable_json"))]
    #[arg(long)]
    pub(super) json: bool,
}

#[derive(clap::Args)]
pub(crate) struct ForkArgs {
    #[arg(help = say!("cli.source_moniker_or_handle_path_to_fork"))]
    pub(super) source: String,
    #[arg(help = say!("cli.new_local_webspace_moniker"))]
    pub(super) moniker: String,
    #[arg(help = say!("cli.optional_target_uri_override_for_the_fork"))]
    #[arg(long)]
    pub(super) target_uri: Option<String>,
    #[arg(help = say!("cli.optional_resolver_provider_override"))]
    #[arg(long)]
    pub(super) resolver: Option<String>,
    #[arg(help = say!("cli.operator_facing_description"))]
    #[arg(long)]
    pub(super) description: Option<String>,
    #[arg(help = say!("cli.keep_the_fork_readonly_instead_of_mutable"))]
    #[arg(long)]
    pub(super) readonly: bool,
    #[arg(help = say!("cli.cache_policy_label_for_example_metadata_only"))]
    #[arg(long)]
    pub(super) cache_policy: Option<String>,
    #[arg(help = say!("cli.sync_policy_label_for_example_manual"))]
    #[arg(long)]
    pub(super) sync_policy: Option<String>,
    #[arg(help = say!("cli.emit_machine_readable_json"))]
    #[arg(long)]
    pub(super) json: bool,
}
