# Runtime Versioning

Strict release versioning policy for `elastos-runtime`.

This borrows the useful parts of the Elacity SDK versioning standard while adapting them to this repo's reality:

- one coordinated runtime release train, not independently versioned packages
- one checked publish ceremony, not auto-publish on every merge
- one root changelog in [`elastos/CHANGELOG.md`](../elastos/CHANGELOG.md)

This repo currently has three distinct version layers. They should not be read as if they mean the same thing:

1. **Core runtime release train**
   - the coordinated workspace line under [`elastos/Cargo.toml`](../elastos/Cargo.toml)
   - read its version from the workspace manifest; release status belongs in the release issue on GitHub
   - the workspace version is source package metadata; the signed public
     release carries the stamped version

2. **Stamped public release version**
   - the publish/install/update version injected through `ELASTOS_RELEASE_VERSION`
   - this is what installed Runtime binaries and published app capsules report to users
   - non-stamped source builds may append `-dev`
   - providers do not read it: they report their crate version, so a new release
     version alone no longer changes provider bytes (dependencies and toolchain still
     can); the Runtime accepts a provider by its protocol version and request/response
     schemas, never by its reported version

3. **Capsule-local package version**
   - many standalone capsules and helper tools still carry local package versions like `0.1.0`
   - these are package-development identities, not the coordinated public runtime release identity
   - if a published artifact is stamped, the stamped release version is the user-facing truth

Current rule:

- use the stamped identity for the signed public release; the workspace
  version alone does not identify the installed product
- treat capsule-local `0.1.0` values as local package metadata unless and until the repo intentionally unifies them
- do not present capsule-local `0.1.0` values as if they supersede or contradict a stamped public release

Reference inspiration:

- Elacity SDK versioning standard: <https://elacity.gitbook.io/elacity-sdks/versioning>
- Semantic Versioning 2.0.0: <https://semver.org/>
- Conventional Commits: <https://www.conventionalcommits.org/>

## Version Scheme

ElastOS runtime releases use SemVer:

```text
MAJOR.MINOR.PATCH[-prerelease]
```

Preferred examples:

- `1.0.0`
- `1.2.3-alpha.1`
- `1.2.3-rc.1`
- `1.2.3-beta.3`

Rejected examples:

- `1.2.3-alpha1`
- `1.2.3-rc31`
- `1.2.3-beta3`

Use dotted prerelease identifiers such as `-rc.31`, not `-rc31`.

## Meaning

- `MAJOR`
  Breaking public contract changes.
  Examples:
  - breaking CLI behavior or command names
  - breaking install/update contract changes
  - breaking rooted namespace changes such as `localhost://...` contract shifts
  - breaking capability or release-manifest semantics

- `MINOR`
  Backward-compatible new capability.
  Examples:
  - a new user or operator command
  - a new first-party capsule or provider
  - a new additive site/share/webspace workflow
  - a new platform tier or artifact in a compatible release contract

- `PATCH`
  Backward-compatible fixes and hardening.
  Examples:
  - bug fixes
  - proof or ceremony hardening
  - install/update reliability fixes
  - public-surface coherence fixes

## Pre-release Policy

Use `-alpha.N` for a signed test release published while a version is still
being built (the 0.8.0 test releases ran to `0.8.0-alpha.26`). Use `-rc.N` for
a signed candidate that precedes its final version. The version order of the
2.1.0 series is `2.1.0-rc.1`, `2.1.0-rc.2`, then `2.1.0`.
The 2.0.2 series went from `2.0.2-rc.1` to `2.0.2-rc.3`, `2.0.2-rc.4`,
and `2.0.2`. The signed `2.0.2-rc.2` candidate was never published.
A monthly source release (a repository tag; signed releases over Carrier are
the only binary distribution) uses plain `X.Y.Z`; its notes state what is not
ready for users.
The release issue on GitHub records the active release and its evidence.

Current rule:

- test release: `X.Y.Z-alpha.N`
- unstable public candidate: `X.Y.Z-rc.N`
- stable release: `X.Y.Z`

The release channel and the version are related but not identical:

- channels decide where a release head points: `stable`, `canary`, `jetson-test`
- the version string describes the release artifact itself

Do not invent ad hoc suffixes. If a new prerelease class is needed, update this policy and the checked publish flow together.

## Source vs Published Identity

When reading logs, audits, or UI banners, use this interpretation:

- **Published install**
  - should show the stamped public release version, for example `1.2.3`

- **Source build without publish stamping**
  - may show the coordinated workspace version with `-dev`
  - for example, workspace version `1.2.3` becomes `1.2.3-dev`
  - this means “current source build”, not “published release”

- **Capsule manifest examples or local package metadata**
  - may still show `0.1.0`
  - this is not a sign that the public runtime reverted to `0.1.0`

The repo should avoid hiding this distinction. If an audit or user-facing surface can only display one version string, prefer the stamped public release version when available.

## Commit Discipline

Commit messages should follow Conventional Commits so release intent is legible:

