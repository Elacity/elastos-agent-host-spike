import assert from "node:assert/strict";
import test from "node:test";

import { createLibraryDialog } from "./dialog.js";

function createHarness() {
  const listeners = new Map();
  const dialog = {
    innerHTML: "",
    dataset: {},
    classList: { add() {}, remove() {} },
    addEventListener: (type, listener) => listeners.set(type, listener),
  };
  const library = createLibraryDialog({
    allVisible: (uris) => uris.every(() => false),
    dialog,
    hideMenu() {},
    onBeforeClose() {},
    roots: () => [],
  });
  library.bindDialogEvents();
  const press = (selector) => listeners.get("click")({ target: { closest: (asked) => asked === `[${selector}]` } });
  return { dialog, library, press };
}

const stored = (name, extra = {}) => ({ name, uri: `localhost://Users/test/Documents/${name}`, kind: "file", capabilities: ["trash"], ...extra });

test("The question about a name that is there has three answers", async () => {
  for (const [selector, answer] of [
    ["data-dialog-other", "replace"],
    ["data-dialog-confirm", "both"],
    ["data-dialog-close", ""],
  ]) {
    const { dialog, library, press } = createHarness();
    const asked = library.askSameName([stored("scan.pdf")]);
    assert.match(dialog.innerHTML, /&quot;<bdi dir="auto"[^>]*>scan\.pdf<\/bdi>&quot; is already there/);
    assert.match(dialog.innerHTML, /Replace moves the old file to Trash\. Keep both gives the new file another name\./);
    assert.match(dialog.innerHTML, new RegExp(`<button[^>]*${selector}`));
    press(selector);
    assert.equal(await asked, answer);
  }
});

test("Several names are asked about once, and Replace is offered only where Trash takes them all", () => {
  const names = ["a.txt", "b.txt"];
  const { dialog, library } = createHarness();
  void library.askSameName(names.map((name) => stored(name)));
  assert.match(dialog.innerHTML, /2 of these names are already there/);
  assert.match(dialog.innerHTML, />a\.txt<\/bdi>, <bdi[^>]*>b\.txt<\/bdi>/);
  assert.match(dialog.innerHTML, /data-dialog-other/);
  for (const other of [stored("Album", { kind: "directory" }), stored("space.txt", { capabilities: ["read"] })]) {
    void library.askSameName([stored("a.txt"), other]);
    assert.doesNotMatch(dialog.innerHTML, /data-dialog-other|Replace/);
    assert.match(dialog.innerHTML, /Keep both gives the new files another name\./);
  }
});
