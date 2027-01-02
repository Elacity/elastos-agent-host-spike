//! ElastOS Runtime CLI

#[macro_use]
extern crate elastos_server;

use elastos_server::binaries::checked_native_provider;

mod abilities_cmd;
mod app_cmd;
mod build_cmd;
mod capsule_cmd;
mod capsule_publish_cmd;
mod chat_cmd;
mod config_cmd;
mod content_cmd;
mod dev_cmd;
mod edition_cmd;
mod gateway_entry;
mod home_cmd;
mod identity_cmd;
mod init_cmd;
#[cfg(test)]
#[path = "../../elastos-runtime/src/isolated_test_subscriber.rs"]
mod isolated_test_subscriber;
mod lasting_cmd;
mod localhost_file_migration;
mod node_cmd;
#[cfg(all(test, unix))]
mod own_runtime_fixture;
mod provider_host;
mod publish;
mod release_cmd;
mod room_cmd;
mod run_cmd;
mod security_cmd;
mod serve_cmd;
mod service_cmd;
#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
use elastos_server::enclave;
#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
#[path = "../tests/fixtures/host_shutdown.rs"]
mod host_shutdown;
mod server_infra;
mod share_cmd;
mod shares_cmd;
mod site_cmd;
#[cfg(all(test, unix))]
mod test_support;
mod trust_cmd;
mod webspace_built_cmd;
mod webspace_cmd;

use clap::{Parser, Subcommand, ValueEnum};
use security_cmd::{EmergencyCommand, SecurityCommand, TlsCommand};
#[cfg(unix)]
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use trust_cmd::KeysCommand;

use elastos_runtime::{bootstrap, provider, session};
#[cfg(test)]
pub(crate) use elastos_server::binaries::verify_component_binary_with_data_dir;
pub(crate) use elastos_server::binaries::{
    find_installed_provider_binary, resolve_verified_native_provider_binary,
    resolve_verified_provider_binary, verify_component_binary,
};
use elastos_server::{api, runtime, setup, words};
pub(crate) use elastos_server::{runtime_control, sources};

use runtime::Runtime;

use elastos_compute::providers::ComponentProvider;
use elastos_compute::ComputeProvider;
use elastos_storage::providers::LocalFSProvider;

#[cfg(unix)]
use elastos_crosvm::{CrosvmConfig, CrosvmProvider};

const ELASTOS_VERSION: &str = env!("ELASTOS_VERSION");

#[cfg(all(test, target_os = "macos"))]
#[test]
fn watch_reexec_fixture() {
    if std::env::var_os("ELASTOS_CHILD_WATCH").is_some() {
        assert!(provider::child::watch_reexec().unwrap());
    }
}

#[cfg(unix)]
fn is_interactive_frontdoor_command(argv: &[String]) -> bool {
    // The installer runs setup with stdin from /dev/null. Output on a terminal
    // still means someone watches it, and Ctrl+C must stop it. Setup's writes
    // already survive a killed process: locks are released and staging is
    // removed by the next run.
    if argv.first().is_some_and(|arg| arg == "setup") {
        return std::io::stdout().is_terminal();
    }
    // The passphrase prompt owns terminal signals even with redirected output.
    if argv.first().is_some_and(|arg| arg == "security")
        && matches!(
            argv.get(1).map(String::as_str),
            Some("unlock" | "wrap-keys" | "change-passphrase" | "key-store" | "sign-review")
        )
    {
        return std::io::stdin().is_terminal();
    }
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return false;
    }

    matches!(
        argv.first().map(String::as_str),
        None | Some("home") | Some("chat") | Some("run")
    )
}

#[cfg(unix)]
fn should_isolate_process_group(argv: &[String]) -> bool {
    if argv.first().is_some_and(|arg| arg == "__update-controller") {
        return false;
    }
    // Ctrl+C at the terminal stops every part of a household. Each one ends
    // what it started itself, and a person's Home has a group of its own.
    if argv.first().is_some_and(|arg| arg == "household") {
        return false;
    }
    // The preview runs its app in this process and removes its own store on
    // Ctrl+C, which only the terminal's foreground group receives.
    if matches!(argv, [first, second, ..] if first == "capsule" && second == "dev") {
        return false;
    }
    !is_interactive_frontdoor_command(argv)
}

/// A script, a Makefile or `sudo` runs this command in a terminal. A command
/// that leaves their group cannot read an answer from the terminal any more,
/// and Ctrl+C no longer reaches it. A shell gives each command a group of its
/// own, so there nothing is left behind.
#[cfg(unix)]
fn shares_a_terminal() -> bool {
    // SAFETY: both calls only read this process's own numbers.
    std::io::stdin().is_terminal() && unsafe { libc::getpgrp() != libc::getpid() }
}

#[cfg(unix)]
fn is_host(argv: &[String]) -> bool {
    matches!(argv.first().map(String::as_str), Some("gateway" | "serve"))
        || (matches!(argv.first().map(String::as_str), None | Some("home"))
            && argv.iter().any(|arg| arg == "--browser"))
}

#[cfg(unix)]
fn process_group_grace(argv: &[String]) -> std::time::Duration {
    // Hosts drain HTTP for up to two seconds before retiring services and slots.
    std::time::Duration::from_secs(if is_host(argv) { 15 } else { 2 })
}

#[derive(Subcommand, Debug)]
enum CatalogCommand {
    #[command(flatten)]
    Publisher(capsule_publish_cmd::CatalogCommand),
    #[command(about = say!("cli.fetch_a_trusted_publishers_updates_and"))]
    Refresh {
        #[arg(long)]
        publisher: String,
    },
}

#[derive(Parser)]
#[command(name = "elastos")]
#[command(about = say!("cli.elastos_sovereign_home_and_runtime_run_2"))]
#[command(version = ELASTOS_VERSION, after_help = elastos_server::ASK_FOR_HELP)]
struct Cli {
    #[arg(help = say!("cli.override_the_elastos_data_directory_for"))]
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

fn command_data_dir(cli: Option<PathBuf>, environment: Option<std::ffi::OsString>) -> PathBuf {
    sources::whole_data_dir(cli.or_else(|| environment.map(PathBuf::from)))
}

/// `elastos setup --host-trust` (#388 A1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum HostTrustArg {
    Everyday,
    WciOperated,
}

