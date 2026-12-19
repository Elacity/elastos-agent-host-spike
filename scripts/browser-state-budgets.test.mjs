import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import test from "node:test";
import { STATE_WAIT_MS } from "./lib/browser-state-fixture.mjs";

// Collect actual node:test registrations without launching a browser.
const cases = new Map();
export default function register(name, options, run) {
  cases.set(name, { timeout: options.timeout ?? 60_000, run: run ?? options }); // CI default in run-node-tests.mjs
}

async function collect(suite) {
  cases.clear();
  const url = new URL(`./wallet-${suite}.test.mjs`, import.meta.url).href;
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      if (specifier === "node:test" && context.parentURL === url) return { url: import.meta.url, shortCircuit: true };
      return next(specifier, context);
    },
  });
  try { await import(url); } finally { hooks.deregister(); }
  assert.ok(cases.size, suite);
}

test("Wallet fixture budgets outlast the state wait in every engine", async () => {
  const short = [];
  for (const suite of ["extension-fix1", "extension-window", "extension-handoff-contract"]) {
    await collect(suite);
    for (const [name, { timeout }] of cases) if (!(timeout > STATE_WAIT_MS)) short.push([name, timeout]);
  }
  // The other round6 cases use independent fixtures.
  await collect("round6");
  for (const engine of ["chromium", "webkit"]) {
    for (const name of [
      `round6 metamask refusal records a bound wallet outcome in ${engine}`,
      `round6 unisat refusal records a bound wallet outcome in ${engine}`,
      `round6 MetaMask adds then selects a network before one zero-value payment in ${engine}`,
    ]) {
      const timeout = cases.get(name)?.timeout;
      if (!(timeout > STATE_WAIT_MS)) short.push([name, timeout]);
    }
  }
  assert.deepEqual(short, []);
});

test("Wallet card suite covers six bounded status and layout checks", async () => {
  await collect("runtime-lane");
  const cards = cases.get("n3_reject_dismiss_acknowledgement: Wallet cards");
  const children = [];
  await cards.run({ test(name, options) { children.push(options.timeout); } });
  assert.equal(children.length, 6);
  for (const ms of children) assert.ok(ms > 2 * STATE_WAIT_MS && ms < 120_000, "status, layout and cleanup before inactivity");
  assert.ok(cards.timeout > children.reduce((a, b) => a + b), "parent covers all six cases and cleanup");
});
