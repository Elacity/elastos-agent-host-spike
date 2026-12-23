# Which v3 paths does the release build use?

Home runs each app in a separate confined worker, and another worker compiles
it. The [release matrix](V3_TRUTH_IN_LABELING.md) describes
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
| CORE-2 opens browser Home and checks the installation marker | wired `require_legacy_home_launch` at `elastos/crates/elastos-server/src/update_controller.rs:959` | Yes on Unix. A managed root requires the system service (`update_controller.rs:171-182`). |
| CORE-2 hands the gateway a public identity from a separate authority | not yet wired — only fixtures connect `ManagedStartup` to the startup channel and prepare managed files (U02) | No. `server_infra.rs:1021` and `localhost_file_migration.rs:2054` use `cfg(all(test, unix))`. The message types compile via `lib.rs:74`. |
| SEC-CON starts Wallet with its admitted rights | wired `spawn_confined` at `elastos/crates/elastos-server/src/server_infra.rs:528` | Yes on supported hosts |
| SEC-CON starts the DID provider with its admitted rights | wired `spawn_confined` at `elastos/crates/elastos-server/src/server_infra.rs:1545` | Yes on supported hosts |
| SEC-CON limits file access for localhost, object and chain | wired `spawn_path_allow` at `elastos/crates/elastos-server/src/server_infra.rs:587` | Yes on Unix. Call sites in `server_infra.rs:919,1851,2188` and a separate chain start at `server_infra.rs:1412`. |
| SEC-CON-1 confines the model provider on macOS | wired `spawn_confined_model` at `elastos/crates/elastos-server/src/server_infra.rs:2022` | Yes on macOS |
| SEC-CON-1 confines the model provider on Linux | wired `spawn_confined_model_linux` at `elastos/crates/elastos-server/src/server_infra.rs:2036` | Yes on Linux |
| SEC-CON-1 starts the separate inference engine under Runtime control | wired `start` at `elastos/crates/elastos-runtime/src/provider/engine_owner.rs:585` | Yes on supported hosts. The engine is a separate executable. |
| SEC-CON recovers verified provider copies at host startup | wired `recover_verified_copies` at `elastos/crates/elastos-server/src/host_lock.rs:210` | Yes on macOS and Linux |
| SEC-CON-2 applies confinement to operator IPFS and tunnel commands | not yet wired — these commands still use ordinary spawn at `main.rs:2117,2132,2169` (U01) | No for these calls. The general launcher compiles. |
| SEC-ENC captures host trust at startup | wired `capture_host_trust_at_startup` at `elastos/crates/elastos-server/src/server_infra.rs:1622` | Yes |
| CORE-1 checks installed browser assets before serving them | wired `admit_browser_capsule_folder` at `elastos/crates/elastos-server/src/api/browser_capsules.rs:247` | Yes |
| CORE-1 verifies the local Browser VM image when selected | wired `verified_launch_image` at `elastos/crates/elastos-server/src/api/gateway_browser_engine.rs:58` | Yes. The VM image is separate. |
| CORE-1 checks the files and dependencies acquired by the supervisor | wired `verify_acquired_capsule_closure` at `elastos/crates/elastos-server/src/supervisor.rs:863` | Yes |
| CORE-1 checks the bundle signature against current trust before staging | wired `check_bundle_signature` at `elastos/crates/elastos-server/src/bundle_admission.rs:745` | Yes |
| CORE-1 checks pinned dependencies before writing a staged bundle | wired `close_staged_bundle` at `elastos/crates/elastos-server/src/runtime.rs:4104` | Yes |
| KIT-2 checks the schema, creator and entry digest of a supplied module record | wired `admit_module_record` at `elastos/crates/elastos-server/src/bundle_admission.rs:2358` | Yes |
| KIT-2 verifies the module signature and the app's parts | wired `admit_entrypoint_records` at `elastos/crates/elastos-server/src/bundle_admission.rs:2137` | Yes. Every admission checks the record and hands the parts on, `bundle_admission.rs:1342,1402,1450,1483,1608,1672,1743,2358,2510`. |
| KIT-2 gives a starting app its checked parts | wired `set_module_bundle` at `elastos/crates/elastos-server/src/runtime.rs:6125` | Yes. A start by CID uses `runtime.rs:7138`. |
| APP-4 routes standalone preview approvals through the gateway Inbox | wired `preview_inbox` at `elastos/crates/elastos-server/src/main.rs:1623` | Yes. The CLI checks Unix support at `main.rs:1620,2336`. |
| APP-4 validates dependency pins in the manifest | wired `validate_pins` at `elastos/crates/elastos-common/src/manifest.rs:1015` | Yes |
| NS-1 recognizes local service names during bundle admission | wired `parse_local_service_uri` at `elastos/crates/elastos-server/src/bundle_admission.rs:3384` | Yes |
| NS-1 uses the same local service name for grants and dispatch | wired `canonical_resource_name` at `elastos/crates/elastos-server/src/resource_bridge.rs:3858` | Yes. An old `elastos://` name of a local service becomes its `localhost://` name there. |
| BUS-1 checks interface pins in the common manifest parser | wired `validate_modular_wit_interfaces` at `elastos/crates/elastos-common/src/manifest.rs:1312` | Yes |
| BUS-1 links an app to the interfaces it pins | wired `prepare` at `elastos/crates/elastos-compute/src/providers/component/worker.rs:315` | Yes, in the app's worker. Admission checks the same pins first. |
| BUS-2 enforces the Bus v1 cutoff at component admission | wired `enforce_bus_v1_sunset_for_today` at `elastos/crates/elastos-server/src/component.rs:197` | Yes |
| CC-3 stages a provider for owner approval | wired `stage_provider` at `elastos/crates/elastos-server/src/stage_cmd.rs:268` | Yes. Grant storage requires Unix. |
| CC-3 shows pending provider requests in Inbox | wired `pending_cards` at `elastos/crates/elastos-server/src/api/gateway_inbox.rs:224` | Yes |
| CC-3 starts approved providers with confinement | wired `spawn_confined` at `elastos/crates/elastos-server/src/provider_install.rs:1867` | Yes on supported hosts |
| CC-3 watches for approvals and replacements while Home runs | wired `watch_updates` at `elastos/crates/elastos-server/src/gateway_cmd.rs:206` | Yes. See also `gateway_cmd.rs:308` and `serve_cmd.rs:164,558`. |
| CC-4 checks stored publisher revocations before admission | wired `check_bundle_not_revoked` at `elastos/crates/elastos-server/src/bundle_admission.rs:746` | Yes. Launch checks include `runtime.rs:3893,5877,6596`. |
| CC-4 stores new notices with `record_home_revocations` and stops affected apps | wired `record_home_revocations` at `elastos/crates/elastos-server/src/app_catalog_sync.rs:269` | Yes on Unix. The notices come from a catalog of a publisher the owner approved. |
| KT3 starts an owner-selected resident by bundle CID | wired `start_resident_by_bundle` at `elastos/crates/elastos-server/src/api/routes.rs:1815` | Yes. This route is separate from the Home app list. |
| APP-2 selects typed frames for Bus v2 Components | wired `is_typed_frame_contract` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:566` | Yes. Documents declares this contract in `capsules/documents/capsule.json:9-10`. |
| APP-2 checks the selector for a Component launch other than Documents | wired `component_input` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:295` | Yes. Selectors alone do not convert a web app. |
| CORE-3 compiles an app and its parts in a worker of its own, never in Home | wired `compile` at `elastos/crates/elastos-server/src/worker_load_home.rs:218` | Yes. The worker does it in `elastos-compute/src/providers/component/worker.rs:541`. The in-process compiler is reached in test builds only. |
| CORE-3 supplies the confined `elastos-component-worker` executable | wired `installed_component_digest` at `elastos/crates/elastos-server/src/worker_load_home.rs:349` | Separate binary. The signed release names it, setup installs it, and a missing or changed one refuses every app. |
| CORE-3 runs Bus v1 and v2 guests in the worker, and Home answers their calls | wired `run_app` at `elastos/crates/elastos-server/src/worker_load_home.rs:155` | Yes. Home's end is `WorkerBus` in `elastos-compute/src/providers/component/app_bus.rs:509`. Messages between people are such calls too. |
| CORE-3 launches every app of a Home in that worker | wired `app_provider` at `elastos/crates/elastos-server/src/main.rs:2890` | Yes on Unix. Other hosts refuse apps. |
| KIT-1 reads the resident frame for its principal | wired `resident_frame_body` at `elastos/crates/elastos-server/src/api/routes.rs:220` | Yes |
| KIT-1 delivers text, changes and button presses to a resident | wired `submit_v2_frame` at `elastos/crates/elastos-server/src/api/routes.rs:383` | Yes. Change and press use `api/routes.rs:441,481`. |
| APP-1 maps archive operations to read and write permissions | wired `provider_operation_action` at `elastos/crates/elastos-server/src/resource_bridge.rs:3938` | Yes. Mappings in `provider_resource.rs:465-483`. |
| APP-3 serves the Assistant workspace through the Bus | wired `bus_assistant_workspace` at `elastos/crates/elastos-server/src/resource_bridge.rs:4286` | Yes. The Assistant UI remains a web projection. |
| Home binds the launch token to the executable actor | wired `require_carried_home_launch_token` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:401` | Yes |
| PAID-1 installs the access adapter when Runtime gets its provider registry | wired `set_access_gate` at `elastos/crates/elastos-server/src/runtime.rs:3557` | Yes |
| PAID-1 checks the rights of a paid app before compilation | wired `enforce_capsule_access_gate` at `elastos/crates/elastos-server/src/runtime.rs:6004` | Yes. A resident start by CID checks it at `runtime.rs:7126`. |
| Protected playback prepares a signed receipt for the first segment | wired `prepare_runtime_viewer_play_receipt` at `elastos/crates/elastos-server/src/protected_content_runtime/viewer.rs:3717` | Yes for Runtime. Content and custody helpers require explicit installation. |
| ID-1 checks whether the build permits agent launches | wired `require_build` at `elastos/crates/elastos-server/src/agent_admission.rs:300` | Yes. The default build refuses at `agents.rs:143-145,1653-1654`. |
| ID-1 checks a stored signing key after the feature check | wired `verify_agent_signing_key` at `elastos/crates/elastos-server/src/agent_admission.rs:350` | Yes on Unix. Reaching this call requires `prototype-agents`, off by default. |
| ID-1 passes `actor_did` from `AdmissionContext` to the guest and binds principal grants | not yet wired — `agent_admission.rs:133` discards the DID and the ordinary grant passes `None` (U14) | Yes for the field and optional token support in `elastos-runtime/src/capability/manager.rs:277` |
| ID-1 signs outgoing messages with `sign_agent_envelope` | not yet wired — `agent_signing_key.rs:445` checks the function type without invoking it (U14) | Yes for the helper at `agent_signing_key.rs:417`. Non-Unix builds refuse signing. |
| SEC-ENC recovers abandoned slots under the host lock | wired `recover_abandoned_enclaves` at `elastos/crates/elastos-server/src/host_lock.rs:214` | Yes on supported hosts |
| SEC-ENC creates the host guard and `EnclaveManager` | wired `start_host_enclaves` at `elastos/crates/elastos-server/src/gateway_cmd.rs:174` | Yes. Also `gateway_cmd.rs:277` and primary `serve_cmd.rs:66`. Constructor at `enclave/mod.rs:36`. |
| SEC-ENC closes slots when the host stops | wired `shutdown_host_enclaves` at `elastos/crates/elastos-server/src/gateway_cmd.rs:248` | Yes. Also `gateway_cmd.rs:530` and `serve_cmd.rs:616`. |
| SEC-ENC gives a visitor of a hosted Home storage that ends with the visit | wired `create_enclave` at `elastos/crates/elastos-server/src/enclave/bridge.rs:83` | Yes on supported hosts. File calls go there from `resource_bridge.rs:4380`. |
| SEC-NSU closes the setup key during owner setup | wired `close_setup_key` at `elastos/crates/elastos-server/src/auth.rs:2727` | Yes. Existing state is checked at `auth.rs:4921`. |
| SEC-NSU clears the owner claim cookie after registration | wired `clear_owner_claim_cookie` at `elastos/crates/elastos-server/src/api/auth_gateway.rs:707` | Yes. The identity handler also clears it at `api/handlers/identity.rs:305`. |
| SEC-NSU wraps the recovery key on owner request | wired `wrap` at `elastos/crates/elastos-server/src/api/home_lock_gateway.rs:181` | Yes on Unix with default `passphrase-unlock` |
| SEC-NSU unlocks the wrapped Home key | wired `open` at `elastos/crates/elastos-server/src/api/home_lock_gateway.rs:194` | Yes on Unix with default `passphrase-unlock` |
| SEC-NSU checks remaining sessions after sign-out | wired `check_sessions` at `elastos/crates/elastos-server/src/api/auth_gateway.rs:1233` | Yes on Unix |
| SEC-NSU locks the Home key vault | wired `lock_and_record` at `elastos/crates/elastos-server/src/api/home_lock_gateway.rs:155` | Yes on Unix. This limits access to the vault. |
| SEC-NSU binds object reads to the supplied key | not yet wired — the envelope store and access classification run only in fixtures (U09) | No. `object_store.rs:250` and `object_authority.rs:62` use `cfg(all(test, unix))`. |
| SEC-NSU extends Home lock to Wallet keys and active apps | not yet wired — the vault lock at `home_key_custody.rs:384-389` has narrower scope (U10) | No combined lock path |
| BUS-2 resolves a guest message recipient to a device | wired `resolve` at `elastos/crates/elastos-server/src/collaboration_direct_messages/app_inbox.rs:399` | Yes. The app's call comes from its worker through `app_bus.rs`. |
| WEB-1 checks the owner's list of allowed hosts for hosted model calls | wired `check_allowed` at `elastos/crates/elastos-server/src/api/model_provider_egress.rs:510` | Yes on Linux and macOS. Only macOS starts this listener (`server_infra.rs:2079-2081`). Without a saved list every host is refused (`carrier_www.rs:147-173`). |
| BUS-2 validates gateway settings at node startup | wired `load_from_data_dir` at `elastos/crates/elastos-server/src/carrier.rs:2434` | Yes. This reads local TOML. |
| WEB-1 requires an owner-approved, signed gateway policy | not yet wired — startup checks configuration without a signed envelope (U16) | No signature requirement |
| Peer service checks the installed capsule before starting its helper | wired `verify_installed_release_capsule` at `elastos/crates/elastos-server/src/carrier_service.rs:285` | Yes |
| Peer transport keeps staged library providers out of ordinary process starts | wired `stored_bundle_is_carrier_library` at `elastos/crates/elastos-server/src/provider_install.rs:2454` | Yes for classification. Dynamic loading is deferred beyond this release. |
| SEC-AUD serves bounded content streams | wired `serve` at `elastos/crates/elastos-server/src/carrier.rs:3186` | Yes |
| SEC-AUD streams ordinary whole-object fetches | not yet wired — the streaming client has only test callers (U05) | Yes for `request_content_stream` in `carrier_content_stream.rs:160` |
| UPG-1 checks archive records for explicit rollback | wired `validate_rollback_archive_records` at `elastos/crates/elastos-server/src/update.rs:1420` | Yes |
| UPG-1 recovers an interrupted update during restart | wired `pending_restart_recovery` at `elastos/crates/elastos-server/src/update_controller.rs:229` | Yes |
| UPG-1 waits for the candidate or restored Home to become ready | wired `wait_ready` at `elastos/crates/elastos-server/src/update_controller.rs:2552` | Yes |
| UPG-1 restores the previous release after a failed candidate start | wired `restore_for_restart` at `elastos/crates/elastos-server/src/update.rs:2131` | Yes for controller-managed updates. The previous start follows at line 2135. |
| CC-1 scaffolds a Bus v2 project | wired `init_bus2_capsule_in` at `elastos/crates/elastos-server/src/init_cmd.rs:5` | Yes |
| CC-2 builds a clean bundle and computes its CID | wired `assemble_clean_bundle` at `elastos/crates/elastos-server/src/build_cmd.rs:155` | Yes. Host path check at `build_cmd.rs:278`. |
| CC-1 signs a bundle CID with the publisher key | wired `sign_bundle` at `elastos/crates/elastos-server/src/trust_cmd.rs:60` | Yes |
| KIT-2 signs a record of the app and its parts during the build | wired `sign_validated_wasm` at `elastos/crates/elastos-server/src/build_cmd.rs:150` | Yes. Host path check of the parts at `build_cmd.rs:239`. |
| KIT-1 scaffolds the guest SDK in a reproducible build | not yet wired — the builder uses the single Bus v2 WIT file at `build_cmd.rs:27` (U17) | No. The guest SDK and the builder image are separate. |
| CC-1 serves the embedded preview through `dev_loader_router` | not yet wired — the CLI has no preview server to mount the router (U18) | Yes for the loader at `dev_loader.rs:48,99` via `lib.rs:104` |
| SEC-AUD verifies a signed internal review with `verify_signed_audit_record` | wired `verify_signed_audit_record` at `elastos/crates/elastos-server/src/security_cmd.rs:320` | Yes. `elastos security verify-audit` runs it. No signed review exists yet. |

PERF-1 measures performance (`scripts/perf1-gate.py`), E2E-1 records journeys
(`scripts/lib/e2e-journey-common.mjs`), and DEMO-RONG checks release claims
(`scripts/demo-rong-truth-check.mjs`). These checks run outside `elastos`.

Run `node --test scripts/demo-rong-truth-matrix.test.mjs` to check the calls
on the cited source lines. Review the surrounding build gates and the entry
point before changing a row to wired.