- `feat:` -> usually `MINOR`
- `fix:` -> usually `PATCH`
- `feat!:` or `BREAKING CHANGE:` -> `MAJOR`
- `docs:`, `test:`, `chore:`, `ci:` -> no automatic bump by themselves

Unlike the Elacity SDK monorepo, this repo does not currently derive versions automatically from commit history. The operator still chooses the next version intentionally during publish. The commit convention is used here for clarity, reviewability, and changelog quality.

## Changelog Policy

This repo keeps one coordinated release changelog:

- [`elastos/CHANGELOG.md`](../elastos/CHANGELOG.md)

That matches the coordinated runtime release train better than per-crate changelogs. A publish is not complete unless the changelog and public status story are honest about what changed.

A release section's Added, Changed, Fixed, Removed and Security bullets are what System shows, without their headings, before someone updates. `scripts/release-platform-input-test.py` holds every section dated from 31 October 2026 to the release-notes rules (#507): plain text for a person using Home, one standalone line per bullet, no internal terms, and an issue number only where a bullet states a limit.

## Publishing a release

A release moves through three places: GitHub builds it without keys, the
operator Mac prepares and signs it, and the seed imports and serves it. Choose
the version by the contract change (see Meaning) and update the changelog first;
`scripts/publish-release.sh` checks the version format with
[`scripts/check-versioning.sh`](../scripts/check-versioning.sh). The changelog needs a
`[X.Y.Z]` section of the version itself, in words for people: System shows it before the
update, and `python3 scripts/release-platform-input.py changes X.Y.Z` says whether it is there.

