import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { spoken } from "./words.mjs";

const read = path => spoken(readFileSync(new URL(`../${path}`, import.meta.url), "utf8"));
function fn(source, name) {
  const plain = source.indexOf(`function ${name}(`);
  assert.ok(plain >= 0, name);
  const start = source.slice(plain - 6, plain) === "async " ? plain - 6 : plain;
  return source.slice(start, source.indexOf("\n}", plain) + 2);
}
// A function nested in an app's boot closure, two spaces in.
function inner(source, name) {
  const plain = source.indexOf(`  function ${name}(`);
  const asyncStart = source.indexOf(`  async function ${name}(`);
  const start = asyncStart >= 0 ? asyncStart : plain;
  assert.ok(start >= 0, name);
  return source.slice(start, source.indexOf("\n  }\n", start) + 4);
}
function fixture() {
  const requests = [], clips = [];
  let options;
  const window = { location: { hash: "#home_token=old", search: "?home_origin=https://home.fixture" }, top: {},
    setTimeout, clearTimeout };
  const context = vm.createContext({ window, URLSearchParams, Headers, AbortController,
    document: { getElementById: () => ({}), querySelector: () => ({}) },
    createHomeNavigationClient(value) { options = value; return {}; },
    createHomeClipboardClient(value) {
      const clip = { token: value.homeToken, retired: false, start() {}, setHomeToken(token) { this.token = token; }, teardown() { this.retired = true; } };
      clips.push(clip); return clip;
    },
    fetch: async (path, options) => {
      requests.push({ path, token: new Headers(options.headers).get("x-elastos-home-token"), body: options.body });
      return { ok: true, status: 200, headers: new Headers({ "content-type": "application/json" }),
        text: async () => '{"status":"ok"}', json: async () => ({ status: "ok" }) };
    },
    sharedFileName: value => value || "", readText: value => value || "",
  });
  return { context, requests, clips, renew() { assert.ok(options?.onHomeToken); options.onHomeToken("fresh"); } };
}

test("Assistant requests, Studio and token listeners receive the replacement", async () => {
  const f = fixture(), source = read("scripts/fixtures/former-pages/assistant/browser/harness-host.js");
  vm.runInContext(source.slice(source.indexOf("let homeToken"), source.indexOf("/* ---- shell-core")).replaceAll("export ", ""), f.context);
  vm.runInContext(fn(source, "fetchJson"), f.context);
  f.context.homeOrigin = () => "https://home.fixture";
  vm.runInContext(fn(source, "getHomeGuiLaunchToken"), f.context);
  const app = read("scripts/fixtures/former-pages/assistant/browser/home-agent.js");
  vm.runInContext(app.slice(app.indexOf("const clipboardOptions"), app.indexOf("/* A copy Home")), f.context);
  const modes = read("scripts/fixtures/former-pages/assistant/browser/assistant-modes.js");
  Object.assign(f.context, {
    controllers: new Map(), structuredClone, URL, location: { href: "https://home.fixture/apps/assistant/" },
    createAssistantApp: options => ({ ...options, initialize() {} }),
  });
  vm.runInContext(inner(modes, "controllerFor"), f.context);
  const studio = f.context.controllerFor({ id: "studio-session" });
  assert.equal(studio.getHomeToken(), "old");
  let observed; f.context.onHomeTokenChanged(token => { observed = token; });
  await f.context.fetchJson("/assistant"); f.renew(); await f.context.fetchJson("/assistant");
  assert.equal(studio.getHomeToken(), "fresh");
  assert.deepEqual(f.requests.map(r => r.token), ["old", "fresh"]);
  assert.equal(observed, "fresh");
  assert.equal(f.clips[0].token, "fresh");
  assert.equal(f.clips[0].retired, false);
});

test("Library requests read the renewed state and replace Clipboard authority", async () => {
  const f = fixture(), source = read("scripts/fixtures/former-pages/library/browser/src/app.js");
  vm.runInContext('const state = { homeToken: "old", mode: "browse" }; const queryParams = new URLSearchParams(window.location.search);', f.context);
  f.context.creatorHandoffQueryWithinHomeBounds = query => query;
  vm.runInContext(
    read("scripts/fixtures/former-pages/library/browser/src/api.js")
      .replace(/^import\s+[\s\S]*?;\n+/gm, "")
      .replaceAll("export ", ""),
    f.context,
  );
  vm.runInContext(source.slice(source.indexOf('    const homeOrigin ='), source.indexOf('    const elements =')), f.context);
  await vm.runInContext('runtimeProviderApi("read", {})', f.context);
  f.renew();
  await vm.runInContext('runtimeProviderApi("write", { text: "saved" })', f.context);
  assert.deepEqual(f.requests.map(r => r.token), ["old", "fresh"]);
  assert.equal(f.clips.length, 1); assert.equal(f.clips[0].retired, false); assert.equal(f.clips[0].token, "fresh");
});

