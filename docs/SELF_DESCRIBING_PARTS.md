# Parts that explain themselves

A first version for review. It is off until the owner turns it on, and nothing here is a delivered feature.

## The idea

An AppCapsule or WebSpace can carry its own class information. A file path alone cannot tell a caller
which interfaces, methods and parameters a program offers at run time. The same description can let
ElastOS present an app and a peripheral device in the same way. COMO is a reference design for binary
modules that carry this information. The loader checks the signature and fingerprint.

The Elastos white paper, *The Elastos World Computer*, describes common errors and a capability from
ElastOS that the AppCapsule must present on each call. The app sees the common errors in place of codes
specific to a maker.

Section 6.1 (source 149) includes a camera example as commentary. Use one app with a simulated camera,
an attached camera and a remote camera. Then add a fourth camera from another maker without changing
the app or the core. The app can use all four in the same way. The owner must be able to tell which
camera is physical and which is simulated.

## What Home has today

- A signed app names the interfaces it uses, and Home gives it exactly those. The names are fixed when the app is built.
- A manifest can list what an app offers (`interfaces`, see [the contract](CAPSULE_INTERFACE_CONTRACT.md)). This is
  text beside the program: it is not asked from the running program, and it does not make a method callable.
- An app can bring signed parts of its own (`elastos:modules`). It calls each one by a name it already knows.
- There is no way for an app or an AI to find something that was added later and to learn at that moment how to use it.

## What this adds

The crate `elastos-abilities` and the interface `elastos:abilities@0.1.0` in `elastos/wit-abilities/`. The interfaces
that freeze with 3.0 are not touched. The [cameras](../examples/cameras/README.md) are the example.

- **A part describes itself.** It is a WebAssembly program with one call, `describe`: its abilities, their actions,
  what each action takes and gives, in words and types. Home asks with every door of the part closed.
- **It comes in like an app.** Its maker signs the folder, and the owner accepts the maker once. For every other start
  of Home it is plain data, so nothing else runs it.
- **An app looks for an ability, not for a part.** It gets every part that has exactly this ability and that the owner
  allowed, under a neutral name such as "Camera 2". So a part that is added later needs no new app and no new Home.
- **The app is not told where a result comes from.** It sees the same description, the same few error words and a
  picture without its hidden notes. What a picture shows, or how long it takes, can still give a hint.
- **The owner always is.** Home reads it from the program: a part that has no way to a file, a device or another Home
  makes its results up, whatever its maker says. What Home knows and what the maker claims stay two sentences.
- **Permission** is for one program, one part and named actions. What changes something is never included by itself.
  A permission that is taken back during a use ends that use.
- **Isolation.** Each part runs in a closed process of its own (`elastos-component-worker`), as an app does, and each
  call in a fresh memory with limits on steps, time and size. Home never runs a part itself. The program has no file, no
  clock and no other part there: it asks Home for each, and Home answers for the doors that the owner opened. A part that
  hangs or breaks gives that one caller no answer. Its folder is held open for the call, so another folder put in its
  place is not read, and one that cannot be read ends the call.
- **The record** gets a line before and after each use: who, for whom, what, how long, how much. Each line seals the
  one before it. Without a record there is no use, and no change to the list of parts or to who may use them.
- **A part of another Home** needs no program here. That Home gives the description, this Home makes the stand-in from
  it, and both owners decide and record for themselves.
- **An AI's helper** gets the same descriptions as tools, in the form of the Model Context Protocol.

The switch is `elastos config set abilities true`. While it is off, no command takes or runs a part, also no page or
helper that is already open, and another Home gets the same answer as for a name that this Home has never heard. The owner's page is `elastos abilities show`.
How to show all of this in a few minutes: [the example](../examples/cameras/README.md#show-it).

## What this first version does not do

- There is no real device yet. A folder of pictures stands in its place, and a stand-in proves no driver.
- The app is a part too. Apps with a window of their own (`elastos:ui`) cannot use parts yet, and Home's pages do not
  show them. The owner has one page of its own and the commands.
- The other Home is trusted for what it says about its own part. This Home can only say that it comes from there.
- The record shows a changed, missing or added line. It does not show lines that were cut off at the very end.
  It keeps the newest lines, in two files of up to 4 MiB each. The name of the older file says with which line it begins.
- The list of parts and the record are files that only the owner's account can read. They are not encrypted, so a locked
  Home stops every use but does not hide from that account what was used before.

## Open questions

1. **Which class information is needed?** Here an ability has a name, a version, actions, typed inputs and
   typed results. Its fingerprint identifies it.
2. **Who publishes an ability?** Two parts are interchangeable only when their description is the same to the byte.
   Nobody owns the word "camera" yet.
3. **Typed calls or text?** The program interface is typed. The AI reads the same description as JSON. COMO calls
   typed native code; ours is WebAssembly only.
4. **May a part keep its own memory, or answer with a stream?** Today it starts fresh for every call and answers once.
5. **What should a part earn?** The record says who used what and when. It carries no price.
