# Troubleshooting

Known symptoms, their causes and the fix. Each section starts with the log line
or screen state a person sees first. Add a section when a problem took real
effort to diagnose.

## The clock of the computer that runs Home

### `The clock of the computer that runs Home seems to be wrong. Set its date and time to automatic.`

Chat shows this instead of **Live**, and System shows it under Community, when
the online signs of at least three other Homes are all more than 30 seconds
ahead of this Home's clock, or all more than 30 seconds behind it. No other Home
then agrees with this one, so its clock is the likely one. A sign 31 to 44
seconds behind is still valid and may only have come late. It counts once all
signs of that Home have been behind for more than 45 seconds, so the words then
come after about a minute.

1. On the computer that runs Home, set the date and time to automatic. Check
   the time zone too. A virtual machine takes its time from its host, and a
   second system on the same computer can store local time.
2. The words go within about 15 seconds, with the next online sign. Home needs
   no restart.

A wrong clock also explains these states, which name other reasons:

| Clock of this Home | What the person sees |
| --- | --- |
| More than 30 seconds off | Community shows no other members, posts of others are missing, or own posts stay unconfirmed |
| More than 1 minute behind, with Home open on another device | `This request is no longer valid. Check the clock of this device and of the computer that runs Home, then try again.` |
| More than 5 minutes behind | Marketplace offers no apps of other publishers |

After the clock was ahead and is right again, the person signs in once more. A
Home with a passphrase can also ask for it.

## Collaboration network and Carrier

Background: [collaboration network profile](COLLABORATION_NETWORK_PROFILE.md)
and [Carrier](CARRIER.md).

### `Carrier provider connect failed ticket_index=0 error=connect timed out`

A Home logs this when it cannot reach the Community bootstrap Runtime at the
address recorded in its network file. The release availability contract keeps
connected Homes exchanging Community messages and catch-up. A Home that starts
or restarts cannot join Community. Discovery and new contact requests stop.
New Direct messages show one tick and wait until Home can reach the friend's
Home again. Each Home keeps the messages it already received.

