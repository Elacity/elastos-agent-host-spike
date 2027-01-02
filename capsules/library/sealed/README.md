# Library, the sealed app

A person's folders and files on the larger screen that Home draws
(`elastos:ui@0.3`, [`docs/UI_V03.md`](../../../docs/UI_V03.md)). It asks Home for
one right, `elastos://home/library`, to look and to change. The Library of Home's
own release has it from the start; any other app asks the person. Home's side is
`elastos/crates/elastos-server/src/api/gateway_library_service.rs`.

Home's own pages and other apps open it with a start value. All fields may be
left out: `uri` (a folder), `objectUri` (a file or folder in it), `action`
(`open`, `properties`, `download`, `empty-trash`), `find` (words for the search),
and for a shared file `cid`, `name` and `size`.

Photos, "Add" and "Share with one person" are as on the page. Photos are those of
all folders, the newest first; Home finds them, makes the small pictures and
draws the large one ([`docs/PHOTOS.md`](../../../docs/PHOTOS.md)). What is added
there goes to Pictures. "Go to a month" in More stands for the names of the
months between the photos. With whom a file is shared is asked in Home's own
sheet, which Library opens and learns nothing from.

What a person must not lose, and where it is held:

- A new file takes the place of an old one only when it is whole beside it. The
  old one goes to Trash after that, and then the new one gets its name (`Swap`).
- Home ends Library with its first window. An upload, a move and a new name get
  to their end before that, for up to 15 seconds (`App::finish`). A download
  needs the open page, so Library asks the person to keep it open.
- A file that meets a full disk waits with Home. "Save again" keeps it without
  choosing it a second time.
- Empty Trash names the state of Trash that the person saw. What comes later
  stays, and Home asks once more.
- What was cut leaves the clipboard one by one as it arrives. The rest waits for
  another folder.
- An answer that comes after something else was asked for, or another file was
  chosen, opens nothing (`Since`).
- A look that failed takes back nothing that was known and claims nothing: a file
  is "Private" or "has no app" only when Home said so.

Source setup and release packaging use this folder by default.

- The app, its screens and every answer of Home, without a browser:
  `cargo test` in this folder.
- In an installed Home, with what the page left there:
  `scripts/v3-acceptance/path-29-sealed-library.py`.
- `wit` leads to Home's own interface files, so there is no second copy.
