# ElastOS 3.0

ElastOS gives you a Home: your own place for files, chat, money and AI. It runs
on your computer. This page says what 3.0 brings.

Do you use 2.0.2 now? Read [Update from 2.0.2](UPGRADE_FROM_2.0.2.md) first.

## A lock for your Home

- You can protect your Home with a passphrase of 12 to 128 characters. It
  protects your private files and your Wallet.
- A new Home asks for a passphrase at the end of its setup. An updated Home asks
  its owner once. You can choose **Later**. Then Home works as before, and Inbox
  reminds you.
- A Home with a passphrase is locked after every start. Private files, Wallet
  and apps stay closed until you unlock it. You can do that from another device.
- To lock Home yourself, open your account menu and choose **Home keys…**. When
  Home locks, all running apps end.

**Save your Recovery Kit.** It is one file. It brings back your Profile and the
Wallet accounts that Home made for you. Your documents and photos are not in
it, so back them up separately. You find it in **System > Security**. Give it a
password and keep it away from this computer.

**Nobody can reset a forgotten passphrase.** With a Recovery Kit you can set up a
new Home and get your Profile and those Wallet accounts back. Without a kit,
your private files and those accounts are lost for good. We cannot help then.

## Wallet shows what you sign

This is for the accounts that Home made for you. An account in another wallet
app is confirmed in that app.

- Before you sign, Wallet shows everything: who gets the money, the exact
  amount, the highest fee, or the whole message.
- Sometimes a website asks you to sign an instruction to a contract. A contract
  is a program that can move your tokens. Wallet then warns you first: it cannot
  explain what the instruction does. Approve only if you trust the site.
- If Wallet cannot show all of a request, you can only reject it.

## You decide which web addresses Home uses

Wallet and Marketplace name the web address they need and say what for. The
owner allows it with a passkey. You can change this later in **System > Models >
Web access**.

## Apps from other people

- Marketplace can show apps that other people published. The owner of the Home
  can install, update and remove them there.
- Before the first app of a publisher is installed, Home asks you to approve that
  publisher. Compare the key with the one the publisher gave you.
- Home checks the signature of an app. It refuses an app that was changed after
  signing.
- Each app runs in its own closed-off space and has its own folder.
- If a new version of an app asks for more rights, you decide in Inbox. Until
  then you keep the version you have.
- When you remove an app, its saved files stay.

## AI on your own computer

- AI models on your computer work on Mac and on Linux. What you write to them
  stays on your computer.
- You can share such a model with your contacts in **System > Sharing**. It goes
  on answering them while your Home is locked.
- **System > Models** shows each model you share. **Stop sharing** ends it. You
  can end it in **System > Sharing** too, also when you shared it earlier.

## Updates

- You approve each update with your passkey.
- If you update in System and the new release does not start, Home tries to put
  the earlier release back by itself.

## Known limits

- **Online AI models do not work on Linux in 3.0.** Home says so in **System >
  Models**. They are planned for 3.1. On a Mac they work after you approve the
  connection in Inbox.
- **Documents shows text and does not change it.** It opens text files of up to 16
  KB. It does not open an attachment from Chat or Assistant directly. Save the
  attachment in Library first.
- **You cannot change the passphrase yet.** Choose it with care.
- **The lock does not hide everything.** Somebody who can read your disk can copy
  your sign-ins to websites in Browser, your keys for online AI and the key that
  signs the apps you publish, and use them. They can also see your Browser
  history, the latest AI answers, your notices, the titles of your documents, the
  Community messages and the records of Wallet requests. Turn on the disk
  encryption of your computer as well. On a Mac it is called FileVault.
  [This table](../SECURITY.md#stored-keys-and-recovery) says more.
- **You cannot undo the step from 2.0.2 to 3.0 with one command.** Make a copy
  before you update. The [update guide](UPGRADE_FROM_2.0.2.md) shows how.
- **Some files of apps you wrote yourself for 2.0.2 are not opened.** This is about
  files that the app saved in its own folder, outside Documents. They stay on
  the disk. Before you update, open the app and let it save a copy in Documents.
  Do not move the files by hand: they do not open in another place.
- **Home sells no pass for a paid app yet.** You get the pass outside Home. With
  the pass in your Wallet you can install the app in Marketplace. The owner of the
  Home turns paid apps on first: run `elastos config set protected_content true`,
  then start Home again.
- **There is no agent app yet.** The switch for agents in System is off until the
  owner turns it on.
- **Browser is not on every computer.** It works on Macs with an Apple chip. On some
  Linux computers with an ARM chip you can add it. On Linux computers with an
  Intel or AMD chip there is no Browser.
- **There is no version for Windows or for Macs with an Intel chip.**
