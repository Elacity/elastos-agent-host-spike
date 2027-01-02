import assert from "node:assert/strict";
import test from "node:test";

import { itemsAfter } from "./folder-changes.js";

const FOLDER = "localhost://Users/a/Pictures";
const file = (name, revision = `rev:${name}`, folder = FOLDER) => ({
  schema: "elastos.library.object/v1", uri: `${folder}/${name}`, name, kind: "file", revision,
});
const names = (items) => items.map((item) => item.name).sort();
const before = [file("a.jpg"), file("b.jpg"), file("c.jpg")];
const after = (...events) => itemsAfter(before, FOLDER, events);

test("a change is shown from what Home says about it", () => {
  const renamed = { op: "rename", uri: `${FOLDER}/d.jpg`, details: { old_uri: `${FOLDER}/a.jpg`, object: file("d.jpg") } };
  assert.deepEqual(names(after(renamed)), ["b.jpg", "c.jpg", "d.jpg"]);
  const written = { op: "write", uri: `${FOLDER}/b.jpg`, details: { object: file("b.jpg", "rev:2") } };
  assert.equal(after(written).find((item) => item.name === "b.jpg").revision, "rev:2");
  const published = { op: "publish", uri: `${FOLDER}/b.jpg`, details: { cid: "x", object: { ...file("b.jpg"), published: true } } };
  assert.equal(after(published).find((item) => item.name === "b.jpg").published, true);
  const made = { op: "mkdir", uri: `${FOLDER}/New`, details: { object: { ...file("New"), kind: "directory" } } };
  assert.deepEqual(names(after(made)), ["New", "a.jpg", "b.jpg", "c.jpg"]);
  const away = { op: "move", uri: "localhost://Users/a/Desktop/a.jpg",
    details: { old_uri: `${FOLDER}/a.jpg`, object: file("a.jpg", "rev:a", "localhost://Users/a/Desktop") } };
  assert.deepEqual(names(after(away)), ["b.jpg", "c.jpg"]);
  const thrown = { op: "trash", uri: "localhost://Users/a/.Trash/c.jpg",
    details: { original_uri: `${FOLDER}/c.jpg`, object: file("c.jpg", "rev:c", "localhost://Users/a/.Trash") } };
  assert.deepEqual(names(after(thrown)), ["a.jpg", "b.jpg"]);
  const back = { op: "restore", uri: `${FOLDER}/e.jpg`,
    details: { trash_uri: "localhost://Users/a/.Trash/e.jpg", original_uri: `${FOLDER}/e.jpg`, object: file("e.jpg") } };
  assert.deepEqual(names(after(back)), ["a.jpg", "b.jpg", "c.jpg", "e.jpg"]);
  const deleted = { op: "delete_permanently", uri: `${FOLDER}/a.jpg`, details: {} };
  assert.deepEqual(names(after(deleted)), ["b.jpg", "c.jpg"]);
});

test("several changes of one file count in their order", () => {
  const first = { op: "rename", uri: `${FOLDER}/x.jpg`, details: { old_uri: `${FOLDER}/a.jpg`, object: file("x.jpg") } };
  const second = { op: "rename", uri: `${FOLDER}/y.jpg`, details: { old_uri: `${FOLDER}/x.jpg`, object: file("y.jpg") } };
  assert.deepEqual(names(after(first, second)), ["b.jpg", "c.jpg", "y.jpg"]);
});

test("a change that is shown already, or is of another folder, changes nothing", () => {
  const known = { op: "write", uri: `${FOLDER}/b.jpg`, details: { object: file("b.jpg") } };
  assert.equal(after(known), before);
  const elsewhere = { op: "write", uri: "localhost://Users/a/Desktop/b.jpg",
    details: { object: file("b.jpg", "rev:b", "localhost://Users/a/Desktop") } };
  assert.equal(after(elsewhere), before);
});

test("what cannot be told from the change asks for a new listing", () => {
  const unknown = [
    // A folder in the list has another revision after a change inside it.
    { op: "write", uri: `${FOLDER}/Trip/a.jpg`, details: { object: file("a.jpg", "rev:1", `${FOLDER}/Trip`) } },
    { op: "delete_permanently", uri: `${FOLDER}/Trip/a.jpg`, details: {} },
    { op: "rename", uri: FOLDER, details: { old_uri: "localhost://Users/a/Photos", object: { ...file(""), uri: FOLDER } } },
    { op: "share", uri: `${FOLDER}/a.jpg`, details: { cid: "x" } },
    { op: "extract_archive", uri: `${FOLDER}/a`, details: { object: file("a") } },
    { op: "empty_trash", uri: "localhost://Users/a/.Trash", details: {} },
    { op: "write", uri: `${FOLDER}/a.jpg`, details: {} },
    { op: "write", uri: `${FOLDER}/a.jpg`, details: { object: { uri: `${FOLDER}/a.jpg` } } },
  ];
  for (const event of unknown) assert.equal(after(event), null, event.op);
  // A file was protected here. Home tells of it with the new item, which is in this folder or in another one.
  for (const folder of [FOLDER, "localhost://Users/a/Documents"]) {
    const capsule = file("a.ddrm", "rev:a", folder);
    assert.equal(after({ op: "publish", uri: `${FOLDER}/a.jpg`, details: { capsule_uri: capsule.uri, object: capsule } }), null, folder);
  }
  const written = { op: "write", uri: `${FOLDER}/b.jpg`, details: { object: file("b.jpg", "rev:2") } };
  assert.equal(after(...Array.from({ length: 65 }, () => written)), null, "some may have been left out");
});
