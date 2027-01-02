# WalletConnect packages

Source setup and release packaging install the [sealed screen](sealed/README.md).
Home provides its service calls and pairing picture. The earlier page and its
reviewed adapter stay in this source, and the release leaves them out. The
following readers use the page or its files.

| Reader | Files or behavior it still needs |
| --- | --- |
| Home's page and sign-in flow | `capsules/home/browser/home-shell-host.js`, `home-wallet-connector-host.js`, `wallet-signin-host.mjs` and `wallet-signin-connector.mjs` use the page's window messages when the page is installed. The older Wallet page opens the same connector. |
| Home's availability and page routes | `gateway_wallet_connectors.rs`, `gateway_walletconnect_attempts.rs`, `browser_capsules.rs` and `setup/walletconnect.rs` use the pinned SDK or its path. The server fixtures in `gateway_tests/content_sandbox.rs` and `gateway_tests/wallet/walletconnect_real_relay.rs` read the checked-in bundle. |
| Build and maintenance | `scripts/stage-walletconnect-release.mjs` checks the original adapter and SDK digest before writing Home's config. `configure-walletconnect-connector.mjs`, `vendor-walletconnect-adapter.sh`, `vendor-ui-tokens.sh` and `words.mjs` use or maintain the page assets. |
| Installed fixtures | `scripts/walletconnect-installed-policy-smoke.mjs` and `scripts/v3-acceptance/path-12-audit-records.py` read the adapter's pin from this source. `scripts/v3-acceptance/native_programs.py` lays out the page's folder only to start Home's programs. `walletconnect-connector-config-smoke.sh` writes an adapter into a test folder, and `perf1-trial.py` reports whether one is there. |
| Product checks | `scripts/check-product-data.mjs` still compares shared view assets. `scripts/wallet-connection-view-package.test.mjs` stages the page and compares its shared files. The product data tests compare the new connector interface with the original manifest. `home-clipboard-source-gate.mjs` and `wallet-connector-v2-messages.test.mjs` check the page contract. |
| Window, wallet and sign-in tests | `scripts/lib/walletconnect-*-fixture.mjs`, `lib/wallet-signin-fixture.mjs`, `walletconnect-*.test.mjs`, `wallet-signin-*.test.mjs`, `wallet-*-smoke.mjs`, `home-wallet-connector-launch-headless-smoke.mjs` and the older Wallet journey tests use page modules, the SDK or the window protocol. `scripts/fixtures/historical-test-sources.json` supplies earlier versions for comparisons. |

To find direct source readers, run
`git grep -l 'wallet-walletconnect/\(browser\|vendor\)' -- capsules/home elastos scripts`.
