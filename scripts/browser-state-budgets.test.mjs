import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import test from "node:test";
import { STATE_WAIT_MS as wait } from "./lib/browser-state-fixture.mjs";
import { fixture } from "./lib/wallet-extension-window-fixture.mjs";
export { after } from "node:test";
import { requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

// Capture real node:test registrations, including the runner's 60 s default.
const cases = new Map();
export default function register(name, options, run) {
  cases.set(name, { timeout: options.timeout ?? 60_000, run: run ?? options });
}
async function collect(suite) {
  cases.clear();
  const url = new URL(`./${suite === "linked-states" ? "walletconnect" : "wallet"}-${suite}.test.mjs`, import.meta.url).href;
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      if (context.parentURL === url && specifier === "node:test") return { url: import.meta.url, shortCircuit: true };
      return next(specifier, context);
    },
  });
  try { await import(url); } finally { hooks.deregister(); }
}

test("Wallet fixture budgets outlast the state wait in every engine", async () => {
  for (const suite of ["extension-fix1", "extension-fix2", "extension-window", "extension-handoff-contract",
    "compatible-browser-window", "linked-shared-view", "round3-browser", "round6"]) {
    await collect(suite);
    let checked = 0;
    for (const [name, { timeout }] of cases) {
      if (suite === "round6" && !/refusal records|adds then selects/.test(name)) continue;
      if (suite === "round3-browser" && !/title identity|locked UniSat|refusal names|locked first-use/.test(name)) continue;
      if (/^a (new request|missing request|stalled replay)|^slow recordings|^both extension packages/.test(name)) continue;
      checked++;
      const units = /recorded decline/.test(name) ? 34 : /suite catches|typed data and transaction|each passive event|regression oracle|local picker|another connected account|forged brands/.test(name) ? 36 :
        /live shared window|wallet silence|passive events|wallet events preserve|title identity/.test(name) || suite === "extension-handoff-contract" ? 24 : 12;
      assert.ok(timeout >= units * wait && timeout < 1_200_000, `${name} only has ${timeout} ms`);
    }
    assert.ok(checked >= ({round6: 6, "round3-browser": 16}[suite] ?? 1), suite);
  }
});

test("Wallet mutations keep the full mount deadline and the short state deadline", async t => {
  const progress = t.mock.method(console, "log", () => {}), waits = [];
  const frame = { waitForSelector: (s, o) => waits.push([s, o.timeout]), evaluate: () => ({width:480,height:522}),
    locator: s => ({waitFor: o => waits.push([s, o.timeout])}) };
  const page = { on() {}, clock: { install() {} }, goto() {}, frames: () => [frame], mainFrame() {} };
  const browser = { newContext: () => ({ addInitScript() {}, route() {}, newPage: () => page }) };
  const f = await fixture(browser, "metamask", { stateTimeout: 3000, pictures: false });
  await f.state("linked");
  assert.deepEqual(waits, [["main[data-state]", wait], ['main[data-state="linked"]', 3000]]);
  assert.deepEqual(progress.mock.calls.map(c => c.arguments[0]), ["metamask mounted", "metamask linked"]);
  await (await fixture(browser, "metamask", { pictures: false })).state("linked");
  assert.deepEqual(waits.slice(2), [["main[data-state]", wait], ['main[data-state="linked"]', wait]]);
});

test("Wallet card suite covers six bounded status and layout checks", async t => {
  await collect("runtime-lane");
  const groups = [...cases].filter(([name]) => /permission_entry_all|projection_all|Wallet cards|allow_after_refusal|action_by_kind|metadata_bounds|cleanup_blocks|pending_requests/.test(name));
  assert.equal(groups.length, 8); assert.ok(groups.every(([, {timeout}]) => timeout >= 36 * wait && timeout < 1_200_000), "Runtime group deadlines");
  const cards = cases.get("n3_reject_dismiss_acknowledgement: Wallet cards");
  const children = [], opened = new Error("checked card page");
  const page = { setDefaultTimeout(ms) { assert.equal(ms, wait, "Wallet status and Activity"); throw opened; } };
  const context = { route() {}, newPage: () => page };
  t.mock.method(requireProductSmokePlaywright().chromium, "launch", () => ({ newContext: () => context }));
  await cards.run({ async test(name, options, run) {
    children.push(options.timeout);
    await assert.rejects(run({}), error => error === opened);
  } });
  assert.equal(children.length, 6);
  for (const ms of children) assert.ok(ms >= 6 * wait, "status, box, refresh, Activity, setup and cleanup");
  assert.ok(cards.timeout > children.reduce((a, b) => a + b) && cards.timeout < 1_200_000);
  const {runtimeView} = await import("./lib/wallet-runtime-browser.mjs"); let active = 0;
  Object.assign(page,{setDefaultTimeout: ms => assert.equal(ms,wait),on(){},goto(){},frameLocator:()=>({locator:()=>({waitFor(){}})})});
  t.mock.method(requireProductSmokePlaywright().chromium,"launch",()=>{ assert.equal(++active,1); return {newContext:()=>context,close(){active--;}}; });
  for (const app of ["inbox","wallet"]) await t.test(app, child => runtimeView(child,app));
  assert.equal(active,0);
});
test("Wallet state waits reject five- and fifteen-second literals in every affected suite", () => {
  const check = source => assert.doesNotMatch(source, /\b1?5_?000\b/);
  for (const file of ["lib/wallet-copy-feedback","lib/wallet-runtime-browser","wallet-product-layout-smoke","lib/walletconnect-linked-window-fixture",
    ...["round3-browser","round6","extension-fix1","runtime-lane","extension-window","extension-handoff-contract"].map(name => "wallet-"+name+".test")]) {
    const source = readFileSync(new URL(`./${file}.mjs`, import.meta.url), "utf8");
    const sites = source.split("\n").filter(line => !line.startsWith("import ") && line.includes("STATE_WAIT_MS"));
    assert.ok(sites.length, file); check(source);
    for (const site of sites) for (const n of ["5000","5_000","15000","15_000"]) assert.throws(() => check(site.replace("STATE_WAIT_MS",n)), {code:"ERR_ASSERTION"});
  }
});
test("Every linked WalletConnect journey has time for multiple state waits", async () => {
  await collect("linked-states"); assert.equal(cases.size, 48);
  for (const [name, {timeout}] of cases) assert.ok(timeout >= 12 * wait && timeout < 1_200_000, name);
  const {linkedClick} = await import("./lib/walletconnect-linked-window-fixture.mjs");
  const steps = [], step = async name => { await new Promise(setImmediate); steps.push(name); };
  const click = linkedClick(() => step("idle"), step, name => step("state "+name));
  await click("add-account"); await click("back-to-connection");
  assert.deepEqual(steps, ["idle","add-account","state add-account","back-to-connection"]);
});
