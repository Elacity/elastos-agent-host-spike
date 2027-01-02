// Path 22 waits with `until` after the pass is gone and again when it comes back.
// The helper lives in lib/journey.mjs; a missing import stops the journey before the copy step.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const src = readFileSync(new URL("./journey-paid-app.mjs", import.meta.url), "utf8");

test("the buyer's close, reopen and recovery step imports until", () => {
  const imported = src.match(/import \{([^}]+)\} from "\.\/lib\/journey\.mjs"/);
  assert.ok(imported, "the journey imports from ./lib/journey.mjs");
  const names = imported[1].split(",").map((name) => name.trim());
  assert.match(src, /\buntil\s*\(/, "the recovery step waits with until");
  assert.ok(names.includes("until"), "until is imported from ./lib/journey.mjs");
});
