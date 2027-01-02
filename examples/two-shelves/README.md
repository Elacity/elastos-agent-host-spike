# Two Shelves

> **Preview with the current kit.** The preview uses the invented shelves and
> the signed module. The full app in `app/` passes a contact ID as text.
> `elastos capsule build` refuses this earlier form. For messaging in a new
> app, see [Bus v2](../../docs/BUS_V2.md#messages)
> and [Postcard](../developers/postcard/lib.rs).

Two people each keep a book shelf on their own computer. When both want it, a
module of another maker finds links between the shelves and explains them, and a
helper that may only read answers questions about them. All books, people and
makers here are invented.

This is a first version for review. No release brings it. The design and the
open questions are in [docs/TWO_SHELVES.md](../../docs/TWO_SHELVES.md).
How each part is made is in
[the guide](../../docs/GUIDE_APP_MODULE_AGENT.md).

## Preview the app and helper

You need an installed `elastos` from this kit, Rust with
the `wasm32-unknown-unknown` target, and this checkout. No Home has to run, and
none is changed.

```bash
python3 examples/two-shelves/make.py
```

It makes the module, the app and the helper in a new folder, `two-shelves-preview`,
signs them, and opens the app in your browser. Ctrl-C ends it. For the helper:

```bash
python3 examples/two-shelves/make.py --show helper
```

This view shows the invented shelves only. Use `--show nothing` to build
both previews without opening a window. The script replaces generated sources
on each run. Keep your changes in a separate folder.

## Example walkthrough

In the browser, with the invented shelves. The words in quotes are for you to say:

1. Press **Look at two invented shelves**. "Here are my books. One is private.
   The switch is off, so nothing is compared."
2. Turn on **Compare with a friend**. The links appear, each with its reasons.
   "Somebody else made the part that finds them. The app checked who signed it."
3. Read the line under the links. "It got the open books and no names. It cannot
   read files, send anything or keep anything."
4. Turn the switch off. The links are gone.
5. Start the helper and press **Try me on two invented shelves**. Then ask it
   something: Home refuses, because this view has no files. "It has one right to
   ask for, and without it, it has nothing."

## Historical walkthrough with two Homes

1. Each opens their shelf. Home asks in Inbox about the folder `Two-Shelves`.
2. Each adds books. A new book is private until its title is typed into the
   second field.
3. Both turn on the switch and press **Wait for my friend's shelf**. One types
   the other's ID from People. The books arrive, and the other sends theirs.
4. One of them turns on **Let a helper read the links** and asks Shelf Reader:
   *What do we both have? What should I borrow? Who has something about bees?*
5. One presses **End with this friend**. The books are gone from the other
   computer too, and from the helper's answers.

Say this as well: a copy that was sent cannot be taken back for certain. The
other app deletes it when asked. A changed app would not have to.

## The one switch

**Compare with a friend** is off in a new shelf. While it is off, no book is
sent, no message is taken, the module does not run, and the helper's file holds
no book. It is `Shelves::on` in [app/src/app.rs](app/src/app.rs);
the four places ask there and nowhere else. A friend's shelf that came earlier
stays on your computer, unused, until you press **End with this friend**.

## What is where

| Folder | What | Who makes it |
| --- | --- | --- |
| `threads/` | Common Threads, the module: two lists in, links out | another maker |
| `app/` | Two Shelves, the app | you |
| `preview/` | the current manifest and entry for the invented shelves | you |
| `reader/` | Shelf Reader, the helper | you, or a third maker |
| `story/` | all three together in one test, without Home | |
| `make.py` | makes and signs them with the installed `elastos` | |
| `falsify.py` | breaks one rule at a time in a copy, and sees its test turn red | |
| `two_homes_test.py` | two installed Homes, two people, the whole way | |

## Check it

```bash
bash examples/two-shelves/verify.sh                    # format, tests, lint, and the next one
python3 examples/two-shelves/falsify.py                # breaks 26 rules, each has to be noticed
python3 examples/two-shelves/make.py --show nothing
```

## What it does not do

- It compares two shelves, not three. A second friend's shelf is not kept.
- It takes messages only while it is open and waiting. If a message for another
  app comes first, select **End Two Shelves and release the message**. Home can
  then give that message to the other app.
- The helper uses rules, not an AI model, and it runs for the person who opens
  it. It is not an agent with an identity of its own.
- The sentences of the module are English only.
