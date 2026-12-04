# Loader census claims

The executable-loader census records the authority at each load point. Its
acceptance rule is a named signed trust root and a hash checked at load, or
an explicit fixed OS-tool class. An open gap keeps its owner in the table.
The complete inventory and counts are in `loader_census_tests.rs` and
`loader_census_tests/trust_columns.rs`. The tests bind this correction matrix
to those tables and reject a planted stale claim for every corrected row.

Each ProviderBridge row below covers the provider executable only. The bridge
accepts a `CheckedExecutable`. On Linux and macOS, its `verify_at_spawn` checks SHA-256
against the pin obtained from the installed release signature, rather than trusting a
checksum in the data directory alone. Admission failure stays a refused
executable. P2-2 S6 owns pins for helper binaries, including cloudflared passed
as a sibling; these provider rows give those helpers no hash-check claim.

Each macOS caller owns the admission, storage and profile checks on its path.
`macos_launch` sets descriptors and starts the supplied command by path. This
is host-limited: macOS has no fd-exec. The os_entry rows record the
local operation, so their trust root is `none` and they claim no hash check at
load. The caller owns prior admission.

The following matrix records Linux and macOS behavior.

| Site | Call | Local checks and scope | Trust root | Verified when |
| --- | --- | --- | --- | --- |
| `gateway_cmd.rs::register_installed_ipfs_provider` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `main.rs::get_content_registry_with_local_ipfs_backend` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `main.rs::get_operator_ipfs_bridge` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `main.rs::get_tunnel_bridge` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `protected_content_runtime.rs::register_inactive_custody_provider` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `protected_content_runtime.rs::register_protect_provider` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `protected_content_runtime.rs::register_protected_content_decrypt_provider` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `server_infra.rs::register_availability_provider_plane` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `server_infra.rs::register_ipfs_provider_plane_with_role` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `server_infra.rs::setup_server_infrastructure_impl` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `site_cmd.rs::get_site_bridge` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `site_cmd.rs::get_tunnel_bridge` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `webspace_cmd.rs::spawn_webspace_bridge` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn+signed release SHA-256; helper pins owed by P2-2 S6 | release-signature | at-every-start |
| `os_entry.rs::macos_sandbox_command` | `command` | macOS by-path load, host-limited (no fd-exec); no hash check at load | none | macOS by-path load; host-limited (no fd-exec); no hash check at load |
| `os_entry.rs::macos_launch` | `spawn()` | macOS by-path load, host-limited (no fd-exec); no hash check at load | none | macOS by-path load; host-limited (no fd-exec); no hash check at load |
| `home_cmd.rs::run_home_cli_renderer` | `command` | checksum | release-signature | at-every-start |
| `serve_cmd.rs::shell_capsule_command` | `command` | none | none | never |

Windows checked-native-provider admission refuses before file open. Other
provider callers first open and hash the file against the component manifest;
spawn then refuses before signed admission. The
Home CLI resolver checks that the renderer is a regular file, opens it and reads
a 64-byte header, then refuses it because the Windows OS match returns false.
It returns before signed admission. These rows replace the corresponding Linux
and macOS claims on Windows. Helper pins remain with P2-2 S6.

