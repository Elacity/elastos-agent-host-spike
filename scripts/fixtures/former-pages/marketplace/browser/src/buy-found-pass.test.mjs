// Buy of a paid app that needs a service: Home refuses the pass while the service is missing.
// Install already brings an offered service first. Buy has to do the same, or the details'
// "Home gets it with this app" is a promise the press cannot keep.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { isOver, passView } from "./app-pass.js";
import { missingServices } from "./found-apps.js";

const src = readFileSync(new URL("../marketplace.js", import.meta.url), "utf8");

function bodyOf(name) {
  const kind = name === "installFound" ? "function" : "async function";
  const start = src.indexOf(`  ${kind} ${name}(`);
  assert.ok(start >= 0, `${name} is in marketplace.js`);
  let depth = 0;
  for (let i = src.indexOf("{", start); i < src.length; i += 1) {
    if (src[i] === "{") depth += 1;
    if (src[i] === "}") {
      depth -= 1;
      if (depth === 0) return src.slice(start, i + 1);
    }
  }
  throw new Error(`${name} has no end`);
}

test("Buy brings an offered service before Home checks the paid app", () => {
  const buy = bodyOf("buyFoundPass");
  const services = buy.indexOf("missingServices");
  const asked = buy.indexOf("buyPass");
  assert.ok(services >= 0, "Buy looks for services the app still needs");
  assert.ok(asked >= 0, "Buy asks Home for the pass");
  assert.ok(services < asked, "the services come before Buy asks Home");
});

test("Install still brings an offered service before the app", () => {
  const install = bodyOf("installOne");
  const services = install.indexOf("missingServices");
  const app = install.indexOf("installOffer(app)");
  assert.ok(services >= 0 && app >= 0 && services < app);
});

const offer = { price: "0x1", pay_token: "0x0000000000000000000000000000000000000000" };
const need = { service: "notes.storage", word: "Storage", here: false };
const storage = { id: "store", service: need.service };
const held = { state: "held" };

function buyer({ pass = { state: "offered", offers: [offer] }, services = [storage], needs = [need] } = {}) {
  const app = { id: "app", name: "Notes", needs };
  const state = { foundApps: [app, ...services], passes: new Map([[app.id, pass]]), passPresses: new Map() };
  const calls = [];
  const context = vm.createContext({
    state, isOver, missingServices, say: globalThis.say, AbortSignal, BUY_POLL_BUDGET_MS: 900_000,
    foundApp: (id) => state.foundApps.find((row) => row.id === id),
    asHome: (request) => request, newest: () => () => true, hasCopies: () => false,
    shownFound: app.id, closeDetail() {}, render() {},
    paintPass(id) {
      context.view = passView({ pass: state.passes.get(id), press: state.passPresses.get(id) });
    },
    readPass: async () => pass,
    buyPass: async (request) => {
      calls.push(["buy", request.app.id, request.offer]);
      return context.settle();
    },
    settle: () => held,
    installOffer: async (row) => {
      calls.push(["install", row.id]);
      return row.service ? context.bring(row) : { done: true, message: "Notes is installed." };
    },
    bring: () => ({ done: true, asks: true }),
    sayInstalled: (answer, first) => { context.toast = first + answer.message; },
  });
  const queue = src.match(/^  let installations = Promise\.resolve\(\);$/m);
  assert.ok(queue, "the installation queue starts ready");
  vm.runInContext([queue[0], ...["lookAtPass", "buyFoundPass", "installFound", "installOne"].map(bodyOf)].join("\n"), context);
  return { context, calls, app, state, buy: () => context.buyFoundPass(app.id, offer) };
}

test("Install without Buy still brings the service first and names it in the Inbox reminder", async () => {
  const { context, calls, app } = buyer();
  await context.installFound(app.id);
  assert.deepEqual(calls, [["install", "store"], ["install", "app"]]);
  assert.match(context.toast, /Notes is installed\. It uses the service Storage\. Say yes to that in Inbox/);
});

test("a failed app download keeps the reason and names the service request in Inbox", async () => {
  const { context, app } = buyer();
  const install = context.installOffer;
  context.installOffer = (row) => row.service ? install(row) : { failed: true, message: "Download failed." };
  await context.installFound(app.id);
  assert.match(context.toast, /^Download failed\. .*Storage.*Inbox/);
  assert.doesNotMatch(context.toast, /Say yes/);
});

test("Buy explains a waiting service when the app download fails before payment", async () => {
  const { context, buy } = buyer();
  context.settle = () => ({ state: "refused", code: "app_refused", install: { code: "transfer_failed" } });
  await buy();
  assert.match(context.view.text, /did not arrive completely/);
  assert.match(context.view.text, /Storage.*Inbox/);
  assert.match(context.view.text, /Nothing was paid/);
});

