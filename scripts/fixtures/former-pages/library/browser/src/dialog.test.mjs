import assert from "node:assert/strict";
import test from "node:test";

import { createLibraryDialog } from "./dialog.js";

function createHarness() {
  const listeners = new Map();
  const focused = [];
  const place = (name) => ({ name, isConnected: true, matches: (selector) => selector === name, focus() { page.activeElement = this; focused.push(name); } });
  const page = { activeElement: place("list") };
  const cancel = place("cancel");
  const words = { isConnected: true }, button = { focus() {}, select() {}, remove() { this.gone = true; } };
  let hidden = true;
  const dialog = {
    innerHTML: "",
    dataset: {},
    classList: { add() { hidden = true; words.isConnected = false; }, remove() { hidden = false; words.isConnected = true; }, contains: () => hidden },
    addEventListener: (type, listener) => listeners.set(type, listener),
    ownerDocument: page,
    contains: (node) => node === cancel,
    querySelector: (selector) => selector === "[data-dialog-close]" ? cancel : selector === "#library-question-text" ? words : button,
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
  return { button, dialog, focused, library, page, place, press, words };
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
    library.hideDialog();
    void library.askSameName([stored("a.txt"), other]);
    assert.doesNotMatch(dialog.innerHTML, /data-dialog-other|Replace/);
    assert.match(dialog.innerHTML, /Keep both gives the new files another name\./);
  }
});

test("A shared file is not offered for Replace, because Home would keep it out of Trash", async () => {
  const { button, dialog, library, words } = createHarness();
  for (const shared of [{ published: true }, { published_document: "did:key:one" }]) {
    library.hideDialog();
    void library.askSameName([stored("a.txt"), stored("b.txt", shared)]);
    assert.doesNotMatch(dialog.innerHTML, /data-dialog-other|Replace moves/);
    assert.match(dialog.innerHTML, /A shared file cannot be replaced: stop sharing it first\. Keep both gives the new files another name\./);
  }
  library.hideDialog();
  void library.askSameName([stored("a.txt", { published: false, published_document: "" })]);
  assert.match(dialog.innerHTML, /data-dialog-other/);
  // Not known is not "no".
  library.hideDialog();
  let known;
  void library.askSameName([stored("a.txt")], new Promise((done) => { known = done; }));
  assert.equal(button.disabled, true, "Replace waits until it is known");
  known(false);
  await new Promise((done) => setTimeout(done));
  assert.equal(button.gone, true);
  assert.doesNotMatch(words.innerHTML, /Replace moves/);
  assert.match(words.innerHTML, /Library could not check whether something here is shared, so nothing is replaced\. Keep both gives the new file another name\./);
  library.hideDialog();
  void library.askSameName([stored("a.txt")], Promise.resolve(true));
  await new Promise((done) => setTimeout(done));
  assert.equal(button.disabled, false);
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

test("A question stands at once, and its button waits for what Home says", async () => {
  const turn = () => new Promise((done) => setTimeout(done));
  for (const [found, answer] of [[{ messageHtml: "1 item" }, true], [{ messageHtml: 0 }, null], [null, null]]) {
    const { button, dialog, library, press, words } = createHarness();
    let tell, refuse;
    const asked = library.confirmDestructive({ title: "Empty Trash?", message: "Looking into Trash...", confirmLabel: "Empty Trash",
      look: () => new Promise((...ends) => { [tell, refuse] = ends; }) });
    assert.match(dialog.innerHTML, /Looking into Trash\.\.\./);
    assert.equal(button.disabled, true);
    if (found) tell(found);
    else refuse(new Error("no answer"));
    await turn();
    if (answer) {
      assert.deepEqual([words.innerHTML, button.disabled], ["1 item", false]);
      press("data-dialog-confirm");
    }
    assert.equal(await asked, answer);
    assert.equal(dialog.classList.contains("hidden"), true);
  }
  // Cancel is an answer before Home gives one, and what comes then goes nowhere.
  const { button, library, press, words } = createHarness();
  let tell;
  const asked = library.confirmDestructive({ title: "Empty Trash?", message: "", confirmLabel: "Empty Trash", look: () => new Promise((done) => { tell = done; }) });
  press("data-dialog-close");
  assert.equal(await asked, false);
  tell({ messageHtml: "1 item" });
  await turn();
  assert.deepEqual([words.innerHTML, button.disabled], [undefined, true]);
});

test("A question that comes late waits for its turn, and takes no question, window or typed name away", async () => {
  const { dialog, library, page, place, press } = createHarness();
  const later = () => new Promise((done) => setTimeout(done, 250));
  const name = (file) => stored(file);
  library.showProperties(name("open.txt"));
  const answers = [library.askSameName([name("a.txt")]), library.askSameName([name("b.txt")])];
  void library.showPublishedLink({ name: "c.txt", link: "elastos://c" });
  await later();
  assert.match(dialog.innerHTML, /open\.txt/);
  library.hideDialog();
  place(".rename-input").focus();
  await later();
  assert.equal(dialog.classList.contains("hidden"), true, "somebody types a name");
  place("list").focus();
  await later();
  assert.match(dialog.innerHTML, />a\.txt</);
  press("data-dialog-confirm");
  await later();
  assert.match(dialog.innerHTML, />b\.txt</);
  press("data-dialog-confirm");
  await later();
  assert.match(dialog.innerHTML, /elastos:\/\/c/);
  assert.deepEqual(await Promise.all(answers), ["both", "both"]);
  assert.equal(page.activeElement.name, "list");
});
