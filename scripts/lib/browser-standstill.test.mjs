import assert from "node:assert/strict";
import test from "node:test";
import { requireProductSmokePlaywright } from "../product-smoke-browser.mjs";
import { CLOSE_WAIT_MS, closeWithoutStandstill } from "./browser-launch-recovery.mjs";
import { watchSteps } from "./browser-standstill.mjs";

const playwright = requireProductSmokePlaywright();

// One helper process of this test's own browser stands still, as on GitHub, until the test lets it go on.
async function helperStandsStill(browser, type) {
  const session = await browser.newBrowserCDPSession();
  const { processInfo } = await session.send("SystemInfo.getProcessInfo");
  const helpers = processInfo.filter(process => process.type === type);
  assert.equal(helpers.length, 1, `one ${type}: ${JSON.stringify(processInfo)}`);
  const { id } = helpers[0];
  const there = () => { try { return process.kill(id, 0); } catch { return false; } };
  process.kill(id, "SIGSTOP");
  return { there, goOn: () => { if (there()) process.kill(id, "SIGCONT"); } };
}

for (const [type, silent, step] of [
  ["GPU", /^Browser standstill: main process: answers, network process: answers, page: answers, picture of the page: no answer$/, page => page.waitForFunction(() => window.never, null, { timeout: 2_500 })],
  ["network.mojom.NetworkService", /^Browser standstill: main process: answers, network process: no answer, /, page => page.goto("https://standstill.test/", { timeout: 2_500 })],
]) test(`a step without an answer is named, and so is the silent process: ${type}`, { timeout: 30_000 }, async () => {
  const browser = await playwright.chromium.launch({ headless: true });
  const said = [], saidAll = Promise.withResolvers();
  let watched = null, helper;
  try {
    const context = await browser.newContext({ logger: { isEnabled: () => true, log: (...line) => watched?.logger.log(...line) } });
    const page = await context.newPage();
    await page.route("**/*", route => route.fulfill({ contentType: "text/html", body: "<!doctype html>" }));
    await page.goto("https://standstill.test/");
    helper = await helperStandsStill(browser, type);
    // From here on, so that a slow start of the browser is not taken for the standstill.
    watched = watchSteps(browser, { after: 500, wait: 4_000, say: text => { said.push(text); if (said.length === 2) saidAll.resolve(); } });
    await assert.rejects(step(page), { name: "TimeoutError" }, "the step keeps its own limit and its own error");
    await saidAll.promise;
    assert.match(said[0], /^Browser standstill: page\.(waitForFunction|goto) has had no answer for 0\.5 s$/);
    assert.match(said[1], silent);

    if (process.platform !== "linux") return; // Elsewhere the browser closes without its helper.
    const late = [];
    await closeWithoutStandstill(browser, "own test", { wait: 700, say: text => late.push(text) }).close();
    assert.equal(late.length, 1);
    assert.match(late[0], /own test: the browser has not closed for 0\.7 s/);
    assert.equal(helper.there(), true, "the browser really was still there");
  } finally { helper?.goOn(); await browser.close(); }
});

test("only a step without an answer is named, and only the first one", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const said = [], browser = { browserType: () => ({ name: () => "webkit" }) };
  const steps = watchSteps(browser, { after: 20_000, say: text => said.push(text) });
  const log = message => steps.logger.log("api", "info", message);
  log("=> page.goto started"); log("=> page.evaluate started"); log("=> page.evaluate started");
  t.mock.timers.tick(19_999);
  log("<= page.evaluate succeeded"); log("<= page.goto failed");
  await steps.step("browser.newContext", Promise.resolve());
  await assert.rejects(steps.step("browser.newContext", Promise.reject(new Error("no context"))), /no context/);
  assert.deepEqual(said, []);
  t.mock.timers.tick(1);
  assert.deepEqual(said, ["Browser standstill: page.evaluate has had no answer for 20 s"]);
  log("=> page.click started");
  t.mock.timers.tick(60_000);
  await Promise.resolve();
  assert.deepEqual(said.slice(1), ["Browser standstill: not asked, this is not Chromium"]);
});

test("a close that does not end lets the test go on, and says so", async () => {
  const said = [], released = Promise.withResolvers();
  const browser = closeWithoutStandstill({ close: () => released.promise }, "own test", { wait: 20, say: text => said.push(text) });
  await browser.close();
  assert.deepEqual(said, ["Browser standstill: own test: the browser has not closed for 0.02 s; the test goes on, Playwright kills the browser after 30 s"]);
  released.reject(new Error("killed later")); // Nobody waits for it any more, so it must not end the process.
  await new Promise(resolve => setImmediate(resolve));
});

test("a close keeps its result, its error and its arguments", async () => {
  const said = [], calls = [];
  const browser = { async close(...args) { calls.push([this === browser, args]); } };
  assert.equal(closeWithoutStandstill(browser, "x", { say: text => said.push(text) }), browser);
  await browser.close({ reason: "done" });
  assert.deepEqual(calls, [[true, [{ reason: "done" }]]]);
  const broken = closeWithoutStandstill({ close: async () => { throw new Error("close failed"); } }, "x", { say: text => said.push(text) });
  await assert.rejects(broken.close(), /close failed/);
  assert.deepEqual(said, []);
  const bare = {};
  assert.equal(closeWithoutStandstill(bare, "x"), bare);
  assert.deepEqual(bare, {});
});

test("every browser of a page test is closed this way, and a step's 30 s still fit into a test's 40 s", async t => {
  const browser = await playwright.chromium.launch({ headless: true });
  t.after(() => browser.close());
  assert.equal(Object.hasOwn(browser, "close"), true, "the shared launch puts the short wait around the close");
  assert.ok(30_000 + CLOSE_WAIT_MS < 40_000);
});
