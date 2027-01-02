import assert from "node:assert/strict";
import test from "node:test";

import {
  canShareWithPerson,
  childUri,
  dayWord,
  homeErrorText,
  isRuntimeCustodyProtectable,
  kindWord,
  libraryErrorText,
  markPublishedDocuments,
  nameEnding,
  pathCrumbs,
  protectedContentKindFor,
  protectionLabel,
  sharedWith,
  viewerForProtectedContent,
  viewerOptions,
} from "./model.js";
import { cacheFolderListing } from "./state.js";

function protectableObject(overrides = {}) {
  return {
    uri: "localhost://Users/test/Documents/report.pdf",
    kind: "file",
    name: "report.pdf",
    mime: "application/pdf",
    capabilities: ["publish", "protect"],
    ...overrides,
  };
}

test("Open With names Documents only for a text that Documents can read", () => {
  const viewers = [{ id: "documents", label: "Documents" }, { id: "other", label: "Other" }];
  const names = (size) => viewerOptions({ name: "notes.md", size, viewers }).map((viewer) => viewer.id);
  assert.deepEqual(names(16 * 1024), ["documents", "other"]);
  assert.deepEqual(names(16 * 1024 + 1), ["other"]);
});

test("Library marks the files that an earlier Documents published, until that ends", () => {
  const file = (name) => ({ uri: `localhost://Users/test/Documents/${name}`, name });
  const files = [file("notes.md"), file("plan.md")];
  const document = (name, cid) => ({ doc_did: `did:key:${name}`, working_copy_uri: file(name).uri, latest_published_cid: cid });
  const marks = () => files.map((object) => object.published_document || "");
  assert.equal(markPublishedDocuments(files, undefined), false);
  assert.equal(markPublishedDocuments(files, [document("notes.md", "bafy-old"), document("plan.md", null)]), true);
  assert.deepEqual(marks(), ["did:key:notes.md", ""]);
  assert.equal(markPublishedDocuments(files, [document("notes.md", "bafy-old")]), false);
  assert.equal(markPublishedDocuments(files, []), true);
  assert.deepEqual(marks(), ["", ""]);
});

test("Library says how a published document can be renamed, moved or deleted", () => {
  assert.equal(
    libraryErrorText({ code: "document_published", message: "refused" }),
    "This document is still published. In the Documents folder, choose Unpublish in its menu. Then you can rename, move or delete it.",
  );
});

test("Library classifies video and audio as the media kind and everything else as an object", () => {
  for (const mime of ["video/mp4", "video/quicktime", "video/x-matroska", "video/mp2t"]) {
    assert.equal(protectedContentKindFor(mime), "media", mime);
  }
  for (const mime of ["audio/mpeg", "audio/mp4", "audio/flac", "audio/ogg"]) {
    assert.equal(protectedContentKindFor(mime), "media", mime);
  }
  for (const mime of [
    "application/pdf",
    "image/png",
    "image/jpeg",
    "application/epub+zip",
    "application/vnd.comicbook+zip",
    "text/plain",
    "application/zip",
  ]) {
    assert.equal(protectedContentKindFor(mime), "object", mime);
  }
  assert.equal(protectedContentKindFor(""), "object");
  assert.equal(protectedContentKindFor(undefined), "object");
});

test("Library offers protection for every file type the object side accepts", () => {
  for (const mime of [
    "video/mp4",
    "audio/mpeg",
    "audio/mp4",
    "audio/flac",
    "audio/ogg",
    "audio/wav",
    "application/pdf",
    "image/png",
    "application/epub+zip",
    "application/vnd.comicbook+zip",
    "text/plain",
    "application/zip",
  ]) {
    assert.equal(
      isRuntimeCustodyProtectable(protectableObject({ mime })),
      true,
      mime,
    );
  }
});

test("Library withholds protection for a type the publish side refuses", () => {
  // Unknown extensions arrive as `application/octet-stream`, which publish
  // refuses before any mint, so the action must never be offered for them.
  assert.equal(
    isRuntimeCustodyProtectable(
      protectableObject({
        uri: "localhost://Users/test/Documents/notes.xyz",
        name: "notes.xyz",
        mime: "application/octet-stream",
      }),
    ),
    false,
  );
  assert.equal(
    isRuntimeCustodyProtectable(
      protectableObject({
        uri: "localhost://Users/test/Documents/notes",
        name: "notes",
        mime: "",
      }),
    ),
    false,
  );
});

test("Library keeps every non-type protection guard", () => {
  const cases = [
    [null, "missing object"],
    [
      protectableObject({
        uri: "localhost://Users/test/Documents/folder",
        kind: "directory",
        name: "folder",
        mime: "inode/directory",
      }),
      "directory",
    ],
    [
      protectableObject({ uri: "localhost://Users/test/.Trash/report.pdf" }),
      "trashed object",
    ],
    [
      protectableObject({ uri: "localhost://WebSpaces/Cloud/report.pdf" }),
      "web space object",
    ],
    [protectableObject({ published: true }), "already published"],
    [protectableObject({ metadata: { readonly: true } }), "read-only object"],
    [
      protectableObject({
        metadata: {
          protected_content: { schema: "elastos.library.protected-content-identity/v1" },
        },
      }),
      "already protected",
    ],
    [protectableObject({ capabilities: ["protect"] }), "no publish capability"],
    [protectableObject({ capabilities: ["publish"] }), "protection not released"],
    [protectableObject({ capabilities: undefined }), "missing capabilities"],
  ];
  for (const [object, label] of cases) {
    assert.equal(isRuntimeCustodyProtectable(object), false, label);
  }
});