test("Buy keeps the Inbox reminder when the buyer declines in Wallet", async () => {
  const { context, buy } = buyer();
  context.settle = () => ({ state: "refused", code: "declined" });
  await buy();
  assert.equal(context.view.text, "You declined this in your wallet. Nothing was paid. The request for Storage is still in Inbox. You can decline it there.");
});

test("a paid app waits for the previous install and continues after it fails", async () => {
  const { context, calls, app, state } = buyer();
  const pending = Promise.withResolvers();
  context.bring = () => pending.promise;
  const first = context.installFound(app.id);
  await Promise.resolve();
  const next = { id: "second", needs: [] };
  state.foundApps.push(next);
  const second = context.installFound(next.id, "You have the pass. ");
  await Promise.resolve();
  assert.deepEqual(calls, [["install", "store"]]);
  pending.reject(new Error("service unavailable"));
  await assert.rejects(first, /service unavailable/);
  await second;
  assert.deepEqual(calls, [["install", "store"], ["install", "second"]]);
  assert.equal(state.foundBusy, "");
});

test("Buy waits for every offered service and ignores a second press while it waits", async () => {
  const search = { id: "index", service: "notes.search" };
  const { context, calls, buy } = buyer({
    needs: [need, { service: search.service, word: "Search" }], services: [storage, search],
  });
  let finish;
  const pending = new Promise((resolve) => { finish = resolve; });
  context.bring = (row) => row === storage ? pending : { done: true };
  const first = buy();
  await buy();
  assert.deepEqual(calls, [["install", "store"]]);
  finish({ done: true, asks: true });
  await first;
  assert.deepEqual(calls, [["install", "store"], ["install", "index"], ["buy", "app", offer], ["install", "app"]]);
  assert.match(context.toast, /It uses the service Storage\. Say yes to that in Inbox/);
});

for (const offered of [false, true]) {
  for (const started of [false, true]) {
    test(`${started ? "Continue before payment" : "Buy"} refuses when a service ${offered ? "fails" : "has no offer"}`, async () => {
      const pass = started ? { state: "buying", mine: true, paid: false, offer } : undefined;
      const { context, calls, state, buy } = buyer({ pass, services: offered ? [storage] : [] });
      context.bring = () => ({ failed: true, message: "Storage failed." });
      await buy();
      assert.deepEqual(calls, offered ? [["install", "store"]] : []);
      const { answer } = state.passPresses.get("app");
      assert.equal(answer.state, "refused");
      assert.equal(answer.code, "app_refused");
      assert.equal(answer.started, started);
      assert.match(context.view.text, offered ? /Storage failed/ : /Storage, and nobody offers it/);
      if (started) {
        assert.equal(context.view.button, "continue");
        assert.match(context.view.text, /Your purchase is kept/);
        assert.doesNotMatch(context.view.text, /Nothing was paid|price was not paid/);
      } else assert.match(context.view.text, /Nothing was paid/);
    });
  }

  test(`paid Continue settles before installation when the service ${offered ? "fails" : "has no offer"}`, async () => {
    const pass = { state: "buying", mine: true, paid: true, offer };
    const { context, calls, state, buy } = buyer({ pass, services: offered ? [storage] : [] });
    context.bring = () => ({ failed: true, message: "Storage failed." });
    await buy();
    assert.deepEqual(calls, offered ? [["buy", "app", offer], ["install", "store"]] : [["buy", "app", offer]]);
    assert.equal(state.passes.get("app"), held);
    assert.equal(context.view.held, true);
    assert.match(context.toast, /^You have the pass\. /);
  });
}

test("an offer that ends while its service arrives clears Buying without starting payment", async () => {
  const search = { id: "index", service: "notes.search" };
  const { context, calls, state, buy } = buyer({
    needs: [need, { service: search.service, word: "Search" }], services: [storage, search],
  });
  context.bring = async () => {
    assert.equal(context.view.button, "wait");
    state.foundApps = [storage, search];
    return { done: true };
  };
  await buy();
  assert.deepEqual(calls, [["install", "store"]]);
  assert.equal(state.passPresses.has("app"), false);
  assert.notEqual(context.view.button, "wait");
});

for (const refreshed of [false, true]) {
  test(`settlement ${refreshed ? "after" : "before"} refresh installs once and keeps the Inbox reminder`, async () => {
    const { context, calls, app, state, buy } = buyer();
    context.settle = () => {
      if (refreshed) state.foundApps = [{ ...app, needs: [{ ...need, here: true }] }];
      return held;
    };
    await buy();
    assert.deepEqual(calls, [["install", "store"], ["buy", "app", offer], ["install", "app"]]);
    assert.match(context.toast, /Notes is installed\. It uses the service Storage\. Say yes to that in Inbox/);
  });
}
