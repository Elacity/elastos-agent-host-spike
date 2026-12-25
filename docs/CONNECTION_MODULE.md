# Connection modules

A Home reaches other Homes through one connection. The built-in one is the default. An owner can install a signed
connection module and choose it instead. Exactly one connection is in use at a time.

## What the owner does

1. Install the signed bundle: `elastos stage-bundle <folder> --signature <file>`. The publisher must be approved on this Home.
2. Approve the module in Inbox with the passkey. The card says that the module runs as part of Home.
3. Choose it in System, This Device, Connection. This also needs the passkey.
4. Restart Home.

The way back is in the same place. It needs no passkey and works when the module is damaged. Remove this module takes
its files and its approval away.

A module is native code inside Home's own process. It can read and change everything Home can. The signature says who
made it, not that it is harmless. Approve only a publisher you trust with the whole Home.

## What Home checks at each start

- The bundle's files, signature, publisher, revocation, `record.json`, and the owner's signed approval.
- Home loads a private read-only copy, and only if its bytes have the checked hash.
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

## Where it works

The macOS program can load modules. The released Linux program is one static file and cannot; System says so. A Linux
program built for glibc can. Windows cannot.

## The bundle

`capsule.json` has `role: provider`, `type` and `execution: native-provider`, `provides: elastos://carrier` and
`runtime_abi: elastos.carrier-library/v1`. The entrypoint is the library for one operating system and processor.
`record.json` beside it is required. The library must need only libraries of the operating system: Home checks the
bundle's own library, not others that the library asks the system to load.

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
