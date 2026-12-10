import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../capsules/documents/browser/documents.js", import.meta.url), "utf8");

test("Documents opens the declared local capsule document in read-only mode", async () => {
  const start = source.indexOf("async function loadCapsulePreview(");
  const end = source.indexOf("function loadLockedMode(", start);
  assert.ok(start >= 0 && end > start);
  const fetches = [];
  const display = [];
  const element = { classList: { add() {}, remove() {} } };
  const loadPreview = vm.runInNewContext(source.slice(start, end) + "\nloadCapsulePreview", {
    state: {},
    elements: { shareShell: element, shareSidebar: element, sharePreview: {} },
    loadText: async (path) => { fetches.push(path); return "# My docs\n\nHello."; },
    setSharePreview: (...view) => { display.push(view.slice(0, 3)); },
    readableDocumentsError: (error) => error.message,
  });
  await loadPreview("chapter one/README.md");
  assert.deepEqual(fetches, ["/capsule-data/chapter%20one/README.md"]);
  assert.deepEqual(display, [["My docs", "# My docs\n\nHello.", "Read-only capsule preview."]]);
  await loadPreview("../private.md");
  assert.equal(fetches.length, 1);
});
