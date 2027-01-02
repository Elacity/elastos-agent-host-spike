import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";
import { copies } from "./lib/people-screen-layout-smoke.mjs";

test("People waits for the exact invite and stops after 200 reads", async () => {
  const screens = new URL("../capsules/_next/people/tests/screens.json", import.meta.url);
  const invite = JSON.parse(readFileSync(screens, "utf8")).invite;
  const text = invite.elements.find(item => item.id === "invite.copy").body.button.copies;
  let reads = 0;
  const clipboard = { readText: () => ++reads === 202 ? text : text + " extra" };
  const page = {
    evaluate: (fn, value) => runInNewContext(`(${fn})(value)`, {
      value, navigator: { clipboard }, setTimeout: (done, ms) => { assert.equal(ms, 50); done(); },
    }),
  };
  await assert.rejects(copies(page, text), /clipboard/);
  assert.equal(reads, 200);
  await copies(page, text);
  assert.equal(reads, 202);
});