test("Creator requests name the opening of its tab", async () => {
  const f = fixture(), source = read("capsules/creator/browser/creator.js");
  f.context.tab = { opening: "tab-one" };
  const start = source.indexOf("  const homeToken = tab ? tab.opening");
  vm.runInContext(source.slice(start, source.indexOf("\n  const els = {", start)), f.context);
  vm.runInContext(inner(source, "providerApiEnvelope"), f.context);
  await f.context.providerApiEnvelope("status", {});
  assert.deepEqual(f.requests.map(r => r.token), ["tab-one"]);
});

test("Marketplace requests and content reads use the replacement token", async () => {
  const f = fixture(), source = read("scripts/fixtures/former-pages/marketplace/browser/marketplace.js");
  const readers = [];
  f.context.createContentReader = ({ token }) => {
    const reader = { token, setToken(value) { this.token = value; } };
    readers.push(reader); return reader;
  };
  // An open model detail (marketplace.js `detailModels`) is renewed as well.
  f.context.detailModels = { token: "old", setToken(value) { this.token = value; } };
  const start = source.indexOf("  const params = new URLSearchParams(window.location.search);");
  vm.runInContext(source.slice(start, source.indexOf("\n  const state = {", start)), f.context);
  vm.runInContext(inner(source, "postObjectProvider"), f.context);
  await f.context.postObjectProvider("status", {}); f.renew(); await f.context.postObjectProvider("status", {});
  assert.deepEqual(f.requests.map(r => r.token), ["old", "fresh"]);
  assert.equal(readers.length, 1); assert.equal(readers[0].token, "fresh");
  assert.equal(f.context.detailModels.token, "fresh");
});

// Just enough DOM for the shared model controller's compact view.
class FakeNode {
  constructor(tag) {
    Object.assign(this, { tag, children: [], dataset: {}, listeners: {}, attributes: {}, hidden: false, disabled: false,
      textContent: "", className: "", classList: { add() {} } });
  }
  append(...nodes) { this.children.push(...nodes); }
  replaceChildren(...nodes) { this.children = [...nodes]; }
  setAttribute(name, value) { this.attributes[name] = value; }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  contains(node) { return node === this || this.children.some(child => child instanceof FakeNode && child.contains(node)); }
  querySelector() { return null; }
  cloneNode() { return new FakeNode(this.tag); }
  focus() {}
  all() { return [this, ...this.children.flatMap(child => child instanceof FakeNode ? child.all() : [])]; }
}

