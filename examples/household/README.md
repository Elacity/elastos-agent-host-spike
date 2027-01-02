# A household: several people on one computer, nobody above them

A first version for review, not a part of 3.0. It is off until somebody turns it
on. [A computer without a super user](../../docs/NO_SUPER_USER.md) says why it
exists, what it cannot do, and which questions remain open.

There are two ways to run it:

- **To try it**, with a small notebook in the place of each Home. It needs only
  Rust and a browser. Everything else is the real thing.
- **With real Homes**, on a computer where ElastOS is installed.

## Try it

```bash
cargo run --manifest-path elastos/Cargo.toml -p elastos-household --bin household-try
```

It shows an address and a setup code, and keeps its things in a new folder
`household-try` in your temporary folder. Use `--folder` for another place and
`--port` for other ports. Ctrl+C stops all of it.

## Show it in ten minutes

You need one computer, a browser, and a sheet of paper. You are Anna, who sets
the computer up. The other person plays Ben, and later you are Dora.

| Do | Say |
| --- | --- |
| Open the address. Enter the setup code. Invite Anna and Ben, each as a part of the household. | The setup code can make invitations. It cannot open anything. |
| Press **This is me** beside Anna and enter her invitation. Choose a passphrase. Write the code down and type its last five letters. | The passphrase is typed at Anna's own place. The part that everybody shares never gets it. |
| Go back to the household. Enter the setup code once more and press **Finish and give the power up**. Load the page again. | The setup is gone from the page. There is no other code, and a new start makes none. |
| Let Ben move in alone, without looking. Ben opens his Home and writes something private. | Anna set this computer up. Here she is a neighbour. |
| As Anna, try to open Ben's Home with your passphrase. Try the setup code under **I forgot my passphrase**. | Both are refused. |
| Search the folder for Ben's words: `grep -r "his words" <folder>` | Nothing is found. The same search finds his name, so the search works. |
| At Anna's place, open **Somebody new, and guests** and invite Dora as a guest. Move in as Dora. | A person comes later, and nobody needed the rights of the system for it. |
| Ben forgets his passphrase. He opens **I forgot my passphrase** and types the code from his paper. | Only his paper brings it back. There is nobody he could ask. |
| Dora leaves: **Make the file**, **Save the file**, then **Leave and erase my place**. | Everything she had is in one closed file. The place is empty. |
| Ben and Anna leave too. Stop the program and start it again. | Nobody lives here, so it is a new computer: a new setup code, and no name is left. |

Open Dora's file elsewhere, with her passphrase or the code from her paper:

```bash
household-try open my-space.elastos-space a-new-folder
```

## With real Homes

```bash
elastos config set household true     # the one switch
elastos household start
```

Each person then gets a whole Home of their own, with its own wallet and its own
Recovery Kit. It starts locked. The first time, the person makes their passkey
there and unlocks it with the passphrase they chose when they moved in. Only
their browser can do that, within 15 minutes. Later they type their passphrase
at their place, and have 15 minutes again.

Somebody who left goes on with their file on another computer:

1. Install ElastOS there and do not start it yet.
2. `elastos household open-file <file> <new folder>` opens the file. This
   command needs the switch too.
3. Copy the inside of `<new folder>/.local/share/elastos` into
   `~/.local/share/elastos`. On a Mac both are `Library/Application Support/elastos`.
4. Start Home and sign in with the passkey. Many passkeys stay on the computer
   where they were made. Then do this instead:
   1. Choose **Recover** on the sign-in screen. It shows a command that begins
      with `elastos identity arm-owner-recovery`. Run it on this computer.
   2. Enter the code that the command shows, choose the Recovery Kit (and its
      password, if it has one), and make a new passkey.
5. The passphrase from the household opens the Home.

Without the old passkey, only the Recovery Kit opens the Home there. So save it
before you make the file: in the own Home under **System**, **Security**.

`elastos config set household false` turns the household off. The folder stays.

## With accounts of their own

Started with the rights of the system, each place gets a system account of its
own, and the start gives the rights up before the first page opens:

```bash
sudo elastos household --installed-in ~/.local/share/elastos start
```

To see this on Linux without the rights of the system, run the checks. They make
a closed-off area in which you are the system, and ask the kernel what is left of
the rights. The second one does it with real Homes:

```bash
python3 elastos/crates/elastos-household/tests/accounts.py <path of household-try>
python3 examples/household/homes.py --accounts <folder with the built programs>
ELASTOS_FIXED_HOST=1 python3 examples/household/homes.py --accounts <folder with the built programs>
```

The last line also asks whether every Home is bound to the
[written list](../../docs/ONLY_ELASTOS.md) of system calls and places.

## The checks

```bash
cargo test --manifest-path elastos/Cargo.toml -p elastos-household
node examples/household/story.mjs <path of household-try> <folder for pictures>
python3 examples/household/homes.py <folder with the built programs> <folder for pictures>
```

The second one goes through the table above in a real browser. The third one does
the same for two people with real Homes. Both need Playwright:
`ELASTOS_PLAYWRIGHT_MODULE` names its `index.js`.