| Site | Call | Local checks and scope | Trust root | Verified when |
| --- | --- | --- | --- | --- |
| `gateway_cmd.rs::register_installed_ipfs_provider` | `ProviderBridge::spawn` | verify_installed_component_binary opens and hashes the provider against the component manifest before CheckedExecutable+verify_at_spawn refuses on Windows; helper pins owed by P2-2 S6 | none | Windows spawn refuses after caller file open and component-manifest digest check, before signed admission |
| `main.rs::get_content_registry_with_local_ipfs_backend` | `ProviderBridge::spawn` | verify_installed_component_binary opens and hashes the provider against the component manifest before CheckedExecutable+verify_at_spawn refuses on Windows; helper pins owed by P2-2 S6 | none | Windows spawn refuses after caller file open and component-manifest digest check, before signed admission |
| `main.rs::get_operator_ipfs_bridge` | `ProviderBridge::spawn` | verify_installed_component_binary opens and hashes the provider against the component manifest before CheckedExecutable+verify_at_spawn refuses on Windows; helper pins owed by P2-2 S6 | none | Windows spawn refuses after caller file open and component-manifest digest check, before signed admission |
| `main.rs::get_tunnel_bridge` | `ProviderBridge::spawn` | verify_component_binary opens and hashes the provider against the component manifest before CheckedExecutable+verify_at_spawn refuses on Windows; helper pins owed by P2-2 S6 | none | Windows spawn refuses after caller file open and component-manifest digest check, before signed admission |
| `protected_content_runtime.rs::register_inactive_custody_provider` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn refuses on Windows before file open or digest check; helper pins owed by P2-2 S6 | none | verified native providers are unsupported on Windows; refused before file open or digest check |
| `protected_content_runtime.rs::register_protect_provider` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn refuses on Windows before file open or digest check; helper pins owed by P2-2 S6 | none | verified native providers are unsupported on Windows; refused before file open or digest check |
| `protected_content_runtime.rs::register_protected_content_decrypt_provider` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn refuses on Windows before file open or digest check; helper pins owed by P2-2 S6 | none | verified native providers are unsupported on Windows; refused before file open or digest check |
| `server_infra.rs::register_availability_provider_plane` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn refuses on Windows before file open or digest check; helper pins owed by P2-2 S6 | none | verified native providers are unsupported on Windows; refused before file open or digest check |
| `server_infra.rs::register_ipfs_provider_plane_with_role` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn refuses on Windows before file open or digest check; helper pins owed by P2-2 S6 | none | verified native providers are unsupported on Windows; refused before file open or digest check |
| `server_infra.rs::setup_server_infrastructure_impl` | `ProviderBridge::spawn` | installed component verification or local verify_provider_binary opens and hashes the provider against the component manifest before CheckedExecutable+verify_at_spawn refuses on Windows; helper pins owed by P2-2 S6 | none | Windows spawn refuses after caller file open and component-manifest digest check, before signed admission |
| `site_cmd.rs::get_site_bridge` | `ProviderBridge::spawn` | verify_component_binary opens and hashes the provider against the component manifest before CheckedExecutable+verify_at_spawn refuses on Windows; helper pins owed by P2-2 S6 | none | Windows spawn refuses after caller file open and component-manifest digest check, before signed admission |
| `site_cmd.rs::get_tunnel_bridge` | `ProviderBridge::spawn` | verify_component_binary opens and hashes the provider against the component manifest before CheckedExecutable+verify_at_spawn refuses on Windows; helper pins owed by P2-2 S6 | none | Windows spawn refuses after caller file open and component-manifest digest check, before signed admission |
| `webspace_cmd.rs::spawn_webspace_bridge` | `ProviderBridge::spawn` | verify_installed_component_binary opens and hashes the provider against the component manifest before CheckedExecutable+verify_at_spawn refuses on Windows; helper pins owed by P2-2 S6 | none | Windows spawn refuses after caller file open and component-manifest digest check, before signed admission |
| `home_cmd.rs::run_home_cli_renderer` | `command` | resolve_home_cli_renderer_program opens the renderer and reads a 64-byte header; Windows OS match refuses before signed admission | none | Home CLI renderer is an invalid native executable; Windows refuses after header read, before signed admission |

~~`carrier.rs::start_carrier_node_with_network` / `Router::spawn`~~: in-process router; removed from the executable-loader census.

On Linux and macOS, the Home CLI renderer admits the signed installed component and
attaches the prepared executable before it starts. The shell command builder constructs a
command from its argument; its callers own signed admission. The handoff tests
keep those caller checks bound to their source.

P2-2 S6 also owns the check-then-spawn gaps for browser-local-exit,
`generate_with_migration` (data/bin/node), and `probe_arm64_model_engine`.
Their existing rows remain open. Runtime compute lifecycle, development tools,
and the VZ/crosvm scan and digest slices keep their separate acceptance gates.
