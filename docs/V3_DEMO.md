# Demo script for v3.0

A person shows v3.0 to another person on installed Homes. The four journeys
below are the ones that the tests take, click for click, so a step that works in
the rehearsal works in the demo. The [matrix](V3_TRUTH_IN_LABELING.md) says what
ships and what comes later. This page says what to do, what to point at, and
what to say about each step that 3.0 does not have.

## Before the call

1. Install the exact candidate in two clean Homes, on two computers or in two
   accounts. Turn off notifications. Use no real wallet and no real name.
2. Run the rehearsal on the same commit, on the same kind of computer. It
   starts Home as a person does and clicks through each journey in a real
   browser:

   ```bash
   V3_BUILD=shipped V3_START=home scripts/v3-installed-binary-acceptance.sh \
     --path 21 --path 22 --path 23 --path 24
   ```

   Read the steps below the table. `PASS` can be shown. `NOT CONNECTED` is on
   the list below, and the presenter says so. With `FAIL` or `NO RESULT` there
   is no demo until the cause is known.
3. Check that the matrix has no open row:

   ```bash
   node scripts/demo-rong-truth-check.mjs --strict
   ```

4. Record picture and sound, at least 1280 by 720. Keep passwords, the Recovery
   Kit and folder names off the screen.

## The chapters

| Chapter | Minutes | Do | Point at |
| --- | --- | --- | --- |
| 1. What is running | 2 | Open System > About. Show the table of the rehearsal | The version, and the commit in the table |
| 2. A person's first day | 4 | Make an account with a name, a passkey and a passphrase. Save the Recovery Kit with a password. Create a wallet. Open the apps from the Dock | No command, no key and no address to type. The kit is one closed file |
| 3. Writing to a friend | 4 | Copy the ID in People. Add it on the other Home. Accept in Inbox. Write and answer | The time beside the message appears when it has arrived |
| 4. A paid app from another person | 4 | Find the app in Marketplace. Read what it asks for. Approve its publisher. Install it without the pass, then with the pass | Home says that the pass is missing. The app itself asks for the pass again |
| 5. An agent works for its owner | 4 | Turn agents on in System. Start one. Read its card in Inbox. Approve it. Open the draft under Files. Press Stop | The card names the one file and shows its text. Nothing is written before the yes |
| 6. What 3.0 does not have | 3 | Read the list below and the matrix aloud, row by row | Nothing is left out |
| 7. Questions and verdict | 4 | The viewer asks, and says accepted or not | The answer is part of the recording |

Chapters 4 and 5 need things that a release does not contain: a paid app with its
publisher and its pass, and a program for an agent. The rehearsal makes its own
and removes them. Show the pictures that it took, and say so. They are beside
the file that `--private FILE` names.

## What to say about the steps that 3.0 does not have

- **E2E-1, E2E-3:** Home's own screen, People, Chat, Inbox, Library, Assistant,
  Wallet and Marketplace do not run in the worker without keys: they are still
  pages of Home. Documents and every app that a person installs run there.
- **E2E-2:** Marketplace has no price and no Buy for an app. A person gets the
  pass elsewhere.
- **E2E-3:** People shows the ID as text only. There is no picture to scan.
- **E2E-4:** The release has no app for an agent, and Assistant offers none. A
  plan has one step, and that step cannot ask the model.
- **E2E-5:** The update from 2.0.2 has its own proof, path 10. It takes too long
  for a call. Show its result instead.

## After the call

Write down the chapter times in seconds and check the recording:

```bash
node scripts/demo-rong-recording-check.mjs --recording demo.mp4 --timestamps times.json
```

The demo is accepted when the viewer says so in the recording, the recording
passes this check, and the rehearsal and the matrix belong to the same commit.
Only a person can give that verdict, so no test says that the demo is done.
