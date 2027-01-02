# When Home is silent

A Home runs on a person's own computer. That computer sleeps, restarts and is
switched off. This file says what a person sees then, and what a device keeps
for it, and what the computer does for a person who is away. It is the design
of `capsules/home/browser/home-link-status.js`, `away.html`, `away.js` and
`away-worker.js`, and of `computer_sleep.rs` and `gateway_home_sleep.rs` in
`elastos-server`.

## What a person sees

| When | What |
| --- | --- |
| Home does not answer while its page is open | At once "Reconnecting…" in the bar. After 12 seconds a card over the page. The page stays as it is, so nothing that was typed is lost. "Show what is open" sets the card aside. |
| Home said why it goes (`home-leaving`, below) | The card comes at once and says it: an update, a new start, or closed. |
| Home does not answer when its address is opened | The page that this device keeps, with the same card. It looks for Home every 4 seconds and opens it by itself. |
| Home falls silent while its page is still filling | The card, and the page opens again by itself. When Home does answer, the page has a fault of its own: then it says "Home didn't open", as before. |

The card names two sides, and blames one:

- **This phone** (tablet, computer): "Not connected" when the device itself has
  no connection. Then nobody could ask Home, and the card does not blame it.
  "Connected" is all that a device knows of itself. "Works fine" stands there
  only when it is proven: something in front of Home answered in its place, or
  the page stands on Home's own computer.
- **Your computer at home**: the time this device last heard from Home. Why it
  is silent, a device cannot know, so the card says "most often". On Home's own
  computer the card never speaks of sleep, because a page on the screen proves
  that the computer is awake.

An update has two minutes to bring Home back. After five the card stops saying
"right back" and sends the person to the computer.

## What a device keeps

- The nine parts of this page, in one cache (`elastos-away-1`) under
  `/home/kept/`. The picture is Home's stock picture, never the person's own.
- The time of Home's last answer (`elastos.home.last-seen`).

No file, no message, no name and no answer of Home's API. A device keeps them
only after somebody signed in on it. Both go with the browser's data for Home's
address. With a new version of Home the page is taken anew, because the address
of the worker names the version.

Safari throws both away when its owner did not open Home for seven days of using
Safari. Then a silent Home shows Safari's own page once more, until the next
sign-in. Home on the phone's Home Screen keeps them.

## What the worker may do

A worker that keeps a page's code can hold a person on an old Home. So this one
answers two things and nothing else:

1. Opening `/home/`, only when Home gave no answer within 6 seconds, or when a
   proxy answered 502 to 504, 520 to 524 or 530 for it. Home's answer always
   wins.
2. The parts of its own page under `/home/kept/`, where Home serves nothing.

Every other request goes past it. `capsules/home/browser/service-worker.js`
stays what it was: it clears what older builds left. Home's page removes every
worker but this one.

A browser allows a worker only at a safe address: `https`, or Home's own
computer. A phone needs `https` for its passkey anyway.

## Home's last word

Before Home closes its connections it says why, once, on the event stream of
every open page (`/api/apps/home/events/stream`), and ends the stream:

```text
event: home-leaving
data: {"schema":"elastos.home.leaving/v1","reason":"update"}
```

`update`: the update controller restarts this Home. `restart`: Home starts a
second time by itself after an update. `stop`: everything else, also when the
computer is switched off. A page keeps the word only in its memory. A computer
that falls asleep says nothing; then the card says "most often".

## Awake while somebody looks at it

A signed-in page that somebody looks at from another device asks Home every ten
seconds (`GET /api/auth/passkeys`). Each answer keeps the computer awake for two
more minutes: it does not fall asleep from idling under a person's fingers. A
page that is open at `localhost`, a hidden page, the event stream and anybody
who is not signed in hold nothing. A page that is open on this computer under
Home's public name counts as another device: Home cannot tell the two apart.

Home asks the system's own programs and takes no right for it: `caffeinate -i -s`
on macOS, `systemd-inhibit --what=idle` on Linux. Closing the lid, the menu's
Sleep and an empty battery work as always. The program reads a line from Home
and ends when that line is cut, also when Home ends badly. A system that does not
have the program, or whose program ends by itself, is asked once, and System no
longer says that the computer stays awake.

## Waking the computer

A sleeping computer hears nothing. macOS can leave its doors with a device at
home that stays on, such as an Apple TV or a HomePod. That device wakes the
computer when somebody knocks. The page's own looks are the knocking.

This is the owner's switch, off at the start: System, About, "Wake this computer
from another device" (`GET` and `POST /api/apps/system/sleep`, for the owner with
a passkey; `wake_when_asked` in `config.toml`). It is off because anybody who
calls at the address then wakes the computer, too. Switched on, Home tells the
devices at home which door is open here (`dns-sd -R`, under the computer's own
name, without a word of Home). A door is Home's own port when it listens for
other devices, and the port of each of Home's public names
(`gateway_allowed_hosts`) that this computer itself answers. Home looks for its
doors when it starts, when the switch moves, when System shows it, and with the
first look from another device, because the program in front of Home may start
after Home.

The switch works at once. It is shown only where it does something: macOS, with
its own setting "Wake for ..." on, and with such a door. Everywhere else System
says in one sentence what is so. When a program on this computer fetches the
calls from somewhere else, it sleeps with the computer, and no call can wake it.
Linux wakes only by a special signal, which a page cannot send.
