# Getting started with ElastOS Runtime

## Install from the publisher

The public installer looks up signed releases for Linux x86_64/aarch64 and macOS Apple silicon. Intel Mac and other OS families fail closed. See the [Mac runbook](MAC.md) for source-home staging.

```bash
curl -fsSL https://elastos.elacitylabs.com/install.sh | bash
```

The installer installs Runtime, sets up the Home profile, and opens Home. Keep
the terminal open while you use Home. If a new shell does not find `elastos`,
add `$HOME/.local/bin` to PATH. The
[installation guide](INSTALL.md#installed-files) explains how to inspect the
selected signed manifest and installed component registry. A public install
receives only the components in that manifest. Source and installed artifacts
have separate identities. [Install/update acceptance](https://github.com/elastos/elastos-runtime/issues/89)
owns publication-parity evidence. The normal Home path does not need a separate `elastos serve` process.

The current default Home exposes Assistant, Chat (Community), System, People,
Wallet, Library, Marketplace, Creator, and Inbox. Documents has no icon: it
shows a text that you open in Library. On Apple Silicon Macs it also exposes
Browser. On some Linux ARM64 computers you can
[turn Browser on](INSTALL.md#jetson); on Linux x86-64 choose a remote Browser Engine.

The first page asks for your name and your passkey. Then Home offers a strong
passphrase, which you need after a restart, and saves your Recovery Kit with
the same button. Keep the kit away from this computer. The first desktop asks
what you would like to do first: invite a friend, bring in photos and files, or
ask the Assistant. If the kit is not saved, Home reminds you.

Home runs while its terminal is open. To open Home again after you close it,
run `elastos home --browser`.

Only one live host may own an ElastOS data home at a time. Do not run
`elastos` and `elastos serve` against the same home at the same time. The
[command matrix](COMMAND_MATRIX.md) shows whether a command owns a Runtime,
reuses one, or needs none.

Useful next commands:

```bash
elastos home --status
elastos update --check
```

Open Library from Home to work with your files. The source Home profile
includes Library, Documents and their content backend. For an installed release,
its signed manifest determines the available components.

Two windows can work on the same file. If both save it, or one renames, moves or
deletes it while the other saves, the one that comes too late changes nothing
and says so. Open the file again there. An app that does not say which version
it has read can still replace a newer one.

The same install also provides the operator runtime for `serve`, remote node
control, WASM `run`, and non-interactive capsule work. Data `run` and
interactive packaged capsules use the lanes in the command matrix. MicroVM
capsules are not available in this release: `elastos run` refuses them.
[Installing ElastOS](INSTALL.md) documents setup, trust, and updates.
[Sites](SITES.md) documents the `elastos site` operator commands.

## Build from source

Prerequisites:

- Rust 1.95 or newer
- Git
- `just`, installed with `cargo install just`
- Linux with KVM only when working on crosvm or microVM paths

Build and test:

```bash
cargo install just
just build
just test
```

After the build, check the release binary:

```bash
elastos/target/release/elastos --version
```

A source-built binary is not a self-contained install. The checkout provides
source code and `components.json`, but it does not add a trusted publisher to
the user's `sources.json`. Run source commands from the repository root so the
binary can find repository assets.

For local source proof without changing a normal user home:

```bash
just local-carrier-setup-smoke
just home-frontdoor-smoke
```

These commands are developer checks. They do not prove the public installer
path. Use [Installing ElastOS](INSTALL.md) when testing the signed installer.

Before handing off a change, run `just verify`. It runs the full repository
gate, including lint and workspace tests.

### Source-built trusted source example

If you operate a trusted release source, add it explicitly:

```bash
ELASTOS_DEV_HOME="$HOME/elastos-dev-home"
mkdir -p "$ELASTOS_DEV_HOME"

HOME="$ELASTOS_DEV_HOME" XDG_DATA_HOME="$ELASTOS_DEV_HOME/.local/share" \
./elastos/target/release/elastos source add \
  --name local-dev \
  --publisher did:key:PUBLISHER_KEY \
  --connect-ticket CONNECT_TICKET \
  --publisher-node-id PUBLISHER_NODE_ID \
  --install-path "$PWD/elastos/target/release/elastos"

HOME="$ELASTOS_DEV_HOME" XDG_DATA_HOME="$ELASTOS_DEV_HOME/.local/share" \
./elastos/target/release/elastos source show

HOME="$ELASTOS_DEV_HOME" XDG_DATA_HOME="$ELASTOS_DEV_HOME/.local/share" \
./elastos/target/release/elastos setup

HOME="$ELASTOS_DEV_HOME" XDG_DATA_HOME="$ELASTOS_DEV_HOME/.local/share" \
./elastos/target/release/elastos
```

Replace the uppercase placeholders with values from the source you control.
`source add` follows an existing source; it does not create a publisher from a
checkout. The separate data root isolates this run from the installed Home. A Mac
finds the data root from `HOME` and does not read `XDG_DATA_HOME`; Linux reads
`XDG_DATA_HOME` first. So set both in every command. Do not copy another
installation's `sources.json` into it.

## macOS source staging

Mac source staging is an operator workflow, not a public install. Home-only
staging requires an isolated source home, the offline principal-root readiness
step, and the platform restart script. Browser VM guest artifacts are required
only for Browser proof. Follow [MAC.md](MAC.md) rather than starting the gateway
by hand.

## Create a capsule

Install Rust with the `wasm32-unknown-unknown` target. On Linux, run
`cc --version` to check for the C compiler named `cc`. The release includes
the preview worker, so you can run `elastos capsule dev` without setting up Home.
If `init` lists a missing tool, follow the
[installation instructions](developers/start.md#what-you-need).

An app is a WASM Component that uses `elastos.component/v1` and the interfaces
of Bus v2. This makes a small one, signs it with your own key and opens it in
your browser:

```bash
elastos capsule init my-capsule
cd my-capsule
elastos capsule build
elastos capsule sign
elastos capsule dev
```

See [Capsule authoring](CAPSULE_AUTHORING.md) for roles, manifests, templates,
build commands, and verification. Product Components do not receive WASI,
environment variables, host files, raw sockets, or direct provider authority.
This path is currently proved by the conformance fixture and authoring
template; shipped first-party UI Apps remain web projections.

## Operator paths

`elastos serve`, remote node control, WASM `run`, non-interactive capsule
execution, Browser target maintenance, and release handoff are operator
work. Data `run` needs no Runtime, while interactive packaged capsules use the
managed Home lane. See the command matrix for these paths:

- [Command matrix](COMMAND_MATRIX.md) for runtime ownership
- [Interactive runtime contract](INTERACTIVE_RUNTIME_CONTRACT.md) for terminal
  and Home return behavior
- [Scripts](../scripts/README.md) for proof and operator tooling
- [Runtime user story checklist](RUNTIME_REPO_USER_STORY_CHECKLIST.md) for
  release evidence

## Read next

- [Repository README](../README.md)
- [Architecture](ARCHITECTURE.md)
- [Glossary](GLOSSARY.md)