test("An open Marketplace model detail keeps its operation and sends the replacement token", async (t) => {
  const source = read("capsules/_shared/model-management.js");
  for (const copy of ["../scripts/fixtures/former-pages/marketplace/browser", "home/browser/settings"]) assert.equal(read(`capsules/${copy}/model-management.js`), source);
  const cid = `bafybei${"a".repeat(52)}`;
  const preparation = { operation_id: "op-1", cid, state: "preparing", total_bytes: 1000, completed_bytes: 100,
    cancel_requested: false, admitted: false, activation_pending: false, failure_class: null };
  const manifest = JSON.parse(read("capsules/marketplace/sealed/capsule.json"));
  const interfaces = manifest.interfaces.map(iface => ({ capsule: manifest.name, interface: iface,
    bindings: iface.methods.map(method => ({ method: method.id, executable: true })) }));
  const requests = [], timers = [];
  const answer = (path, body) => {
    if (path === "/api/capsules/catalog") return { schema: "elastos.capsules.catalog/v1", model_catalog_state: "verified",
      capsules: [{ source: "signed-model-catalog", cid, role: "content", installed: false, launchable: false,
        title: "Fixture model", publisher_did: "did:fixture:publisher", signature_state: "catalog-signature-verified",
        content_size_bytes: 1000, model_memory_fit: "fits",
        model_runtime: { admitted: false, kept: false, dispatch_ready: false, offer_id: null, preparation } }] };
    if (path === "/api/capsules/interfaces") return { interfaces };
    const state = body.method === "content.cancel"
      ? { ...preparation, cancel_requested: true } : { ...preparation, completed_bytes: 500 };
    return { schema: "elastos.capsules.invoke-result/v1", status: "ok", capsule: body.capsule, interface: body.interface,
      method: body.method, request_id: body.request_id,
      output: { admitted: false, kept: false, dispatch_ready: false, offer_id: null, ...state } };
  };
  const fetch = async (path, init) => {
    const body = init.body ? JSON.parse(init.body) : null;
    requests.push({ path, token: init.headers["x-elastos-home-token"], method: body?.method, input: body?.input });
    return { ok: true, text: async () => JSON.stringify(answer(path, body)) };
  };
  const pageWindow = { addEventListener() {}, removeEventListener() {} };
  // The shared file is an ES module, so it is imported over these page fakes
  // (as scripts/model-preparation-failure-smoke.mjs does) rather than run as a
  // classic script; the fakes are put back when the test ends.
  const page = { window: pageWindow, fetch,
    document: { hidden: false, activeElement: null, createElement: tag => new FakeNode(tag), createTextNode: value => value,
      addEventListener() {}, removeEventListener() {} },
    crypto: { randomUUID: () => `request-${requests.length}` },
    setTimeout: (fn, delay) => timers.push({ fn, delay, cleared: false }),
    clearTimeout: id => { if (timers[id - 1]) timers[id - 1].cleared = true; } };
  for (const [key, value] of Object.entries(page)) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true, writable: true });
    t.after(() => { if (previous) Object.defineProperty(globalThis, key, previous); else delete globalThis[key]; });
  }
  await import("../capsules/_shared/model-management.js");
  const flush = async () => { for (let i = 0; i < 20; i++) await new Promise(resolve => setImmediate(resolve)); };
  const root = new FakeNode("ul"), actionsRoot = new FakeNode("span");
  const models = pageWindow.ElastosModelManagement.create({ root, capsule: "marketplace", token: "old", cid, compact: true,
    actionsRoot, buttonClass: "secondary", primaryButtonClass: "primary", onReadyOpen() {} });
  models.setVisible(true);
  await flush();
  assert.deepEqual(requests.map(r => [r.path, r.token]),
    [["/api/capsules/catalog", "old"], ["/api/capsules/interfaces", "old"]]);

  // Home renews the frame while the detail stays open on a running Get.
  models.setToken("fresh");
  const poll = timers.filter(timer => !timer.cleared && timer.delay === 1500).at(-1);
  assert.ok(poll);
  poll.fn(); await flush();
  assert.deepEqual(requests.slice(2).map(r => [r.method, r.token, r.input.operation_id]),
    [["content.status", "fresh", "op-1"]]);
  const stop = actionsRoot.all().find(node => node.dataset.modelControl === "cancel");
  assert.ok(stop); assert.equal(stop.disabled, false);
  stop.listeners.click[0](); await flush();
  assert.deepEqual(requests.slice(3).map(r => [r.method, r.token, r.input.operation_id]),
    [["content.cancel", "fresh", "op-1"]]);
  // The operation continued in place: the catalog was read once.
  assert.equal(requests.filter(r => r.path === "/api/capsules/catalog").length, 1);
  await t.test("Model controls require an exact local or legacy capsule resource", async () => {
    const methods = manifest.interfaces.flatMap(i => i.methods).filter(m => m.id.startsWith("content."));
    const cancel = () => actionsRoot.all().find(node => node.dataset.modelControl === "cancel");
    for (const resource of ["", "localhost://CAPSULES/*", "elastos://Capsules/*", "localhost://capsulesApp/*",
      "localhost://capsuless/*", "localhost://capsules/*?", "elastos://capsules/*#", "localhost://capsules//*",
      "localhost://./capsules/*", "elastos://capsules/../*", "localhost://[::1]/*", { "localhost://capsules/*": true }]) {
      methods[0].resource = resource;
      await models.refresh();
      assert.equal(cancel(), undefined);
      assert.ok(root.all().some(n => n.textContent === "Models are unavailable. Check your connection and trusted catalog, then retry."));
    }
    for (const method of methods) method.resource = "elastos://capsules/*";
    await models.refresh();
    assert.equal(cancel().disabled, false);
  });
  models.destroy();
});

test("Only Home's exact proactive request reaches Browser's renewal adapter", () => {
  const source = read("capsules/browser/browser/browser.js");
  const start = source.indexOf('window.addEventListener("message", (event) => {');
  let receive, renewals = 0;
  const top = {};
  const context = vm.createContext({ window: { top, addEventListener(type, callback) { receive = callback; } },
    homeParentOrigin: "https://home.fixture", launchToken: "browser-old", requestHomeRelaunch() { renewals++; } });
  vm.runInContext(source.slice(start, source.indexOf("  if (isHomeBrowserWindowCloseRequest", start)) + "});", context);
  const data = { type: "elastos.home.authority.request/v1", homeToken: "browser-old" };
  receive({ data, source: {}, origin: "https://home.fixture" });
  receive({ data, source: top, origin: "https://evil.fixture" });
  receive({ data: { ...data, homeToken: "other" }, source: top, origin: "https://home.fixture" });
  assert.equal(renewals, 0);
  receive({ data, source: top, origin: "https://home.fixture" });
  assert.equal(renewals, 1);
});
