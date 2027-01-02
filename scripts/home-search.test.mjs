import assert from "node:assert/strict";
import test from "node:test";

import {
  SETTINGS, dayOf, fileDetail, fileFace, marked,
} from "../capsules/home/browser/gui/shell-search.js";
import { markedParts, whenText } from "../scripts/fixtures/former-pages/chat-room/browser/chat-find.js";
import { createLibraryFind, foundObject } from "../scripts/fixtures/former-pages/library/browser/src/find.js";
import { visibleObjectsForState } from "../scripts/fixtures/former-pages/library/browser/src/state.js";

test("the words are marked where they stand", () => {
  const shown = (parts) => parts.map((part) => (part.fits ? `[${part.text}]` : part.text)).join("");
  assert.equal(shown(marked("Rent contract", "rent")), "[Rent] contract");
  assert.equal(shown(marked("Straße nach Köln", "koln")), "Straße nach [Köln]");
  assert.equal(shown(marked("Straße nach Köln", "strasse")), "[Straße] nach Köln");
  assert.equal(shown(marked("Rent for March", "march rent")), "[Rent] for [March]");
  assert.equal(shown(marked("Boat", "rent")), "Boat");
  assert.equal(shown(markedParts("rent, and the Rent again", "rent")), "[rent], and the [Rent] again");
});

test("a file says what it is, where it lies and when it changed", () => {
  const now = new Date(2026, 11, 24, 11, 10);
  const at = (...date) => Math.floor(new Date(...date).getTime() / 1000);
  const file = (name, more) => ({ name, kind: "file", folder: "Documents", found_in: "name", modified_at: at(2026, 11, 22, 9), ...more });
  assert.equal(fileDetail(file("Rent contract 2027.pdf"), "rent", now), "PDF in Documents · Tuesday");
  assert.equal(fileFace(file("Rent contract 2027.pdf")).name, "Rent contract 2027");
  assert.equal(fileDetail(file("Letter.md", { found_in: "text", folder: "Home" }), " rent ", now),
    "Text in Home · “rent” is inside · Tuesday");
  const folder = (items) => fileDetail({ name: "Rent receipts", kind: "directory", folder: "Documents", items }, "rent", now);
  assert.deepEqual([0, 1, 11].map(folder), [
    "Folder in Documents · empty", "Folder in Documents · 1 item", "Folder in Documents · 11 items",
  ]);
  // What Home does not know keeps its whole name.
  assert.deepEqual(fileFace(file("notes.xyz")), { kind: "File", icon: "file", name: "notes.xyz" });
  assert.equal(fileFace(file(".pdf")).name, ".pdf");
  assert.equal(fileFace(file("Trip.tar.gz")).name, "Trip");
  assert.deepEqual([
    dayOf(at(2026, 11, 24, 0), now), dayOf(at(2026, 11, 23, 23), now), dayOf(at(2026, 11, 18, 1), now),
    dayOf(at(2026, 11, 17, 1), now), dayOf(at(2025, 2, 3), now), dayOf(0, now),
  ], ["Today", "Yesterday", "Friday", "17 December", "3 March 2025", ""]);
});

// The view finds them (capsules/home-desk/src/find.rs). These are the words it gets.
test("a setting has the words that a person has for it", () => {
  const having = (...words) => SETTINGS.filter((setting) => words.every((word) => `${setting.name} ${setting.words}`.toLowerCase().includes(word)));
  assert.ok(having("wallpaper").some(({ page }) => page === "personalization"));
  assert.ok(having("update").some(({ page, focus }) => page === "about" && focus === "update"));
  assert.ok(having("import", "kit").some(({ page, recovery }) => page === "security" && recovery === "import"));
  assert.ok(having("forgotten").some(({ name }) => name === "Recovery Kit"));
  assert.ok(having("passkeys").length > 0);
  // The pages of today, with the names that their start link knows.
  const pages = new Set(["account", "personalization", "shell", "security", "models", "sharing", "agents", "about"]);
  for (const setting of SETTINGS) {
    assert.ok(pages.has(setting.page), setting.name);
    assert.doesNotMatch(`${setting.name} ${setting.where}`, /internet|network|carrier|\bDID\b/i);
  }
});

