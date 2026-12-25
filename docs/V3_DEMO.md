# Demo script for v3.0

A person shows v3.0 to another person on installed Homes. The journeys below are
the ones that the tests take, click for click, so a step that works in the
rehearsal works in the demo. The [matrix](V3_TRUTH_IN_LABELING.md) says what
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
     --path 10 --path 21 --path 22 --path 23 --path 24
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
| 3. Writing to a friend | 4 | Open the invite in People. Scan its picture with People on the phone. Read who it is and send the request. Accept in Inbox. Write and answer | The time beside the message appears when it has arrived |
| 4. A paid app from another person | 4 | Find the app in Marketplace. Read its price and what it asks for. Approve its publisher. Install it without the pass. Press Buy, read the request in Wallet and refuse it. Buy again, approve, and open the app | Home says that the pass is missing. Wallet shows the amount, the receiver and the chain. A no costs nothing. The app itself asks for the pass again |
| 5. An agent works for its owner | 4 | Turn agents on in System. Make one from Helper, write its task and press Start. Read its card in Inbox and approve all three steps. Open the draft under Files. Start it again, approve only the next step, and press Stop | The card shows every step, the model and the one file. Nothing is read, asked or written before the yes. The next card shows the text that goes to the model |
| 6. What 3.0 does not have | 3 | Read the list below and the matrix aloud, row by row | Nothing is left out |
| 7. Questions and verdict | 4 | The viewer asks, and says accepted or not | The answer is part of the recording |

Chapter 4 needs things that a release does not contain: a paid app with its
publisher and its pass. The rehearsal makes its own and removes them. Show the
pictures that it took, and say so. They are beside the file that `--private FILE`
names. Chapter 5 needs a model on the computer: choose one in Assistant before
the call.

## What to say about the steps that 3.0 does not have

- **E2E-1, E2E-3:** Home's own screen, People, Chat, Inbox, Library, Assistant,
  Wallet and Marketplace do not run in the worker without keys: they are still
  pages of Home. Documents and every app that a person installs run there.
- **E2E-2:** Home cannot put the pass of an app up for sale yet. In the
  rehearsal the test's own chain has it on sale, and the payment goes only
  there. [What has to be decided](DEFERRED_WORK.md#the-pass-of-a-paid-app) is
  written down.
- **E2E-4:** An agent reads only its own folder, so its plan cannot name the
  owner's own files. The owner writes the task in System. Assistant does not
  hand tasks to agents.
- **E2E-5:** The update from 2.0.2 takes too long for a call. Show its rows and
  its pictures from the rehearsal, at a desk and with a phone.

## After the call

Write down the chapter times in seconds and check the recording:

```bash
node scripts/demo-rong-recording-check.mjs --recording demo.mp4 --timestamps times.json
```

The demo is accepted when the viewer says so in the recording, the recording
passes this check, and the rehearsal and the matrix belong to the same commit.
Only a person can give that verdict, so no test says that the demo is done.
