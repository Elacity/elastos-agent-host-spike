# Which v3 paths does the release build use?

Home runs each app in a separate confined worker, and another worker compiles
it. The [release matrix](V3_TRUTH_IN_LABELING.md) describes
the product scope. This table traces calls in the default build and lists
the parts that have no caller.

Read each row as one operation. **Wired** names a call in the production
source under the conditions in the last column.
**Not yet wired** gives the missing step and its wiring unit. A source file
in that row holds the definition or the point where the path stops.
Paths in the caller column start at the repository root. Short Rust references
are relative to `elastos/crates/elastos-server/src/` unless a crate is named.

**In `elastos`** describes compilation for the default release target
(`.github/workflows/release-package.yml:595`, `elastos/crates/elastos-server/Cargo.toml:7-9,209-217`).
**Yes** includes library code compiled for that target. The linker can discard
unused code. **No** identifies a separate artifact, a test gate or an absent
implementation. Installed behavior requires separate evidence. The installer supports
Macs with Apple silicon and Linux 6.2 or newer on x86-64 and ARM64 with
Landlock enabled.

The [release matrix](V3_TRUTH_IN_LABELING.md#what-five-checks-prove-and-what-v3-still-asks)
defines the scope of these five checks.

- CORE-2: Neither the part of Home that talks to the browser nor the one that
  serves its pages holds a key.
- BUS-1: An app names each interface that it uses, with its version. Eight
  interfaces have a version of their own: core, screen, parts, messages, files,
  connections, commands and the pass of a paid app.
- BUS-2: An app reaches the apps of a person's contacts and nobody else: it sends
  messages, and it asks one of their apps a question and gets the answer. It names
  the person, never a computer. A question requires the other app to be open.
  A message can wait for the app to open.
- CC-1: A script takes a developer's steps from a new app to its preview in less
  than 10 minutes. The app library comes with each project and is not published
  yet.
- CC-3: An app that one Home publishes is found, installed and updated on
  another Home, and so is a service: a helper program of another person, in a
  box of its own after a yes.

| What it does | Production caller | In `elastos` |
| --- | --- | --- |
| CORE-2 opens browser Home and checks the installation marker | wired `require_legacy_home_launch` at `elastos/crates/elastos-server/src/update_controller.rs:1277` | Yes on Unix. A managed root requires the system service (`update_controller.rs`). Until that service exists, the installer refuses `--managed`, and the refusal names the way back. |
| CORE-2 lets a process without keys talk to the browser | wired `open` at `elastos/crates/elastos-server/src/api/gateway_server.rs:538` | Yes on Linux and macOS, for `elastos home --browser` and for each Home of a household. `elastos gateway` and `elastos serve` keep one process. |
| CORE-2 keeps the keys of a Home in a process of their own | wired `start` at `elastos/crates/elastos-server/src/gateway_entry.rs:55` | Yes on Unix, for `elastos home --browser` and for each Home of a household. Home runs the code of every page and asks this process to sign, to seal for another Home, to open a person's files and to start the helpers that need a key: a closed list of questions, `key_keeper/mod.rs`. Home still opens the key of its app permissions, `server_infra.rs`. No system wall keeps it from the key files. |
| CORE-2 hands the gateway a public identity from a separate authority | not yet wired — only fixtures connect `ManagedStartup` to the startup channel and prepare managed files (U02) | No. `server_infra.rs` and `localhost_file_migration.rs` use `cfg(all(test, unix))`. The message types compile via `lib.rs`. |
| SEC-CON starts Wallet with its admitted rights | wired `spawn_confined` at `elastos/crates/elastos-server/src/server_infra.rs:575` | Yes on supported hosts |
| SEC-CON starts the DID provider with its admitted rights | wired `spawn_confined` at `elastos/crates/elastos-server/src/server_infra.rs:1711` | Yes on supported hosts |
| SEC-CON limits file access for localhost, object and chain | wired `spawn_path_allow` at `elastos/crates/elastos-server/src/server_infra.rs:628` | Yes on Unix. Other call sites and a separate chain start are in `server_infra.rs`. |
| SEC-CON-1 confines the model provider on macOS | wired `spawn_confined_model` at `elastos/crates/elastos-server/src/server_infra.rs:2263` | Yes on macOS |
| SEC-CON-1 confines the model provider on Linux | wired `spawn_confined_model` at `elastos/crates/elastos-server/src/server_infra.rs:2263` | Yes on Linux, by the same call |
| SEC-CON-1 starts the separate inference engine under Runtime control | wired `start` at `elastos/crates/elastos-runtime/src/provider/engine_owner.rs:616` | Yes on supported hosts. The engine is a separate executable. |
| SEC-CON recovers verified provider copies at host startup | wired `recover_verified_copies` at `elastos/crates/elastos-server/src/host_lock.rs:243` | Yes on macOS and Linux |
| SEC-CON-2 applies confinement to operator IPFS commands | wired `spawn_ipfs` at `elastos/crates/elastos-server/src/main.rs:2387` | Yes on supported hosts. The content registry uses the same start in `main.rs`. |
| SEC-CON-2 applies confinement to the tunnel command | wired `spawn_tunnel` at `elastos/crates/elastos-server/src/main.rs:2427` | Yes on supported hosts |
| SEC-ENC captures host trust at startup | wired `capture_host_trust_at_startup` at `elastos/crates/elastos-server/src/server_infra.rs:1798` | Yes |
| CORE-1 checks installed browser assets before serving them | wired `admit_browser_capsule_page` at `elastos/crates/elastos-server/src/api/browser_capsules.rs:430` | Yes |
| CORE-1 verifies the local Browser VM image when selected | wired `verified_launch_image` at `elastos/crates/elastos-server/src/api/gateway_browser_engine.rs:79` | Yes. The VM image is separate. |
| CORE-1 checks the files and dependencies acquired by the supervisor | wired `verify_acquired_capsule_closure` at `elastos/crates/elastos-server/src/supervisor.rs:824` | Yes |
| CORE-1 checks the bundle signature against current trust before staging | wired `check_bundle_signature` at `elastos/crates/elastos-server/src/bundle_admission.rs:900` | Yes |
| CORE-1 checks pinned dependencies before writing a staged bundle | wired `close_staged_bundle` at `elastos/crates/elastos-server/src/runtime.rs:4325` | Yes |
| KIT-2 checks the schema, creator and entry digest of a supplied module record | wired `admit_module_record` at `elastos/crates/elastos-server/src/bundle_admission.rs:2567` | Yes |
| KIT-2 verifies the module signature and the app's parts | wired `admit_entrypoint_records` at `elastos/crates/elastos-server/src/bundle_admission.rs:2320` | Yes. Every admission in `bundle_admission.rs` checks the record and hands the parts on. |
| KIT-2 gives a starting app its checked parts | wired `set_module_bundle` at `elastos/crates/elastos-server/src/runtime.rs:6513` | Yes. A start by CID does so in `runtime.rs` too. |
| APP-4 routes standalone preview approvals through the gateway Inbox | wired `preview_inbox` at `elastos/crates/elastos-server/src/main.rs:1777` | Yes. The CLI checks Unix support with `PREVIEW_INBOX_SUPPORTED` in `main.rs`. |
| APP-4 gives a sealed viewer the game or file it was opened with, and the saved games of its person | wired `bind_viewer` at `elastos/crates/elastos-server/src/runtime.rs:6579` | Yes. Media Viewer is installed only when asked for. |
| APP-4 validates dependency pins in the manifest | wired `validate_pins` at `elastos/crates/elastos-common/src/manifest.rs:998` | Yes |
| APP-4 hands Home's words to the sealed Terminal view | wired `home_view` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:476` | Yes. The view asks for no right (`capsules/home-cli/src/view/lib.rs`), and Home's page does what a person presses (`capsules/home/browser/home-view-frame.js`). |
| NS-1 recognizes local service names during bundle admission | wired `parse_local_service_uri` at `elastos/crates/elastos-server/src/bundle_admission/resources.rs:58` | Yes |
| APP-4 tells the sealed desktop view what happened on its page | wired `tell_desk` at `elastos/crates/elastos-server/src/api/routes.rs:426` | Yes, when a person chose New Desktop in System. The view asks for no right (`capsules/home-desk/src/lib.rs`), and Home takes only a scene of the closed interface ([New Desktop](HOME_DESK.md)). |
| NS-1 uses the same local service name for grants and dispatch | wired `canonical_resource_name` at `elastos/crates/elastos-server/src/resource_bridge.rs:4545` | Yes. An old `elastos://` name of a local service becomes its `localhost://` name there. |
| BUS-1 checks interface pins in the common manifest parser | wired `validate_modular_wit_shape` at `elastos/crates/elastos-common/src/manifest.rs:1329` | Yes |
| BUS-1 writes the interfaces a new app uses into its manifest | wired `interfaces` at `elastos/crates/elastos-server/src/init.rs:57` | Yes. `capsule renew` does it for an older project at `app_library.rs`. |
| BUS-1 holds a build to the interfaces its manifest names | wired `componentize_core` at `elastos/crates/elastos-server/src/build_cmd.rs:468` | Yes. Install and start check the same names again. |
| BUS-1 links an app to the interfaces it pins | wired `prepare` at `elastos/crates/elastos-compute/src/providers/component/worker.rs:364` | Yes, in the app's worker. Admission checks the same pins first. |
| BUS-2 enforces the Bus v1 cutoff at component admission | wired `enforce_bus_v1_sunset_for_today` at `elastos/crates/elastos-server/src/component.rs:184` | Yes |
| CC-3 stages a provider for owner approval | wired `stage_provider` at `elastos/crates/elastos-server/src/stage_cmd.rs:266` | Yes. Grant storage requires Unix. |
| CC-3 shows pending provider requests in Inbox | wired `pending_cards` at `elastos/crates/elastos-server/src/api/gateway_inbox.rs:240` | Yes |
| CC-3 starts approved providers with confinement | wired `spawn_confined` at `elastos/crates/elastos-server/src/provider_install.rs:2195` | Yes on supported hosts |
| CC-3 judges a service of another publisher by its own maker's name | wired `of` at `elastos/crates/elastos-server/src/bundle_admission.rs:2565` | Yes. Only Unix stores and runs one. |
| CC-3 leads an app's question to that service | wired `answer_service_call` at `elastos/crates/elastos-server/src/resource_bridge.rs:5141` | Yes. In an installed Home the question passes Home's door (`api/home_door.rs`). |
| CC-3 watches for approvals and replacements while Home runs | wired `watch_updates` at `elastos/crates/elastos-server/src/gateway_cmd.rs:349` | Yes. See also `gateway_cmd.rs` and `serve_cmd.rs`. |
| CC-4 checks stored publisher revocations before admission | wired `check_bundle_not_revoked` at `elastos/crates/elastos-server/src/bundle_admission.rs:901` | Yes. Launch checks are in `runtime.rs`. |
| CC-4 stores new notices with `record_home_revocations` and stops affected apps | wired `record_home_revocations` at `elastos/crates/elastos-server/src/app_catalog_sync.rs:624` | Yes on Unix. The notices come from a catalog of a publisher the owner approved. |
| CC-4 asks the publishers of installed apps for withdrawals without a command | wired `watch_withdrawals` at `elastos/crates/elastos-server/src/api/gateway_server.rs:601` | Yes on Unix. At Home's start and then every hour. It installs no update. |
| CC-4 tells the owner about a new version from the same answer | wired `learned` at `elastos/crates/elastos-server/src/app_catalog_sync.rs:635` | Yes on Unix. Inbox and Marketplace show it. Only the owner's press on Update loads it. |
| KT3 starts an owner-selected resident by bundle CID | wired `start_resident_by_bundle` at `elastos/crates/elastos-server/src/api/routes.rs:1735` | Yes. This route is separate from the Home app list. |
| APP-2 selects typed frames for Bus v2 Components | wired `is_typed_frame_contract` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:914` | Yes. Documents declares `elastos:ui@0.2` in `capsules/documents/capsule.json`. The earlier People frame stays in the source for tests. The release uses `capsules/_next/people/capsule.json`. |
| APP-2 checks the selector for a Component launch other than Documents | wired `component_input` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:492` | Yes. Selectors alone do not convert a web app. |
| APP-2 remembers for whom Home opened an app of its release | wired `record_release_launch` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:1505` | Yes on Unix. That record alone gives Home's own apps their rights, by `services_from_the_start` in `principal_did.rs`. No approval gives People's own right to another app. Any other app asks the person. |
| APP-2 sends People's and Chat's calls to the process that holds contacts and messages | wired `ask_home_or_own` at `elastos/crates/elastos-server/src/resource_bridge.rs:1404` | Yes on Unix. Home answers at `api/home_door.rs`. People, Chat and Inbox use the larger screen (`elastos:ui@0.3`). Home draws all three. |
| APP-2 answers an app's calls to Home's services in the process that holds the data | wired `answer` at `elastos/crates/elastos-server/src/api/gateway_app_services.rs:348` | Yes on Unix, for `contacts` and `profile`. The other services call the functions of Home's pages there. |
| CORE-3 compiles an app and its parts in a worker of its own, never in Home | wired `compile` at `elastos/crates/elastos-server/src/worker_load_home.rs:357` | Yes. The worker does it in `elastos-compute/src/providers/component/worker.rs`. The in-process compiler is reached in test builds only. |
| CORE-3 supplies the confined `elastos-component-worker` executable | wired `installed_component_digest` at `elastos/crates/elastos-server/src/worker_load_home.rs:510` | Separate binary. The signed release names it, setup installs it, and a missing or changed one refuses every app. |
| CORE-3 runs Bus v1 and v2 guests in the worker, and Home answers their calls | wired `run_app` at `elastos/crates/elastos-server/src/worker_load_home.rs:256` | Yes. Home's end is `WorkerBus` in `elastos-compute/src/providers/component/app_bus.rs`. Messages between people are such calls too. |
| CORE-3 launches every app of a Home in that worker | wired `app_provider` at `elastos/crates/elastos-server/src/main.rs:3105` | Yes on Unix. Other hosts refuse apps. |
| KIT-1 reads the resident frame for its principal | wired `resident_frame_body` at `elastos/crates/elastos-server/src/api/routes.rs:291` | Yes |
| KIT-1 delivers text, changes and button presses to a resident | wired `submit_v2_frame` at `elastos/crates/elastos-server/src/api/routes.rs:585` | Yes. Change and press use `api/routes.rs` too. |
| APP-1 maps archive operations to read and write permissions | wired `provider_operation_action` at `elastos/crates/elastos-server/src/resource_bridge.rs:4676` | Yes. Mappings in `provider_resource.rs`. |
| APP-1 looks a file up in Library before it notes that its person opened it with Archive | wired `is_theirs` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:1214` | Yes on Unix. The record ends with the sign-in, `api/opened_archives.rs`. |
| APP-1 takes Archive's questions about that file to the process that has it | wired `ask_about_archive` at `elastos/crates/elastos-server/src/resource_bridge.rs:1543` | Yes on Unix. It is one of the calls in `api/home_door.rs`. |
| APP-1 notes that a person confirmed on Home's page that files are copied out, before the app hears of it | wired `noting_yes` at `elastos/crates/elastos-server/src/api/gateway_screen.rs:276` | Yes on Unix. It counts in the window where the person gave it. An answer other than “ok” takes it back. |
| APP-3 serves the Assistant workspace through the Bus | wired `bus_assistant_workspace` at `elastos/crates/elastos-server/src/resource_bridge.rs:5036` | Yes. The earlier page of the Assistant uses it. The sealed Assistant that a release packs asks its service of Home. |
| APP-3 starts the sealed apps of a release as its publisher signed them | wired `record_release_launch` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:1505` | Yes on Unix. A release packs Library, Marketplace and Assistant sealed. Sharing is a section of System. |
| APP-3 answers what a person shares, for that app alone | wired `answer_sharing` at `elastos/crates/elastos-server/src/api/home_door.rs:574` | Yes on Unix. The app's process passes the call on at `resource_bridge.rs`. |
| APP-3 answers the System app with how its Home is set up, for that app alone | wired `answer_system` at `elastos/crates/elastos-server/src/api/home_door.rs:582` | Yes on Unix. System opens as a sealed app, and as Home's own page where the app does not start. |
| APP-3 opens Home's own page for passkeys, the Recovery Kit and updates without the app | wired `is_wanted` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:289` | Yes. The page is in Home's package, `capsules/home/browser/settings`. |
| Home binds the launch token to the executable actor | wired `require_carried_home_launch_token` at `elastos/crates/elastos-server/src/api/gateway_home_runtime.rs:636` | Yes |
| PAID-1 installs the access adapter when Runtime gets its provider registry | wired `set_access_gate` at `elastos/crates/elastos-server/src/runtime.rs:3714` | Yes |
| PAID-1 checks the rights of a paid app before compilation | wired `enforce_capsule_access_gate` at `elastos/crates/elastos-server/src/runtime.rs:6384` | Yes. A resident start by CID checks it in `runtime.rs` too. |
| PAID-1 checks the pass of the person who installs a paid app | wired `check_pass` at `elastos/crates/elastos-server/src/runtime.rs:7192` | Yes. Without a person, as in a refresh, a paid app is not installed. |
| Protected playback prepares a signed receipt for the first segment | wired `prepare_runtime_viewer_play_receipt` at `elastos/crates/elastos-server/src/protected_content_runtime/viewer.rs:3485` | Yes for Runtime. Content and custody helpers require explicit installation. |
| ID-1 checks whether the build permits agent launches | wired `require_build` at `elastos/crates/elastos-server/src/agent_admission.rs:306` | Yes. Agents are in the default build, and off in every Home until its owner turns them on. |
| SEC-ENC recovers abandoned slots under the host lock | wired `recover_abandoned_enclaves` at `elastos/crates/elastos-server/src/host_lock.rs:248` | Yes on supported hosts |
| SEC-ENC creates the host guard and `EnclaveManager` | wired `start_host_enclaves` at `elastos/crates/elastos-server/src/gateway_cmd.rs:284` | Yes. Also `gateway_cmd.rs` and primary `serve_cmd.rs`. Constructor in `enclave/mod.rs`. |
| SEC-ENC closes slots when the host stops | wired `shutdown_host_enclaves` at `elastos/crates/elastos-server/src/gateway_cmd.rs:392` | Yes. Also `gateway_cmd.rs` and `serve_cmd.rs`. |
| SEC-ENC gives a visitor of a hosted Home storage that ends with the visit | wired `create_enclave` at `elastos/crates/elastos-server/src/enclave/bridge.rs:83` | Yes on supported hosts. File calls go there from `resource_bridge.rs`. |
| SEC-NSU closes the setup key during owner setup | wired `close_setup_key` at `elastos/crates/elastos-server/src/auth.rs:2735` | Yes. Existing state is checked in `auth.rs`. |
| SEC-NSU clears the owner claim cookie after registration | wired `clear_owner_claim_cookie` at `elastos/crates/elastos-server/src/api/auth_gateway.rs:1131` | Yes. The identity handler also clears it in `api/handlers/identity.rs`. |
| ID-1 checks a stored signing key before an agent starts | wired `verify_agent_signing_key` at `elastos/crates/elastos-server/src/agent_admission.rs:357` | Yes on Unix |
| ID-1 runs an admitted agent under its own identity, for its program and its grants | wired `from_admission` at `elastos/crates/elastos-server/src/runtime.rs:5766` | Yes. An app learns the identity of its person only after they allow it. |
| ID-1 signs each plan that an agent hands in | wired `sign_agent_envelope` at `elastos/crates/elastos-server/src/api/gateway_inspect_actions/agent_plan.rs:261` | Yes on Unix. Home checks the signature at the approval and again before the step runs. |
| ID-1 lets an app of the release run as an agent when the key of the release says so | wired `agent_app_signer` at `elastos/crates/elastos-server/src/agent_admission.rs:518` | Yes on Unix. Without that statement the app needs the same key's signature in its manifest. |
| APP-1 shows the owner the screen of a running agent | wired `agent_screen` at `elastos/crates/elastos-server/src/api/gateway_agents.rs:644` | Yes. System asks for it while the screen is open. |
| BUS-1 lists the names in an app's own folder and removes one file there | wired `answer` at `elastos/crates/elastos-server/src/resource_bridge.rs:5625` | Yes. The app's typed calls (`component/files.rs`) come here with the grant that `core/providers` needs too. |
| BUS-2 hands an app its question from a contact and waits for the answer | wired `wait_for_an_app` at `elastos/crates/elastos-server/src/collaboration_direct_messages/app_calls.rs:593` | Yes on Unix. The app that asks and the app that answers reach it through `api/home_door.rs`. |
| SEC-NSU wraps the recovery key on owner request | wired `wrap` at `elastos/crates/elastos-server/src/api/home_lock_gateway.rs:662` | Yes on Unix with default `passphrase-unlock` |
| SEC-NSU unlocks the wrapped Home key and the wallet with it | wired `open_home_wallet` at `elastos/crates/elastos-server/src/api/home_lock_gateway.rs:720` | Yes on Unix with default `passphrase-unlock` |
| SEC-NSU lets the key store of the computer open Home beside the passphrase | wired `let_open` at `elastos/crates/elastos-server/src/api/home_key_store_gateway.rs:290` | Yes on macOS and Linux, off until the owner turns it on. The process that keeps the keys does it, `key_keeper/keep.rs`. |
| SEC-NSU opens Home with the key that the key store gave back | wired `open_home` at `elastos/crates/elastos-server/src/api/home_key_store_gateway.rs:233` | Yes on macOS and Linux, after a passkey sign-in. The process that keeps the keys asks the store. |
| SEC-NSU gives an open Home another passphrase | wired `set_new_passphrase` at `elastos/crates/elastos-server/src/api/home_key_store_gateway.rs:545` | Yes on Unix with default `passphrase-unlock`. It takes the present passphrase, or a fresh passkey approval from an owner who no longer knows it. The process that keeps the keys does it. |
| SEC-NSU checks remaining sessions after sign-out | wired `lock_for_sign_out` at `elastos/crates/elastos-server/src/api/auth_gateway.rs:1865` | Yes on Unix. The sign-out is answered when the keys are closed. An app or the wallet that does not stop in 2 seconds goes on being stopped. |
| SEC-NSU locks the Home key vault and the wallet | wired `lock_under_gate` at `elastos/crates/elastos-server/src/api/home_lock_gateway.rs:600` | Yes on Unix |
| SEC-NSU binds object reads to the supplied key | wired `bind` at `elastos/crates/elastos-server/src/library.rs:1634` | Yes. The object helper takes the key with each request. |
| SEC-NSU stops the running apps when Home locks | wired `stop_apps` at `elastos/crates/elastos-server/src/wallet_key_custody.rs:153` | Yes on Unix |
| SEC-NSU puts the keys for online AI, the keys that sign apps and links, and Browser's disk under the lock at an unlock | wired `seal_what_is_readable` at `elastos/crates/elastos-server/src/wallet_key_custody.rs:448` | Yes on Unix. Browser's disk moves when Browser is closed and its engine can open a sealed disk. The process that keeps the keys seals and opens each of them. |
| SEC-NSU gives Browser the key of its disk | wired `key_for_launch` at `elastos/crates/elastos-server/src/api/gateway_browser_profile_lock.rs:30` | Yes on Unix. The Browser engine is a separate artifact and opens the disk. |
| SEC-NSU signs a command's file with the key of the open Home | wired `answer_command` at `elastos/crates/elastos-server/src/api/gateway_local_control.rs:283` | Yes on Unix |
| SEC-NSU opens a Home by itself after a restart when its owner chose that | wired `open_at_start` at `elastos/crates/elastos-server/src/api/server.rs:774` | Yes on Unix. Off by default. The process that keeps the keys puts the two halves together. |
| BUS-2 resolves a guest message recipient to a device | wired `resolve` at `elastos/crates/elastos-server/src/collaboration_direct_messages/app_inbox.rs:657` | Yes. The app's call comes from its worker through `app_bus.rs`. |
| WEB-1 checks the owner's list of allowed hosts for hosted model calls | wired `check_allowed` at `elastos/crates/elastos-server/src/api/model_provider_egress.rs:659` | Yes on Linux and macOS. Both start this listener (`server_infra.rs`). Without a saved list every host is refused (`carrier_www.rs`). |
| BUS-2 validates gateway settings at node startup | wired `load_from_data_dir` at `elastos/crates/elastos-server/src/carrier.rs:1902` | Yes. This reads local TOML. |
| WEB-1 requires an owner-approved, signed gateway policy | not yet wired — startup checks configuration without a signed envelope (U16) | No signature requirement |
| Peer service checks the installed capsule before starting its helper | wired `verify_installed_release_capsule` at `elastos/crates/elastos-server/src/carrier_service.rs:330` | Yes |
| Peer transport keeps staged library providers out of ordinary process starts | wired `stored_bundle_is_carrier_library` at `elastos/crates/elastos-server/src/provider_install/reconcile.rs:327` | Yes. CARRIER-1 loads them. |
| CARRIER-1 loads the connection module the owner chose, and only that one | wired `open_chosen` at `elastos/crates/elastos-server/src/connection_lines.rs:1057` | Yes on macOS, and on Linux in the Runtime that uses the system's glibc. The static Linux Runtime cannot load a library and says so in System (`connection_module.rs`, `SUPPORTED`). |
| CARRIER-1 checks the approved module again at each start | wired `approved_carrier_library` at `elastos/crates/elastos-server/src/connection_module.rs:423` | Yes. The loaded file is a private copy of the checked bytes. |
| CARRIER-1 reads what else the system would load with a module, and refuses before anything of it runs | wired `before_loading` at `elastos/crates/elastos-server/src/connection_module.rs:1007` | Yes. Names of libraries, folders to look in, and the settings of the start. The maker's Apple team counts from the first release that has one; none has yet. |
| CARRIER-1 lets a connection module check the Home that loads it | wired `introduce` at `elastos/crates/elastos-server/src/connection_module.rs:1027` | Yes, for a module that asks. It is no proof against a Home that cheats (`docs/CONNECTION_MODULE.md`). |
| CARRIER-1 saves the choice the owner confirmed in System | wired `choose` at `elastos/crates/elastos-server/src/api/gateway_home_connection.rs:147` | Yes. The way back to the built-in connection needs no passkey. |
| CARRIER-1 lets two owners swap an address for the module that comes with ElastOS | wired `ask` at `elastos/crates/elastos-server/src/api/gateway_home_connection.rs:207` | Yes, where a module can be loaded. The program brings Direct line inside it (`build_direct_line` in `scripts/publish-release.sh`). |
| SEC-AUD serves bounded content streams | wired `serve` at `elastos/crates/elastos-server/src/carrier.rs:3082` | Yes |
| SEC-AUD streams ordinary whole-object fetches | not yet wired — the streaming client has only test callers (U05) | Yes for `request_content_stream` in `carrier_content_stream.rs` |
| UPG-1 checks archive records for explicit rollback | wired `validate_rollback_archive_records` at `elastos/crates/elastos-server/src/update.rs:1477` | Yes |
| UPG-1 recovers an interrupted update during restart | wired `pending_restart_recovery` at `elastos/crates/elastos-server/src/update_controller.rs:443` | Yes |
| UPG-1 waits for the candidate or restored Home to become ready | wired `supervise_new_generation_until_ready` at `elastos/crates/elastos-server/src/update_controller.rs:2362` | Yes |
| UPG-1 restores the previous release after a failed candidate start | wired `auto_rollback_failed_generation` at `elastos/crates/elastos-server/src/update.rs:2291` | Yes for controller-managed updates |
| PERF-1 times and weighs the running Home against `elastos/perf-budgets.json` and says when a limit is lost | wired `watch` at `elastos/crates/elastos-server/src/api/gateway_server.rs:592` | Yes |
| PERF-1 tells a person what Home measured | wired `ask` at `elastos/crates/elastos-server/src/main.rs:2258` | Yes. `elastos speed` runs it, and System shows it. |
| CC-1 scaffolds a Bus v2 project | wired `init_bus2_capsule_in` at `elastos/crates/elastos-server/src/init_cmd.rs:51` | Yes |
| CC-2 builds a clean bundle and computes its CID | wired `assemble_clean_bundle` at `elastos/crates/elastos-server/src/build_cmd.rs:334` | Yes. Host path check: `scan_forbidden_host_paths` at `build_cmd.rs`. |
| CC-1 signs a bundle CID with the publisher key | wired `sign_bundle` at `elastos/crates/elastos-server/src/trust_cmd.rs:80` | Yes |
| KIT-2 signs a record of the app and its parts during the build | wired `sign_validated_wasm` at `elastos/crates/elastos-server/src/build_cmd.rs:323` | Yes. Host path check of the parts: `check_paths` at `build_cmd.rs`. |
| KIT-1 puts the app library into a new project and renews it | wired `renew` at `elastos/crates/elastos-server/src/init_cmd.rs:63` | Yes |
| CC-1 serves the embedded preview through `dev_loader_router` | wired `dev_loader_router` at `elastos/crates/elastos-server/src/dev_host.rs:373` | Yes. `elastos capsule dev` starts it. |
| SEC-AUD verifies a signed internal review with `verify_signed_audit_record` | wired `verify_signed_audit_record` at `elastos/crates/elastos-server/src/security_cmd.rs:432` | Yes. `elastos security verify-audit` runs it. No signed review exists yet. |

PERF-1 measures performance (`scripts/perf-gate.py`), also of a release on each
supported system each night (`.github/workflows/performance.yml`), and compares
single trials (`scripts/perf1-gate.py`), E2E-1 records journeys
(`scripts/lib/e2e-journey-common.mjs`), and DEMO-RONG checks release claims
(`scripts/demo-truth-check.mjs`). These checks run outside `elastos`.
The demo keeps its existing check ID for compatibility with acceptance records.

Run `node --test scripts/demo-truth-matrix.test.mjs` to check the calls
on the cited source lines. Review the surrounding build gates and the entry
point before changing a row to wired.