test("Library sends protected media to the player and protected objects to the reader", () => {
  assert.equal(viewerForProtectedContent({ mime: "video/mp4" }), "elacity-player");
  assert.equal(viewerForProtectedContent({ mime: "audio/mpeg" }), "elacity-player");
  assert.equal(viewerForProtectedContent({ mime: "application/pdf" }), "elacity-reader");
  assert.equal(viewerForProtectedContent({ mime: "image/png" }), "elacity-reader");
  assert.equal(
    viewerForProtectedContent({ mime: "application/vnd.comicbook+zip" }),
    "elacity-reader",
  );
  assert.equal(viewerForProtectedContent({}), "elacity-reader");
});

test("Library routes a minted capsule on the asset mime, not the .ddrm item", () => {
  // A minted item is a `.ddrm` capsule: its own mime describes the capsule, so
  // routing on it alone would send every protected film to the reader.
  const capsule = (assetMime) => ({
    mime: "application/json",
    metadata: { protected_content: { asset_mime: assetMime } },
  });
  assert.equal(viewerForProtectedContent(capsule("video/mp4")), "elacity-player");
  assert.equal(viewerForProtectedContent(capsule("audio/mpeg")), "elacity-player");
  assert.equal(viewerForProtectedContent(capsule("application/pdf")), "elacity-reader");
  // Anything published before capsules existed carries no recorded mime and
  // must keep routing on the object's own.
  assert.equal(
    viewerForProtectedContent({ mime: "video/mp4", metadata: { protected_content: {} } }),
    "elacity-player",
  );
  assert.equal(
    viewerForProtectedContent({ mime: "video/mp4", metadata: { protected_content: { asset_mime: "  " } } }),
    "elacity-player",
  );
});

test("Library names each protection state in Properties", () => {
  assert.equal(protectionLabel({ blocked_reason: null }), "ok");
  assert.equal(
    protectionLabel({ blocked_reason: "protected_principal_root_object_damaged" }),
    "Damaged or not readable here",
  );
  assert.equal(
    protectionLabel({ blocked_reason: "protected_principal_root_object_not_encrypted" }),
    "Not encrypted",
  );
});

test("Library place paths use the longest root and decoded names", () => {
  const roots = [
    { label: "Home", uri: "localhost://Users/test" },
    { label: "Documents", uri: "localhost://Users/test/Documents" },
  ];
  assert.deepEqual(pathCrumbs(roots, "localhost://Users/test/Documents/Probe%20Folder/50%25"), [
    { label: "Documents", uri: "localhost://Users/test/Documents" },
    { label: "Probe Folder", uri: "localhost://Users/test/Documents/Probe%20Folder" },
    { label: "50%", uri: "localhost://Users/test/Documents/Probe%20Folder/50%25" },
  ]);
  assert.deepEqual(pathCrumbs(roots, "localhost://Users/test"), [{ label: "Home", uri: "localhost://Users/test" }]);
  assert.deepEqual(pathCrumbs(roots, "localhost://Users/test/Bad%"), [
    { label: "Home", uri: "localhost://Users/test" },
    { label: "Bad%", uri: "localhost://Users/test/Bad%" },
  ]);
  assert.deepEqual(pathCrumbs(roots, "localhost://Users/other/Documents"), []);
  assert.deepEqual(pathCrumbs(roots, "localhost://Users/testing"), []);
});

test("A file goes to Home with the name the person sees", () => {
  const folder = "localhost://Users/test/Documents";
  for (const name of ["Rechnung März.pdf", "Invoice, March.pdf", "100%.txt", "Счёт за квартиру.pdf"]) {
    assert.equal(childUri(`${folder}/`, name), `${folder}/${name}`);
  }
  for (const name of ["a/b.txt", "a\\b.txt"]) {
    assert.throws(() => childUri(folder, name), /A name cannot contain \/ or \\\./);
  }
});

test("Only a technical text from Home becomes a general sentence", () => {
  const said = (message, extra) => homeErrorText({ message, ...extra });
  const named = "Home cannot open Documents/object 404.pdf, so nothing in this folder was moved to Trash.";
  assert.equal(said(named), named);
  assert.equal(said("A name cannot contain / or \\."), "A name cannot contain / or \\.");
  assert.equal(said("ignored", { code: "empty_file" }), "Empty files can't be shared.");
  assert.equal(homeErrorText(null), "Library action failed.");
  for (const technical of [
    "Library request failed: 503",
    "Failed to fetch",
    "Runtime object provider failed.",
    "Home cannot open a.pdf, so nothing in this folder was moved to Trash: provider failed",
  ]) {
    assert.equal(said(technical), "Library action could not be completed.", technical);
  }
});

