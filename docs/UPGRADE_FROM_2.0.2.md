# Update from 2.0.2 to 3.0

What is new is in [ElastOS 3.0](RELEASE_3.0.md).

The steps below start in **System** on 2.0.2. After the update, search for
**This Home** to install updates, manage passkeys or save a Recovery Kit.

## Before the update

**On Linux, check your system first.** 3.0 needs Linux 6.2 or newer with Landlock enabled. `uname -r` shows your version. Debian 12 and the Jetson images with Linux 5.10
or 5.15 are too old. Stay on 2.0.2 there until you have a newer Linux. If you
update in **System** anyway, 3.0 ends its first start and 2.0.2 comes back by
itself. After `elastos update` in a terminal nothing comes back by itself: files,
Wallet and apps stay closed until this computer has a newer Linux.

**On Linux with an Intel or AMD processor: does an AI model run on this computer,
or did one run here and the last model was removed?** The engine stays after the
last model is removed. Then 2.0.2 cannot do this update itself, not in **System**
and not with `elastos update`. 3.0 has a new engine for these models. On most of
these processors it answers faster than the old one. On a processor that has only
the first x86-64 instructions it stays about as fast. 2.0.2 cannot put the new
engine in the place of the old one.
Do steps 1 to 3, then [update with the install command](#with-a-model-on-linux)
instead of step 4.

1. **Save a Recovery Kit.** Open **System > Security** and choose **Download
   Recovery Kit**. Each person with an account on this Home does this. The kit also
   opens a new Home of 3.0. Your documents and photos are not in it, so back them up
   separately.
2. **Did you write an app for 2.0.2?** You need not save its files again. They stay
   on the disk, and your app for 3.0 gets them when it keeps
   [the same name](#if-you-made-an-app-for-202). Do not move them by hand.
3. **Make a copy.** You need it if you want to go back. Stop Home: press Ctrl+C in
   its terminal window. Then copy the data folder and the program:

   ```bash
   # Mac. On Linux the data folder is "$HOME/.local/share/elastos"
   cp -Rp "$HOME/Library/Application Support/elastos" "$HOME/elastos-2.0.2"
   cp -p "$HOME/.local/bin/elastos" "$HOME/elastos-2.0.2-program"
   ```

   The copy opens your private files and your Wallet accounts without a
   passphrase. Keep it private.

## The update

**Have at least 5 GB free when the copy is made**, or 10 GB if you use Browser: it
loads a new engine afterwards.

4. Start Home with `elastos home --browser`. Open **System > About** and choose
   **Update and restart Home**. Confirm with your passkey. **Keep the computer
   powered and do not close it until Home is back.** Do not change Home's folders in
   that time.
5. **Reload the page that is still open.** It is still the old page.
6. Home asks the owner for a passphrase. Set one, or choose **Later**. When Home is
   locked, nobody can reset it. Without a Recovery Kit, a forgotten passphrase then
   means that your private files and the Wallet accounts Home made are lost.
7. Stop Home and start it again once. The next update needs this if you set a
   passphrase.
8. If Wallet or Marketplace asks for a web address, the owner can allow it there.
9. **When 3.0 works, move the copy away or delete it.** The copy from step 3 still
   opens your private files and your Wallet accounts without your passphrase. Move
   it to an encrypted disk that you keep somewhere else, or delete it. Without the
   copy you cannot go back to 2.0.2. Other backups from before you set the
   passphrase open in the same way.

Is 2.0.2 back, with "The update could not start"? On a slow line, 3.0 can need
more time than 2.0.2 gives it. Home keeps what already arrived, so choose **Update
and restart Home** again. Or stop Home and update in a terminal, which has no such
limit: run `elastos update`, then `elastos home --browser`. With [a model on
Linux](#with-a-model-on-linux) use the install command instead.

Does the terminal say "installed binary version check timed out after 5 seconds"? A Mac
checks a new program before its first start and can ask Apple about it. 2.0.2 waits only
5 seconds for that. Nothing has changed, and 2.0.2 is still there. Run
`elastos update` again when the Mac is online and not busy.

Does the terminal say "Home could not prepare recovery"? 3.0 first makes sure that there is
a way back, and here it could not: the disk is full, or it did not answer in time. A disk
that is only slow does not stop the update. Nothing has changed, and 2.0.2 is still there.
Make room if the disk is full. Then start Home and update in **System > About**. If that does
not work either, stop Home and use the install command, which has no such limit:
`curl -fsSL https://elastos.elacitylabs.com/install.sh | bash`.

Did the update stop halfway? If the disk is full, make room first. The update test
interrupts a download or verification before the program changes. It checks
that the program and the data it tracks stay unchanged and that Home
clears the partial update.
If you [go back to 2.0.2](#go-back-to-202), the copy excludes later changes.
After a power cut on a Mac or on Linux with `systemd`, sign in to this
computer again and wait a minute. Then run `elastos home --browser`. Home
finishes the update, or 2.0.2 comes back and you can update again. The update
adds one entry that runs at your next sign-in and then removes itself. A Mac
can show a message about it. Linux without `systemd` has no such sign-in: if
2.0.2 tells you there to run `elastos update`, do that, then run
`elastos home --browser` again. On these systems, Home can repair the update
automatically only after the 3.0 program is in place. On a slow disk, a power cut in
the first moments of the update can come before the entry is saved. Then do the same
as on Linux without `systemd`. If you have the AI engine described below, use the
install command instead of `elastos update`.

### With a model on Linux

This is for a Home on Linux with an Intel or AMD processor and with an AI model on
this computer, or with the engine that stayed after the last model was removed.
Use these steps for the update from 2.0.2.

1. Close Home: press Ctrl+C in its terminal window. If you do not find that window,
   restart the computer.
2. Open a terminal. On most computers you press Ctrl, Alt and T together. Copy this
   line into it and press Enter. It installs 3.0 and keeps your files, chats, Wallet
   and models:

   ```bash
   curl -fsSL https://elastos.elacitylabs.com/install.sh | bash
   ```

   Does it say "Home still runs"? Nothing was changed. Restart the computer and do
   this step again. Does it say "Home has ended, but one of its helpers may still be
   closing"? Your files are as they were. Wait a minute and do this step again.

3. Start Home with `elastos home --browser` and go on with step 5 above.

Use the same three steps if you already tried the update and got either result below.

- **System** said "The update could not be completed. Your current version is
  unchanged. Select Update again." That is true, but it says so each time.
- `elastos update` said "Permission denied", and Home does not start any more. Use the
  install command above to replace the program.

## Go back to 2.0.2

`elastos update --rollback-to` does not go from 3.0 to 2.0.2. It says so and
changes nothing. Use your copy. What you did after the copy is not in it.

1. Stop Home. Give the data folder and the program `.local/bin/elastos` other
   names and keep them.
2. Copy `elastos-2.0.2` and `elastos-2.0.2-program` back to the two old places,
   each under the old name `elastos`. Use `cp -Rp` as above.
3. Run `elastos home --browser` and reload the page.

## If a policy file answered for you

In 2.0.2, a list in `policy.json` could allow the requests of programs under
`elastos serve`. 3.0 does not read this file any more, nor the settings
`ELASTOS_POLICY_FILE` and `ELASTOS_SHELL_MODE`. What was on the list is not
allowed now. A person answers each request:

- In Home, answer it in **Inbox**.
- For a preview in the browser, from `elastos open` or from `elastos serve` with
  a web app, use a second terminal. `elastos inbox` lists the requests, and
  `elastos inbox --approve ID` allows one.
- Under `elastos serve` without a web app nobody can answer. The request ends
  after 5 minutes and the program does not get what it asked for. Open the app in
  Home instead.

## If you made an app for 2.0.2

- An installed Home runs an app only if it is signed and the owner approved
  your publisher key.
- Start a new project with `elastos capsule init my-app` and move your code into
  it. Then run `elastos capsule build`, `sign` and `dev`. Run `elastos setup` once
  before `dev`. The [app guide](CAPSULE_AUTHORING.md#create-and-build) says more.
- Home accepts the older app interface (`elastos:bus@v1`) until 30 March 2027.
  Marketplace does not install such apps.
- `.AppData/<app name>` now leads to a new folder for your key and this app name.
  **Keep the app's name, and its files come along.** The first time the app asks for
  this folder, a card in **Inbox** asks you whether it gets the files that an app
  with this name saved in 2.0.2. Allow it, and Home moves them into the new folder.
  It takes the folder with the app's name in `.AppData`, `AppCapsules`, `Local`,
  `Public`, `MyWebSite` and `ElastOS`. If you refuse, the files stay where they are.
- Did the app use a folder with another name in one of those places, such as
  `AppCapsules/my-lists`? Stop Home and give this folder in Home's data folder the
  app's name. A folder in `.AppData` must keep its name.
- An app that saved at `localhost://Local/` or `localhost://Public/` finds its files
  at the same address, once the owner allows it that address.
- If a new file has the name of an old one, the old one stands beside it, as
  `list (2.0.2).txt`.
- Home ends your app when it locks. Save early.
