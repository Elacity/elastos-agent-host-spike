#!/usr/bin/env python3
"""Flag new or expanded persisted Serialize+Deserialize deny_unknown_fields types across elastos-server."""

from __future__ import annotations

import argparse
from collections.abc import Iterable, Mapping
from pathlib import Path
import re
import sys

SCRIPT_DIR = Path(__file__).resolve().parent
ROOT = SCRIPT_DIR.parent
sys.path.insert(0, str(SCRIPT_DIR / "lib"))

from rust_source_scan import iter_rust_prod_files, non_test_lines  # noqa: E402

JSON_LITERAL_RE = re.compile(r'"[^"\n]*\.json"')
TYPE_DECL_RE = re.compile(r"\b(?:pub(?:\([^)]*\))?\s+)?(?:struct|enum)\s+([A-Za-z0-9_]+)")
FIELD_RE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*:")
IDENT_RE = re.compile(r"\b[A-Za-z_][A-Za-z0-9_]*\b")

# Carrier RPC / wire response structs that live alongside unrelated .json paths
# and never write to disk; new optional fields are caller-gated for compatibility.
WIRE_ONLY_EXEMPTIONS: set[tuple[str, str]] = {
    ('elastos/crates/elastos-server/src/custody_node_card.rs', 'NodeCardAnswer'),
    # Questions and answers between two processes of one Home, which one release brings together.
    ('elastos/crates/elastos-server/src/key_keeper/mod.rs', 'Answer'),
    ('elastos/crates/elastos-server/src/key_keeper/mod.rs', 'FileName'),
    ('elastos/crates/elastos-server/src/key_keeper/mod.rs', 'How'),
    ('elastos/crates/elastos-server/src/key_keeper/mod.rs', 'KeyStoreStep'),
    ('elastos/crates/elastos-server/src/key_keeper/mod.rs', 'Question'),
    ('elastos/crates/elastos-server/src/key_keeper/mod.rs', 'Seals'),
    ('elastos/crates/elastos-server/src/key_keeper/mod.rs', 'WalletFrom'),
    ('elastos/crates/elastos-server/src/key_keeper/mod.rs', 'What'),
    ('elastos/crates/elastos-server/src/key_keeper/wire.rs', 'Refusal'),
    ('elastos/crates/elastos-server/src/home_key_slot.rs', 'State'),
    ('elastos/crates/elastos-server/src/home_secrets/signing.rs', 'Answer'),
    ('elastos/crates/elastos-server/src/home_secrets/signing.rs', 'Request'),
    ('elastos/crates/elastos-server/src/api/home_door.rs', 'Answer'),
    ('elastos/crates/elastos-server/src/abilities.rs', 'Elsewhere'),
    ('elastos/crates/elastos-server/src/api/home_lock_gateway.rs', 'HomeLockStatus'),
    ('elastos/crates/elastos-server/src/runtime.rs', 'LaunchSelector'),
    ('elastos/crates/elastos-server/src/api/gateway_chat_app.rs', 'Shown'),
    ('elastos/crates/elastos-server/src/api/gateway_system_app.rs', 'Change'),
    # What a phone and a page hold while they are connected. It stays in memory.
    ('elastos/crates/elastos-server/src/api/gateway_phone_wallet.rs', 'News'),
    ('elastos/crates/elastos-server/src/api/gateway_phone_wallet_requests.rs', 'Asked'),
    ('elastos/crates/elastos-server/src/api/gateway_phone_wallet_requests.rs', 'Purpose'),
    ('elastos/crates/elastos-server/src/api/gateway_phone_wallet_requests.rs', 'Window'),
    # Said from one Home to another. An answer that somebody signed says only what its reader knows.
    ('elastos/crates/elastos-server/src/collaboration_direct_messages/numbers.rs', 'NumberAsk'),
    ('elastos/crates/elastos-server/src/person_move/wire.rs', 'Question'),
    ('elastos/crates/elastos-server/src/sealed/letter.rs', 'Letter'),
    ('elastos/crates/elastos-server/src/paid_witness.rs', 'Question'),
    ('elastos/crates/elastos-server/src/paid_witness.rs', 'WitnessSaid'),
    ('elastos/crates/elastos-server/src/paid_witness.rs', 'Yes'),
}

