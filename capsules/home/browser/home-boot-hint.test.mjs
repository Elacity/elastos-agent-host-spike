import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

test("the greeting can give way to Home while the wallpaper is still loading", async () => {
  const frames = [];
  const context = {
    window: {},
    document: { hidden: false },
    fetch: async () => ({}),
    Image: class { decode() { return new Promise(() => {}); } },
    requestAnimationFrame: (paint) => frames.push(paint),
  };
  vm.runInNewContext(readFileSync(new URL("./home-boot-hint.js", import.meta.url), "utf8"), context);
  const painted = context.homeArrival.painted();
  assert.equal(frames.length, 1);
  frames.shift()();
  assert.equal(frames.length, 1, "give the greeting a full frame before leaving");
  frames.shift()();
  await painted;
});
