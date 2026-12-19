import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import {
  SYSTEM_MODULE_SPECIFIERS,
  loadSystemModules,
  moduleAttemptSpecifier,
} from "../capsules/system/browser/system-load.mjs";

const page = readFileSync(new URL("../capsules/system/browser/index.html", import.meta.url), "utf8");
const tabs = readFileSync(new URL("../capsules/system/browser/system-tabs.js", import.meta.url), "utf8");

test("a refused system module loads once the signed files are served", async () => {
  const seen = [];
  let systemRefusals = 2;
  await loadSystemModules(async (specifier) => {
    seen.push(specifier);
    if (specifier.startsWith(SYSTEM_MODULE_SPECIFIERS[1]) && systemRefusals > 0) {
      systemRefusals -= 1;
      throw new Error("capsule 'system' closure cannot be verified");
    }
  }, async () => {});
  assert.equal(systemRefusals, 0);
  assert.deepEqual(seen, [
    SYSTEM_MODULE_SPECIFIERS[0],
    SYSTEM_MODULE_SPECIFIERS[1],
    moduleAttemptSpecifier(SYSTEM_MODULE_SPECIFIERS[1], 0, 1),
    moduleAttemptSpecifier(SYSTEM_MODULE_SPECIFIERS[1], 0, 2),
  ]);
});

test("a later try does not reuse the refused module url", async () => {
  const seen = [];
  await loadSystemModules(async (specifier) => {
    seen.push(specifier);
  }, async () => {}, 2);
  assert.deepEqual(seen, [
    moduleAttemptSpecifier(SYSTEM_MODULE_SPECIFIERS[0], 2, 0),
    moduleAttemptSpecifier(SYSTEM_MODULE_SPECIFIERS[1], 2, 0),
  ]);
  assert.notEqual(seen[0], SYSTEM_MODULE_SPECIFIERS[0]);
});

test("a module that stays refused does not start System", async () => {
  await assert.rejects(
    loadSystemModules(async () => {
      throw new Error("capsule 'system' closure cannot be verified");
    }, async () => {}),
    /cannot be verified/,
  );
});

test("the system document retries its loader instead of a one-shot module tag", () => {
  assert.equal(page.includes('src="./system.js?v=wallet-signin-2"'), false);
  assert.equal(page.includes('src="./model-management.js?v=download-progress-20261112"'), false);
  assert.match(page, /data-system-cutover-retry/);
  assert.match(page, /system-load\.mjs\?v=update-hop-1/);
  assert.match(page, /startSystemAfterCutover/);
  assert.match(page, /&retry=/);
  assert.match(page, /history\.replaceState/);
  assert.match(page, /location\.reload/);
  assert.match(page, /searchParams\.set\("cutover"/);
  assert.match(page, /__elastosSystemCutover/);
  assert.match(tabs, /__elastosSystemCutover/);
  assert.match(tabs, /system-load\.mjs\?v=update-hop-1/);
  assert.match(tabs, /startSystemAfterCutover/);
  assert.match(tabs, /&retry=/);
  assert.match(tabs, /location\.reload/);
});
