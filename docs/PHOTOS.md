# Photos

"Photos" in Library shows every photo of a person by month, with a small picture
of each. One photo opens large, with the next and the one before beside it.
Folders show the same small pictures.

## The small pictures

- **Home makes them**, on this computer. Nothing is sent anywhere.
- **They are locked like the photo.** They lie in the person's own root
  (`.AppData/LocalHost/.Runtime/Library/Photos`), written by the same call that
  writes the person's files, so the same key locks them. The list of photos with
  their names, days and sizes lies there too, locked the same way.
- **When the photo goes, its picture goes**, and before the file does: a stop in
  between leaves a photo without a picture, never a picture without its photo.
  In Trash the photo is still there, and so is its picture. Two copies of one
  photo share one picture, which stays until the last copy goes.
- **When Home locks**, the list and all pictures leave Home's memory, and an open
  Library drops every photo it shows: in Photos, large, in a folder and in a
  preview, also while nobody looks at the page. It hears of the lock from its next answer, and at the
  latest when its stream of news begins again, about two seconds later. An answer
  that was on its way at that moment is not taken in any more.
- **A root without a key gets nothing on the disk.** Its pictures last until Home
  stops.
- Everything here can be made again. What cannot be read is dropped and made
  again from the photos.

64 pictures share a file, so 20,000 photos are about 310 files. Home makes the
pictures while a person has Photos open or has opened it since Home started:
first those on the screen, then the newest.

## The photo reader

A photo is a file from somebody else, and Home holds the keys. So Home never
unpacks one. It gives the bytes to the photo reader
(`elastos-server/src/photo_reader.rs`), a process of its own that gets no key, no
name of a file or person and no environment. Before it takes the first byte the
operating system shuts it in: it opens no file, starts no program and reaches
nobody. Where that does not work, Home makes no pictures and says so. A photo that
ends the reader or takes longer than 30 seconds counts as damaged, and the next
one gets a new reader.

JPEG, PNG, GIF and WebP are read by Home's own code, the crate `elastos-photo`,
which has no unsafe code. An iPhone's HEIC needs macOS: there the reader asks
macOS for the picture. On Linux Home says that it cannot draw a HEIC, keeps the
file as it is, and asks a phone for JPEG when a person adds photos.

## Day, turn, damage

- The day comes from the camera's note in the file. Without one it comes from the
  file's name (`IMG-20240812-WA0001.jpg`), else from the time of the file. Only
  the camera's note shows an hour.
- A photo stands the way the camera was held. "Turn right" changes only the note
  that says so: four turns give the very same file. Photos without room for the
  note (PNG, GIF, WebP, some JPEG) have no such button.
- A file that was cut off shows the part that came and says so. One that cannot
  be drawn shows its name, and can still be opened, downloaded and moved.
- Pictures under 96 points on a side, such as icons, do not stand in Photos.
- Photos over 64 MiB get no small picture, nor do JPEG and PNG with more than 400
  million points and other kinds with more than 64 million. A PNG that was saved in
  steps counts as another kind, and one with more than 200,000 points on a side gets
  none.

## What an app asks

`api/gateway_photos.rs` answers the page of today. An app that Home draws asks
the first two and the last of these by the service `library` ([UI_V03.md](UI_V03.md)), and the
larger Library does. All
questions are about the photos of the person who is signed in; a visitor has
none here. No answer may be kept by a browser.

| operation | needs | answer |
|---|---|---|
| `photo-months` `{at?, made?}` | read | `{at, made, total, waiting, looked, can_draw, heic, months: [["2026-12", 10]]}`; with `at` and `made` it waits up to 25 seconds for news |
| `photos` `{at?, from, max}` | read | `{at, from, total, photos: [{id, name, mark, at, sure, shown, media_type, width, height, size, can_turn}]}`, newest first, 500 at most |
| `photo-place` `{id}` | read | `{at, place}`: where a photo stands |
| `turn-photo` `{id, quarters}` | change | `{photo}` |

`at` names the order. An answer for another order is refused with `conflict`, and
the news bring the new one. `id` is the file's address in Library, so Library's
own operations move, trash and share a photo. `shown` is `waiting`, `whole`,
`part`, `damaged`, `other-kind` or `too-large`. A picture has the name
`photo:<id>` or `photo-large:<id>`.
