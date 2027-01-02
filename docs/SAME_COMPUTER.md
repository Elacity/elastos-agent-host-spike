# Two apps on one computer talk without leaving it

Two Homes on one computer call each other through a named pipe of the operating system. Nobody has to switch it on.
macOS and Linux; on Windows there is no pipe yet, and Homes there take the usual connection.

## The idea

DigitCapsules communicate through ElastOS. The owner chooses the Carrier for communication between computers.
Section 3.8 of the Elastos white paper, *The Elastos World Computer*, explains how the Carrier can detect
when both sandboxes run on one computer. With the user's permission, it can then use a named pipe that
the host operating system creates.

## Who talks to whom

- An app holds a person whom its owner chose, never a place: `send` of `elastos:messaging@0.1`. Home finds the device,
  checks the permission and the contact, and hands the call to its one connection.
- Two people in one Home, or two apps of one person: the connection sees that the other side is this same Home and calls
  its receiving half directly, with the same checks. Nothing leaves the program, so there is no place for a pipe.
- Two Homes on one computer, of one account or of two: the connection finds the pipe of the other Home, and the call goes
  through it. Neither Home needs an address of the other.
- Two Homes on two computers: there is no pipe with that name here, and the call takes the usual connection.

Every Home has a pipe while it runs. The process of Home that runs the apps has a key of its own, and a pipe too.

## The choices

| Question | Choice, and why |
|---|---|
| Who chooses the way? | The connection, below the app, the permissions and the records. No interface of an app changes. |
| What does the owner allow? | The contact and what each app may do, as for any other way. `elastos config set same_computer_pipe false` and a restart switch the pipe off for the whole Home. |
| What goes through the pipe? | The same sealed packets as on any other way, from an endpoint that has no socket and no relay. One receiving half answers both ways. |
| Who is at the other end? | Both ends know it from the handshake inside the packets, where each Home proves its key. Nobody says in the pipe who they are, and nothing that a program says there is believed. An answer goes back through the pipe that the call came by. |
| What is the pipe? | A Unix socket with a name in the file system. A FIFO does not say who writes, and on macOS it can mix two packets of more than 512 bytes. |
| How is it found? | Its name is a hash of the Home's public key. Whoever does not know the key cannot tell whose it is. |
| Where do Homes meet? | Each account has a folder `/tmp/elastos-pipes-<its number>`. Other accounts can come to a pipe there when they know its name, so Homes of two accounts find each other too. They can neither list the folder nor change it, and the system says at both ends which account the other one is. |
| Another program of this account takes the name? | It gets packets that it cannot open, and it does not learn who calls. The message fails as "unreachable" and is not sent another way. |
| Another account uses the name in its own folder? | Every pipe with the name is asked at the same time, and the one that proves the key is the Home. If none does within two seconds, the usual connection is taken: a name there says nothing, and nobody may keep two people apart with it. |
| The pipe is there, and nobody answers? | For the same account "unreachable". Home does not quietly send outside what can stay inside. |
| A Home crashed? | The other Home knows it at once and ends the call. The pipe refuses, which counts as no pipe. The next start replaces it. While somebody answers there, no second program of that Home takes it. |
| Another account fills the pipe with callers? | It can take the places for other accounts only. As many are kept for the Homes of the own account. |
| The pipe cannot be opened at the start? | For example because another account made the folder with our number first. Home runs with its usual connection, and its log says why. An owner never loses access for this. |

What goes through the pipe is every call that names the other Home: messages of apps and of Chat with their answers and
"read" notices, contact requests, a changed name or picture, and files, models and viewing passes of that Home. What
still goes the usual way: who is online, community topics, the shared browser, and updates. So "nothing leaves the
computer" is true of the calls, not of a whole Home.

An owner who chose a [connection module](CONNECTION_MODULE.md) has the pipe as well: the module brings packets to other
computers. With [two connections](SEVERAL_CONNECTIONS.md) the pipe belongs to the first one. A rule that sends the
messages for a person over the second one is followed, also when that person is on this computer.

A Home that has the pipe of the first version, which was off, and a Home of this version do not find each other's pipe.
They take the usual connection.

Measured on one Mac with the first version of the pipe: a short message takes a little less time than on the usual connection of the same computer, the
largest one about half, and many at once go about four times as fast. A person notices the first call to a Home whose
address is not known yet: some 20 milliseconds instead of three quarters of a second. How to see all this:
[examples/same-computer](../examples/same-computer/README.md).

## Open questions

1. **Authorization.** What should the owner authorize? Here the owner allows the contact and what an app
   may do, and has one switch for the whole Home, which is on. Asking again for each person would ask about a way and not
   about a right. Our recommendation: keep it so.
2. **Sealing.** Packets stay sealed inside the pipe, as everywhere, and that is also how each end proves who it is. An
   unsealed pipe would be quicker for large files, but then it needs a proof of its own. Our recommendation: keep it
   sealed.
3. **Two apps of one person.** An app writes to a person, not to an app. Home also takes a message to its own owner, and
   gives it to whichever of the owner's apps asks for news first. Should an app be able to name another app? That needs a
   new interface and a new kind of permission, not another pipe. Our recommendation: decide it with the interfaces that
   describe themselves.
4. **What the owner sees.** The records are the same for both ways, so they do not say which way a message took. Our
   recommendation: leave it out of Inbox and Chat, and show it in System only if owners ask.
