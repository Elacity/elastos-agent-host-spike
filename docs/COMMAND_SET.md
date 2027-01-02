# One command set for everything between people

The command set is off by default. With `command_set = true`, Home makes
`elastos:commands@0.1` available. Its calls take a person and a capability as
text. In contrast, [`elastos:messaging@0.1`](BUS_V2.md#messages) takes a
person handle and a grant handle.

## The idea

An app should be able to send a message, receive a notification, make a voice or video call, send email,
stream media or request a file through familiar phone operations. A DID can identify the other person.
An address such as `elastos://messaging:1234-5678` gives the service and a number. The data owner chooses
the Carrier. ElastOS routes the call to that Carrier without requiring the app or its maker to select one.
WebSpaces hold files. Carriers handle data in transit.

The Elastos white paper, *The Elastos World Computer*, describes a small set of common commands.
Events arrive asynchronously. Services share one set of errors, with separate paths for control, media
and files. ElastOS requires the AppCapsule to present its capability on every call.

## What Home has today

`elastos:messaging@0.1`: `send` and `next-event`, for messages between two contacts, with seven errors. It freezes
with 3.0, as do `elastos:ui@0.2` and Bus v2. There is no email, call or stream for apps. An owner can install a
[connection module](CONNECTION_MODULE.md); it moves sealed packets and knows no services.

## What this builds

`elastos:commands@0.1`, a new package beside the frozen ones, which stay byte for byte as they are.

| Interface | Verbs |
| --- | --- |
| `messaging` | `send` |
| `email` | `send` `reply` |
| `voicecall` | `dial` `answer` `hangup` |
| `videocall` | `dial` `answer` `hangup` `share-screen` |
| `streaming` | `publish` `subscribe` `pause` `seek` `stop` |
| `events` | `next`: ringing, answered, busy, no-answer, ended, received, delivered, read |
| `media` | `send` `next`: frames of voice, picture, screen or data |

The errors are `unreachable`, `busy`, `rejected`, `no-capability` and `carrier-offline`, for every verb and every
module. Their text is Home's own. What a module says about a failure stays in Home.

**The switch:** `elastos config set command_set true`, then restart Home. Without it Home does not know the package:
it refuses an app that names it, as it refuses any unknown package.

The implementation makes these choices.

- The verbs are bare, without a prefix: the interface names the service.
- A capability is for one service and one person, `elastos://voicecall:<person>`; `elastos://voicecall:self` is the
  right to be reached. The person allows each one in Inbox. An app shows it with every call, also for each frame.
- `<person>` is a DID, as on the Bus today. With [Elastos Numbers](ELASTOS_NUMBERS.md) on, a number can stand there
  instead: `elastos://voicecall:1234-5678` when an app asks for the right, and `1234-5678` in `send`, `dial` and `subscribe`.
  The right itself is always for a person: Home looks the number up before it asks, Inbox says who it is, and the grant
  names that person. Home looks again with every command that names the number. If it leads to somebody else by then, the
  command is `rejected`, and the app asks again. If it does not lead to the device that a command would reach, both the question
  and the command are `unreachable`. Only a verified contact can be found by a number.
- `dial` answers when the other Home has the call. Everything after that is an event.
- A message ID means that the message is on its way. Only `delivered` says that it arrived.
- `read` means what it means in `messaging@0.1`: an app is finished with the message, not that the person saw it.
- `ended` says why, from the same list of errors. A call that was turned down ends with `rejected`.
- Media has its own interface, queue and connection. Frames can be lost, and their position shows it. Control never
  waits for media.
- `pause` holds a stream, and `seek` lets it go on at a position. Home keeps the last 128 frames for that, in memory.
- Home rings for 30 seconds, keeps one call at a time for a person, and holds 64 unread messages for each service.
- Home proves who calls, with the same verified contacts as for messages. A module needs no key and gets none.
- When a person removes a contact, their Home ends the calls and streams between the two at once. The other Home ends
  them when the way for frames breaks, or when it gets the word of the removal.
- When a person takes a right back, the calls and streams that the app has under it end at once. They also end with the
  sign-in. When only its time runs out, the next frame finds that, or the end of a command or a wait.
- The owner chooses a module for each service in `[command_set_modules]`. The app is not told which one.
- The design adds `answer`, `hangup`, `stop` and `media` where a service needs them to complete a call.

**The stand-in module** joins Homes on one computer through a private folder. It carries real bytes, but there is no
microphone, no camera, no real call service and no encryption of its own. It is for trying the commands out.

**See it:** `cargo run -p elastos-commands --example two_homes_talk` in `elastos/` needs nothing but Rust.
[examples/people-commands](../examples/people-commands/README.md) is an app that a person can use, and says how to show
it in two installed Homes.

## Open questions

1. A prefix for the set, or bare verbs as here?
2. Is a stream that somebody subscribed to a session, like a call? Here it is one.
3. May an app see whether a person can be reached? Here it cannot: it only gets `ringing` or `unreachable`.
4. Do services such as meetings (`/meeting/`), web access (`/www/`) or network storage belong to this set? Here they do not.
5. Should all devices of a person ring? Here one Home rings.