test("a message says when it came", () => {
  const now = new Date(2026, 11, 24, 11, 10);
  const at = (...date) => Math.floor(new Date(...date).getTime() / 1000);
  assert.equal(whenText(at(2026, 11, 24, 9, 5), now, "en-GB"), "09:05");
  assert.equal(whenText(at(2026, 11, 3), now, "en-GB"), "3 Dec");
  assert.equal(whenText(at(2025, 11, 3), now, "en-GB"), "3 Dec 2025");
  assert.equal(whenText(0, now), "");
});

/* Library: a folder with two items, and a Home that answers when told to. */
function library() {
  const objects = ["Rent.txt", "Boat.txt"].map((name) => (
    { uri: `localhost://Users/me/Documents/${name}`, name, kind: "file", mime: "text/plain" }));
  const state = {
    query: "", objects, objectsByUri: new Map(objects.map((object) => [object.uri, object])), objectsVersion: 1,
    found: { query: "", objects: [] }, foundByUri: new Map(), foundVersion: 0, sort: "name", sortOrder: "asc",
  };
  const asked = [];
  let timer = null;
  const find = createLibraryFind({
    state,
    getHomeToken: () => "token",
    scheduleContentRender() {},
    setTimer: (run) => { timer = run; return 1; },
    clearTimer: () => { timer = null; },
    providerApi: async (op, { uri }) => {
      assert.equal(op, "stat");
      return { object: { uri, name: "Rent plan.txt", kind: "file", capabilities: ["open", "trash"], revision: "r1" } };
    },
    fetch: (url, init) => new Promise((resolve, reject) => {
      init.signal.addEventListener("abort", () => reject(Object.assign(new Error("stopped"), { name: "AbortError" })));
      asked.push({
        url, body: JSON.parse(init.body), token: init.headers["x-elastos-home-token"],
        answer: (value, ok = true) => resolve({ ok, status: ok ? 200 : 503, json: async () => value }),
      });
    }),
  });
  return { state, asked, find, typed: () => timer?.(), names: () => visibleObjectsForState(state).map((object) => object.name) };
}
const found = (name, more = {}) => ({
  id: `localhost://Users/me/Summer/${name}`, name, kind: "file", media_type: "text/plain", size: 3,
  modified_at: 5, in: { id: "localhost://Users/me/Summer", name: "Summer" }, found_in: "name", ...more,
});
const settled = () => new Promise((done) => setImmediate(done));

test("Library's search field looks in all places", async () => {
  const { state, asked, find, names, typed } = library();
  state.query = "rent";
  find.look();
  assert.deepEqual(names(), ["Rent.txt"], "the open folder answers at once");
  assert.equal(asked.length, 0, "letters that follow each other are one question");
  typed();
  assert.deepEqual([asked[0].url, asked[0].body.text, asked[0].token], ["/api/apps/library/search", "rent", "token"]);
  asked[0].answer({
    objects: [found("Rent plan.txt"), found("Letter.md", { found_in: "text" }), found("Rent.txt", { id: "localhost://Users/me/Documents/Rent.txt" }),
      found("Boat.txt", { id: "localhost://Users/me/Documents/Boat.txt", found_in: "text" })],
    total: 4, unread: 0,
  });
  await settled();
  assert.deepEqual(names(), ["Boat.txt", "Letter.md", "Rent plan.txt", "Rent.txt"], "and what lies here stands there once");
  assert.equal(state.found.looking, false);

  // What was found is a hint. Library asks for the whole item before it acts.
  const hint = state.foundByUri.get("localhost://Users/me/Summer/Rent plan.txt");
  assert.deepEqual(hint.capabilities, ["open"]);
  const whole = await find.whole(hint);
  assert.equal(whole.revision, "r1");
  assert.equal(state.foundByUri.get(hint.uri), whole);
  assert.equal(await find.whole(whole), whole);

  state.query = "";
  find.look();
  assert.deepEqual(names(), ["Boat.txt", "Rent.txt"]);
  assert.equal(state.foundByUri.size, 0);
});

