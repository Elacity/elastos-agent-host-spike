# Update from 2.0.2 to 3.0

What is new is in [ElastOS 3.0](RELEASE_3.0.md).

## Before the update

**On Linux, check your system first.** 3.0 needs Linux 6.2 or newer, and 2.0.2 did
not. `uname -r` shows your version. Debian 12 and the Jetson images with Linux 5.10
or 5.15 are too old. Stay on 2.0.2 there until you have a newer Linux. If you
update in **System** anyway, 3.0 ends its first start and 2.0.2 comes back by
itself. After `elastos update` in a terminal nothing comes back by itself: files,
Wallet and apps stay closed until this computer has a newer Linux.

1. **Save a Recovery Kit.** Open **System > Security** and choose **Download
   Recovery Kit**. Each person with an account on this Home does this. The kit also
   opens a new Home of 3.0. Your documents and photos are not in it, so back them up
   separately.
2. **Let your own apps save their files again.** Did you write an app for 2.0.2?
   Files it saved in its own folder, outside Documents, stay on the disk, but 3.0
   does not open them. Open the app in 2.0.2 now and let it save a copy in
   Documents. Do not move the files by hand: Home opens each one only in the place
   where the app saved it.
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
   powered and do not close it until Home is back.**
5. **Reload the page that is still open.** It is still the old page.
6. Home asks the owner for a passphrase. Set one, or choose **Later**. Nobody can
   reset it. Without a Recovery Kit, a forgotten passphrase means that your
   private files and the Wallet accounts Home made are lost.
7. Stop Home and start it again once. The next update needs this if you set a
   passphrase.
8. If Wallet or Marketplace asks for a web address, the owner can allow it there.
9. **When 3.0 works, move the copy away or delete it.** The copy from step 3 still
   opens your private files and your Wallet accounts without your passphrase. Move
   it to an encrypted disk that you keep somewhere else, or delete it. Without the
   copy you cannot go back to 2.0.2. The copy still opens files of step 2 that you
   did not save again. If there are any, move the copy and do not delete it. Other
   backups from before you set the passphrase open in the same way.

Is 2.0.2 back, with "The update could not start"? On a slow line, 3.0 can need
more time than 2.0.2 gives it. Home keeps what already arrived, so choose **Update
and restart Home** again. Or stop Home and update in a terminal, which has no such
limit: run `elastos update`, then `elastos home --browser`.

Did the update stop halfway? If the disk is full, make room first. Nothing is
lost. Run `elastos home --browser`. If it tells you to run `elastos update`, do
that, then run `elastos home --browser` again.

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
  The app does not see the old folder.
- Home ends your app when it locks. Save early.
