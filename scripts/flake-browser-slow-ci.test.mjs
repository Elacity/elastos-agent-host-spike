import assert from "node:assert/strict";
import test from "node:test";
import { EventEmitter } from "node:events";
import { STATE_WAIT_MS } from "./lib/browser-state-fixture.mjs";
import { checkAddressCopy, trackWalletRequests } from "./wallet-product-layout-smoke.mjs";
import { runtimeView } from "./lib/wallet-runtime-browser.mjs";
import { requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { createWalletAccountActions } from "../capsules/wallet/browser/wallet-account-actions.js";
import { createWalletRender } from "../capsules/wallet/browser/wallet-render.js";

test("Runtime views close each browser before the next case and use the shared state deadline", async t => {
  let active = 0;
  let timeout;
  const page = { setDefaultTimeout(ms) { timeout = ms; }, on() {}, goto() {},
    frameLocator: () => ({ locator: () => ({ waitFor() {} }) }) };
  t.mock.method(requireProductSmokePlaywright().chromium, "launch", () => {
    assert.equal(++active, 1, "only one Runtime browser per case");
    return { newContext: () => ({ route() {}, newPage: () => page }), close() { active--; } };
  });
  for (const app of ["inbox", "wallet"]) await t.test(app, async child => {
    await runtimeView(child, app);
    assert.equal(timeout, STATE_WAIT_MS);
  });
  assert.equal(active, 0);
});

test("Wallet catches a visible denied copy even after the eight-second error expires", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const statusNode = { dataset: {}, hidden: true, getAttribute: () => null, getBoundingClientRect: () => ({ width: 100, height: 20 }) };
  let changed, observed, disposed = false;
  globalThis.window = { setTimeout, clearTimeout };
  globalThis.document = { querySelector: selector => selector === "#wallet-status" ? statusNode : null };
  globalThis.getComputedStyle = () => ({ visibility: "visible" });
  globalThis.MutationObserver = class {
    constructor(callback) { changed = callback; }
    observe() {}
    disconnect() { changed = () => {}; }
  };
  t.after(() => { for (const name of ["window","document","getComputedStyle","MutationObserver"]) delete globalThis[name]; });
  const { showStatus } = createWalletRender({ statusNode });
  const log = [], fixture = window.__walletFixture = { clipboardRequests: [] };
  const actions = createWalletAccountActions({ showStatus, copyText() {
    assert.equal(fixture.clipboardShouldFail, true);
    fixture.clipboardRequests.push({ purpose: "wallet.address" });
    throw Error("Home Clipboard request failed: denied.");
  } });
  const page = { __waitForWalletIdle() { log.push("idle"); }, evaluate: (fn, arg) => fn(arg) };
  const frame = {
    evaluateHandle(fn, arg) {
      const handle = fn(arg); observed = handle.state;
      return Object.assign(handle, { evaluate: run => run(handle), dispose() { disposed = true; } });
    },
    locator: () => ({ async click() {
      log.push("click");
      showStatus("Address copied.", "success"); changed();
      await actions.copyAddress({ dataset: { walletCopyAddress: "fixture" } });
      assert.equal(statusNode.textContent, "Wallet action could not be completed.");
      statusNode.hidden = true; changed();
      assert.equal(observed.seen, false, "a hidden or unrelated message cannot satisfy the error check");
      statusNode.hidden = false; changed();
      t.mock.timers.tick(8000);
      assert.equal(statusNode.textContent, "", "the old post-click poll misses the expired error");
    } }),
    waitForFunction(fn, arg, options) {
      assert.equal(options.timeout, STATE_WAIT_MS);
      assert.equal(fn(arg), true, "visible denial was captured before dismissal");
    },
  };
  await checkAddressCopy(page, frame, true, phase => log.push(phase));
  assert.deepEqual(log, ["denied address copy", "idle", "click", "denied address copy feedback"]);
  assert.ok(disposed);
});

test("Wallet idle holds both pending reads and starts a new quiet interval after the last reply", async t => {
  const page = new EventEmitter(), balance = {}, price = {};
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  t.mock.method(performance, "now", () => Date.now());
  trackWalletRequests(page);
  page.emit("request", balance);
  page.emit("request", price);
  let ready = false;
  const wait = page.__waitForWalletIdle().then(() => { ready = true; });
  const advance = async ms => { t.mock.timers.tick(ms); await new Promise(setImmediate); };
  await advance(0); await advance(501);
  assert.equal(ready, false, "balance and price are still pending");
  page.emit("requestfinished", price);
  await advance(501);
  assert.equal(ready, false, "balance is still pending");
  page.emit("requestfailed", balance);
  await advance(499);
  assert.equal(ready, false, "a fresh quiet interval is required");
  await advance(51);
  assert.equal(ready, true);
  await wait;
  page.emit("request", balance);
  const stalled = page.__waitForWalletIdle();
  await advance(0);
  t.mock.timers.tick(STATE_WAIT_MS + 1);
  await assert.rejects(stalled, { code: "ERR_ASSERTION",
    message: "Timeout waiting for Wallet requests and market refresh to settle after 30000 ms" });
});
