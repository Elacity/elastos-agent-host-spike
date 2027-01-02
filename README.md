# ElastOS Runtime

ElastOS gives you a Home: your own place for files, chat, money and AI, on your
own computer. You sign in with a passkey. This repository has the program that
runs a Home, the apps that come with it, and what you need to build your own.

Runtime is the core of it. An app gets nothing by itself: it asks, Runtime
checks who asks and for what, and only then does it happen.

- What version 3 does and what it does not do yet:
  [release notes](docs/RELEASE_3.0.md)
- How to install, update and remove it: [install guide](docs/INSTALL.md)
- What it protects and what it does not: [SECURITY.md](SECURITY.md)
- What changed from release to release: [changelog](elastos/CHANGELOG.md)

## Install from the publisher

You need a Mac with an Apple chip, or Linux 6.2 or newer with Landlock, on
x86_64 or aarch64. Windows and Macs with an Intel chip are not supported.

**Updating from 2.0.2?** Once Home finishes the update to version 3, it cannot
go back to version 2. Stop Home with Ctrl+C. [Copy the whole data folder and
the program](docs/UPGRADE_FROM_2.0.2.md#before-the-update) before you install.
Keep both copies private. You need both to restore 2.0.2.
If Home still trusts the old publisher key, [run the installer once](docs/INSTALL.md#compare-and-change-the-release-signer).

**Check the publisher's key.** Compare the installer's `Maintainer key:` line
with this full key. If they differ, press Ctrl+C to stop the installer.

`did:key:z6MkgwHd2BCWe1jHMXPiR6H1q1RFPcv1YzhMbK5G1kBarbfe`

```bash
curl -fsSL https://elastos.elacitylabs.com/install.sh | bash
```

The installer checks the signed release, installs Home and opens it.
Keep the terminal open while you use Home. To open Home again later, run
`elastos home --browser`. If a new shell does not find `elastos`, add
`$HOME/.local/bin` to PATH.

## What is still open

- **No independent security review exists yet.** The repository has the
  [scope](docs/security-audit/SCOPE.json) and the
  [rules](docs/security-audit/PROTOCOL.md) for one.
- **Home itself is trusted.** Home can currently obtain every app's capability,
  so a compromised Home can reach those apps' authority.
- **The lock does not hide everything.** The Runtime account and root can read
  the files on the disk also while Home is locked. Once the owner has set a Home
  passphrase, the keys to private files and to the Wallet accounts that Home made
  are encrypted with it; until then, an updated Home keeps them readable beside
  the data.
  [Stored keys and recovery](SECURITY.md#stored-keys-and-recovery) says which
  data stays plain.
- **Whoever runs the computer is trusted.** They can read keys while Home is in
  use. Do not keep wallets or private data on a Home that somebody else hosts for
  you.
- **A Recovery Kit is a secret and no backup of your files.** The Recovery Kit
  restores the same Profile signing seed and the same built-in Wallet private
  keys that were in the export. A new passkey controls sign-in only; it does not
  replace those keys. If your device or a Recovery Kit copy was stolen, move
  funds to new wallet keys. In **This Home > Security**, exchange your identity key.
  If you made and confirmed a **renewal file** before the theft, you need that
  file now. If you never confirmed one, each contact must call you and enter
  your 24 digits.
  [A stolen identity key](SECURITY.md#a-stolen-identity-key) says what that can
  and cannot do.

[Open today](SECURITY.md#open-today) lists the open security points, and the
[release notes](docs/RELEASE_3.0.md#known-limits) list the known limits.

## How apps and helper programs are kept apart

Home draws sealed WebAssembly apps. Each runs in a closed worker process with
limits on memory and work. Only Creator, Custody, Player, Reader and File Viewer
are web pages in tabs of their own.

Providers are the native programs that do work for Runtime, such as keeping
files or signing. The did provider and the wallet provider start through
`ProviderBridge::spawn_confined` in
`elastos/crates/elastos-server/src/server_infra.rs`. macOS starts them with
`sandbox-exec` under a Seatbelt profile whose first lines are `(deny default)`
and `(deny network*)`. On Linux x86_64 and aarch64 the child gets only the rights
that Runtime admitted. Every other operating system refuses that start.

The model provider and the local AI engine start in boxes of their own: on macOS
under Seatbelt profiles that begin with `(deny default)` and `(deny network*)`,
on Linux x86_64 and aarch64 with Landlock and seccomp. The other native providers
start in a box too, or not at all. The Browser's virtual machine has a box that
hides Home's private folders and does not list every right.
[SECURITY.md](SECURITY.md#current-isolation-and-target-boundary) says more.

## Build from source

The workspace requires Rust 1.95 or newer.

```bash
cargo install just
just build
just test
```

A source build is not a complete install, and passing tests do not show that an
installed Home or Browser works. [Getting started](docs/GETTING_STARTED.md)
explains how to run a source build and how to make an app. Run `just verify`
before you hand off a change.

## Repository layout

```text
elastos-runtime/
├── elastos/       # Runtime: the Rust workspace
├── capsules/      # Apps and providers that come with Home
├── docs/          # Guides, contracts, architecture
├── examples/      # Examples for developers
├── lab/           # Experiments and their tests, not part of a release
└── scripts/       # Build, checks, release and operator tools
```

People see "apps"; the code and the developer documents say "capsules".

## Read next

- [Documentation map](docs/README.md): every guide and contract
- [Principles](PRINCIPLES.md) and [architecture](docs/ARCHITECTURE.md)
- [Capsule authoring](docs/CAPSULE_AUTHORING.md): how to write an app
- [Command matrix](docs/COMMAND_MATRIX.md): every command
- [GitHub issues](https://github.com/elastos/elastos-runtime/issues): known gaps
  and planned work

## License

[MIT](LICENSE). Parts that others made keep their own licences. Home lists them
in This Home > About, and [scripts/notices](scripts/notices/parts.json) has the
record of each.
