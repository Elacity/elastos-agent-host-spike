# Readers' Club: a WebSpace that people build

`readers.club://` is a small club with a shared shelf, a talk, a table of lent books and a reading circle. It is the
example for [WebSpaces that people build](../../docs/WEBSPACES_PEOPLE_BUILD.md).

- `about.json` says what the club is: its places, their rules, and the columns of the table.
- `src/lib.rs` is its program. It keeps the rules, and it reads `lent/Lenz` as "who has the book Lenz".
- `fixtures/readers_club.wasm` is that program, built with `build.sh`. The tests of Home use it.

## See a whole stay in one minute

```sh
bash examples/club-webspace/start.sh
```

It needs no Home and changes none. It makes a folder of its own, lets the club in as a guest, gives two made-up people
their keys, and shows each step: what they put in, what somebody without a key gets, what lies on the disk, and what is
left at the end. The first run compiles ElastOS and can take a while.

How to show it to somebody: [SHOW.md](SHOW.md).

## Try it in your own Home

This is for a Home that you use for trying things. You are the operator and the owner here. Run the commands in this
folder.

1. Seal the club with your own key:
   `elastos webspace built seal fixtures/readers_club.wasm --about about.json --out club.wasm`
2. Let it in: `elastos webspace built let-in club.wasm`. It shows you what it is and asks once.
3. Make a key. Your public identity is in People, on your Profile, and begins with `did:key:`:
   `elastos webspace built give-key club.wasm --to did:key:... --name Ana --may read,add --out ana.json`
4. Take the key: `elastos webspace built add-key ana.json`
5. Open Library, then Spaces, then `readers.club`. It looks like a drive. Put a text on the shelf, and a text file into
   the talk: that is a message.
6. End it: `elastos webspace built end readers.club`. What you put in is in your Documents, in `WebSpaces/readers.club`.

The same way through a whole installed Home, with Library and with an app of another maker, goes by itself in a folder of
its own: [in-a-home.py](in-a-home.py). It needs the programs of a build.

Two people with a Home each, from the offer in Marketplace to its withdrawal, and files that friends share by `did://`:
[two-homes.py](two-homes.py).

To offer it to other people: `elastos webspace built publish club.wasm --version 1.0.0`. They find it in Marketplace.

To switch all WebSpaces that people build off: `elastos config set webspaces_people_build false`, and start Home again.

## Change it

```sh
cargo test                 # the rules
bash build.sh              # the program, in target/readers_club.wasm
bash start.sh              # a whole stay with the new program
```

`elastos webspace built new chess.club` starts a WebSpace of your own.
