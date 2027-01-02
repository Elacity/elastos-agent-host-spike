# Maya moves to a Home of her own

An example for [Moving to another Home](../../docs/MOVE_TO_ANOTHER_HOME.md). It is a first version for review and is
switched off in every Home; this example turns it on in Homes that it makes itself and removes again.

Maya has an account on the Home of Ben, whom she trusts. She has a note there, a wallet address, and a friend, Sam. Now
she has a computer of her own.

## Watch it

```bash
examples/move-home/try.sh
```

Three installed Homes start on this computer, each in a folder of its own. Three people use them in real browsers, with
clicks only. The run prints each step and keeps a picture of it in `target/move-home`. The first time it builds the
programs, which takes long; `--bin DIR` uses programs that are built already. It needs node and the browser library that
the other journeys use (`ELASTOS_PLAYWRIGHT_MODULE`).

## Do it yourself, or show it to somebody

```bash
examples/move-home/try.sh --by-hand
```

It prints the addresses of the three Homes. Use one browser, or one private window, for each person: on one computer
the Homes share its name, and a browser keeps one sign-in for it.

| | Who and where | Do | Point at |
|---|---|---|---|
| 1 | Ben, Ben's Home | Make an account. System, Security: turn on Guest access | It is Ben's computer |
| 2 | Maya, Ben's Home | Create account. Put a file into Library. Make an address in Wallet | This is what she has |
| 3 | Sam, Sam's Home | Make an account. People: add Maya by her ID. She accepts in Inbox. Write to her | Somebody who knows her |
| 4 | Maya, Ben's Home | System, Accounts, Move: Get ready to move. Copy the code | The list of what does not come with her, each with its reason |
| 5 | Maya, her new Home | Make an account. System, Accounts, Move: paste the code, Bring my things | She can go on using Ben's Home. Close the lid of a computer and open it again: it goes on where it was |
| 6 | Maya, her new Home | System, Security: save the Recovery Kit of the account that she just made there | Her passkey will leave it for her own account, and Home lets nobody lose the way back |
| 7 | Maya, Ben's Home | Finish the move | From now on this Home saves nothing for her, so nothing is written where nobody looks |
| 8 | Maya, her new Home | Open my things. Home can ask her to sign in again | Her file, her address, her friend and what they wrote |
| 9 | Sam, Sam's Home | Write to her again | Sam did nothing, and she answers from her own Home |
| 10 | Maya, Ben's Home | Clear this Home | It was possible only now, after her new Home signed that it has every file. Home says what still names her there, and why |

Say it with the last step: whoever runs a computer could read there what Maya could, and may have a copy. No software
can promise otherwise. Who does not trust the old Home any more makes new wallet addresses.
