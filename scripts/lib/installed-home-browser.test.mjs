import assert from "node:assert/strict";
import test from "node:test";
import { pressWhileThere, stoppedAt } from "./installed-home-browser.mjs";

const frame = (text, seen) => ({
  parentFrame: () => (seen === undefined ? null : {}),
  frameElement: async () => ({ isVisible: async () => seen }),
  evaluate: async () => text,
});

test("a stopped walk says what a person could read, before where the code stands", async () => {
  const gone = { ...frame("", true), frameElement: async () => { throw new Error("detached"); } };
  const page = { frames: () => [frame("Home"), frame("plan.txt\n could not be shown.", true), frame("Marketplace", false), gone] };
  const error = new Error("nobody came");
  const said = await stoppedAt(page, "one chosen file", error, ["error: 403"]);
  assert(said.startsWith('at "one chosen file": Error: nobody came\nit shows: Home / plan.txt could not be shown.\n'), said);
  assert(!said.includes("Marketplace"), "a hidden window shows nothing");
  assert(said.endsWith("\nerror: 403"), said);
  assert((await stoppedAt(undefined, "start", error, [])).includes("\nit shows: nothing\n"));
});

test("a stopped walk says what stood inside a window, also at its end, and nothing of a style or a hidden one", async (t) => {
  const node = (innerText, seen = true) => ({ innerText, checkVisibility: () => seen });
  const holds = (children, seen = true) => ({ checkVisibility: () => seen, shadowRoot: { children } });
  const long = `Documents ${"row ".repeat(200)} plan.txt is no longer there.`;
  globalThis.document = {
    querySelectorAll: () => [node("Apps"), holds([node(".s { }", false), node(long)]), holds([node("Wallet")], false)],
    body: { innerText: "Browser — Library" },
  };
  t.after(() => { delete globalThis.document; });
  const page = { frames: () => [{ ...frame(""), evaluate: async (work) => work() }] };
  const said = (await stoppedAt(page, "one chosen file", new Error("nobody came"), [])).split("\n")[1];
  assert(said.startsWith("it shows: Documents row row"), said);
  assert(said.endsWith("plan.txt is no longer there. / Browser — Library"), said);
  assert(!said.includes(".s {") && !said.includes("Wallet") && said.length < 500, said);
});

test("a button that goes by itself was not pressed, and one that takes no press is a fault", async () => {
  let now = 0;
  const late = () => { now += 2000; throw Object.assign(new Error("locator.click: Timeout 2000ms exceeded."), { name: "TimeoutError" }); };
  const stop = (goes, click) => ({ clicks: 0, isVisible: async () => now < goes, async click({ timeout }) {
    assert.equal(timeout, 2000);
    this.clicks++;
    return click();
  } });
  const pressed = stop(Infinity, () => {});
  assert.equal(await pressWhileThere(pressed, "Stop", 30, () => now), true);
  assert.equal(pressed.clicks, 1);
  // The model was done while the press was on its way.
  assert.equal(await pressWhileThere(stop(3000, late), "Stop", 30, () => now), false);
  assert.equal(await pressWhileThere(stop(0, late), "Stop", 30, () => now), false);
  now = 0;
  await assert.rejects(pressWhileThere(stop(Infinity, late), "Stop", 30, () => now), /^AssertionError.*Stop stands there and takes no press for 30 s$/);
  assert.equal(now, 30_000);
  const broken = stop(Infinity, () => { throw new Error("the page is gone"); });
  await assert.rejects(pressWhileThere(broken, "Stop", 30, () => now), /the page is gone/);
});
