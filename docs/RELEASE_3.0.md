# ElastOS 3.0

ElastOS gives you a Home: your own place for files, chat, money and AI. It runs
on your computer.

## Does it run on your computer?

- **On a Mac with an Apple chip: yes.** There is no version for Windows or for
  Macs with an Intel chip.
- **On Linux, 3.0 needs Linux 6.2 or newer.** `uname -r` shows your version. Debian
  12 and the Jetson images with Linux 5.10 or 5.15 are too old.
- **On Ubuntu, a model on your computer needs one step first.** The [install
  guide](INSTALL.md#models-on-linux) shows it.
- **Browser** works on Macs. You can add it on some Linux computers with an ARM
  chip, but not on those with an Intel or AMD chip.

## What you have to do

1. **Install it, or update.** For a new Home, follow the [install guide](INSTALL.md).
   If you use 2.0.2, read [Update from 2.0.2](UPGRADE_FROM_2.0.2.md) first. Without the
   copy that it describes you cannot go back. The test version 2.1 updates in the
   same way, and [3.0 reads what 2.1 saved](INSTALL.md#a-home-that-ran-21).
   **Keep the computer powered and do not close it until Home is back.** An update
   that stops halfway can need [one more step](UPGRADE_FROM_2.0.2.md#the-update).
   **Have at least 5 GB free before you update from 2.0.2**, or 10 GB if you use
   Browser: it loads a new engine afterwards. If the disk is full halfway, make room
   and run `elastos home --browser` once in a terminal. Nothing is lost.
2. **Set a passphrase** of 12 to 128 characters when Home asks. It protects your
   private files and your Wallet. Nobody can reset it. An owner who knows it can change
   it in **System > Security**. In an updated Home you can choose **Later**: Home then works as before.
3. **Save your Recovery Kit.** It is one file, in **System > Security**. If you forget
   the passphrase, it brings your Profile and the Wallet accounts that Home made
   into a new Home. Without a kit, they and your private files are lost for good.
   Give the kit a password and keep it away from the computer that runs Home.
4. **Back up your files.** Your documents and photos are not in it, so back them up
   separately: in **Library**, select your folders and choose **Download**, up to 1 GB
   at a time. Files that you copy out of Home's data folder do not open in another
   place.

## What is different from 2.0.2

- **Documents shows text and does not change it.** Your files stay as they are. To
  change one, download it in Library, edit it on your computer and upload it
  again. Documents opens texts of up to 16 KB, Library up to 1 MB.
- **Some files of apps you wrote yourself for 2.0.2 are not opened.** An app saved
  them in its own folder. Before you update, open it and let it save a copy in
  Documents. Do not move the files by hand: they do not open in another place.

## A lock for your Home

- A Home with a passphrase is locked after every start. Private files, Wallet
  and apps stay closed until you unlock it. After a restart or a power cut, start
  Home on its computer and unlock it.
- Such a Home also locks by itself: when the last owner signs out or uses **Lock
  Screen**, and 12 hours after an owner last had Home open. Everybody's apps end then, also
  while somebody else is working. Only an owner can unlock Home.
- To change the passphrase you need the one you have now and your passkey. Everybody
  stays signed in, and from the next unlock on only the new one works, for every owner.
  A Recovery Kit that you saved before still works. A copy of Home's data folder from
  before the change still opens with the old passphrase, so delete the copies that you
  do not need.

## Wallet shows what you sign

- Before you sign with an account that Home made, Wallet shows everything: who gets
  the money, the amount, the highest fee, or the whole message. If it cannot, you can
  only reject the request.
- A website can ask you to sign an instruction to a contract, a program that can
  move your tokens. Wallet cannot explain it, and warns you. Approve only if you
  trust the site.

## You decide which web addresses Home uses

Wallet and Marketplace name the web address they need and say what for. The
owner allows it with a passkey, and can change it in **System > Models > Web
access**.

One connection is not on that list. From its start, and also while it is locked,
Home stays connected to the publisher's server, `elastos.elacitylabs.com`, so that
other people's Homes can reach yours. The server sees your Home's address, the hours
it runs and which Homes talk through it, but not what they say. [How to end
this](../SECURITY.md#connection-to-the-publishers-server), and what stops then.

## Apps from other people

- The owner can install, update and remove them in Marketplace. The files that an
  app saved stay.
- Home first asks you to approve the app's publisher. Compare the key with the one
  the publisher gave you.
- Home refuses an app that was changed after signing. Each app runs in a closed-off
  space with a folder of its own.
- If a new version asks for more rights, you decide in Inbox. Until then you keep the
  version you have.
- **You can take back one right that you gave an app.** **System > Security** shows
  what each app that runs now may do. The app keeps its other rights, and what it has
  already read. Without that, your yes in Inbox lasts until the app ends, Home locks
  or you sign out everywhere. Closing the window does not end the app.

## Online AI models

- Online AI models now work on Linux too, as on a Mac. You connect one in
  **System > Models** with a key of your own.
- Home asks the model's service only after you approve the connection in Inbox and
  allow its address in **System > Models > Web access**. Take the address off that
  list and Home stops at once.

## AI on your own computer

- AI models on your computer work on Mac and on Linux. On Ubuntu 24.04 and later an
  admin of the computer has to allow it once. What you write to them stays there.
- You can share such a model with your contacts in **System > Sharing**. It goes
  on answering them while your Home is locked. **Stop sharing** there ends it.

## Updates

- In System, you approve each update with your passkey. The command
  `elastos update` in a terminal does not ask for one.
- If an update in System does not start, Home tries to put the earlier release back.

## Known limits

### Your Home

- **Home does not start with your computer.** After a restart, open a terminal and
  run `elastos home --browser`.
- **The lock does not hide everything.** Somebody who can read your disk can copy
  your sign-ins to websites in Browser, your keys for online AI and the key that
  signs the apps you publish, and use them. They can also see your Browser
  history, the latest AI answers, your notices, the titles of your documents, the
  files in Spaces, the Community messages, the records of Wallet requests and the
  files you share from Library. A file that you shared in 2.0.2 stays readable there after you stop
  sharing it. Turn on the disk encryption of your computer as well, on a Mac
  FileVault. [This table](../SECURITY.md#stored-keys-and-recovery) says more.
- **A guest who lost every passkey needs an admin first.** The guest creates a new
  guest account. An admin chooses **Make admin** for it in **System > Accounts**. Then
  the guest imports the Recovery Kit of the old account in **System > Security**. After
  that the admin can choose **Make guest** again. The owner needs nobody for this:
  [the install guide](INSTALL.md#data-keys-and-backups) shows how.
- **Home trusts the other programs in your computer account.** They can read and
  change its files, also while it is locked. Install only what you trust.
- **Other Homes learn the address of yours.** Home asks your router to open a
  port, so that other Homes can reach it. Homes in Community learn each other's
  addresses until you choose **Leave Community**. The Homes that pass on news of
  published apps learn them too, also after that. To keep a new Home out of both,
  install it with the option `--isolated`. [More](../SECURITY.md#how-other-homes-reach-this-home).
- **What you write in Community cannot be taken back.** Everybody in Community can
  read it, and you cannot hide a person yet. You can choose **Leave Community** in
  **System > Security**.

### Apps

- **Home runs at most 16 installed apps at once, for everybody together.** Documents,
  People and Archive count too, and so does an app whose window is closed. When Home
  says that it runs as many as it can, start Home again.
- **All apps share the room for reading files.** When one cannot read a file, try
  again later.
- **A message that an app sends to a person can be lost.** The app says "delivered"
  when the other person's Home has the message. If that Home starts again before
  one of that person's apps has taken the message, it is gone. Ask whether it came.
  The messages in Chat are kept.
- **You can buy the pass of a paid app, but not sell one from Home yet.** The owner
  turns paid apps on first: run `elastos config set protected_content true`, then
  start Home again. Marketplace then shows the price, and the app installs when the
  pass is in your Wallet.
- **A paid app opens only while Home can check your pass.** Without a connection it
  stays closed.
- **To check a pass, Home needs all of several web addresses.** Open Marketplace: it
  names them, and the owner allows them together.
- **An agent works only with what you give it.** Agents are off until the owner
  turns them on in **System > Agents**. An agent reads the task that you write
  beside it, not your own files, and does nothing before you allow it in Inbox.
- **When two agents hand in a plan at the same moment, one plan can fail.** Start
  that agent again.
- **Turn agents on or off in one window only.** If two do it at once, the switch can
  show the wrong state. Then turn agents off and on again.

### Browser and Wallet

- **Browser shows websites as a picture. A screen reader cannot read them.** Open
  the website in another web browser to have it read out.
- **Browser shows websites only on the computer that runs Home.** From another
  computer, the other apps work.
- **With some VPN apps, Wallet cannot check balances and Browser opens no
  websites.** They have a setting that is often called fake-IP mode. Turn off that
  mode in the VPN app.

## What comes later

- **In 3.1: a program of its own for the keys.** The part of Home that talks to your
  web browser holds no keys. Home itself still holds them.
- **In 3.1: apps with a helper program.** Marketplace does not install an app from
  another person that brings one.
- **Later: apps that call another computer.** Today they only send messages to a
  person.
- **Later, for people who make apps:** interfaces for files and connections, beside
  the four of today (core, screen, parts of an app, messages), and an app library to
  download. Today each [new project](CAPSULE_AUTHORING.md#create-and-build) brings it.
  So far a script tested the way to a first preview, not a new developer.
