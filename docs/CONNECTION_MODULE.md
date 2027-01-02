# Connection modules

A Home reaches other Homes through one connection. The built-in one is the default. An owner can install a signed
connection module and choose it instead. Exactly one connection is in use at a time, unless the owner switched on the
first version of [two at once](SEVERAL_CONNECTIONS.md).

To change the connection, open **System → About this Home → Connection** and select **Choose the connection**.
On the settings page, go to **About → Connection**. Select a module under **After the next restart** and press
**Save choice**.

## Direct line, the module that comes with ElastOS

ElastOS brings one module, [Direct line](../elastos/crates/elastos-direct-line/src/lib.rs). Two owners swap one text
once, and from then on their Homes send their packets straight to each other. No other computer takes part.

1. Both owners save Direct line as their choice in Connection, confirm it with the passkey, and restart Home.
2. One owner writes the other's name there and presses Make an address. The owner gives the text to that person alone.
3. The other owner puts it in and presses Add their address. Both pages say Connected.

What it needs, and what it does not do:

- **One of the two computers must be reachable.** In one house, or over a private line that both use already, nothing
  more is needed. Otherwise the router of the owner who makes the address passes one UDP port on to that computer;
  System names the port, and it stays the same. The owner can also write a name such as `home.example.org`, which is
  looked up again when the line is gone. The other computer can be behind any router.
- **If neither can be reached, the two Homes do not find each other.** System then says Not reached, and the built-in
  connection is the right choice for these two people.
- **An address is for one Home.** The first Home that uses it keeps it, and every later one is told that it is taken.
  Whoever takes the text on its way gets a line and not a contact: Home proves every sender itself.
- **Only people with an address are reached.** Community, and people on another connection, are not.
- **What the company behind a line sees.** Whoever carries the packets, such as a provider, sees that the two computers
  exchange packets, when and how much. It does not see whose Homes they are, or what they say: greetings and packets
  are encrypted.
- The text says where the maker's computer is: its addresses in the house, and the name or number that the owner wrote.
- Homes in one house find each other again when their addresses change.
- **The other Home says where it is, and Home does not take its word for everything.** Every ten seconds or less Home
  asks the places it knows, so these rules hold for a place at which the other Home has not answered yet: in the house
  and on a private line only a port between 20000 and 31999, from which every Home takes its own; never everybody in the
  house at once; and never this computer, unless the text that the owner put in says so, for two Homes can share one.
  Elsewhere any port counts, because a router has its own. Home keeps at most eight places from each side, and asks for
  one name in the text and one of the other Home. Everybody in the house is asked only at a port from which the other
  Home has answered, in the house or over a private line, and only an answer from that port counts. A line made by a
  version before this rule learns that port when the two Homes next reach each other; if both get other addresses
  before that, one owner makes a new address.
- Remove ends the line for both. The other page says so.

System says Connected only while the other Home answers. It asks every 10 seconds, and a Home that was switched off is
shown as Not reached now within 20 seconds.

The program of the Mac and the second one of Linux carry the module inside them, so their signature covers it and an
update brings the matching one. A program that somebody builds from source has it only when
`ELASTOS_DIRECT_LINE_LIBRARY` names the built library; `build_direct_line` in `scripts/publish-release.sh` does this.

## A module from somebody else

