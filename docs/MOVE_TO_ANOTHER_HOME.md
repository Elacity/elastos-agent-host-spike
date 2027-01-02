# Moving to another Home

A first version for review, switched off by default. A person takes everything they have on one Home to another Home:
files, app data, contacts, conversations, Wallet addresses and history. [An example](../examples/move-home/README.md)
starts three Homes on one computer and shows it.

## The idea

Section 3.6 of the Elastos white paper, *The Elastos World Computer*, describes a shared PC² at home or
at a provider that rents virtual computers. People can entrust their data to a provider and change providers
at any time.

A person's Profile links their wallet and devices. The person keeps their identity when they replace a
device or change keys. A number follows the person. An address tied to a place stays there. The home
directory holds files, wallets and data for roaming and spooling.

This design calls for a complete, encrypted transfer that can resume after a break. It must verify the
result, leave nothing behind and keep contacts in touch.

## What Home has today

- The Recovery Kit carries the person's data key, Wallet keys, Profile and contacts to another Home. A passkey of that
  Home then opens the account. The Profile gets its next signed version there, and Home tells it to every contact.
- The Kit carries no files, app data, conversations or documents. The person copies those by hand.
- Removing an account ends its sign-in. Its files stay on the computer.

## What this adds

The switch is `elastos config set person_move true` on both Homes. Without it nothing here answers or shows. System then
has a part Move under Accounts, and each step is there.

| Step | Where | What happens |
|---|---|---|
| 1. Get ready | old Home, passkey | Home lists every file with its fingerprint, says what stays, and shows a move code. |
| 2. Bring my things | new Home | The person signs in there and pastes the code. The new Home fetches piece by piece. A break costs one piece. The person goes on using the old Home. |
| 3. Finish | old Home, passkey | The old Home saves nothing more for this person and takes no more messages. It hands over what changed, and the keys. |
| 4. Open | new Home | Every file is compared with its fingerprint and put into place. The person is there. Contacts learn the new Home. When the account that the passkey opened so far holds something, Home asks for its Recovery Kit first. |
| 5. Clear | old Home, passkey | Possible only with the signed receipt of the new Home. Files that are other ones here than there are named first. Home then looks for everything that still names the person and says what is left. |

Decisions, one line each:

- Two Homes talk directly, through the connection that the owner chose. No third place holds the data.
- The code holds the only key of the pieces. The first Home that proves it has the code is the only one served.
- The new Home asks and the old Home answers, so the old Home never writes on another computer.
- The old Home seals each piece when it is asked for, so a move needs no second copy on a full disk there.
- The keys leave only in step 3. Before that, a lost code opens no file that has the person's own encryption. Titles of
  documents and the disk of the Browser have only the seal of the move.
- What Wallet noted about payments goes with the keys. It stays sealed in the person's own folder, under
  `.AppData/ElastOS/History`, with what the old Home's signed record said about them. No page shows it yet.
- Until step 5 the old Home keeps everything, and "Stay here" brings the person back. After step 4 they come back with a
  move the other way: the old Home takes a move code beside "Clear this Home".
- Clearing is a separate act at the old Home. No message from the new Home begins it. After a stop in its last part the
  next question of the new Home ends it, because nobody can sign in for the person there any more.
- Files that have the person's own encryption travel as they are, sealed once more.
- Apps are not installed on the new Home. The list in step 1 names each one. An app is installed for a whole Home, so
  the owner of the new Home installs it again there. What the person saved in it is then in its place. Home shows what
  each app was allowed, and asks the owner again.
- `elastos-person-parcel` holds the format. It has no part in deciding who may do what.

What does not travel: agents, a Browser that is open, published copies, sign-in by wallet, the publisher key, messages
that have not arrived yet, and model answers in the Home's own records. The list in step 1 names each one with its
reason. Home does not clear an account that still has agents. Contacts find the person again when both Homes are in the
same Community. A Home that its operator runs for visitors saves nothing for guests, so nobody can bring things there.

What no software can promise: whoever runs the old Home could read there what the person could, and may have a copy.
A person who no longer trusts them should make new Wallet addresses. See [Security](../SECURITY.md#stored-keys-and-recovery).

## Open questions

- Should a person be able to leave a Home whose owner does not answer any more? This version needs the old Home once.
  A second Home that always has a copy would remove that need.
- Is a move an act of the person alone, or does the new Home's owner agree first? Here the owner lets the person in as
  a guest, and the rest is up to the person.
- Which record says where a person lives now: the signed Profile that contacts receive, as here, or the chain that also
  holds the Elastos Number?
- Do apps move as goods that the person owns, with their proof of purchase? Here Home only notes which apps were used.
- What does the old Home owe the person after they left, and for how long: a sign at the door, or nothing?
