# Talk: the example of the command set for people

An app that writes, sends email, calls and streams to one contact, over `elastos:commands@0.1`. This is a first version
for review. It is switched off in every Home and it is not delivered. [docs/COMMAND_SET.md](../../docs/COMMAND_SET.md)
explains the design, what works and which questions remain open.

There is no microphone, no camera and no real call service. The app computes a tone and a small moving picture and says
what it hears from the other side: the pitch, how much came and how much was lost.

## Show it in a terminal

It needs Rust and nothing else. The first build takes some minutes, the show itself a few seconds.

```bash
cd elastos
cargo run -p elastos-commands --example two_homes_talk
```

Two Homes start in one program. Ann writes to Bob, calls him, and four seconds of a melody go each way. Then Bob
receives a stream, pauses it and goes back. At the end each of the five errors is made to happen. The program names a
sound file: that is what arrived at Bob's side, and you can play it.

## Show it in two real Homes

This installs two new Homes in a folder of their own. Your own Home is not touched.

```bash
scripts/v3-installed-binary-acceptance.sh --build-only                      # once, it builds the programs
python3 examples/people-commands/two_homes.py --bin target/release --show   # two browser windows, Ann's and Bob's
```

1. In both windows press "Let my contacts reach me". The app asks four things in Inbox, one sentence for each. Say yes.
2. In Ann's window choose the page calls and press "Call". Inbox asks whether the app may call Bob.
3. In Bob's window press "Answer". Both sides say what they hear, and count on.
4. Hang up on one side and look at the other.
5. Try a video call, "Share my screen", and the page streams with "Pause" and "Back to the start".

The windows need the browser library that the repository's own browser tests use. Without `--show` the script presses
all of this itself, and also stops one Home, removes a contact and turns the switch off again.

With [Elastos Numbers](../../docs/ELASTOS_NUMBERS.md) on, type a contact's number instead of their ID. Inbox says who it is.

## Try it in a Home of your own

```bash
elastos config set command_set true    # then restart Home
elastos capsule build examples/people-commands
```

Then sign the app and add it as any other app, see [capsule authoring](../../docs/CAPSULE_AUTHORING.md). The stand-in
module joins Homes of one user on one computer only. `elastos config set command_set false` and a restart turn it off,
and Home no longer starts an app that names the command set.
