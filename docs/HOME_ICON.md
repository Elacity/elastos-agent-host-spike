# Home as a program with an icon

**ElastOS Home** is a small program with its own icon, for Mac (Apple chip) and
Linux. It gets Home, starts it with the computer and without a terminal window,
shows whether it runs, opens its page, stops it and removes it completely. The
command `elastos home --browser` stays as it is.

Source: [`elastos/crates/elastos-home-icon`](../elastos/crates/elastos-home-icon/src/lib.rs).
Downloads: [`scripts/home-icon`](../scripts/home-icon/package.py).

## What a person sees

1. **Open the download.** A Mac checks who made it. The program opens its page in
   the browser: one button, **Install**, and one switch, **Home starts with your
   computer**, which is on.
2. **Press Install.** The page shows four steps: checking who made it, getting
   Home, putting it in its place, getting its apps. Then the same page becomes
   Home.
3. **Afterwards** the sign in the menu bar or tray says whether Home runs: full
   for running, an outline for stopped, a dot for something to look at. Its menu
   has Open Home, Stop Home or Start Home, Start with this computer, Remove
   Home…, and Quit, which stops Home first. A desktop without a tray has the same
   words in the menu of the icon, and on the page ("Is Home running?").
4. **Remove Home…** asks one question. **Keep my things here** removes Home and
   this program; files, name, people and wallets stay, and a later installation
   goes on with them. **Delete everything** needs the typed words "delete
   everything".

Whoever has Home from its command opens the same download. The page says that
Home is here already; **Install** then only gives it its icon and the start with
the computer. Everything in Home stays as it is.

Home starts locked after every start, as before. This program has no right in
Home: it cannot unlock it, and it knows no key and no passphrase.

## How it works

- **The release check** follows `scripts/install.sh`: HTTPS only, the signatures
  of the release head and the release by the maker's pinned key, the binding of
  the two, the checksum of the program, then the program's own
  `install-release --check` and `install-release`, `principal-root-upgrade` and
  `setup`. A test runs the installer's own check and this one over the same
  releases. It needs no python3, so a Mac without Apple's Command Line Tools
  needs no second installation. On Linux it asks the installer's two questions
  before anything is downloaded: Linux 6.2 or newer, and Landlock switched on.
  When a step after `install-release` does not finish, Home counts as not ready,
  and "Try again" does `principal-root-upgrade` and then `setup` again: Home never
  starts before the first of them is done. An installation that was cut off in
  between starts again with `install-release`, which puts that right first.
- **The way to later updates** (`sources.json`) comes from the publisher's
  `install.sh`, whose checksum stands in the signed release.
- **Start and stop.** It runs `elastos home --browser --no-open` in a group of its
  own. It knows Home by Home's own record: the program's number together with its
  birth, as Home writes both down. It stops the update controller first, with 20
  seconds to put everything away, and looks at number, owner and birth again
  before each signal. If this program ends badly, Home goes on, and the next
  start of this program finds it again by the same record. A Home that stops by
  itself is started again twice in ten minutes, then the person is told.
- **Signing out of a Mac** waits until Home has put everything away. If Home did
  not stop, or a removal at that moment did not finish, the sign-out is cancelled
  and the sign says what is wrong.
- **Its page** listens on `127.0.0.1` only, on a port of its own, under a secret
  that stands in a private file. The address that is given to the browser works
  once, because other people of the same computer can see running commands. A
  request with another host name or from another page is refused.
- **At sign-in** a Mac reads `~/Library/LaunchAgents/com.elacitylabs.elastos.home.plist`,
  a Linux desktop `~/.config/autostart/com.elacitylabs.elastos.home.desktop`. The
  switch writes or deletes that file and nothing else.
- **Updates.** Home updates as before; the sign shows it. This program is also a
  part of Home (`bin/elastos-home-icon` in `components.json`), so Home's signed
  update renews it and brings the older one back when an update does not work.
  At its start the opened program gives its place to the one inside Home when
  that one is newer. The Mac app itself stays as Apple checked it.
