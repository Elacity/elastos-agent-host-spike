import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const read = (name) => readFileSync(new URL(`../capsules/home-gui/browser/${name}`, import.meta.url), "utf8");

// Home's summary does not say whether Home is connected. A row about it would
// show the same word whatever is so, and a person would act on it.
test("Status has no row about a connection that Home does not report", () => {
  const template = read("home-gui-template.html");
  assert.match(template, /control-centre-row-label">Signed in as</, "the rows were read");
  assert.doesNotMatch(template, /Carrier|Nearby|Idle/);
  assert.doesNotMatch(read("shell-control-centre.js"), /"Idle"|discovery/);
});
