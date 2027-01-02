import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

class FakeNode {
  constructor(tag) {
    Object.assign(this, { tag, children: [], dataset: {}, listeners: {}, attributes: {}, hidden: false, disabled: false,
      textContent: "", className: "", classList: { add() {} } });
  }
  append(...nodes) { this.children.push(...nodes); }
  replaceChildren(...nodes) { this.children = [...nodes]; }
  setAttribute(name, value) { this.attributes[name] = value; }
  addEventListener(type, fn, options) {
    (this.listeners[type] ||= []).push(fn);
    options?.signal?.addEventListener("abort", () => this.removeEventListener(type, fn), { once: true });
  }
  removeEventListener(type, fn) { this.listeners[type] = this.listeners[type].filter(item => item !== fn); }
  toggleAttribute(name, on) { if (on) this.setAttribute(name, ""); else delete this.attributes[name]; }
  querySelectorAll() { return []; }
  contains(node) { return node === this || this.children.some(child => child instanceof FakeNode && child.contains(node)); }
  querySelector() { return null; }
  cloneNode() { return new FakeNode(this.tag); }
  focus() {}
  all() { return [this, ...this.children.flatMap(child => child instanceof FakeNode ? child.all() : [])]; }
}

test("switching tabs during Get keeps the preparation result", async (t) => {
  const source = readFileSync(new URL("../capsules/_shared/model-management.js", import.meta.url), "utf8");
  for (const copy of ["../scripts/fixtures/former-pages/marketplace/browser", "home/browser/settings"]) {
    assert.equal(readFileSync(new URL(`../capsules/${copy}/model-management.js`, import.meta.url), "utf8"), source);
  }
  const cid = `bafybei${"a".repeat(52)}`;
  const absent = { admitted: false, kept: false, dispatch_ready: false, offer_id: null, preparation: null };
  const preparing = { operation_id: "op-get", cid, state: "preparing", total_bytes: 1000, completed_bytes: 0,
    cancel_requested: false, admitted: false, activation_pending: false, failure_class: null };
  const manifest = JSON.parse(readFileSync(new URL("../capsules/marketplace/sealed/capsule.json", import.meta.url), "utf8"));
  const interfaces = manifest.interfaces.map(iface => ({ capsule: manifest.name, interface: iface,
    bindings: iface.methods.map(method => ({ method: method.id, executable: true })) }));
  let releaseUse;
  const useGate = new Promise(resolve => { releaseUse = resolve; });
  const requests = [];
  const fetch = async (path, init) => {
    const body = init.body ? JSON.parse(init.body) : null;
    requests.push({ path, method: body?.method });
    if (path === "/api/capsules/catalog") {
      return { ok: true, text: async () => JSON.stringify({ schema: "elastos.capsules.catalog/v1", model_catalog_state: "verified",
        capsules: [{ source: "signed-model-catalog", cid, role: "content", installed: false, launchable: false,
          title: "Fixture model", publisher_did: "did:fixture:publisher", signature_state: "catalog-signature-verified",
          content_size_bytes: 1000, model_memory_fit: "fits", model_runtime: absent }] }) };
    }
    if (path === "/api/capsules/interfaces") {
      return { ok: true, text: async () => JSON.stringify({ interfaces }) };
    }
    if (body?.method === "content.status") {
      return { ok: true, text: async () => JSON.stringify({ schema: "elastos.capsules.invoke-result/v1", status: "ok",
        capsule: body.capsule, interface: body.interface, method: body.method, request_id: body.request_id,
        output: { ...absent, kept: true, ...preparing, completed_bytes: 500 } }) };
    }
    if (body?.method === "content.use") {
      await useGate;
      return { ok: true, text: async () => JSON.stringify({ schema: "elastos.capsules.invoke-result/v1", status: "ok",
        capsule: body.capsule, interface: body.interface, method: body.method, request_id: body.request_id,
        output: { admitted: false, kept: true, dispatch_ready: false, offer_id: null, ...preparing } }) };
    }
    throw new Error(`unexpected ${path} ${body?.method}`);
  };
  const pageWindow = { addEventListener() {}, removeEventListener() {} };
  let nextPoll;
  const page = { window: pageWindow, fetch,
    document: { hidden: false, activeElement: null, createElement: tag => new FakeNode(tag), createTextNode: value => value,
      addEventListener() {}, removeEventListener() {} },
    crypto: { randomUUID: () => "request-1" },
    setTimeout: (fn, ms) => { if (ms < 35000) nextPoll = fn; return 1; }, clearTimeout() {} };
  for (const [key, value] of Object.entries(page)) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true, writable: true });
    t.after(() => { if (previous) Object.defineProperty(globalThis, key, previous); else delete globalThis[key]; });
  }
  await import("../capsules/_shared/model-management.js");
  const flush = async () => { for (let i = 0; i < 20; i++) await new Promise(resolve => setImmediate(resolve)); };
  const root = new FakeNode("ul"), actionsRoot = new FakeNode("span");
  const models = pageWindow.ElastosModelManagement.create({ root, capsule: "marketplace", token: "tok", cid, compact: true,
    actionsRoot, buttonClass: "secondary", primaryButtonClass: "primary", onReadyOpen() {} });
  models.setVisible(true);
  await flush();
  const get = actionsRoot.all().find(node => node.dataset.modelControl === "use");
  assert.ok(get);
  get.listeners.click[0]();
  await flush();
  models.setVisible(false);
  models.setVisible(true);
  await flush();
  releaseUse();
  await flush();
  const text = [...root.all(), ...actionsRoot.all()].map(node => node.textContent).join(" ");
  assert.match(text, /Getting the model/);
  assert.equal(actionsRoot.all().some(node => node.dataset.modelControl === "cancel"), true);
  assert.equal(requests.filter(r => r.method === "content.use").length, 1);
  const cancel = () => actionsRoot.all().find(node => node.dataset.modelControl === "cancel");
  const held = cancel();
  actionsRoot.querySelector = selector => selector === ":active" ? held : null;
  await nextPoll();
  assert.equal(cancel() === held, true, "a status reply replaced Stop during a press");
  actionsRoot.querySelector = () => null;
  await nextPoll();
  assert.equal(cancel() === held, false, "the new status is painted on release");
  assert.match(root.all().map(node => node.textContent).join(" "), /50%/);
});
