# ElastOS 3.0

ElastOS gives you a Home: your own place for files, chat, money and AI. It runs
on your computer. This page says what you have to do, what is new and what does
not work yet. The [changelog](../elastos/CHANGELOG.md) says more.

## Does it run on your computer?

- **On a Mac with an Apple chip: yes.** There is no version for Windows or for
  Macs with an Intel chip.
- **On Linux, 3.0 needs Linux 6.2 or newer.** Enable Landlock. `uname -r` shows your version. Debian
  12 and the Jetson images with Linux 5.10 or 5.15 are too old.
- **On Ubuntu, a model on your computer needs one step first.** The [install
  guide](INSTALL.md#models-on-linux) shows it.
- **Browser** runs locally on Macs with Apple silicon. You can add it on
  [supported Linux ARM64 computers with KVM](INSTALL.md#jetson). Linux x86-64
  has no local Browser Engine.

## What you have to do

1. **Install it, or update.** For a new Home, follow the [install guide](INSTALL.md).
   If you use 2.0.2, read [Update from 2.0.2](UPGRADE_FROM_2.0.2.md) first. Without the
   copy that it describes you cannot go back. The test version 2.1 updates in the
   same way, and [3.0 reads what 2.1 saved](INSTALL.md#a-home-that-ran-21).
   If the 2.0.2 version check times out after 5 seconds, Home stays on 2.0.2. Try the update again.
   **Keep the computer powered and do not close it until Home is back.** Do not
   change Home's folders in that time. After a power cut,
   [Home can repair the update](UPGRADE_FROM_2.0.2.md#the-update) on a Mac or Linux with `systemd`. On Linux without `systemd`, an early power
   cut can leave 2.0.2 in place. If it asks you to run `elastos update`, run
   it and then run `elastos home --browser`.
   **Have at least 5 GB free before you update from 2.0.2**, or 10 GB if you use
   Browser: it loads a new engine afterwards. If the disk is full halfway, make room
   and run `elastos home --browser` once in a terminal. The test checks that the
   program and the data it tracks stay unchanged after a download stops
   before installation. If you [go back to
   2.0.2](UPGRADE_FROM_2.0.2.md#go-back-to-202), the copy restores only the
   program and data you saved before the update.
   **Linux with an Intel or AMD processor, and an AI model on this computer, or
   the engine that stayed after the last model was removed?** Then 2.0.2 cannot
   do this update itself. You run [the install
   command](UPGRADE_FROM_2.0.2.md#with-a-model-on-linux) once.
2. **Set a passphrase** of 12 to 128 characters when Home asks. It protects your
   private files and your Wallet. When Home is locked, nobody can reset it. While Home
   is open, an owner can change it in **System > Security**. In an updated Home you can
   choose **Later**: Home then works as before.
3. **Save your Recovery Kit.** It is one file, in **This Home > Security**. If you forget
   the passphrase, it brings your Profile and the Wallet accounts that Home made
   into a new Home. Without a kit, they and your private files are lost for good.
   Give the kit a password and keep it away from the computer that runs Home.
4. **Make a renewal file.** With it you exchange your identity key if somebody steals
   your kit or your computer, and your contacts still know you. Make it now in
   **This Home > Security**, under **Identity key**. Without a file from before the
   theft, each contact has to call you and type 24 digits. Keep it apart from the
   kit. [What it can and cannot do](../SECURITY.md#a-stolen-identity-key).
5. **Back up your files.** Your documents and photos are not in it, so back them up
   separately: in **Library**, select your folders and choose **Download**, up to 1 GB
   at a time. Files that you copy out of Home's data folder do not open in another
   place.

## What is different from 2.0.2

- **Documents shows text and does not change it.** Your files stay as they are. To
  change one, download it in Library, edit it on your computer and upload it
  again. Documents opens texts of up to 16 KB, Library up to 1 MB.
- **Apps you wrote yourself for 2.0.2 keep their files.** Give the app for 3.0 the
  [same name](UPGRADE_FROM_2.0.2.md#if-you-made-an-app-for-202). When it first asks
  for its folder, Inbox asks you whether it gets them. Do not move the files by hand.

## New for every day

- **Search** finds your files, people, settings and apps in one field. It never
  looks into your chats: it opens Chat with your words.
- **In a chat with a friend** you can send photos and files, up to 100 MB each. A
  message waits until your friend's Home has it, also when that Home is off for days.
- **In Library** you can share a file with one person. The same window shows who can
  open the file, and **Stop** takes it back. A copy that somebody saved stays with them.
- **This Home > Permissions** shows who may do what: apps, agents, and the people you
  share with. There you can take it back.

## A lock for your Home

- A Home with a passphrase is locked after every start. Private files, Wallet
  and apps stay closed until you unlock it. After a restart or a power cut, start
  Home on its computer and unlock it.
- Such a Home also locks by itself: when the last owner signs out or uses **Lock
  Screen**, and 12 hours after an owner last had Home open. Everybody's apps end then, also
  while somebody else is working. Only an owner can unlock Home.
- The lock also covers your sign-ins to websites in Browser, your keys for online AI
  and the key that signs the apps you publish. An updated Home moves them at the first
  unlock. For Browser that needs up to 2 GB of free space for a moment, for each
  person who uses it. **This Home > Security** says when something is not covered yet.
- If you publish apps, a copy of the `publisher` folder opens on another computer with
  the passphrase that your Home had when you made the copy. Write it down with it.
- For a server that nobody sits at, Home can open by itself after a restart. The owner
  turns it on in **System > Security**. Whoever has that computer, its disk or a full
  backup of it can then open Home without the passphrase. It is off until you choose it.
- To change the passphrase you need the one you have now and your passkey. If you forgot
  it while Home is open, choose **I forgot the passphrase** there: your passkey is enough
  then. Everybody stays signed in, and from the next unlock on only the new one works,
  for every owner.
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
- Home says in Inbox that an app has a new version. It installs it when you press
  **Update**.
- If a new version asks for more rights, you decide in Inbox. Until then you keep the
  version you have.
- **You can take back one right that you gave an app.** **This Home > Security** shows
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
- On Linux with an Intel or AMD processor the engine uses what the processor can
  do. On most of these processors answers are faster than in 2.0.2. On a processor
  that has only the first x86-64 instructions they stay about as fast as in 2.0.2.
- You can share such a model with your contacts in **System > Sharing**. It goes
  on answering them while your Home is locked. **Stop sharing** there ends it.

## Updates

- In This Home, you approve each update with your passkey. The command
  `elastos update` in a terminal does not ask for one.
- If an update in This Home does not start, Home tries to put the earlier release back.

## Known limits

### Security

- **No independent security review exists yet.** [This list](../SECURITY.md#open-today)
  says what else is open today.
- **Home itself is trusted.** An app gets only what you allow. But Home can reach what
  every app may do, so a Home that somebody took over could do that too.
- **Your passkey cannot prove what you read.** Home draws the text that you approve.
- **Whoever runs the computer is trusted.** Do not keep your Wallet or private files on
  a Home that somebody else runs for you.

### Your Home

- **Installed with the command, Home does not start with your computer.** After a
  restart, open a terminal and run `elastos home --browser`. [Home as a program with
  an icon](HOME_ICON.md) starts with your computer. The website offers it when the
  publisher has put it there.
- **While Home updates, leave the computer on and do not change Home's folders.** Wait
  until Home is back. A later version makes updating stronger.
- **The lock does not hide everything.** It covers your private files, your Wallet,
  your sign-ins to websites in Browser, your keys for online AI and the key that
  signs the apps you publish. Somebody who can read your disk can copy the rest.
  They can also see the latest AI answers, your notices, the titles of your documents, the
  files in Spaces, the Community messages, the records of Wallet requests and the
  files you share from Library. A file that you shared in 2.0.2 stays readable there after you stop
  sharing it. Turn on the disk encryption of your computer as well, on a Mac
  FileVault. [This table](../SECURITY.md#stored-keys-and-recovery) says more.
- **A guest who lost every passkey needs an admin first.** The guest creates a new
  guest account. An admin chooses **Make admin** for it in **This Home > Accounts**. Then
  the guest imports the Recovery Kit of the old account in **This Home > Security**. After
  that the admin can choose **Make guest** again. The owner needs nobody for this:
  [the install guide](INSTALL.md#data-keys-and-backups) shows how.
- **Home trusts the other programs in your computer account.** They can read and
  change its files, also while it is locked. Install only what you trust.
- **Other Homes learn the address of yours.** Home asks your router to open a
  port, so that other Homes can reach it. Homes in Community learn each other's
  addresses until you choose **Leave Community**. The Homes that pass on news of
  published apps learn them too, also after that. To keep a new Home out of both,
  install it with the option `--isolated`. [More](../SECURITY.md#how-other-homes-reach-this-home).
- **Keep Library or Chat open until a file is there.** If you close Library while it
  uploads, moves or replaces a file, the work can stop halfway. Then look in the
  folder and in Trash: the new file can stand there under another name, and the old
  one can be in Trash. In Chat, a file that is still on its way into your Home stops
  too, and you choose it again.
- **What you write in Community cannot be taken back.** Everybody in Community can
  read it, and you cannot hide a person yet. You can choose **Leave Community** in
  **System > Security**.

### Apps

- **Home runs at most 16 installed apps at once, for everybody together.** Documents,
  People and Archive count too, and so does an app whose window is closed. You can
  open more: an app that you have not looked at for longest then rests, and goes on
  where it was when you come back or when something arrives for it. An app on a screen
  or at work does not rest. Only when somebody has no app running yet, and all places
  are taken like that, one app of a person with several rests for them. An app at rest
  is late with what it wanted to do at a set time, and no app runs while this computer
  sleeps. One person can keep about 40 small apps open. Large apps need more room,
  so fewer may fit.
- **When Home does not open one more app, it says why.** If Home could not make room
  in time, close the window of one or wait a moment, and try again. You lose
  nothing. If you have as many open as Home keeps for one person, the one that nobody
  has looked at for longest closes for the next: your own after 2 minutes, somebody
  else's after an hour. It is told first, so that it can save.
- **People, Documents and some other apps have one page for all windows.** When you turn
  the page in one window, it turns in the other. What you typed and have not sent stays
  in the window where you typed it, and is there again when the app shows that field.
  It is gone when you reload Home's page, sign out or start Home again.
- **Messages between apps wait until an app takes them.** Your Home keeps up to 64
  for you, also when it starts again, and at most 16 of them from one contact. After
  that the apps of your contacts hear that there is no room. Open an app that reads
  messages, and there is room again.
- **Paid apps are off until the owner turns them on.** In Marketplace, open **Paid
  apps** and press **Turn on paid apps**. Marketplace then shows the price of a paid
  app, and the app installs when the pass is in your Wallet. There you also put the
  pass of your own app up for sale. You get 95 percent of each sale.
- **A pass that is on sale stays as it is.** Home cannot change its price or number,
  and does not make a second pass for the same app. You need a channel on the chain
  where your wallet may publish; Home does not make one.
- **A paid app opens only while Home can check your pass.** Without a connection it
  stays closed.
- **To check a pass, Home needs all of several web addresses.** Open Marketplace: it
  names them, and the owner allows them together.
- **Ask in one open Assistant at a time.** When the same conversation is open twice,
  for example on your phone and on your computer, the second one says "Home does not
  know how this answer ended" while the answer is still being written. That is wrong:
  the answer goes on, and nothing is lost. Wait for it before you ask again.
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

## Limits for app developers

- **Apps with a helper program.** Marketplace does not install an app from another
  person that brings one.
- **Questions between apps.** Today an app asks an app of one of your contacts
  and gets the answer while that app is open. A message can wait for a closed app.
- **App interfaces.** The source defines eight versioned interfaces (core, screen, parts of an app, messages, files, connections,
  commands, the pass of a paid app). Commands are off by default.
  There is no separate app library to download.
  Each [new project](CAPSULE_AUTHORING.md#create-and-build) includes a copy.
  The preview test runs a script. It measures the steps on a prepared computer,
  not the time a new developer needs.