test("what acts on found items gets them whole", async () => {
  const { state, asked, find, typed } = library();
  state.query = "rent";
  find.look();
  typed();
  asked[0].answer({ objects: [found("Rent plan.txt"), found("Rent old.txt")], total: 2, unread: 0 });
  await settled();
  const chosen = () => [...state.foundByUri.values(), state.objects[0]];
  assert.ok(chosen().slice(0, 2).every((item) => item.found && !item.revision), "a hint names no revision");
  const trash = find.wholeFirst(chosen, (folder) => [folder, ...chosen().map((item) => item.revision)]);
  assert.deepEqual(await trash("Trash"), ["Trash", "r1", "r1", undefined], "what lies in the open folder is whole already");
});

test("an answer for earlier words never shows under later ones", async () => {
  const { state, asked, find, names, typed } = library();
  state.query = "rent";
  find.look();
  typed();
  state.query = "summer";
  find.look();
  asked[0].answer({ objects: [found("Rent plan.txt")], total: 1, unread: 0 });
  await settled();
  assert.deepEqual(names(), []);
  assert.equal(state.found.looking, true, "Library does not say that nothing is there yet");
  typed();
  asked[1].answer({ objects: [found("Summer.txt")], total: 1, unread: 4 });
  await settled();
  assert.deepEqual(names(), ["Summer.txt"]);
  // Home still reads four texts, so Library asks once more and waits there.
  assert.equal(state.found.reading, true);
  assert.equal(asked[2].body.wait, true);
  asked[2].answer({ objects: [found("Summer.txt"), found("Letter.md", { found_in: "text" })], total: 2, unread: 0 });
  await settled();
  assert.deepEqual(names(), ["Letter.md", "Summer.txt"]);
  assert.equal(asked.length, 3);
});

test("what was found for the words before is no answer to the new ones", async () => {
  const { state, asked, find, names, typed } = library();
  state.query = "rent";
  find.look();
  typed();
  asked[0].answer({ objects: [found("Rent contract.pdf"), found("Letter.md", { found_in: "text" }),
    found("Boat.txt", { id: "localhost://Users/me/Documents/Boat.txt", found_in: "text" })], total: 3, unread: 0 });
  await settled();
  assert.deepEqual(names(), ["Boat.txt", "Letter.md", "Rent contract.pdf", "Rent.txt"]);
  state.query = "rent c";
  find.look();
  assert.deepEqual(names(), ["Rent contract.pdf"], "a name that fits the new words stays");
  state.query = "holiday";
  find.look();
  assert.deepEqual(names(), []);
  assert.equal(state.found.looking, true);
  // Without words Library shows the folder, and looks for nothing any more.
  state.query = "";
  find.look();
  assert.deepEqual([names(), state.found.looking], [["Boat.txt", "Rent.txt"], false]);
});

test("Library says so when Home could not look", async () => {
  const { state, asked, find, names, typed } = library();
  state.query = "train";
  find.look();
  typed();
  asked[0].answer({ status: "error" }, false);
  await settled();
  assert.deepEqual([names(), state.found.failed, state.found.looking], [[], true, false]);
});

test("a found item keeps only what Home said about it", () => {
  assert.deepEqual(foundObject({ ...found("a.txt"), kind: "folder", viewer: "documents" }), {
    uri: "localhost://Users/me/Summer/a.txt", name: "a.txt", kind: "directory", mime: "text/plain",
    size: 3, modified_at: 5, capabilities: ["open"], found: { in: "Summer", text: false },
  });
});
