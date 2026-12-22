# Which v3 paths does the release build use?

Home runs Components inside Runtime. The separate worker can run guests, but
Home does not start it. The [release matrix](V3_TRUTH_IN_LABELING.md) describes
the product scope. This table traces the subsystems merged since 1 December
2026, including the parts that still need a caller.

Read each row as one operation. **Wired** names a call in the production
source under the conditions in the last column.
**Not yet wired** gives the missing step and its wiring unit. A source location
in that row identifies the definition or the point where the path stops.
Paths in the caller column start at the repository root. Short Rust references
are relative to `elastos/crates/elastos-server/src/` unless a crate is named.

**In `elastos`** describes compilation for the default release target
(`.github/workflows/release-package.yml:595`, `elastos/crates/elastos-server/Cargo.toml:7-9,209-217`).
**Yes** includes library code compiled for that target. The linker can discard
unused code. **No** identifies a separate artifact, a test gate or an absent
implementation. Installed behavior requires separate evidence. The supported
hosts below are Linux and macOS on x86-64 and ARM64.

| What it does | Production caller | In `elastos` |
| --- | --- | --- |
| CORE-2 opens browser Home and checks the installation marker | wired `require_legacy_home_launch` at `elastos/crates/elastos-server/src/update_controller.rs:935` | Yes on Unix. A managed root requires the system service (`update_controller.rs:147-158`). |
| CORE-2 hands the gateway a public identity from a separate authority | not yet wired — only fixtures connect `ManagedStartup` to the startup channel and prepare managed files (U02) | No. `server_infra.rs:1018` and `localhost_file_migration.rs:2054` use `cfg(all(test, unix))`. The message types compile via `lib.rs:67`. |
| SEC-CON starts Wallet with its admitted rights | wired `spawn_confined` at `elastos/crates/elastos-server/src/server_infra.rs:525` | Yes on supported hosts |
| SEC-CON starts the DID provider with its admitted rights | wired `spawn_confined` at `elastos/crates/elastos-server/src/server_infra.rs:1542` | Yes on supported hosts |
| SEC-CON limits file access for localhost, object and chain | wired `spawn_path_allow` at `elastos/crates/elastos-server/src/server_infra.rs:584` | Yes on Unix. Call sites in `server_infra.rs:916,1848,2180` and a separate chain start at `server_infra.rs:1409`. |
| SEC-CON-1 confines the model provider on macOS | wired `spawn_confined_model` at `elastos/crates/elastos-server/src/server_infra.rs:2017` | Yes on macOS |
| SEC-CON-1 confines the model provider on Linux | wired `spawn_confined_model_linux` at `elastos/crates/elastos-server/src/server_infra.rs:2031` | Yes on Linux |
| SEC-CON-1 starts the separate inference engine under Runtime control | wired `start` at `elastos/crates/elastos-runtime/src/provider/engine_owner.rs:585` | Yes on supported hosts. The engine is a separate executable. |
| SEC-CON recovers verified provider copies at host startup | wired `recover_verified_copies` at `elastos/crates/elastos-server/src/host_lock.rs:205` | Yes on macOS and Linux |
| SEC-CON-2 applies confinement to operator IPFS and tunnel commands | not yet wired — these commands still use ordinary spawn at `main.rs:2049,2064,2101` (U01) | No for these calls. The general launcher compiles. |
| SEC-ENC captures host trust at startup | wired `capture_host_trust_at_startup` at `elastos/crates/elastos-server/src/server_infra.rs:1619` | Yes |
| CORE-1 checks installed browser assets before serving them | wired `admit_browser_capsule_folder` at `elastos/crates/elastos-server/src/api/browser_capsules.rs:238` | Yes |
| CORE-1 verifies the local Browser VM image when selected | wired `verified_launch_image` at `elastos/crates/elastos-server/src/api/gateway_browser_engine.rs:31` | Yes. The VM image is separate. |
| CORE-1 checks the files and dependencies acquired by the supervisor | wired `verify_acquired_capsule_closure` at `elastos/crates/elastos-server/src/supervisor.rs:853` | Yes |
| CORE-1 checks the bundle signature against current trust before staging | wired `check_bundle_signature` at `elastos/crates/elastos-server/src/runtime.rs:3292` | Yes |
| CORE-1 checks pinned dependencies before writing a staged bundle | wired `close_staged_bundle` at `elastos/crates/elastos-server/src/runtime.rs:3304` | Yes |
| KIT-2 checks the schema, creator and entry digest of a supplied module record | wired `admit_module_record` at `elastos/crates/elastos-server/src/runtime.rs:3303` | Yes |
| KIT-2 verifies the module signature and the app's parts | wired `admit_entrypoint_records` at `elastos/crates/elastos-server/src/bundle_admission.rs:1446` | Yes. Installing and starting both use it, `runtime.rs:2487,3303,5151,5201,5513`. |
| KIT-2 gives a starting app its checked parts | wired `set_module_bundle` at `elastos/crates/elastos-server/src/runtime.rs:5306` | Yes. A start by CID uses `runtime.rs:5917`. |
| APP-4 routes standalone preview approvals through the gateway Inbox | wired `preview_inbox` at `elastos/crates/elastos-server/src/main.rs:1587` | Yes. The CLI checks Unix support at `main.rs:1584,2268`. |
| APP-4 validates dependency pins in the manifest | wired `validate_pins` at `elastos/crates/elastos-common/src/manifest.rs:1015` | Yes |
| NS-1 recognizes local service names during bundle admission | wired `parse_local_service_uri` at `elastos/crates/elastos-server/src/bundle_admission.rs:2439` | Yes |
| NS-1 uses the same local service name for grants and dispatch | not yet wired — `provider_resource.rs:25`, Runtime token matching and provider routing still use different rules (U03) | Yes for the common alias helper. No end-to-end routing. |
| BUS-1 checks interface pins in the common manifest parser | wired `validate_modular_wit_interfaces` at `elastos/crates/elastos-common/src/manifest.rs:1312` | Yes |
| BUS-1 admits and links modular guests | not yet wired — staging and the import check accept `wit_interfaces`, and loading refuses it at `elastos-compute/src/providers/component.rs:2136` (U04) | No modular linker. The refusal compiles. |
| BUS-2 enforces the Bus v1 cutoff at component admission | wired `enforce_bus_v1_sunset_for_today` at `elastos/crates/elastos-server/src/component.rs:199` | Yes |
| CC-3 stages a provider for owner approval | wired `stage_provider` at `elastos/crates/elastos-server/src/stage_cmd.rs:256` | Yes. Grant storage requires Unix. |
| CC-3 shows pending provider requests in Inbox | wired `pending_cards` at `elastos/crates/elastos-server/src/api/gateway_inbox.rs:179` | Yes |
| CC-3 starts approved providers with confinement | wired `spawn_confined` at `elastos/crates/elastos-server/src/provider_install.rs:1814` | Yes on supported hosts |
| CC-3 watches for approvals and replacements while Home runs | wired `watch_updates` at `elastos/crates/elastos-server/src/gateway_cmd.rs:146` | Yes. See also `gateway_cmd.rs:248` and `serve_cmd.rs:159,550`. |
| CC-4 checks stored publisher revocations before admission | wired `check_bundle_not_revoked` at `elastos/crates/elastos-server/src/runtime.rs:3301` | Yes. Launch checks include `runtime.rs:2478,5060,5511`. |
| CC-4 stores new notices with `record_revocations` and stops affected apps | not yet wired — only tests submit notices and live sessions have no ingestion event (U12) | Yes for the Unix writer at `bundle_revocation.rs:140`. Other hosts refuse at line 191. |
| KT3 starts an owner-selected resident by bundle CID | wired `start_resident_by_bundle` at `elastos/crates/elastos-server/src/api/routes.rs:1476` | Yes. This route is separate from the Home app list. |
| APP-2 selects typed frames for Bus v2 Components | wired `is_typed_frame_contract` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:517` | Yes. Documents declares this contract in `capsules/documents/capsule.json:9-10`. |
| APP-2 checks the selector for a Component launch other than Documents | wired `component_input` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:262` | Yes. Selectors alone do not convert a web app. |
| CORE-3 compiles admitted Components in Runtime | wired `compile_component` at `elastos/crates/elastos-compute/src/providers/component.rs:1650` | Yes. Folder, bundle and resident loads use `runtime.rs:5296,5802,5914`. |
| CORE-3 starts a Bus v2 resident on a Runtime thread | wired `start_v2_resident` at `elastos/crates/elastos-compute/src/providers/component.rs:3247` | Yes. Thread creation is in the same file at line 1863. |
| CORE-3 supplies the confined `elastos-component-worker` executable | not yet wired — the release and Home installation omit the worker (U06) | No. Separate binary for supported hosts, gated in `elastos-component-worker/src/main.rs:13-18`. |
| CORE-3 runs Bus v1 and v2 guests in the worker with a Home bridge | not yet wired — the worker handles Run, GuestReady and Ended but lacks the full call, frame and stop channel (U07) | No for the channel. Separate worker dispatch at `elastos-component-worker/src/load.rs:87` and `elastos-component-worker/src/resident.rs:58,63` calls `run_v1` or `run_v2_guest`. Shared guest helpers compile in `elastos-compute/src/providers/mod.rs:15`. |
| CORE-3 launches Home Components in that worker | not yet wired — Home still uses the in-process loader and resident thread (U08) | No worker selection in Home |
| KIT-1 reads the resident frame for its principal | wired `resident_frame_body` at `elastos/crates/elastos-server/src/api/routes.rs:169` | Yes |
| KIT-1 delivers text, changes and button presses to a resident | wired `submit_v2_frame` at `elastos/crates/elastos-server/src/api/routes.rs:332` | Yes. Change and press use `api/routes.rs:390,430`. |
| APP-1 maps archive operations to read and write permissions | wired `provider_operation_action` at `elastos/crates/elastos-server/src/resource_bridge.rs:3731` | Yes. Mappings in `provider_resource.rs:461-479`. |
| APP-3 serves the Assistant workspace through the Bus | wired `bus_assistant_workspace` at `elastos/crates/elastos-server/src/resource_bridge.rs:4060` | Yes. The Assistant UI remains a web projection. |
| Home binds the launch token to the executable actor | wired `require_carried_home_launch_token` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:360` | Yes |
| PAID-1 installs the access adapter when Runtime gets its provider registry | wired `set_access_gate` at `elastos/crates/elastos-server/src/runtime.rs:2830` | Yes |
| PAID-1 checks ownership before compilation with `Runtime::check_capsule_access` | not yet wired — `bundle_admission.rs:2054` excludes `access` and launch skips the check (U13) | Yes for the method at `runtime.rs:2670` and proof types. No proof delivery to guests. |
| Protected playback prepares a signed receipt for the first segment | wired `prepare_runtime_viewer_play_receipt` at `elastos/crates/elastos-server/src/protected_content_runtime/viewer.rs:3717` | Yes for Runtime. Content and custody helpers require explicit installation. |
| ID-1 checks whether the build permits agent launches | wired `require_build` at `elastos/crates/elastos-server/src/agent_admission.rs:275` | Yes. The default build refuses at `agents.rs:143-145,1653-1654`. |
| ID-1 checks a stored signing key after the feature check | wired `verify_agent_signing_key` at `elastos/crates/elastos-server/src/agent_admission.rs:325` | Yes on Unix. Reaching this call requires `prototype-agents`, off by default. |
| ID-1 passes `actor_did` from `AdmissionContext` to the guest and binds principal grants | not yet wired — `agent_admission.rs:123` discards the DID and the ordinary grant passes `None` (U14) | Yes for the field and optional token support in `elastos-runtime/src/capability/manager.rs:277` |
| ID-1 signs outgoing messages with `sign_agent_envelope` | not yet wired — `agent_signing_key.rs:445` checks the function type without invoking it (U14) | Yes for the helper at `agent_signing_key.rs:417`. Non-Unix builds refuse signing. |
| SEC-ENC recovers abandoned slots under the host lock | wired `recover_abandoned_enclaves` at `elastos/crates/elastos-server/src/host_lock.rs:208` | Yes on supported hosts |
| SEC-ENC creates the host guard and `EnclaveManager` | wired `start_host_enclaves` at `elastos/crates/elastos-server/src/gateway_cmd.rs:119` | Yes. Also `gateway_cmd.rs:217` and primary `serve_cmd.rs:62`. Constructor at `enclave/mod.rs:27`. |
| SEC-ENC closes slots when the host stops | wired `shutdown_host_enclaves` at `elastos/crates/elastos-server/src/gateway_cmd.rs:188` | Yes. Also `gateway_cmd.rs:478` and `serve_cmd.rs:608`. |
| SEC-ENC gives a foreign user a private, encrypted scratch area | not yet wired — sessions never call `EnclaveManager::create_enclave` or route file operations to a slot (U11) | Yes for keys, store, wipe and manager on supported hosts, `enclave/manager.rs:112,205-209` |
| SEC-NSU closes the setup key during owner setup | wired `close_setup_key` at `elastos/crates/elastos-server/src/auth.rs:2727` | Yes. Existing state is checked at `auth.rs:4921`. |
| SEC-NSU clears the owner claim cookie after registration | wired `clear_owner_claim_cookie` at `elastos/crates/elastos-server/src/api/auth_gateway.rs:705` | Yes. The identity handler also clears it at `api/handlers/identity.rs:305`. |
| SEC-NSU wraps the recovery key on owner request | wired `wrap` at `elastos/crates/elastos-server/src/api/home_lock_gateway.rs:181` | Yes on Unix with default `passphrase-unlock` |
| SEC-NSU unlocks the wrapped Home key | wired `open` at `elastos/crates/elastos-server/src/api/home_lock_gateway.rs:194` | Yes on Unix with default `passphrase-unlock` |
| SEC-NSU checks remaining sessions after sign-out | wired `check_sessions` at `elastos/crates/elastos-server/src/api/auth_gateway.rs:1223` | Yes on Unix |
| SEC-NSU locks the Home key vault | wired `lock_and_record` at `elastos/crates/elastos-server/src/api/home_lock_gateway.rs:155` | Yes on Unix. This limits access to the vault. |
| SEC-NSU binds object reads to the supplied key | not yet wired — the envelope store and access classification run only in fixtures (U09) | No. `object_store.rs:250` and `object_authority.rs:62` use `cfg(all(test, unix))`. |
| SEC-NSU extends Home lock to Wallet keys and active apps | not yet wired — the vault lock at `home_key_custody.rs:380-385` has narrower scope (U10) | No combined lock path |
| BUS-2 resolves a guest message recipient to a device | not yet wired — only tests attach `RuntimeDidRouteResolver` and the guest inbox lacks a host binding (U15) | Yes for the resolver at `did_route_resolver.rs:107` |
| WEB-1 checks the owner's list of allowed hosts for hosted model calls | wired `check_allowed` at `elastos/crates/elastos-server/src/api/model_provider_egress.rs:510` | Yes on Linux and macOS. Only macOS starts this listener (`server_infra.rs:2071-2073`). Without a saved list every host is refused (`carrier_www.rs:147-173`). |
| BUS-2 validates gateway settings at node startup | wired `load_from_data_dir` at `elastos/crates/elastos-server/src/carrier.rs:2365` | Yes. This reads local TOML. |
| WEB-1 requires an owner-approved, signed gateway policy | not yet wired — startup checks configuration without a signed envelope (U16) | No signature requirement |
| Peer service checks the installed capsule before starting its helper | wired `verify_installed_release_capsule` at `elastos/crates/elastos-server/src/carrier_service.rs:285` | Yes |
| Peer transport keeps staged library providers out of ordinary process starts | wired `stored_bundle_is_carrier_library` at `elastos/crates/elastos-server/src/provider_install.rs:2401` | Yes for classification. Dynamic loading is deferred beyond this release. |
| SEC-AUD serves bounded content streams | wired `serve` at `elastos/crates/elastos-server/src/carrier.rs:2911` | Yes |
| SEC-AUD streams ordinary whole-object fetches | not yet wired — the streaming client has only test callers (U05) | Yes for `request_content_stream` in `carrier_content_stream.rs:160` |
| UPG-1 checks archive records for explicit rollback | wired `validate_rollback_archive_records` at `elastos/crates/elastos-server/src/update.rs:1420` | Yes |
| UPG-1 recovers an interrupted update during restart | wired `pending_restart_recovery` at `elastos/crates/elastos-server/src/update_controller.rs:205` | Yes |
| UPG-1 waits for the candidate or restored Home to become ready | wired `wait_ready` at `elastos/crates/elastos-server/src/update_controller.rs:2051` | Yes |
| UPG-1 restores the previous release after a failed candidate start | wired `restore_for_restart` at `elastos/crates/elastos-server/src/update.rs:2131` | Yes for controller-managed updates. The previous start follows at line 2135. |
| CC-1 scaffolds a Bus v2 project | wired `init_bus2_capsule_in` at `elastos/crates/elastos-server/src/init_cmd.rs:5` | Yes |
| CC-2 builds a clean bundle and computes its CID | wired `assemble_clean_bundle` at `elastos/crates/elastos-server/src/build_cmd.rs:150` | Yes. Host path check at `build_cmd.rs:245`. |
| CC-1 signs a bundle CID with the publisher key | wired `sign_bundle` at `elastos/crates/elastos-server/src/trust_cmd.rs:60` | Yes |
| KIT-2 signs a record of the app and its parts during the build | wired `sign_validated_wasm` at `elastos/crates/elastos-server/src/build_cmd.rs:145` | Yes. Host path check of the parts at `build_cmd.rs:208`. |
| KIT-1 scaffolds the guest SDK in a reproducible build | not yet wired — the builder uses the single Bus v2 WIT file at `build_cmd.rs:27` (U17) | No. The guest SDK and the builder image are separate. |
| CC-1 serves the embedded preview through `dev_loader_router` | not yet wired — the CLI has no preview server to mount the router (U18) | Yes for the loader at `dev_loader.rs:48,99` via `lib.rs:95` |
| SEC-AUD verifies a signed internal review with `verify_signed_audit_record` | wired `verify_signed_audit_record` at `elastos/crates/elastos-server/src/security_cmd.rs:282` | Yes. `elastos security verify-audit` runs it. No signed review exists yet. |

PERF-1 measures performance (`scripts/perf1-gate.py`), E2E-1 records journeys
(`scripts/lib/e2e-journey-common.mjs`), and DEMO-RONG checks release claims
(`scripts/demo-rong-truth-check.mjs`). These checks run outside `elastos`.

Run `node --test scripts/demo-rong-truth-matrix.test.mjs` to check the calls
on the cited source lines. Review the surrounding build gates and the entry
point before changing a row to wired.
