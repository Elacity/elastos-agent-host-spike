# Two apps on one computer

Two Homes on one computer, two people, one app in each. The apps write to each other through a named pipe of the
operating system instead of a connection. What this is and what it leaves open:
[docs/SAME_COMPUTER.md](../../docs/SAME_COMPUTER.md).

macOS or Linux. Homes do this by themselves; an owner can switch it off.

## See it with two throwaway Homes

```bash
bash examples/same-computer/show.sh            # builds the programs, then shows everything
bash examples/same-computer/show.sh --write    # and then you write letters yourself, as Alice
```

You need this repository, Rust with the `wasm32-unknown-unknown` target, Python 3.9 or newer, and `openssl`. The first
build takes long. With programs that are built already, use `show.py --bin <their folder>`.

It installs a Home for Alice and one for Bob in a folder of its own, makes the two contacts, and puts the small app
[Letters](letters.rs) into both. Then the apps have the same conversation twice:

1. the usual way, after both owners switched the pipe off,
2. through the pipe, as Homes do it when nobody changes that.

It prints what the apps showed, which way each Home's connection took, and what each Home recorded about its app: what the
app asked for, what the owner allowed, what it used and how that ended.
It stops with an error when the apps or the records differ, or when a call took another way than it should. At the end it
stops both Homes and removes their folder.

What to point at while it runs:

- **The app does not know.** `letters.rs` has the name of the contact that its person chose and nothing else. Both
  conversations are the same program with the same answers.
- **The owner decides.** When one of the two Homes has the pipe switched off, the call takes the usual way.
- **The rules are the same.** The app asks its owner before it may write, and it writes to nobody whom its owner did not
  choose or who did not write first.

## See it with your own two Homes

Start two Homes, for example your own and one with a folder of its own (`HOME=~/second-home`), or one in each of two
accounts of the computer. Write from one to the other in Chat as always. A Home that runs has two processes: the first one has
the contacts and sends the messages of Chat and of apps, the second one runs the apps. Each has its pipe:
`ls -l /tmp/elastos-pipes-$(id -u)` shows two lines that begin with `s` for each Home that runs, and the log of each process has the
line `this Home's pipe is ...` at its start. To see the way of each connection, start Home with
`RUST_LOG=elastos_server::carrier=debug` and look for `way="pipe"`. The second process writes its log to
`logs/runtime.log` in the folder of the Home.

`elastos config set same_computer_pipe false` and a restart switch the pipe off. Nothing is lost by it: no message and no
file is kept in a pipe.

The show ran on macOS and on Linux.

## See it with two accounts of one computer

```bash
python3 examples/same-computer/two_accounts.py --bin <folder with the built programs>
```

Linux only, and without rights of the system: the program makes a space of its own in which it has several accounts. Alice's
Home runs in one and Bob's in another. They write to each other, also while a third account holds pipes with the names of
Bob's. macOS gives no program such a space, so there two accounts were not tried; the rules for them have a unit test.

## How quick it is

```bash
bash examples/same-computer/speed.sh
```

It builds a small program and lets two of them, each with the connection of a Home, call each other as an app's message
does. A Mac (M5 Ultra, 36 processors, a third of them free) gave these results with
the first version of the pipe. The range is that of the
middle values of four runs, each with 5,000 short calls, 1,500 large ones and 50 rounds of 32 at once for each way:

| | Pipe | Usual connection, same computer |
|---|---|---|
| A message of 100 bytes and its answer | 0.10 to 0.15 ms | 0.16 to 0.20 ms |
| The largest message, 32 KiB | 0.25 to 0.36 ms | 0.59 to 0.71 ms |
| 32 of the largest at once | 220 to 272 MB in a second | 57 to 69 MB in a second |
| The first call, which also makes the connection | 21 to 23 ms | 24 ms |
| The first call when the other Home must be found first | the same, there is nothing to look for | 770 to 800 ms |

- A person can notice one line of these: the first call to a Home whose address is not known yet.
- A single message is quicker by less time than anybody can feel. Many or large ones, about two to four times.
- A pipe in which nothing is sealed took 0.05 to 0.07 ms for the short message and carried 870 to 990 MB in a second. So
  more than half of the time of a short message is the sealing and the call itself, not the pipe.
- The apps, the contacts and the inbox are not in these numbers. They are the same both ways. Two computers were not
  measured. The program has the checks of a developer build in it, which cost both ways a little.