test("Whoever came too late reads why, whatever the file is called", () => {
  assert.equal(homeErrorText({ message: "library destination already exists", code: "name_taken" }),
    "Something with this name is already there. Choose another name, or try again.");
  assert.equal(homeErrorText({ message: "library object revision precondition failed", code: "stale_revision" }),
    "This file changed. Refresh Library and try again.");
  for (const name of ["photo.jpg", "runtime objects.json", 'a "schema", so.txt']) {
    const said = `A file or folder named "${name}" is already in "Provider", so the rest of this folder was not moved. Rename one of them, then move it again.`;
    assert.equal(homeErrorText({ message: said }), said);
    const stopped = `Extraction stopped: A file or folder named "${name}" is already in "Provider", so it was not saved. Files extracted before this stay in Documents/runtime.`;
    assert.equal(homeErrorText({ message: stopped }), stopped);
  }
  assert.equal(homeErrorText({ message: "Extraction stopped: provider failed. Files extracted before this stay in Documents." }),
    "Library action could not be completed.");
});

test("The ending of a name is its type, not any part after a dot", () => {
  for (const [name, ending] of [
    ["photo.jpg", ".jpg"], ["song.MP3", ".MP3"], ["backup.tar.gz", ".tar.gz"], ["a.b.pdf", ".pdf"],
    ["Beach", ""], [".env", ""], ["St. Moritz", ""], ["Rechnung 1.12", ""], ["2026.12.24", ""], ["", ""],
  ]) {
    assert.equal(nameEnding(name), ending, name);
  }
});

test("A file says what it is in a word a person uses", () => {
  const word = (name, mime, kind = "file") => kindWord({ name, mime, kind });
  assert.deepEqual([
    word("Rent contract.pdf", "application/pdf"), word("sea.JPG", ""), word("IMG_1.heic", "image/heic"),
    word("beach.mov", "video/quicktime"), word("song.mp3", "audio/mpeg"), word("list.txt", "text/plain"),
    word("notes.md", "text/markdown"), word("budget.csv", "text/csv"), word("a.zip", "application/zip"), word("tool.bin", ""),
    word("budget.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    word("letter.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    word("Holidays", "inode/directory", "directory"), word("elsewhere", "", "link"),
  ], ["PDF", "Photo", "Photo", "Video", "Music", "Text", "Text", "Table", "Packed files", "File", "Table", "Document", "Folder", "Link"]);
});

test("A day is said as a person says it, over midnight and the turn of a year", () => {
  const now = new Date(2027, 0, 3, 0, 5);
  const day = (...parts) => dayWord(new Date(...parts).getTime() / 1000, now);
  assert.equal(day(2027, 0, 3, 0, 1), "Today");
  assert.equal(day(2027, 0, 2, 23, 59), "Yesterday");
  assert.equal(day(2026, 11, 29, 12), "Tuesday");
  assert.equal(day(2026, 11, 27, 12), "27 December 2026");
  assert.equal(day(2027, 0, 9, 12), "9 January");
  assert.equal(dayWord(0, now), "-");
  assert.equal(dayWord(new Date(2027, 5, 1).getTime() / 1000, new Date(2027, 9, 31)), "1 June");
});

test("A file of one's own can go to one person, also when all contacts have it", () => {
  assert.equal(canShareWithPerson(protectableObject()), true);
  assert.equal(canShareWithPerson(protectableObject({ published: true })), true);
  // Whoever has it can lose it, whatever became of the file.
  assert.equal(canShareWithPerson(protectableObject({ capabilities: [], shared_with: ["Jonas"] })), true);
  for (const change of [
    { kind: "directory" }, { kind: "link" }, { capabilities: ["open"] }, { blocked_reason: "home_locked" },
    { uri: "localhost://Users/test/.Trash/report.pdf" }, { metadata: { protected_content: { schema: "x" } } },
  ]) assert.equal(canShareWithPerson(protectableObject(change)), false, JSON.stringify(change));
  assert.equal(canShareWithPerson(null), false);
});

test("Library shows who can open a file, and no name turns its words", () => {
  assert.deepEqual(sharedWith(protectableObject()), []);
  assert.deepEqual(sharedWith(protectableObject({ shared_with: ["Jonas\u202e", "", "Aino"] })), ["Jonas\ufffd", "Aino"]);
});

test("A folder that Library kept is drawn again when other people can open a file", () => {
  const state = { folderCache: new Map() };
  const kept = (change) => cacheFolderListing(state, {}, "localhost://Users/test/Documents", [protectableObject(change)]).signature;
  const nobody = kept();
  assert.equal(kept(), nobody);
  assert.notEqual(kept({ shared_with: ["Jonas"] }), nobody);
  assert.notEqual(kept({ shared_with: ["Aino"] }), kept({ shared_with: ["Jonas"] }));
});