A new model catalogue is produced, signed and pinned before release preparation, with the same key.
The release refuses a pin without `model-catalog.json`, and a source whose `components.json` pins no model catalogue
or no Community network, because people have both from earlier releases.
(1) Prepare the pinned Kubo with `scripts/seed-kubo-cache.sh CACHE KUBO_DATA PLATFORM`. For each model, run
`node scripts/ci-model-package.mjs produce FIXTURE OUT DID KUBO_DATA` with its pinned fixture (`scripts/pinned-smollm2-fixture.json`,
`scripts/pinned-qwen2.5-1.5b-fixture.json`, `scripts/pinned-qwen3.5-9b-fixture.json`); it downloads and checks the pinned weights, builds `OUT/package`, prints its CID and
byte size and writes `OUT/entry.json`. Use the complete license from the pinned model or base revision, including its copyright notices. Then `node scripts/ci-model-package.mjs catalog CAT DID OUT1/entry.json OUT2/entry.json ...`
writes the unsigned `CAT/payload.json` with the entries in that order (1 to 8), after the signer's own catalogue check accepts it.
(2) Sign: `release-signer.py --policy POLICY --input-root DIR --model-catalog CAT/payload.json --output-root NEW_DIR`.
The policy approves the payload by `model_catalog_sha256`; the operator types the DID. The signer refuses a payload the Runtime would refuse,
writes `model-catalog.json` and prints its CID.
(3) Pin each `OUT/package` in the seed's Kubo with `ipfs add` and the `KUBO_ADD_FLAGS` from `scripts/ci-model-package.mjs`; each printed CID must equal its package CID.
(4) Put `model-catalog.json` at the repository root and add `model_catalog` to `components.json`: `head_cid` (the signer's CID),
`publisher_dids` (the signing DID) and `local_use` (`max_cache_bytes` 20 GiB, `max_model_memory_bytes` 9 GiB).
Keep that head stable across releases: a new head means every admitted model needs Use again.

The Community network travels the same way. The custodian signs its initial profile with
`release-signer.py --operation community-profile` ([COLLABORATION_NETWORK_PROFILE.md](COLLABORATION_NETWORK_PROFILE.md#initial-production-profile)),
which writes `collaboration-network-release-v1.json` and `collaboration-network-release-pin-v1.json`. Put the first at the
repository root and merge the second's `collaboration_network` object into `components.json` through a reviewed pull request,
then build the package. At prepare, set `RELEASE_COMMUNITY_DIR` to that signed output directory (canonical, owner-only, those
two files only). Without it prepare refuses, because the source pins the network.

Before preparing a release, the operator creates an approval file in a protected
directory outside the candidate inputs and `RELEASE_WORK`. Set `RELEASE_APPROVAL`
to its canonical absolute path. The directory and file belong to the operator
or root and permit writes only by their owner. This file is an independent
approval: preparation reads it and never creates it from downloaded inputs,
the package run or the publisher's current HTTP response.

The approval has these fields:

```json
{
  "schema": "elastos.release.approval/v1",
  "repository": "elastos/elastos-runtime",
  "source": {"commit": "APPROVED_SOURCE_COMMIT", "tree": "APPROVED_SOURCE_TREE"},
  "workflow": {
    "commit": "APPROVED_BUILDER_COMMIT",
    "tree": "APPROVED_BUILDER_TREE",
    "ref": "refs/heads/develop"
  },
  "delivery": {
    "MAINTAINER_DID": "APPROVED_SIGNING_DID",
    "PUBLISHER_GATEWAY": "https://APPROVED_PUBLISHER_ORIGIN",
    "PUBLISHER_NODE_ID": "APPROVED_CARRIER_NODE_ID",
    "SOURCE_CONNECT_TICKET": "APPROVED_CARRIER_TICKET",
    "IPNS_NAME": "APPROVED_IPNS_NAME"
  },
  "gh": {"path": "/ABSOLUTE/PATH/TO/INSTALLED/GH", "sha256": "APPROVED_GH_SHA256"}
}
```

Replace the descriptive values with independently verified identities. Source H
and builder W are full Git commit/tree IDs and may differ. Approve W's complete
workflow source, its helper code and pinned actions, rather than just its YAML
filename. The producer ref is `refs/heads/develop`. Approve
H through the ordinary exact-source CI acceptance flow before preparation.
The independent source approval is deliberate key-owner trust; direct signer
calls retain this operator boundary. Prepare and seed-upgrade enforce the CI gate.
Approve the publisher tuple from the existing operator trust record. The Carrier node is
its 64-character lower-case transport ID; every endpoint in the base32 JSON ticket
has that same ID. A new ticket or delivery identity requires a new approval.
The IPNS field can be empty when the approved delivery uses Carrier alone.
The installed `gh` executable has a canonical path outside candidate inputs and
a SHA-256 pin. It supports the attestation verification flags used by the signer.

1. **Build.** Run the `Release package` workflow from `develop`
   ([`.github/workflows/release-package.yml`](../.github/workflows/release-package.yml))
   with the source commit, the install version N and the update version N+1.
   For release preparation leave `seed_package` enabled and `build_only` off.
   `prepare` compares the seed's attested receipt too.
   The seed receipt binds the package to the same relay as the native builds.
   The operator controls any later seed upgrade separately.
   Before starting the builders, admission compares the source's previous
   release pin with the public head and checks the oldest update path, version
   order, relay, stable workspace version and user-facing change notes.
   A prerelease pair needs notes for both versions. For a stable N, only N
   needs notes. Admission also verifies its tag and source tree on `main`.
   If the head changed, follow step 5 and run CI on the updated source.
   For a build exercise only, set `build_only` and clear `seed_package`.
   This mode omits the release head and notes checks, seed build and attestations.
   Preparation requires a fresh release run.
   Supply the qualified common ARM64 Browser archive's CID, independent SHA-256
   and exact byte size. The operator builds that guest outside CI from the
   committed Debian and Python locks, packages it once, and retains it in the
   publisher artifact store under its canonical CID filename. The archive of an
   earlier release fits only while the guest's inputs are the same; otherwise the
   Mac and ARM64 jobs refuse it after they have built Runtime and fetched it. Look first:
   `python3 scripts/browser-vm-image-inputs.py | jq -r .sha256` must equal
   `inputs_sha256` in the archive's `browser-vm-rootfs-manifest.json`. If it
   differs, run `scripts/build/build-browser-vm-rootfs.sh --out-dir DIR` on ARM64
   Linux as root, put its four files into a folder of their own beside `bin/node`,
   and pack that folder with `scripts/package-browser-vm-image.py`. Open a website
   with it before you publish it: prepare a release with the archive on a Mac and
   on ARM Linux, and run `scripts/v3-acceptance/real_browser.py` there. No other
   test has a real image, and without one this says NO RESULT. Configure the
   repository variables `BROWSER_IMAGE_PUBLISHER_DID` and
   `BROWSER_IMAGE_PUBLISHER_NODE_ID`; an optional
   `BROWSER_IMAGE_CONNECT_TICKET` secret supplies the direct bootstrap route.
   The candidate Runtime downloads this input with `source fetch-file` through
   the existing Carrier file stream. It checks the pinned peer, length and hash
   before image admission. Mac and Linux ARM64 consume the same archive; x86-64
   selects a remote Engine. Guest images remain outside CI builds.
   The source is the approved commit on `develop`. The run builds native pairs for
   `aarch64-darwin`, `x86_64-linux` and `aarch64-linux` (Jetson). N+1 reuses
   N's support bytes. Home's own compiled apps (Documents, Archive, People,
   Sharing and Helper) are compiled once by `scripts/build-release-components.sh`, and all
   three systems pack those files: a release has one file of each app, and the
   compilers of two systems make other bytes of the same source. Each pair uses fresh Cargo directories and checks versions,
   source and support parity; ARM64 also passes the Jetson compatibility gate.
   Each Linux pair also gets its [second Runtime](#two-linux-runtimes), built for
   both processors in the model engine's Ubuntu 22.04 container.
   Build jobs have read-only permissions. Fresh hosted attester jobs execute W's
   helpers, read the downloaded payloads as inert data, and seal source H/tree and
   version from the original workflow inputs and admission output. The attesters
   hash every payload and publish small `release-proof-*` artifacts with receipts
   and bundles. Candidate scripts and executables stay in the build jobs.
   The job summary records each native artifact's ID and digest.
   Leave `seed_package` on, as it is by default: step 2 refuses a run without the seed's attested receipt.
2. **Prepare.** On the operator Mac, from a clone of this repository, run
   `scripts/release-publish.sh prepare RUN_ID VERSION`. Before it downloads
   anything, it refuses unless `scripts/update-hop-previous-release.json` at
   source H names the release head the origin serves now (its `head_cid`), so
   H's CI update journey started from the release users run; step 5 moves that
   pin. It also refuses a source without `scripts/update-hop-oldest-release.json`
   (see [Skipped releases](#skipped-releases)). N+1 of a pair keeps N's source
   and so its pin; it passes once the public
   head is the head this Mac signed for N from the same run and that head
   follows the pin. It checks that the run
   succeeded from approved W/ref/event and that source H is on `develop`, downloads
   and verifies all three platform artifacts with their native name suffixes
   and certificate-authenticated proof attempts. A retained native artifact from an earlier attempt can use its original
   proof or a fresh proof from a later attempt in the same approved run. All selected
   artifacts bind the same H/tree; the latest overall run must succeed. This permits
   a Linux-only retry to preserve good Mac build bytes. The native name suffix
   is a selection label; GitHub's certificate authenticates the proof attempt.
   Each proof binds the selected artifact's immutable ID and ZIP digest.
   Prepare passes one
   `--platform-input PLATFORM=DIR` per platform. Prepare also requires successful
   CI at that exact source commit, from a `develop` push or `develop` merge group,
   with every required job completed successfully. Whatever branch protection
   requires, a release needs the CI jobs `required`, `source-home-macos`,
   `engine-box-static` and `release-upstream-inputs`. A merge group skips the last
   three, so wait until the CI run of the push to `develop` has ended. For a Mac-only preview, run
   `scripts/release-publish.sh prepare RUN_ID VERSION aarch64-darwin`. The Mac
   coordinator requires `aarch64-darwin` in every selection; only a single
   platform uses `--preview-platform`. Prepare checks out the exact source as
   a worktree, takes Kubo from the Mac build, checks the public bootstrap against
   the independent delivery approval, copies the seed's
   current `publish-state.json` and runs `scripts/publish-release.sh
   --prepare-only` in an isolated data directory. Before that, build the folder
   identity helper from this clone:

   ```sh
   (cd elastos && cargo build --locked -p elastos-bundle-identity --bin bundle-cid)
   ```

   prepare checks `elastos/target/debug/bundle-cid` and copies its bytes into
   the private `tools/bundle-cid` path under the version's work directory.
   This executable copy has one link and owner-only access, including when Cargo
   hard-links its build output. prepare pins the copy's path and SHA-256 and
   passes it into the clean worktree as `ELASTOS_BUNDLE_CID_BIN`.
   Set `ELASTOS_BUNDLE_CID_BIN` to select a reviewed source helper outside this
   clone. prepare checks its ownership and permissions before creating work.
   `publish-release.sh` requires the same helper before it attaches CIDs. Prepare then binds the Community
   network: with `RELEASE_COMMUNITY_DIR`, the custodian's pin must equal the
   source pin and name the exact startup-file bytes, network ID and signer set
   the release carries, and the package's own `aarch64-darwin` Runtime must
   accept the file with `elastos collaboration-config verify`; the signer
   refuses a pin whose file, network ID or signer set differ.
3. **Sign.** `scripts/release-publish.sh policy VERSION SIGNER KEY OPENSSL BUNDLE_CID`
   writes the exact signer policy (with the current `develop` head, the
   independent approval file's path and SHA-256, and `bundle_cid` as
   `{path, sha256}`) and prints the `release-signer.py` command. `BUNDLE_CID`
   is the helper prepare printed, the same file it passed as
   `ELASTOS_BUNDLE_CID_BIN`. The signer refuses a policy without that pin, and
   it refuses to invent a folder CID when the helper file is missing. The installed signer verifies W/tree/ref and that W's
   `release-package.yml` equals `develop`'s, the GitHub-hosted certificate
   identity, event, run and exact proof attempt, then binds each receipt to its
   selected native artifact ID, digest and name suffix and the frozen
   native bytes. Every published file is attested bytes, except
   `components-PLATFORM.json`, which must equal the manifest the signer
   re-derives from the approved source `components.json` and each platform's
   attested `components.json`. It shows source, builder, publisher tuple and approval digest
   before the operator types the DID. The source admission gate still applies.
   A network, outage or rate-limit failure refuses with a retry message,
   distinct from a provenance refusal; the printed command gives the signer the
   operator's `gh auth token` through a file descriptor, which avoids anonymous
   rate limits and keeps the token out of every argv.
4. **Import.** `scripts/release-publish.sh seed VERSION SIGNED_DIR` prints the
   seed sequence for the seed's publication tool (`/opt/elastos/release-tools/elastos`
   by default, or `RELEASE_SEED_PUBLISH_RUNTIME` when overridden): copy the
   signed installer and manifests, rebuild the rest from the selected CI
   artifacts, verify every hash, stop the service, run the preflight, import,
   and start the service. The import sends no gossip. Older publication tools
   still print `No running runtime found` after the commit; that is expected,
   and the sequence accepts only that error. The publication tool admits only
   release files it knows: the first release that carries
   `collaboration-network-release-v1.json` needs a publication tool with
   Community network admission. Run `seed-upgrade` from a package that has it to
   install `/opt/elastos/release-tools/elastos` and `/opt/elastos/release-source`
   before this import. The tool uses the seed's existing signed provider; its
   preflight admits the new release files. An older publication tool's preflight
   refuses an unknown release file before it imports anything. A release lists
   paired capsule records as described below. **3.0.0 is the exception:** import it
   with the publication tool of 2.x that the seed has. A tool of 3.0 starts the
   seed's provider only from an installed release with v2 records, and 3.0.0 is the
   first one that has them. Its preflight still passes; the import then says "this
   Home's release predates signed capsule records" and changes nothing. Upgrade the seed's
   own installation to 3.0.0 after the import, and run `seed-upgrade` after that.
   After the import, and after every later start of the service, ask for
   `PUBLISHER_GATEWAY/release.json` once yourself: the seed hashes its whole
   publication for the first request, about 3.3 GB, and `install.sh` waits at most
   30 seconds for an answer.
5. **Pin for CI.** Run `python3 scripts/update-hop-compare.py pin-previous-release`
   and merge the updated `scripts/update-hop-previous-release.json` into `develop`.
   It checks the signed head and release the seed now serves. Every pull
   request's CI update journey then starts from this release, and the next
   `prepare` refuses a source without it.

### Capsule record compatibility

The signed release contains two record lists for the same archives.
`capsule_records` carries the nine-field `elastos.capsule.record/v1` payloads,
signed under `elastos.capsule.record.v1`, so older supported Homes can update.
`capsule_records_v2` carries `elastos.capsule.record/v2` payloads, signed under
`elastos.capsule.record.v2`, with the installed folder's `bundle_cid`.
Runtime requires v2 and verifies that v1 equals v2 after removing `bundle_cid`
and changing the schema. Both lists have the same rows and signer identities.
The v1 key can be removed after every supported Home is at or above the release
that introduced the paired lists.

The signer derives both lists from verified components. Records name the
capsule's declared version and stay byte-identical while its bytes and identity
stay unchanged. A folder beyond the 64 MiB walk budget or the 174-leaf per-file
UnixFS limit installs and passes release-closure checks using the archive CID as
its bundle CID. At launch, Runtime checks the cached archive against the signed
size and SHA-256. For a raw CID, Runtime compares its digest with that SHA-256.
For a dag-pb CID, Runtime rebuilds the CID with Kubo's balanced UnixFS layout.
It uses 256 KiB chunks, up to 174 links per node, and dag-pb leaves for the
release import's CIDv0. For CIDv1, it checks the raw-leaf and dag-pb leaf profiles.
Runtime compares the result with the signed bundle CID and refuses other codecs. It compares the installed tree and its receipts with
the archive, loads the component from the verified archive bytes, and checks
its release dependencies with the walk budget left after counting the tree. Folders
within the walk limits still launch through the folder walk. Two empty lists
describe a release with zero capsule rows. A Home whose release lacks v2 records
requires an update before capsule admission.

A component that `components.json` marks with `"agent_app": true` gets one more
statement. The signer adds `agent_apps` to the release: for each marked app an
`elastos.capsule.agent/v1` payload with its name and `bundle_cid`, signed under
`elastos.capsule.agent.v1`, and it prints them before the operator confirms. The
packaging workers have no key, so the app's own manifest carries no signature.
Runtime lets an agent run only as a folder that is named there. A Home that does
not know the list ignores it. The signer refuses a release in which a marked app
is missing, so `scripts/publish-release.sh` packs it with Home's other apps.
`scripts/check-product-data.mjs` says before a push when it does not.

**A final release** (`X.Y.Z`) uses the same steps and is published on
`stable`; prereleases are published on `canary`. The seed serves one head, and
a Home subscribed to `canary` also accepts a newer `stable` head from its
trusted signer, so one signed stable head reaches canary Homes in System, and
stable Homes and fresh installs through `install.sh`. A stable Home never
accepts a canary head, and running `install.sh` again moves a canary Home to
`stable`. Before step 1, merge the version change (`elastos/Cargo.toml` and the
changelog) into `develop`, merge the release pull request from `develop` into
`main`, and tag its `develop` commit `vX.Y.Z`. Build that commit in step 1.
Prepare refuses unless the tag names the source commit, `main` contains it and
has the same tree, `elastos/Cargo.toml` has that version and all three
platforms are selected. The policy pins the tag for the signer, which checks
again, before and after the DID is typed, that the tag names the source and
that `main` contains it with the same tree; the stable release needs a signer
copy installed from this source.

The seed only answers requests. It serves three Carrier ops: `release_head`
(the signed head), `content_fetch` (any object by CID, from its Kubo pins) and
`file` (a file by name, for older Homes and for parts without a CID). It keeps
every published release pinned, so supported Undo targets and upgrades from
older Homes stay available. For the update procedure, see
[INSTALL.md](INSTALL.md#how-updates-reach-your-home).

The seed first needs a publisher-signed installed release, including its matching
IPFS provider. Use the signed installer to establish this complete installation.
Every signed-installer seed also runs `seed-upgrade` to install the publication
tool at `/opt/elastos/release-tools/elastos` and its matching source at
`/opt/elastos/release-source`, because the signed service binary omits that
publication helper checkout. Run `seed-upgrade` again when a release needs newer
admission code. Use the same independent approval and run the workflow with
`seed_package` set, then `scripts/release-publish.sh seed-upgrade RUN_ID` prints
the steps after the operator Mac verifies the approved producer, attested
payloads and successful exact-source CI. The steps install the exact source at
`/opt/elastos/release-source` and the CI Runtime at
`/opt/elastos/release-tools/elastos`, which `seed VERSION SIGNED_DIR` uses by
default (set `RELEASE_SEED_PUBLISH_RUNTIME` on the operator Mac only to select
another publication tool path).

The seed's signed installation owns its service Runtime, IPFS provider,
`components.json` and installed release record. The tool installation and
upgrades preserve this set. Signed publication uses that installed provider,
and the tool checks its bytes against the seed's signed release at every start.
A service Runtime upgrade uses the signed release installation flow, which
updates the complete set together. A seed is its own source, and the update
stops the service that gives it the files, so a copy of the installation has to answer
meanwhile: stop the service, copy the service's whole home, start the copy's
`gateway` at the same addresses, run `elastos update` and `elastos setup` on the
original (without `carrier_bind_addr` in its `config.toml` for that time, because the copy
has that port), end the copy, start the service. The seed needs glibc 2.39 or newer.

Both seed sequences check sudo and their output paths before stopping the
service. An `EXIT` trap starts the service again after a failed step.
`seed-upgrade` checks the producer and exact-source CI through the same
acceptance boundary as `prepare`. Its printed commands retain the approved
payload hashes and source tree before installation.

Unsigned preparation has a separate, named **key-free preparation exception**.
The isolated coordinator imports public native artifacts by CID before the
custodian signs a release, so it can run before it has an installed signed
release. Its shell helper starts the admitted input's IPFS provider directly.
The helper receives no signing keys and publishes no release head; the
custodian signs the frozen output and Runtime owns signed publication through
`PublicationProvider::start`. This exception covers unsigned preparation only.

Historical artifacts that lack fresh-job receipt attestations need a new run from
an approved builder containing this workflow and its complete helper closure.
Activate the workflow on the approved canonical ref and record its exact W/tree
before dispatch. Exercise receipt verification with an isolated disposable-key
fixture before production signing; local parser fixtures alone do not prove the
GitHub OIDC certificate and CLI integration. Install the updated signer and verifier before using
the new preparation flow; retain independent tool pins and the operator approval
under their existing access controls. Changing the workflow ref, source, ticket or
tools is an explicit new approval, rather than preparation-time discovery.

The seed needs `curl`, `jq` and `unzip`, and about 35 GB of free space for a release of
three systems: the import keeps the downloads, the unpacked inputs, the signed set, a
snapshot, the served files and the copy in Kubo side by side. About 6 GB of that stay;
remove `RELEASE_SEED_STAGE/VERSION` when the release is accepted.

Seed details come from `RELEASE_SEED`, `RELEASE_SEED_DATA`,
`RELEASE_SEED_UNIT`, `RELEASE_SEED_STAGE`, `RELEASE_SEED_RUNTIME`,
`RELEASE_SEED_USER` and optional `RELEASE_SEED_PUBLISH_RUNTIME` (default
`/opt/elastos/release-tools/elastos`), not from this repository. `RELEASE_SEED_DATA` is the
service's `$XDG_DATA_HOME/elastos` (absolute, ending in `/elastos`); the seed
scripts export its parent as `XDG_DATA_HOME`. Publish N first; after N is
accepted on a real install, prepare N+1 from the same run before its artifacts
expire (14 days), with N's work directory (and the `signed` directory the policy
command writes there) still in `RELEASE_WORK`. The printed seed commands carry
every value as one shell word; `seed` refuses a signed head whose `signer_did`
is not a `did:key` or whose `prev_head_cid` is not a canonical CID, and a first
publication (no `prev_head_cid`) may start without saved publish state.

## Two Linux Runtimes

A Linux platform of a release has two Runtime files. They are built from the same
source with the same compiler and start the same providers, apps and components.

| File | Release field | C library | Runs on | Loads a connection module |
| --- | --- | --- | --- | --- |
| `elastos-PLATFORM` | `binary` | musl, linked in | every Linux system | no |
| `elastos-PLATFORM-glibc` | `glibc.binary` | the system's glibc | glibc `glibc.min_version` or newer | yes |

The second Runtime is linked with glibc 2.35, the version of Ubuntu 22.04 and Jetson
Linux 36, which the release's model engine needs too. `scripts/build-glibc-runtime.sh`
refuses to build with any other version. `scripts/verify-glibc-runtime.py` reads the
finished file wherever a release is prepared: its loader, the libraries it needs, the
glibc symbols it asks for, and that it can load a module at all. The newest of these
symbols gives `min_version`, so the file itself says on which systems it starts.
`scripts/prepare-release-platform.sh --glibc-runtime DIR` takes it only with the
receipt of the same commit, version, meeting point and compiler. Without that option
a platform has the static Runtime alone, which stays a complete release.

Which file a computer has:

- **Installer.** It takes the second Runtime when `getconf GNU_LIBC_VERSION` names at
  least `min_version`, and the static one on every other system. It starts the file
  once; if that fails, it installs the static one, and if the start was stopped from
  outside, it installs nothing. `--static` asks for the static one.
- **Update and Undo.** They install the kind that is installed now. When the release
  has no second Runtime, or it does not start on this computer, they go on with the
  static one. A file that differs from its signed digest stops the update either way.
  "Does not start" is an answer of the program or of the system that loads it. A
  check without an answer ends the update with nothing changed, and the Home keeps its
  kind: one that ran out of time, was stopped from outside, or got no box to run in.
- **Changing it.** Run the installer again, with or without `--static`. It replaces
  the Runtime of the same version and leaves the data alone.

`scripts/linux-runtimes-install-journey.py` tries this with the two files of a
release and the real installer. The release workflow runs it on both processors.

This Runtime and the one of the Mac also carry the connection module
[Direct line](CONNECTION_MODULE.md#direct-line-the-module-that-comes-with-elastos), built
for the same target just before them. The release scripts refuse a Runtime without it.

Releases before 3.0 know only `binary`. Their updates install the static Runtime, and
an Undo to one of them does too. The publisher's own Runtime and the installed signer
must be from 3.0 before they accept a release with a second Runtime.

## Skipped releases

A Home may skip any number of releases, as long as no release ships what the
oldest supported updater refuses. An updater refuses a whole signed release
whose components use a schema or a component kind (`strategy`) it does not
know. `scripts/update-hop-oldest-release.json` names the oldest release that
still updates in System, with the component kinds its signed releases ship.
The source gate (`update-hop-compare.py check-oldest-start`, through its test)
refuses a checkout whose `components.json` that release's updater cannot read
or install, and `scripts/release-publish.sh prepare` refuses a source without
the pin. When it and the previous pin name one release, CI's update journey
runs that start in full. To ship such a change anyway, decide that Homes on the
pinned release run install.sh once, say so in the release notes, and move the
pin with `python3 scripts/update-hop-compare.py pin-oldest-release` (it takes
the previous pin and reads that release's signed components from the origin).

An installed AI engine is a folder without write permission, and updaters before
3.0.0 cannot replace one. From 3.0.0 on, a Home replaces its engine itself. While the
oldest release is older than that, the same check requires the engine packages of
2.0.2 byte for byte on Mac and ARM Linux, which every updater leaves alone.
`published` in `scripts/release-upstream-recipes.json` names them. Release preparation
fetches those bytes from the publisher and ships them again; `source` names the
engine that CI builds and tests.

Linux x86-64 has no `published`: 3.0.0 ships the engine that CI builds there, with a
library for each kind of processor. The one of 2.0.2 has no AVX and is many times
slower. This has a price for one group, a Home older than 3.0.0 on that system that
has a local model. Without a model no engine is installed and the update goes on as
ever. With one, the older updater stops at the engine:

- In System it says each time that the update could not be completed. It changes
  nothing, but leaves about 440 MB in a `.tmp` folder. The first start of 3.0 removes it.
- `elastos update` has changed other parts by then. Home then does not start:
  "Permission denied". No older release can be told to stop before that.

`install.sh` finishes both. The last sentence of the 3.0.0 notes says so, because in
System it stands beside the button and the error stands above all of them. Keep it in
the notes of every release while people still update from 2.0.2 or 2.1.

A Home that still meets such a release does not change. From the release after
0.8.0-alpha.15, System and `elastos update` then say the install command is
needed once and print it, `curl -fsSL '<publisher gateway>/install.sh' | bash`,
with the URL built from the gateway the Home was installed from and quoted as
one shell word. Older updaters (alpha.15 and earlier) say the publisher's signed
release is not valid for this Home.

## Verified executable starts

Before a verified start, Runtime checks the executable bytes against the
expected digest. Linux executes the open file. macOS checks a private copy
before executing it. For recovery of an older macOS release, Runtime checks
and uses the installed executable so the older release sees its installed
path and mode.

macOS makes a check of its own when it first sees a program file, and its
service for that likely crashes when the file goes away meanwhile. Then no new
program starts on this Mac for up to 20 minutes. Runtime removes a private copy
with the program that ran from it, so it asks macOS for that check before the
start (`elastos_common::first_check`). A start waits for it for at most 30
seconds. When macOS has not answered by then, the start goes on and Runtime
keeps the private copy until every question it asked has its answer. One
process asks with at most 64 threads. It keeps at most 16 copies, and at most
2 GiB of them unless one copy alone is larger. Home removes copies that an
ended process left when it starts next.

The digest check confirms the bytes that Runtime read. It does not make
those bytes immutable. On Linux and macOS, another process with the same UID
can change the bytes that exec reads after the check. Verified starts do not
provide isolation from other processes that run under the same UID.

## Withdraw a bad release

The publisher replaces the advertised release with a newer, corrected one.
Each Home checks the signed head and its own update channel. Moving the head
leaves the previous releases pinned on the seed. People who know a CID can
still request it, subject to the usual checks.

1. **Identify the affected releases.** On the [release issue](https://github.com/elastos/elastos-runtime/issues/93),
   give the affected versions and head CIDs, the symptoms, and the last good
   version and head CID for each affected channel. Tell people on a working
   version to stay there until you confirm the replacement. If either N or
   N+1 in a pair fails, hold both while you check their shared source and
   support files. Include both in the notice if the defect affects both.
2. **Help people already affected.** For an interrupted update or failed
   restart, follow [recovery](INSTALL.md#recover-an-interrupted-update) first.
   If Home reports an interrupted installation, run `install.sh` again
   [to restore the installation](INSTALL.md#how-updates-reach-your-home).
   Check which version is running. If Home still runs the bad release,
   [Undo](INSTALL.md#undo-an-update) can restore the last good release, when
   that release has signed app records. 3.0.0 is the first release with them:
   from 3.0 or later, Undo to 2.0.2 or older is refused and changes nothing.
   If 3.0.0 is the bad one, follow [the plan for it](#if-300-is-the-bad-release).
   The Home needs a connection to its trusted source and a compatible head
   signed by the currently trusted key. Run
   `elastos update --rollback-to <last good head CID>`, then
   `elastos home --browser` after success. If the source is offline, keep the
   installation and data in place and reconnect. If the key has changed, ask
   the publisher for a compatible release signed by the current key.
3. **Prepare the replacement with signed app records.** A Home on 3.0 or later
   refuses a release without them, also as a normal update. Restore the last
   good behavior on `develop`
   and test the original failure. Keep the current public head in
   `scripts/update-hop-previous-release.json` and rerun CI. An old checkout
   can point to an earlier head. For a bad prerelease pair N and N+1, build
   N+2 as the next install version, or use a later unused version if needed.
   For a bad stable release, publish a higher stable patch. A stable Home
   accepts only stable releases. Follow the [publishing steps](#publishing-a-release),
   including the stable version, tag, `main` tree and platform checks where
   applicable. After import, pin the new public head for CI in step 5.
4. **Verify and announce.** Check the head CID and version served by the
   seed. On test Homes, check the update from each affected version and
   from the last good release. Confirm that Home opens, user data is present
   and the original failure is gone. Verify a fresh install on the affected
   channel. Post the replacement version, head CID and results on the release
   issue. A Home that was offline learns of the replacement on its next
   successful check in This Home or with `elastos update --check`.

The current Runtime verifies the signed head and release, the target platform and
version, and the artifact digests before it commits a rollback. When you start
the restored Runtime, it applies its own capsule admission rules. The current
Runtime still requires v2 pins for a capsule launch or a restart claimed by
update or recovery.

### If 3.0.0 is the bad release

There is no earlier release that a Home on 3.0.0 can go back to, so the way out
is forward:

1. **Homes on 2.0.2 or older** stay there. Publishing the repair moves the head,
   and they then go straight to the repair.
2. **Homes where 3.0.0 did not start** have 2.0.2 back already.
3. **Homes on 3.0.0** keep their data where it is and wait for the repair. Do not
   tell anyone to use Undo. A person who
   [copied the data before the update](INSTALL.md#before-you-update-to-30) can
   put that copy back; what they did since then is not in it.
4. **The repair** is a higher 3.0 version. Build it from the 3.0.0 source with the
   bad change repaired or reverted, never from 2.x source: it must read the data
   that 3.0.0 wrote and carry signed app records. Its number is also above the
   paired N+1, which has the same fault.
5. **Before the head moves,** update one Home from 3.0.0 to the repair and one
   from 2.0.2 to the repair, each with data from before the update. If System
   does not open on 3.0.0, `elastos update` in a terminal installs the repair;
   test that way too, and name it in the announcement.

The seed keeps the bad release pinned, like every published one: only the head
moves, so no Home is offered it again. It stays fetchable by its CID, so an
explicit `--head-cid` or `--rollback-to` that names it still works.

## Tagging Recommendation

Use annotated repo tags for runtime releases:

```text
vX.Y.Z
vX.Y.Z-rc.N
vX.Y.Z-alpha.N
```

This repo is a coordinated release train, so package-style per-component tags are less useful than one signed repo-level release tag per publish.