See [Community availability](COLLABORATION_NETWORK_PROFILE.md#availability)
for the node's role and the behavior while it is unreachable.

1. Read the bootstrap address from the network file. `profile_chain_base64`
   holds the signed profile; its `bootstrap_peers` carry a connect ticket that
   lists `"Ip":"<address>:<port>"`.
2. Compare it with the bootstrap Runtime's log line
   `carrier: isolated <did> (port <port>)` and with
   `lsof -nP -iUDP | grep elastos`.
3. Match them:
   - The port differs: run
     `elastos config set carrier_bind_addr 0.0.0.0:<port from the file>` on the
     bootstrap Runtime.
   - It listens on `127.0.0.1` while the file names a LAN or public address:
     bind `0.0.0.0:<port>` instead. `127.0.0.1` answers only on the same
     machine.
   - Two Runtimes on one machine compete for the default port `4433`: give the
     other Runtime its own `carrier_bind_addr`, and start the bootstrap
     Runtime first.
   - The machine's address itself changed: generate the next signed revision
     with `elastos collaboration-config generate-revision` from a fresh
     bootstrap receipt, and give every Home the new file (a release for the
     public network).
4. Restart the bootstrap Runtime, then the other Homes. The timeout lines stop
   once the Home connects.

Prevention: pin the bootstrap Runtime's `carrier_bind_addr` before exporting
its bootstrap receipt. See the tip in the
[collaboration network profile](COLLABORATION_NETWORK_PROFILE.md).

### `Could not start the configured listener for peer connections … Failed to bind requested Carrier address`

Another process holds that address, often a second Runtime on the same machine
pinned to the same port. Give each Runtime its own port with
`elastos config set carrier_bind_addr`. Settings live in each Home's own
`config.toml`, so set a second Home's port with that Home's `HOME` or
`XDG_DATA_HOME`.

### One Home shows Community Live but exchanges no Chat messages

Other Homes' Community messages never appear on this Home, and its own never
reach them, although Chat shows Community as **Live**. The Home is the network's
bootstrap: its Carrier node ID is the `node_id` in the head profile's
`bootstrap_peers`. Runtime keeps a bootstrap to Discovery only, so participants
refuse Chat to and from it (the refusal logs at debug: `Community bootstrap
endpoints carry discovery metadata only`). This happens when a test network
was created from a person's own Home. Progress on letting participants serve
as bootstrap: [#324](https://github.com/elastos/elastos-runtime/issues/324).

To confirm, compare the Home's `carrier: isolated <did> (port <port>)` log
line, whose did:key encodes the node ID, with the `node_id` in the network
file's last `profile_chain_base64` entry.

To make every person's Home a participant, give the network a separate
bootstrap Runtime without people, as the release does:

1. Install another Runtime with its own data root and Carrier port
   (`elastos config set carrier_bind_addr 0.0.0.0:<port>`), on the same
   network file, and start it.
2. Export its receipt with `elastos collaboration-config
   export-local-bootstrap-receipt`, then sign the next revision with the
   network's authority key (`generate-revision`) and `verify` it. See
   [operator provisioning](COLLABORATION_NETWORK_PROFILE.md#operator-provisioning).
3. Stop every Home. A release delivers the revision to installed Homes through
   update. Source-home setup only installs a network file where none exists,
   so on source Homes keep a copy of the current file and replace it,
   owner-only, with the new revision.
4. Start the new bootstrap Runtime first, then the other Homes. Each Home's
   accepted-head marker under `collaboration/config` then shows the new
   revision; a Home never returns to an earlier one.

### Community reconnects after a local link failure

Runtime uses one local health observation for repair and the Community status
in Chat, System and the command line. Failed bootstrap joins, an ended receive task and failed health
queries put Home in **Reconnecting to Community…**, even when Carrier remembers
a neighbour. Home retains its messages and draft, and resumes sending when
local health succeeds again.

The existing bootstrap check runs once a second. A sustained local failure
starts a topic rejoin after a minute. Continued failure starts gossip actor
replacement, with increasing rest between attempts. The rest reaches fifteen
minutes and repair continues for the life of the Home. Runtime releases the
old receive tasks, gossip actor and its owned address lookup at replacement.
Failure logs keep a bounded reason when it changes and once a minute while
that reason continues. A failed first join keeps Home running in Reconnecting.
If the local topic is absent, the paced repair restores it. Incoming and
outgoing failure logs use the same change and minute rule. While a check runs,
status says **Reconnecting to Community…**. A future-check countdown rounds up to
a whole second.

A later repair can restore a missing topic after an earlier attempt failed.
Topic health clears the pending state when the subscription exists again.
A bootstrap Runtime restores its own missing topic with paced joins and keeps
its actor, so existing Home links stay active.

The command line's known-peer count covers all Carrier topics. Community
status uses its own topic. A peer count is local evidence. A neighbour can remain remembered while a
node silently stops carrying messages and every local operation succeeds.
This condition remains outside automatic detection by these local checks.

Startup logs name each setup stage. A configured network and conversation
grant start collaboration independently of browser sign-in. The **no Profile
is ready yet** line names a separate condition: Home needs a stored active
passkey principal and protected Profile authority before it can register that
person's delivery context. Creating or restoring a Profile supplies that
state; Community join continues while the Profile count is zero. A network
without its conversation grant logs that it waits for its network authority.
An isolated Home starts no Community worker.

### `discovery relay outbox delivery failed … discovery advertisement is not active`

This debug line means a queued contact request or decision names a Discovery
advertisement that the relay no longer holds, for example after the bootstrap
Runtime restarted. The outbox keeps retrying on later passes and stops
resending a request once its advertisement expires. It does not make Discovery
unavailable.

## Speed and memory

Every Home is held to the four limits in `elastos/perf-budgets.json`: the first
opening of an app takes at most half a second, an app has at most 2 MiB, its
helper needs at most 24 MiB, and Home at rest needs at most 250 MiB.
`.github/workflows/performance.yml` measures them after every change and every
night, on a Mac, on ARM and on Intel.

### Measure a computer from this source

The speed gate installs what a release ships in a clean Home and starts it as a
person does, five rounds in a row:

```bash
V3_BUILD=shipped V3_START=home scripts/v3-installed-binary-acceptance.sh --perf
```

Before each round, the gate waits for the computer to become calm. It checks
the largest installed size of each app and the slowest cold opening across
all five rounds. For a cold opening it installs an app of its own, as a person
does, because Home prepares the apps that a release brings.
Each opening must finish within 500 ms. One slower opening
on a calm computer gives `FAIL`. If only busy rounds exceed 500 ms, the gate
reports `NO RESULT` for opening time. Measure again when the computer is calm.

`V3_HOME_SERVER=1` in front of it gives Home no more than a small home server has: two
processors at half their time and 2 GiB. It needs Linux and a systemd that runs
for the user and may choose processors for it. A stock Ubuntu does not allow
that last part; this does, after the next sign-in:

```bash
sudo mkdir -p /etc/systemd/system/user@.service.d
printf '[Service]\nDelegate=cpu cpuset memory pids\n' |
  sudo tee /etc/systemd/system/user@.service.d/cpuset.conf
sudo systemctl daemon-reload
```

### Measure a small ARM home server

One file holds everything that the measurement needs. On the home server, in
your home folder:

```bash
sh elastos-home-server-check.run
```

It needs Linux on a 64-bit ARM processor, Python 3.9 or later, 4 GB of free
space for that time, and a home folder that no other account may change. It
asks for no password, sends nothing, leaves a Home that is already there alone,
and takes everything away again except one file:
`elastos-home-server-result.json`. Send that file back. It holds numbers and
the kind of computer, but no name of a person, a computer or a folder. When
nothing could be measured, the file says why; send it back all the same.

If Home already runs there, stop it first and start it again afterwards. When
your connection to the home server breaks, the check goes on, and the file lies
in the folder when you come back. Ctrl-C ends it and takes everything away.

To make the file, on a Linux ARM64 machine that can build a release, from a
commit without local changes:

```bash
python3 scripts/home-server-check.py pack target/home-server
```

The nightly run of `.github/workflows/performance.yml` makes it too, under the
name `home-server-check`. Give `scripts/v3-acceptance/combine.py` each result
with `--perf`. Use `--home-server-model` for the exact board model that the operator
confirmed on the target machine. Set `--release` to the final publication
folder with `release.json` and `artifacts/`. The check compares the measured
Runtime with the published file for each platform. It uses `origin/main`
unless you select another release reference with `--main`.

## Starting Home

### `Port 8090 is in use, perhaps by another Home on this computer`

Another program listens at the address that this Home asks for. Most often it is
a Home that still runs. Stop that one, or start this one at another address with
`elastos gateway --addr localhost:8091`.

A Home that has stopped does not keep its port:

- **Linux, and a Mac from macOS 27 on:** the port is free as soon as Home has
  stopped, also when a program that Home started is still at its very start.
- **A Mac before macOS 27:** a program that is at its very start when Home stops
  keeps the port in use until it runs its own code, normally some milliseconds.
  A new Home asks for its port six times before it shows this message. If you
  see it although no other Home runs, start Home again.

## Speed and memory

Every Home is held to the four limits in `elastos/perf-budgets.json`: an app
opens within half a second, its helper and its package stay small, and Home
without open apps needs at most 250 MiB. Home measures itself while people use
it. System shows the readings under **This Device**, and `elastos speed` shows
them with their parts.

### `Home no longer holds one of its limits. elastos speed shows the parts`

Home weighs itself every ten minutes and writes this line once when a limit is
lost. Open an app or two, then run `elastos speed` on the same computer:

- **Slowest cold start** shows the longest time for an app that Home compiled
  during opening and the screen confirmed it displayed. A prepared app has
  its program ready before you open it.
- **Opening an app** shows the median for all displayed openings, including
  prepared apps. The lines below the table name the longest parts.
  `package` is the check of the app's files, `app-runtime` the check of Home's
  own program and helpers, `open` the start of the app itself. All of them read
  files, so a full or failing disk and a busy computer show here first.
- **Home without open apps**: Home reads this only while no app runs, and shows
  its last such reading while one does. An app can go on running after its window
  is closed. When the line says that an app is running, restart Home and ask again
  before you open one. When the limit is lost, restart Home. When it grows back
  within a day, keep the output of `elastos speed --json` for the report.
- **With version …** compares with the last version that Home remembers. A step
  up right after an update belongs in the report too.

`logs/speed.json` in Home's folder has one line a day for the last 90 days.

### Measure a computer before it is given to somebody

The speed gate installs what a release ships in a clean Home and holds it to the
same limits, five rounds in a row:

```bash
V3_BUILD=shipped V3_START=home scripts/v3-installed-binary-acceptance.sh --perf
```

`V3_HOME_SERVER=1` in front of it gives Home no more than a small home server has: two
processors at half their time and 2 GiB. It needs Linux and a systemd that runs
for the user and may choose processors for it. A stock Ubuntu does not allow that
last part; this does, after the next sign-in:

```bash
sudo mkdir -p /etc/systemd/system/user@.service.d
printf '[Service]\nDelegate=cpu cpuset memory pids\n' |
  sudo tee /etc/systemd/system/user@.service.d/cpuset.conf
sudo systemctl daemon-reload
```

`.github/workflows/performance.yml` runs all four machines every night.