# Baseline reachable Serialize + Deserialize + deny_unknown_fields types at origin/develop
# (a5a115a1d) mapped to their baseline top-level field sets so neither new strict
# store types nor new fields on existing strict store structs can break Undo/downgrade.
# 3.0's own types are here as they were when the official 2.1 line was joined: Undo from
# 3.0 goes only to releases that know them.
BASELINE_ALLOWLIST: dict[tuple[str, str], frozenset[str]] = {
    ('elastos/crates/elastos-server/src/agent_signing_key.rs', 'AgentSigningKeyBundleV1'): frozenset({'agent_did', 'agent_id', 'created_at', 'schema', 'signing_seed_hex'}),
    ('elastos/crates/elastos-server/src/agents.rs', 'AgentView'): frozenset({'active', 'agent_did', 'agent_host', 'agent_id', 'created_at', 'display_name', 'retired_at'}),
    ('elastos/crates/elastos-server/src/api/capsule_inventory/preparation.rs', 'KeptStage'): frozenset({'bytes', 'kept_at', 'operation_id'}),
    ('elastos/crates/elastos-server/src/api/capsule_inventory/preparation.rs', 'ModelActivation'): frozenset({'engine_receipt_sha256', 'entrypoint', 'offer'}),
    ('elastos/crates/elastos-server/src/api/capsule_inventory/preparation.rs', 'ModelRetirement'): frozenset({'admission_id', 'operation_id', 'phase', 'reclaim_principal'}),
    ('elastos/crates/elastos-server/src/api/capsule_inventory/preparation.rs', 'PreparationInventory'): frozenset({'kept_stage', 'pruned_issued_floor_ms', 'records', 'retention_claims', 'retirement', 'schema'}),
    ('elastos/crates/elastos-server/src/api/capsule_inventory/preparation.rs', 'PreparationRecord'): frozenset({'activation', 'activation_pending', 'admission_id', 'cancel_requested', 'catalog_head_cid', 'completed_bytes', 'created_at', 'expires_at', 'failure_phase', 'index_bytes', 'operation_id', 'package_cid', 'request_binding', 'reserved_bytes', 'settled_at', 'state', 'total_bytes'}),
    ('elastos/crates/elastos-server/src/api/capsule_inventory/preparation.rs', 'RetentionClaim'): frozenset({'cid', 'principal'}),
    ('elastos/crates/elastos-server/src/api/capsule_inventory/preparation.rs', 'RetirementPhase'): frozenset(),
    ('elastos/crates/elastos-server/src/api/gateway.rs', 'WalletPricePolicy'): frozenset({'approved_at', 'approved_by_principal_id', 'external_http_approved', 'schema', 'source'}),
    ('elastos/crates/elastos-server/src/api/gateway_assistant.rs', 'AssistantWorkspace'): frozenset({'draft', 'revision', 'schema', 'selected_model_cid', 'selected_offer_id', 'sessions'}),
    ('elastos/crates/elastos-server/src/api/gateway_assistant.rs', 'AssistantWorkspaceMessage'): frozenset({'content', 'role', 'run_id'}),
    ('elastos/crates/elastos-server/src/api/gateway_assistant.rs', 'AssistantWorkspaceMessageRole'): frozenset(),
    ('elastos/crates/elastos-server/src/api/gateway_assistant.rs', 'AssistantWorkspaceSession'): frozenset({'id', 'messages', 'mode', 'pinned', 'title'}),
    ('elastos/crates/elastos-server/src/api/gateway_assistant_workspace_v2.rs', 'StoredWorkspace'): frozenset({'document', 'legacy', 'migration_revision', 'revision', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_internet.rs', 'Consent'): frozenset(),
    ('elastos/crates/elastos-server/src/api/gateway_browser_internet.rs', 'InternetOwner'): frozenset({'principal_id', 'proof_binding_id'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_remote.rs', 'ConsumerBinding'): frozenset({'adapter_id', 'browser_instance', 'cleanup_pending', 'dispatch_started', 'generation', 'grant', 'owner_launch_id', 'page_id', 'preparation_closed', 'prepared', 'principal_id', 'reservation', 'retry_after', 'selection_id', 'stream_cleanup', 'stream_id', 'terminal_retirement'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_remote.rs', 'PreparationCancellation'): frozenset({'generation', 'grant_id', 'page_id', 'principal_id', 'requester_endpoint', 'retain_until'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_remote.rs', 'ProfilePlacement'): frozenset({'peer', 'principal_id'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_sessions.rs', 'BrowserCleanupHandle'): frozenset({'id', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_sessions.rs', 'BrowserDurableOwnership'): frozenset({'browser_page', 'engine_cleanup', 'schema', 'service_selection', 'stream_cleanup'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_sessions.rs', 'BrowserEngineCleanup'): frozenset({'browser_instance', 'cleanup_id', 'engine', 'engine_adapter', 'engine_protocol_version', 'engine_provider', 'engine_route_provider', 'generation', 'owner_launch_id', 'page_id', 'principal_id', 'provider_cleanup', 'stream_id', 'transport_authority'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_sessions.rs', 'BrowserEngineTerminalProof'): frozenset({'effects', 'engine', 'engine_adapter', 'engine_protocol_version', 'engine_provider', 'engine_route_provider', 'generation', 'provider_binding_sha256', 'stream_id', 'transport_scoped'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_sessions.rs', 'BrowserLaunchReconciliation'): frozenset({'browser_instance', 'cleanup_id', 'dispatch_state', 'engine_route_provider', 'generation', 'owner_launch_id', 'principal_id', 'schema', 'selected_engine_adapter', 'service_selection', 'stream_cleanup', 'stream_id', 'transport_authority'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_sessions.rs', 'BrowserLaunchReservation'): frozenset({'cleanup_id', 'engine_route_provider', 'generation', 'id', 'page_id', 'scope', 'selected_engine_adapter', 'vm_id'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_sessions.rs', 'BrowserReapedPageTombstone'): frozenset({'browser_instance', 'cleanup_id', 'owner_launch_ids', 'page_id', 'principal_id', 'profile_durability', 'reaped_at_unix_ms', 'schema', 'terminal_kind', 'terminal_proof'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_sessions.rs', 'BrowserServiceSelection'): frozenset({'engine_id', 'exit_id', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_browser_sessions.rs', 'BrowserStreamCleanup'): frozenset({'principal_id', 'stream_id'}),
    ('elastos/crates/elastos-server/src/api/gateway_home_agent.rs', 'HomeAgentWorkspace'): frozenset({'document', 'revision', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_home_agent.rs', 'HomeAgentWorkspacePutRequest'): frozenset({'document', 'if_revision', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_home_cli_mint.rs', 'BeginResult'): frozenset({'expires_at', 'options', 'request_id', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_home_system.rs', 'HomeAppearancePreferences'): frozenset({'accent', 'accent_custom', 'dock_auto_hide', 'focus_mode', 'revision', 'schema', 'sounds', 'theme'}),
    ('elastos/crates/elastos-server/src/api/gateway_home_system.rs', 'HomeEventsResponse'): frozenset({'cursor', 'events', 'keepalive', 'retry_after_ms', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_home_system.rs', 'HomePeopleDiscoverySummary'): frozenset({'configured', 'discovered_count', 'discovered_peers', 'enabled', 'expires_at', 'remaining_seconds', 'remote_visibility_may_remain_until', 'remote_visibility_remaining_seconds', 'request_count', 'schema', 'status', 'status_message'}),
    ('elastos/crates/elastos-server/src/api/gateway_home_system.rs', 'ServicesOfferUpdateRequest'): frozenset({'model_offer_id', 'model_offer_revision', 'offer_id', 'section', 'selected', 'terms_ack'}),
    ('elastos/crates/elastos-server/src/api/gateway_home_token.rs', 'HomeLaunchContext'): frozenset({'authority_actor', 'executable_actor', 'schema', 'selected_resource'}),
    ('elastos/crates/elastos-server/src/api/gateway_home_token.rs', 'HomeLaunchTokenEnvelope'): frozenset({'payload', 'signature', 'signer_did'}),
    ('elastos/crates/elastos-server/src/api/gateway_home_token.rs', 'HomeLaunchTokenPayload'): frozenset({'exp', 'grant_id', 'iat', 'launch_context', 'launch_id', 'non_delegatable', 'principal_did', 'principal_id', 'proof_binding_id', 'renewal_nonce', 'schema', 'session_id'}),
    ('elastos/crates/elastos-server/src/api/gateway_models.rs', 'HomeActiveShellUpdate'): frozenset({'active'}),
    ('elastos/crates/elastos-server/src/api/gateway_models.rs', 'HomeDesktopObjectsSummary'): frozenset({'error', 'objects', 'schema', 'stale', 'uri'}),
    ('elastos/crates/elastos-server/src/api/gateway_models.rs', 'HomeServicesModelCatalogEntry'): frozenset({'id', 'revision', 'title'}),
    ('elastos/crates/elastos-server/src/api/gateway_models.rs', 'HomeServicesSummary'): frozenset({'available_local_offer_count', 'available_local_offers', 'available_remote_offer_count', 'available_remote_offers', 'capsule_contract', 'carrier_contract', 'contact_names', 'grant_model', 'local_offer_count', 'local_offers', 'model_catalogs', 'remote_offer_count', 'remote_offers', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_models.rs', 'HomeTargetKind'): frozenset(),
    ('elastos/crates/elastos-server/src/api/gateway_models.rs', 'PeopleContactRemoveRequest'): frozenset({'contact_id'}),
    ('elastos/crates/elastos-server/src/api/gateway_models.rs', 'WalletQrResponse'): frozenset({'svg'}),
    ('elastos/crates/elastos-server/src/api/gateway_passkey_step_up.rs', 'ConsumedPasskeyStepUp'): frozenset({'consumed_at', 'expires_at', 'operation', 'original_launch_id', 'principal_id', 'request_sha256', 'schema', 'session_id', 'step_up_id', 'token_sha256'}),
    ('elastos/crates/elastos-server/src/api/gateway_passkey_step_up.rs', 'PasskeyStepUpCancelRequest'): frozenset({'ceremony_id', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_passkey_step_up.rs', 'PasskeyStepUpCancelResponse'): frozenset({'ceremony_id', 'schema', 'status'}),
    ('elastos/crates/elastos-server/src/api/gateway_passkey_step_up.rs', 'PasskeyStepUpCompleteRequest'): frozenset({'ceremony_id', 'response', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_passkey_step_up.rs', 'PasskeyStepUpCompleteResponse'): frozenset({'expires_at', 'schema', 'step_up_token'}),
    ('elastos/crates/elastos-server/src/api/gateway_passkey_step_up.rs', 'PasskeyStepUpEnvelope'): frozenset({'payload', 'signature', 'signer_did'}),
    ('elastos/crates/elastos-server/src/api/gateway_passkey_step_up.rs', 'PasskeyStepUpPayload'): frozenset({'approving_passkey_id', 'exp', 'grant_id', 'iat', 'launch_context', 'non_delegatable', 'operation', 'original_launch_id', 'principal_id', 'proof_binding_id', 'request_sha256', 'schema', 'session_id', 'step_up_id'}),
    ('elastos/crates/elastos-server/src/api/gateway_passkey_step_up.rs', 'PendingPasskeyStepUp'): frozenset({'approving_passkey_id', 'ceremony_id', 'created_at', 'credential_id', 'credential_public_key_sha256', 'expires_at', 'grant_id', 'launch_context', 'non_delegatable', 'operation', 'original_launch_id', 'principal_id', 'proof_binding_id', 'request_sha256', 'rp_id', 'rp_origin', 'schema', 'session_id'}),
    ('elastos/crates/elastos-server/src/api/gateway_transaction_effects.rs', 'RuntimeTransactionEffect'): frozenset({'account_id', 'address', 'approval_expires_at', 'approval_reason', 'approval_request_id', 'approval_snapshot', 'authority', 'chain_namespace', 'completion_audit_completed', 'completion_error', 'created_at', 'effect_id', 'intent', 'network', 'projection_completed', 'receipt', 'request_binding', 'request_sha256', 'requested_audit_completed', 'schema', 'signed_result', 'signed_transaction', 'source', 'state', 'updated_at', 'wallet_binding', 'wallet_request_sha256', 'wallet_transaction_hash'}),
    ('elastos/crates/elastos-server/src/api/gateway_transaction_effects.rs', 'RuntimeTransactionEffectStore'): frozenset({'effects', 'principal_id', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_transaction_effects.rs', 'RuntimeTransactionWalletBinding'): frozenset(),
    ('elastos/crates/elastos-server/src/api/gateway_transaction_effects.rs', 'TransactionAuthorityBinding'): frozenset({'actor', 'grant_id', 'launch_id', 'principal_id', 'proof_binding_id', 'session_id'}),
    ('elastos/crates/elastos-server/src/api/gateway_update_notice.rs', 'Acknowledgement'): frozenset({'dismissed', 'read'}),
    ('elastos/crates/elastos-server/src/api/gateway_update_notice.rs', 'NoticeState'): frozenset({'accounts', 'background_checks', 'release_cid', 'schema'}),
    ('elastos/crates/elastos-server/src/api/gateway_walletconnect.rs', 'Consent'): frozenset({'at', 'capability', 'cleanup_pending', 'id', 'principal', 'proof', 'status'}),
    ('elastos/crates/elastos-server/src/api/gateway_web_access.rs', 'Allow'): frozenset({'hosts', 'step_up_token'}),
    ('elastos/crates/elastos-server/src/api/gateway_web_access.rs', 'Notice'): frozenset({'waiting_since'}),
    ('elastos/crates/elastos-server/src/api/home_lock_gateway.rs', 'HomeLockStatus'): frozenset({'kek_backend', 'later', 'legacy_plaintext_keys_present', 'lock_unfinished', 'locked', 'protection_stopped', 'wallet_closed'}),
    ('elastos/crates/elastos-server/src/api/model_provider_config.rs', 'StagedHostedKey'): frozenset({'key', 'provider'}),
    ('elastos/crates/elastos-server/src/api/model_provider_egress_decision.rs', 'ConnectionScope'): frozenset({'offer_id', 'origin', 'provider', 'revision', 'version'}),
    ('elastos/crates/elastos-server/src/api/model_provider_egress_decision.rs', 'DecisionFile'): frozenset({'decisions', 'schema'}),
    ('elastos/crates/elastos-server/src/api/model_provider_egress_decision.rs', 'EgressDecision'): frozenset({'connection', 'decided_at_ms', 'ended_at_ms', 'expires_at_ms', 'id', 'owner_proof_binding_id', 'requested_at_ms', 'requested_by_proof', 'scope', 'status'}),
    ('elastos/crates/elastos-server/src/api/model_provider_egress_decision.rs', 'EgressScope'): frozenset({'configuration_id', 'effect', 'method', 'offer_id', 'origin', 'payer', 'provider', 'purpose', 'recipient', 'url'}),
    ('elastos/crates/elastos-server/src/app_catalog.rs', 'AppCatalogPayload'): frozenset({'entries', 'published_at', 'publisher_did', 'revocations', 'schema', 'sequence'}),
    ('elastos/crates/elastos-server/src/app_catalog.rs', 'CatalogAppEntry'): frozenset({'archive_path', 'archive_sha256', 'archive_size', 'bundle_cid', 'bundle_signature_json', 'name', 'requires_cids', 'version'}),
    ('elastos/crates/elastos-server/src/app_catalog.rs', 'CatalogState'): frozenset({'envelope', 'sequence'}),
    ('elastos/crates/elastos-server/src/app_catalog.rs', 'PendingArchive'): frozenset({'bytes', 'name'}),
    ('elastos/crates/elastos-server/src/app_catalog_sync.rs', 'Cursor'): frozenset({'last_verified_sequence', 'publisher_did', 'sha256'}),
    ('elastos/crates/elastos-server/src/app_catalog_sync.rs', 'Store'): frozenset({'cursors', 'schema'}),
    ('elastos/crates/elastos-server/src/app_install.rs', 'InstalledAppRecord'): frozenset({'active_cid', 'active_version', 'app_name', 'approved_asks', 'declined_cid', 'install_number', 'pending_update', 'previous_cid', 'publisher_did', 'publisher_ticket', 'updated_at'}),
    ('elastos/crates/elastos-server/src/app_install.rs', 'Ledger'): frozenset({'_kept_data', '_kept_data_incomplete', 'apps', 'number', 'open_removals', 'pins', 'schema'}),
    ('elastos/crates/elastos-server/src/app_install.rs', 'PendingAppUpdate'): frozenset({'asks', 'cid', 'version'}),
    ('elastos/crates/elastos-server/src/app_install.rs', 'Removal'): frozenset({'app_name', 'install_number', 'publisher_did'}),
    ('elastos/crates/elastos-server/src/audit_record.rs', 'AuditFindingV1'): frozenset({'changed_code', 'id', 'regression_test', 'security', 'severity', 'status', 'tracking_issue'}),
    ('elastos/crates/elastos-server/src/audit_record.rs', 'AuditRecordError'): frozenset(),
    ('elastos/crates/elastos-server/src/audit_record.rs', 'AuditedSurfaceV1'): frozenset({'files', 'name'}),
    ('elastos/crates/elastos-server/src/audit_record.rs', 'FileDigestV1'): frozenset({'path', 'sha256'}),
    ('elastos/crates/elastos-server/src/audit_record.rs', 'HumanSignoffV1'): frozenset({'custodian_did'}),
    ('elastos/crates/elastos-server/src/audit_record.rs', 'ReviewerAttestationV1'): frozenset({'family', 'model', 'read', 'report_path', 'report_sha256', 'verdict'}),
    ('elastos/crates/elastos-server/src/audit_record.rs', 'SecurityAuditRecordV1'): frozenset({'commit', 'declined', 'findings', 'human_signoff', 'reviewers', 'schema', 'surfaces'}),
    ('elastos/crates/elastos-server/src/audit_record.rs', 'SurfaceReadV1'): frozenset({'repaired', 'surface', 'written_percent'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'AuditChainActivationV2'): frozenset({'activated_at', 'checkpoint', 'schema', 'signature', 'signer_did'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'AuditChainCheckpointV1'): frozenset({'anchor_hash', 'anchor_sequence', 'head_hash', 'head_sequence'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'AuthState'): frozenset({'audit', 'audit_chain', 'audit_chain_anchor', 'audit_chain_state', 'challenges', 'guest_registration_enabled', 'guest_registrations', 'merged_agents', 'owner_audit', 'owner_enrollment', 'owner_recovery', 'owner_setup_completed_at', 'principal_root_protections', 'principals', 'quarantined', 'quarantined_raw', 'schema', 'sessions'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'GuestRegistration'): frozenset({'binding_digest', 'candidate', 'ceremony_id', 'claimant_digest', 'intent', 'previous_history', 'response_digest', 'terminal'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'GuestRegistrationCapacityExceeded'): frozenset({'retry_after_secs'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'GuestRegistrationTerminal'): frozenset({'expires_at', 'session_id'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'OwnerEnrollment'): frozenset({'expires_at', 'origin', 'phase', 'public', 'purpose', 'rp_id', 'runtime_id', 'secret_digest'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'OwnerEnrollmentPhase'): frozenset(),
    ('elastos/crates/elastos-server/src/auth.rs', 'OwnerRecovery'): frozenset({'expires_at', 'failed_attempts', 'origin', 'rp_id', 'secret_digest'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'OwnerVerification'): frozenset({'candidate', 'ceremony_id', 'display_name', 'intent', 'profile_display_name', 'response_digest'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'PasskeyEnrollmentIntent'): frozenset(),
    ('elastos/crates/elastos-server/src/auth.rs', 'PreparedPrincipalRootMigrationObject'): frozenset({'encrypted', 'journal', 'path'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'PrincipalRootMigrationCleanupV1'): frozenset({'backup_device', 'backup_inode', 'journal', 'schema'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'PrincipalRootMigrationJournalObjectV1'): frozenset({'backup_path', 'backup_sha256', 'encrypted_sha256', 'object_uri', 'original_mode', 'plaintext_sha256', 'stage_path'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'PrincipalRootMigrationJournalV1'): frozenset({'backup_dir', 'data_key_id', 'localhost_root', 'objects', 'phase', 'plan_sha256', 'principal_id', 'schema', 'stage_dir'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'PrincipalRootMigrationObjectReceiptV1'): frozenset({'backup_sha256', 'encrypted_sha256', 'object_uri_sha256', 'plaintext_sha256', 'round_trip_verified'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'PrincipalRootMigrationPlanV1'): frozenset({'localhost_root', 'objects', 'principal_id', 'schema'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'PrincipalRootMigrationReceiptV1'): frozenset({'object_count', 'objects', 'plan_sha256', 'principal_binding_sha256', 'schema', 'status'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'PrincipalRootMigrationSelectionV1'): frozenset({'object_uri', 'plaintext_sha256'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'PrincipalRootObjectEnvelopeV1'): frozenset({'cipher', 'ciphertext', 'data_key_id', 'localhost_root', 'nonce', 'object_uri', 'principal_id', 'schema'}),
    ('elastos/crates/elastos-server/src/auth.rs', 'PrincipalRootUpgradeReceiptV1'): frozenset({'notices', 'object_count', 'root_count', 'roots', 'schema', 'status'}),
    ('elastos/crates/elastos-server/src/auth/owner_audit.rs', 'OwnerAuditList'): frozenset({'events', 'links', 'schema', 'signature', 'signer_did', 'since', 'through', 'unsaved'}),
    ('elastos/crates/elastos-server/src/auth/owner_audit.rs', 'Required'): frozenset({'activated_at', 'kept', 'list_sha256', 'schema', 'signature', 'signer_did', 'since', 'through'}),
    ('elastos/crates/elastos-server/src/auth/wallet_signin.rs', 'Method'): frozenset({'_retired_sign_in_enabled', 'address', 'chain_id', 'connector', 'created_at', 'generation', 'last_used_at', 'network', 'principal_id', 'proof_binding_id', 'root_key', 'witnesses'}),
    ('elastos/crates/elastos-server/src/auth/wallet_signin.rs', 'PasskeyAddApproval'): frozenset({'actor', 'approver', 'ceremony_id', 'expires_at'}),
    ('elastos/crates/elastos-server/src/auth/wallet_signin.rs', 'Pending'): frozenset({'_retired_cancelled', '_retired_creates_method', '_retired_response_digest', '_retired_result', 'action', 'actor', 'browser', 'contract_version', 'expires_at', 'home', 'id', 'instance_id', 'issued_at', 'local', 'method', 'nonce', 'origin', 'peer', 'proof_consumed', 'proof_secret', 'terminal', 'transport_digest'}),
    ('elastos/crates/elastos-server/src/auth/wallet_signin.rs', 'Store'): frozenset({'audit_hash', 'audit_sequence', 'methods', 'passkey_add', 'pending', 'schema', 'sessions'}),
    ('elastos/crates/elastos-server/src/auth/wallet_signin.rs', 'Terminal'): frozenset(),
    ('elastos/crates/elastos-server/src/build_list.rs', 'BuildList'): frozenset({'app', 'files', 'schema'}),
    ('elastos/crates/elastos-server/src/bundle_revocation.rs', 'RevocationPayload'): frozenset({'publisher_did', 'reason', 'revoked_at', 'revoked_cid', 'schema', 'sequence'}),
    ('elastos/crates/elastos-server/src/bundle_revocation.rs', 'RevocationStore'): frozenset({'revocations', 'schema'}),
    ('elastos/crates/elastos-server/src/carrier_web_gateway_policy.rs', 'RawEntry'): frozenset({'gateway_did', 'origin', 'peer_dids', 'spki_sha256_pins'}),
    ('elastos/crates/elastos-server/src/carrier_web_gateway_policy.rs', 'WebGatewaySection'): frozenset({'allowlist'}),
    ('elastos/crates/elastos-server/src/carrier_www.rs', 'Policy'): frozenset({'allowed_hosts', 'enabled', 'schema'}),
    ('elastos/crates/elastos-server/src/collaboration_contact_store.rs', 'ContactStoreBinding'): frozenset({'local_profile_did', 'network_id'}),
    ('elastos/crates/elastos-server/src/collaboration_contact_store.rs', 'ContactStoreState'): frozenset({'accepted_profile_heads', 'advertisements', 'binding', 'decisions', 'discovery_enabled', 'published_local_advertisement_envelope_sha256', 'removed_contacts', 'requests', 'revoked_request_hashes', 'schema'}),
    ('elastos/crates/elastos-server/src/collaboration_contact_store.rs', 'LoadedState'): frozenset({'accepted_profile_heads', 'advertisements', 'decisions', 'profile_decisions', 'profile_requests', 'profile_state', 'removed_contacts', 'requests', 'revoked_request_hashes', 'state'}),
    ('elastos/crates/elastos-server/src/collaboration_contact_store.rs', 'ProfileContactStoreState'): frozenset({'accepted_profile_heads', 'binding', 'decisions', 'removed_contacts', 'requests', 'schema'}),
    ('elastos/crates/elastos-server/src/collaboration_contact_store.rs', 'StoredAcceptedProfileHead'): frozenset({'delivered_by_device_did', 'signed_profile'}),
    ('elastos/crates/elastos-server/src/collaboration_contact_store.rs', 'StoredEnvelope'): frozenset({'envelope'}),
    ('elastos/crates/elastos-server/src/collaboration_contact_store.rs', 'StoredProfileDecision'): frozenset({'receipt', 'recipient_profile'}),
    ('elastos/crates/elastos-server/src/collaboration_contact_store.rs', 'StoredRemovedContact'): frozenset({'removed_by_local', 'revocation_envelope', 'revocation_settled'}),
    ('elastos/crates/elastos-server/src/collaboration_core.rs', 'ConversationHistoryState'): frozenset({'binding', 'envelopes', 'pending_projection_hashes', 'retired_envelope_hashes', 'schema'}),
    ('elastos/crates/elastos-server/src/collaboration_core.rs', 'CoreState'): frozenset({'binding', 'incoming', 'incoming_tombstones', 'outgoing', 'schema'}),
    ('elastos/crates/elastos-server/src/collaboration_core.rs', 'CoreStateBinding'): frozenset({'grant_cid', 'local_device_did', 'network_id', 'operation_capsule'}),
    ('elastos/crates/elastos-server/src/collaboration_core.rs', 'IncomingRecord'): frozenset({'acceptance_receipt', 'envelope', 'product_handoff'}),
    ('elastos/crates/elastos-server/src/collaboration_core.rs', 'IncomingTombstone'): frozenset({'acceptance_receipt', 'retain_until'}),
    ('elastos/crates/elastos-server/src/collaboration_core.rs', 'Mutation'): frozenset({'changed', 'value'}),
    ('elastos/crates/elastos-server/src/collaboration_core.rs', 'OutgoingRecord'): frozenset({'envelope', 'local_product_projection', 'operation', 'remote_acceptance_receipts'}),
    ('elastos/crates/elastos-server/src/collaboration_direct_messages.rs', 'DirectAcceptanceRequest'): frozenset({'op', 'receipt', 'recipient_profile'}),
    ('elastos/crates/elastos-server/src/collaboration_direct_messages.rs', 'DirectDeliveryRequest'): frozenset({'message', 'op'}),
    ('elastos/crates/elastos-server/src/collaboration_direct_messages.rs', 'DirectDeliveryResponse'): frozenset({'receipt', 'status'}),
    ('elastos/crates/elastos-server/src/collaboration_direct_messages.rs', 'DirectMessagePayload'): frozenset({'request_id', 'text'}),
    ('elastos/crates/elastos-server/src/collaboration_direct_messages.rs', 'DirectMessageRecord'): frozenset({'envelope_bytes', 'incoming', 'receipt_settled', 'recorded_at'}),
    ('elastos/crates/elastos-server/src/collaboration_direct_messages.rs', 'DirectMessageState'): frozenset({'local_profile_did', 'messages', 'network_id', 'receipts', 'schema'}),
    ('elastos/crates/elastos-server/src/collaboration_direct_messages.rs', 'StoredMessage'): frozenset({'envelope', 'incoming', 'recorded_at'}),
    ('elastos/crates/elastos-server/src/collaboration_direct_messages.rs', 'StoredReceipt'): frozenset({'envelope', 'message_envelope_sha256'}),
    ('elastos/crates/elastos-server/src/collaboration_discovery.rs', 'CollaborationDiscoveryAdvertisementPayload'): frozenset({'signed_profile'}),
    ('elastos/crates/elastos-server/src/collaboration_discovery.rs', 'VerifiedCollaborationDiscoveryAdvertisement'): frozenset({'message', 'payload', 'profile'}),
    ('elastos/crates/elastos-server/src/collaboration_presence.rs', 'PresencePayload'): frozenset(),
    ('elastos/crates/elastos-server/src/collaboration_presence.rs', 'PresenceReadModel'): frozenset({'core', 'mutation_mutex', 'renewed', 'state_dir'}),
    ('elastos/crates/elastos-server/src/collaboration_presence.rs', 'PresenceRecord'): frozenset({'envelope'}),
    ('elastos/crates/elastos-server/src/collaboration_presence.rs', 'PresenceState'): frozenset({'binding', 'records', 'schema'}),
    ('elastos/crates/elastos-server/src/collaboration_presence.rs', 'PresenceStateBinding'): frozenset({'conversation_id', 'network_id'}),
    ('elastos/crates/elastos-server/src/collaboration_presence_grant.rs', 'PresenceGrant'): frozenset({'issued_at', 'mode', 'profile_did', 'scope', 'token', 'token_id'}),
    ('elastos/crates/elastos-server/src/collaboration_presence_grant.rs', 'PresenceGrantFile'): frozenset({'grants', 'localhost_root', 'principal_id', 'requests', 'schema'}),
    ('elastos/crates/elastos-server/src/collaboration_presence_grant.rs', 'PresenceRequest'): frozenset({'at', 'scope', 'status'}),
    ('elastos/crates/elastos-server/src/collaboration_presence_grant.rs', 'PresenceScope'): frozenset({'conversation_id', 'network_id'}),
    ('elastos/crates/elastos-server/src/collaboration_profile_authority.rs', 'CollaborationProfileAuthorityBundle'): frozenset({'previous_profiles', 'profile_signing_seed_hex', 'schema', 'signed_profile'}),
    # identity_renewals is written only once a person exchanged a stolen key, in a bundle of form v2. An older Home
    # has to refuse that Profile: it would go on with the stolen key. Until then nothing changes for it
    # (an_older_home_reads_a_profile_until_its_key_was_exchanged).
    ('elastos/crates/elastos-server/src/collaboration_profile_authority.rs', 'CollaborationProfileDocument'): frozenset({'collaboration_endpoint', 'collaboration_signers', 'display_name', 'handle', 'identity_renewals', 'previous_profile_sha256', 'profile_did', 'revision', 'schema', 'updated_at'}),
    ('elastos/crates/elastos-server/src/collaboration_profile_authority.rs', 'CollaborationProfileEndpointAuthority'): frozenset({'bindings', 'generation', 'purpose'}),
    ('elastos/crates/elastos-server/src/collaboration_profile_authority.rs', 'CollaborationProfileEndpointBinding'): frozenset({'endpoint_did', 'profile_revision'}),
    ('elastos/crates/elastos-server/src/collaboration_profile_authority.rs', 'CollaborationProfileSigningAuthority'): frozenset({'delegations', 'generation', 'service'}),
    ('elastos/crates/elastos-server/src/collaboration_profile_authority.rs', 'CollaborationProfileSigningDelegation'): frozenset({'object_types', 'profile_revision', 'signer_did'}),
    ('elastos/crates/elastos-server/src/collaboration_profile_authority.rs', 'SignedCollaborationProfileDocument'): frozenset({'payload', 'signature', 'signer_did'}),
    ('elastos/crates/elastos-server/src/collaboration_profile_authority.rs', 'VerifiedCollaborationProfileDocument'): frozenset({'document', 'signed_envelope'}),
    ('elastos/crates/elastos-server/src/collaboration_profile_loader.rs', 'AcceptedProfileHead'): frozenset({'network_id', 'profile_sha256', 'revision', 'schema', 'trusted_signers_sha256'}),
    ('elastos/crates/elastos-server/src/collaboration_release_network.rs', 'CollaborationNetworkPin'): frozenset({'expected_network_id', 'head_cid', 'trusted_profile_signer_dids'}),
    ('elastos/crates/elastos-server/src/collaboration_release_network.rs', 'CommunityMembership'): frozenset({'data_dir', 'joined', 'network_id'}),
    ('elastos/crates/elastos-server/src/collaboration_release_network.rs', 'CommunityMembershipRecord'): frozenset({'joined', 'network_id', 'schema'}),
    ('elastos/crates/elastos-server/src/collaboration_startup.rs', 'CollaborationStartupConfigFile'): frozenset({'default_conversation_grant_base64', 'expected_network_id', 'profile_chain_base64', 'schema', 'trusted_profile_signer_dids'}),
    ('elastos/crates/elastos-server/src/content.rs', 'FetchReceiptSet'): frozenset({'checked_at', 'observed_distinct_holders', 'receipts', 'requested_cid', 'required_distinct_holders', 'schema', 'serve_request_nonce'}),
    ('elastos/crates/elastos-server/src/content.rs', 'HolderServeReceipt'): frozenset({'bytes', 'cid', 'nonce', 'requester_did', 'schema', 'time'}),
    ('elastos/crates/elastos-server/src/content.rs', 'SignedFetchReceiptSet'): frozenset({'payload', 'signature', 'signer_did'}),
    ('elastos/crates/elastos-server/src/content.rs', 'SignedHolderServeReceipt'): frozenset({'payload', 'signature', 'signer_did'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'CustodyOfferFileV1'): frozenset({'enabled', 'location', 'provides', 'run_by', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'MemberCopiesFileV1'): frozenset({'copies', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'MemberCopyV1'): frozenset({'borrowed', 'bytes', 'cid', 'owner_did', 'pool_fingerprint', 'prelisting'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'MinterAdmissionsFileV1'): frozenset({'minters', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'NodeRequestRecordV1'): frozenset({'code', 'decided_at', 'decision', 'expires_at', 'local_profile_did', 'location', 'owner_home', 'owner_name', 'owner_profile_did', 'received_at', 'request_id', 'request_sha256', 'run_by', 'signing_key_fingerprint_full', 'state', 'term_days'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'NodeRequestsFileV1'): frozenset({'requests', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'ReplicaGrantsFileV1'): frozenset({'owners', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'ServedConsentFileV1'): frozenset({'owner_home', 'schema', 'signing_key_fingerprint_full', 'term_days'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'ServedConsentV2'): frozenset({'signing_key_fingerprint_full', 'term_days'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'ServedPoolEntryV2'): frozenset({'admin_profile_did', 'consent', 'descriptor', 'owner_home', 'pool_did', 'root_path', 'served_pool'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'ServedPoolFileV1'): frozenset({'fingerprint_full', 'members', 'owner_home', 'pool_start', 'received_at', 'schema', 'share', 'term_end', 'threshold'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'ServedPoolV2'): frozenset({'fingerprint_full', 'members', 'pool_start', 'received_at', 'share', 'term_end', 'threshold'}),
    ('elastos/crates/elastos-server/src/custody_consent.rs', 'ServedPoolsFileV2'): frozenset({'entries', 'own_root_admin_profile_did', 'replica_grant_owners', 'schema', 'v1_needs_attention'}),
    ('elastos/crates/elastos-server/src/custody_consent_protocol.rs', 'CustodyPoolMember'): frozenset({'location', 'run_by', 'share'}),
    ('elastos/crates/elastos-server/src/custody_consent_protocol.rs', 'CustodyPoolThreshold'): frozenset({'required', 'total'}),
    ('elastos/crates/elastos-server/src/custody_node_card.rs', 'NodeCardAnswer'): frozenset({'ipfs_peer_id', 'node', 'provides', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_node_card.rs', 'NodeCardV1'): frozenset({'ipfs_peer_id', 'node', 'provides', 'schema', 'ticket'}),
    ('elastos/crates/elastos-server/src/custody_owner_requests.rs', 'NodeRequestOutView'): frozenset({'card', 'code', 'created_at', 'decided_at', 'expires_at', 'recipient_home', 'recipient_name', 'recipient_profile_did', 'request_id', 'request_sha256', 'state', 'term_days'}),
    ('elastos/crates/elastos-server/src/custody_owner_requests.rs', 'OwnerRequestRecordV1'): frozenset({'card', 'code', 'created_at', 'decided_at', 'envelope', 'expires_at', 'local_profile_did', 'recipient_home', 'recipient_name', 'recipient_profile_did', 'request_id', 'request_sha256', 'state', 'term_days'}),
    ('elastos/crates/elastos-server/src/custody_owner_requests.rs', 'OwnerRequestsFileV1'): frozenset({'requests', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_pool_descriptor.rs', 'OwnerDescriptorFileV1'): frozenset({'descriptor_base64', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_pool_descriptor.rs', 'RolloverMemberEvidenceInputV1'): frozenset({'authenticated_peer_did', 'challenge_expires_at', 'challenge_hex', 'challenge_issued_at', 'consent_base64', 'generation_hex', 'provider_binary_digest_hex', 'readiness_base64', 'staged_state_digest_hex'}),
    ('elastos/crates/elastos-server/src/custody_pool_descriptor.rs', 'RolloverPreparedV1'): frozenset({'descriptor_base64', 'expires_at', 'proposal_base64'}),
    ('elastos/crates/elastos-server/src/custody_pool_descriptor.rs', 'StagedRolloverV1'): frozenset({'composition_base64', 'consents', 'input_digest', 'operation_id', 'prepared', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_pool_notices.rs', 'DescriptorDeliveryV1'): frozenset({'code', 'sequence', 'state'}),
    ('elastos/crates/elastos-server/src/custody_pool_notices.rs', 'NoticeMemberV1'): frozenset({'code', 'descriptor', 'recipient_home', 'recipient_name', 'recipient_profile_did', 'share', 'state'}),
    ('elastos/crates/elastos-server/src/custody_pool_notices.rs', 'PoolNoticesFileV1'): frozenset({'fingerprint_full', 'local_profile_did', 'members', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_pool_resolver.rs', 'KnownPoolEntry'): frozenset({'address', 'descriptor_b64', 'fetched_at'}),
    ('elastos/crates/elastos-server/src/custody_pool_resolver.rs', 'KnownPoolsFile'): frozenset({'pools', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_pool_setup.rs', 'PoolMemberRecordV1'): frozenset({'card', 'fingerprint', 'home_id', 'ipfs_peer_id', 'location', 'node_public_key_hex', 'provides', 'run_by', 'share'}),
    ('elastos/crates/elastos-server/src/custody_pool_setup.rs', 'PoolMembersRecordV1'): frozenset({'config_sha256', 'members', 'schema'}),
    ('elastos/crates/elastos-server/src/custody_seal_completion.rs', 'StoredCompletion'): frozenset({'attestation', 'completion', 'descriptor', 'owner', 'request', 'schema', 'session'}),
    ('elastos/crates/elastos-server/src/esp_binding.rs', 'EspRequestBinding'): frozenset({'bytes', 'capsule', 'interface', 'method', 'preview', 'principal', 'request_id', 'resources', 'schema', 'sha256', 'truncated'}),
    ('elastos/crates/elastos-server/src/home_cmd.rs', 'HomeInvokeIntent'): frozenset({'capsule', 'input', 'interface_id', 'method', 'resource'}),
    ('elastos/crates/elastos-server/src/home_view.rs', 'HomeView'): frozenset({'apps', 'news', 'people', 'person', 'unread', 'version'}),
    ('elastos/crates/elastos-server/src/home_view.rs', 'HomeViewApp'): frozenset({'about', 'id', 'title'}),
    ('elastos/crates/elastos-server/src/home_view.rs', 'HomeViewNews'): frozenset({'text', 'title', 'unread'}),
    ('elastos/crates/elastos-server/src/host_trust.rs', 'HostTrustFileV1'): frozenset({'max_storage_bytes', 'mode', 'schema'}),
    ('elastos/crates/elastos-server/src/install_transaction.rs', 'Entry'): frozenset({'id', 'original_mode', 'original_sha256', 'staged_mode', 'staged_sha256'}),
    ('elastos/crates/elastos-server/src/install_transaction.rs', 'Journal'): frozenset({'binary_basename', 'data_dir', 'entries', 'pending_capsule_records', 'phase', 'restart', 'schema', 'support', 'transaction_id'}),
    ('elastos/crates/elastos-server/src/install_transaction.rs', 'RestartPlan'): frozenset({'candidate_version', 'controller_sha256', 'launch_plan_sha256', 'previous_binary_sha256', 'previous_version', 'request_id', 'support_paths', 'support_sha256'}),
    ('elastos/crates/elastos-server/src/install_transaction.rs', 'RestartRecord'): frozenset({'boot', 'generation', 'phase', 'pid', 'plan', 'process_start'}),
    ('elastos/crates/elastos-server/src/install_transaction/support.rs', 'Entry'): frozenset({'candidate', 'original', 'path'}),
    ('elastos/crates/elastos-server/src/jev_approval_lens.rs', 'FactualRelationship'): frozenset({'kind', 'object_id'}),
    ('elastos/crates/elastos-server/src/jev_approval_lens.rs', 'JevRecommendation'): frozenset({'confidence', 'needs_human_review', 'reason', 'recommendation', 'risk'}),
    ('elastos/crates/elastos-server/src/jev_approval_lens.rs', 'JevShadowRecord'): frozenset({'actual_outcome', 'consequence', 'human_decision', 'mode', 'policy', 'recommendation', 'relationships', 'request_id', 'schema'}),
    ('elastos/crates/elastos-server/src/jev_approval_lens.rs', 'PolicyFilter'): frozenset({'allowed_choices', 'blocked_choices'}),
    ('elastos/crates/elastos-server/src/jev_approval_lens.rs', 'SanitizedConsequence'): frozenset({'kind', 'resource_class', 'source_app', 'title'}),
    ('elastos/crates/elastos-server/src/library.rs', 'LibraryPublishListingRequest'): frozenset({'access_method', 'adult', 'category', 'description', 'legal_attestation', 'licensing', 'reseller_cut', 'royalties', 'tags', 'thumbnail', 'title'}),
    ('elastos/crates/elastos-server/src/library.rs', 'LibraryPublishProtectionRequest'): frozenset(),
    ('elastos/crates/elastos-server/src/library.rs', 'LibraryPublishRoyaltyRequest'): frozenset({'address', 'units'}),
    ('elastos/crates/elastos-server/src/library.rs', 'LibraryPublishThumbnailRequest'): frozenset({'bytes_base64', 'mime'}),
    ('elastos/crates/elastos-server/src/library.rs', 'ObjectProviderRequest'): frozenset(),
    ('elastos/crates/elastos-server/src/library.rs', 'RuntimeCustodyPublishTerms'): frozenset({'channel', 'copies', 'listing', 'new_attempt', 'pay_token', 'pool_did', 'price'}),
    ('elastos/crates/elastos-server/src/marketplace_capsule_discovery.rs', 'CapsuleAnnouncementV1'): frozenset({'payload', 'signature'}),
    ('elastos/crates/elastos-server/src/marketplace_capsule_discovery.rs', 'Listing'): frozenset({'access', 'asks', 'bundle_cid', 'bus_contract', 'description', 'detached_signature', 'holder_did', 'name', 'published_at', 'publisher_did', 'publisher_fingerprint', 'schema', 'version', 'wit_interfaces'}),
    ('elastos/crates/elastos-server/src/protected_content_config.rs', 'CustodyNodeDescriptorTransportV1'): frozenset(),
    ('elastos/crates/elastos-server/src/protected_content_config.rs', 'CustodyNodeDescriptorV1'): frozenset({'failure_domain', 'node_custody_public_key_hex', 'node_public_key_hex', 'operator', 'schema', 'transport'}),
    ('elastos/crates/elastos-server/src/protected_content_market.rs', 'RuntimeMarketAgreedTerms'): frozenset({'pay_token', 'price', 'quantity'}),
    ('elastos/crates/elastos-server/src/protected_content_market.rs', 'RuntimeMarketBuyItemClaim'): frozenset({'chain_namespace', 'kid', 'ledger', 'network', 'token_id'}),
    ('elastos/crates/elastos-server/src/protected_content_market.rs', 'RuntimeMarketItem'): frozenset({'chain_namespace', 'kid', 'ledger', 'network', 'operative', 'token_id'}),
    ('elastos/crates/elastos-server/src/protected_content_market.rs', 'RuntimeMarketOffer'): frozenset({'pay_token', 'payment_processor', 'price', 'quantity', 'seller'}),
    ('elastos/crates/elastos-server/src/protected_content_market.rs', 'RuntimeMarketPurchaseRecord'): frozenset({'account_id', 'acquisition_stage', 'address', 'adopted_mint_id', 'approval_stage', 'asset_uri', 'attempt_id', 'created_at', 'item', 'offer', 'principal_id', 'progress', 'schema', 'updated_at'}),
    ('elastos/crates/elastos-server/src/protected_content_pool_open.rs', 'PoolPendingSessions'): frozenset({'attestations_b64', 'recipient_public_keys_hex', 'servers_hex', 'session_ids_hex'}),
    ('elastos/crates/elastos-server/src/protected_content_pool_open.rs', 'PoolViewerSessions'): frozenset({'servers_hex', 'session_ids_hex'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime.rs', 'RuntimeCustodyCompositionConfigFile'): frozenset({'expected_committee_authorization_identity_base64', 'expected_policy_authority_base64', 'routes', 'schema', 'signed_committee_authorization_base64', 'signed_epoch_base64', 'signed_pool_base64'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime.rs', 'RuntimeCustodyListingOrigin'): frozenset(),
    ('elastos/crates/elastos-server/src/protected_content_runtime.rs', 'RuntimeCustodyPurchaseAccessEvidenceRecord'): frozenset({'chain_id', 'content_access_id', 'finalized_block_hash', 'finalized_block_number', 'finalized_block_timestamp', 'has_access', 'ledger', 'network', 'observed_at', 'request_id', 'schema', 'token_id', 'wallet'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime.rs', 'RuntimeCustodyPurchaseProgress'): frozenset(),
    ('elastos/crates/elastos-server/src/protected_content_runtime.rs', 'RuntimeCustodyPurchaseRecord'): frozenset({'account_id', 'acquisition', 'acquisition_stage', 'address', 'approval_stage', 'attempt_id', 'availability_receipt_digest', 'capsule_uri', 'chain_namespace', 'cid', 'content_id', 'created_at', 'ledger', 'listing_sha256', 'mint_id', 'network', 'operative', 'pay_token', 'payment_processor', 'price', 'principal_id', 'profile_did', 'progress', 'schema', 'seller_address', 'token_id', 'updated_at'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/creator.rs', 'ProtectedContentObjectManifestEncryptedContentV1'): frozenset({'bytes', 'sha256'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/creator.rs', 'ProtectedContentObjectManifestV1'): frozenset({'content_type', 'encrypted_content', 'framed_header_bytes', 'plaintext_bytes', 'schema'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/creator.rs', 'RuntimeMediaProviderConfigFile'): frozenset({'ffmpeg_path', 'ffprobe_path', 'max_duration_secs', 'max_input_bytes', 'max_output_part_bytes', 'max_segment_count', 'max_source_fps', 'max_source_height', 'max_source_width', 'max_stdio_bytes', 'max_total_output_bytes', 'output_profile', 'schema', 'staging_root', 'timeout_ms'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/creator.rs', 'RuntimeMediaToolPinsFile'): frozenset({'ffmpeg', 'ffprobe', 'schema'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/creator_finality_watcher.rs', 'CreatorFinalityAuthorityV1'): frozenset({'actor', 'grant_id', 'launch_id', 'principal_id', 'proof_binding_id', 'session_id'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/creator_finality_watcher.rs', 'CreatorFinalityChainPlanV1'): frozenset({'chain_namespace', 'data', 'ledger', 'network', 'pay_token', 'to', 'value'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/creator_finality_watcher.rs', 'CreatorFinalityFactsV1'): frozenset({'availability', 'capsule_uri', 'content_cid', 'content_id', 'content_security', 'display_name', 'listing_uri', 'receipt'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/creator_finality_watcher.rs', 'CreatorFinalityRequestV1'): frozenset({'account_id', 'address', 'approval_reason', 'approval_request_id', 'chain_namespace', 'data', 'effect_id', 'metadata', 'network', 'request_sha256', 'to', 'value'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/creator_finality_watcher.rs', 'CreatorFinalityWatchV1'): frozenset({'attempt_count', 'authority', 'chain_plan', 'creator_mint_source_digest', 'facts', 'generation', 'mint_id', 'object_uri', 'principal_id', 'recorded_at', 'request', 'schema', 'source_storage'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/custody.rs', 'RuntimeCustodyRouteBindingConfig'): frozenset({'node_public_key_base64', 'owner_state_root_base64', 'transport'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/custody.rs', 'RuntimeCustodyRouteTransportConfig'): frozenset(),
    ('elastos/crates/elastos-server/src/protected_content_runtime/custody.rs', 'RuntimeValidatedCustodyRouteBinding'): frozenset({'owner_state_root', 'transport'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/library_publish.rs', 'RuntimePoolMintAttempt'): frozenset({'descriptor_base64', 'schema'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/listing.rs', 'RuntimeCustodyListingAvailabilitySummary'): frozenset({'checked_at', 'kind', 'observed_replicas', 'receipt_digest'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/listing.rs', 'RuntimeCustodyListingRecord'): frozenset({'availability', 'origin', 'package', 'schema'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/listing.rs', 'RuntimeListingSourceExtension'): frozenset({'asset_cid', 'local_package_sha256', 'mint_id', 'schema', 'source_listing'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/listing.rs', 'RuntimePoolMintRecordV2'): frozenset({'mint_share_base64', 'schema'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/listing.rs', 'RuntimePortableListingPackage'): frozenset({'chain_namespace', 'content_access_id', 'content_cid', 'content_id', 'content_identity_base64', 'content_key_commitment_base64', 'display_name', 'key_envelope_identity_base64', 'ledger', 'media_identity_base64', 'metadata_cid', 'mint_id', 'mint_transaction_hash', 'network', 'operative', 'pay_token', 'payment_processor', 'pool_mint_share_b64', 'price', 'published_at', 'publisher_profile_did', 'quantity', 'remote_seal', 'rights_policy_identity_base64', 'schema', 'sealed_rights_policy_base64', 'seller_address', 'token_id', 'token_uri'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/listing.rs', 'RuntimePortableMetadata'): frozenset({'codecs', 'content_access_id', 'content_identity_base64', 'content_key_commitment_base64', 'encrypted_content_cid', 'key_envelope_identity_base64', 'media_identity_base64', 'mime_type', 'mint_id', 'name', 'protected_content_identity', 'publisher_profile_did', 'rights_policy_identity_base64', 'rights_policy_seal_required', 'schema'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/listing.rs', 'RuntimePortableRemoteSealV1'): frozenset({'completion_base64', 'descriptor_base64', 'request_base64'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/listing.rs', 'RuntimeSourceListing'): frozenset({'listing_uri', 'package_sha256'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/viewer.rs', 'RuntimeCustodyConfirmedPurchaseStage'): frozenset({'chain_observation', 'chain_transaction', 'confirmed_at', 'wallet_binding'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/viewer.rs', 'RuntimeCustodyPurchaseStageRecord'): frozenset({'approval_request_id', 'chain_namespace', 'data', 'effect_id', 'network', 'request_sha256', 'stage', 'to', 'value'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/viewer.rs', 'RuntimeCustodyTerminalPurchaseRecord'): frozenset({'access_evidence', 'acquired_at', 'chain_observation', 'chain_transaction', 'confirmed_at', 'wallet_binding'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/viewer.rs', 'RuntimeCustodyViewerRecord'): frozenset({'audit_request_id', 'content_id', 'created_at', 'expires_at', 'lifecycle_status', 'mint_id', 'next_media_part_index', 'pending_cancel_result', 'pending_close_result', 'pending_release', 'play_binding', 'pool', 'principal_id', 'profile_did', 'runtime_session_binding_digest', 'schema', 'updated_at', 'viewer_session_handle'}),
    ('elastos/crates/elastos-server/src/protected_content_runtime/viewer.rs', 'RuntimeViewerPlayBinding'): frozenset({'play_receipt_issuer', 'player_pin'}),
    ('elastos/crates/elastos-server/src/provider_install.rs', 'Grant'): frozenset({'request', 'signed_approval'}),
    ('elastos/crates/elastos-server/src/provider_install.rs', 'InstallRequest'): frozenset({'bundle_cid', 'operations'}),
    ('elastos/crates/elastos-server/src/provider_install.rs', 'Store'): frozenset({'replacements', 'schema', 'update_cards'}),
    ('elastos/crates/elastos-server/src/public_metadata_consent.rs', 'ConsentRecord'): frozenset({'changed_at', 'generation', 'principal', 'state', 'wording_sha256', 'wording_version'}),
    ('elastos/crates/elastos-server/src/public_metadata_consent.rs', 'WithdrawalMarker'): frozenset({'created_at', 'principal', 'stop_pending', 'withdrawal_id'}),
    ('elastos/crates/elastos-server/src/recovery_kit_transfer.rs', 'Reference'): frozenset({'bytes', 'capability', 'filename', 'has_profile', 'kind', 'localhost_root', 'principal_id', 'schema', 'sha256'}),
    ('elastos/crates/elastos-server/src/room_service.rs', 'CollaborationObjectScope'): frozenset({'conversation_id', 'network_id'}),
    ('elastos/crates/elastos-server/src/room_service.rs', 'SignedRoomAcceptEnvelope'): frozenset({'payload', 'signature', 'signer_did'}),
    ('elastos/crates/elastos-server/src/room_service.rs', 'SignedRoomAcceptPayload'): frozenset({'accepted_at', 'current_key_epoch', 'invite_id', 'invited_by_profile_did', 'member_profile', 'member_profile_did', 'owner_profile_did', 'role', 'room_slug', 'room_title', 'schema'}),
    ('elastos/crates/elastos-server/src/room_service.rs', 'SignedRoomInviteEnvelope'): frozenset({'payload', 'signature', 'signer_did'}),
    ('elastos/crates/elastos-server/src/room_service.rs', 'SignedRoomInvitePayload'): frozenset({'created_at', 'current_key_epoch', 'expires_at', 'invite_id', 'invited_by_profile_did', 'invited_profile_did', 'inviter_profile', 'owner_profile_did', 'role', 'room_slug', 'room_title', 'schema'}),
    ('elastos/crates/elastos-server/src/room_service.rs', 'SignedRoomJoinInviteEnvelope'): frozenset({'payload', 'signature', 'signer_did'}),
    ('elastos/crates/elastos-server/src/room_service.rs', 'SignedRoomJoinInvitePayload'): frozenset({'created_at', 'expires_at', 'invited_by_profile_did', 'inviter_profile', 'role', 'room_slug', 'room_title', 'schema'}),
    ('elastos/crates/elastos-server/src/room_service.rs', 'UploadRecord'): frozenset({'created_at', 'expires_at', 'file_name', 'mime_type', 'received_bytes', 'size_bytes', 'token', 'upload_id'}),
    ('elastos/crates/elastos-server/src/runtime_control/gateway_children.rs', 'Record'): frozenset({'coords_path', 'pid', 'process_start'}),
    ('elastos/crates/elastos-server/src/server_infra.rs', 'IpfsPeeringEntry'): frozenset({'addrs', 'id'}),
    ('elastos/crates/elastos-server/src/setup.rs', 'ModelCatalogConfig'): frozenset({'head_cid', 'local_use', 'publisher_dids'}),
    ('elastos/crates/elastos-server/src/setup.rs', 'ModelLocalUseConfig'): frozenset({'max_cache_bytes', 'max_model_memory_bytes'}),
    ('elastos/crates/elastos-server/src/setup.rs', 'ProviderRuntime'): frozenset({'execution', 'provides', 'role', 'runtime_abi', 'runtime_only', 'substrate'}),
    ('elastos/crates/elastos-server/src/signature_envelope.rs', 'EnvelopeSignature'): frozenset({'alg', 'kid', 'sig'}),
    ('elastos/crates/elastos-server/src/signature_envelope.rs', 'EnvelopeV1'): frozenset({'payload_b64', 'signatures', 'signer_did', 'v'}),
    ('elastos/crates/elastos-server/src/update_controller.rs', 'LaunchPlan'): frozenset({'args', 'cwd', 'environment'}),
    ('elastos/crates/elastos-server/src/update_controller.rs', 'OwnerActionReceipt'): frozenset({'effect_id', 'queued', 'request', 'request_sha256', 'schema'}),
    ('elastos/crates/elastos-server/src/update_controller.rs', 'Receipt'): frozenset({'binary', 'controller', 'controller_sha256', 'data_dir', 'launch', 'launch_sha256', 'schema', 'signed_controller_release', 'trusted_source'}),
    ('elastos/crates/elastos-server/src/update_controller.rs', 'RecoveryAttempts'): frozenset({'count', 'request_id'}),
    ('elastos/crates/elastos-server/src/update_controller.rs', 'RefusedRelease'): frozenset({'head_cid', 'release_cid'}),
    ('elastos/crates/elastos-server/src/update_controller.rs', 'RefusedReleases'): frozenset({'releases', 'schema'}),
    ('elastos/crates/elastos-server/src/update_controller.rs', 'UpdateRequest'): frozenset({'channel', 'current_version', 'head_cid', 'id', 'new_version', 'publisher_did', 'release_cid', 'source_name'}),
    ('elastos/crates/elastos-server/src/update_controller.rs', 'UpdateStatus'): frozenset({'completed_bytes', 'controller_pid', 'controller_start', 'current_version', 'generation', 'host_pid', 'id', 'message', 'new_version', 'phase', 'total_bytes'}),
}


# Types that 3.0 brings, strict on purpose, by the reason. A later version cannot add a field to one of them: it needs
# another file, or a schema of its own. Undo from 3.0 goes to releases that have none of these files. Only the
# pre-release 2.1.0-rc.4 has two of them, InstalledAppRecord and Listing: with an app of 3.0 installed it refuses its
# list of apps until the owner updates again, and it could not run that app.
STRICT_SINCE_3_0: dict[str, dict[tuple[str, str], frozenset[str]]] = {
    "Says what an app, a module or a person may do. Read past a field that narrows it, it would allow more, so an older Home has to refuse it.": {
        ('elastos/crates/elastos-server/src/app_answers.rs', 'Book'): frozenset({'answers', 'lasts', 'schema'}),
        ('elastos/crates/elastos-server/src/app_answers.rs', 'Kept'): frozenset({'action', 'allowed', 'answered_at', 'app_name', 'asks', 'id', 'install_number', 'principal_id', 'publisher_did', 'resource', 'used_at'}),
        ('elastos/crates/elastos-server/src/app_install.rs', 'InstalledAppRecord'): frozenset({'access', 'active_cid', 'active_version', 'app_name', 'approved_asks', 'declined_cid', 'install_number', 'pending_update', 'previous_cid', 'publisher_did', 'publisher_ticket', 'updated_at', 'wit_interfaces'}),
        ('elastos/crates/elastos-server/src/built_webspaces/files.rs', 'Came'): frozenset({'bundle_cid', 'ticket', 'version'}),
        ('elastos/crates/elastos-server/src/built_webspaces/files.rs', 'LetIn'): frozenset({'at', 'came', 'name', 'operator', 'schema', 'sha256'}),
        ('elastos/crates/elastos-server/src/collaboration_contact_store/blocked.rs', 'BlockedBinding'): frozenset({'local_profile_did'}),
        ('elastos/crates/elastos-server/src/collaboration_contact_store/blocked.rs', 'BlockedPeopleState'): frozenset({'binding', 'people', 'schema'}),
        ('elastos/crates/elastos-server/src/collaboration_contact_store/blocked.rs', 'BlockedPerson'): frozenset({'blocked_at', 'display_name', 'handle', 'profile_did'}),
        ('elastos/crates/elastos-server/src/connection_lines.rs', 'Rule'): frozenset({'connection', 'only'}),
        ('elastos/crates/elastos-server/src/connection_lines.rs', 'Settings'): frozenset({'apps', 'everything', 'people', 'schema', 'second', 'unfinished_starts'}),
        ('elastos/crates/elastos-server/src/connection_pass.rs', 'Seen'): frozenset({'block', 'held', 'pass'}),
        ('elastos/crates/elastos-server/src/connection_pass.rs', 'Store'): frozenset({'passes', 'schema'}),
        ('elastos/crates/elastos-server/src/outside_services.rs', 'Removal'): frozenset({'apps', 'bundle_cid', 'delete_files', 'service'}),
        ('elastos/crates/elastos-server/src/outside_services.rs', 'User'): frozenset({'app_name', 'install_number', 'publisher_did'}),
        ('elastos/crates/elastos-server/src/paid_witness.rs', 'Kept'): frozenset({'account_id', 'address', 'chain_namespace', 'home', 'item', 'person', 'request', 'signature', 'until', 'witness'}),
    },
    "Signed, or compared with what somebody signed. An unknown field makes the signature wrong.": {
        ('elastos/crates/elastos-server/src/built_webspaces/key.rs', 'Signed'): frozenset({'payload', 'signature'}),
        ('elastos/crates/elastos-server/src/built_webspaces/offer.rs', 'Offer'): frozenset({'about'}),
        ('elastos/crates/elastos-server/src/collaboration_direct_messages/content.rs', 'DirectReply'): frozenset({'own', 'request_id'}),
        ('elastos/crates/elastos-server/src/marketplace_capsule_discovery.rs', 'Listing'): frozenset({'access', 'asks', 'bundle_cid', 'dependencies', 'description', 'detached_signature', 'holder_did', 'name', 'published_at', 'publisher_did', 'publisher_fingerprint', 'schema', 'screenshots', 'service', 'version', 'webspace', 'wit_interfaces'}),
        ('elastos/crates/elastos-server/src/outside_services.rs', 'Service'): frozenset({'computers', 'description', 'file', 'keeps_files', 'methods', 'name', 'operations', 'publisher_did', 'reason', 'version', 'word'}),
        ('elastos/crates/elastos-server/src/owned_copies/edition.rs', 'Allowed'): frozenset({'give', 'lend_days', 'maker_share', 'sell'}),
        ('elastos/crates/elastos-server/src/owned_copies/register.rs', 'Change'): frozenset(),
        ('elastos/crates/elastos-server/src/owned_copies/register.rs', 'CopyId'): frozenset({'edition', 'number'}),
        ('elastos/crates/elastos-server/src/owned_copies/register.rs', 'Entry'): frozenset({'at', 'height', 'previous', 'what'}),
        ('elastos/crates/elastos-server/src/owned_copies/register.rs', 'Offer'): frozenset(),
        ('elastos/crates/elastos-server/src/owned_copies/register.rs', 'Stored'): frozenset({'entries', 'head', 'schema'}),
        ('elastos/crates/elastos-server/src/person_move.rs', 'Cleared'): frozenset({'cleared_at', 'files', 'from', 'left', 'parcel'}),
        ('elastos/crates/elastos-server/src/person_move.rs', 'Signed'): frozenset({'home', 'says', 'signature'}),
        ('elastos/crates/elastos-server/src/signed_form.rs', 'Method'): frozenset({'about', 'gives', 'takes'}),
    },
    "A person who is half way to another Home. Only the version that began a step knows how it ends.": {
        ('elastos/crates/elastos-server/src/person_move.rs', 'Sealed'): frozenset({'nonce', 'sealed'}),
        ('elastos/crates/elastos-server/src/person_move/arriving.rs', 'Arriving'): frozenset({'by', 'cleared', 'head', 'home', 'parcel', 'placed', 'receipt', 'schema', 'secret', 'stage', 'started_at'}),
        ('elastos/crates/elastos-server/src/person_move/leaving.rs', 'Leaving'): frozenset({'asked_at', 'asked_by', 'cleared', 'head', 'keys_given', 'made_at', 'parcel', 'profile', 'receipt', 'schema', 'secret', 'stage', 'who'}),
    },
    "In a maker's own project, or in this source. Home keeps none of them.": {
        ('elastos/crates/elastos-server/src/build_cmd/c_lang.rs', 'Built'): frozenset({'compiler', 'program_sha256', 'source_sha256'}),
        ('elastos/crates/elastos-server/src/build_cmd/c_lang.rs', 'Lock'): frozenset({'programs', 'schema'}),
        ('elastos/crates/elastos-server/src/service_kit.rs', 'Project'): frozenset({'description', 'keeps_files', 'name', 'operations', 'reason', 'says', 'version'}),
        ('elastos/crates/elastos-server/src/speed.rs', 'Limits'): frozenset({'app_helper_memory_mib', 'first_app_open_ms', 'home_idle_memory_mib', 'room_percent', 'standard_app_package_mib'}),
    },
}


def _module_stem(rel_posix: str) -> str:
    """Return module stem so foo.rs and foo/bar.rs map to the same module root."""
    if rel_posix.endswith(".rs"):
        return rel_posix[:-3]
    return rel_posix


def _parse_serde_types(root: Path) -> dict[tuple[str, str], dict[str, object]]:
    parsed: dict[tuple[str, str], dict[str, object]] = {}
    for path in iter_rust_prod_files(root, ("elastos/crates/elastos-server/src",)):
        rel = path.relative_to(root).as_posix()
        nt = non_test_lines(path)
        has_json = bool(JSON_LITERAL_RE.search("\n".join(pl.no_comments for pl in nt)))
        for idx, pl in enumerate(nt):
            match = TYPE_DECL_RE.search(pl.no_comments_or_strings)
            if not match:
                continue
            name = match.group(1)
            # The attributes of this type alone: what stands above ends with the item before it.
            attr_start = idx
            while attr_start and not nt[attr_start - 1].no_comments_or_strings.rstrip().endswith(("}", ";", "{")):
                attr_start -= 1
            attrs = "\n".join(nt[k].no_comments_or_strings for k in range(attr_start, idx))
            if "Serialize" not in attrs or "Deserialize" not in attrs:
                continue
            has_deny = "deny_unknown_fields" in attrs
            is_enum = "enum " in pl.no_comments_or_strings
            depth = 0
            started = False
            fields: list[str] = []
            body_lines: list[str] = []
            for k in range(idx, len(nt)):
                line = nt[k].no_comments_or_strings
                body_lines.append(line)
                if not is_enum and depth == 1 and started:
                    fm = FIELD_RE.match(line)
                    if fm:
                        fields.append(fm.group(1))
                for ch in line:
                    if ch == "{":
                        depth += 1
                        started = True
                    elif ch == "}":
                        depth -= 1
                if started and depth == 0:
                    break
                if not started and ";" in line:
                    break
            parsed[(rel, name)] = {
                "lineno": pl.lineno,
                "deny": has_deny,
                "fields": frozenset(fields),
                "body_tokens": set(IDENT_RE.findall("\n".join(body_lines))),
                "has_json": has_json,
            }
    return parsed


def _reachable_persisted_types(parsed: dict[tuple[str, str], dict[str, object]]) -> set[tuple[str, str]]:
    by_name: dict[str, list[tuple[str, str]]] = {}
    for key in parsed:
        by_name.setdefault(key[1], []).append(key)
    reachable = {key for key, info in parsed.items() if info["has_json"]}
    queue = list(reachable)
    while queue:
        cur = queue.pop()
        for token in parsed[cur]["body_tokens"]:
            for target in by_name.get(token, []):
                if target not in reachable:
                    reachable.add(target)
                    queue.append(target)
    return reachable


def _normalize_allowlist(
    allowlist: Mapping[tuple[str, str], Iterable[str]] | Iterable[tuple[str, str]] | None,
) -> dict[tuple[str, str], frozenset[str] | None]:
    if allowlist is None:
        allowlist = {**BASELINE_ALLOWLIST, **{key: fields for types in STRICT_SINCE_3_0.values() for key, fields in types.items()}}
    raw = allowlist
    if isinstance(raw, Mapping):
        return {k: frozenset(v) for k, v in raw.items()}
    return {k: None for k in raw}


def scan(
    root: Path,
    allowlist: Mapping[tuple[str, str], Iterable[str]] | Iterable[tuple[str, str]] | None = None,
    wire_exemptions: set[tuple[str, str]] | None = None,
) -> list[str]:
    """Return sorted violations for new or field-expanded persistent deny_unknown_fields types."""
    allowed = _normalize_allowlist(allowlist)
    exempt = WIRE_ONLY_EXEMPTIONS if wire_exemptions is None else wire_exemptions
    by_parent_and_name: dict[tuple[str, str], frozenset[str] | None] = {}
    for (rel, name), fields in allowed.items():
        parent_stem = _module_stem(rel)
        by_parent_and_name[(parent_stem, name)] = fields

    parsed = _parse_serde_types(root)
    reachable = _reachable_persisted_types(parsed)
    violations: list[str] = []
    for key in sorted(reachable):
        info = parsed[key]
        if not info["deny"] or key in exempt:
            continue
        rel, name = key
        cur_fields: frozenset[str] = info["fields"]  # type: ignore[assignment]
        baseline_fields: frozenset[str] | None
        found = False
        if key in allowed:
            baseline_fields = allowed[key]
            found = True
        else:
            # Allow moving a baseline type into a submodule under the same parent module
            # without adding fields.
            stem = _module_stem(rel)
            for prefix_len in range(len(stem.split("/")), 0, -1):
                candidate = "/".join(stem.split("/")[:prefix_len])
                if (candidate, name) in by_parent_and_name:
                    baseline_fields = by_parent_and_name[(candidate, name)]
                    found = True
                    break
        if not found:
            violations.append(
                f"{rel}:{info['lineno']}: {name} adds deny_unknown_fields to a reachable store type"
            )
            continue
        if baseline_fields is not None:
            added = sorted(cur_fields - baseline_fields)
            if added:
                violations.append(
                    f"{rel}:{info['lineno']}: {name} adds strict field(s) {', '.join(added)} "
                    f"(breaks downgrade/Undo readers)"
                )
    return sorted(violations)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT, help="Repository root to scan")
    args = parser.parse_args(argv)
    violations = scan(args.root.resolve())
    if violations:
        print(
            "Store Undo safety violation: new or expanded persistent JSON types must tolerate "
            "forward-evolving fields across downgrade/Undo:",
            file=sys.stderr,
        )
        print("\n".join(violations), file=sys.stderr)
        return 1
    print("Store Undo safety: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
