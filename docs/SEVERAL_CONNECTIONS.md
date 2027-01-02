# Two connections at once, chosen by the owner

A first version for review. It is part of the source, switched off, and not delivered. The connection of 3.0
([CONNECTION_MODULE.md](CONNECTION_MODULE.md)) is unchanged while the switch is off.

## The idea

The data owner, either a person or a platform provider, chooses the connection service (Carrier).
ElastOS routes calls through that service. The app leaves the choice to the owner and sees common
errors in place of the Carrier's own codes.

Most people can use a default for each service without choosing a Carrier for each app. Home could
also ask on first use, as on a dual-SIM phone. People need a way to change the choice if the default
is blocked or out of range, or if trust, coverage, speed or price differ. One subscription can be enough.
A person could have several subscriptions, several sets of SIM cards or a set for each avatar.

This design explores two active connections at once, a choice per person, automatic switching if a
connection is blocked, delivery without loss during a switch and a record of the connection each message used.

## What Home has today

One connection at a time: the built-in one, or one signed module that the owner approved and chose. A change needs a
restart. If the chosen module does not work, Home reaches nobody until the owner goes back. Nobody sees which connection a
message used, because there is only one.

## What this version builds

- **The switch.** `elastos config set several_connections true`, then restart Home. Off is the default.
- **A second connection beside the first**, opened and closed while Home runs. It is the built-in one or an approved
  module. To open one takes the passkey. To go back to one takes only the signed-in owner.
- **Who uses which.** One choice for everything, one for each app, one for each person. The person's is strongest, then the
  app's. An app is in the list from its first message on. Without a choice the first connection carries everything.
- **Falling back.** If the chosen one does not reach the person, the other one takes the message, and comes first for that
  person for two minutes. "Only this one" switches that off: then the message waits, and Chat sends it later.
- **No message lost or doubled in a change.** New messages take the connection that is left, those on their way end first.
  A message goes a second way only if nothing of it was sent, or if the receiver takes the same message once.
- **The record.** System, This Device, Connection, Advanced shows the last 200 messages with the connection each one used.
  It is in memory and gone after a restart. Each owner sees only their own. No app hears any of it.

The code: `connection_lines.rs` (the choice), `carrier_lines.rs` (the second connection), `gateway_home_connections.rs`
(System). `ui@0.2`, Bus v2 and `messaging@0.1` are untouched, and a module needs no change.

To see it: [examples/two-connections](../examples/two-connections/README.md).

## Limits

- The choice is for messages between two people, their read notices and the end of their contact. All else uses the first
  connection only: files, contact requests, Community, Public, published apps, shared models and the Browser.
- Two connections, not more. The first one still changes with a restart.
- It needs a program that can load modules: the macOS one, or a Linux one built for glibc. The others have only the
  built-in connection, so there is no second one to choose.
- Both Homes must have a connection open for it to carry their messages, the built-in one too. Home opens none by itself,
  also not the built-in one beside a module: a second one is one more way in, so it takes its owner's passkey. Until the
  other owner opens it too, what only it may carry waits, and System says what to do.
- An app's message that waits in the other Home's memory is lost if that Home restarts, as today.
- A second module that ends Home is left out at the next start: at once if the first is a module too, else after two starts.

## Open questions

1. May Home change over by itself, or should it ask the person first?
2. Is a choice for one person wanted at all, or do avatars with a SIM set each take its place?
3. Should the first use of an app ask, or stay silent with the default?
4. If a service that an app depends on chooses a different Carrier from the owner, whose choice takes priority?
5. Is the Carrier's NFT in the wallet the way to add a second one? Today it is a signed bundle and Inbox.
6. Should a Home that chose a module keep the built-in connection open too, so that others always reach it? Today that is
   its owner's own decision, with a passkey.
