# Loader census claims

The executable-loader census records the authority at each load point. Its
acceptance rule is a named signed trust root and a hash checked at load, or
an explicit fixed OS-tool class. An open gap keeps its owner in the table.
The complete inventory and counts are in `loader_census_tests.rs` and
`loader_census_tests/trust_columns.rs`. The tests bind this correction matrix
to those tables and reject a planted stale claim for every corrected row.

Each ProviderBridge row below covers the provider executable only. The bridge
accepts a `CheckedExecutable`. Its `verify_at_spawn` checks SHA-256 against the
pin obtained from the installed release signature, rather than trusting a
checksum in the data directory alone. Admission failure stays a refused
executable. P2-2 S6 owns pins for helper binaries, including cloudflared passed
as a sibling; these provider rows give those helpers no hash-check claim.

macOS prepares an admitted executable and a Seatbelt profile, then loads by
path. This is host-limited: macOS has no fd-exec. The os_entry rows record the
local operation, so their trust root is `none` and they claim no hash check at
load. The caller owns prior signed admission.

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
| `os_entry.rs::macos_launch` | `spawn()` | checked storage+Seatbelt profile; macOS by-path load, host-limited (no fd-exec); no hash check at load | none | macOS by-path load; host-limited (no fd-exec); no hash check at load |
| `home_cmd.rs::run_home_cli_renderer` | `command` | checksum | release-signature | at-every-start |
| `serve_cmd.rs::shell_capsule_command` | `command` | none | none | never |

~~`carrier.rs::start_carrier_node_with_network` / `Router::spawn`~~: in-process router; removed from the executable-loader census.

The Home CLI renderer admits the signed installed component and attaches the
prepared executable before it starts. The shell command builder constructs a
command from its argument; its callers own signed admission. The handoff tests
keep those caller checks bound to their source.

P2-2 S6 also owns the check-then-spawn gaps for browser-local-exit,
`generate_with_migration` (data/bin/node), and `probe_arm64_model_engine`.
Their existing rows remain open. Runtime compute lifecycle, development tools,
and the VZ/crosvm scan and digest slices keep their separate acceptance gates.
