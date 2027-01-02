import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

class FakeNode {
  constructor(tag) {
    Object.assign(this, {
      tag, children: [], dataset: {}, listeners: {}, attributes: {}, hidden: false, disabled: false,
      textContent: "", className: "", classList: { add() {} }, tabIndex: 0, ownerDocument: null, parentElement: null,
    });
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
  text() {
    return [this.textContent, ...this.children.map(child => child instanceof FakeNode ? child.text() : String(child))].join(" ");
  }
  click() { for (const fn of this.listeners.click || []) fn(); }
}

test("A failed Remove that is not a busy model does not tell the person to stop Assistant", async (t) => {
  const source = readFileSync(new URL("../capsules/_shared/model-management.js", import.meta.url), "utf8");
  for (const copy of ["../scripts/fixtures/former-pages/marketplace/browser", "home/browser/settings"]) {
    assert.equal(readFileSync(new URL(`../capsules/${copy}/model-management.js`, import.meta.url), "utf8"), source);
  }
  const cid = `bafybei${"a".repeat(52)}`;
  const preparation = {
    operation_id: "op-1", cid, state: "admitted", total_bytes: 1000, completed_bytes: 1000,
    cancel_requested: false, admitted: true, activation_pending: false, failure_class: null,
  };
  const runtime = { admitted: true, kept: false, dispatch_ready: true, offer_id: `model:${"a".repeat(64)}`, preparation };
  const manifest = JSON.parse(readFileSync(new URL("../capsules/system/capsule.json", import.meta.url), "utf8"));
  const interfaces = manifest.interfaces.map(iface => ({
    capsule: manifest.name, interface: iface,
    bindings: iface.methods.map(method => ({ method: method.id, executable: true })),
  }));
  const requests = [];
  let reclaimCode = "preparation_unavailable";
  const answer = (path, body) => {
    if (path === "/api/capsules/catalog") {
      return {
        schema: "elastos.capsules.catalog/v1", model_catalog_state: "verified",
        capsules: [{
          source: "signed-model-catalog", cid, role: "content", installed: false, launchable: false,
          title: "Fixture model", publisher_did: "did:fixture:publisher", signature_state: "catalog-signature-verified",
          content_size_bytes: 1000, model_memory_fit: "fits", model_runtime: runtime,
        }],
      };
    }
    if (path === "/api/capsules/interfaces") return { interfaces };
    if (body.method === "content.reclaim") {
      return {
        schema: "elastos.capsules.invoke-result/v1", status: "error", capsule: body.capsule,
        interface: body.interface, method: body.method, request_id: body.request_id,
        code: reclaimCode, message: "private",
      };
    }
    return {
      schema: "elastos.capsules.invoke-result/v1", status: "ok", capsule: body.capsule,
      interface: body.interface, method: body.method, request_id: body.request_id, output: runtime,
    };
  };
  const fetch = async (path, init) => {
    const body = init.body ? JSON.parse(init.body) : null;
    requests.push({ path, method: body?.method, code: reclaimCode });
    const result = answer(path, body);
    const failed = result.status === "error";
    return { ok: !failed, status: failed ? 409 : 200, text: async () => JSON.stringify(result) };
  };
  const pageWindow = { addEventListener() {}, removeEventListener() {} };
  const document = {
    hidden: false, activeElement: null,
    createElement: tag => {
      const node = new FakeNode(tag);
      node.ownerDocument = document;
      return node;
    },
    createTextNode: value => value,
    addEventListener() {}, removeEventListener() {},
  };
  const page = {
    window: pageWindow, fetch, document,
    crypto: { randomUUID: () => `request-${requests.length}` },
    setTimeout, clearTimeout,
  };
  for (const [key, value] of Object.entries(page)) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true, writable: true });
    t.after(() => { if (previous) Object.defineProperty(globalThis, key, previous); else delete globalThis[key]; });
  }
  await import("../capsules/_shared/model-management.js");
  const flush = async () => { for (let i = 0; i < 30; i++) await new Promise(resolve => setImmediate(resolve)); };
  const host = document.createElement("div");
  const root = document.createElement("div");
  root.parentElement = host;
  const models = pageWindow.ElastosModelManagement.create({
    root, capsule: "system", token: "tok", cid, compact: false, announceRoot: host,
  });
  models.setVisible(true);
  await flush();
  const click = label => {
    const button = root.all().find(node => node.tag === "button" && node.textContent === label);
    assert.ok(button, label);
    button.click();
  };
  click("Remove from this Home");
  await flush();
  click("Remove now");
  await flush();
  const shown = root.text();
  assert.equal(shown.includes("The model is busy. Wait for it to finish or stop your current reply in Assistant. Then select Remove from this Home again."), false, shown);
  assert.equal(shown.includes("Model action could not be confirmed. Refresh to check its status."), true, shown);

  reclaimCode = "model_busy";
  models.setVisible(false);
  models.setVisible(true);
  await flush();
  click("Remove from this Home");
  await flush();
  click("Remove now");
  await flush();
  const busy = root.text();
  assert.equal(busy.includes("The model is busy. Wait for it to finish or stop your current reply in Assistant. Then select Remove from this Home again."), true, busy);
});
