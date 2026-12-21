# v3 Truth-in-Labeling Matrix

This matrix states what ElastOS Runtime proves in the v3.0 candidate and what
follows in v3.1. Each row names a capability area, its status, what is already
proved in tree, what stays out of v3.0, and the proof paths or commands that
ground the claim. Home owns the user journey; Runtime owns grants and
settlement; UI surfaces present state and never grant authority.

Status values:

- `shipped-v3.0` — proved on the candidate tree and treated as default product
  behaviour for the named area.
- `partial-v3.0-continued-v3.1` — a bounded v3.0 slice is proved; named follow-up
  stays in v3.1.
- `planned-v3.1` — not default product behaviour in v3.0.
- `pending-v3.0-check` — still open; resolved before the v3.0 release freeze.

| ID | Area | Status | Shipped in v3.0 (proved) | Follows in v3.1 (not in v3.0) | Proof paths & commands |
| --- | --- | --- | --- | --- | --- |
| TIL-01 | Install, signed updates and rollback | shipped-v3.0 | Signed install and update paths; source-home install with receipt-bound binary and component hashes | Broader whole-Home backup and multi-device replica stories | `scripts/install.sh`; `scripts/setup-source-home.sh`; `scripts/public-install-home-frontdoor-smoke.sh`; `scripts/installed-provider-verify.sh`; `docs/INSTALL.md` |
| TIL-02 | Passkey sign-in, locked-Home custody and Recovery Kit | partial-v3.0-continued-v3.1 | Passkey sign-in; principal-root protection; Recovery Kit export and restore of Profile and built-in Wallet keys | Hosted-operator protection (#209); locked-Home OS-user protection (#210); fuller backup and recovery (#567) | `elastos/crates/elastos-server/src/home_key_custody.rs`; `scripts/home-passkey-virtual-auth-smoke.mjs`; `scripts/ci-installed-home-journey.mjs`; `SECURITY.md` |
| TIL-03 | Executable capsules, confined key-free worker and typed UI | partial-v3.0-continued-v3.1 | S1 confined key-free worker holds admitted bytes only (no guest start yet); WASM Components execute in-process in Runtime with memory and fuel limits; typed UI frames on Documents; unsigned or tampered bundle refusal | Out-of-process WASM guest execution in key-free workers (#285); separate per-app revocable capabilities without ambient Home access (#173); wider interactive widget kit beyond Documents | `elastos/crates/elastos-component-worker/src/main.rs`; `elastos/crates/elastos-component-worker/src/load.rs`; `elastos/crates/elastos-server/src/bundle_admission.rs`; `scripts/documents-typed-frame-installed-smoke.mjs`; `docs/ARCHITECTURE.md`; `SECURITY.md` |
| TIL-04 | Native provider confinement and CID-bound provider installs | partial-v3.0-continued-v3.1 | OS confinement (macOS Seatbelt; Linux admitted rights, Landlock/seccomp, and private user/network namespace for `llama-server`) for `did`, `wallet`, `model` providers and `llama-server`; CID-bound provider install and stage; installed provider hash checks against `components.json` | Confinement of remaining Home native providers and replacement of raw host-process provider envelopes (#173); extra marketplace packaging and sell flows beyond the proved install path | `elastos/crates/elastos-runtime/src/provider/os_entry.rs`; `elastos/crates/elastos-runtime/src/provider/model_plan.rs`; `elastos/crates/elastos-runtime/src/provider/engine_plan.rs`; `elastos/crates/elastos-server/src/server_infra.rs`; `elastos/crates/elastos-server/src/confine_helper_tests.rs`; `elastos/crates/elastos-server/src/provider_install.rs`; `elastos/crates/elastos-server/src/stage_cmd.rs`; `scripts/installed-provider-verify.sh`; `components.json`; `SECURITY.md` |
| TIL-05 | Local and hosted AI | partial-v3.0-continued-v3.1 | Signed local model admission; confined local reply; clean cancel and stop | Hosted-operator hardening for private hosted use (#209); broader hosted retention UX | `docs/MODEL_PROVIDER.md`; `scripts/ci-installed-home-journey.mjs`; `scripts/ci-installed-journeys.sh`; `SECURITY.md` |
| TIL-06 | Two-Home collaboration | partial-v3.0-continued-v3.1 | Signed direct messages between two installed Homes with delivery settlement | Offline mailbox, attachments, multi-device pairing, user-created groups, wider discovery | `scripts/ci-installed-two-home-journey.mjs`; `scripts/ci-installed-journeys.sh`; `docs/COLLABORATION_HANDOFF.md`; `docs/DEFERRED_WORK.md` |
| TIL-07 | Wallet and consequence-aware approvals | partial-v3.0-continued-v3.1 | Inbox and Wallet approval with passkey step-up; Turn Off / Revoke fail-closed cleanup | Trusted-display binding of seen text to the approved effect (#178) | `docs/WALLET_PROVIDER.md`; `scripts/auth-wallet-focus-smoke.sh`; `scripts/inbox-wallet-approval.test.mjs`; `SECURITY.md` |
| TIL-08 | Browser VM isolation and exit consent | partial-v3.0-continued-v3.1 | Runtime-owned Browser Engine, Exit and Net path; consent then Stop with revoked grant | Broader target media proof and remote-engine hardening where artifacts are not yet staged | `docs/BROWSER_ACCEPTANCE.md`; `docs/MAC.md`; `scripts/browser-objective-audit.mjs`; `SECURITY.md` |
| TIL-09 | Protected content, dKMS and host trust | partial-v3.0-continued-v3.1 | Principal-root protected writes and host-trust primitives in default Home; protected-content and custody components stay `--with`-only (hidden from default Home) with an installed proof harness | Default-Home protected-content and custody enablement (#91); external cryptographic review (#48); hosted-operator and locked-Home OS-user protection (#209, #210); whole-Home backup (#567) | `docs/PROTECTED_CONTENT.md`; `docs/STORAGE_AND_ACCESS.md`; `elastos/crates/elastos-server/src/host_trust.rs`; `scripts/protected-content-installed-e2e-proof.sh`; `scripts/check-product-data.mjs`; `components.json`; `ROADMAP.md`; `SECURITY.md` |
| TIL-10 | Agents under shared authority | planned-v3.1 | No default-on agent product path in v3.0; the agents Cargo feature stays off the default feature list | Default-on agents under the shared authority model; child limits and product journeys | `elastos/crates/elastos-server/Cargo.toml` (`default` omits the agents feature); `elastos/crates/elastos-server/src/agents.rs`; `docs/AGENT_ARCHITECTURE.md`; `docs/DEFERRED_WORK.md` |
| TIL-11 | Trusted-core budget and red-team gates | shipped-v3.0 | Core-size budget check; trusted-code allow-list; red-team source gate; product-data wording gate | Later budget moves only when a named v3.1 change lands with its own proof | `elastos/CORE-BUDGET`; `elastos/trusted-code.json`; `scripts/core-size.py --check`; `scripts/trusted-code.py`; `scripts/redteam-gate.py`; `scripts/check-product-data.mjs`; `docs/TRUSTED-CODE.md` |

## Web gateway policy

Protection is partial. Home checks an owner-only local policy file on macOS
and Linux. The file is unsigned. These checks establish file ownership and
permissions. A signed web-gateway policy remains open in [SECURITY.md](../SECURITY.md#signed-web-gateway-policy).

## How to read a row

A `shipped-v3.0` row means the named proof paths exist on disk and the product
path treats that behaviour as default. A `partial-v3.0-continued-v3.1` row keeps
the proved slice honest and names the boundary that still belongs to v3.1. A
`planned-v3.1` row must not be presented as default-shipped in v3.0. Off-by-default
Cargo features, Home-hidden components, and open `SECURITY.md` findings are never
labelled as default-shipped v3.0 behaviour.
