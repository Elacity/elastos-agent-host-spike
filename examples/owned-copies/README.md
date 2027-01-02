# Copies that a person owns: how to show it

A first version for review. It works with a test register and test coins, on one
computer, and is switched off in every Home. What it is, and what is open:
[docs/OWNED_COPIES.md](../../docs/OWNED_COPIES.md).

- `book/` is a **work**: four short poems with their own reader.
- `dice/` is an **app**: two dice in a cup.
- `library/` is the small system that both carry. It asks Home whose copy it is.
- `walk.py <folder with the built programs>` does everything below by itself, in a
  Home that it throws away. A third person on a second Home sells a copy too, with
  clicks in a real browser. It takes six minutes.

## Before you start

You need this repository, Rust with the target `wasm32-unknown-unknown`, and a
running Home from this version with two people: you, the owner, and a second one,
here called Ben. Both need a profile in People.

1. Switch it on, then make and sign both with your own publisher key:

   ```bash
   elastos config set owned_copies true
   examples/owned-copies/make.sh
   ```

2. In Marketplace, open **Your copies**. Buy "Four seasons" for 5 test coins and the
   "Dice cup" for 2. Home adds a paid app only for an owner who has a copy.
3. Add both to your Home, and say yes three times there:

   ```bash
   examples/owned-copies/add.sh
   ```

   It takes the address of your Home, if that is not `http://localhost:8090`.

## What to show, in ten minutes

1. **It is a paid thing.** Sign in as Ben. The book is among the apps, and Home does
   not start it, because Ben has no copy.
2. **Your copy has a number.** Open the book as yourself. It says "Copy 1 of 3".
   Turn to the second poem.
3. **Lend it.** Under **Your copies**, press **View**, choose **Lend it**, Ben and
   "2 minutes, to try it". Sign in as Ben and press **Borrow it**. The book opens
   for Ben and says that it is lent. For you it is closed now: an open book covers
   itself within a minute.
4. **It comes back by itself.** Leave the book open at Ben's. After the two minutes
   it covers itself, and it opens for you again. Nobody pressed anything.
5. **Sell it on.** Offer it for 30 test coins. Ben buys it. You get 27, and 3 are
   the maker's share. **View** shows Ben both owners and since when.
6. **The maker decides, once.** The dice cup can be lent, and neither given away nor
   sold on. **Your copies** offers only what its maker allows.
7. **The maker closes.** Move the folder `publisher` out of Home's data folder and
   start Home again. Every copy goes on working and can be passed on.

`elastos capsule editions` shows the maker how many copies have an owner and what
they earned.

## Make your own

`elastos capsule edition <folder> --copies 10 --price 5 --give` names the edition in
the folder's `capsule.json`. The options are `--title`, `--copies`, `--price`,
`--give`, `--lend-days`, `--sell` and `--maker-share`. The terms never change
afterwards. Then build and sign as `make.sh` does. The app's code is one type and
one line, as in [book/src/lib.rs](book/src/lib.rs).

## Say this too

This is no chain and no money. Whoever can write the register's file on this
computer can change it. Which restrictions a maker may set and whether they can
restrict lending remain open questions.