- **Removing** follows the installer's list of what belongs to a release; a test
  compares the two lists. It refuses a data folder that is a link, belongs to
  somebody else or holds the home folder, and an installation that is being
  updated. Where the system needs an administrator (Browser's host access and the
  `.deb` on Linux), the system asks in its own window; what stays is named.

| File | Mac | Linux |
| --- | --- | --- |
| Program | `/Applications/ElastOS Home.app`, else `~/Applications` | `/usr/lib/elastos-home` (`.deb`), else `~/.local/share/elastos-home-icon` |
| Log, lock, door | `~/Library/Application Support/elastos-home-icon` | `~/.local/share/elastos-home-icon` |
| Home and its data | as with the command | as with the command |

`elastos-home-icon --quiet`, `--page`, `--stop`, `--quit` and `--remove` do the
same as the menu.

## Making and publishing the downloads

Take the program for each computer from the same release that the publisher
publishes (`elastos-home-icon-darwin-arm64`, `-linux-amd64`, `-linux-arm64` in its
artifacts) and the publisher's own finished `install.sh`:

```bash
V=3.1.0 OUT=website/elastos/downloads
P="python3 -I scripts/home-icon/package.py"
$P linux --arch amd64 --program elastos-home-icon-linux-amd64 --installer install.sh --version $V --output $OUT
$P linux --arch arm64 --program elastos-home-icon-linux-arm64 --installer install.sh --version $V --output $OUT
# on a Mac:
$P mac --program elastos-home-icon-darwin-arm64 --installer install.sh --version $V --output build
scripts/home-icon/sign-mac.sh build $V
cp build/elastos-home-$V-mac.dmg $OUT/
$P index --version $V --output $OUT --tell-me ADDRESS
elastos site stage ./website/elastos
```

The index command writes the same list to `home.json` and `home.js`. Publish both
files with the downloads. The gateway page loads `home.js` and offers the files
that fit the computer. If none fit, the page shows the command.

### What only the owner can do

A Mac opens a download from the web only when Apple knows its maker. Everything
up to that is ready; `scripts/home-icon/sign-mac.sh --check` says what is missing.

1. **Join the Apple Developer Program** as Elacity Labs (a company needs a D-U-N-S
   number; Apple asks for a yearly fee).
2. **Make the certificate "Developer ID Application"** in Xcode, Settings,
   Accounts, Manage Certificates, on the Mac that signs. Only the account holder
   can make it. Keep a copy of the certificate with its key: Home's app keeps its
   name to a Mac only while the same team signs it.
3. **Store the way to Apple's check** once with
   `xcrun notarytool store-credentials elastos-home`. It asks for the Apple ID,
   the team and an app-specific password, or for an App Store Connect key.
4. **Decide the name inside**, `com.elacitylabs.elastos.home`, before the first
   signed download. It must never change afterwards. It stands in `place.rs`,
   `package.py` and `sign-mac.sh`.
5. **Name an address** for people with Windows (`--tell-me`), if they shall be
   able to ask to be told. Without one the website only says that Windows is not
   ready.

`sign-mac.sh --trial` does all other steps with a signature for this Mac only.
Linux needs no such account; the `.deb` carries no signature of its own, and Home
is checked by the maker's key in either case.

## Tests

- `cargo test -p elastos-home-icon` (without `--lib`, which leaves the example out):
  rules, engine, page server and, on Linux, the tray on a real session bus. The
  example `fake_home` stands in for Home.
- `node scripts/home-icon/journey.mjs PROGRAM FAKE_HOME [PICTURES]`: the built
  program from the download to its removal, with a real browser.
- `python3 -I scripts/home-icon/package-test.py`: what is inside the downloads.
- `node --test scripts/website-download-browser.test.mjs`: what the website offers.
