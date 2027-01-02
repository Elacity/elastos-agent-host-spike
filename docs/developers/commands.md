# The commands
<!-- walk: tools -->

Every command says what it takes with `--help`. These are the ones for an app, in the order in which you need them. A test compares each help text below with the installed program.

## elastos capsule init

Makes the folder of a new app: a small program, its tests, its manifest, the app library and the interface files. Every package is pinned. With `--with-part` the app also has [a part of its own](interface-modules.md), and with `--paid` it opens only for a person who holds its pass.

```sh run
elastos capsule init --help
```

```text says
Create a Bus v2 capsule project

Usage: elastos capsule init [OPTIONS] <NAME>

Arguments:
  <NAME>
          Name of the new capsule and its project directory

Options:
      --data-dir <DIR>
          Override the ElastOS data directory for commands that support it

      --dir <DIR>
          Parent directory for the project (defaults to the current directory)

      --with-part
          Start with an app that runs a part of its own

      --paid
          Start with an app that opens only for a person who holds its pass

      --language <LANGUAGE>
          Language of the app

          Possible values:
          - rust
          - c:    A first version, switched off until `elastos config set c_apps true`
          
          [default: rust]

  -h, --help
          Print help (see a summary with '-h')
```

## elastos capsule build

Compiles the app and its parts, checks both as Home will, and puts the result into `dist/bundle`. A second build needs `--replace`. A folder that somebody changed is kept beside it and not deleted. `--hermetic` builds in a container, so that a Mac and a Linux computer give the same ID.

```sh run
elastos capsule build --help
```

```text says
Build a clean Bus v2 capsule bundle and print its CID and directory

Usage: elastos capsule build [OPTIONS] [DIR]

Arguments:
  [DIR]  Capsule directory [default: .]

Options:
      --data-dir <DIR>                 Override the ElastOS data directory for commands that support it
      --out <OUT>                      Use a new directory outside the capsule or the default <DIR>/dist/bundle
      --json                           Print bundle_cid, bundle_dir and component_sha256 as JSON
      --replace                        Build this app again over its earlier build
      --sign-key-file <SIGN_KEY_FILE>  Sign the component and its dependency pins with a 32-byte key file
      --hermetic                       Build offline with a pinned linux/amd64 image in Docker or Podman
      --vendor <DIR>                   Vendored dependencies for the offline build (default <DIR>/vendor)
  -h, --help                           Print help
```

### Prepare a reproducible build

Start Docker or Podman on both computers. On a Mac with an Apple chip, enable Rosetta in the Linux virtual machine. On ARM Linux, set up an amd64 `binfmt` handler. The last command tests the compiler. Check for `host: x86_64-unknown-linux-gnu` before you build. On ARM Linux the compiler can still fail under QEMU.

Run these commands in the app folder on each computer. They use Docker first, as the build does. They fetch the exact compiler image, the Rust library for apps and the packages in `Cargo.lock`.

```sh setup
rustup toolchain install 1.95.0 --target wasm32-unknown-unknown
RUSTUP_TOOLCHAIN=1.95.0 cargo fetch --locked --manifest-path Cargo.toml
engine=$(command -v docker || command -v podman)
image=docker.io/library/rust@sha256:4c2fd73ef19c5ef9d54bee03b06b2839a392604fbfcd578ed948b71b37c1d7fb
"$engine" pull --platform=linux/amd64 "$image"
"$engine" run --rm --platform=linux/amd64 "$image" rustc -vV
```

