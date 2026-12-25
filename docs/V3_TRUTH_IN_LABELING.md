# v3 Truth-in-Labeling Matrix

This matrix states what ElastOS Runtime proves in the v3.0 candidate and what
follows in v3.1. Each row names a capability area, its status, what is already
proved in tree, what stays out of v3.0, and the proof paths or commands that
ground the claim. Home owns the user journey; Runtime owns grants and
settlement; UI surfaces present state and never grant authority.

The [wiring table](V3_WIRING_STATUS.md) lists the calls in the default build
and identifies separate binaries and test-only paths. Line numbers follow each cited source path.
The [demo script](V3_DEMO.md) shows the everyday journeys and what each one
cannot do yet.

## Status values

- `shipped-v3.0` — proved on the candidate tree and treated as default product
  behaviour for the named area.
- `partial-v3.0-continued-v3.1` — a bounded v3.0 slice is proved; named follow-up
  stays in v3.1.
- `planned-v3.1` — not default product behaviour in v3.0.
- `pending-v3.0-check` — still open; resolved before the v3.0 release freeze.

| ID | Area | Status | Shipped in v3.0 (proved) | Follows in v3.1 (not in v3.0) | Proof paths & commands |
| --- | --- | --- | --- | --- | --- |
| TIL-01 | Install, signed updates and rollback | shipped-v3.0 | Signed installs and updates bind binary and component hashes. The update controller checks readiness and attempts to restore the previous release if startup fails. | Broader whole-Home backup and multi-device replica stories | `elastos/crates/elastos-server/src/update_controller.rs`:2051, `elastos/crates/elastos-server/src/update.rs`:2112-2155, `scripts/install.sh`, `scripts/setup-source-home.sh`, `scripts/public-install-home-frontdoor-smoke.sh`, `scripts/installed-provider-verify.sh`, `docs/INSTALL.md` |
| TIL-02 | Passkey sign-in, locked-Home custody and Recovery Kit | partial-v3.0-continued-v3.1 | Passkey sign-in, principal-root protection and Recovery Kit restore of Profile and built-in Wallet keys. Owners can lock and unlock the wrapped recovery key on Unix. | Hosted-operator protection (#209); locked-Home OS-user protection (#210); fuller backup and recovery (#567) | `elastos/crates/elastos-server/src/home_key_custody.rs`:380-385, `elastos/crates/elastos-server/src/api/home_lock_gateway.rs`:155,181,194, `scripts/home-passkey-virtual-auth-smoke.mjs`; `scripts/ci-installed-home-journey.mjs`; `SECURITY.md` |
| TIL-03 | Executable capsules, confined key-free worker and typed UI | partial-v3.0-continued-v3.1 | Home runs each Component in a closed worker process of its own, with memory and fuel limits. The separate worker runs Bus v1 and v2 guests and holds none of Home's keys. Runtime checks signed bundles from the release and from publishers the owner approved. Documents, People, Sharing and Archive use typed frames. | Give each app a revocable capability (#173). Virtual machines for apps other than Browser (#285). | `elastos/crates/elastos-server/src/worker_load_home.rs`, `elastos/crates/elastos-component-worker/src/load.rs`, `elastos/crates/elastos-component-worker/src/resident.rs`, `elastos/crates/elastos-runtime/src/provider/worker_tests.rs`, `elastos/crates/elastos-server/src/third_party_install.rs`, `docs/V3_WIRING_STATUS.md`, `scripts/documents-typed-frame-installed-smoke.mjs`, `SECURITY.md` |
| TIL-04 | Native provider confinement and CID-bound provider installs | partial-v3.0-continued-v3.1 | Runtime confines `did`, `wallet` and `model` on supported macOS and Linux hosts. The separate engine `llama-server` is optional. Runtime confines it when installed. The localhost, object and chain providers use path allow-lists. Runtime stages providers by CID and checks installed hashes against `components.json`. | Extend confinement to remaining native launch paths (#173) and expand marketplace packaging. | `elastos/crates/elastos-runtime/src/provider/os_entry.rs`, `elastos/crates/elastos-runtime/src/provider/model_plan.rs`, `elastos/crates/elastos-runtime/src/provider/engine_plan.rs`, `elastos/crates/elastos-server/src/server_infra.rs`:525,584,1542,1998,2012, `elastos/crates/elastos-server/src/confine_helper_tests.rs`, `elastos/crates/elastos-server/src/provider_install.rs`, `elastos/crates/elastos-server/src/stage_cmd.rs`, `scripts/installed-provider-verify.sh`, `components.json`, `SECURITY.md` |
| TIL-05 | Local and hosted AI | partial-v3.0-continued-v3.1 | Signed local model admission, confined local replies and cancellation. The hosted request broker starts on macOS. | Hosted-operator hardening for private hosted use (#209); broader hosted retention UX | `elastos/crates/elastos-server/src/server_infra.rs`:1998,2012,2052-2054, `docs/MODEL_PROVIDER.md`, `scripts/ci-installed-home-journey.mjs`; `scripts/ci-installed-journeys.sh`; `SECURITY.md` |
| TIL-06 | Two-Home collaboration | partial-v3.0-continued-v3.1 | Adding a person by their ID, their yes in Inbox, and signed direct messages between two installed Homes with the time of delivery | Offline mailbox, attachments, multi-device pairing, user-created groups, wider discovery | `scripts/v3-acceptance/path-23-friend.py`; `scripts/ci-installed-two-home-journey.mjs`; `scripts/ci-installed-journeys.sh`; `docs/COLLABORATION_HANDOFF.md`; `docs/DEFERRED_WORK.md` |
| TIL-07 | Wallet and consequence-aware approvals | partial-v3.0-continued-v3.1 | Inbox and Wallet approval with passkey step-up; Turn Off / Revoke fail-closed cleanup | Trusted-display binding of seen text to the approved effect (#178) | `docs/WALLET_PROVIDER.md`; `scripts/auth-wallet-focus-smoke.sh`; `scripts/inbox-wallet-approval.test.mjs`; `SECURITY.md` |
| TIL-08 | Browser VM isolation and exit consent | partial-v3.0-continued-v3.1 | Runtime-owned Browser Engine, Exit and Net path; consent then Stop with revoked grant | Broader target media proof and remote-engine hardening where artifacts are not yet staged | `docs/BROWSER_ACCEPTANCE.md`; `docs/MAC.md`; `scripts/browser-objective-audit.mjs`; `SECURITY.md` |
| TIL-09 | Protected content, dKMS and host trust | partial-v3.0-continued-v3.1 | Principal-root protected writes and host-trust primitives in default Home; protected-content and custody components stay `--with`-only (hidden from default Home) with an installed proof harness. A paid app installs and opens only for a person who holds its pass, and checks that pass itself. | A price and Buy for an app in Marketplace: today the pass comes from elsewhere. Default-Home protected-content and custody enablement (#91); external cryptographic review (#48); hosted-operator and locked-Home OS-user protection (#209, #210); whole-Home backup (#567) | `docs/PROTECTED_CONTENT.md`; `docs/STORAGE_AND_ACCESS.md`; `elastos/crates/elastos-server/src/host_trust.rs`; `scripts/v3-acceptance/path-05-paid-content.py`; `scripts/v3-acceptance/path-22-paid-app.py`; `scripts/protected-content-installed-e2e-proof.sh`; `scripts/check-product-data.mjs`; `components.json`; `ROADMAP.md`; `SECURITY.md` |
| TIL-10 | Agents under shared authority | partial-v3.0-continued-v3.1 | Agents are in the program and off in every Home until its owner turns them on in System; an agent has an identity and signing key of its own, its owner approves each request and plan, and Home refuses an older or missing agent record; v3.0 ships no agent app, and System says so beside the switch | An agent app in the release and a way to hand it a task from Assistant; a plan of more than one step, with a model's answer in it; child limits | `elastos/crates/elastos-server/src/agents.rs`; `elastos/crates/elastos-server/src/agent_signing_key.rs`; `elastos/crates/elastos-server/tests/wire_u14_agent_identity.rs`; `scripts/v3-acceptance/path-06-agents.py`; `scripts/v3-acceptance/path-24-agent.py`; `docs/AGENT_ARCHITECTURE.md`; `docs/DEFERRED_WORK.md` |
| TIL-11 | Trusted-core budget and red-team gates | shipped-v3.0 | Core-size budget check; trusted-code allow-list; red-team source gate; product-data wording gate | Later budget moves only when a named v3.1 change lands with its own proof | `elastos/CORE-BUDGET`; `elastos/trusted-code.json`; `scripts/core-size.py --check`; `scripts/trusted-code.py`; `scripts/redteam-gate.py`; `scripts/check-product-data.mjs`; `docs/TRUSTED-CODE.md` |

## How to read a row

A `shipped-v3.0` row means the named proof paths exist on disk and the product
path treats that behaviour as default. A `partial-v3.0-continued-v3.1` row keeps
the proved slice honest and names the boundary that still belongs to v3.1. A
`planned-v3.1` row must not be presented as default-shipped in v3.0. Off-by-default
Cargo features, Home-hidden components, and open `SECURITY.md` findings are never
labelled as default-shipped v3.0 behaviour.
