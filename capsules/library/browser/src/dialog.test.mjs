import assert from "node:assert/strict";
import test from "node:test";

import { createLibraryDialog } from "./dialog.js";

function createHarness() {
  const listeners = new Map();
  const focused = [];
  const place = (name) => ({ name, isConnected: true, focus() { page.activeElement = this; focused.push(name); } });
  const page = { activeElement: place("list") };
  const cancel = place("cancel");
  const dialog = {
    innerHTML: "",
    dataset: {},
    classList: { add() {}, remove() {} },
    addEventListener: (type, listener) => listeners.set(type, listener),
    ownerDocument: page,
    contains: (node) => node === cancel,
    querySelector: (selector) => selector === "[data-dialog-close]" ? cancel : null,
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
  return { dialog, focused, library, page, place, press };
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

test("Properties say that everybody on this Home sees what is in a Space", () => {
  const said = /Seen by[^]*Everybody on this Home\. What is in a Space is not encrypted\./;
  const { dialog, library } = createHarness();
  for (const uri of ["localhost://WebSpaces/Team", "localhost://WebSpaces/Team/plan.txt"]) {
    library.showProperties(stored("plan.txt", { uri }));
    assert.match(dialog.innerHTML, said);
  }
  library.showProperties(stored("plan.txt"));
  assert.doesNotMatch(dialog.innerHTML, /Everybody on this Home/);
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

test("A question is a dialog for the keyboard: it starts on Cancel and gives the place back", async () => {
  const { dialog, focused, library, page, place, press } = createHarness();
  const asked = library.confirmDestructive({ title: "Empty Trash?", message: "It cannot be restored.", confirmLabel: "Empty Trash" });
  const [, card] = dialog.innerHTML.match(/<div class="dialog-card" ([^>]*)>/);
  assert.equal(card, 'role="dialog" aria-modal="true" aria-labelledby="library-question" aria-describedby="library-question-text"');
  assert.match(dialog.innerHTML, /<h2 id="library-question">Empty Trash\?<\/h2>\s*<p class="subtitle" id="library-question-text">It cannot be restored\.<\/p>/);
  assert.deepEqual(focused, ["cancel"]);
  press("data-dialog-close");
  assert.equal(await asked, false);
  assert.deepEqual(focused, ["cancel", "list"]);
  // Somebody who types elsewhere meanwhile stays there.
  void library.confirmDestructive({ title: "Empty Trash?", message: "It cannot be restored.", confirmLabel: "Empty Trash" });
  place("search").focus();
  library.hideDialog();
  assert.equal(page.activeElement.name, "search");
});
