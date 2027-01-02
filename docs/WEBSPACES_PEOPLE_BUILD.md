# WebSpaces that people build

Anybody can make a WebSpace, sign it and offer it. Other people find it in Marketplace and let it in, as they do with
an app. It is on; `elastos config set webspaces_people_build false` turns it off, and then Home acts as if none of it
were there. A config file that Home cannot read counts as off.

## The idea

People and platforms can build WebSpaces and AppCapsules. Each is a DigitCapsule that describes itself.
The Elastos white paper, *The Elastos World Computer*, describes a WebSpace that group members create
to hold groups, channels or databases. Reading or writing in someone else's space requires an explicit
grant through a capability key.

A WebSpace interprets the text after `://`. In `telegram.com://SocialGroup/JohnDoe`, `SocialGroup` can
name a group with its own icon, administrators and rules. Apps should be able to read, write and execute
files as they would on a local drive. Only `localhost://`, `elastos://` and `https://` are reserved.
Friends can use capabilities to share files through a `did://` WebSpace.

The platform operator is a guest on the owner's Home. The guest works in an encrypted enclave.
Closing the enclave destroys the guest's data.

## What Home has today

- `localhost://WebSpaces/<name>/…`: mounted names that Library and apps read like folders. A built-in program answers
  the names of Home itself.
- A guest's encrypted space (`enclave`): the key is only in memory, the space is wiped at the end, and the next start
  wipes what a crash left. Guests who use apps have it. An operator does not.
- Signed parts: sealed programs that import nothing. Only an app can bring one.

## What we build

| Matter | Decision |
| --- | --- |
| What a WebSpace is | One signed file: a sealed program that imports nothing and carries its own description (title, places, rules, columns). |
| What it can hold | Folders, channels, small tables, and groups that hold those three. |
| What the operator's program does | It says yes or no to what a member wants to put in, and it reads those texts after `://` that are no plain name, such as `lent/Lenz`. It gets no file and no message, only names, sizes and counts. |
| What Home does itself | It checks the key, keeps the things, says who put them in, lists and reads. A program can refuse more than the key does, never less, and one that stops working keeps nobody from what is there. |
| The operator | A guest. The owner lets it in by name and signer. It gets one enclave, and that is destroyed when the owner ends the stay or Home stops. |
| Where that program runs | In a closed process of its own (`elastos-component-worker`), the same as an app's: no file, no connection, no key. Home sends it the signed bytes and then one question at a time, and never compiles or runs them itself. One that says nothing within 5 seconds, or says something else, is ended; that question is then a no, and the next one gets a new process. A computer without this process opens no guest. |
| How it comes to people | `elastos webspace built publish` makes a folder with `capsule.json` and `space.wasm`, signs it with the publisher key that sealed it, and offers it as an app is offered. Marketplace shows its maker, places and rules before anything is fetched. Installing it is the owner's yes, after they approved the publisher. A newer version waits for the owner, an older one is refused, and one that its maker withdrew is ended. A Home from before does not read such an offer. |
| Everybody | The operator can sign `"everybody": ["read"]` or `["read", "add"]` into the description. Then each person of this Home with a Profile may do that without a key. The owner reads it before the yes. The program is told "a guest" for them and never their name. |
| Members | A key signed by the operator for one person's public identity, with places, rights and an end. It is no secret: Home checks that the person asking is that person. The operator can take it back. |
| Nobody loses their things | Home saves each member's own copy in that person's Documents before anybody finds the thing in the WebSpace, and an empty folder as a small file `_folder.txt` in it. When a change cannot be saved, the thing from before stays in both. After a restart they return when that member opens the WebSpace. Whoever put a thing in can always take it out; the copy then goes to `_taken out` beside the others. |
| Apps that know nothing of it | It appears as `localhost://WebSpaces/<name>/…`. A message or a row is a file there, so the interfaces of 3.0 stay as they are, byte for byte. An app needs its own right from the person first, and then the person's key counts. |
| The kit | `elastos webspace built …`: `new`, `seal`, `publish`, `give-key`, `take-back`, `let-in`, `add-key`, `show`, `end`, `try`. |

The example is a readers' club with a shelf, a talk and a table of lent books: [club-webspace](../examples/club-webspace/README.md).

## What Home keeps and checks

- The person's own copy stays in permanent storage after the guest's space goes away.
- The program names the place. Home checks the key for that place again.

## Open questions

1. Members on other computers. This version serves the people of one Home. Should each member's Home hold its own copy
   of a club, or should one Home hold it for all?
2. Is a restart of Home "the end" of a guest's stay? Here it is.
3. Who may use a name such as `telegram.com://`? Here the owner decides which signer gets the name on their Home, and a
   second one with that name is refused until the first has gone.
4. May an operator learn who its members are? Here it does, because it signs their keys.
5. Icons, carts, wallets, and things in a WebSpace that run themselves are not in this version.
6. A member's own key comes as a file and is taken in with a command. There is no window for it yet.
