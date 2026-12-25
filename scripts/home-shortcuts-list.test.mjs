import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const template = readFileSync(new URL("../capsules/home-gui/browser/home-gui-template.html", import.meta.url), "utf8");

// A browser keeps these keys for its own tabs and windows. In a normal tab Home
// never gets them, and the first one closes the tab with everything in it.
const KEPT_BY_THE_BROWSER = new Set(["W", "T", "N", "Q"]);

test("the list of shortcuts names no key that the browser keeps for itself", () => {
  const list = template.match(/<dl class="shortcuts-list">([\s\S]*?)<\/dl>/)[1];
  const rows = [...list.matchAll(/<dt>(.*?)<\/dt><dd>(.*?)<\/dd>/g)].map(([, name, keys]) => (
    { name, keys: [...keys.matchAll(/<kbd>(.*?)<\/kbd>/g)].map(([, key]) => key) }));
  assert.ok(rows.some(({ keys }) => keys.includes("⌘")), "the rows and their keys were read");
  const kept = rows.filter(({ keys }) => keys.some((key, at) => (
    ["⌘", "Ctrl", "⌃"].includes(key) && KEPT_BY_THE_BROWSER.has(keys[at + 1]))));
  assert.deepEqual(kept, []);
});
