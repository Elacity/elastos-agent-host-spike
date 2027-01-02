# Two connections at once: how to show it

What it is, whose idea it is and what is open: [docs/SEVERAL_CONNECTIONS.md](../../docs/SEVERAL_CONNECTIONS.md).

## The show that runs by itself

Two new Homes on one computer, Alice and Bob. It takes a few minutes on a Mac, or on Linux with a program built for glibc.

```
scripts/v3-installed-binary-acceptance.sh --build-only --path 9     # the programs, once
mkdir -p target/two-connections-bin
cp target/release/{elastos,bundle-cid} target/two-connections-bin/
for name in $(python3 -c 'import json; print(*json.load(open("components.json"))["external"])') elastos-component-worker; do
  [ -x "target/release/$name" ] && cp "target/release/$name" target/two-connections-bin/
done
python3 examples/two-connections/show.py --bin target/two-connections-bin
```

It says each step and what System shows about it:

1. Alice writes to Bob. The built-in connection carries it.
2. She chooses the module first, for Bob only. The module carries it.
3. The plug of the module is pulled. The built-in connection takes the message.
4. She chooses "only the module". The message waits, and arrives when the plug is in again.
5. She keeps writing and goes back to one connection in the middle of it. Bob has each message once.

## In your own Home

1. `elastos config set several_connections true`, and restart Home.
2. Install a signed module and approve it in Inbox ([docs/CONNECTION_MODULE.md](../../docs/CONNECTION_MODULE.md)). Do not
   choose it under "After the next restart".
3. System, This Device, Connection, Advanced. Choose the module as the second connection and press "Use it too".
4. Write to a contact in Chat. "Your last messages" says by which connection it went.
5. Your contact needs the same module and the same switch. Without them the built-in connection carries the message.

To go back: "Go back to one connection". To switch it off: `elastos config set several_connections false`, and restart.
