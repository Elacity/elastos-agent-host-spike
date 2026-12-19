import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { STATE_WAIT_MS } from "./lib/browser-state-fixture.mjs";
import { browserGeometryCommand } from "./browser-selkies-control-service.mjs";

const geometrySource = readFileSync(new URL("./browser-display-quality.test.mjs", import.meta.url), "utf8");
const layoutSource = readFileSync(new URL("./wallet-product-layout-smoke.mjs", import.meta.url), "utf8");
const runnerSource = readFileSync(new URL("./run-node-tests.mjs", import.meta.url), "utf8");

function geometryHangBoundMs(source) {
  const start = source.indexOf('test("geometry child commands keep the event loop free');
  assert.ok(start >= 0, "geometry hang test is present");
  const block = source.slice(start, source.indexOf("\ntest(", start + 1));
  if (block.includes("< STATE_WAIT_MS")) return STATE_WAIT_MS;
  const numeric = block.match(/Date\.now\(\) - started < (\d+)/);
  return numeric ? Number(numeric[1]) : 0;
}

function layoutWaitsForIdleOnEveryEngine(source) {
  assert.match(source, /trackWalletRequests\(page\);/, "every engine tracks Wallet requests");
  assert.doesNotMatch(source, /if\s*\(\s*engine\s*===\s*['"]webkit['"]\s*\)\s*trackWalletRequests/,
    "Wallet request tracking is not WebKit-only");
  assert.doesNotMatch(source, /if\s*\(\s*engine\s*===\s*['"]webkit['"]\s*\)\s*await (?:page|rail)\.__waitForWalletIdle/,
    "Wallet idle wait is not WebKit-only");
  const idleCalls = source.match(/await (?:page|rail)\.__waitForWalletIdle\(\)/g) ?? [];
  assert.ok(idleCalls.length >= 5, `idle wait runs before Chromium reload and close, saw ${idleCalls.length}`);
}

function layoutUsesSharedDeadline(source) {
  assert.match(source, /STATE_WAIT_MS/);
  assert.doesNotMatch(source, /timeout:\s*5000/);
  assert.doesNotMatch(source, /,\s*5000\s*,/);
  assert.doesNotMatch(source, /^\s*5000,\s*$/m);
}

test("geometry hang bound outlasts the four-second CI miss", () => {
  const bound = geometryHangBoundMs(geometrySource);
  assert.ok(bound >= STATE_WAIT_MS, `geometry hang bound is ${bound} ms`);
  assert.match(geometrySource, /geometry hang kill took/);
  assert.match(geometrySource, /assert\.equal\(ticked, true\)/);
  assert.match(geometrySource, /setInterval\(\(\) => \{\}, 1000\)/);
});

test("geometry hang still fails by rejection inside the shared bound", async () => {
  const started = Date.now();
  await assert.rejects(
    browserGeometryCommand(process.execPath, ["-e", "setInterval(() => {}, 1000)"]),
    /geometry command failed/,
  );
  const elapsed = Date.now() - started;
  assert.ok(elapsed < STATE_WAIT_MS, `geometry hang kill took ${elapsed} ms`);
});

test("geometry hang bound search fires on the old 4000 ms check", () => {
  const old = [
    'test("geometry child commands keep the event loop free and enforce output and time bounds", async () => {',
    "  const started = Date.now();",
    "  await assert.rejects(browserGeometryCommand(process.execPath, [\"-e\", \"setInterval(() => {}, 1000)\"]), /geometry command failed/);",
    "  assert.ok(Date.now() - started < 4000);",
    "});",
    'test("next", () => {});',
  ].join("\n");
  assert.equal(geometryHangBoundMs(old), 4000);
  assert.throws(() => {
    const bound = geometryHangBoundMs(old);
    assert.ok(bound >= STATE_WAIT_MS, `geometry hang bound is ${bound} ms`);
  }, /geometry hang bound is 4000 ms/);
  const missingTick = old.replace("assert.equal(ticked, true)", "");
  assert.doesNotMatch(missingTick, /assert\.equal\(ticked, true\)/);
});

test("Wallet layout smoke waits for Chromium requests before reload", () => {
  layoutWaitsForIdleOnEveryEngine(layoutSource);
  layoutUsesSharedDeadline(layoutSource);
  assert.match(layoutSource, /Wallet requests and market refresh to settle/);
  assert.match(layoutSource, /request failures must stay empty/);
});

test("Wallet layout idle search fires on the WebKit-only wait", () => {
  const old = [
    "if(engine==='webkit')trackWalletRequests(page);return page;",
    "if(engine==='webkit')await page.__waitForWalletIdle();await assertNoErrors(page,server,'dashboard journeys');",
    "if(engine==='webkit')await rail.__waitForWalletIdle();await rail.reload();",
    "await waitForCondition(()=>server.state.sendBodies.length===1,5000,'exact Base send');",
    ".waitFor({ state: \"visible\", timeout: 5000 });",
    "      5000,",
  ].join("\n");
  assert.throws(() => layoutWaitsForIdleOnEveryEngine(old));
  assert.throws(() => layoutUsesSharedDeadline(old));
  const tracked = "trackWalletRequests(page);return page;\n" + old;
  assert.throws(() => layoutWaitsForIdleOnEveryEngine(tracked), /WebKit-only/);
  const idleOnly = tracked.replace("if(engine==='webkit')trackWalletRequests(page);", "trackWalletRequests(page);");
  assert.throws(() => layoutWaitsForIdleOnEveryEngine(idleOnly), /WebKit-only|idle wait/);
  assert.match(old, /if\(engine==='webkit'\)trackWalletRequests/);
  assert.match(old, /if\(engine==='webkit'\)await page\.__waitForWalletIdle/);
  assert.match(old, /timeout: 5000/);
});

test("behaviour runner keeps one file at a time", () => {
  assert.match(runnerSource, /--test-concurrency=1/);
});
