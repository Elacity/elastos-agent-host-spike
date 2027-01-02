# Search

Home has one search field. It finds files, settings, people and apps. It never
looks into chats: it opens Chat with the words, and only Chat looks there.

| What | Where it comes from | Who sees it |
| --- | --- | --- |
| Open windows, apps | the desktop's own memory | the person at the desktop |
| People | the contacts in the Home summary | the same |
| Settings | This Home and System, `capsules/home/browser/gui/shell-search.js` | the same |
| Files | the list below | the person whose files they are |
| Messages | Chat itself, `POST /api/apps/chat-room/find` | Chat, with its own launch token |

## The list of files

Every person has one list: the names of all files and folders, and the words of
their text files (up to 6 MiB as stored). Other files are found by name.

- It lies in the person's root, at
  `.AppData/LocalHost/.Runtime/Library/search-list.bin`. Home locks it with the
  same key as the files. A locked Home answers Search with `home_locked`.
- Files without a key have no list on the disk. Home looks through them each time.
- Only the object helper opens it, for one request. It keeps nothing of it in
  memory between two requests, and no words go into a log.
- `.AppData` (chats, the data of apps, Home's records), Trash, Spaces, links and
  names that begin with a dot are not in it.
- It holds up to 100,000 files and 11 MiB. When it is full, further text files
  are found by name.

**It follows the files by looking at them.** A look goes through all folders and
compares names, sizes and times. Then it reads new and changed text files for
200 ms. While texts still wait, Home goes on in the background, half of the time,
as long as the person is signed in. The next search after a change finds it,
whichever part of Home made it. A file that changed in the second in which it was
read is read once more. A damaged list is made again from the files. When five
looks in a row get nowhere, for example because the disk is full, Home rests until
somebody opens Search again; `waiting` is 0 then, so that no page waits.

Words match by their beginning in a text and anywhere in a name, without regard
to accents and capital letters. Where a script puts no space between words, any
part of two or more letters is found.

## Asking

| Route | For | Answer |
| --- | --- | --- |
| `POST /api/apps/home/search` `{text, max?, fresh?, wait?}` | the desktop | `hits`, `found`, and in `waiting` how many texts are still unread |
| `POST /api/apps/library/search`, the same body | Library, whose own field looks in all places | `objects` with the names of the service `library`, `total`, `unread` |

`fresh` looks at the folders at once. Without it Home does so at most every three
seconds. `wait` answers when the waiting texts are read, or after two seconds. The
words stand in the body, never in the address. The question names no person: it is
the one whose token asks. Apps from others and agents have no operation for this.

## Start links

**This Home** opens at **About**. Search also finds it as **Dieses Home** in German.
**Updates**, **Passkeys** and **Recovery Kit** open the same window at the selected
section. If the window is open, a search for its name brings it to the front.
A search for **System** opens the app or brings its own window to the front.

| App | Link | What happens |
| --- | --- | --- |
| Library | `uri`, `objectUri`, `action=open` | opens the file as a press on it does |
| Library | `find` | the words stand in its search field |
| Chat | `find` | Chat looks for the words in the person's chats |
| Assistant | `ask` | the words wait in the message box; the person sends them |
| System | `settings`, `focus`, `recovery` | opens the selected section in System or This Home |
