# A computer without a super user

A first version for review. It is off until somebody turns it on, and version
3.0 works the same without it.

## The idea

Each person needs a wallet and controls their own data. After setup the
administrator discards the root credentials. ElastOS should hold only the
rights of a regular user and keep no data or secrets of its own.

One design keeps a privileged system thread. The startup thread discards
the root password, then runs as ElastOS and exchanges messages with the
first user to create or remove accounts. The implementation here gives up
those privileges completely.

## What Home has today

| Point | Home 3.0 |
| --- | --- |
| The setup | The setup key is destroyed when the first owner exists. The owner stays an administrator, with rights over the other accounts of that Home. |
| Space and keys | Each account has its own folder and its own data key. One Home key wraps all these keys, and one passphrase opens it. |
| Wallet | The accounts are separate. One key protects the wallet store of the whole Home. |
| Rights of the computer | Home needs no system rights. If it is started with them, it keeps them. |
| A visitor | On an operator-run Home the files of a visit are encrypted and end with the visit. Host trust says who may run such a Home. It says nothing about a family. |

So one passphrase opens everybody's space, and one person is above the others.

## What an admin can never do

This holds today, in every Home with several accounts, without any switch. An admin decides about the Home: which apps and
services it has, how it is connected, when it is updated, and who has an account. An admin never acts as another person.

| An admin cannot … | What Home refuses |
| --- | --- |
| **read** for another person | open, list, look up, download, write, copy or send a file in their folders; see their file names, address or messages in Inbox, in Permissions or in Home's activity; answer an app's question about their files or their identity |
| **open** for another person | sign in as them, with any passkey but theirs; see or use an app that they have open; open an app in their name |
| **sign** for another person | see what waits for their signature, answer it, or ask for a new signature with their address; take the key of their address |
| **pay** for another person | prepare or send a payment from their address |
| **restore** for another person | save their Recovery Kit; bring another kit into their account; add a passkey to it |

`scripts/v3-acceptance/admin_limits.py` (path 8) tries each row on an installed Home, with an admin who is signed
in and uses a passkey of their own. The person does the same for themselves first, and that works. That is so on every
system, also where a site asks for a signature. Path 6 tries the
question of an app about a person's identity.

What an admin **can** do to another person, with none of it opening anything:

- end their account or their session, or take one of several passkeys away. Their files stay where they are, closed. With
  their Recovery Kit they come back to them, on this Home too;
- make them an admin or a guest;
- lock Home, set another passphrase for it, remove an app, or turn a service off, for everybody.

What this does not cover: one passphrase opens the keys of everybody in one Home, and whoever has the computer has its
disk. The household below answers the first. Nothing in software answers the second.

## What this first version adds

The switch is `elastos config set household true`. Then `elastos household start`
runs a **household**: several people on one computer, each with a whole Home of
their own. Home itself works as before. Our decisions, one line each:

- **One Home per person, not one Home with accounts.** Space, keys,
  wallet and passphrase are then separate without a new kind of lock.
- **The setup code makes invitations and nothing else.** It ends when the setup
  is finished, at the latest at the next start after somebody has moved in.
- **Each Home is built like every Home.** Its keys are in a process of their own, the process that talks to the browser
  has none, and with `ELASTOS_FIXED_HOST=1` in front of the start it is bound to the same list of system calls.
- **The passphrase is typed at the person's own place.** The part of the program
  that everybody shares never gets it.
- **A new Home waits for its person.** Only the browser in which they moved in,
  or typed their passphrase at their own place, can make its first passkey.
- **The start prepares empty places and then gives the system's rights up.** It
  checks that it cannot take them back. A person who comes later gets a prepared
  place, so nobody needs those rights again.
- **Each place has a system account of its own** when the start had those rights.
  Otherwise all places share one account, and each person reads and accepts what
  that means before they move in.
- **A forgotten passphrase** is written in a sealed note. Only a code on the
  person's own paper opens it.
- **The first person may ask for a new person.** They may also end a stay as a
  guest with 30 days' notice. Neither lets them open, change or erase a place.
- **Who leaves takes their space along** in one closed file. When the last one
  leaves, no name stays, and the next start is a new setup.

## What it cannot do

Whoever controls the computer itself can change the program before you type
your passphrase. Putting the system software in PC² host firmware could
make tampering harder. This version does not include that protection.

Without system accounts of their own, people are kept apart by their keys only.
What Home stores unencrypted
([table](../SECURITY.md#stored-keys-and-recovery)) is then readable for whoever
uses that account of the computer.

Each Home keeps the version it was made with. A household has no way yet to
update them.

Nobody can change their passphrase yet. It opens the person's Home and their
place, and the note behind their paper shows it. All of them would have to
change together, so Home keeps the one it has.

## Open questions

1. Should a privileged thread remain after setup, or should ElastOS run
   entirely with ordinary user rights as it does here?
2. May the first user create and remove accounts? Here nobody can destroy
   another person's space. Should the first user be able to, and after how long?
3. Is a hosted friend a resident with a lasting space, as here, or a guest
   whose data is destroyed at the end?
4. Who decides for the whole computer, for example about an update of the start
   or of everybody's Home: the first person, or everybody who lives there?
5. Who may help a person who has lost both the passphrase and the paper? Here
   nobody can.