#[derive(Subcommand)]
enum Commands {
    #[command(about = say!("cli.power_user_path_run_an_arbitrary_capsule_from"))]
    Run {
        #[arg(help = say!("cli.capsule_directory_or_a_signed_native"))]
        #[arg(required_unless_present_any = ["cid", "bundle"])]
        path: Option<PathBuf>,

        #[arg(help = say!("cli.ipfs_cid_of_the_capsule_to_run"))]
        #[arg(long, conflicts_with = "path")]
        cid: Option<String>,

        #[arg(help = say!("cli.cid_of_a_bundle_this_homes_store_holds_put"))]
        #[arg(
            long,
            hide = true,
            conflicts_with_all = ["path", "cid", "with", "carrier_addr"]
        )]
        bundle: Option<String>,

        #[arg(help = say!("cli.additional_signed_native_provider_by_name_or"))]
        #[arg(long = "with", value_name = "NAME_OR_PATH")]
        with: Vec<String>,

        #[arg(help = say!("cli.carrier_bind_address_for_a_native_provider"))]
        #[arg(long, value_name = "ADDR")]
        carrier_addr: Option<String>,

        #[arg(help = say!("cli.run_an_unsigned_local_component_in_a_source"))]
        #[arg(long, hide = true, conflicts_with_all = ["cid", "bundle", "with", "carrier_addr"])]
        dev_unsigned_component: bool,

        #[arg(help = say!("cli.arguments_to_pass_to_the_capsule_after"))]
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        capsule_args: Vec<String>,
    },

    #[command(about = say!("cli.list_or_answer_access_requests_from_this"))]
    #[command(hide = true)]
    Inbox {
        #[arg(long, conflicts_with = "deny")]
        approve: Option<String>,
        #[arg(long)]
        deny: Option<String>,
    },

    #[command(about = say!("cli.start_the_runtime_daemon_with_http_api"))]
    #[command(hide = true)]
    Serve {
        #[arg(help = say!("cli.address_to_bind_content_may_use_0_0_0_0_or_a"))]
        #[arg(short, long, default_value = "0.0.0.0:3000")]
        addr: String,

        #[arg(help = say!("cli.storage_directory_default_storage_under_the"))]
        #[arg(long, default_value_os_t = default_data_dir().join("storage"))]
        storage_path: PathBuf,

        #[arg(help = say!("cli.capsule_directory_to_serve_web_capsule_or"))]
        #[arg(long, conflicts_with = "cid")]
        capsule: Option<PathBuf>,

        #[arg(help = say!("cli.ipfs_cid_of_capsule_to_serve"))]
        #[arg(long, conflicts_with = "capsule")]
        cid: Option<String>,
    },

    #[command(about = say!("cli.key_management_commands"))]
    #[command(subcommand, hide = true)]
    Keys(KeysCommand),

    #[command(about = say!("cli.sign_a_capsule_with_a_private_key"))]
    Sign {
        #[arg(help = say!("cli.path_to_capsule_directory"))]
        path: PathBuf,

        #[arg(help = say!("cli.path_to_private_key_file_hex_encoded"))]
        #[arg(short, long)]
        key: PathBuf,
    },

    #[command(about = say!("cli.verify_a_capsules_signature_or_provenance"))]
    Verify {
        #[arg(help = say!("cli.path_to_capsule_directory_capsule_signature"))]
        #[arg(required_unless_present = "cid")]
        path: Option<PathBuf>,

        #[arg(help = say!("cli.path_to_public_key_file_capsule_signature"))]
        #[arg(short = 'k', long, required_unless_present = "cid")]
        public_key: Option<PathBuf>,

        #[arg(help = say!("cli.cid_to_verify_provenance_for_provenance_mode"))]
        #[arg(long, conflicts_with_all = &["path", "public_key"])]
        cid: Option<String>,

        #[arg(help = say!("cli.provenance_cid_if_not_in_local_catalog"))]
        #[arg(long, requires = "cid")]
        provenance: Option<String>,
    },

    #[command(about = say!("cli.publish_a_capsule_through_the_content"))]
    Publish {
        #[arg(help = say!("cli.path_to_capsule_directory"))]
        path: PathBuf,
        #[arg(help = say!("cli.offer_this_app_or_service_from_your_home_home"))]
        #[arg(long)]
        bundle: bool,
        #[arg(long, requires = "bundle", help = say!("cli.homes_signing_key_not_needed"))]
        key: Option<PathBuf>,
    },

    #[command(about = say!("cli.publish_or_refresh_signed_app_catalogs"))]
    #[command(subcommand)]
    Catalog(CatalogCommand),

    #[command(about = say!("cli.make_a_service_for_the_apps_on_other_homes_or"))]
    #[command(subcommand)]
    Service(service_cmd::ServiceCommand),

    #[command(about = say!("cli.publish_a_signed_runtime_release"))]
    #[command(name = "publish-release", hide = true)]
    PublishRelease {
        #[arg(help = say!("cli.semantic_version_for_this_release"))]
        #[arg(long)]
        version: String,

        #[arg(help = say!("cli.release_channel_name"))]
        #[arg(long, default_value = "stable")]
        channel: String,

        #[arg(help = say!("cli.publish_profile_name_used_when_capsules_is"))]
        #[arg(long, default_value = "home")]
        profile: String,

        #[arg(help = say!("cli.skip_rebuilding_binaries"))]
        #[arg(long)]
        skip_build: bool,

        #[arg(help = say!("cli.reuse_existing_capsule_artifacts_in_artifacts"))]
        #[arg(long)]
        skip_rootfs: bool,

        #[arg(help = say!("cli.also_publish_for_another_architecture_for"))]
        #[arg(long)]
        cross: Option<String>,

        #[arg(help = say!("cli.capsule_names_to_publish_comma_separated"))]
        #[arg(long, value_delimiter = ',')]
        capsules: Vec<String>,

        #[arg(help = say!("cli.prepared_native_inputs_at_least_two_platforms"))]
        #[arg(long = "platform-input", value_name = "PLATFORM=DIR",
              conflicts_with_all = &["skip_build", "skip_rootfs", "cross", "capsules"])]
        platform_inputs: Vec<String>,

        #[arg(help = say!("cli.inspect_one_apple_silicon_mac_input_on_canary"))]
        #[arg(long, value_name = "PLATFORM", value_parser = ["aarch64-darwin"],
              requires = "platform_inputs")]
        preview_platform: Option<String>,

        #[arg(help = say!("cli.prepare_unsigned_native_inputs_for_the"))]
        #[arg(long, value_name = "DIR", requires_all = &["platform_inputs", "publisher_did"],
              conflicts_with_all = &["public_url", "public_with_sudo", "signed_publication", "allow_signer_rotation"])]
        prepare_only: Option<PathBuf>,

        #[arg(help = say!("cli.frozen_output_from_the_separately_installed"))]
        #[arg(long, value_name = "DIR", requires = "publisher_did",
              conflicts_with_all = &["prepare_only", "platform_inputs", "preview_platform", "skip_build", "skip_rootfs", "cross", "capsules", "public_url", "public_with_sudo"])]
        signed_publication: Option<PathBuf>,

        #[arg(help = say!("cli.independently_approved_public_signer_did"))]
        #[arg(long, value_name = "DID")]
        publisher_did: Option<String>,

        #[arg(help = say!("cli.confirm_an_operator_approved_change_to_the"))]
        #[arg(long, requires = "signed_publication")]
        allow_signer_rotation: bool,

        #[arg(help = say!("cli.show_the_publish_plan_without_building_or"))]
        #[arg(long)]
        dry_run: bool,

        #[arg(help = say!("cli.validate_publish_prerequisites_without"))]
        #[arg(long)]
        preflight_only: bool,

        #[arg(help = say!("cli.also_start_the_public_gateway_tunnel"))]
        #[arg(long)]
        public_url: bool,

        #[arg(help = say!("cli.run_the_public_gateway_tunnel_step_via_sudo"))]
        #[arg(long)]
        public_with_sudo: bool,

        #[arg(help = say!("cli.gateway_listen_address_for_the_public_url"))]
        #[arg(long, default_value = "127.0.0.1:8090")]
        gateway_addr: String,

        #[arg(help = say!("cli.seconds_to_wait_for_the_public_installer_url"))]
        #[arg(long, default_value_t = 60)]
        public_timeout: u64,

        #[arg(help = say!("cli.override_ipfs_provider_binary_path"))]
        #[arg(long)]
        ipfs_provider_bin: Option<PathBuf>,
    },

    #[command(about = say!("cli.share_a_file_or_directory_through_content"))]
    Share {
        #[arg(help = say!("cli.file_or_directory_to_share_e_g_readme_md_docs"))]
        path: PathBuf,

        #[arg(help = say!("cli.channel_name_for_versioned_sharing_default"))]
        #[arg(long)]
        channel: Option<String>,

        #[arg(help = say!("cli.skip_provenance_attestation"))]
        #[arg(long)]
        no_attest: bool,

        #[arg(help = say!("cli.skip_signed_channel_head_publication"))]
        #[arg(long)]
        no_head: bool,

        #[arg(help = say!("cli.share_again_on_a_channel_that_you_revoked_and"))]
        #[arg(long)]
        reactivate: bool,

        #[arg(help = say!("cli.keep_an_immediate_public_link_alive_until"))]
        #[arg(long)]
        public: bool,

        #[arg(help = say!("cli.seconds_to_wait_for_the_immediate_public_link"))]
        #[arg(long, default_value_t = 60)]
        public_timeout: u64,
    },

    #[command(about = say!("cli.content_availability_operator_commands"))]
    #[command(subcommand, hide = true)]
    Content(content_cmd::ContentCommand),

    #[command(about = say!("cli.tls_certificate_management"))]
    #[command(subcommand, hide = true)]
    Tls(TlsCommand),

    #[command(about = say!("cli.legacy_native_p2p_chat_general_gossip_topic"))]
    #[command(hide = true)]
    Chat {
        #[arg(help = say!("cli.nickname_to_use"))]
        #[arg(long)]
        nick: Option<String>,

        #[arg(help = say!("cli.connect_to_a_peer_via_ticket_for_instant_p2p"))]
        #[arg(long)]
        connect: Option<String>,
    },

    #[command(about = say!("cli.launch_home"))]
    Home {
        #[arg(help = say!("cli.start_local_home_and_open_it_in_the_default"))]
        #[arg(long, conflicts_with_all = &["status", "json", "cli_launch_token"])]
        browser: bool,

        #[arg(help = say!("cli.run_home_in_this_terminal_without_opening_a"))]
        #[arg(long, requires = "browser")]
        no_open: bool,

        #[arg(help = say!("cli.print_a_local_home_state_probe_without"))]
        #[arg(long)]
        status: bool,

        #[arg(help = say!("cli.emit_the_local_home_state_probe_as_machine"))]
        #[arg(long)]
        json: bool,

        #[arg(help = say!("cli.refuse_an_exported_home_cli_grant_the_process"))]
        #[arg(long, conflicts_with_all = &["status", "json"])]
        cli_launch_token: bool,
    },

    #[command(name = "__update-controller", hide = true)]
    UpdateController {
        #[arg(long)]
        receipt: std::path::PathBuf,
    },

    #[command(about = say!("cli.manage_runtime_configuration"))]
    #[command(subcommand)]
    Config(ConfigCommand),

    #[command(about = say!("cli.keep_apps_that_need_nobody_to_be_opened_again"))]
    #[command(subcommand, hide = true)]
    Lasting(lasting_cmd::LastingCommand),

    #[command(about = say!("cli.offline_signed_collaboration_network"))]
    #[command(subcommand, hide = true)]
    CollaborationConfig(elastos_server::collaboration_config::CollaborationConfigCommand),

    #[command(about = say!("cli.offline_operator_provisioning_for_protected"))]
    #[command(subcommand, hide = true)]
    ProtectedContentConfig(elastos_server::protected_content_config::ProtectedContentConfigCommand),

    #[command(about = say!("cli.inspect_and_configure_custody_hosts_nodes_and"))]
    #[command(subcommand)]
    Custody(elastos_server::custody_cmd::CustodyCommand),

    #[command(about = say!("cli.stage_a_large_recovery_kit_for_home_or_system"))]
    #[command(subcommand)]
    RecoveryKit(elastos_server::recovery_kit_transfer::Command),

    #[command(about = say!("cli.show_and_manage_the_local_did_backed_profile"))]
    #[command(subcommand)]
    Identity(IdentityCommand),

    #[command(about = say!("cli.emergency_operations_key_compromise_response"))]
    #[command(subcommand, hide = true)]
    Emergency(EmergencyCommand),

    #[command(about = say!("cli.lock_unlock_and_wrap_this_homes_key_vault_or"))]
    #[command(subcommand)]
    Security(SecurityCommand),

    #[command(about = say!("cli.several_people_on_this_computer_each_with_a"), long_about = say!("cli.several_people_on_this_computer_each_with_a_2"))]
    Household(elastos_server::household::HouseholdArgs),
    #[command(about = say!("cli.parts_that_explain_themselves_a_first_version"))]
    #[command(subcommand, hide = true)]
    Abilities(abilities_cmd::AbilitiesCommand),

    #[command(about = say!("cli.initialize_a_new_capsule_project"))]
    Init {
        #[arg(help = say!("cli.name_of_the_capsule_to_create"))]
        name: String,

        #[arg(help = say!("cli.capsule_type_bus2_default_as_elastos_capsule"))]
        #[arg(long, default_value = "bus2")]
        r#type: String,
    },

    #[command(about = say!("cli.build_a_bus_v2_capsule_in_a_directory"))]
    #[command(name = "build-capsule")]
    BuildCapsule {
        #[arg(help = say!("cli.capsule_directory"))]
        dir: PathBuf,
    },

    #[command(about = say!("cli.open_a_shared_capsule_by_uri_through_content"))]
    Open {
        #[arg(help = say!("cli.elastos_bare_cid_https_gateway_ipfs_or"))]
        uri: String,
        #[arg(help = say!("cli.open_in_browser_automatically"))]
        #[arg(long)]
        browser: bool,
        #[arg(help = say!("cli.port_to_serve_on_default_find_free_port"))]
        #[arg(long)]
        port: Option<u16>,
    },

    #[command(about = say!("cli.launch_a_packaged_capsule_create_a_bus_v2"))]
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Capsule {
        #[command(subcommand)]
        command: Option<CapsuleSubcommand>,

        #[arg(help = say!("cli.name_of_an_installed_elastos_component_v1"))]
        #[arg(required = true)]
        name: Option<String>,

        #[arg(help = say!("cli.json_object_passed_to_the_capsule_as_its"))]
        #[arg(long)]
        config: Option<String>,

        #[arg(help = say!("cli.lifecycle_mode_oneshot_interactive_or_daemon"))]
        #[arg(long, default_value = "oneshot")]
        lifecycle: String,

        #[arg(help = say!("cli.mark_target_as_interactive_attach_crosvm"))]
        #[arg(long)]
        interactive: bool,
    },

    #[command(about = say!("cli.create_a_provenance_attestation_for_an"))]
    Attest {
        #[arg(help = say!("cli.cid_to_attest_validates_with_cid_crate"))]
        cid: String,

        #[arg(help = say!("cli.private_key_file_hex_encoded_default_auto"))]
        #[arg(short, long)]
        key: Option<PathBuf>,

        #[arg(help = say!("cli.content_digest_override_sha256_default"))]
        #[arg(long)]
        content_digest: Option<String>,
    },

    #[command(about = say!("cli.manage_shared_content_channels"))]
    #[command(subcommand)]
    Shares(SharesCommand),

    #[command(about = say!("cli.stage_and_serve_the_local_browser_facing_site"))]
    #[command(subcommand)]
    Site(SiteCommand),

    #[command(about = say!("cli.inspect_and_resolve_dynamic_localhost"))]
    #[command(subcommand)]
    Webspace(WebspaceCommand),

    #[command(about = say!("cli.manage_chat_conversation_access"))]
    #[command(subcommand)]
    Room(RoomCommand),

    #[command(about = say!("cli.manage_operator_peers_and_safe_remote_node"))]
    #[command(subcommand, hide = true)]
    Node(NodeCommand),

    #[command(about = say!("cli.sign_a_payload_from_stdin_with_domain"))]
    #[command(name = "sign-payload", hide = true)]
    SignPayload {
        #[arg(help = say!("cli.domain_separator_e_g_elastos_release_v1"))]
        #[arg(long)]
        domain: String,
        #[arg(help = say!("cli.path_to_ed25519_signing_key_hex_encoded_if"))]
        #[arg(long)]
        key: Option<std::path::PathBuf>,
    },

    #[command(about = say!("cli.sign_a_bundles_cid_with_this_homes_publisher"))]
    #[command(name = "sign-bundle", hide = true)]
    SignBundle {
        #[arg(help = say!("cli.the_bundles_folder"))]
        folder: PathBuf,
        #[arg(help = say!("cli.signature_file_to_write_it_must_sit_outside"))]
        #[arg(long)]
        out: Option<PathBuf>,
    },

    #[command(about = say!("cli.put_a_signed_bundle_into_this_homes_store_of"))]
    #[command(name = "stage-bundle", hide = true)]
    StageBundle {
        #[arg(help = say!("cli.the_bundles_folder"))]
        folder: std::path::PathBuf,
        #[arg(help = say!("cli.the_publishers_signature_file_for_the_bundles"))]
        #[arg(long)]
        signature: Option<std::path::PathBuf>,
    },

    #[command(about = say!("cli.start_the_public_elastos_edge_for_mywebsite"))]
    #[command(hide = true)]
    Gateway {
        #[arg(help = say!("cli.address_to_bind_to_use_0_0_0_0_for_public_or"))]
        #[arg(short, long, default_value = "127.0.0.1:8090")]
        addr: String,
        #[arg(help = say!("cli.start_a_public_tunnel_via_tunnel_provider"))]
        #[arg(long)]
        public: bool,
        #[arg(help = say!("cli.local_cache_directory_for_fetched_content"))]
        #[arg(long)]
        cache_dir: Option<PathBuf>,
        #[arg(help = say!("cli.file_to_publish_via_ipfs_at_startup_prints"))]
        #[arg(long)]
        publish: Option<PathBuf>,
    },

    #[command(about = say!("cli.install_home"))]
    Setup {
        #[arg(help = say!("cli.turn_on_browser_on_a_supported_linux_host"))]
        #[arg(long, conflicts_with_all = ["profile", "with", "without", "list", "prerequisites_only", "media_tools_dir", "isolated"])]
        browser: bool,

        #[arg(help = say!("cli.developer_install_a_named_components_json"))]
        #[arg(long, hide = true)]
        profile: Option<String>,

        #[arg(help = say!("cli.developer_additional_components_to_install"))]
        #[arg(long, hide = true, value_delimiter = ',')]
        with: Vec<String>,

        #[arg(help = say!("cli.developer_components_to_exclude_comma"))]
        #[arg(long, hide = true, value_delimiter = ',')]
        without: Vec<String>,

        #[arg(help = say!("cli.list_available_components_and_profiles"))]
        #[arg(long)]
        list: bool,

        #[arg(help = say!("cli.prepare_selected_component_prerequisites"))]
        #[arg(long, hide = true)]
        prerequisites_only: bool,

        #[arg(help = say!("cli.developer_supplied_directory_containing"))]
        #[arg(long, hide = true, requires = "prerequisites_only")]
        media_tools_dir: Option<PathBuf>,

        #[arg(help = say!("cli.keep_this_home_out_of_the_shared_community"))]
        #[arg(long)]
        isolated: bool,

        #[arg(help = say!("cli.operator_whether_this_host_is_wci_operated"))]
        #[arg(long, hide = true, value_enum, conflicts_with = "browser")]
        host_trust: Option<HostTrustArg>,

        #[arg(help = say!("cli.operator_the_most_bytes_of_other_parties"))]
        #[arg(long, hide = true, requires = "host_trust")]
        max_storage_bytes: Option<u64>,
    },

    #[command(about = say!("cli.manage_trusted_release_sources"))]
    #[command(subcommand)]
    Source(sources::SourceCommand),

    #[command(about = say!("cli.migrate_explicitly_selected_principal_root"))]
    #[command(name = "principal-root-migrate", hide = true)]
    PrincipalRootMigrate {
        #[arg(help = say!("cli.exact_runtime_data_root_the_command_fails_if"))]
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(help = say!("cli.owner_only_secret_free_plan_with_hash_bound"))]
        #[arg(long)]
        plan: PathBuf,
        #[arg(help = say!("cli.fresh_directory_for_owner_only_encrypted"))]
        #[arg(long)]
        backup_dir: PathBuf,
    },

    #[command(about = say!("cli.upgrade_every_configured_protected_root_from"))]
    #[command(name = "principal-root-upgrade", hide = true)]
    PrincipalRootUpgrade {
        #[arg(help = say!("cli.exact_runtime_data_root_the_command_fails_if"))]
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(help = say!("cli.fresh_owner_only_rollback_backup_under_data"))]
        #[arg(long)]
        backup_dir: PathBuf,
    },

    #[command(about = say!("cli.remove_verified_migration_rollback_payload"))]
    #[command(name = "principal-root-cleanup", hide = true)]
    PrincipalRootCleanup {
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(long)]
        binary: PathBuf,
        #[arg(help = say!("cli.original_owner_only_plan_for_a_legacy_manual"))]
        #[arg(long, requires = "backup_dir")]
        plan: Option<PathBuf>,
        #[arg(help = say!("cli.exact_legacy_manual_backup_directory_to"))]
        #[arg(long, requires = "plan")]
        backup_dir: Option<PathBuf>,
    },

    #[command(about = say!("cli.admit_and_install_the_installers_verified"))]
    #[command(name = "install-release", hide = true)]
    InstallRelease {
        #[arg(help = say!("cli.runtime_data_root_of_this_installation"))]
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(help = say!("cli.installed_runtime_binary_path"))]
        #[arg(long)]
        binary: PathBuf,
        #[arg(help = say!("cli.verified_candidate_runtime_trusted_sources"))]
        #[arg(long, num_args = 4, value_names = ["RUNTIME", "SOURCES", "HEAD", "RELEASE"])]
        candidate: Vec<PathBuf>,
        #[arg(help = say!("cli.admit_only_change_nothing"))]
        #[arg(long)]
        check: bool,
    },

    #[command(about = say!("cli.show_runtime_version"))]
    Version,

    #[command(about = say!("cli.show_how_fast_and_how_big_this_running_home"), long_about = say!("cli.show_how_fast_and_how_big_this_running_home_2"))]
    Speed {
        #[arg(help = say!("cli.print_the_readings_for_a_program_instead_of"))]
        #[arg(long)]
        json: bool,
    },

    #[command(about = say!("cli.check_for_and_install_runtime_updates_from_a"))]
    Update {
        #[arg(help = say!("cli.only_check_for_updates_dont_install"))]
        #[arg(long)]
        check: bool,

        #[arg(help = say!("cli.head_cid_bypasses_discovery_operator_override"))]
        #[arg(long)]
        head_cid: Option<String>,

        #[arg(help = say!("cli.skip_confirmation_prompt_and_install"))]
        #[arg(long)]
        yes: bool,

        #[arg(help = say!("cli.rollback_to_a_specific_release_head_cid"))]
        #[arg(long)]
        rollback_to: Option<String>,

        #[arg(help = say!("cli.repair_an_invalid_installed_version_with_a"))]
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum CapsuleSubcommand {
    #[command(about = say!("cli.create_a_bus_v2_capsule_project"))]
    Init(init_cmd::ProjectOptions),

    #[command(about = say!("cli.replace_a_projects_copy_of_the_app_library"))]
    Renew {
        #[arg(help = say!("cli.capsule_directory"))]
        #[arg(default_value = ".")]
        dir: PathBuf,
    },

    #[command(about = say!("cli.name_the_item_of_an_apps_pass_in_its_capsule"))]
    Pass {
        #[arg(help = say!("cli.capsule_directory"))]
        #[arg(default_value = ".")]
        dir: PathBuf,
    },

    #[command(about = say!("cli.build_a_clean_bus_v2_capsule_bundle_and_print"))]
    Build(build_cmd::BuildOptions),

    #[command(about = say!("cli.sign_a_built_capsule_with_your_own_publisher"))]
    Sign {
        #[arg(help = say!("cli.folder_made_by_elastos_capsule_build"))]
        #[arg(default_value = "dist/bundle")]
        folder: PathBuf,

        #[arg(help = say!("cli.signature_file_to_write_outside_the_folder"))]
        #[arg(long)]
        out: Option<PathBuf>,

        #[arg(help = say!("cli.print_cid_signer_did_fingerprint_and"))]
        #[arg(long)]
        json: bool,
    },

    #[command(about = say!("cli.give_a_capsule_numbered_copies_that_people"))]
    #[command(hide = true)]
    Edition {
        #[arg(help = say!("cli.capsule_directory"))]
        #[arg(default_value = ".")]
        folder: PathBuf,

        #[arg(help = say!("cli.how_many_copies_there_will_ever_be"))]
        #[arg(long)]
        copies: u32,

        #[arg(help = say!("cli.test_coins_for_a_copy_that_nobody_had_yet"))]
        #[arg(long, default_value_t = 0)]
        price: u64,

        #[arg(help = say!("cli.what_people_read_defaults_to_the_capsules"))]
        #[arg(long)]
        title: Option<String>,

        #[arg(help = say!("cli.an_owner_may_give_a_copy_away"))]
        #[arg(long)]
        give: bool,

        #[arg(help = say!("cli.an_owner_may_lend_a_copy_for_up_to_this_many"))]
        #[arg(long, default_value_t = 0)]
        lend_days: u16,

        #[arg(help = say!("cli.an_owner_may_sell_a_copy_on"))]
        #[arg(long)]
        sell: bool,

        #[arg(help = say!("cli.your_percent_of_the_price_when_an_owner_sells"))]
        #[arg(long, default_value_t = 0)]
        maker_share: u8,
    },

    #[command(about = say!("cli.your_editions_how_many_copies_have_an_owner"))]
    #[command(hide = true)]
    Editions,

    #[command(about = say!("cli.preview_a_capsule_you_built_and_signed_on"))]
    Dev {
        #[arg(help = say!("cli.folder_made_by_elastos_capsule_build"))]
        #[arg(default_value = "dist/bundle")]
        bundle: PathBuf,

        #[arg(help = say!("cli.signature_file_defaults_to_sig_json"))]
        #[arg(long)]
        signature: Option<PathBuf>,

        #[arg(help = say!("cli.local_port_defaults_to_any_free_port"))]
        #[arg(long, default_value_t = 0)]
        port: u16,

        #[arg(help = say!("cli.print_the_address_without_opening_a_browser"))]
        #[arg(long)]
        no_open: bool,

        #[arg(help = say!("cli.print_the_address_and_what_was_verified_as"))]
        #[arg(long)]
        json: bool,
    },

    #[command(about = say!("cli.install_a_staged_app_in_the_running_home_or"))]
    Install {
        #[arg(help = say!("cli.the_content_id_that_stage_bundle_printed"))]
        cid: String,
    },

    #[command(about = say!("cli.remove_an_installed_app_from_the_running_home"))]
    Remove {
        #[arg(help = say!("cli.name_of_the_installed_app"))]
        name: String,

        #[arg(help = say!("cli.its_publisher_when_two_installed_apps_have"))]
        #[arg(long)]
        publisher: Option<String>,
    },

    #[command(about = say!("cli.remove_a_service_you_approved_in_inbox_and"))]
    RemoveService {
        #[arg(help = say!("cli.the_content_id_that_stage_bundle_printed"))]
        cid: String,
    },
}

#[derive(Subcommand)]
enum SharesCommand {
    #[command(about = say!("cli.list_all_share_channels"))]
    List,
    #[command(about = say!("cli.show_version_history_for_a_channel"))]
    History {
        #[arg(help = say!("cli.channel_name"))]
        channel: String,
    },
    #[command(about = say!("cli.remove_a_channel_from_local_catalog_only"))]
    DeleteLocal {
        #[arg(help = say!("cli.channel_name"))]
        channel: String,
    },
    #[command(about = say!("cli.mark_a_channel_as_archived_it_stays_in_the"))]
    Archive {
        #[arg(help = say!("cli.channel_name"))]
        channel: String,
    },
    #[command(about = say!("cli.restore_an_archived_channel_to_active_status"))]
    Unarchive {
        #[arg(help = say!("cli.channel_name"))]
        channel: String,
    },
    #[command(about = say!("cli.mark_a_channel_as_revoked_in_this_home_with_a"))]
    Revoke {
        #[arg(help = say!("cli.channel_name"))]
        channel: String,
        #[arg(help = say!("cli.reason_for_revocation"))]
        #[arg(long)]
        reason: String,
    },
    #[command(about = say!("cli.set_the_default_author_did_for_all_shares"))]
    SetDid {
        #[arg(help = say!("cli.did_to_set_e_g_did_key_z6mk"))]
        did: String,
    },
    #[command(about = say!("cli.fetch_and_verify_the_signed_channel_head_for"))]
    Head {
        #[arg(help = say!("cli.channel_name"))]
        channel: String,
    },
}

#[derive(Subcommand)]
pub(crate) enum NodeCommand {
    #[command(about = say!("cli.show_local_operator_node_identity_and_connect"))]
    Info {
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.manage_known_operator_peers_and_local"))]
    #[command(subcommand)]
    Peer(NodePeerCommand),
    #[command(about = say!("cli.read_or_drive_explicit_remote_chat_operations"))]
    #[command(subcommand)]
    Room(NodeRoomCommand),
    #[command(about = say!("cli.read_safe_remote_node_status_from_an_allowed"))]
    Status {
        #[arg(help = say!("cli.target_elastos_did"))]
        #[arg(long)]
        peer: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.check_or_apply_a_trusted_source_update_on_an"))]
    Update {
        #[arg(help = say!("cli.target_elastos_did"))]
        #[arg(long)]
        peer: String,
        #[arg(help = say!("cli.only_check_for_updates_never_apply_them"))]
        #[arg(long, conflicts_with = "apply")]
        check: bool,
        #[arg(help = say!("cli.apply_the_trusted_source_update_on_the_remote"))]
        #[arg(long, conflicts_with = "check")]
        apply: bool,
        #[arg(help = say!("cli.confirm_the_remote_mutating_action"))]
        #[arg(long, requires = "apply")]
        yes: bool,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum NodePeerCommand {
    #[command(about = say!("cli.add_or_update_a_known_operator_peer"))]
    Add {
        #[arg(help = say!("cli.peer_elastos_did"))]
        #[arg(long)]
        did: String,
        #[arg(help = say!("cli.optional_human_label"))]
        #[arg(long)]
        label: Option<String>,
        #[arg(help = say!("cli.carrier_connect_ticket_for_reaching_that"))]
        #[arg(long)]
        ticket: Option<String>,
        #[arg(help = say!("cli.allow_this_did_to_request_a_safe_operator"))]
        #[arg(long = "allow")]
        allow: Vec<String>,
        #[arg(help = say!("cli.provider_targets_this_peer_hosts_comma"))]
        #[arg(long = "provides", value_delimiter = ',')]
        provides: Vec<String>,
        #[arg(help = say!("cli.kubo_libp2p_peerid_of_this_peers_ipfs_node"))]
        #[arg(long = "ipfs-peer-id")]
        ipfs_peer_id: Option<String>,
        #[arg(help = say!("cli.dialable_kubo_swarm_multiaddr_for_this_peer"))]
        #[arg(long = "ipfs-addr")]
        ipfs_addr: Vec<String>,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.list_configured_operator_peers"))]
    List {
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.remove_a_known_operator_peer_and_revoke_all"))]
    Remove {
        #[arg(help = say!("cli.peer_elastos_did"))]
        #[arg(long)]
        did: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum NodeRoomCommand {
    #[command(about = say!("cli.show_chat_state_from_an_allowed_peer"))]
    Show {
        #[arg(help = say!("cli.target_elastos_did"))]
        #[arg(long)]
        peer: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.list_pending_chat_web_guest_requests_from_an"))]
    Pending {
        #[arg(help = say!("cli.target_elastos_did"))]
        #[arg(long)]
        peer: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.approve_a_pending_chat_web_guest_request_on"))]
    Approve {
        #[arg(help = say!("cli.target_elastos_did"))]
        #[arg(long)]
        peer: String,
        #[arg(help = say!("cli.pending_request_id_omit_to_approve_the_oldest"))]
        request_id: Option<String>,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.deny_a_pending_chat_web_guest_request_on_an"))]
    Deny {
        #[arg(help = say!("cli.target_elastos_did"))]
        #[arg(long)]
        peer: String,
        #[arg(help = say!("cli.pending_request_id_omit_to_deny_the_oldest"))]
        request_id: Option<String>,
        #[arg(help = say!("cli.optional_denial_reason_for_the_web_guest"))]
        #[arg(long)]
        reason: Option<String>,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.start_or_reuse_the_remote_elastos_gateway_and"))]
    Open {
        #[arg(help = say!("cli.target_elastos_did"))]
        #[arg(long)]
        peer: String,
        #[arg(help = say!("cli.address_to_bind_the_chat_gateway_to"))]
        #[arg(short, long, default_value = "0.0.0.0:8090")]
        addr: String,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
}

#[path = "main/web_commands.rs"]
mod web_commands;
pub(crate) use web_commands::*;

#[derive(Subcommand)]
pub(crate) enum RoomCommand {
    #[command(about = say!("cli.show_current_room_state_and_access_policy"))]
    Show {
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.list_pending_chat_web_guest_requests"))]
    Pending {
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.approve_a_pending_chat_web_guest_request"))]
    Approve {
        #[arg(help = say!("cli.pending_request_id_omit_to_approve_the_oldest"))]
        request_id: Option<String>,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.deny_a_pending_chat_web_guest_request"))]
    Deny {
        #[arg(help = say!("cli.pending_request_id_omit_to_deny_the_oldest"))]
        request_id: Option<String>,
        #[arg(help = say!("cli.optional_denial_reason_for_the_browser"))]
        #[arg(long)]
        reason: Option<String>,
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.start_the_local_gateway_focused_on_browser"))]
    Open {
        #[arg(help = say!("cli.address_to_bind_the_room_gateway_to"))]
        #[arg(short, long, default_value = "127.0.0.1:8090")]
        addr: String,
    },
    #[command(about = say!("cli.reset_live_room_activity_while_preserving"))]
    Reset {
        #[arg(help = say!("cli.emit_machine_readable_json"))]
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    #[command(about = say!("cli.show_current_configuration"))]
    Show,
    #[command(about = say!("cli.set_a_configuration_value"))]
    Set {
        #[arg(help = say!("cli.setting_to_change_for_example_gateway_allowed"))]
        key: String,
        #[arg(help = say!("cli.value_to_set"))]
        value: String,
    },
}

#[derive(Subcommand)]
pub(crate) enum IdentityCommand {
    #[command(about = say!("cli.show_the_current_did_backed_local_profile"))]
    Show,
    #[command(about = say!("cli.admit_one_first_owner_passkey_at_an_exact"))]
    ArmOwner {
        #[arg(long)]
        origin: String,
        #[arg(long)]
        rp_id: String,
        #[arg(long, default_value_t = 300)]
        expires_in: u64,
    },
    #[command(about = say!("cli.let_the_owner_of_this_home_who_lost_every"))]
    ArmOwnerRecovery {
        #[arg(help = say!("cli.exact_home_address_as_shown_on_the_sign_in"))]
        #[arg(long)]
        origin: String,
        #[arg(long)]
        rp_id: String,
        #[arg(long, default_value_t = 600)]
        expires_in: u64,
    },
    #[command(about = say!("cli.manage_the_profile_nickname"))]
    #[command(subcommand)]
    Nickname(IdentityNicknameCommand),
}

#[derive(Subcommand)]
pub(crate) enum IdentityNicknameCommand {
    #[command(about = say!("cli.print_the_current_nickname"))]
    Get,
    #[command(about = say!("cli.set_the_current_nickname_prompts_if_omitted"))]
    Set {
        #[arg(help = say!("cli.nickname_value"))]
        value: Option<String>,
    },
}

// ---------------------------------------------------------------------------
// Conditional tracing writer — suppresses stderr output during interactive VM
// ---------------------------------------------------------------------------

/// When true, tracing output is silently discarded (interactive TUI active).
static SUPPRESS_LOGGING: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_logging_suppressed(suppress: bool) -> bool {
    SUPPRESS_LOGGING.swap(suppress, Ordering::Relaxed)
}

struct ConditionalStderr;

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for ConditionalStderr {
    type Writer = ConditionalStderrWriter;

    fn make_writer(&'a self) -> Self::Writer {
        ConditionalStderrWriter {
            suppress: SUPPRESS_LOGGING.load(Ordering::Relaxed),
        }
    }
}

struct ConditionalStderrWriter {
    suppress: bool,
}

impl std::io::Write for ConditionalStderrWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.suppress {
            Ok(buf.len())
        } else {
            std::io::stderr().write(buf)
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.suppress {
            Ok(())
        } else {
            std::io::stderr().flush()
        }
    }
}

// ---------------------------------------------------------------------------
// Host terminal raw mode — needed for interactive VM serial console
// ---------------------------------------------------------------------------

#[cfg(unix)]
static NOFILE_RAISE: std::sync::OnceLock<Result<(libc::rlim_t, libc::rlim_t), String>> =
    std::sync::OnceLock::new();

/// macOS refuses a soft RLIMIT_NOFILE above OPEN_MAX (10240) even when the
/// hard limit reads as unlimited; Linux gets the same sane ceiling.
#[cfg(unix)]
const NOFILE_SOFT_CAP: libc::rlim_t = 10240;

/// New soft limit, or None when the current one is already high enough.
#[cfg(unix)]
fn nofile_soft_target(
    soft: libc::rlim_t,
    hard: libc::rlim_t,
    cap: libc::rlim_t,
) -> Option<libc::rlim_t> {
    let target = hard.min(cap);
    (target > soft).then_some(target)
}

/// Returns (before, after) soft limits.
#[cfg(unix)]
fn raise_nofile_soft_limit() -> Result<(libc::rlim_t, libc::rlim_t), String> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit/setrlimit only read and write the struct we own.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let before = limit.rlim_cur;
    let Some(target) = nofile_soft_target(before, limit.rlim_max, NOFILE_SOFT_CAP) else {
        return Ok((before, before));
    };
    limit.rlim_cur = target;
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok((before, target))
}

/// No crash file of this process, and of none that it starts: they inherit the
/// limit, and a confined helper may not set one itself. Linux gives a crash to
/// a crash program even at a limit of 0. At a limit of 1 it does not, and no
/// file is that small.
///
/// The updater asks a new release for its version from inside a box that
/// refuses to change any limit. What started this program has the limit
/// already, and then there is nothing to set.
#[cfg(unix)]
fn refuse_crash_files() -> std::io::Result<()> {
    let most = libc::rlim_t::from(cfg!(target_os = "linux"));
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit and setrlimit only read and write the struct we own.
    if unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // A limit that cannot be raised to 1 stays at 0.
    let wanted = limit.rlim_max.min(most);
    if (limit.rlim_cur, limit.rlim_max) == (wanted, wanted) {
        return Ok(());
    }
    limit.rlim_max = wanted;
    limit.rlim_cur = wanted;
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    // First of all: nothing has read a key yet.
    #[cfg(unix)]
    refuse_crash_files()?;
    // Off unless ELASTOS_FIXED_HOST is set (docs/ONLY_ELASTOS.md). Linux binds
    // one thread and what it starts, so this comes before the first thread.
    elastos_fixed_host::enter_if_asked(default_data_dir)?;
    #[cfg(unix)]
    if provider::child::watch_reexec().map_err(anyhow::Error::msg)? {
        return Ok(());
    }
    // The browser front, a program of its own that shuts itself in.
    #[cfg(unix)]
    if elastos_server::api::browser_front::run_if_front()? {
        return Ok(());
    }
    // The photo reader, another one.
    #[cfg(unix)]
    if elastos_server::photo_reader::run_if_reader()? {
        return Ok(());
    }
    elastos_server::speed::begin();
    // Ubuntu's umask 0002 made files that a later update refuses as group-writable (#279). Drop
    // group/world write before any thread starts, and keep stricter bits of the caller (077).
    #[cfg(unix)]
    unsafe {
        libc::umask(libc::umask(0o022) | 0o022);
    }
    #[cfg(unix)]
    elastos_server::update_controller::take_inherited_lease();
    #[cfg(unix)]
    if elastos_server::first_update::run_if_asked()? {
        return Ok(());
    }
    // Browser helpers (VZ supervisor, local exit) inherit this; macOS starts
    // Terminal launches at 256 fds, too few for the 128-session web egress.
    #[cfg(unix)]
    let nofile = raise_nofile_soft_limit();
    #[cfg(unix)]
    NOFILE_RAISE.set(nofile).ok();
    // The key keeper: the process that has the keys of a person's Home.
    #[cfg(unix)]
    if elastos_server::key_keeper::run_if_keeper(std::sync::Arc::new(server_infra::kept::Starts))? {
        return Ok(());
    }
    let ended = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run());
    #[cfg(target_os = "macos")]
    elastos_server::worker_load_home::end_copies();
    ended.inspect_err(|error| {
        if words::language() != words::Language::English {
            eprintln!("{}", error_in_language(error));
            std::process::exit(1);
        }
    })
}

/// What Rust prints for an error that ends a program, in the person's language.
fn error_in_language(error: &anyhow::Error) -> String {
    let mut text = format!(
        "{}: {}",
        told!("cli.error"),
        words::again(error.to_string())
    );
    let causes = error.chain().skip(1).collect::<Vec<_>>();
    for (index, cause) in causes.iter().enumerate() {
        if index == 0 {
            text.push_str(&format!("\n\n{}:", told!("cli.caused_by")));
        }
        let number = if causes.len() > 1 {
            format!("{index}: ")
        } else {
            String::new()
        };
        text.push_str(&format!(
            "\n    {number}{}",
            words::again(cause.to_string())
        ));
    }
    text
}

/// Reads the command. A person who does not read English gets its help and its
/// refusals in their language.
fn command_of_the_person() -> Cli {
    use clap::{CommandFactory, FromArgMatches};
    if words::language() == words::Language::English {
        return Cli::parse();
    }
    let read = words::command_in_language(Cli::command())
        .try_get_matches()
        .and_then(|matches| Cli::from_arg_matches(&matches));
    match read {
        Ok(cli) => cli,
        Err(refused) => {
            let text = words::reader_in_language(&refused.render().to_string());
            if refused.use_stderr() {
                eprint!("{text}");
            } else {
                print!("{text}");
            }
            std::process::exit(refused.exit_code());
        }
    }
}

async fn run() -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        let argv: Vec<String> = std::env::args().skip(1).collect();
        if should_isolate_process_group(&argv) && shares_a_terminal() {
            // Ctrl+C reaches the whole group here, as it does for the front door. A
            // host keeps a stop that comes while it still starts, and ends in order.
            if is_host(&argv) {
                let mut stop = elastos_server::stop_request::StopSignals::listen()?;
                tokio::spawn(async move {
                    stop.recv().await;
                    elastos_server::stop_request::note_stop();
                });
            }
        } else if should_isolate_process_group(&argv) {
            // Non-interactive and operator flows still isolate their process group so
            // shutdown can reliably terminate spawned subprocesses. Interactive
            // front-door flows must retain the shell's foreground TTY ownership.
            unsafe {
                libc::setpgid(0, 0);
            }

            let grace = process_group_grace(&argv);
            // Register before the parent watcher can send TERM.
            let mut stop = elastos_server::stop_request::StopSignals::listen()?;
            tokio::spawn(async move {
                stop.recv().await;
                // A host that is still starting has no listener of its own yet.
                elastos_server::stop_request::note_stop();
                tell_error!("cli.shutting_down");
                // Kill entire process group (all child processes)
                unsafe {
                    libc::kill(0, libc::SIGTERM);
                }
                tokio::time::sleep(grace).await;
                // Force kill if still alive
                unsafe {
                    libc::kill(0, libc::SIGKILL);
                }
            });
        }
    }

    elastos_server::update_controller::watch_parent()?;

    // Initialize logging — uses ConditionalStderr so interactive VMs can suppress output.
    tracing_subscriber::fmt()
        .with_writer(ConditionalStderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("elastos=info".parse().expect("valid tracing directive")),
        )
        .init();

    // aws-lc-rs for this process. ELASTOS_TLS_PQ=off keeps classical groups.
    elastos_server::tls_provider::install_process_provider()?;

    elastos_server::config_file::read_command_set_switch(&default_data_dir());

    // Logged once, by the Runtime-starting commands only, to keep CLI output clean.
    #[cfg(unix)]
    if matches!(
        std::env::args().nth(1).as_deref(),
        None | Some("gateway") | Some("home") | Some("serve")
    ) {
        match NOFILE_RAISE.get() {
            Some(Ok((before, after))) => {
                tracing::debug!("open-file soft limit {after} (was {before})")
            }
            Some(Err(err)) => tracing::warn!("could not raise open-file limit: {err}"),
            None => {}
        }
    }

    run_cli(resting(command_of_the_person())).await
}

/// What a command does on a Home with a passphrase.
#[derive(Clone, Copy, Debug, PartialEq)]
enum WithAPassphrase {
    /// It starts no part of Home, or it is Home itself, which takes the passphrase.
    AsAlways,
    /// It runs an app, only while Home is open (`while_home_stays_open`).
    WhileHomeIsOpen,
    /// It would start parts of Home that nobody can unlock.
    Refused,
}

/// The one table of commands. It names each of them, so a new command does not
/// compile without its line here.
fn with_a_passphrase(command: &Commands) -> WithAPassphrase {
    use WithAPassphrase::{AsAlways, Refused, WhileHomeIsOpen};
    let refused_if = |starts_home: bool| if starts_home { Refused } else { AsAlways };
    match command {
        Commands::Home {
            browser,
            status,
            json,
            cli_launch_token,
            ..
        } => refused_if(!(*browser || *status || *json || *cli_launch_token)),
        Commands::Chat { .. } => Refused,
        Commands::Serve { capsule, cid, .. } => refused_if(capsule.is_some() || cid.is_some()),
        // The pages of a person's own website are plain files.
        Commands::Open { uri, .. } => refused_if(site_cmd::parse_public_site_uri(uri).is_none()),
        // For `--cid` this process would start the provider that gets the app.
        // A data folder and a stored provider are refused once `elastos run` has read what it got.
        Commands::Run { path, cid, .. } => {
            let provider = path.as_deref().is_some_and(run_cmd::names_a_provider);
            match cid.is_some() || provider {
                true => Refused,
                false => WhileHomeIsOpen,
            }
        }
        Commands::Capsule {
            command: None,
            lifecycle,
            interactive,
            ..
        } => match capsule_cmd::takes_the_terminal(lifecycle, *interactive) {
            true => Refused,
            false => WhileHomeIsOpen,
        },
        Commands::Capsule {
            command: Some(command),
            ..
        } => match command {
            CapsuleSubcommand::Init(_)
            | CapsuleSubcommand::Renew { .. }
            | CapsuleSubcommand::Pass { .. }
            | CapsuleSubcommand::Build(_)
            | CapsuleSubcommand::Sign { .. }
            | CapsuleSubcommand::Edition { .. }
            | CapsuleSubcommand::Editions
            | CapsuleSubcommand::Dev { .. }
            | CapsuleSubcommand::Install { .. }
            | CapsuleSubcommand::Remove { .. }
            | CapsuleSubcommand::RemoveService { .. } => AsAlways,
        },
        Commands::Inbox { .. }
        | Commands::Keys(_)
        | Commands::Sign { .. }
        | Commands::Verify { .. }
        | Commands::Publish { .. }
        | Commands::Catalog(_)
        | Commands::Service(_)
        | Commands::PublishRelease { .. }
        | Commands::Share { .. }
        | Commands::Content(_)
        | Commands::Tls(_)
        | Commands::UpdateController { .. }
        | Commands::Config(_)
        | Commands::Lasting(_)
        | Commands::CollaborationConfig(_)
        | Commands::ProtectedContentConfig(_)
        | Commands::Custody(_)
        | Commands::RecoveryKit(_)
        | Commands::Identity(_)
        | Commands::Emergency(_)
        | Commands::Security(_)
        | Commands::Household(_)
        // It asks by itself before a part runs.
        | Commands::Abilities(_)
        | Commands::Init { .. }
        | Commands::BuildCapsule { .. }
        | Commands::Attest { .. }
        | Commands::Shares(_)
        | Commands::Site(_)
        | Commands::Webspace(_)
        | Commands::Room(_)
        | Commands::Node(_)
        | Commands::SignPayload { .. }
        | Commands::SignBundle { .. }
        | Commands::StageBundle { .. }
        | Commands::Gateway { .. }
        | Commands::Setup { .. }
        | Commands::Source(_)
        | Commands::PrincipalRootMigrate { .. }
        | Commands::PrincipalRootUpgrade { .. }
        | Commands::PrincipalRootCleanup { .. }
        | Commands::InstallRelease { .. }
        | Commands::Version
        | Commands::Speed { .. }
        | Commands::Update { .. } => AsAlways,
    }
}

/// Every command reads `--data-dir`, but only these use it. The others would open
/// the usual Home instead of the named one, so they refuse it.
fn takes_a_data_dir(command: &Commands) -> bool {
    use elastos_server::protected_content_config::ProtectedContentConfigCommand as Content;
    matches!(
        command,
        Commands::Custody(_)
            | Commands::RecoveryKit(_)
            | Commands::Capsule {
                command: Some(CapsuleSubcommand::Pass { .. }),
                ..
            }
            | Commands::Setup { .. }
            | Commands::PrincipalRootMigrate { .. }
            | Commands::PrincipalRootUpgrade { .. }
            | Commands::PrincipalRootCleanup { .. }
            | Commands::InstallRelease { .. }
            | Commands::ProtectedContentConfig(
                Content::ProvisionCustodyNode { .. }
                    | Content::GenerateCustodyComposition { .. }
                    | Content::VerifyCustodyComposition { .. }
                    | Content::ShowRuntimeIssuer { .. }
                    | Content::GenerateChainConfig { .. }
            )
    )
}

const NO_DATA_DIR_HERE: &str = say!("cli.this_command_does_not_take_data_dir_to_use");

/// `elastos catalog refresh`: by the running Home, or here when none runs.
async fn refresh_catalog(publisher: &str) -> anyhow::Result<()> {
    use elastos_server::app_catalog_sync::{
        refresh_by_running_home, refresh_publisher_catalog, saved_places, RefreshError,
        HOME_FINDS_PUBLISHERS,
    };
    let dir = elastos_server::publisher_key::publisher_key_data_dir()?;
    let saved = saved_places(&dir, publisher, None)?;
    anyhow::ensure!(
        !saved.is_empty(),
        say!("cli.no_trusted_source_for_this_publisher")
    );
    let sequence = match refresh_by_running_home(&dir, publisher).await? {
        Some(sequence) => sequence,
        None => {
            let runtime = create_runtime(dir.join("storage")).await?;
            let refresh = refresh_publisher_catalog(&runtime, &dir, publisher, &saved);
            refresh.await.map_err(|error| match error.downcast_ref() {
                Some(RefreshError::Download) => error.context(HOME_FINDS_PUBLISHERS),
                _ => error,
            })?
        }
    };
    println!("{}", serde_json::json!({"sequence": sequence}));
    Ok(())
}

/// Starts the work of one command on the heap. A debug build gives the work of
/// every command a place of its own on the stack of [`run_cli`]; all together
/// they are more than the thread of a test has.
#[inline(never)]
fn on_the_heap<F: std::future::Future>(start: impl FnOnce() -> F) -> std::pin::Pin<Box<F>> {
    Box::pin(start())
}

async fn run_cli(cli: Cli) -> anyhow::Result<()> {
    let named_a_folder = cli.data_dir.is_some();
    let data_dir = command_data_dir(cli.data_dir, std::env::var_os("ELASTOS_DATA_DIR"));
    let command = cli.command.unwrap_or(Commands::Home {
        browser: false,
        no_open: false,
        status: false,
        json: false,
        cli_launch_token: false,
    });
    if named_a_folder && !takes_a_data_dir(&command) {
        anyhow::bail!(NO_DATA_DIR_HERE);
    }
    if with_a_passphrase(&command) == WithAPassphrase::Refused {
        runtime_control::refuse_with_a_passphrase(&default_data_dir()).await?;
    }
    if matches!(&command, Commands::Home { browser: true, .. }) {
        // A pending Home restart belongs to the retained controller; this execs it.
        elastos_server::update_controller::resume_restart_recovery()?;
    }
    if matches!(
        &command,
        Commands::Gateway { .. } | Commands::Home { browser: true, .. }
    ) {
        let data_dir = sources::default_data_dir();
        elastos_server::host_lock::authorize_host_process_start(&data_dir)?;
    }
    // The commands together need more of the stack than a refusal may cost.
    Box::pin(run_command(command, data_dir)).await
}

async fn run_command(command: Commands, data_dir: PathBuf) -> anyhow::Result<()> {
    match command {
        Commands::Run {
            path,
            cid,
            bundle,
            with,
            carrier_addr,
            dev_unsigned_component,
            capsule_args,
        } => {
            if let Some(bundle) = bundle {
                return run_cmd::run_bundle(&bundle).await;
            }
            return on_the_heap(move || {
                run_cmd::run_capsule(
                    path,
                    cid,
                    with,
                    carrier_addr,
                    dev_unsigned_component,
                    capsule_args,
                )
            })
            .await;
        }

        Commands::Serve {
            addr,
            storage_path,
            capsule,
            cid,
        } => {
            return on_the_heap(move || serve_cmd::run_serve(addr, storage_path, capsule, cid))
                .await;
        }

        Commands::Inbox { approve, deny } => {
            anyhow::ensure!(
                PREVIEW_INBOX_SUPPORTED,
                say!("cli.preview_inbox_is_unavailable_on_this_platform")
            );
            return api::gateway::preview_inbox(&default_data_dir(), approve, deny).await;
        }
        Commands::Keys(keys_cmd) => {
            trust_cmd::run_keys(keys_cmd)?;
        }

        Commands::Sign { path, key } => {
            trust_cmd::run_sign(path, key)?;
        }

        Commands::Verify {
            path,
            public_key,
            cid,
            provenance,
        } => {
            return on_the_heap(move || trust_cmd::run_verify(path, public_key, cid, provenance))
                .await;
        }

        Commands::Service(command) => {
            return on_the_heap(move || service_cmd::run(command)).await;
        }

        Commands::Catalog(CatalogCommand::Publisher(cmd)) => {
            return capsule_publish_cmd::run_catalog(cmd)
        }
        Commands::Catalog(CatalogCommand::Refresh { publisher }) => {
            // Not on the stack of every other command.
            return Box::pin(refresh_catalog(&publisher)).await;
        }

        Commands::Publish { path, key, bundle } => {
            if bundle {
                return capsule_publish_cmd::signed(path, key);
            }
            return on_the_heap(move || capsule_publish_cmd::run_publish(path)).await;
        }

        Commands::Share {
            path,
            channel,
            no_attest,
            no_head,
            reactivate,
            public,
            public_timeout,
        } => {
            let public = public.then_some(public_timeout);
            return share_cmd::run_share(path, channel, no_attest, no_head, reactivate, public)
                .await;
        }

        Commands::Chat { nick, connect } => {
            return on_the_heap(move || chat_cmd::run_chat(nick, connect)).await;
        }

        Commands::Home {
            browser,
            no_open,
            status,
            json,
            cli_launch_token,
        } => {
            if browser {
                return on_the_heap(move || gateway_entry::run_browser_home(no_open)).await;
            }
            return on_the_heap(move || home_cmd::run(status, json, cli_launch_token)).await;
        }

        Commands::UpdateController { receipt } => {
            return on_the_heap(move || elastos_server::update_controller::run(receipt)).await;
        }

        Commands::Tls(tls_cmd) => {
            security_cmd::run_tls(tls_cmd)?;
        }

        Commands::Emergency(cmd) => {
            security_cmd::run_emergency(cmd, &default_data_dir()).await?;
        }
        Commands::Security(cmd) => {
            security_cmd::run_security(cmd, &data_dir).await?;
        }

        Commands::Lasting(command) => on_the_heap(move || lasting_cmd::run(command)).await?,
        Commands::Household(args) => {
            let secret = security_cmd::passphrase_from_the_terminal;
            on_the_heap(move || elastos_server::household::run(args, secret)).await?;
        }
        Commands::Abilities(cmd) => {
            on_the_heap(move || abilities_cmd::run(cmd)).await?;
        }

        Commands::Config(cmd) => {
            config_cmd::run_config(cmd)?;
        }

        Commands::RecoveryKit(cmd) => {
            elastos_server::recovery_kit_transfer::run(cmd, &data_dir)?;
        }

        Commands::CollaborationConfig(cmd) => {
            elastos_server::collaboration_config::run_collaboration_config_command(cmd).await?;
        }

        Commands::ProtectedContentConfig(cmd) => {
            elastos_server::protected_content_config::run_protected_content_config_command(cmd)
                .await?;
        }

        Commands::Custody(cmd) => {
            return elastos_server::custody_cmd::run(cmd, &data_dir).await;
        }

        Commands::Identity(cmd) => {
            return on_the_heap(move || identity_cmd::run_identity(cmd)).await;
        }

        Commands::Init { name, r#type } => {
            init_cmd::run_init(name, r#type)?;
        }

        Commands::BuildCapsule { dir } => {
            build_cmd::run(dir)?;
        }

        Commands::Open { uri, browser, port } => {
            return on_the_heap(move || share_cmd::run_open(uri, browser, port)).await;
        }

        Commands::Attest {
            cid,
            key,
            content_digest,
        } => {
            return on_the_heap(move || trust_cmd::run_attest(cid, key, content_digest)).await;
        }

        Commands::Shares(cmd) => {
            return on_the_heap(move || shares_cmd::run_shares(cmd)).await;
        }

        Commands::Content(cmd) => {
            return on_the_heap(move || content_cmd::run(cmd)).await;
        }

        Commands::Site(cmd) => {
            return on_the_heap(move || site_cmd::run(cmd)).await;
        }

        Commands::Webspace(WebspaceCommand::Built(cmd)) => {
            return on_the_heap(move || webspace_built_cmd::run(cmd)).await;
        }
        Commands::Webspace(cmd) => {
            return on_the_heap(move || webspace_cmd::run(cmd)).await;
        }

        Commands::Room(cmd) => {
            return on_the_heap(move || room_cmd::run_room(cmd)).await;
        }

        Commands::Node(cmd) => {
            return on_the_heap(move || node_cmd::run_node(cmd)).await;
        }

        Commands::SignPayload { domain, key } => {
            trust_cmd::run_sign_payload(domain, key)?;
        }

        Commands::SignBundle { folder, out } => {
            trust_cmd::run_sign_bundle(folder, out)?;
        }

        Commands::StageBundle {
            folder,
            signature: None,
        } => {
            let cid = elastos_server::stage_cmd::bundle_cid(&folder)?;
            println!("{}", serde_json::json!({ "cid": cid }));
        }

        Commands::StageBundle {
            folder,
            signature: Some(signature),
        } => {
            use elastos_server::outside_services as services;
            // The Runtime is made as `run` makes it, so the keys asked here
            // are the keys a start of this Home would ask.
            let data_dir = default_data_dir();
            elastos_server::app_install::check_folder(&data_dir, &folder)?;
            services::may_come_from_terminal(&data_dir, &folder, &signature)?;
            let runtime = create_runtime(data_dir.join("storage")).await?;
            let staged = match elastos_server::stage_cmd::stage_bundle(
                &runtime, &data_dir, &folder, &signature,
            )
            .await
            {
                Ok(staged) => staged,
                Err(refusal) => {
                    elastos_server::ask_publisher::after_stage_refusal(
                        &runtime, &data_dir, &folder, &signature, &refusal,
                    )
                    .await?;
                    return Err(refusal.into());
                }
            };
            println!(
                "{}",
                serde_json::json!({
                    "cid": staged.cid,
                    "signer_did": staged.signer_did,
                    "files_written": staged.files_written,
                    "empty_folders": staged.empty_folders,
                })
            );
            if let Some(told) = services::stored_from_terminal(&data_dir, &staged.cid)? {
                eprintln!("{told}");
            }
            if !staged.empty_folders.is_empty() {
                tell_error!(
                    "cli.empty_folders_are_not_part_of_a_bundles_name",
                    empty_folders = staged.empty_folders.join(", ")
                );
            }
        }

        Commands::PublishRelease {
            version,
            channel,
            profile,
            skip_build,
            skip_rootfs,
            cross,
            capsules,
            platform_inputs,
            preview_platform,
            prepare_only,
            signed_publication,
            publisher_did,
            allow_signer_rotation,
            dry_run,
            preflight_only,
            public_url,
            public_with_sudo,
            gateway_addr,
            public_timeout,
            ipfs_provider_bin,
        } => {
            release_cmd::run_publish_release(crate::publish::PublishReleaseOptions {
                version,
                channel,
                profile,
                skip_build,
                skip_rootfs,
                cross,
                capsules,
                platform_inputs,
                preview_platform,
                prepare_only,
                signed_publication,
                publisher_did,
                allow_signer_rotation,
                dry_run,
                preflight_only,
                public_url,
                public_with_sudo,
                gateway_addr,
                public_timeout,
                ipfs_provider_bin,
            })
            .await?;
        }

        // NOTE: Gateway bypasses the capsule-native (shell/supervisor) path.
        // It calls run_gateway_direct() directly. A later cleanup should move
        // this to a capsule-native gateway target.
        Commands::Gateway {
            addr,
            public,
            cache_dir,
            publish,
        } => {
            return on_the_heap(move || {
                gateway_entry::run_gateway(addr, public, cache_dir, publish)
            })
            .await;
        }

        Commands::Capsule {
            command,
            name,
            config,
            lifecycle,
            interactive,
        } => match command {
            Some(CapsuleSubcommand::Init(options)) => init_cmd::run_capsule_init(options)?,
            Some(CapsuleSubcommand::Renew { dir }) => init_cmd::run_capsule_renew(dir)?,
            Some(CapsuleSubcommand::Pass { dir }) => init_cmd::run_capsule_pass(&data_dir, dir)?,
            Some(CapsuleSubcommand::Build(options)) => {
                build_cmd::run_with_options(options)?;
            }
            Some(CapsuleSubcommand::Sign { folder, out, json }) => {
                dev_cmd::run_sign(folder, out, json)?;
            }
            Some(CapsuleSubcommand::Edition {
                folder,
                copies,
                price,
                title,
                give,
                lend_days,
                sell,
                maker_share,
            }) => {
                let home = elastos_server::sources::default_data_dir();
                let may = elastos_server::owned_copies::Allowed {
                    give,
                    lend_days,
                    sell,
                    maker_share,
                };
                let terms = edition_cmd::Terms {
                    title,
                    copies,
                    price,
                    may,
                };
                println!("{}", edition_cmd::run(&home, &folder, terms)?);
            }
            Some(CapsuleSubcommand::Editions) => {
                let home = elastos_server::sources::default_data_dir();
                println!("{}", edition_cmd::list(&home)?);
            }
            Some(CapsuleSubcommand::Dev {
                bundle,
                signature,
                port,
                no_open,
                json,
            }) => {
                return dev_cmd::run_dev(dev_cmd::DevOptions {
                    bundle,
                    signature,
                    port,
                    no_open,
                    json,
                })
                .await;
            }
            Some(CapsuleSubcommand::Install { cid }) => app_cmd::install(&cid).await?,
            Some(CapsuleSubcommand::Remove { name, publisher }) => {
                app_cmd::remove(&name, publisher).await?
            }
            Some(CapsuleSubcommand::RemoveService { cid }) => app_cmd::remove_service(&cid).await?,
            None => {
                let name = name.ok_or_else(|| anyhow::anyhow!("a capsule name is required"))?;
                return on_the_heap(move || {
                    capsule_cmd::run_capsule(name, config, lifecycle, interactive)
                })
                .await;
            }
        },

        Commands::Setup {
            browser,
            profile,
            with,
            without,
            list,
            prerequisites_only,
            media_tools_dir,
            isolated,
            host_trust,
            max_storage_bytes,
        } => {
            if browser {
                setup::enable_browser_for_data_dir(&data_dir).await?;
                return Ok(());
            }
            if let Some(host_trust) = host_trust {
                setup::choose_host_trust_for_data_dir(
                    &data_dir,
                    match host_trust {
                        HostTrustArg::Everyday => setup::HostTrustChoice::Everyday,
                        HostTrustArg::WciOperated => setup::HostTrustChoice::WciOperated,
                    },
                    max_storage_bytes,
                )?;
            }
            if isolated {
                setup::choose_isolated_collaboration_for_data_dir(&data_dir)?;
            }
            setup::run_with_data_dir(
                data_dir,
                profile,
                with,
                without,
                list,
                prerequisites_only,
                media_tools_dir,
            )
            .await?;
        }

        Commands::Source(cmd) => {
            release_cmd::run_source(cmd).await?;
        }

        Commands::PrincipalRootMigrate {
            data_dir,
            plan,
            backup_dir,
        } => {
            let receipt = elastos_server::auth::migrate_principal_root_objects_offline(
                &data_dir,
                &plan,
                &backup_dir,
            )?;
            println!("{}", serde_json::to_string_pretty(&receipt)?);
        }

        Commands::PrincipalRootUpgrade {
            data_dir,
            backup_dir,
        } => {
            let receipt = api::auth_gateway::migrate_configured_principal_roots_offline(
                &data_dir,
                &backup_dir,
            )?;
            for line in api::auth_gateway::principal_root_notice_lines(&receipt.notices) {
                eprintln!("{}", words::again(line));
            }
            println!("{}", serde_json::to_string_pretty(&receipt)?);
        }

        Commands::PrincipalRootCleanup {
            data_dir,
            binary,
            plan,
            backup_dir,
        } => {
            let removed = elastos_server::update_controller::finalize_principal_root_backups(
                &data_dir,
                &binary,
                plan.as_deref().zip(backup_dir.as_deref()),
            )
            .await?;
            tell!(
                "cli.removed_removed_verified_migration_backup",
                removed = removed
            );
        }

        Commands::InstallRelease {
            data_dir,
            binary,
            candidate,
            check,
        } => {
            let [runtime, sources, head, release] = candidate.as_slice() else {
                anyhow::bail!("install-release requires four candidate files");
            };
            elastos_server::update::install_release(
                &data_dir,
                &binary,
                [runtime, sources, head, release].map(PathBuf::as_path),
                check,
            )?;
            if check {
                let asked =
                    elastos_server::setup::ask_source_before_replacing(&data_dir, sources, release);
                Box::pin(asked).await?;
            }
        }

        Commands::Version => {
            release_cmd::run_version(ELASTOS_VERSION);
        }

        Commands::Speed { json } => {
            let report = Box::pin(elastos_server::speed::ask(&default_data_dir())).await?;
            let (text, code) = elastos_server::speed::told(&report);
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{text}");
            }
            if code != 0 {
                std::process::exit(code);
            }
        }

        Commands::Update {
            check,
            head_cid,
            yes,
            rollback_to,
            force,
        } => {
            release_cmd::run_update_command(
                check,
                head_cid,
                yes,
                rollback_to,
                force,
                ELASTOS_VERSION,
            )
            .await?;
        }
    }

    Ok(())
}

/// Scaffold a new capsule project.
use elastos_server::sources::default_data_dir;

use elastos_server::shares::{verify_channel_head, ChannelStatus, ShareMeta};
/// Print a welcome message on first run.
fn print_first_run_welcome(data_dir: &std::path::Path) {
    tell!("cli.welcome_to_elastos");
    println!();
    tell!("cli.data_directory_data_dir", data_dir = data_dir.display());
    tell!(
        "cli.config_file_data_dir",
        data_dir = data_dir.join("config.toml").display()
    );
    println!();
    tell!("cli.shell_policy_cli_interactive_with_tty_agent");
    tell!("cli.user_path_elastos_home_browser_opens_home");
    tell!("cli.operator_path_elastos_serve_then_elastos_run");
    println!();
}

use server_infra::setup_server_infrastructure;

// z32_encode removed — now using iroh::PublicKey::to_string() directly for node IDs.

use elastos_server::ipfs::IpfsBridge;

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct TunnelStatus {
    #[serde(default)]
    running: bool,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    last_log: Option<String>,
}

struct TunnelBridge {
    bridge: Arc<provider::ProviderBridge>,
}

impl TunnelBridge {
    fn new(bridge: Arc<provider::ProviderBridge>) -> Self {
        Self { bridge }
    }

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
            .shutdown()
            .await
            .map_err(|e| anyhow::anyhow!("tunnel-provider shutdown failed: {}", e))
    }
}

/// Explicit low-level operator bridge for commands that still need local Kubo
/// mechanics, such as microVM packaging and immediate public-share tunneling.
pub(crate) async fn get_operator_ipfs_bridge() -> anyhow::Result<IpfsBridge> {
    let binary = verified_ipfs_provider_binary()?;
    let home = provider::ProviderBridge::inherited_data_dir();
    let bridge = provider::ProviderBridge::spawn_ipfs(&binary, Default::default(), &home)
        .await
        .map_err(|e| anyhow::anyhow!(say!("cli.failed_to_spawn_ipfs_provider_value"), value = e))?;
    Ok(IpfsBridge::new(Arc::new(bridge), home))
}

pub(crate) async fn get_content_registry() -> anyhow::Result<Arc<provider::ProviderRegistry>> {
    let (registry, _) = get_content_registry_with_local_ipfs_backend().await?;
    Ok(registry)
}

async fn get_content_registry_with_local_ipfs_backend(
) -> anyhow::Result<(Arc<provider::ProviderRegistry>, IpfsBridge)> {
    let binary = verified_ipfs_provider_binary()?;
    let home = provider::ProviderBridge::inherited_data_dir();
    let bridge = Arc::new(
        provider::ProviderBridge::spawn_ipfs(&binary, Default::default(), &home)
            .await
            .map_err(|e| {
                anyhow::anyhow!(say!("cli.failed_to_spawn_ipfs_provider_value"), value = e)
            })?,
    );
    let ipfs_bridge = IpfsBridge::new(bridge.clone(), home);
    let registry = Arc::new(provider::ProviderRegistry::new());
    let ipfs = Arc::new(provider::CapsuleProvider::with_scheme(bridge, "ipfs"));
    registry.register_sub_provider("ipfs", ipfs).await?;

    let data_dir = sources::default_data_dir();
    elastos_server::content::mend_content_lists(&data_dir);
    let content = Arc::new(elastos_server::content::ContentProvider::new(
        data_dir,
        Arc::downgrade(&registry),
    ));
    elastos_server::provider_claims::register_builtin(&registry, "content", content.clone())
        .await?;
    registry.register_sub_provider("content", content).await?;
    Ok((registry, ipfs_bridge))
}

fn verified_ipfs_provider_binary() -> anyhow::Result<elastos_runtime::provider::CheckedExecutable> {
    let binary = resolve_verified_native_provider_binary("ipfs-provider")?
        .ok_or_else(|| anyhow::anyhow!(say!("cli.ipfs_provider_not_found_run_elastos_setup")))?;
    Ok(binary)
}

async fn get_tunnel_bridge() -> anyhow::Result<TunnelBridge> {
    let binary = find_installed_provider_binary("tunnel-provider").ok_or_else(|| {
        anyhow::anyhow!(site_cmd::missing_site_program(
            std::env::consts::OS,
            "tunnel-provider",
            "cloudflared,tunnel-provider",
        ))
    })?;
    verify_component_binary("tunnel-provider", &binary)?;
    // The checked start pins cloudflared and places it beside the provider.
    let checked = checked_native_provider(&binary);
    let bridge = provider::ProviderBridge::spawn_tunnel(&checked, Default::default())
        .await
        .map_err(|e| {
            anyhow::anyhow!(say!("cli.failed_to_spawn_tunnel_provider_value"), value = e)
        })?;
    Ok(TunnelBridge::new(Arc::new(bridge)))
}

fn requested_bundle_cid(cid: &str) -> anyhow::Result<elastos_bundle_identity::LabCid> {
    cid.parse().map_err(|error| {
        anyhow::anyhow!("bundle_cid_invalid: signed folder starts require a Lab CID: {error}")
    })
}

#[derive(Debug)]
struct AdmittedWebFolders {
    manifest: elastos_common::CapsuleManifest,
    serve_dir: PathBuf,
    data_dir: Option<PathBuf>,
    viewer_entrypoint: Option<String>,
    static_documents: bool,
    root_cid: String,
    viewer_cid: Option<String>,
}

async fn admitted_web_folders(
    runtime: &Runtime,
    capsule_dir: &std::path::Path,
    expected_cid: Option<&elastos_bundle_identity::LabCid>,
) -> anyhow::Result<AdmittedWebFolders> {
    let root = runtime
        .admit_folder_with_signer(capsule_dir, expected_cid)
        .await?;
    let manifest = elastos_server::bundle_admission::ordinary_manifest(root.manifest())?;
    manifest.validate().map_err(anyhow::Error::msg)?;

    if manifest.capsule_type == elastos_common::CapsuleType::Data {
        if let Some(field) = manifest
            .active_fields()
            .into_iter()
            .find(|field| !matches!(*field, "requires" | "viewer"))
        {
            return Err(
                elastos_server::bundle_admission::BundleRefusal::ContentNotPassive(
                    field.to_owned(),
                )
                .into(),
            );
        }
    }

    let mut static_documents = false;
    let (serve_dir, data_dir, viewer_entrypoint, viewer_cid) =
        if let Some(viewer_path) = &manifest.viewer {
            let relative_dir = capsule_dir.join(viewer_path);
            let inline = relative_dir.exists();
            let viewer_dir = if inline {
                relative_dir
            } else {
                elastos_server::ipfs::find_viewer_dir(viewer_path)?
            };
            let pinned = elastos_common::PinnedManifest::parse(root.manifest())
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
            let viewer_pin = pinned
                .pins()
                .iter()
                .find(|(name, _)| name == viewer_path)
                .map(|(_, cid)| cid.parse())
                .transpose()?;
            let admission = runtime
                .admit_folder_with_signer(&viewer_dir, viewer_pin.as_ref())
                .await;
            let viewer_admission = if inline {
                admission?
            } else {
                admission.map_err(|error| {
                    anyhow::anyhow!(
                        say!("cli.error_install_viewer_viewer_path_with_elastos"),
                        error = error,
                        viewer_path = viewer_path
                    )
                })?
            };
            let viewer =
                elastos_server::bundle_admission::ordinary_manifest(viewer_admission.manifest())?;
            viewer.validate().map_err(anyhow::Error::msg)?;
            // AP5 Documents is a Component. Its web preview uses the same static
            // page as a shared document, after admission of both signed folders.
            static_documents = viewer_path == "documents"
                && viewer.name == "documents"
                && viewer.is_component_capsule();
            let entrypoint = if static_documents {
                "index.html".to_owned()
            } else {
                viewer.entrypoint
            };
            (
                viewer_dir,
                Some(capsule_dir.to_path_buf()),
                Some(entrypoint),
                Some(viewer_admission.cid().to_owned()),
            )
        } else {
            (capsule_dir.to_path_buf(), None, None, None)
        };
    Ok(AdmittedWebFolders {
        manifest,
        serve_dir,
        data_dir,
        viewer_entrypoint,
        static_documents,
        root_cid: root.cid().to_owned(),
        viewer_cid,
    })
}

impl AdmittedWebFolders {
    /// Copy only the bytes of a checked walk whose CID matches admission.
    /// The HTTP router reads this private tree, never the source paths.
    fn snapshot(&self) -> anyhow::Result<tempfile::TempDir> {
        let snapshot = tempfile::tempdir()?;
        use elastos_server::bundle_admission::snapshot_admitted_folder;
        let viewer = snapshot.path().join("viewer");
        let component = snapshot.path().join("component");
        snapshot_admitted_folder(
            &self.serve_dir,
            self.viewer_cid.as_deref().unwrap_or(&self.root_cid),
            if self.static_documents {
                &component
            } else {
                &viewer
            },
        )?;
        if let Some(data_dir) = &self.data_dir {
            let data = snapshot.path().join("data");
            snapshot_admitted_folder(data_dir, &self.root_cid, &data)?;
            if self.static_documents {
                let entry = &self.manifest.entrypoint;
                anyhow::ensure!(
                    !entry
                        .split('/')
                        .any(|part| matches!(part, "" | "." | "..") || part.contains('\\')),
                    say!("cli.invalid_capsule_document_path")
                );
                let body = std::fs::read_to_string(data.join(entry))?;
                let page = elastos_server::documents::documents_static_page(&body)?;
                std::fs::create_dir(&viewer)?;
                std::fs::write(viewer.join("index.html"), page)?;
            }
        }
        Ok(snapshot)
    }
}

fn web_preview_url(
    origin: &str,
    viewer_entrypoint: Option<&str>,
    data_entrypoint: &str,
) -> anyhow::Result<String> {
    let Some(viewer_entrypoint) = viewer_entrypoint else {
        return Ok(origin.to_owned());
    };
    let mut url = url::Url::parse(origin)?;
    url.path_segments_mut()
        .map_err(|()| anyhow::anyhow!(say!("cli.invalid_preview_origin")))?
        .pop_if_empty()
        .extend(viewer_entrypoint.split('/'));
    url.query_pairs_mut()
        .append_pair("capsule_entry", data_entrypoint);
    Ok(url.into())
}

const PREVIEW_INBOX_SUPPORTED: bool = cfg!(unix);

struct StopPreviewInbox {
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl Drop for StopPreviewInbox {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn bind_preview_inbox_listener(
    content: std::net::SocketAddr,
) -> anyhow::Result<(tokio::net::TcpListener, std::net::SocketAddr)> {
    let ip = match content.ip() {
        std::net::IpAddr::V4(_) => std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        std::net::IpAddr::V6(_) => std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
    };
    let listener = std::net::TcpListener::bind(std::net::SocketAddr::new(ip, 0))?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    anyhow::ensure!(
        addr.ip().is_loopback() && addr.port() != 0,
        "preview inbox did not bind a loopback port"
    );
    Ok((tokio::net::TcpListener::from_std(listener)?, addr))
}

fn preview_inbox_server(
    content: &api::server::ServerConfig,
    secret: String,
    listener: tokio::net::TcpListener,
    addr: std::net::SocketAddr,
) -> api::server::ServerConfig {
    api::server::ServerConfig {
        runtime: Arc::clone(&content.runtime),
        session_registry: Arc::clone(&content.session_registry),
        capability_manager: Arc::clone(&content.capability_manager),
        capability_store: Arc::clone(&content.capability_store),
        pending_store: Arc::clone(&content.pending_store),
        namespace_store: content.namespace_store.clone(),
        provider_registry: content.provider_registry.clone(),
        audit_log: content.audit_log.clone(),
        identity_state: content.identity_state.clone(),
        docs_dir: None,
        addr: addr.to_string(),
        capsule_dir: None,
        data_dir: content.data_dir.clone(),
        local_apps_dir: content.local_apps_dir.clone(),
        tls_config: None,
        supervisor: content.supervisor.clone(),
        ready_tx: None,
        attach_secret: Some(secret),
        host_helpers: Vec::new(),
        agents_only: content.agents_only,
        listener: Some(listener),
    }
}

// Inbox is listening before this returns, so the tunnel and the review
// hint see a live listener. The returned server owns the coordinates until
// it stops, including when the caller cancels it. Content keeps the
// caller's listener. Preview Inbox attaches on a second loopback listener,
// so a LAN or tunneled content socket does not mount /api/auth/attach and
// does not receive the attach secret.
async fn serve_web_capsule_with(
    mut config: api::server::ServerConfig,
    home: &std::path::Path,
    private_coords_supported: bool,
    serve: impl AsyncFnOnce(api::server::ServerConfig) -> anyhow::Result<()>,
) -> anyhow::Result<impl std::future::Future<Output = anyhow::Result<()>>> {
    // Windows can serve content, but cannot store private attach coordinates.
    let inbox = if private_coords_supported {
        let content_addr: std::net::SocketAddr = config.addr.parse()?;
        let (listener, inbox_addr) = bind_preview_inbox_listener(content_addr)?;
        let (secret, guard) = runtime_control::publish_preview(home, inbox_addr)?;
        let mut inbox_config = preview_inbox_server(&config, secret, listener, inbox_addr);
        config.attach_secret = None;
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        inbox_config.ready_tx = Some(ready_tx);
        let task = tokio::spawn(api::server::start_server_with_sessions(inbox_config));
        if ready_rx.await.is_err() {
            task.abort();
            return Err(anyhow::anyhow!("preview inbox stopped before it listened"));
        }
        tell!("cli.review_access_requests_with_elastos_inbox");
        Some((guard, StopPreviewInbox { task }))
    } else {
        config.attach_secret = None;
        tell!("cli.preview_inbox_is_unavailable_on_this_platform");
        None
    };
    Ok(async move {
        let result = serve(config).await;
        drop(inbox);
        result
    })
}

/// Serve a web capsule (or data capsule with viewer) with full runtime infrastructure.
///
/// Used by both `Commands::Run` (for data capsules) and `Commands::Serve` (for web capsules).
/// It serves only the address it was given. `elastos share --public` is the way to publish.
async fn serve_web_capsule(
    runtime: Runtime,
    folders: AdmittedWebFolders,
    addr: &str,
    auto_open_browser: bool,
) -> anyhow::Result<()> {
    let snapshot = folders.snapshot()?;
    let serve_dir = snapshot.path().join("viewer");
    let data_dir = folders.data_dir.map(|_| snapshot.path().join("data"));
    let manifest = folders.manifest;
    let viewer_entrypoint = folders.viewer_entrypoint;
    let infra = setup_server_infrastructure(&runtime).await?;
    let shutdown_registry = infra.provider_registry.clone();
    let runtime = Arc::new(runtime);
    let session_runtime = Arc::clone(&runtime);
    let result = async move {
        let mut collaboration_service = infra.collaboration_service;
        let mut carrier_service = infra.carrier_service;
        let runtime = session_runtime;
        let docs_dir = std::env::current_dir().ok().and_then(|d| {
            let docs = d.join("..");
            if docs.join("ROADMAP.md").exists() {
                Some(docs)
            } else {
                None
            }
        });

        let app_session = infra
            .session_registry
            .create_session(session::SessionType::Capsule, None)
            .await;

        // Set a stable owner so storage paths persist across server restarts.
        // Without this, session_user_id() hashes the random session ID, creating
        // a new storage directory each time the server starts.
        let stable_owner = manifest.name.clone();
        infra
            .session_registry
            .get_session_mut(&app_session.token, |s| {
                s.owner = Some(stable_owner);
            })
            .await;

        let capsule_name = manifest.name.as_str();
        let listener = tokio::net::TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        let registry = infra.session_registry.clone();
        let config = api::server::ServerConfig {
            runtime,
            session_registry: infra.session_registry,
            capability_manager: infra.capability_manager,
            capability_store: infra.capability_store,
            pending_store: infra.pending_store,
            namespace_store: Some(infra.namespace_store),
            provider_registry: Some(infra.provider_registry),
            audit_log: Some(infra.audit_log),
            identity_state: infra.identity_state,
            docs_dir,
            addr: addr.to_string(),
            capsule_dir: Some(serve_dir),
            data_dir,
            local_apps_dir: Some(elastos_server::sources::default_data_dir()),
            tls_config: None,
            supervisor: None,
            ready_tx: None,
            attach_secret: None,
            host_helpers: infra.host_helpers,
            agents_only: false,
            listener: Some(listener),
        };
        let server = serve_web_capsule_with(
            config,
            &default_data_dir(),
            PREVIEW_INBOX_SUPPORTED,
            api::server::start_server_with_sessions,
        )
        .await?;

        let local_url = format!("http://{}", addr);

        println!();
        tell!("cli.serving_capsule_name", capsule_name = capsule_name);
        let local_preview = web_preview_url(
            &local_url,
            viewer_entrypoint.as_deref(),
            &manifest.entrypoint,
        )?;
        tell!(
            "cli.local_preview_local_preview",
            local_preview = local_preview
        );
        if std::env::var("SSH_CLIENT").is_ok() || std::env::var("SSH_TTY").is_ok() {
            tell!("cli.remote_session_use_port_forwarding_or_open_on");
        }
        // Bind first; apply() prints the health or refusal line when the file check finishes.
        println!();

        if auto_open_browser {
            open_browser(&local_preview);
        }

        let cleanup = tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                interval.tick().await;
                let removed = registry.cleanup_stale_sessions(600).await;
                if removed > 0 {
                    tracing::debug!("Cleaned up {} idle attach sessions", removed);
                }
            }
        });

        let server_result = server.await;
        cleanup.abort();

        let collaboration_shutdown = async {
            if let Some(service) = collaboration_service.as_mut() {
                service.shutdown().await?;
            }
            if let Some(service) = carrier_service.as_mut() {
                service.shutdown().await?;
            }
            Ok::<(), anyhow::Error>(())
        }
        .await;
        server_result?;
        collaboration_shutdown?;

        Ok(())
    }
    .await;
    elastos_server::provider_install::shutdown_approved_providers(&runtime, &shutdown_registry)
        .await;
    result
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

fn tunnel_status_detail(status: &TunnelStatus) -> String {
    status
        .last_log
        .as_deref()
        .map(|log| format!(" Last status: {}", log))
        .unwrap_or_default()
}

fn tunnel_public_share_url(base_url: &str, cid: &str) -> String {
    format!("{}/ipfs/{}/", base_url.trim_end_matches('/'), cid)
}

pub(crate) async fn start_operator_public_share_tunnel(
    ipfs: &IpfsBridge,
    cid: &str,
    timeout_secs: u64,
) -> anyhow::Result<(TunnelBridge, String)> {
    let ipfs_status = ipfs.status().await?;
    let target = ipfs_status
        .gateway_endpoint
        .ok_or_else(|| anyhow::anyhow!("ipfs-provider did not report a local gateway endpoint"))?;

    let tunnel = get_tunnel_bridge().await?;
    let start_status = match tunnel.start(&target).await {
        Ok(status) => status,
        Err(err) => {
            let _ = tunnel.shutdown().await;
            return Err(err);
        }
    };

    if let Some(url) = start_status.url.as_deref() {
        return Ok((tunnel, tunnel_public_share_url(url, cid)));
    }
    if !start_status.running {
        let detail = tunnel_status_detail(&start_status);
        let _ = tunnel.shutdown().await;
        anyhow::bail!(
            "tunnel-provider exited before publishing a public link.{}",
            detail
        );
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        if std::time::Instant::now() >= deadline {
            let last = tunnel.status().await.unwrap_or_default();
            let detail = tunnel_status_detail(&last);
            let _ = tunnel.shutdown().await;
            anyhow::bail!(
                "timed out after {}s waiting for a public link.{}",
                timeout_secs,
                detail
            );
        }

        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let status = match tunnel.status().await {
            Ok(status) => status,
            Err(err) => {
                let _ = tunnel.shutdown().await;
                return Err(err);
            }
        };

        if let Some(url) = status.url.as_deref() {
            return Ok((tunnel, tunnel_public_share_url(url, cid)));
        }
        if !status.running {
            let detail = tunnel_status_detail(&status);
            let _ = tunnel.shutdown().await;
            anyhow::bail!(
                "tunnel-provider exited before publishing a public link.{}",
                detail
            );
        }
    }
}

/// Without a chosen port the preview takes a free one as it binds and prints
/// it, so no other program can take it in between.
pub(crate) fn local_open_addr(port: Option<u16>) -> String {
    format!("127.0.0.1:{}", port.unwrap_or(0))
}

async fn print_share_open_warnings(
    content_registry: &provider::ProviderRegistry,
    catalog: &elastos_server::shares::ShareCatalog,
    cid: &str,
    meta: &ShareMeta,
) {
    let Some(channel) = catalog.channels.get(&meta.share_id) else {
        return;
    };

    let expected_did = channel.author_did.as_deref().or(meta.author_did.as_deref());

    if let Some(head_cid) = channel.head_cid.as_deref() {
        if let Ok(head_bytes) =
            elastos_server::content::fetch_bytes_via_provider(content_registry, head_cid, None)
                .await
        {
            if let Ok(head) = verify_channel_head(&head_bytes) {
                let trusted = match expected_did {
                    Some(did) => head.payload.signer_did == did,
                    None => true,
                };
                if trusted {
                    match head.payload.status {
                        ChannelStatus::Archived => {
                            tell_error!(
                                "cli.note_channel_share_id_is_archived",
                                share_id = meta.share_id
                            );
                        }
                        ChannelStatus::Revoked => {
                            tell_error!(
                                "cli.warning_channel_share_id_is_revoked",
                                share_id = meta.share_id
                            );
                        }
                        ChannelStatus::Active => {}
                    }
                    if head.payload.latest_cid != cid {
                        tell_error!(
                            "cli.note_newer_version_available_elastos_latest",
                            latest_cid = head.payload.latest_cid
                        );
                    }
                    return;
                }
            }
        }
    }

    match channel.status {
        ChannelStatus::Archived => {
            tell_error!(
                "cli.note_channel_share_id_is_archived",
                share_id = meta.share_id
            );
        }
        ChannelStatus::Revoked => {
            tell_error!(
                "cli.warning_channel_share_id_is_revoked",
                share_id = meta.share_id
            );
        }
        ChannelStatus::Active => {}
    }
    if channel.latest_cid != cid {
        tell_error!(
            "cli.note_newer_version_available_elastos_latest",
            latest_cid = channel.latest_cid
        );
    }
}

/// Find a free local address for serving. Binds to port 0, reads the
/// assigned port, then drops the listener. Small TOCTOU window but
/// acceptable for localhost-only use.
fn find_free_local_addr() -> anyhow::Result<String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| anyhow::anyhow!(say!("cli.failed_to_find_free_port_value"), value = e))?;
    let addr = listener.local_addr()?;
    Ok(format!("127.0.0.1:{}", addr.port()))
}

/// Try to open a URL in the default browser, and say so when nothing here can.
pub(crate) fn open_browser(url: &str) {
    let url = url.to_string();
    // Some openers run for as long as the browser does.
    std::thread::spawn(move || {
        let quick = std::time::Duration::from_secs(10);
        open_with(browser_openers(), &url, quick, std::io::stderr());
    });
}

fn browser_openers() -> Vec<std::process::Command> {
    // A browser could not work with Home's own list of system calls. Home
    // has said where its page is.
    if elastos_fixed_host::in_force() {
        return Vec::new();
    }
    // Try WSL browser opener first, then xdg-open, also where NixOS has it
    #[cfg(target_os = "linux")]
    let openers = vec![
        std::process::Command::new("/usr/bin/wslview"),
        std::process::Command::new("/usr/bin/xdg-open"),
        std::process::Command::new("/run/current-system/sw/bin/xdg-open"),
    ];
    #[cfg(target_os = "macos")]
    let openers = vec![std::process::Command::new("/usr/bin/open")];
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let openers = Vec::new();
    openers
}

/// Run one opener after the other until one opens `url`. An opener that was
/// stopped, or that fails after more than `quick`, had opened a browser.
fn open_with(
    openers: Vec<std::process::Command>,
    url: &str,
    quick: std::time::Duration,
    mut notice: impl std::io::Write,
) {
    for mut opener in openers {
        let started = std::time::Instant::now();
        let ended = opener
            .arg(url)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let failed = |ended: std::process::ExitStatus| ended.code().is_some_and(|code| code != 0);
        if ended.is_ok_and(|ended| !failed(ended) || started.elapsed() > quick) {
            return;
        }
    }
    let _ = writeln!(
        notice,
        say!("cli.home_could_not_open_a_browser_open_this"),
        url = url
    );
}

pub(crate) async fn create_runtime(
    storage_path: impl AsRef<std::path::Path>,
) -> anyhow::Result<Runtime> {
    create_runtime_with_vm(storage_path.as_ref(), true).await
}

pub(crate) async fn create_folder_runtime(
    storage_path: impl AsRef<std::path::Path>,
) -> anyhow::Result<Runtime> {
    create_runtime_with_vm(storage_path.as_ref(), false).await
}

/// Every app runs in its own worker process, never in this one.
fn app_component_provider(data_dir: &std::path::Path) -> ComponentProvider {
    #[cfg(unix)]
    return elastos_server::worker_load_home::app_provider(data_dir);
    // No confined worker exists on this system, so an app is refused here.
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        ComponentProvider::in_workers(Arc::new(|_, _| {
            Box::pin(async { Err("it is not available on this system".into()) })
        }))
    }
}

async fn create_runtime_with_vm(
    path: &std::path::Path,
    _enable_vm: bool,
) -> anyhow::Result<Runtime> {
    let storage = LocalFSProvider::new(path.to_path_buf())
        .await
        .map_err(|e| anyhow::anyhow!("cannot open storage {}: {e}", path.display()))?;
    let storage = Arc::new(storage);

    // Components have a dedicated provider; host-specific VM providers remain
    // behind the same Runtime compute contract.
    let compute_providers: Vec<Arc<dyn ComputeProvider>> = Vec::new();

    // Add crosvm provider if KVM is available
    #[cfg(unix)]
    let mut compute_providers = compute_providers;
    #[cfg(unix)]
    if _enable_vm && elastos_crosvm::is_supported() {
        match CrosvmProvider::new(
            CrosvmConfig::default(),
            elastos_server::setup::verify_guest_kernel,
        ) {
            Ok(provider) => {
                if let Err(e) = provider.init().await {
                    tracing::warn!("Failed to initialize crosvm provider: {}", e);
                } else {
                    tracing::info!("crosvm provider enabled (KVM available)");
                    compute_providers.push(Arc::new(provider));
                }
            }
            Err(e) => {
                tracing::warn!("crosvm provider not available: {}", e);
            }
        }
    }

    let data_dir = default_data_dir();
    let (runtime_config, _) = bootstrap::RuntimeConfig::load(&data_dir);
    let runtime = Runtime::with_providers_and_component(
        storage,
        compute_providers,
        Some(Arc::new(app_component_provider(&data_dir))),
    );
    runtime
        .configure_home_capsule_admission(
            &data_dir,
            &runtime_config.trusted_keys,
            runtime_config.dev_mode,
        )
        .await?;

    Ok(runtime)
}

/// On Linux a command that runs for as long as Home does gives memory back at rest.
fn resting(cli: Cli) -> Cli {
    #[cfg(target_os = "linux")]
    if stays(&cli) {
        elastos_server::rest::watch();
    }
    cli
}

#[cfg(target_os = "linux")]
fn stays(cli: &Cli) -> bool {
    matches!(
        cli.command,
        Some(
            Commands::Gateway { .. }
                | Commands::Home { browser: true, .. }
                | Commands::Serve { .. }
                | Commands::UpdateController { .. }
        )
    )
}

// Tests for extracted modules are in their respective module files:
// crypto.rs, sources.rs, shares.rs, update.rs

#[cfg(test)]
mod tests {
    use super::verify_component_binary_with_data_dir;

    #[test]
    fn cli_content_setup_mends_the_lists_before_it_opens_them() {
        let source = include_str!("main.rs");
        let start = source
            .find("async fn get_content_registry_with_local_ipfs_backend")
            .expect("CLI content setup");
        let body = &source[start..];
        let end = body
            .find("\nfn verified_ipfs_provider_binary")
            .unwrap_or(body.len());
        let setup = &body[..end];
        let mend = setup
            .find("mend_content_lists(")
            .expect("CLI content setup skips recovery");
        let open = setup
            .find("ContentProvider::new(")
            .expect("CLI content provider");
        assert!(
            mend < open,
            "CLI must recover the lists before opening them"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_command_tries_each_opener_and_names_the_address_when_none_opens_it() {
        use std::process::Command;
        use std::time::Duration;
        const URL: &str = "http://localhost:1/home/";
        const NOTICE: &str =
            "Home could not open a browser. Open this address yourself: http://localhost:1/home/\n";
        let folder = tempfile::tempdir().unwrap();
        // Gives back which openers got the address, and what the person reads.
        let run = |ends: &[&str], quick| {
            let seen = folder.path().join("seen");
            std::fs::write(&seen, "").unwrap();
            let mut openers = vec![Command::new(folder.path().join("not-installed"))];
            for end in ends {
                let mut opener = Command::new("/bin/sh");
                let script = format!("echo \"$0 $1\" >> \"$SEEN\"; {end}");
                opener.args(["-c", &script, end]).env("SEEN", &seen);
                openers.push(opener);
            }
            let mut notice = Vec::new();
            super::open_with(openers, URL, quick, &mut notice);
            let seen = std::fs::read_to_string(seen).unwrap();
            (seen, String::from_utf8(notice).unwrap())
        };
        let long = Duration::from_secs(3600);
        let got =
            |ends: &[&str]| -> String { ends.iter().map(|end| format!("{end} {URL}\n")).collect() };
        let none = String::new();
        assert_eq!(run(&[], long), (none.clone(), NOTICE.into()));
        let all_fail = ["exit 1", "exit 3"];
        assert_eq!(run(&all_fail, long), (got(&all_fail), NOTICE.into()));
        let second_opens = run(&["exit 1", "exit 0", "exit 2"], long);
        assert_eq!(second_opens, (got(&["exit 1", "exit 0"]), none.clone()));
        // Ctrl+C reaches an opener, too, and a browser can crash much later.
        let stopped = run(&["kill -INT $$", "exit 0"], long);
        assert_eq!(stopped, (got(&["kill -INT $$"]), none.clone()));
        let late = run(&["exit 1", "exit 0"], Duration::ZERO);
        assert_eq!(late, (got(&["exit 1"]), none));

        let openers = super::browser_openers();
        let programs: Vec<_> = openers.iter().map(Command::get_program).collect();
        #[cfg(target_os = "linux")]
        assert_eq!(
            programs,
            [
                "/usr/bin/wslview",
                "/usr/bin/xdg-open",
                "/run/current-system/sw/bin/xdg-open"
            ]
        );
        #[cfg(target_os = "macos")]
        assert_eq!(programs, ["/usr/bin/open"]);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        assert!(programs.is_empty());
    }

    /// `run --bundle <cid>` is its own path: it takes the CID and nothing
    /// else, and cannot be combined with the fetch by `--cid`, with a
    /// folder, with capsule arguments (the first would be read as the
    /// folder) or with a provider host. Each of the others alone still
    /// parses.
    #[test]
    fn run_bundle_cannot_be_combined_with_another_way_to_name_what_runs() {
        use clap::Parser;
        const CID: &str = "bafybeibc5wcwbtdmjt7qbwbi2rfqvfcfzumivqsoct2ekdqeec2yodqy7q";
        let parsed = |args: &[&str]| super::Cli::try_parse_from(args);
        let cli = parsed(&["elastos", "run", "--bundle", CID]).unwrap();
        match cli.command {
            Some(super::Commands::Run {
                path: None,
                cid: None,
                bundle: Some(bundle),
                capsule_args,
                ..
            }) => {
                assert_eq!(bundle, CID);
                assert!(capsule_args.is_empty());
            }
            _ => panic!("not a run by bundle"),
        }
        for refused in [
            &["elastos", "run", "--bundle", CID, "--cid", CID][..],
            &["elastos", "run", "some/folder", "--bundle", CID],
            &["elastos", "run", "--bundle", CID, "--", "one"],
            &["elastos", "run", "--bundle", CID, "--with", "did-provider"],
            &[
                "elastos",
                "run",
                "--bundle",
                CID,
                "--carrier-addr",
                "127.0.0.1:1",
            ],
            &["elastos", "run", "--bundle"],
        ] {
            let error = parsed(refused)
                .err()
                .unwrap_or_else(|| panic!("{refused:?}"));
            assert!(
                matches!(
                    error.kind(),
                    clap::error::ErrorKind::ArgumentConflict | clap::error::ErrorKind::InvalidValue
                ),
                "{refused:?}: {error}"
            );
        }
        for alone in [
            &["elastos", "run", "--cid", CID][..],
            &["elastos", "run", "some/folder"],
        ] {
            assert!(parsed(alone).is_ok(), "{alone:?}");
        }
        assert!(parsed(&["elastos", "run"]).is_err());
    }

    #[test]
    fn capsule_build_hermetic_cli_parses_and_refuses_unpinned_image() {
        use clap::Parser;

        let args = [
            "elastos",
            "capsule",
            "build",
            "--hermetic",
            "hello",
            "--vendor",
            "v",
            "--out",
            "out",
        ];
        assert!(super::Cli::try_parse_from(args).is_ok());
        for bad in [
            "builder:latest",
            "builder@sha256:abcd",
            &format!("builder@sha256:{}", "z".repeat(64)),
            &format!("@sha256:{}", "a".repeat(64)),
        ] {
            assert!(
                super::Cli::try_parse_from(args.into_iter().chain(["--builder-image", bad]))
                    .is_err(),
                "{bad}"
            );
        }
        assert!(
            super::Cli::try_parse_from(["elastos", "capsule", "build", "--vendor", "v"]).is_err()
        );
    }

    mod with_a_passphrase {
        use clap::{CommandFactory, Parser};
        include!("../tests/fixtures/commands_with_a_passphrase.rs");

        /// Commands without a row. The program gives each of their groups one rule.
        const STARTS_NOTHING: &[&str] = &[
            "custody status",
            "custody host init",
            "custody nodes list",
            "custody nodes check",
            "custody pool check",
            "custody pool health",
            "custody pool verify",
            "custody pool rollover",
            "catalog revoke",
            "catalog refresh",
            "content repair-worker",
            "content status",
            "tls regen",
            "config set",
            "lasting keep",
            "lasting check",
            "lasting list",
            "abilities add",
            "abilities here",
            "abilities connect",
            "abilities allow",
            "abilities take-back",
            // While Home is locked it refuses by itself (`abilities_cmd.rs`).
            "abilities use",
            "abilities remove",
            "abilities record",
            "abilities show",
            "abilities helper",
            "collaboration-config generate-initial",
            "collaboration-config generate-revision",
            "collaboration-config verify",
            "collaboration-config export-local-bootstrap-receipt",
            "protected-content-config provision-custody-node",
            "protected-content-config export-node-card",
            "protected-content-config generate-custody-composition",
            "protected-content-config verify-custody-composition",
            "protected-content-config show-runtime-issuer",
            "protected-content-config generate-chain-config",
            "recovery-kit stage",
            "recovery-kit enable-export",
            "recovery-kit list",
            "recovery-kit remove",
            "identity arm-owner",
            "identity arm-owner-recovery",
            "identity nickname get",
            "identity nickname set",
            "security status",
            "security lock",
            "security wrap-keys",
            "security change-passphrase",
            "security key-store status",
            "security key-store on",
            "security key-store off",
            "security forget-key-store",
            "security verify-audit",
            "security sign-review",
            "keys generate",
            "keys node-id",
            "shares history",
            "shares delete-local",
            "shares archive",
            "shares unarchive",
            "shares revoke",
            "shares set-did",
            "shares head",
            "site stage",
            "site publish",
            "site releases",
            "site channels",
            "site history",
            "site activate",
            "site rollback",
            "site bind-domain",
            "site promote",
            "site serve",
            "webspace built new",
            "webspace built seal",
            "webspace built publish",
            "webspace built give-key",
            "webspace built take-back",
            "webspace built let-in",
            "webspace built add-key",
            "webspace built show",
            "webspace built end",
            "webspace built try",
            "webspace adapters",
            "webspace register-adapter",
            "webspace unregister-adapter",
            "webspace check-adapter",
            "webspace health",
            "webspace mount",
            "webspace unmount",
            "webspace index",
            "webspace refresh",
            "webspace list",
            "webspace resolve",
            "webspace head",
            "webspace cache-status",
            "webspace cache",
            "webspace sync-status",
            "webspace sync",
            "webspace fork",
            "room pending",
            "room approve",
            "room deny",
            "room open",
            "room reset",
            "node peer add",
            "node peer list",
            "node peer remove",
            "node room show",
            "node room pending",
            "node room approve",
            "node room deny",
            "node room open",
            "node status",
            "node update",
            "source add",
            "source list",
            "source show",
            "source switch-channel",
            "source verify",
            "service init",
            "service build",
            "service list",
            "service remove",
            "speed",
        ];

        /// Every command of the parser that a person can run, by its full
        /// name, with its flags.
        fn walk<'a>(
            command: &'a clap::Command,
            name: Vec<&'a str>,
            found: &mut Vec<(Vec<&'a str>, Vec<&'a str>)>,
        ) {
            if !command.has_subcommands() || !command.is_subcommand_required_set() {
                let flags = command.get_arguments().filter_map(|arg| arg.get_long());
                found.push((name.clone(), flags.collect()));
            }
            for next in command.get_subcommands() {
                walk(next, [&name[..], &[next.get_name()]].concat(), found);
            }
        }

        /// A new Home has a passphrase. So the command that the help and the two
        /// first guides name for opening Home is one that such a Home takes.
        #[test]
        fn the_command_that_opens_home_works_with_a_passphrase() {
            use super::super::{Cli, WithAPassphrase};
            let read = |file: &str| {
                let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
                std::fs::read_to_string(root.join(file)).unwrap()
            };
            let help = Cli::command().get_about().unwrap().to_string();
            for (text, before) in [
                (help, "Run `"),
                (read("README.md"), "To open Home again later, run\n`"),
                (
                    read("docs/GETTING_STARTED.md"),
                    "To open Home again after you close it,\nrun `",
                ),
            ] {
                assert!(!text.contains("later run `elastos` from"), "{text}");
                let (_, rest) = text.split_once(before).expect(before);
                let (command, _) = rest.split_once('`').unwrap();
                let cli = Cli::try_parse_from(command.split(' ')).unwrap();
                let command = cli.command.unwrap_or_else(|| panic!("{command}"));
                assert_eq!(
                    super::super::with_a_passphrase(&command),
                    WithAPassphrase::AsAlways
                );
            }
        }

        /// The full name of the command that a row runs.
        fn name_of<'a>(cli: &clap::Command, row: &[&'a str]) -> Vec<&'a str> {
            let mut command = cli;
            let known = row.iter().map_while(|word| {
                command = command.find_subcommand(word)?;
                Some(*word)
            });
            known.collect()
        }

        /// The parser has no command without a row or a place on the list, and
        /// a command that can start something has a row for each of its flags.
        /// The program's own table says the same about each row.
        #[test]
        fn every_command_has_its_rule() {
            use super::super::{Cli, Commands, WithAPassphrase};
            let cli = Cli::command();
            let (mut found, mut wrong) = (Vec::new(), Vec::new());
            walk(&cli, Vec::new(), &mut found);
            for (name, flags) in &found {
                let rows = COMMANDS.iter().filter(|row| name_of(&cli, row.1) == *name);
                let rows: Vec<_> = rows.collect();
                let line = name.join(" ");
                if STARTS_NOTHING.contains(&line.as_str()) != rows.is_empty() {
                    wrong.push(format!(
                        "`elastos {line}` needs a row or a place on the list"
                    ));
                }
                if rows.iter().all(|(expect, _)| *expect == AsAlways) {
                    continue;
                }
                for flag in flags.iter().map(|flag| format!("--{flag}")) {
                    if !rows.iter().any(|(_, row)| row.contains(&flag.as_str())) {
                        wrong.push(format!("`elastos {line} {flag}` has no row"));
                    }
                }
            }
            for line in STARTS_NOTHING {
                if !found.iter().any(|(name, _)| name.join(" ") == *line) {
                    wrong.push(format!("`elastos {line}` is no command"));
                }
            }
            assert!(wrong.is_empty(), "{wrong:#?}");
            for (expect, row) in COMMANDS {
                let line = std::iter::once(&"elastos").chain(row.iter());
                let cli = Cli::try_parse_from(line).unwrap_or_else(|e| panic!("{row:?} {e}"));
                let command = cli.command.unwrap_or(Commands::Home {
                    browser: false,
                    no_open: false,
                    status: false,
                    json: false,
                    cli_launch_token: false,
                });
                let rule = match expect {
                    Refused => WithAPassphrase::Refused,
                    RefusedOnceRead | WhileHomeIsOpen => WithAPassphrase::WhileHomeIsOpen,
                    AsAlways => WithAPassphrase::AsAlways,
                };
                assert_eq!(super::super::with_a_passphrase(&command), rule, "{row:?}");
            }
        }
    }

    #[test]
    fn capsule_build_cli_parses_and_preserves_legacy_capsule_launch() {
        use clap::{error::ErrorKind, CommandFactory, Parser};
        use std::path::{Path, PathBuf};

        let parsed = |args: &[&str]| super::Cli::try_parse_from(args);
        let help = parsed(&["elastos", "capsule", "build", "--help"])
            .err()
            .unwrap();
        assert_eq!(help.kind(), ErrorKind::DisplayHelp);
        let help = help.to_string();
        assert!(help.contains("dist/bundle"), "{help}");
        assert!(
            help.contains("--hermetic") && help.contains("--vendor"),
            "{help}"
        );
        assert!(!help.contains("--builder-image"), "{help}");
        for field in ["bundle_cid", "bundle_dir", "component_sha256"] {
            assert!(help.contains(field), "{help}");
        }
        let build = [
            "elastos",
            "capsule",
            "build",
            "capsules/hello",
            "--out",
            "out-bundle",
            "--json",
        ];
        assert!(parsed(&build).is_ok());

        // Check both settings before Clap infers subcommand_negates_reqs from
        // args_conflicts_with_subcommands when it builds the parser.
        let cli = super::Cli::command();
        let capsule = cli.find_subcommand("capsule").unwrap();
        assert!(capsule.is_args_conflicts_with_subcommands_set());
        assert!(capsule.is_subcommand_negates_reqs_set());

        for (args, dir, out, json) in [
            (&build[..], "capsules/hello", Some("out-bundle"), true),
            (&build[..3], ".", None, false),
        ] {
            let matches = cli.clone().try_get_matches_from(args).unwrap();
            let capsule = matches.subcommand_matches("capsule").unwrap();
            let build = capsule.subcommand_matches("build").unwrap();
            assert_eq!(build.get_one::<PathBuf>("dir").unwrap(), Path::new(dir));
            assert_eq!(
                build.get_one::<PathBuf>("out").map(PathBuf::as_path),
                out.map(Path::new)
            );
            assert_eq!(build.get_flag("json"), json);
        }

        let launch = ["elastos", "capsule", "chat", "--lifecycle", "interactive"];
        assert!(matches!(
            parsed(&launch).unwrap().command,
            Some(super::Commands::Capsule { lifecycle, .. }) if lifecycle == "interactive"
        ));
        let matches = cli.try_get_matches_from(launch).unwrap();
        let capsule = matches.subcommand_matches("capsule").unwrap();
        assert!(capsule.subcommand().is_none());
        assert_eq!(capsule.get_one::<String>("name").unwrap(), "chat");
        let error = parsed(&["elastos", "capsule", "chat", "--agent-id", "person:local:x"])
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::UnknownArgument);
        assert!(parsed(&["elastos", "capsule"]).is_err());
        assert!(parsed(&["elastos", "capsule", "chat", "build"]).is_err());
        assert!(parsed(&["elastos", "capsule", "install"]).is_err());
        for app in [
            ["install", "some-cid"],
            ["remove", "notes"],
            ["remove-service", "some-cid"],
        ] {
            let command = parsed(&["elastos", "capsule", app[0], app[1]])
                .unwrap()
                .command;
            let Some(super::Commands::Capsule { command, name, .. }) = command else {
                panic!("{app:?} is not a capsule command");
            };
            assert!(command.is_some() && name.is_none(), "{app:?}");
        }
        assert!(parsed(&["elastos", "capsule", "build", "--hermetic"]).is_ok());
    }

    #[tokio::test]
    async fn capsule_build_cli_routes_directory_and_options_to_builder() {
        // All four forms now reach the supplied manifest before starting Cargo.
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("capsule.json"),
            r#"{"schema":"elastos.capsule/v1","version":"0.1.0","name":"hello",
                "role":"app","type":"wasm","entrypoint":"hello.component.wasm"}"#,
        )
        .unwrap();
        for flags in [
            &[][..],
            &["--out", "bundle"],
            &["--json"],
            &["--out", "bundle", "--json"],
        ] {
            let args = ["elastos", "capsule", "build", dir.path().to_str().unwrap()];
            let cli =
                super::Cli::try_parse_from(args.into_iter().chain(flags.iter().copied())).unwrap();
            let error = super::run_cli(cli).await.unwrap_err();
            assert_eq!(
                error.to_string(),
                "manifest runtime_abi must be elastos.component/v1",
                "{flags:?}"
            );
        }
    }

    /// G2 (r2/r3): the `run` and `capsule` parsers take no principal
    /// argument. Both refuse `--agent-id` and `--principal-id` as unknown
    /// arguments, before any launch code runs. `run --component` does not
    /// exist at this head (a component launch is `run` on a component
    /// folder), so this row makes no claim about a `--component` subparser.
    ///
    /// The trailing-argument half shows the one place such a word is accepted:
    /// after `--`, `run` passes it to the capsule unchanged, and the host
    /// takes no principal from it.
    #[test]
    fn run_and_capsule_refuse_a_principal_argument() {
        use clap::Parser;
        let parsed = |args: &[&str]| super::Cli::try_parse_from(args);
        for refused in [
            &[
                "elastos",
                "run",
                "--agent-id",
                "person:local:x",
                "some/folder",
            ][..],
            &[
                "elastos",
                "run",
                "--principal-id",
                "person:local:x",
                "some/folder",
            ],
            &["elastos", "capsule", "chat", "--agent-id", "person:local:x"],
            &[
                "elastos",
                "capsule",
                "chat",
                "--principal-id",
                "person:local:x",
            ],
        ] {
            let error = parsed(refused)
                .err()
                .unwrap_or_else(|| panic!("{refused:?}"));
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::UnknownArgument,
                "{refused:?}: {error}"
            );
        }
        let cli = parsed(&["elastos", "run", "some/folder", "--", "--agent-id", "x"]).unwrap();
        match cli.command {
            Some(super::Commands::Run {
                path, capsule_args, ..
            }) => {
                assert_eq!(path, Some(std::path::PathBuf::from("some/folder")));
                assert_eq!(
                    capsule_args,
                    ["--agent-id".to_string(), "x".to_string()],
                    "after -- the word belongs to the capsule"
                );
            }
            _ => panic!("not a run"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_commands_that_stay_give_memory_back_at_rest() {
        use clap::Parser;
        for (args, stays) in [
            (&["elastos", "home", "--browser"][..], true),
            (&["elastos", "serve"], true),
            (&["elastos", "gateway"], true),
            (&["elastos", "__update-controller", "--receipt", "r"], true),
            (&["elastos", "home", "--status"], false),
            (&["elastos", "version"], false),
            (&["elastos"], false),
        ] {
            let cli = super::Cli::try_parse_from(args).unwrap();
            assert_eq!(super::stays(&cli), stays, "{args:?}");
        }
        let source = include_str!("main.rs");
        let run = source.split("\nasync fn run() ").nth(1).unwrap();
        let run = run.split("\n}\n").next().unwrap();
        assert!(run.contains("run_cli(resting(command_of_the_person())).await"));
        let resting = source.split("\nfn resting(cli: Cli) ").nth(1).unwrap();
        let resting = resting.split("\n}\n").next().unwrap();
        assert!(resting.contains("elastos_server::rest::watch();"));

        let rests = || {
            let tasks = std::fs::read_dir("/proc/self/task").unwrap().flatten();
            tasks
                .map(|task| std::fs::read_to_string(task.path().join("comm")))
                .any(|name| name.is_ok_and(|name| name == "rest\n"))
        };
        super::resting(super::Cli::try_parse_from(["elastos", "version"]).unwrap());
        assert!(!rests());
        super::resting(super::Cli::try_parse_from(["elastos", "serve"]).unwrap());
        // A thread takes its name once it runs.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !rests() {
            assert!(
                std::time::Instant::now() < end,
                "nothing watches for a rest"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// `main` sets the limit before anything else.
    #[cfg(unix)]
    #[test]
    fn the_program_starts_with_the_crash_file_limit() {
        let source = include_str!("main.rs");
        let start = source.split("\nfn main() ").nth(1).unwrap();
        let first = start
            .lines()
            .skip(1)
            .map(str::trim)
            .find(|line| !line.starts_with("//") && !line.starts_with("#["));
        assert_eq!(first, Some("refuse_crash_files()?;"));
    }

    /// The limit holds in this process and in what it starts, and nothing can
    /// raise it again.
    #[cfg(unix)]
    #[test]
    fn a_program_that_holds_keys_leaves_no_crash_file() {
        let limit = || {
            let mut limit = libc::rlimit {
                rlim_cur: 9,
                rlim_max: 9,
            };
            assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) }, 0);
            (limit.rlim_cur, limit.rlim_max)
        };
        match std::env::var("CRASH_FILE_FIXTURE").as_deref() {
            Ok("started") => return println!("inherited {:?}", limit()),
            Ok(_) => super::refuse_crash_files().unwrap(),
            Err(_) => {}
        }
        let (step, first) = match std::env::var_os("CRASH_FILE_FIXTURE") {
            Some(_) => ("started", false),
            None => ("starts", true),
        };
        let test = "tests::a_program_that_holds_keys_leaves_no_crash_file";
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("CRASH_FILE_FIXTURE", step)
            .output()
            .unwrap();
        let said = String::from_utf8(child.stdout).unwrap();
        assert!(child.status.success(), "{said}");
        if !first {
            return println!("{said}");
        }
        let allowed: &[_] = match cfg!(target_os = "linux") {
            true => &["inherited (1, 1)", "inherited (0, 0)"],
            false => &["inherited (0, 0)"],
        };
        assert!(allowed.iter().any(|line| said.contains(line)), "{said}");
    }

    #[cfg(unix)]
    #[test]
    fn nofile_soft_target_raises_to_capped_hard_limit() {
        use super::nofile_soft_target;
        assert_eq!(
            nofile_soft_target(256, libc::RLIM_INFINITY, 10240),
            Some(10240)
        );
        assert_eq!(nofile_soft_target(256, 4096, 10240), Some(4096));
        assert_eq!(nofile_soft_target(1024, 524288, 10240), Some(10240));
        assert_eq!(nofile_soft_target(10240, libc::RLIM_INFINITY, 10240), None);
        assert_eq!(nofile_soft_target(65536, 65536, 10240), None);
    }
    use clap::Parser;
    use sha2::Digest;
    use std::fs;

    #[tokio::test]
    async fn a_command_that_ignores_data_dir_refuses_it() {
        use clap::Parser;
        // It ignores ELASTOS_DATA_DIR just the same, so that is no way out.
        assert!(!super::NO_DATA_DIR_HERE.contains("ELASTOS_DATA_DIR"));
        for args in [
            &["elastos", "--data-dir", "/tmp/other"][..],
            &["elastos", "--data-dir", "/tmp/other", "home", "--status"],
            &["elastos", "config", "show", "--data-dir", "/tmp/other"],
            &["elastos", "version", "--data-dir", "/tmp/other"],
        ] {
            let error = super::run_cli(super::Cli::try_parse_from(args).unwrap()).await;
            assert_eq!(
                error.unwrap_err().to_string(),
                super::NO_DATA_DIR_HERE,
                "{args:?}"
            );
        }
        for args in [
            &["elastos", "--data-dir", "/tmp/other", "custody", "status"][..],
            &[
                "elastos",
                "recovery-kit",
                "enable-export",
                "--data-dir",
                "/tmp/other",
            ],
            &["elastos", "setup", "--data-dir", "/tmp/other"],
        ] {
            let cli = super::Cli::try_parse_from(args).unwrap();
            assert!(super::takes_a_data_dir(&cli.command.unwrap()), "{args:?}");
        }
    }

    /// A command with a `--data-dir` of its own sets the one of every command too,
    /// so the rule has to know it.
    #[test]
    fn each_command_that_asks_for_a_data_dir_takes_it() {
        use clap::{CommandFactory, Parser};
        fn ask(command: &clap::Command, path: &[String], found: &mut Vec<Vec<String>>) {
            for next in command.get_subcommands() {
                let path = [path, &[next.get_name().to_string()]].concat();
                if next.get_arguments().any(|arg| arg.get_id() == "data_dir") {
                    // Whatever else it must have.
                    let more = next.get_arguments().filter(|arg| arg.is_required_set());
                    let more = more.flat_map(|arg| {
                        let words = arg.get_long().map(|long| format!("--{long}"));
                        words.into_iter().chain(["1".to_string()])
                    });
                    found.push([&path[..], &more.collect::<Vec<_>>()].concat());
                }
                ask(next, &path, found);
            }
        }
        let mut found = Vec::new();
        ask(&super::Cli::command(), &[], &mut found);
        assert_eq!(found.len(), 9, "{found:?}");
        for words in found {
            let words = [vec!["elastos".to_string()], words].concat();
            let cli = super::Cli::try_parse_from(&words).unwrap_or_else(|why| panic!("{why}"));
            assert!(super::takes_a_data_dir(&cli.command.unwrap()), "{words:?}");
        }
    }

    #[test]
    fn custody_cmd_inherits_global_data_dir_and_cli_wins_over_environment() {
        for args in [
            vec![
                "elastos",
                "--data-dir",
                "/tmp/cli/elastos",
                "custody",
                "status",
                "--json",
            ],
            vec![
                "elastos",
                "custody",
                "status",
                "--json",
                "--data-dir",
                "/tmp/cli/elastos",
            ],
        ] {
            let cli = super::Cli::try_parse_from(args).unwrap();
            assert_eq!(
                super::command_data_dir(
                    cli.data_dir,
                    Some(std::ffi::OsString::from("/tmp/environment/elastos"))
                ),
                std::path::PathBuf::from("/tmp/cli/elastos")
            );
            assert!(matches!(
                cli.command,
                Some(super::Commands::Custody(
                    elastos_server::custody_cmd::CustodyCommand::Status { json: true }
                ))
            ));
        }

        assert_eq!(
            super::command_data_dir(
                None,
                Some(std::ffi::OsString::from("/tmp/environment/elastos"))
            ),
            std::path::PathBuf::from("/tmp/environment/elastos")
        );
    }

    /// The box of a helper takes no path that starts from the folder of a command.
    #[test]
    fn a_data_dir_named_from_the_folder_of_the_command_becomes_a_whole_path() {
        let whole = std::env::current_dir().unwrap().join("near/elastos");
        let near = "near/elastos";
        assert_eq!(super::command_data_dir(Some(near.into()), None), whole);
        assert_eq!(super::command_data_dir(None, Some(near.into())), whole);
    }

    #[test]
    fn update_cli_accepts_force_only_when_requested() {
        for command in ["update"] {
            for requested in [false, true] {
                let mut args = vec!["elastos", command];
                if requested {
                    args.push("--force");
                }
                let cli = super::Cli::try_parse_from(args).unwrap();
                let Some(super::Commands::Update { force, .. }) = cli.command else {
                    panic!("expected update command");
                };
                assert_eq!(force, requested);
            }
        }
        let error = super::Cli::try_parse_from([
            "elastos",
            "node",
            "update",
            "--peer",
            "did:key:fixture",
            "--apply",
            "--yes",
            "--force",
        ])
        .err()
        .expect("operator update accepted --force");
        assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
    }

    #[test]
    fn source_add_cli_keeps_omitted_channel_distinct_from_explicit_stable() {
        let args = [
            "elastos",
            "source",
            "add",
            "--name",
            "fixture",
            "--publisher",
            "did:key:z6MkvDqGT54cXesYGvABpF1UapVNwjCqRcafi4Px6Thv5T3Z",
        ];
        for (extra, expected) in [
            (Vec::new(), None),
            (vec!["--channel", "stable"], Some("stable")),
        ] {
            let mut input = args.to_vec();
            input.extend(extra);
            let cli = super::Cli::try_parse_from(input).unwrap();
            let Some(super::Commands::Source(super::sources::SourceCommand::Add {
                channel, ..
            })) = cli.command
            else {
                panic!("expected source add");
            };
            assert_eq!(channel.as_deref(), expected);
        }
    }

    /// The name of the source is optional: one word is the channel. The parser
    /// finds no fault in how any command declares its words.
    #[test]
    fn a_channel_change_takes_one_word_and_every_command_is_well_formed() {
        use clap::CommandFactory;
        super::Cli::command().debug_assert();
        for (more, named) in [(&[][..], None), (&["--name", "team"], Some("team"))] {
            let words = ["elastos", "source", "switch-channel", "canary"];
            let cli = super::Cli::try_parse_from([&words[..], more].concat()).unwrap();
            let Some(super::Commands::Source(super::sources::SourceCommand::SwitchChannel {
                name,
                channel,
            })) = cli.command
            else {
                panic!("expected a channel change");
            };
            assert_eq!((name.as_deref(), channel.as_str()), (named, "canary"));
        }
    }

    #[test]
    fn publish_release_cli_accepts_repeated_platform_inputs() {
        let args = [
            "elastos",
            "publish-release",
            "--version",
            "0.7.1",
            "--platform-input",
            "x86_64-linux=/prepared/amd64",
            "--platform-input",
            "aarch64-linux=/prepared/arm64",
            "--platform-input",
            "aarch64-darwin=/prepared/mac",
        ];
        let cli = super::Cli::try_parse_from(args).unwrap();
        let Some(super::Commands::PublishRelease {
            platform_inputs,
            profile,
            ..
        }) = cli.command
        else {
            panic!("expected publish-release command");
        };
        assert_eq!(profile, "home");
        assert_eq!(
            platform_inputs,
            [
                "x86_64-linux=/prepared/amd64",
                "aarch64-linux=/prepared/arm64",
                "aarch64-darwin=/prepared/mac",
            ]
        );
        for conflict in [
            vec!["--skip-build"],
            vec!["--skip-rootfs"],
            vec!["--cross", "aarch64"],
            vec!["--capsules", "home"],
        ] {
            let mut invalid = args.to_vec();
            invalid.extend(conflict);
            assert!(super::Cli::try_parse_from(invalid).is_err());
        }
    }

    #[test]
    fn publish_release_cli_accepts_mac_preview_and_refuses_invalid_options() {
        let args = [
            "elastos",
            "publish-release",
            "--version",
            "0.7.1",
            "--channel",
            "canary",
            "--preview-platform",
            "aarch64-darwin",
            "--platform-input",
            "aarch64-darwin=/prepared/mac",
            "--dry-run",
        ];
        let cli = super::Cli::try_parse_from(args).unwrap();
        let Some(super::Commands::PublishRelease {
            preview_platform,
            platform_inputs,
            channel,
            dry_run,
            ..
        }) = cli.command
        else {
            panic!("expected publish-release command");
        };
        assert_eq!(preview_platform.as_deref(), Some("aarch64-darwin"));
        assert_eq!(platform_inputs, ["aarch64-darwin=/prepared/mac"]);
        assert_eq!(channel, "canary");
        assert!(dry_run);
        for conflict in [
            vec!["--skip-build"],
            vec!["--skip-rootfs"],
            vec!["--cross", "aarch64"],
            vec!["--capsules", "home"],
        ] {
            let mut invalid = args.to_vec();
            invalid.extend(conflict);
            assert!(super::Cli::try_parse_from(invalid).is_err());
        }
        let mut unsupported = args;
        unsupported[7] = "aarch64-linux";
        assert!(super::Cli::try_parse_from(unsupported).is_err());
        assert!(super::Cli::try_parse_from([
            "elastos",
            "publish-release",
            "--version",
            "0.7.1",
            "--channel",
            "canary",
            "--preview-platform",
            "aarch64-darwin",
            "--dry-run",
        ])
        .is_err());
    }

    #[test]
    fn publish_release_cli_prepares_public_inputs_without_a_key_option() {
        let args = [
            "elastos",
            "publish-release",
            "--version",
            "1.2.3",
            "--channel",
            "canary",
            "--preview-platform",
            "aarch64-darwin",
            "--platform-input",
            "aarch64-darwin=/prepared/mac",
            "--prepare-only",
            "/prepared/unsigned",
            "--publisher-did",
            "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw",
        ];
        let cli = super::Cli::try_parse_from(args).unwrap();
        let Some(super::Commands::PublishRelease {
            prepare_only,
            publisher_did,
            ..
        }) = cli.command
        else {
            panic!("expected publish-release command");
        };
        assert_eq!(prepare_only.unwrap().to_str(), Some("/prepared/unsigned"));
        assert!(publisher_did.unwrap().starts_with("did:key:"));
        for conflict in [
            vec!["--key", "/custodian/unopened.pem"],
            vec!["--public-url"],
            vec!["--public-with-sudo"],
        ] {
            let mut invalid = args.to_vec();
            invalid.extend(conflict);
            assert!(super::Cli::try_parse_from(invalid).is_err());
        }
        assert!(super::Cli::try_parse_from(&args[..12]).is_err());
    }

    #[test]
    fn publish_release_cli_accepts_only_frozen_publication_options() {
        let args = [
            "elastos",
            "publish-release",
            "--version",
            "1.2.3",
            "--channel",
            "canary",
            "--signed-publication",
            "/approved/frozen",
            "--publisher-did",
            "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw",
        ];
        let cli = super::Cli::try_parse_from(args).unwrap();
        assert!(matches!(
            cli.command,
            Some(super::Commands::PublishRelease {
                signed_publication: Some(_),
                ..
            })
        ));
        assert!(super::Cli::try_parse_from(&args[..8]).is_err());
        for conflict in [
            vec!["--key", "/custodian/unopened.pem"],
            vec!["--prepare-only", "/unsigned"],
            vec!["--platform-input", "aarch64-darwin=/prepared/mac"],
            vec!["--skip-build"],
            vec!["--skip-rootfs"],
            vec!["--cross", "aarch64"],
            vec!["--capsules", "home"],
            vec!["--public-url"],
        ] {
            let mut invalid = args.to_vec();
            invalid.extend(conflict);
            assert!(super::Cli::try_parse_from(invalid).is_err());
        }
        let mut approved_rotation = args.to_vec();
        approved_rotation.push("--allow-signer-rotation");
        assert!(super::Cli::try_parse_from(approved_rotation).is_ok());
    }

    /// A sentence that sends a person to a command helps only when Home has it.
    #[test]
    fn every_command_that_a_sentence_names_exists() {
        use clap::CommandFactory;
        let cli = super::Cli::command();
        let mut folders = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let (mut named, mut missing) = (0, Vec::new());
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                if path.extension().is_none_or(|kind| kind != "rs") {
                    continue;
                }
                let source = std::fs::read_to_string(&path).unwrap();
                let lines = source.lines().enumerate();
                for (at, line) in lines.filter(|(_, line)| !line.trim_start().starts_with("//")) {
                    for after in line.split("`elastos ").skip(1) {
                        let word = |c: char| c.is_ascii_lowercase() || c == '-';
                        let name = after.split(|c| !word(c)).next().unwrap_or_default();
                        // An option such as `--version`, or a name that is filled in later.
                        if name.is_empty() || name.starts_with('-') {
                            continue;
                        }
                        named += 1;
                        if cli.find_subcommand(name).is_none() {
                            missing.push(format!("{}:{}: {name}", path.display(), at + 1));
                        }
                    }
                }
            }
        }
        assert!(named > 50, "only {named} sentences were read");
        assert!(missing.is_empty(), "{}", missing.join("\n"));
    }

    #[test]
    fn linux_browser_opt_in_is_an_explicit_setup_command() {
        let cli = super::Cli::try_parse_from(["elastos", "setup", "--browser"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(super::Commands::Setup { browser: true, .. })
        ));
        for option in [
            "--list",
            "--isolated",
            "--prerequisites-only",
            "--profile=home",
            "--with=browser",
            "--without=browser",
        ] {
            assert!(super::Cli::try_parse_from(["elastos", "setup", "--browser", option]).is_err());
        }
    }

    #[test]
    fn home_browser_cli_preserves_terminal_default_and_probe_options() {
        assert!(super::Cli::try_parse_from(["elastos"])
            .unwrap()
            .command
            .is_none());
        let terminal = super::Cli::try_parse_from(["elastos", "home"]).unwrap();
        assert!(matches!(
            terminal.command,
            Some(super::Commands::Home {
                browser: false,
                no_open: false,
                status: false,
                json: false,
                cli_launch_token: false
            })
        ));
        let browser = super::Cli::try_parse_from(["elastos", "home", "--browser"]).unwrap();
        assert!(matches!(
            browser.command,
            Some(super::Commands::Home { browser: true, .. })
        ));
        for probe in ["--status", "--json"] {
            assert!(super::Cli::try_parse_from(["elastos", "home", probe]).is_ok());
            assert!(super::Cli::try_parse_from(["elastos", "home", "--browser", probe]).is_err());
        }
        assert!(super::Cli::try_parse_from(["elastos", "home", "--cli-launch-token"]).is_ok());
        for conflict in ["--browser", "--status", "--json"] {
            assert!(super::Cli::try_parse_from([
                "elastos",
                "home",
                "--cli-launch-token",
                conflict,
            ])
            .is_err());
        }
    }

    #[test]
    fn home_browser_no_open_cli_contract() {
        for args in [
            vec!["elastos", "home", "--browser", "--no-open"],
            vec!["elastos", "home", "--no-open", "--browser"],
        ] {
            let result = super::Cli::try_parse_from(&args);
            assert!(
                result.is_ok(),
                "{args:?}: {:?}",
                result.err().map(|error| error.to_string())
            );
        }
        for args in [
            vec!["elastos", "home", "--no-open"],
            vec!["elastos", "home", "--browser", "--no-opne"],
            vec!["elastos", "home", "--browser", "--no-open=true"],
            vec!["elastos", "home", "--browser", "--no-open", "--status"],
            vec!["elastos", "home", "--browser", "--no-open", "--json"],
            vec!["elastos", "setup", "--browser", "--no-open"],
            vec!["elastos", "gateway", "--no-open"],
            vec!["elastos", "serve", "--no-open"],
        ] {
            assert!(super::Cli::try_parse_from(&args).is_err(), "{args:?}");
        }
        let help = super::Cli::try_parse_from(["elastos", "home", "--help"])
            .err()
            .expect("help exits through Clap")
            .to_string();
        assert!(help.contains("--no-open"), "{help}");
    }

    /// A person who needs help learns where to ask, and what never to send.
    #[test]
    fn the_command_help_says_where_to_ask() {
        let help = super::Cli::try_parse_from(["elastos", "--help"])
            .err()
            .expect("help exits through Clap")
            .to_string();
        // Clap may break the lines.
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        for said in [
            "Help: ask at https://github.com/elastos/elastos-runtime/issues.",
            "Everybody can read what you write there.",
            "Nobody from ElastOS ever asks for your Recovery Kit, its password, your passphrase or a Wallet key.",
        ] {
            assert!(help.contains(said), "{said}: {help}");
        }
    }

    #[test]
    fn home_browser_no_open_capability_probe_exits_with_help() {
        let result =
            super::Cli::try_parse_from(["elastos", "home", "--browser", "--no-open", "--help"])
                .err()
                .expect("capability probe must exit through Clap before startup");
        assert_eq!(result.kind(), clap::error::ErrorKind::DisplayHelp);
        assert_eq!(result.exit_code(), 0);
        let unsupported =
            super::Cli::try_parse_from(["elastos", "home", "--browser", "--no-opne", "--help"])
                .err()
                .expect("unknown option must fail before help");
        assert_eq!(unsupported.kind(), clap::error::ErrorKind::UnknownArgument);
        assert_eq!(unsupported.exit_code(), 2);
    }

    #[test]
    fn home_browser_restart_marker_has_one_production_reader() {
        // Structural guard: production may name this marker only at its setter
        // and ready-callback reader. It catches another reader before startup,
        // including one that would incorrectly bypass the port check.
        fn visit(path: &std::path::Path, marker: &str, sites: &mut Vec<String>) {
            for entry in std::fs::read_dir(path).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    if path.file_name().unwrap() != "tests" {
                        visit(&path, marker, sites);
                    }
                } else if path.extension().is_some_and(|ext| ext == "rs")
                    && path.file_name().unwrap() != "tests.rs"
                {
                    let source = std::fs::read_to_string(&path).unwrap();
                    let production = source.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
                    for _ in production.match_indices(marker) {
                        sites.push(path.file_name().unwrap().to_string_lossy().into_owned());
                    }
                }
            }
        }
        let marker = format!("\"{}{}\"", "ELASTOS_UPDATE_", "RESTART");
        let mut sites = Vec::new();
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        for entry in std::fs::read_dir(crates).unwrap() {
            let source = entry.unwrap().path().join("src");
            if source.is_dir() {
                visit(&source, &marker, &mut sites);
            }
        }
        sites.sort();
        assert_eq!(sites, ["gateway_entry.rs", "update_controller.rs"]);
    }

    #[cfg(unix)]
    #[test]
    fn serve_has_time_for_teardown_after_http_drain() {
        let grace = super::process_group_grace(&["serve".into()]);
        assert!(grace > std::time::Duration::from_secs(2));
        assert_eq!(grace, super::process_group_grace(&["gateway".into()]));
        assert_eq!(
            super::process_group_grace(&["run".into()]),
            std::time::Duration::from_secs(2)
        );
    }

    #[cfg(unix)]
    #[test]
    fn home_browser_process_group_keeps_the_terminal_frontdoor_policy() {
        use std::io::IsTerminal;

        let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
        for args in [
            Vec::new(),
            vec!["home"],
            vec!["home", "--browser"],
            vec!["home", "--browser", "--no-open"],
        ] {
            let args = args.into_iter().map(str::to_string).collect::<Vec<_>>();
            assert_eq!(super::should_isolate_process_group(&args), !interactive);
        }
        assert!(super::should_isolate_process_group(&["serve".to_string()]));
        for word in ["start", "door", "keep"] {
            let household = ["household".to_string(), word.to_string()];
            assert!(!super::should_isolate_process_group(&household));
        }
        // The preview stays in the terminal's group; the other capsule commands do not.
        let capsule = |word: &str| ["capsule", word].map(str::to_string);
        assert!(!super::should_isolate_process_group(&capsule("dev")));
        assert!(super::should_isolate_process_group(&capsule("build")));
        // Installer setup has stdin from /dev/null; a watched terminal still
        // keeps it in the foreground group so Ctrl+C stops it.
        assert_eq!(
            super::should_isolate_process_group(&["setup".to_string()]),
            !std::io::stdout().is_terminal()
        );
    }

    #[test]
    fn verify_component_binary_with_data_dir_rejects_dev_path() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("dev-site-provider");
        fs::write(&path, b"dev-site-provider").unwrap();

        let err = verify_component_binary_with_data_dir(tmp.path(), "site-provider", &path)
            .unwrap_err()
            .to_string();
        assert!(err.contains("must resolve from an installed runtime path"));
    }

    #[test]
    fn verify_component_binary_with_data_dir_verifies_installed_agent_binary() {
        let data_dir = tempfile::tempdir().unwrap();
        let platform = elastos_server::setup::detect_platform();
        let bin_dir = data_dir.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();

        let install_path = bin_dir.join("agent");
        let bytes = b"agent-binary";
        fs::write(&install_path, bytes).unwrap();

        let checksum = format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)));
        let manifest = serde_json::json!({
            "schema": "elastos.components/v1",
            "version": "0.1.0",
            "capsules": {},
            "external": {
                "agent": {
                    "install_path": "bin/agent",
                    "platforms": {
                        platform: {
                            "checksum": checksum,
                            "url": "https://example.invalid/agent"
                        }
                    }
                }
            },
            "profiles": {}
        });
        fs::write(
            data_dir.path().join("components.json"),
            manifest.to_string(),
        )
        .unwrap();

        verify_component_binary_with_data_dir(data_dir.path(), "agent", &install_path).unwrap();
    }

    #[test]
    fn room_cli_rejects_removed_authority_bearing_membership_subcommands() {
        for argv in [
            ["elastos", "room", "seed"],
            ["elastos", "room", "invite"],
            ["elastos", "room", "invite-export"],
            ["elastos", "room", "invite-import"],
            ["elastos", "room", "accept"],
            ["elastos", "room", "accept-export"],
            ["elastos", "room", "accept-import"],
        ] {
            assert!(super::Cli::try_parse_from(argv).is_err(), "{argv:?}");
        }
    }

    #[cfg(unix)]
    pub(crate) fn sign_folder(
        store: &std::path::Path,
        folder: &std::path::Path,
        key: &ed25519_dalek::SigningKey,
    ) -> elastos_bundle_identity::LabCid {
        use ed25519_dalek::Signer;
        use elastos_server::bundle_admission::*;
        let cid = elastos_bundle_identity::checked_bundle_within(folder, BUNDLE_WALK_BUDGET)
            .unwrap()
            .cid();
        let digest = elastos_server::crypto::domain_separated_digest(
            BUNDLE_SIGNATURE_DOMAIN,
            cid.to_string().as_bytes(),
        );
        let file = bundle_signature_path(store, &cid);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            file,
            serde_json::to_vec(&serde_json::json!({
                "schema": BUNDLE_SIGNATURE_SCHEMA,
                "cid": cid.to_string(),
                "signer_did": elastos_server::crypto::encode_did_key(&key.verifying_key()).unwrap(),
                "signature": hex::encode(key.sign(&digest).to_bytes())
            }))
            .unwrap(),
        )
        .unwrap();
        cid
    }

    #[tokio::test]
    async fn serve_web_capsule_without_private_coords_serves_content_without_attach() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("viewer")).unwrap();
        fs::write(dir.path().join("viewer/test.txt"), "preview").unwrap();
        let config = preview_config(&dir, None).await;
        // Exercise the Windows path on Unix hosts as well.
        #[cfg(unix)]
        let supported = false;
        #[cfg(not(unix))]
        let supported = super::PREVIEW_INBOX_SUPPORTED;
        super::serve_web_capsule_with(config, dir.path(), supported, async |config| {
            assert!(!dir.path().join("preview-coords.json").exists());
            assert!(config.attach_secret.is_none());
            let app = super::api::server::build_router(config)?;
            let response = app
                .clone()
                .oneshot(Request::get("/test.txt").body(Body::empty())?)
                .await?;
            assert_eq!(response.status(), 200);
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 32).await?,
                "preview"
            );
            let response = app
                .oneshot(Request::post("/api/auth/attach").body(Body::empty())?)
                .await?;
            assert!(matches!(response.status().as_u16(), 404 | 405));
            Ok(())
        })
        .await
        .unwrap()
        .await
        .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_web_capsule_publishes_coords_for_the_serving_router() {
        use axum::{body::Body, http::Request};
        use serde_json::{json, Value};
        use tower::ServiceExt;
        async fn post_inbox(
            client: &reqwest::Client,
            url: &str,
            token: Option<&str>,
            body: Value,
        ) -> anyhow::Result<Value> {
            let mut request = client.post(url).json(&body);
            if let Some(token) = token {
                request = request.bearer_auth(token);
            }
            let response = request.send().await?;
            assert_eq!(response.status(), 200, "{url}");
            Ok(response.json().await?)
        }

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let config = preview_config(&dir, None).await;
        super::serve_web_capsule_with(
            config,
            home,
            super::PREVIEW_INBOX_SUPPORTED,
            async |config| {
                assert!(config.attach_secret.is_none());
                let coords = super::runtime_control::preview_coords(home).unwrap();
                let inbox: std::net::SocketAddr = coords
                    .api_url
                    .trim_start_matches("http://")
                    .parse()
                    .expect("inbox url is a socket");
                assert!(inbox.ip().is_loopback());
                assert_ne!(inbox.port(), 0);
                assert_ne!(coords.api_url, format!("http://{}", config.addr));
                let secret = coords.attach_secret.clone();
                let session = config
                    .session_registry
                    .create_session(super::session::SessionType::Capsule, None)
                    .await;
                let app = super::api::server::build_router(config)?;
                let refused = app
                    .oneshot(
                        Request::post("/api/auth/attach")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                json!({"secret": secret.clone(), "scope": "shell"}).to_string(),
                            ))?,
                    )
                    .await?;
                assert!(matches!(refused.status().as_u16(), 404 | 405));
                let client = reqwest::Client::new();
                let shell = post_inbox(
                    &client,
                    &format!("{}/api/auth/attach", coords.api_url),
                    None,
                    json!({"secret": secret.clone(), "scope": "shell"}),
                )
                .await?;
                let token = shell["token"].as_str().unwrap();
                for decision in ["deny", "grant"] {
                    let request = post_inbox(
                        &client,
                        &format!("{}/api/capability/request", coords.api_url),
                        Some(&session.token),
                        json!({"resource":"elastos://peer/*","action":"execute"}),
                    )
                    .await?;
                    assert_eq!(request["status"], "pending");
                    assert!(request.get("token").is_none());
                    let answer = post_inbox(
                        &client,
                        &format!("{}/api/capability/{decision}", coords.api_url),
                        Some(token),
                        json!({"request_id":request["request_id"]}),
                    )
                    .await?;
                    assert_eq!(answer["success"], true);
                    assert_eq!(answer["token"].is_string(), decision == "grant");
                }
                Ok(())
            },
        )
        .await
        .unwrap()
        .await
        .unwrap();
        assert!(!home.join("preview-coords.json").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_web_capsule_reports_private_coordinate_write_errors_before_serving() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("preview-coords.json")).unwrap();
        let result = super::serve_web_capsule_with(
            preview_config(&dir, None).await,
            dir.path(),
            super::PREVIEW_INBOX_SUPPORTED,
            super::api::server::start_server_with_sessions,
        )
        .await;
        assert!(result.is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_web_capsule_without_shell_requires_inbox_approval() {
        use super::{api::gateway::preview_inbox, runtime_control};
        // Private coords must not mint the requesting client for this journey.
        let this = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));
        let start = this
            .find("async fn serve_web_capsule_without_shell_requires_inbox_approval")
            .expect("preview approval test");
        let body = &this[start..];
        let end = body
            .find("\n    async fn serve_web_capsule_with_starts_when_bound_to_an_explicit_lan_address")
            .or_else(|| body.find("\n    async fn preview_config"))
            .unwrap_or(body.len());
        let body = &body[..end];
        let banned = ["attach", "_to_", "runtime"].concat();
        assert!(
            !body.contains(&banned),
            "preview approval must use the Capsule session, not private-coord attach"
        );
        assert!(
            body.contains("SessionType::Capsule") && body.contains("preview_inbox"),
            "preview approval must keep the Capsule request and Inbox path"
        );
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        assert!(!home.join("bin/shell").exists());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = preview_config(&dir, None).await;
        let pending = config.pending_store.clone();
        let sessions = config.session_registry.clone();
        // Same Capsule session the preview creates for the served app; do not
        // mint a synthetic client through private Runtime coordinates.
        let app_session = sessions
            .create_session(super::session::SessionType::Capsule, None)
            .await;
        sessions
            .get_session_mut(&app_session.token, |session| {
                session.owner = Some("preview-app".into());
            })
            .await;
        let capsule_token = app_session.token.clone();
        config.addr = listener.local_addr().unwrap().to_string();
        config.listener = Some(listener);
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        config.ready_tx = Some(ready_tx);
        let server = tokio::spawn(
            super::serve_web_capsule_with(
                config,
                home,
                super::PREVIEW_INBOX_SUPPORTED,
                super::api::server::start_server_with_sessions,
            )
            .await
            .unwrap(),
        );
        ready_rx.await.unwrap();
        let coords = runtime_control::preview_coords(home).unwrap();
        let before_inbox = sessions.session_count().await;
        let client = reqwest::Client::new();
        use super::chat_cmd::request_attached_capability as ask;
        let url = &coords.api_url;
        let request = ask(&client, url, &capsule_token, "elastos://peer/*", "execute");
        let decide = async {
            let row = loop {
                if let Some(row) = pending.list_pending().await.pop() {
                    break row;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            };
            preview_inbox(home, None, None).await.unwrap();
            assert_eq!(pending.pending_count().await, 1);
            let id = Some(row.id.to_string());
            preview_inbox(home, id, None).await.unwrap();
        };
        let check = async { tokio::join!(request, decide).0.unwrap() };
        use tokio::time::{timeout, Duration};
        let grant = timeout(Duration::from_secs(5), check).await.unwrap();
        assert!(!grant.is_empty());
        let denied = ask(&client, url, &capsule_token, "elastos://peer/*", "execute");
        let refuse = async {
            let row = loop {
                if let Some(row) = pending.list_pending().await.pop() {
                    break row;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            preview_inbox(home, None, Some(row.id.to_string()))
                .await
                .unwrap();
        };
        let denied = timeout(Duration::from_secs(5), async {
            tokio::join!(denied, refuse).0
        })
        .await
        .unwrap();
        let message = denied.unwrap_err().to_string();
        assert!(message.to_ascii_lowercase().contains("denied"), "{message}");
        assert_eq!(
            sessions.session_count().await,
            before_inbox,
            "preview inbox releases its shell session"
        );
        server.abort();
        let _ = server.await;
        assert!(!home.join("preview-coords.json").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_web_capsule_with_starts_when_bound_to_an_explicit_lan_address() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut config = preview_config(&dir, None).await;
        // Explicit LAN bind must not stop preview startup. Inbox is a real
        // loopback socket, and the content config does not carry the secret.
        config.addr = "192.168.200.50:9".into();
        super::serve_web_capsule_with(
            config,
            home,
            super::PREVIEW_INBOX_SUPPORTED,
            async |config| {
                assert!(config.attach_secret.is_none());
                let coords = super::runtime_control::preview_coords(home).unwrap();
                let inbox: std::net::SocketAddr = coords
                    .api_url
                    .trim_start_matches("http://")
                    .parse()
                    .unwrap();
                assert!(inbox.ip().is_loopback());
                assert_ne!(inbox.port(), 0);
                assert_ne!(inbox.port(), 9);
                Ok(())
            },
        )
        .await
        .unwrap()
        .await
        .unwrap();
        assert!(!home.join("preview-coords.json").exists());
    }

    /// Content may bind a real LAN address. Inbox attaches on a different
    /// loopback socket this process holds, and the content port on loopback
    /// must not receive the attach secret.
    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_lan_preview_inbox_uses_its_own_loopback_listener() {
        use super::chat_cmd::request_attached_capability as ask;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        // A number that is free at one address may be taken at another. The two
        // sockets are chosen together, and held from here on.
        let bound = (0..100).find_map(|_| {
            let (content, addr) = match bound_explicit_lan_listener() {
                Ok(bound) => bound,
                Err(err) => return Some(Err(err)),
            };
            let decoy = std::net::TcpListener::bind(("127.0.0.1", addr.port())).ok()?;
            Some(Ok((content, addr, decoy)))
        });
        let bound = bound.expect("the content port is free on loopback");
        let (content_listener, content_addr, decoy_listener) = match bound {
            Ok(bound) => bound,
            Err(err) if lan_bind_error_skips(&err) => {
                eprintln!("explicit LAN preview skipped: {err}");
                return;
            }
            Err(err) => {
                panic!("bind a real non-loopback address for the content listener: {err}")
            }
        };
        assert!(!content_addr.ip().is_loopback());
        assert!(!content_addr.ip().is_unspecified());
        assert_ne!(content_addr.port(), 0);
        decoy_listener.set_nonblocking(true).unwrap();
        let decoy_listener = tokio::net::TcpListener::from_std(decoy_listener).unwrap();
        let decoy_hits = Arc::new(AtomicUsize::new(0));
        let record_hits = Arc::clone(&decoy_hits);
        let decoy = tokio::spawn(async move {
            let app = axum::Router::new().fallback(move || {
                let record_hits = Arc::clone(&record_hits);
                async move {
                    record_hits.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::NOT_FOUND
                }
            });
            axum::serve(decoy_listener, app).await.unwrap();
        });

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut config = preview_config(&dir, None).await;
        let pending = config.pending_store.clone();
        let sessions = config.session_registry.clone();
        let app_session = sessions
            .create_session(super::session::SessionType::Capsule, None)
            .await;
        let capsule_token = app_session.token.clone();
        config.addr = content_addr.to_string();
        config.listener = Some(content_listener);
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        config.ready_tx = Some(ready_tx);
        let server = tokio::spawn(
            super::serve_web_capsule_with(
                config,
                home,
                super::PREVIEW_INBOX_SUPPORTED,
                super::api::server::start_server_with_sessions,
            )
            .await
            .unwrap(),
        );
        ready_rx
            .await
            .expect("content listener did not become ready");
        let coords = super::runtime_control::preview_coords(home).unwrap();
        let inbox: std::net::SocketAddr = coords
            .api_url
            .trim_start_matches("http://")
            .parse()
            .expect("inbox url is a socket");
        assert!(inbox.ip().is_loopback(), "{}", coords.api_url);
        assert_ne!(inbox.port(), 0);
        assert_ne!(inbox.port(), content_addr.port());
        let client = reqwest::Client::new();
        let content_url = format!("http://{content_addr}");
        let attach = client
            .post(format!("{content_url}/api/auth/attach"))
            .json(&serde_json::json!({
                "secret": coords.attach_secret,
                "scope": "shell"
            }))
            .send()
            .await
            .expect("content listener accepts a connection");
        let attach_status = attach.status().as_u16();
        let request = ask(
            &client,
            &content_url,
            &capsule_token,
            "elastos://peer/*",
            "execute",
        );
        let decide = async {
            let row = loop {
                if let Some(row) = pending.list_pending().await.pop() {
                    break row;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            };
            super::api::gateway::preview_inbox(home, None, None)
                .await
                .unwrap();
            assert_eq!(pending.pending_count().await, 1);
            super::api::gateway::preview_inbox(home, Some(row.id.to_string()), None)
                .await
                .unwrap();
        };
        let grant = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(request, decide).0
        })
        .await;
        let hits = decoy_hits.load(Ordering::SeqCst);
        decoy.abort();
        server.abort();
        let _ = server.await;
        assert_eq!(
            hits, 0,
            "preview inbox contacted loopback on the content port"
        );
        assert!(
            matches!(attach_status, 404 | 405),
            "content listener mounted attach and returned {attach_status}"
        );
        let grant = grant.expect("preview inbox timed out").expect("grant");
        assert!(!grant.is_empty());
        assert!(!home.join("preview-coords.json").exists());
    }

    /// Inbox accepts connections before the helper returns, so a review
    /// during tunnel startup reaches a live listener.
    #[cfg(unix)]
    #[tokio::test]
    async fn preview_inbox_answers_before_content_serve_is_polled() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let config = preview_config(&dir, None).await;
        let pending = super::serve_web_capsule_with(config, home, true, async |_config| Ok(()))
            .await
            .unwrap();
        let coords = super::runtime_control::preview_coords(home).unwrap();
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let response = client
            .get(format!("{}/api/health", coords.api_url))
            .send()
            .await;
        let answered = response.as_ref().is_ok_and(|res| res.status().is_success());
        drop(pending);
        assert!(
            answered,
            "inbox must answer before content serve is polled: {response:?}"
        );
        assert!(!home.join("preview-coords.json").exists());
    }

    #[cfg(unix)]
    fn lan_bind_error_skips(err: &std::io::Error) -> bool {
        matches!(
            err.kind(),
            std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::NetworkUnreachable
        )
    }

    #[cfg(unix)]
    #[test]
    fn unreachable_lan_probe_skips_and_other_bind_errors_do_not() {
        let unreachable = std::io::Error::new(
            std::io::ErrorKind::NetworkUnreachable,
            "network unreachable",
        );
        let missing = std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            "no explicit LAN address",
        );
        let refused = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused");
        assert!(lan_bind_error_skips(&unreachable));
        assert!(lan_bind_error_skips(&missing));
        assert!(!lan_bind_error_skips(&refused));
    }

    #[cfg(unix)]
    fn bound_explicit_lan_listener(
    ) -> std::io::Result<(tokio::net::TcpListener, std::net::SocketAddr)> {
        let probe = std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, 0))?;
        // Selecting a local address does not send a datagram.
        probe.connect("192.0.2.1:9")?;
        let ip = probe.local_addr()?.ip();
        if ip.is_loopback() || ip.is_unspecified() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                "no explicit LAN address",
            ));
        }
        let listener = std::net::TcpListener::bind(std::net::SocketAddr::new(ip, 0))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        if addr.ip().is_loopback() || addr.ip().is_unspecified() || addr.port() == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                "LAN bind was not an explicit address",
            ));
        }
        Ok((tokio::net::TcpListener::from_std(listener)?, addr))
    }

    async fn preview_config(
        snapshot: &tempfile::TempDir,
        data_dir: Option<std::path::PathBuf>,
    ) -> super::api::server::ServerConfig {
        use elastos_runtime::{
            capability::{CapabilityManager, CapabilityStore, PendingRequestStore},
            primitives::{audit::AuditLog, metrics::MetricsManager},
            session::SessionRegistry,
        };
        use std::sync::Arc;

        let audit = Arc::new(AuditLog::new());
        let store = Arc::new(CapabilityStore::new());
        let storage =
            elastos_storage::providers::LocalFSProvider::new(snapshot.path().join("storage"))
                .await
                .unwrap();
        let runtime =
            super::Runtime::with_providers_and_component(Arc::new(storage), Vec::new(), None);
        let pending = Arc::new(PendingRequestStore::new(audit.clone()));
        let sessions = Arc::new(SessionRegistry::new(Arc::clone(&audit)));
        super::api::server::ServerConfig {
            runtime: Arc::new(runtime),
            session_registry: sessions,
            capability_manager: Arc::new(CapabilityManager::new(
                Arc::clone(&store),
                Arc::clone(&audit),
                Arc::new(MetricsManager::new()),
            )),
            capability_store: store,
            pending_store: pending,
            capsule_dir: Some(snapshot.path().join("viewer")),
            data_dir,
            addr: "127.0.0.1:8765".into(),
            namespace_store: None,
            provider_registry: None,
            audit_log: None,
            identity_state: None,
            docs_dir: None,
            local_apps_dir: None,
            tls_config: None,
            supervisor: None,
            ready_tx: None,
            attach_secret: None,
            host_helpers: Vec::new(),
            agents_only: false,
            listener: None,
        }
    }

    #[cfg(unix)]
    pub(crate) async fn assert_preview_response(
        preview: &super::AdmittedWebFolders,
        path: &str,
        expected: &str,
    ) {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt as _;
        let snapshot = preview.snapshot().unwrap();
        let data = preview
            .data_dir
            .as_ref()
            .map(|_| snapshot.path().join("data"));
        let app = super::api::server::build_router(preview_config(&snapshot, data).await).unwrap();
        let response = app
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK, "{path}");
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(
            text.contains(expected),
            "{path} did not serve the expected content"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn init_content_previews_with_a_signed_name_based_viewer() {
        use crate::home_cmd::{tests::HOME_CMD_ENV_LOCK, ScopedEnvVar};
        use elastos_server::{init::init_content_capsule_in, publisher_key, stage_cmd};

        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        let _home = ScopedEnvVar::set("HOME", home.clone());
        let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", home.join(".local/share"));
        let store = super::default_data_dir();
        let key = publisher_key::open_publisher_key(&store).unwrap();
        fs::write(
            store.join("config.toml"),
            format!(
                "trusted_keys = [\"{}\"]\n",
                hex::encode(key.signing_key().verifying_key().as_bytes())
            ),
        )
        .unwrap();

        init_content_capsule_in(fixture.path(), "my-docs").unwrap();
        let capsule = fixture.path().join("my-docs");
        let viewer = store.join("capsules/documents");
        fs::create_dir_all(&viewer).unwrap();
        fs::write(
            viewer.join("capsule.json"),
            include_bytes!("../../../../capsules/documents/capsule.json"),
        )
        .unwrap();
        let program = include_str!("../../../tests/fixtures/components/v2-resident.wat");
        let program = wat::parse_str(program).unwrap();
        fs::write(viewer.join("documents.component.wasm"), program).unwrap();

        let runtime = super::create_folder_runtime(store.join("storage"))
            .await
            .unwrap();
        let sign_and_stage = |folder: std::path::PathBuf| {
            let runtime = &runtime;
            let store = &store;
            async move {
                let signed = publisher_key::sign_bundle(store, &folder, None).unwrap();
                stage_cmd::stage_bundle(runtime, store, &folder, &signed.signature_file)
                    .await
                    .unwrap();
            }
        };
        sign_and_stage(capsule.clone()).await;
        let error = super::admitted_web_folders(&runtime, &capsule, None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("bundle_unsigned"), "{error}");
        assert!(
            error
                .to_string()
                .contains("sign and stage the source viewer"),
            "{error}"
        );

        sign_and_stage(viewer.clone()).await;
        let preview = super::admitted_web_folders(&runtime, &capsule, None)
            .await
            .unwrap();
        assert_eq!(preview.serve_dir, viewer);
        assert_eq!(preview.data_dir.as_deref(), Some(capsule.as_path()));
        assert_eq!(
            super::web_preview_url(
                "http://127.0.0.1:8765",
                preview.viewer_entrypoint.as_deref(),
                &preview.manifest.entrypoint
            )
            .unwrap(),
            "http://127.0.0.1:8765/index.html?capsule_entry=README.md"
        );
        assert_preview_response(
            &preview,
            "/index.html?capsule_entry=README.md",
            "<h1>my-docs</h1>",
        )
        .await;
        assert_preview_response(&preview, "/capsule-data/README.md", "# my-docs").await;
        assert!(
            fs::read_to_string(capsule.join(&preview.manifest.entrypoint))
                .unwrap()
                .starts_with("# my-docs")
        );
        let mut manifest = serde_json::to_value(&preview.manifest).unwrap();
        manifest["entrypoint"] = "chapter one/README.md".into();
        fs::create_dir(capsule.join("chapter one")).unwrap();
        fs::write(capsule.join("chapter one/README.md"), "# My docs\n\nHello.").unwrap();
        fs::write(capsule.join("capsule.json"), manifest.to_string()).unwrap();
        sign_and_stage(capsule.clone()).await;
        let mut nested = super::admitted_web_folders(&runtime, &capsule, None)
            .await
            .unwrap();
        assert_preview_response(&nested, "/", "<h1>My docs</h1>").await;
        assert_preview_response(
            &nested,
            "/capsule-data/chapter%20one/README.md",
            "# My docs\n\nHello.",
        )
        .await;
        let snapshot = nested.snapshot().unwrap();
        assert!(!snapshot
            .path()
            .join("viewer/documents.component.wasm")
            .exists());
        nested.manifest.entrypoint = "../private.md".into();
        let refusal = nested.snapshot().unwrap_err();
        assert!(
            refusal
                .to_string()
                .contains("Invalid capsule document path"),
            "{refusal}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn web_folders_require_signatures_and_close_requirements_before_serving() {
        let directory = tempfile::tempdir().unwrap();
        let store = directory.path();
        let storage = elastos_storage::providers::LocalFSProvider::new(store.join("storage"))
            .await
            .unwrap();
        let runtime = elastos_server::runtime::Runtime::with_providers_and_component(
            std::sync::Arc::new(storage),
            Vec::new(),
            None,
        );
        let key = ed25519_dalek::SigningKey::from_bytes(&[29; 32]);
        runtime
            .configure_capsule_admission(
                store,
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let capsule = store.join("content");
        fs::create_dir(&capsule).unwrap();
        let data = capsule.join("data.txt");
        let manifest_file = capsule.join("capsule.json");
        let base = serde_json::json!({
            "schema":"elastos.capsule/v1", "name":"fixture", "version":"0.1.0",
            "role":"content", "type":"data", "projections":["content"], "entrypoint":"data.txt"
        });
        let write_manifest = |value: &serde_json::Value| {
            fs::write(&manifest_file, serde_json::to_vec(value).unwrap()).unwrap();
        };
        async fn error(
            runtime: &super::Runtime,
            capsule: &std::path::Path,
            expected: Option<&elastos_bundle_identity::LabCid>,
        ) -> String {
            super::admitted_web_folders(runtime, capsule, expected)
                .await
                .unwrap_err()
                .to_string()
        }
        let refusal = error(&runtime, &capsule, None).await;
        assert!(refusal.contains("bundle_walk_no_manifest"), "{refusal}");
        fs::write(&data, b"a").unwrap();
        write_manifest(&base);
        let refusal = error(&runtime, &capsule, None).await;
        assert!(refusal.contains("bundle_unsigned"), "{refusal}");
        sign_folder(
            store,
            &capsule,
            &ed25519_dalek::SigningKey::from_bytes(&[9; 32]),
        );
        let refusal = error(&runtime, &capsule, None).await;
        assert!(
            refusal.contains("bundle_signature_not_accepted"),
            "{refusal}"
        );
        let cid = sign_folder(store, &capsule, &key);
        fs::write(&data, b"b").unwrap();
        let refusal = error(&runtime, &capsule, Some(&cid)).await;
        assert!(refusal.contains("bundle_cid_mismatch"), "{refusal}");
        fs::write(&data, b"a").unwrap();
        assert!(super::admitted_web_folders(&runtime, &capsule, Some(&cid))
            .await
            .is_ok());

        let mut requires = base.clone();
        requires["requires"] = serde_json::json!([{"name":"viewer","kind":"capsule"}]);
        write_manifest(&requires);
        sign_folder(store, &capsule, &key);
        let refusal = error(&runtime, &capsule, None).await;
        assert!(refusal.contains("bundle_requirement_unpinned"), "{refusal}");
        requires["requires"][0]["cid"] =
            serde_json::json!("bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy");
        write_manifest(&requires);
        sign_folder(store, &capsule, &key);
        let refusal = error(&runtime, &capsule, None).await;
        assert!(refusal.contains("bundle_missing"), "{refusal}");

        let mut with_viewer = base;
        with_viewer["viewer"] = serde_json::json!("viewer");
        let viewer = capsule.join("viewer");
        fs::create_dir(&viewer).unwrap();
        let viewer_manifest = serde_json::json!({
            "schema":"elastos.capsule/v1", "name":"viewer", "version":"0.1.0",
            "role":"viewer", "type":"web-projection", "execution":"web-projection",
            "runtime_abi":"elastos.runtime-projection/v1", "entrypoint":"index.html",
            "bus_contract":"elastos.runtime-projection/v1", "projections":["web"]
        });
        let viewer_file = viewer.join("capsule.json");
        let viewer_page = viewer.join("index.html");
        let write_viewer = |manifest: &serde_json::Value| {
            fs::write(&viewer_file, serde_json::to_vec(manifest).unwrap()).unwrap();
        };
        fs::write(&viewer_page, b"viewer").unwrap();
        write_manifest(&with_viewer);
        sign_folder(store, &capsule, &key);
        let refusal = error(&runtime, &capsule, None).await;
        assert!(refusal.contains("bundle_walk_no_manifest"), "{refusal}");

        write_viewer(&viewer_manifest);
        sign_folder(store, &capsule, &key);
        let refusal = error(&runtime, &capsule, None).await;
        assert!(refusal.contains("bundle_unsigned"), "{refusal}");

        sign_folder(
            store,
            &viewer,
            &ed25519_dalek::SigningKey::from_bytes(&[9; 32]),
        );
        let refusal = error(&runtime, &capsule, None).await;
        assert!(
            refusal.contains("bundle_signature_not_accepted"),
            "{refusal}"
        );

        sign_folder(store, &viewer, &key);
        fs::write(&viewer_page, b"vieweR").unwrap();
        sign_folder(store, &capsule, &key);
        let refusal = error(&runtime, &capsule, None).await;
        assert!(refusal.contains("bundle_unsigned"), "{refusal}");

        let mut loose_viewer = viewer_manifest.clone();
        loose_viewer["requires"] = serde_json::json!([{"name":"dep","kind":"capsule"}]);
        write_viewer(&loose_viewer);
        sign_folder(store, &viewer, &key);
        sign_folder(store, &capsule, &key);
        let refusal = error(&runtime, &capsule, None).await;
        assert!(refusal.contains("bundle_requirement_unpinned"), "{refusal}");

        write_viewer(&viewer_manifest);
        sign_folder(store, &viewer, &key);
        sign_folder(store, &capsule, &key);
        let folders = super::admitted_web_folders(&runtime, &capsule, None)
            .await
            .unwrap();
        assert_eq!(folders.serve_dir, viewer);
        assert_eq!(folders.data_dir.as_deref(), Some(capsule.as_path()));
        let snapshot = folders.snapshot().unwrap();
        fs::write(&viewer_page, b"changed after admission").unwrap();
        let error = folders.snapshot().unwrap_err();
        assert!(error.to_string().contains("bundle_cid_mismatch"), "{error}");
        assert_eq!(
            fs::read(snapshot.path().join("viewer/index.html")).unwrap(),
            b"vieweR",
        );

        fs::write(&viewer_page, b"vieweR").unwrap();
        fs::write(&data, b"changed data after admission").unwrap();
        let error = folders.snapshot().unwrap_err();
        assert!(error.to_string().contains("bundle_cid_mismatch"), "{error}");
    }
}

/// The DID helper's init JSON carries the signing seed and the storage key.
///
/// The function name is the test name, so `--exact` selects this test and no other.
#[cfg(test)]
#[test]
fn did_provider_config_omits_raw_device_key() {
    let device_key = [0x5a; 32];
    let temp = tempfile::TempDir::new().unwrap();
    let identity = temp.path().join("identity");
    std::fs::create_dir_all(&identity).unwrap();
    std::fs::write(identity.join("device.key"), device_key).unwrap();
    assert_eq!(
        std::fs::read(temp.path().join("identity/device.key")).unwrap(),
        device_key
    );
    let signing_seed = elastos_identity::derive_did_seed(&device_key);
    let storage_key = elastos_identity::derive_storage_key(&device_key);
    let (derived_key, _) = elastos_identity::derive_did(&device_key);
    assert_eq!(derived_key.to_bytes().as_slice(), signing_seed.as_slice());
    assert_ne!(signing_seed, device_key);
    assert_ne!(storage_key, device_key);
    assert_ne!(signing_seed, storage_key);
    let config = server_infra::did_provider_bridge_config(temp.path(), &device_key);
    assert_eq!(config.encryption_key, hex::encode(storage_key));
    assert_eq!(config.extra["signing_seed"], hex::encode(signing_seed));
    let init = serde_json::to_value(provider::bridge::ProviderRequest::Init { config }).unwrap();
    assert_eq!(init["op"], "init");
    let serialized = serde_json::to_string(&init).unwrap();
    assert!(serialized.contains(&hex::encode(signing_seed)));
    assert!(serialized.contains(&hex::encode(storage_key)));
    assert!(
        !serialized.contains(&hex::encode(device_key)),
        "init JSON contains the device private key: {serialized}"
    );
    let source = include_str!("server_infra.rs");
    let body = source
        .split_once("\nasync fn start_did_provider(")
        .unwrap()
        .1
        .split_once("\nasync fn start_did_provider_for_server(")
        .unwrap()
        .0;
    assert!(body.contains("did_provider_bridge_config("));
    assert!(!body.contains("device_key_hex"));
    assert!(!body.contains("encryption_key"));
}
