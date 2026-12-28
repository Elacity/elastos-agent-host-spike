#!/usr/bin/env python3
"""Prevent god-file growth in production Rust files and cap new files at 1500 lines."""

from __future__ import annotations

import argparse
from pathlib import Path
import sys

SCRIPT_DIR = Path(__file__).resolve().parent
ROOT = SCRIPT_DIR.parent
sys.path.insert(0, str(SCRIPT_DIR / "lib"))

from rust_source_scan import iter_rust_prod_files, non_test_lines  # noqa: E402

NEW_FILE_MAX_PROD_LINES = 1500

# Production line ceilings (excluding #[cfg(test)] / #[cfg(all(..., test))] items) of the
# larger files, as they were when the official 2.1 line was joined into 3.0. None may grow.
RATCHET_MAX_PROD_LINES: dict[str, int] = {
    'capsules/browser-engine-adapter/src/main.rs': 2649,
    'capsules/chain-provider/src/main.rs': 6477,
    'capsules/chat-room-ui/src/lib.rs': 8211,
    'capsules/home-cli/src/line_views.rs': 1513,
    'capsules/ipfs-provider/src/main.rs': 3657,
    'capsules/ipfs-provider/src/public_store.rs': 1568,
    'capsules/model-provider/src/adapters.rs': 3874,
    'capsules/model-provider/src/journal.rs': 2733,
    'capsules/model-provider/src/state.rs': 1729,
    'capsules/protected-content-decrypt-provider/src/lib.rs': 1589,
    'capsules/protected-content-protect-provider/src/lib.rs': 1924,
    'capsules/webspace-provider/src/main.rs': 4061,
    'elastos/crates/elastos-bundle-identity/src/lib.rs': 1502,
    'elastos/crates/elastos-common/src/manifest.rs': 2115,
    'elastos/crates/elastos-compute/src/providers/bus2_ui.rs': 1746,
    'elastos/crates/elastos-compute/src/providers/component.rs': 6852,
    'elastos/crates/elastos-protected-content-contracts/src/pool.rs': 3039,
    'elastos/crates/elastos-protected-content-contracts/src/runtime_release_operation.rs': 1565,
    'elastos/crates/elastos-protected-content-custody/src/node_store.rs': 1877,
    'elastos/crates/elastos-protected-content-provider-contracts/src/decrypt.rs': 2734,
    'elastos/crates/elastos-protected-content-provider-contracts/src/media.rs': 3915,
    'elastos/crates/elastos-protected-content-provider-contracts/src/protect.rs': 1724,
    'elastos/crates/elastos-protected-content-runtime/src/coordinator.rs': 1563,
    'elastos/crates/elastos-protected-content-runtime/src/mint_journal.rs': 5959,
    'elastos/crates/elastos-provider-fence/src/stdio.rs': 2689,
    'elastos/crates/elastos-provider-fence/src/stdio/linux.rs': 1672,
    'elastos/crates/elastos-runtime/src/provider/bridge.rs': 3670,
    'elastos/crates/elastos-runtime/src/provider/registry.rs': 3299,
    'elastos/crates/elastos-server/src/agents.rs': 3126,
    'elastos/crates/elastos-server/src/api/agent_plane.rs': 1504,
    'elastos/crates/elastos-server/src/api/auth_gateway.rs': 7695,
    'elastos/crates/elastos-server/src/api/capsule_inventory/preparation.rs': 4470,
    'elastos/crates/elastos-server/src/api/gateway.rs': 2850,
    'elastos/crates/elastos-server/src/api/gateway_agents.rs': 2365,
    'elastos/crates/elastos-server/src/api/gateway_browser.rs': 5034,
    'elastos/crates/elastos-server/src/api/gateway_browser_remote.rs': 2114,
    'elastos/crates/elastos-server/src/api/gateway_browser_sessions.rs': 3973,
    'elastos/crates/elastos-server/src/api/gateway_browser_stream.rs': 1763,
    'elastos/crates/elastos-server/src/api/gateway_home_cli_mint.rs': 1575,
    'elastos/crates/elastos-server/src/api/gateway_home_runtime.rs': 3490,
    'elastos/crates/elastos-server/src/api/gateway_home_system.rs': 9954,
    'elastos/crates/elastos-server/src/api/gateway_home_token.rs': 2396,
    'elastos/crates/elastos-server/src/api/gateway_inbox.rs': 2444,
    'elastos/crates/elastos-server/src/api/gateway_inspect_actions.rs': 1762,
    'elastos/crates/elastos-server/src/api/gateway_marketplace_buy.rs': 1606,
    'elastos/crates/elastos-server/src/api/gateway_marketplace_listing.rs': 1997,
    'elastos/crates/elastos-server/src/api/gateway_model_service.rs': 1902,
    'elastos/crates/elastos-server/src/api/gateway_models.rs': 1545,
    'elastos/crates/elastos-server/src/api/gateway_passkey_step_up.rs': 1577,
    'elastos/crates/elastos-server/src/api/gateway_provider_proxy/creator_publish.rs': 3958,
    'elastos/crates/elastos-server/src/api/gateway_provider_proxy/custody_buy.rs': 1840,
    'elastos/crates/elastos-server/src/api/gateway_provider_proxy/library_transfer.rs': 1547,
    'elastos/crates/elastos-server/src/api/gateway_public_web_viewer.rs': 1888,
    'elastos/crates/elastos-server/src/api/gateway_public_web_viewer_backend.rs': 1533,
    'elastos/crates/elastos-server/src/api/gateway_room.rs': 2597,
    'elastos/crates/elastos-server/src/api/gateway_transaction_effects.rs': 2585,
    'elastos/crates/elastos-server/src/api/home_door.rs': 1635,
    'elastos/crates/elastos-server/src/api/model_provider_config.rs': 2278,
    'elastos/crates/elastos-server/src/api/model_provider_egress.rs': 1954,
    'elastos/crates/elastos-server/src/api/routes.rs': 2194,
    'elastos/crates/elastos-server/src/auth.rs': 10144,
    'elastos/crates/elastos-server/src/auth/reads.rs': 1554,
    'elastos/crates/elastos-server/src/auth/wallet_signin.rs': 1775,
    'elastos/crates/elastos-server/src/bundle_admission.rs': 3592,
    'elastos/crates/elastos-server/src/carrier.rs': 11289,
    'elastos/crates/elastos-server/src/chat_cmd.rs': 1839,
    'elastos/crates/elastos-server/src/collaboration_contact_store.rs': 4540,
    'elastos/crates/elastos-server/src/collaboration_core.rs': 3560,
    'elastos/crates/elastos-server/src/collaboration_direct_messages.rs': 2308,
    'elastos/crates/elastos-server/src/collaboration_discovery_runtime.rs': 4818,
    'elastos/crates/elastos-server/src/content.rs': 11428,
    'elastos/crates/elastos-server/src/custody_consent.rs': 3667,
    'elastos/crates/elastos-server/src/custody_pool_setup.rs': 3123,
    'elastos/crates/elastos-server/src/documents.rs': 1760,
    'elastos/crates/elastos-server/src/home_cmd.rs': 3595,
    'elastos/crates/elastos-server/src/install_transaction.rs': 2653,
    'elastos/crates/elastos-server/src/library.rs': 12718,
    'elastos/crates/elastos-server/src/loader_census_tests/trust_columns.rs': 2971,
    'elastos/crates/elastos-server/src/localhost_file_migration.rs': 1801,
    'elastos/crates/elastos-server/src/main.rs': 3244,
    'elastos/crates/elastos-server/src/notifications.rs': 1503,
    'elastos/crates/elastos-server/src/operator_control.rs': 2227,
    'elastos/crates/elastos-server/src/protected_content_config.rs': 1960,
    'elastos/crates/elastos-server/src/protected_content_runtime.rs': 2541,
    'elastos/crates/elastos-server/src/protected_content_runtime/creator.rs': 5246,
    'elastos/crates/elastos-server/src/protected_content_runtime/custody.rs': 2859,
    'elastos/crates/elastos-server/src/protected_content_runtime/listing.rs': 3605,
    'elastos/crates/elastos-server/src/protected_content_runtime/viewer.rs': 5265,
    'elastos/crates/elastos-server/src/provider_install.rs': 2132,
    'elastos/crates/elastos-server/src/public_ipfs_store.rs': 1634,
    'elastos/crates/elastos-server/src/publish.rs': 1919,
    'elastos/crates/elastos-server/src/resource_bridge.rs': 5384,
    'elastos/crates/elastos-server/src/room_service.rs': 5751,
    'elastos/crates/elastos-server/src/runtime.rs': 8687,
    'elastos/crates/elastos-server/src/runtime_control.rs': 2434,
    'elastos/crates/elastos-server/src/server_infra.rs': 3268,
    'elastos/crates/elastos-server/src/setup.rs': 9016,
    'elastos/crates/elastos-server/src/supervisor.rs': 1657,
    'elastos/crates/elastos-server/src/update.rs': 2546,
    'elastos/crates/elastos-server/src/update_controller.rs': 4570,
    'elastos/crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs': 5837,
    'elastos/crates/elastos-wallet-contract/src/lib.rs': 1700,
}


def scan(root: Path, ceilings: dict[str, int] | None = None) -> list[str]:
    """Return sorted violation strings for Rust files exceeding size ceilings."""
    limits = RATCHET_MAX_PROD_LINES if ceilings is None else ceilings
    violations: list[str] = []
    for path in iter_rust_prod_files(root, ("elastos/crates", "capsules")):
        rel = path.relative_to(root).as_posix()
        prod_lines = len(non_test_lines(path))
        cap = limits.get(rel, NEW_FILE_MAX_PROD_LINES)
        if prod_lines > cap:
            kind = "ratchet ceiling" if rel in limits else "new-file cap"
            violations.append(f"{rel}: {prod_lines} prod lines exceeds {kind} {cap}")
    return sorted(violations)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT, help="Repository root to scan")
    args = parser.parse_args(argv)
    violations = scan(args.root.resolve())
    if violations:
        print(
            "Rust file-size ratchet failed (split large logic into focused modules):",
            file=sys.stderr,
        )
        print("\n".join(violations), file=sys.stderr)
        return 1
    print("Rust file-size ratchet: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
