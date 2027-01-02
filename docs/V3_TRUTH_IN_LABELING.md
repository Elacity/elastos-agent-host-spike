# v3 Truth-in-Labeling Matrix

This matrix states what ElastOS Runtime proves in the v3.0 candidate and what
v3.0 still lacks. Each row names a capability area, its status, what is already
proved in tree, what is missing, and the proof paths or commands that ground the
claim. The [acceptance runner](../scripts/v3-acceptance/run.py) groups checks
by journey. A journey can cover several checks. The developer pages in
journey 34 and the starter app in journey 11 both contribute to CC-2.
Home owns the user journey; Runtime owns grants and
settlement; UI surfaces present state and never grant authority.

The [wiring table](V3_WIRING_STATUS.md) lists the calls in the default build
and identifies separate binaries and test-only paths. Line numbers follow each cited source path.
The [demo script](V3_DEMO.md) shows the everyday journeys and what each one
cannot do yet.

## Status values

- `shipped-v3.0` — proved on the candidate tree and treated as default product
  behaviour for the named area.
- `partial-v3.0` — a bounded part is proved; the row names what is missing.
- `missing-v3.0` — not default product behaviour yet.
- `pending-v3.0-check` — the result is open.

| ID | Area | Status | Shipped in v3.0 (proved) | Missing in v3.0 | Proof paths & commands |
| --- | --- | --- | --- | --- | --- |
| TIL-01 | Install, signed updates and rollback | shipped-v3.0 | Signed installs and updates bind binary and component hashes. The update controller checks readiness and attempts to restore the previous release if startup fails. | Broader whole-Home backup and multi-device replica stories | `elastos/crates/elastos-server/src/update_controller.rs` (supervise_new_generation_until_ready), `elastos/crates/elastos-server/src/update.rs` (auto_rollback_failed_generation), `scripts/install.sh`, `scripts/setup-source-home.sh`, `scripts/public-install-home-frontdoor-smoke.sh`, `scripts/installed-provider-verify.sh`, `docs/INSTALL.md` |
| TIL-02 | Passkey sign-in, locked-Home custody and Recovery Kit | partial-v3.0 | Passkey sign-in, principal-root protection and Recovery Kit restore of Profile and built-in Wallet keys. Owners can lock and unlock the wrapped recovery key on Unix and change its passphrase. On macOS and Linux the key store of the computer can open Home beside the passphrase; it is off until the owner turns it on. | Hosted-operator protection (#209); locked-Home OS-user protection (#210); fuller backup and recovery (#567) | `elastos/crates/elastos-server/src/home_key_custody.rs` (wrap_keys, unlock_existing, lock), `elastos/crates/elastos-server/src/api/home_lock_gateway.rs` (custody::wrap, HomeKeyVault::unlock_existing, HomeKeyVault::lock), `scripts/home-passkey-virtual-auth-smoke.mjs`; `scripts/ci-installed-home-journey.mjs`; `SECURITY.md` |
| TIL-03 | Executable capsules, confined key-free worker and typed UI | partial-v3.0 | Home runs each Component in a closed worker process of its own, with memory and fuel limits. The separate worker runs Bus v1 and v2 guests and holds none of Home's keys. Runtime checks signed bundles from the release and from publishers the owner approved. Documents uses typed frames (`ui@0.2`). The release ships System, Archive, Library, Marketplace, Wallet, WalletConnect, Assistant, People, Chat, Inbox and Browser as sealed `ui@0.3` components. Sharing is in System. | Give each app a revocable capability (#173). Virtual machines for apps other than Browser (#285). | `elastos/crates/elastos-server/src/worker_load_home.rs`, `elastos/crates/elastos-component-worker/src/load.rs`, `elastos/crates/elastos-component-worker/src/resident.rs`, `elastos/crates/elastos-runtime/src/provider/worker_tests.rs`, `elastos/crates/elastos-server/src/third_party_install.rs`, `docs/V3_WIRING_STATUS.md`, `scripts/documents-typed-frame-installed-smoke.mjs`, `SECURITY.md` |
| TIL-04 | Native provider confinement and CID-bound provider installs | partial-v3.0 | Runtime confines `did`, `wallet` and `model` on supported macOS and Linux hosts. The separate engine `llama-server` is optional. Runtime confines it when installed. The localhost, object and chain providers use path allow-lists. The other native providers start under a `FencePlan`, and the Browser's virtual machine in a box that hides Home's private folders. Runtime stages providers by CID and checks installed hashes against `components.json`. | Extend confinement to remaining native launch paths (#173) and expand marketplace packaging. | `elastos/crates/elastos-runtime/src/provider/os_entry.rs`, `elastos/crates/elastos-runtime/src/provider/model_plan.rs`, `elastos/crates/elastos-runtime/src/provider/engine_plan.rs`, `elastos/crates/elastos-server/src/server_infra.rs` (spawn_confined, spawn_path_allow, spawn_confined_model), `elastos/crates/elastos-provider-fence/src/stdio.rs`, `elastos/crates/elastos-server/src/confine_helper_tests.rs`, `elastos/crates/elastos-server/src/provider_install.rs`, `elastos/crates/elastos-server/src/stage_cmd.rs`, `scripts/installed-provider-verify.sh`, `components.json`, `SECURITY.md` |
| TIL-05 | Local and hosted AI | partial-v3.0 | Signed local model admission, confined local replies and cancellation. The hosted request broker starts on macOS and Linux, and holds a daily limit for each connection. | Hosted-operator hardening for private hosted use (#209); broader hosted retention UX | `elastos/crates/elastos-server/src/server_infra.rs` (spawn_confined_model, model_provider_egress::start), `docs/MODEL_PROVIDER.md`, `scripts/ci-installed-home-journey.mjs`; `scripts/ci-installed-journeys.sh`; `SECURITY.md` |
| TIL-06 | Two-Home collaboration | partial-v3.0 | Adding a person by their ID, their yes in Inbox, and signed direct messages, photos and files between two installed Homes with the time of delivery | Offline mailbox, multi-device pairing, user-created groups, wider discovery | `scripts/v3-acceptance/path-23-friend.py`; `scripts/ci-installed-two-home-journey.mjs`; `scripts/ci-installed-journeys.sh`; `docs/COLLABORATION_HANDOFF.md`; `docs/DEFERRED_WORK.md` |
| TIL-07 | Wallet and consequence-aware approvals | partial-v3.0 | Inbox and Wallet approval with passkey step-up; Turn Off / Revoke fail-closed cleanup | Trusted-display binding of seen text to the approved effect (#178) | `docs/WALLET_PROVIDER.md`; `scripts/auth-wallet-focus-smoke.sh`; `scripts/inbox-wallet-approval.test.mjs`; `SECURITY.md` |
| TIL-08 | Browser VM isolation and exit consent | partial-v3.0 | Runtime-owned Browser Engine, Exit and Net path; consent then Stop with revoked grant | Broader target media proof and remote-engine hardening where artifacts are not yet staged | `docs/BROWSER_ACCEPTANCE.md`; `docs/MAC.md`; `scripts/browser-objective-audit.mjs`; `SECURITY.md` |
| TIL-09 | Protected content, dKMS and host trust | partial-v3.0 | Principal-root protected writes and host trust. The `home` profile installs Creator, Player, Reader and the media, protect and decrypt providers. Custody stays hidden from default Home. Both it and `custody-provider` are `--with`-only. A paid app installs and opens only for a person who holds its pass, and checks that pass itself. Marketplace puts a pass up for sale, shows its price and sends the purchase request to Wallet. The installed rehearsal uses a test chain for the sale and purchase. | A sale and purchase on a live chain. Default activation of protected content and custody (#91), external cryptographic review (#48); hosted-operator and locked-Home OS-user protection (#209, #210); whole-Home backup (#567) | `docs/PROTECTED_CONTENT.md`; `docs/STORAGE_AND_ACCESS.md`; `elastos/crates/elastos-server/src/host_trust.rs`; `scripts/v3-acceptance/path-05-paid-content.py`; `scripts/v3-acceptance/path-22-paid-app.py`; `scripts/protected-content-installed-e2e-proof.sh`; `scripts/check-product-data.mjs`; `components.json`; `ROADMAP.md`; `SECURITY.md` |
| TIL-10 | Agents under shared authority | partial-v3.0 | Home includes Helper. Agents are off until the owner enables them in System. Each has its own identity and signing key. Home rejects missing or old agent records. Assistant opens the selected agent's task form in System. The owner approves each request and each plan, all at once or step by step. An approved plan has up to eight steps. It can read the owner's named files and ask the model chosen in Assistant. | Writing tasks inside Assistant and child limits | `elastos/crates/elastos-server/src/agents.rs`; `elastos/crates/elastos-server/src/agent_signing_key.rs`; `elastos/crates/elastos-server/tests/wire_u14_agent_identity.rs`; `scripts/v3-acceptance/path-06-agents.py`; `scripts/v3-acceptance/path-24-agent.py`; `docs/AGENT_ARCHITECTURE.md`; `docs/DEFERRED_WORK.md` |
| TIL-11 | Trusted-core budget and red-team gates | shipped-v3.0 | Core-size budget check; trusted-code allow-list; red-team source gate; product-data wording gate | Later budget moves only when a named change lands with its own proof | `elastos/CORE-BUDGET`; `elastos/trusted-code.json`; `scripts/core-size.py --check`; `scripts/trusted-code.py`; `scripts/redteam-gate.py`; `scripts/check-product-data.mjs`; `docs/TRUSTED-CODE.md` |

## What five checks prove, and what v3 still asks

Each entry gives the scope of the check and identifies what it leaves out.
For BUS-2, a message can wait for a closed app. A question needs the other
app to be open when it arrives.

- **CORE-2:** Neither the part of Home that talks to the browser nor the one that
  serves its pages holds a key. **Missing for v3:** the same for a Home whose keys a
  system service holds.
- **BUS-1:** An app names each interface that it uses, with its version. Eight
  interfaces have a version of their own: core, screen, parts, messages, files,
  connections, commands and the pass of a paid app. **Missing for v3:** the interface for
  commands still takes a right and a person as text. In the others both are handles of one run.
- **BUS-2:** An app reaches the apps of a person's contacts and nobody else: it sends
  messages, and it asks one of their apps a question and gets the answer. It names
  the person, never a computer. **Missing for v3:** a question to an app that is not open.
- **CC-1:** A script takes a developer's steps from a new app to its preview in less
  than 10 minutes. The app library comes with each project and is not published yet.
  **Missing for v3:** a published library, and a try by a new developer.
- **CC-3:** An app that one Home publishes is found, installed and updated on another
  Home, and so is a service: a helper program of another person, in a box of its own
  after a yes. **Missing for v3:** nothing of the first plan that we know of.

## How to read a row

A `shipped-v3.0` row means the named proof paths exist on disk and the product
path treats that behaviour as default. A `partial-v3.0` row keeps
the proved slice honest and names what is still missing. A
`missing-v3.0` row must not be presented as default-shipped in v3.0. Off-by-default
Cargo features, Home-hidden components, and open `SECURITY.md` findings are never
labelled as default-shipped v3.0 behaviour.
