# A test release of our own

A test release has the programs and pages of a release, but another key, another channel and no server.
`scripts/test-release.py` makes it. The official release and its installer stay as they are.

## What keeps it apart from the official release

- **Its own key.** Home takes updates only from the key that it was installed with. A Home of the official
  release never takes a test release, and a test Home takes no official update by itself.
- **Its own channel**, `elacity-test`. A Home that follows Stable or Test versions refuses it.
- **Its installer leaves other Homes alone.** Before it installs, updates or removes anything, it asks whose Home this
  account has. When that is not this test Home, or nothing says whose it is, it stops and changes nothing. That holds
  for the program, and also for data that an uninstall of the official release left.
- **It checks first and changes last.** The program and all parts of Home are downloaded and checked beside the Home.
  Only then does it close Home and write into it. When it refuses, the files of the Home are as they were.
- **Its version**, `X.Y.Z-alpha.N+elacity-test`, is older than X.Y.Z. So the official X.Y.Z counts as newer.

## What is not in it

A test release has no server. So it has no Browser and no AI models from the official list, Home cannot look for
updates, and it names no network for chats. Naming the official network would put test Homes into the official Community
room. What people write there cannot be taken back.

One line of the signed list of parts says so, `left_out`. `scripts/test-release.py` writes it, the installer says the same
in words before it downloads anything, and Home shows no way to such a part:

| Name | What is not there | What Home does |
|---|---|---|
| `people` | chats, contacts, invites, sharing with other people | no Chat, no People, no System > Sharing and no Connection, no "Share with contacts" in Library, no People in Terminal and in `elastos home` |
| `browser` | Browser | no Browser, and Wallet does not speak of sites in it |
| `models` | AI models that run on this computer | Assistant leads to the online ones, in System > Models; Marketplace has no Models |
| `paid-content` | paid content, which is off in every Home whose owner did not turn it on | Marketplace has no note about it and no empty Content |
| `updates` | a look for new versions | This Home > About gives the install command |
| `walletconnect` | WalletConnect, when the release was made with a stand-in for its project number | Wallet does not offer it, nor a wallet on a phone, and System > Accounts does not offer it to sign in |

The official release has no such line, and there everything stands as before. A Home that moves to the official release
has all of it. `elastos-server/src/release_left_out.rs` is the one place that reads the line.
A page shows such a part only after Home has said that it is there, so nothing flashes up while a page opens.

By default, a test Home leaves out People, where you can change your name.

For a test of connection modules, use `scripts/test-release.py pack --connections`. This includes People and
shows **Choose the connection** in System. The official Community room stays separate. For each Linux input,
give `scripts/prepare-release-platform.sh` the matching `--glibc-runtime` folder from `scripts/build-glibc-runtime.sh`.
The installer selects that program on compatible computers. The static program supports only the built-in connection.

Files, Wallet, apps, online AI with a key of one's own, and agents do not need a server. An agent needs a model that its
owner chose: add an online one in System > Models, open Assistant, choose it there and allow it in Inbox. Until then the
agent says that there is no model yet.

## Make one

The key belongs to one person, and signing is that person's work, on a Mac on which nobody else works:
`scripts/test-release-owner.sh folder` packs the prepared inputs, the source and one command, `start.sh`, for them. The
first time it makes the key, on two USB sticks named KEY1 and KEY2. From then on it signs, and puts the files on the desktop.
The sticks need the format APFS (Encrypted): in the format that sticks are sold with, every file is open to everybody.
Bring the folder over on a stick of that format too, or signing finds a changed source and stops. When
the key exists already, put an empty file `key-was-made` into the next folder: then it asks for the stick, and never makes a
second key. The same steps by hand:

1. Once: `scripts/test-release.py key FILE`. Keep a copy of the file. Without it no test Home can be updated.
2. `scripts/test-release.py no-browser IMAGE.tar.gz` and
   `scripts/build-release-components.sh VERSION COMPONENTS`, once for all systems.
3. On each system `scripts/prepare-release-platform.sh`, with these two and the version. It asks for the file with the
   WalletConnect project number, 32 digits and letters from a to f. With anything else the release leaves WalletConnect out,
   and `pack` says so.
4. `scripts/test-release.py pack`, with the inputs of all systems and the address that people will use. It prints the
   files, their sizes and the command for people.
5. Try the files from a web server of your own (`--address http://127.0.0.1:PORT`) before you pack them for the
   real address. From such an address System cannot name the install command: that needs https.
6. Put all files of the folder on that address.

One release on GitHub is such an address: `https://github.com/OWNER/REPO/releases/latest/download`. `latest` is the
newest release that is not marked as a pre-release, so leave that mark off. People can only download from a public
repository. Let the name of its tag not begin with `v`: such a tag starts the checks of the repository.

## What people need to know

- Install and update: `curl -fsSL ADDRESS/install.sh | bash`. An update closes Home; open it again afterwards.
  A Home that was installed with `--install-dir` needs the same option for every update and for the removal. The
  installer shows the command with it.
- Only one install or removal runs at a time in an account. The installer looks for room for all of it before it
  downloads: about four times the download, and 2 GB that stay free. On Linux a small `/tmp` can be the reason that it
  stops; it then says how to use another disk.
- Remove, and keep the data: `curl -fsSL ADDRESS/install.sh | bash -s -- --uninstall`. With `--remove-data` as
  well, everything in this Home is deleted. This removes only a test Home. After the move to the official release, use
  the uninstall of the official release.
- Keep nothing in a test Home that you have nowhere else.
- To the official release: its install command, in the same account. It takes the Home over with its files and
  Wallet, as long as it is newer than the test version. Try this with the real files before you promise it.
- Back to an older test version: not with Home and not with the installer, which refuses an older version. Remove Home and
  keep the data, then install the older one from its own address, on GitHub
  `https://github.com/OWNER/REPO/releases/download/TAG`: `curl -fsSL OLD/install.sh | bash -s -- --publisher-gateway OLD`.
  An older version may not read what a newer one wrote, so try it first. A new version with the old content is better.
- Never back to it from the official release: the test installer refuses a Home of the official release.