Now [build and compare the results](test.md#the-same-app-from-two-computers).

## elastos capsule sign

Signs the built app with your publisher key and makes that key the first time. The signature lies beside the folder, in `dist/bundle.sig.json`.

```sh run
elastos capsule sign --help
```

```text says
Sign a built capsule with your own publisher key

Usage: elastos capsule sign [OPTIONS] [FOLDER]

Arguments:
  [FOLDER]  Folder made by `elastos capsule build` [default: dist/bundle]

Options:
      --data-dir <DIR>  Override the ElastOS data directory for commands that support it
      --out <OUT>       Signature file to write, outside the folder (defaults to <FOLDER>.sig.json)
      --json            Print cid, signer_did, fingerprint and signature_file as JSON
  -h, --help            Print help
```

## elastos capsule dev

Shows the signed app in your browser until Ctrl-C. It uses the checks of an installed Home and trusts only your own key. The release program includes a worker to run your app separately. If you have Home installed, the preview uses its worker.

```sh run
elastos capsule dev --help
```

```text says
Preview a capsule you built and signed, on this computer only

Usage: elastos capsule dev [OPTIONS] [BUNDLE]

Arguments:
  [BUNDLE]  Folder made by `elastos capsule build` [default: dist/bundle]

Options:
      --data-dir <DIR>         Override the ElastOS data directory for commands that support it
      --signature <SIGNATURE>  Signature file (defaults to <BUNDLE>.sig.json)
      --port <PORT>            Local port (defaults to any free port) [default: 0]
      --no-open                Print the address without opening a browser
      --json                   Print the address and what was verified as one JSON line
  -h, --help                   Print help
```

## elastos capsule renew

Replaces the app library in `lib/` and the interface files in `wit/` with the ones of your `elastos`, and writes their digests into `capsule.json`. It refuses, and changes nothing, when somebody changed them by hand.

```sh run
elastos capsule renew --help
```

```text says
Replace a project's copy of the app library with the one of this elastos

Usage: elastos capsule renew [OPTIONS] [DIR]

Arguments:
  [DIR]  Capsule directory [default: .]

Options:
      --data-dir <DIR>  Override the ElastOS data directory for commands that support it
  -h, --help            Print help
```

## elastos capsule pass

Writes the item of a paid app's pass into `capsule.json`, once you have put the pass up for sale in Home. [Sell an app](paid.md) shows the way.

```sh run
elastos capsule pass --help
```

```text says
Name the item of an app's pass in its capsule.json, once Home has the pass on sale

Usage: elastos capsule pass [OPTIONS] [DIR]

Arguments:
  [DIR]  Capsule directory [default: .]

Options:
      --data-dir <DIR>  Override the ElastOS data directory for commands that support it
  -h, --help            Print help
```

## elastos stage-bundle

Puts a signed app into the store of this Home. If nobody approved the publisher yet, it asks the owner in Home and ends; approve it there and run it again. Without `--signature` it only prints the ID of the folder.

```sh run
elastos stage-bundle --help
```

```text says
Put a signed bundle into this Home's store of bundles named by CID

Usage: elastos stage-bundle [OPTIONS] <FOLDER>

Arguments:
  <FOLDER>  The bundle's folder

Options:
      --data-dir <DIR>         Override the ElastOS data directory for commands that support it
      --signature <SIGNATURE>  The publisher's signature file for the bundle's CID. Without it the command only prints that CID, the text a publisher signs
  -h, --help                   Print help
```

## elastos capsule install

Installs an app from the store, or updates to it. It prints what the app may ask for and waits until the owner approves in Home with the passkey.

```sh run
elastos capsule install --help
```

```text says
Install a staged app in the running Home, or update to it

Usage: elastos capsule install [OPTIONS] <CID>

Arguments:
  <CID>  The content ID that stage-bundle printed

Options:
      --data-dir <DIR>  Override the ElastOS data directory for commands that support it
  -h, --help            Print help
```

## elastos capsule remove

Removes an installed app after the owner approved it. Its saved data stays.

```sh run
elastos capsule remove --help
```

```text says
Remove an installed app from the running Home and keep its saved data

Usage: elastos capsule remove [OPTIONS] <NAME>

Arguments:
  <NAME>  Name of the installed app

Options:
      --data-dir <DIR>         Override the ElastOS data directory for commands that support it
      --publisher <PUBLISHER>  Its publisher, when two installed apps have the same name
  -h, --help                   Print help
```

## elastos keys publisher

Prints where your publisher key is, your public name as a publisher, and the fingerprint that people compare. It never prints the key.

```sh run
elastos keys publisher --help
```

```text says
Open the publisher key in this Home's ElastOS data folder

Usage: elastos keys publisher [OPTIONS]

Options:
      --data-dir <DIR>  Override the ElastOS data directory for commands that support it
  -h, --help            Print help
```

## elastos publish

With `--bundle` it offers a built app to other people, from your Home and with your key: [Publish an app](publish.md).

```sh run
elastos publish --help
```

```text says
Publish a capsule through the content availability provider

Usage: elastos publish [OPTIONS] <PATH>

Arguments:
  <PATH>  Path to capsule directory

Options:
      --bundle          Offer this app or service from your Home. Home signs a copy with your key and leaves the folder as it is
      --data-dir <DIR>  Override the ElastOS data directory for commands that support it
      --key <KEY>       Home's signing.key, not needed
  -h, --help            Print help
```

## elastos catalog revoke

Withdraws a published version for good, with a reason that people read: [Withdraw an app](withdraw.md).

```sh run
elastos catalog revoke --help
```

```text says
Withdraw a bundle and publish the signed reason

Usage: elastos catalog revoke [OPTIONS] --reason <REASON> <CID>

Arguments:
  <CID>  The ID that publishing gave the app

Options:
      --data-dir <DIR>   Override the ElastOS data directory for commands that support it
      --reason <REASON>  
      --unlisted         Also withdraw an app that is not listed, such as an earlier version
  -h, --help             Print help
```

## elastos catalog refresh

Home checks for new versions and withdrawals at startup and then every hour. It reports new versions in Inbox for you to choose. Run this command to check one publisher now and install eligible updates for all their apps. See [how updates reach people](updates.md#how-it-reaches-people).

```sh run
elastos catalog refresh --help
```

```text says
Fetch a trusted publisher's updates and withdrawals

Usage: elastos catalog refresh [OPTIONS] --publisher <PUBLISHER>

Options:
      --data-dir <DIR>         Override the ElastOS data directory for commands that support it
      --publisher <PUBLISHER>  
  -h, --help                   Print help
```

## elastos catalog publish

Adds an app to your signed list. People who have the app get the new version in Inbox and Marketplace. Nobody else sees it there. `elastos publish --bundle` offers it to everybody as well, so you rarely need this one.

```sh run
elastos catalog publish --help
```

```text says
Sign an app bundle and publish its archive and catalog entry

Usage: elastos catalog publish [OPTIONS] <FOLDER>

Arguments:
  <FOLDER>  

Options:
      --data-dir <DIR>  Override the ElastOS data directory for commands that support it
  -h, --help            Print help
```

## Others that you may meet

- `elastos setup` brings the parts of Home, also the program that runs apps apart from each other.
- `elastos home --browser` starts your Home.
- `elastos init <name> --type content` makes a folder of documents instead of an app.
- `elastos --version` says which ElastOS this is. Name it when you report something.