1. Install the signed bundle: `elastos stage-bundle <folder> --signature <file>`. The publisher must be approved on this Home.
2. Approve the module in Inbox with the passkey. The card says that the module runs as part of Home, and names its
   [pass](#a-pass-for-a-module) when it has one.
3. Save it as your choice in Connection. This also needs the passkey.
4. Restart Home.

The way back is in the same place. It needs no passkey and works when the module is damaged. Remove this module takes
its files and its approval away.

A module is native code inside Home's own process. It can read and change everything Home can. The signature says who
made it, not that it is harmless. Approve only a publisher you trust with the whole Home.

## What Home checks at each start

- The bundle's files, signature, publisher, revocation, `record.json`, the owner's signed approval, and what is known of
  its pass when it has one.
- Home loads a private read-only copy, and only if its bytes have the checked hash.
- What else the system would load with it, before anything of the module runs: see
  [What Home reads in the file](#what-home-reads-in-the-file).
- The module that comes with ElastOS has no bundle: Home loads exactly the bytes that its own signed program carries.
- If any check fails, the module cannot be loaded, or it does not start within 10 seconds, Home runs without a
  connection and System says why. Home does not go back to the built-in connection by itself.
- If Home ended unexpectedly within ten minutes of its start, in two starts in a row with the module, the next start
  leaves the module out. An end after more than ten minutes does not count against the module.
- ElastOS versions without this feature do not read the choice and use the built-in connection.
- If the owner removes the module or withdraws the approval of its publisher, the module stops at once and the built-in
  connection is the choice again.
- If the publisher calls the module back, it stops at once and no later start loads it. The choice stays, so Home runs
  without a connection until the owner chooses another one and restarts Home.

While a module is in use, Home opens no connection socket of its own, uses no relay and does no local discovery.
The helper Runtimes that a Home starts for its apps open no connection of their own either.
Setup and updates of ElastOS still use the built-in connection, because their source does not use the module.

## A pass for a module

First version, for test chains only. A module can require a pass. The owner holds this NFT in a wallet on this Home.
The owner still has to approve the module in Inbox. A module without a pass works as before.

- The module names its pass in `capsule.json`, in the same field as a paid app, so the publisher's signature covers it:
  `"access": {"chain": "<chain in this Home's settings>", "contract": "0x…", "item_id": "7"}`.
- **At the approval** Home asks the chain whether a wallet of the person who approves holds the pass. Only a clear yes
  goes on. After a no, or when nobody could be asked, nothing is approved, the card stays, and the passkey's answer is not
  used up.
- Home signs what the chain said and keeps it in `ElastOS/System/Auth/connection-passes.json`. When the folder takes no
  new file, a no goes into the file that is there, so that no older yes stays in it.
- **At the choice in System** Home asks once more and needs a kept yes. It says that no wallet holds the pass only when the
  chain has just said so, and otherwise that it could not find out.
- **At a start** the kept answer counts, because Home is locked then and the module may be its only way out.
- **While Home runs** it asks again: every ten minutes, and every minute while nobody can be asked, for example because
  Home is locked. A clear no stops the module at once, and no later start loads it. When nobody could be asked, nothing
  changes. The answer to the latest question counts: an older one that arrives after it changes nothing. When the pass comes back, System says so, and a restart uses the module again.
- Connection says for the selected module whether its pass is in the wallet, or that Home does not know.
- Only the test chains 21, 84532, 11155111 and 31337 count. Home refuses a pass on any other chain.

What it does not do: an owner who keeps Home from ever reaching the chain keeps the module, for there is no limit on "nobody
could be asked". The owner also decides which servers Home asks. So the pass keeps an honest Home honest; a maker who wants
more has to ask in the module itself. The pass does not name the module back, so it says nothing about who made it; the
signature does that.

## Where it works

The macOS program can load modules. A Linux release has [two programs](VERSIONING.md#two-linux-runtimes). The installer
gives a system with a new enough glibc the one that can load modules, and every other system a static one that cannot.
On the static one System names the reason and offers no module. If an owner moves to it with a module chosen, Home runs
without a connection and System says why, as with any module that cannot be used. Windows cannot load modules.

A module for Linux is itself linked with a C library. Build it on a system that is as old as the oldest one it should
run on; a module that asks for a newer glibc than the computer has is refused with "not made for this computer".

## The bundle

`capsule.json` has `role: provider`, `type` and `execution: native-provider`, `provides: elastos://carrier` and
`runtime_abi: elastos.carrier-library/v1`. The entrypoint is the library for one operating system and processor.
`record.json` beside it is required.

### What Home reads in the file

The moment the system loads a library, code of it runs, and code of every other library that it names. So Home reads these
names first, in the copy that it is about to load, and starts without a connection when one of these is not so:

- **Every library it names is a part of the operating system.** On macOS that is one under `/usr/lib/` or
  `/System/Library/` that this macOS has. On Linux it is the C library with what belongs to it (`libc`, `libm`, `libdl`,
  `libpthread`, `librt`, `libutil`, `libresolv`, the loader) and `libgcc_s`. Everything else, also the library of C++, is
  built into the module (`-static-libstdc++`).
- **It names no folder where the system should look for libraries,** except folders of macOS itself.
- **Home was not started with a setting that changes what is loaded:** any `LD_...` or `DYLD_...`, also an empty one. System
  names the setting. The built-in connection works with such a setting as before.
- **It is one whole library for this processor.** In a file for two kinds of Mac, both parts count.
- **On macOS the maker is the same, when Apple knows the maker of this ElastOS.** No release has such a signature yet. Until
  then there is nothing to compare, and the publisher that the owner approved is who made the module. From the first signed
  release on, macOS and Home take only modules with the signature of the same maker.

This is about the moment of loading. A module that runs is a part of Home and can load what it likes.

## The interface, version 1

`examples/connection-module/same_computer.rs` is a complete module.

```c
typedef struct {
  uint32_t size, version;            /* sizeof this struct, 1 */
  void *context;                     /* give it back in deliver */
  const uint8_t *own_key;            /* 32 bytes: this Home's public key */
  void (*deliver)(void *context, const uint8_t *peer_key, const uint8_t *packet, size_t length);
} host_v1;

typedef struct {
  uint32_t size, version;            /* sizeof this struct, 1 */
  int32_t (*start)(const host_v1 *host, void **handle);   /* 0 is success */
  void (*send)(void *handle, const uint8_t *peer_key, const uint8_t *packet, size_t length);
  void (*stop)(void *handle);
} module_v1;

const module_v1 *elastos_carrier_library_v1(void);
```

- A module moves packets between Homes that are named by their 32-byte public keys. How it finds a Home is its own work.
- Home seals every packet before `send`. A module needs no key and gets none. Home proves the sender of a packet itself;
  a wrong `peer_key` in `deliver` only makes that packet useless.
- Packets may be lost, repeated or reordered. A module must carry at least 1200 bytes. Home finds out by itself whether
  larger ones pass.
- Home calls `start`, `send` and `stop` from one thread, one at a time. `send` may use the packet only during the call.
- `deliver` may be called from any thread, from the moment `start` is called. `host` stays valid until the process ends.
- After `stop` returns, the module opens nothing and sends nothing. Home does not unload the library.
- A module must not end the process, and must not let a panic or an exception leave its functions.


```c
typedef struct {
  uint32_t size, version;            /* sizeof this struct, 1 */
  int32_t (*ask)(void *handle, const uint8_t *question, size_t length,
                 void *context, void (*answer)(void *context, const uint8_t *text, size_t length));
} numbers_v1;

const numbers_v1 *elastos_carrier_numbers_v1(void);
```

- The question is one signed line of a person's device: give me a number, I am here, I give the number back, this person may
  have it, what do you have of me, or who has this number. The answer says it in the same form as a Home that keeps a book: `Said` and `to_wire` in `elastos-number`.
- `ask` calls `answer` once, before it returns, with at most 512 KiB, and returns 0. Without an answer it returns another number.
- Home calls `ask` from a thread of its own, one question at a time, also while `send` runs. It does not call it before
  `start` has returned or once `stop` may have begun. A person's app waits four seconds for an answer.
- The key of the module's publisher signs the cards. Home checks both signatures itself, so a module cannot lead a call
  to a device that the called person did not name.
