import assert from "node:assert/strict";
import test from "node:test";

import { rowsAround } from "./row-window.js";

const LIST = { count: 20_000, columns: 1, lineHeight: 24, height: 600 };

test("the rows on the screen are always built, and never many more", () => {
  for (const top of [0, 1, 500, 24 * 999, 24 * 1000, 24 * 12_345 + 7, 24 * 20_000 - 600, 24 * 20_000]) {
    const { from, to } = rowsAround({ ...LIST, top });
    const place = Math.min(top, 24 * 20_000 - 600);
    assert.ok(from <= Math.floor(place / 24), `the first row on the screen at ${top}`);
    assert.ok(to >= Math.min(Math.ceil((place + 600) / 24), 20_000), `the last row on the screen at ${top}`);
    assert.ok(to - from <= 80, `${to - from} rows at ${top}`);
  }
});

test("the space of the other rows is exactly theirs", () => {
  for (const top of [0, 24 * 300, 24 * 9_001, 24 * 20_000]) {
    const { from, to, above, below } = rowsAround({ ...LIST, top });
    assert.equal(above + (to - from) * 24 + below, 20_000 * 24);
    assert.equal(above, from * 24);
  }
});

test("each stripe of the list stays on its own row", () => {
  // The space above is one element, so an even first row would move them all by one.
  for (let top = 0; top < 24 * 400; top += 24) {
    const { from } = rowsAround({ ...LIST, top });
    assert.ok(from === 0 || from % 2 === 1, `row ${from}`);
  }
});

test("a line of icons is built whole", () => {
  const icons = { count: 20_003, columns: 8, lineHeight: 123, height: 600 };
  for (const top of [0, 123 * 100, 123 * 2_501]) {
    const { from, to, above, below } = rowsAround({ ...icons, top });
    assert.equal(from % 8, 0);
    assert.ok(to % 8 === 0 || to === 20_003);
    assert.equal(above + Math.ceil((to - from) / 8) * 123 + below, Math.ceil(20_003 / 8) * 123);
  }
});
