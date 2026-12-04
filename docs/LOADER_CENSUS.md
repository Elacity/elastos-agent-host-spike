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

The tables evaluate the supported Linux/macOS/Windows matrix only. The non-Windows
setting means Linux or macOS; it makes no claim for other host operating systems.

Windows custody and decrypt registration first refuse at the isolation guard.
Native provider resolution reports a missing platform checksum. Tunnel and site
component verification uses `installed_component_root_for_path`. It accepts these seven
return arms: exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>. A PATH file in any of these install-root shapes reaches
the manifest read / platform entry first. Any other PATH file hits the
`dev/override path` refusal.
`find_installed_provider_binary` selects the first PATH file. For installed
paths with the shipped manifest, `detect_platform()` returns `unknown-amd64`, `unknown-arm64`, or
`unknown-unknown` on Windows, so lookup reports `no platform entry for unknown-...`. Both lookup
paths stop before opening the provider file or calling the bridge. Infrastructure
setup uses both paths, including local component verification. When
`browser_available == false`, setup skips Browser helpers and browser-engine-adapter. These claims use
the shipped Linux and macOS manifest entries; missing files or invalid manifests
can fail earlier. Protect, availability and IPFS-role build the spawn argument
through signed admission first; `verify_at_spawn` then refuses without opening
the provider file. The Home CLI resolver opens the renderer, reads a 64-byte
header, and refuses the Windows OS match before signed admission.
Helper pins remain with P2-2 S6.

| Site | Call | Local checks and scope | Trust root | Verified when |
| --- | --- | --- | --- | --- |
| `gateway_cmd.rs::register_installed_ipfs_provider` | `ProviderBridge::spawn` | resolve_verified_native_provider_binary_with_bin_dir: missing the current platform checksum; refuses before provider file open or ProviderBridge::spawn; helper pins owed by P2-2 S6 | none | Windows platform lookup refuses before provider file open, signed admission or ProviderBridge::spawn |
| `main.rs::get_content_registry_with_local_ipfs_backend` | `ProviderBridge::spawn` | resolve_verified_native_provider_binary_with_bin_dir: missing the current platform checksum; refuses before provider file open or ProviderBridge::spawn; helper pins owed by P2-2 S6 | none | Windows platform lookup refuses before provider file open, signed admission or ProviderBridge::spawn |
| `main.rs::get_operator_ipfs_bridge` | `ProviderBridge::spawn` | resolve_verified_native_provider_binary_with_bin_dir: missing the current platform checksum; refuses before provider file open or ProviderBridge::spawn; helper pins owed by P2-2 S6 | none | Windows platform lookup refuses before provider file open, signed admission or ProviderBridge::spawn |
| `main.rs::get_tunnel_bridge` | `ProviderBridge::spawn` | verify_component_binary reaches installed_component_entry: a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches the components.json manifest read / platform entry first (read/parse/component-entry failure, otherwise no platform entry for unknown-amd64 / unknown-arm64 / unknown-unknown with the shipped manifest); any other PATH file hits the dev/override path refusal; refuses before provider file open or ProviderBridge::spawn; helper pins owed by P2-2 S6 | none | a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches manifest read / platform entry first; any other PATH file hits the dev/override path refusal; both stop before provider file open, signed admission or ProviderBridge::spawn |
| `protected_content_runtime.rs::register_inactive_custody_provider` | `ProviderBridge::spawn` | require_isolated_provider refuses: provider process isolation is unsupported on Windows; helper pins owed by P2-2 S6 | none | Windows isolation guard refuses before signed admission or ProviderBridge::spawn |
| `protected_content_runtime.rs::register_protect_provider` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn refuses on Windows before file open or digest check; helper pins owed by P2-2 S6 | none | signed admission is attempted while the spawn argument is built, before ProviderBridge::spawn; verify_at_spawn refuses without opening the provider file |
| `protected_content_runtime.rs::register_protected_content_decrypt_provider` | `ProviderBridge::spawn` | require_isolated_provider refuses: provider process isolation is unsupported on Windows; helper pins owed by P2-2 S6 | none | Windows isolation guard refuses before signed admission or ProviderBridge::spawn |
| `server_infra.rs::register_availability_provider_plane` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn refuses on Windows before file open or digest check; helper pins owed by P2-2 S6 | none | signed admission is attempted while the spawn argument is built, before ProviderBridge::spawn; verify_at_spawn refuses without opening the provider file |
| `server_infra.rs::register_ipfs_provider_plane_with_role` | `ProviderBridge::spawn` | CheckedExecutable+verify_at_spawn refuses on Windows before file open or digest check; helper pins owed by P2-2 S6 | none | signed admission is attempted while the spawn argument is built, before ProviderBridge::spawn; verify_at_spawn refuses without opening the provider file |
| `server_infra.rs::setup_server_infrastructure_impl` | `ProviderBridge::spawn` | resolve_verified_native_provider_binary_with_bin_dir: missing the current platform checksum; local verify_provider_binary reaches installed_component_entry: a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches the components.json manifest read / platform entry first (read/parse/component-entry failure, otherwise no platform entry for unknown-amd64 / unknown-arm64 / unknown-unknown with the shipped manifest); any other PATH file hits the dev/override path refusal; refuses before provider file open or ProviderBridge::spawn; helper pins owed by P2-2 S6 | none | native resolver reaches missing the current platform checksum first; browser_available == false skips Browser helpers and browser-engine-adapter; local component lookup: a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches manifest read / platform entry first; any other PATH file hits the dev/override path refusal; both stop before provider file open, signed admission or ProviderBridge::spawn |
| `site_cmd.rs::get_site_bridge` | `ProviderBridge::spawn` | verify_component_binary reaches installed_component_entry: a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches the components.json manifest read / platform entry first (read/parse/component-entry failure, otherwise no platform entry for unknown-amd64 / unknown-arm64 / unknown-unknown with the shipped manifest); any other PATH file hits the dev/override path refusal; refuses before provider file open or ProviderBridge::spawn; helper pins owed by P2-2 S6 | none | a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches manifest read / platform entry first; any other PATH file hits the dev/override path refusal; both stop before provider file open, signed admission or ProviderBridge::spawn |
| `site_cmd.rs::get_tunnel_bridge` | `ProviderBridge::spawn` | verify_component_binary reaches installed_component_entry: a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches the components.json manifest read / platform entry first (read/parse/component-entry failure, otherwise no platform entry for unknown-amd64 / unknown-arm64 / unknown-unknown with the shipped manifest); any other PATH file hits the dev/override path refusal; refuses before provider file open or ProviderBridge::spawn; helper pins owed by P2-2 S6 | none | a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches manifest read / platform entry first; any other PATH file hits the dev/override path refusal; both stop before provider file open, signed admission or ProviderBridge::spawn |
| `webspace_cmd.rs::spawn_webspace_bridge` | `ProviderBridge::spawn` | resolve_verified_native_provider_binary_with_bin_dir: missing the current platform checksum; refuses before provider file open or ProviderBridge::spawn; helper pins owed by P2-2 S6 | none | Windows platform lookup refuses before provider file open, signed admission or ProviderBridge::spawn |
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
