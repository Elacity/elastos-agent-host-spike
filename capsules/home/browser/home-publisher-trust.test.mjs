import assert from "node:assert/strict";
import test from "node:test";
import { createPublisherTrustPrompt, publisherTrustPost } from "./home-publisher-trust.js";

const row = { request_id: "request-1", did: "did:key:full-key", fingerprint: "0123-4567-89ab-cdef", app_name: "<img src=x>" };
const settle = () => new Promise((resolve) => setImmediate(resolve));
function harness() {
  const document = { activeElement: null };
  function node() {
    return {
      hidden: true, disabled: false, textContent: "", children: [], listeners: {}, isConnected: true,
      setAttribute() {},
      addEventListener(type, fn) { this.listeners[type] = fn; },
      appendChild(child) { this.children.push(child); },
      replaceChildren() { this.children = []; },
      querySelectorAll(selector) { return this.children.flatMap((child) => [...(child.tag === selector ? [child] : []), ...child.querySelectorAll(selector)]); },
      contains(target) { return this === target || this.children.some((child) => child.contains(target)); },
      querySelector(selector) { return this.querySelectorAll(selector)[0]; },
      focus() { document.activeElement = this; },
      click() { this.listeners.click?.(); },
    };
  }
  const nodes = Object.fromEntries(["prompt", "rows", "status", "dismiss", "manage", "instructions", "title", "copy"].map((key) => [key, node()]));
  nodes.prompt.children = [nodes.rows, nodes.status, nodes.dismiss];
  nodes.dismiss.tag = "button";
  document.querySelector = (selector) => nodes[selector.split("-").at(-1)];
  document.createElement = (tag) => Object.assign(node(), { tag });
  let data = { requests: [row], trusted_publishers: [] };
  let getProof = async () => "fresh-proof";
  let postError = null;
  const calls = [], proofs = [], schedules = [], cleared = [], expired = [];
  const prompt = createPublisherTrustPrompt({
    document,
    onAuthExpired: () => expired.push(true),
    post: async (action, body) => {
      calls.push([action, body]);
      if (action === "waiting") { if (postError?.status) throw postError; return data; }
      if (postError) throw new Error(postError);
      if (action === "approve") data = { requests: [], trusted_publishers: [row] };
      if (action === "cancel") data = { ...data, requests: [] };
      if (action === "revoke") data = { ...data, trusted_publishers: data.trusted_publishers.filter((item) => item.did !== body.did) };
      return {};
    },
    stepUp: async (...args) => { proofs.push(args); return getProof(); },
    schedule: (callback) => { schedules.push(callback); return schedules.length; },
    unschedule: (id) => cleared.push(id),
  });
  return { nodes, document, prompt, calls, proofs, schedules, cleared, expired,
    data: (value) => { data = value; },
    proof: (fn) => { getProof = fn; }, error: (value) => { postError = value; },
    buttons: () => nodes.rows.querySelectorAll("button"),
  };
}
test("Home shows literal app name, fingerprint and full DID; approval waits for the exact passkey intent and offers undo", async () => {
  const h = harness();
  h.prompt.start(); await settle();
  assert.equal(h.nodes.prompt.hidden, false);
  const [name, fingerprint, did] = h.nodes.rows.children[0].children;
  assert.equal(name.textContent, row.app_name);
  assert.equal(fingerprint.textContent, `Fingerprint: ${row.fingerprint}`);
  assert.equal(did.textContent, row.did);
  let resolve;
  h.proof(() => new Promise((done) => { resolve = done; }));
  h.buttons()[0].click(); h.buttons()[0].click(); await settle();
  assert.deepEqual(h.proofs, [["home.publisher-trust.approve", { request_id: row.request_id, did: row.did, fingerprint: row.fingerprint }]]);
  assert.equal(h.calls.some(([action]) => action === "approve"), false);
  resolve("fresh-proof"); await settle();
  assert.deepEqual(h.calls.find(([action]) => action === "approve"), ["approve", { request_id: row.request_id, step_up_token: "fresh-proof" }]);
  assert.equal(h.buttons()[0].textContent, "Undo approval");
  h.buttons()[0].click(); await settle();
  assert.deepEqual(h.calls.find(([action]) => action === "revoke"), ["revoke", { did: row.did }]);
  assert.match(h.nodes.status.textContent, /removed/);
  h.prompt.stop(); assert.deepEqual(h.cleared, [1]);
});
test("a cancelled passkey keeps the request visible for retry or cancel", async () => {
  const h = harness(); h.prompt.start(); await settle();
  h.proof(async () => { throw new Error("Passkey cancelled."); });
  h.buttons()[0].click(); await settle();
  assert.equal(h.calls.some(([action]) => action === "approve"), false);
  assert.match(h.nodes.status.textContent, /Try again or cancel/);
  assert.equal(h.buttons()[0].disabled, false);
  h.buttons()[1].click(); await settle();
  assert.deepEqual(h.calls.find(([action]) => action === "cancel"), ["cancel", { request_id: row.request_id }]);
  h.prompt.stop();
});
test("sign-out cancels a pending proof and stops polling; repeated start owns one timer", async () => {
  const h = harness(); h.prompt.start(); h.prompt.start(); await settle();
  assert.equal(h.schedules.length, 1);
  let resolve; h.proof(() => new Promise((done) => { resolve = done; }));
  h.buttons()[0].click(); await settle(); h.prompt.stop(); resolve("proof"); await settle();
  assert.equal(h.calls.some(([action]) => action === "approve"), false);
  assert.equal(h.nodes.prompt.hidden, true);
});
test("Home sends JSON to the publisher route", async () => {
  const calls = [];
  await publisherTrustPost(async (...args) => calls.push(args))("approve", { request_id: "r" });
  assert.deepEqual(calls, [["/api/home/publisher-trust/approve", { method: "POST", body: '{"request_id":"r"}' }]]);
});

test("an expired request tells the person to request it again in Home", async () => {
  const h = harness(); h.prompt.start(); await settle();
  h.error("publisher request is not waiting");
  h.buttons()[0].click(); await settle();
  assert.equal(h.nodes.status.textContent, "This publisher request ended. Request it again in Home.");
  h.prompt.stop();
});

test("saved approvals stay quiet on load and can be reopened after Close for Undo", async () => {
  const h = harness(); h.data({ requests: [], trusted_publishers: [row] });
  h.prompt.start(); await settle();
  assert.equal(h.nodes.prompt.hidden, true);
  assert.equal(h.nodes.manage.hidden, false);
  h.nodes.manage.click(); await settle();
  assert.equal(h.nodes.prompt.hidden, false);
  assert.equal(h.nodes.instructions.hidden, true);
  h.nodes.dismiss.click(); await h.prompt.refresh();
  assert.equal(h.nodes.prompt.hidden, true);
  h.nodes.manage.click(); await settle();
  h.buttons()[0].click(); await settle();
  assert.equal(h.buttons().length, 0);
  assert.match(h.nodes.status.textContent, /removed/);
  h.prompt.stop();
});
test("cancel after a dismissed empty state removes every stale action", async () => {
  const h = harness(); h.prompt.start(); await settle();
  h.buttons()[1].click(); await settle(); h.nodes.dismiss.click();
  h.data({ requests: [row], trusted_publishers: [] }); await h.prompt.refresh();
  h.buttons()[1].click(); await settle();
  assert.equal(h.buttons().length, 0);
  assert.match(h.nodes.status.textContent, /cancelled/);
  h.prompt.stop();
});
test("the gateway expired-token body stops polling, hides saved controls and reports expiry", async () => {
  const h = harness(); h.prompt.start(); await settle();
  h.error(Object.assign(new Error("Gateway request requires an admitted host and caller"), {
    status: 403, responseBody: "Gateway request requires an admitted host and caller",
  }));
  await h.prompt.refresh();
  assert.deepEqual(h.cleared, [1]);
  assert.deepEqual(h.expired, [true]);
  assert.equal(h.nodes.prompt.hidden, true);
  assert.equal(h.nodes.manage.hidden, true);
});

test("cancel after closing saved approvals restores only the saved Undo control", async () => {
  const h = harness(); h.data({ requests: [], trusted_publishers: [row] });
  h.prompt.start(); await settle(); h.nodes.manage.click(); await settle();
  h.nodes.dismiss.click();
  h.data({ requests: [{ ...row, request_id: "new-request" }], trusted_publishers: [row] });
  await h.prompt.refresh();
  assert.equal(h.buttons().length, 3);
  h.buttons()[1].click(); await settle();
  assert.deepEqual(h.buttons().map((button) => button.textContent), ["Undo approval"]);
  assert.match(h.nodes.status.textContent, /cancelled/);
  h.prompt.stop();
});

for (const close of ["Close", "Escape"]) {
  test(`${close} clears the result before a new request or an empty refresh`, async () => {
    const h = harness(); h.prompt.start(); await settle();
    h.buttons()[0].click(); await settle();
    assert.match(h.nodes.status.textContent, /approved/);
    if (close === "Close") h.nodes.dismiss.click();
    else h.nodes.prompt.listeners.keydown({ key: "Escape" });
    assert.equal(h.nodes.status.hidden, true);
    assert.equal(h.nodes.status.textContent, "");
    h.data({ requests: [], trusted_publishers: [] }); await h.prompt.refresh();
    assert.equal(h.nodes.prompt.hidden, true);
    h.data({ requests: [{ ...row, request_id: "request-2" }], trusted_publishers: [] });
    await h.prompt.refresh();
    assert.equal(h.nodes.prompt.hidden, false);
    assert.equal(h.nodes.status.hidden, true);
    assert.equal(h.nodes.status.textContent, "");
    h.prompt.stop();
  });
}

test("a background poll error leaves a closed panel hidden and keeps polling", async () => {
  const h = harness();
  h.error(Object.assign(new Error("Home is unavailable."), { status: 500 }));
  h.prompt.start(); await settle();
  await h.schedules[0]();
  assert.equal(h.nodes.prompt.hidden, true);
  assert.equal(h.nodes.status.hidden, true);
  assert.equal(h.nodes.status.textContent, "");
  assert.equal(h.document.activeElement, null);
  assert.equal(h.nodes.manage.hidden, false);
  assert.deepEqual(h.cleared, []);
  h.prompt.stop();
});
test("a background poll error shows its message in a panel opened by the person", async () => {
  const h = harness(); h.data({ requests: [], trusted_publishers: [row] });
  h.prompt.start(); await settle();
  h.nodes.manage.click(); await settle();
  const focus = h.document.activeElement;
  h.error(Object.assign(new Error("Home is unavailable."), { status: 500 }));
  await h.schedules[0]();
  assert.equal(h.nodes.prompt.hidden, false);
  assert.equal(h.nodes.status.hidden, false);
  assert.equal(h.nodes.status.textContent, "Home is unavailable. Home will try again.");
  assert.equal(h.document.activeElement, focus);
  h.prompt.stop();
});
test("an explicit open shows a config error, keeps polling and recovers after repair", async () => {
  const h = harness();
  h.error(Object.assign(new Error("Check config.toml and its lock."), { status: 500 }));
  h.prompt.start(); await settle();
  h.nodes.manage.click(); await settle();
  assert.equal(h.nodes.prompt.hidden, false);
  assert.match(h.nodes.status.textContent, /Check config.toml.*Home will try again/);
  assert.deepEqual(h.cleared, []);
  h.nodes.dismiss.click(); await h.schedules[0]();
  assert.equal(h.nodes.prompt.hidden, true);
  assert.deepEqual(h.cleared, []);
  h.nodes.manage.click(); await settle();
  // Explicit reopen retries, including a persistent error.
  assert.equal(h.nodes.manage.hidden, false);
  assert.equal(h.nodes.prompt.hidden, false);
  assert.match(h.nodes.status.textContent, /Check config.toml/);
  h.error(null); h.data({ requests: [row], trusted_publishers: [] });
  await h.schedules[0]();
  assert.equal(h.nodes.prompt.hidden, false);
  assert.equal(h.nodes.status.textContent, "");
  assert.equal(h.buttons()[0].textContent, "Trust publisher");
  h.prompt.stop();
});
test("approve presents the Home token captured before the passkey ceremony", async () => {
  // Drives the real shell-auth wiring on a stub page: a session refresh while
  // the passkey prompt is open rotates the current Home token, and the card
  // must still present the token the step-up begin bound to.
  const settleFully = async () => { for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve)); };
  class StubNode {
    constructor() {
      this.hidden = true; this.disabled = false; this.textContent = ""; this.tag = "";
      this.dataset = {}; this.children = []; this.listeners = {}; this.isConnected = true;
      this.classList = { add() {}, remove() {}, toggle() {}, contains: () => false };
    }
    setAttribute() {}
    addEventListener(type, fn) { this.listeners[type] = fn; }
    appendChild(child) { this.children.push(child); }
    replaceChildren() { this.children = []; }
    querySelectorAll(selector) {
      return this.children.flatMap((child) => [...(child.tag === selector ? [child] : []), ...child.querySelectorAll(selector)]);
    }
    querySelector(selector) { return this.querySelectorAll(selector)[0]; }
    contains(target) { return this === target || this.children.some((child) => child.contains(target)); }
    focus() { document.activeElement = this; }
    click() { this.listeners.click?.(); }
  }
  const elements = new Map();
  const element = (selector) => {
    if (!elements.has(selector)) elements.set(selector, new StubNode());
    return elements.get(selector);
  };
  globalThis.document = {
    activeElement: null,
    querySelector: (selector) => element(selector),
    createElement: (tag) => Object.assign(new StubNode(), { tag }),
  };
  globalThis.window = {
    PublicKeyCredential: function PublicKeyCredential() {},
    sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    setInterval: () => 7,
    clearInterval() {},
    // Home's wallet sign-in modules listen for wallet announcements when they load.
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() {},
    atob, btoa,
  };
  const credentials = {};
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { credentials } });
  const routes = {}, requests = [];
  globalThis.fetch = async (url, init = {}) => {
    requests.push({ url, body: init.body ? JSON.parse(init.body) : null, headers: init.headers || {} });
    const { status = 200, body = {} } = await routes[url]();
    return {
      ok: status >= 200 && status < 300, status, statusText: status === 403 ? "Forbidden" : "",
      text: async () => JSON.stringify(body), json: async () => body,
    };
  };
  routes["/api/home/publisher-trust/waiting"] = () => ({ body: { requests: [row], trusted_publishers: [] } });
  routes["/api/home/cli-mint/waiting"] = () => ({ body: { schema: "elastos.home.cli-mint.waiting.result/v1", requests: [] } });
  routes["/api/auth/passkey-step-up/begin"] = () => ({
    body: { schema: "elastos.auth.passkey-step-up.begin.result/v1", ceremony_id: "step-up-1", options: { publicKey: { challenge: "AA" } } },
  });
  routes["/api/auth/passkey-step-up/complete"] = () => ({ body: { schema: "elastos.auth.passkey-step-up.complete.result/v1", step_up_token: "proof-1" } });
  routes["/api/home/publisher-trust/approve"] = () => ({ body: {} });

  const shellAuth = await import("./shell-auth.js");
  shellAuth.setHomeAuthorityToken("token-before");
  shellAuth.startHomeCliMintWatch(); await settleFully();
  const trustButton = element("#home-publisher-trust-rows").querySelector("button");
  assert.equal(trustButton.textContent, "Trust publisher");
  let release;
  credentials.get = () => new Promise((done) => { release = done; });
  trustButton.click(); await settleFully();
  assert.equal(requests.some((request) => request.url === "/api/auth/passkey-step-up/begin"), true);
  shellAuth.setHomeAuthorityToken("token-after"); // refreshHomeSession rotates the token mid-ceremony
  release({
    id: "AQ", rawId: new Uint8Array([1]).buffer, type: "public-key",
    response: { clientDataJSON: new Uint8Array([2]).buffer, authenticatorData: new Uint8Array([3]).buffer, signature: new Uint8Array([4]).buffer, userHandle: null },
  });
  await settleFully();
  const begin = requests.find((request) => request.url === "/api/auth/passkey-step-up/begin");
  const approve = requests.find((request) => request.url === "/api/home/publisher-trust/approve");
  assert.equal(begin.headers["x-elastos-home-token"], "token-before");
  assert.equal(approve.headers["x-elastos-home-token"], "token-before");
  assert.deepEqual(approve.body, { request_id: row.request_id, step_up_token: "proof-1" });
  assert.equal(element("#home-publisher-trust-status").textContent, "Publisher approved. Use Undo approval to remove this trust.");
  shellAuth.stopHomeCliMintWatch();
});

test("owner policy refusal stops publisher polling and keeps owner controls hidden without expiring Home", async () => {
  const h = harness(); h.prompt.start(); await settle();
  h.error(Object.assign(new Error("admin passkey required"), { status: 403, responseBody: '{"error":"admin passkey required"}' }));
  await h.prompt.refresh();
  assert.deepEqual(h.cleared, [1]);
  assert.deepEqual(h.expired, []);
  assert.equal(h.nodes.manage.hidden, true);
  assert.equal(h.nodes.prompt.hidden, true);
});

test("stop resets controls and stale passkey completion cannot unlock a new session action", async () => {
  const h = harness(); h.prompt.start(); await settle();
  let oldProof; h.proof(() => new Promise((resolve) => { oldProof = resolve; }));
  h.buttons()[0].click(); await settle();
  assert.equal(h.nodes.dismiss.disabled, true);
  h.prompt.stop();
  assert.equal(h.nodes.dismiss.disabled, false);
  h.prompt.start(); await settle();
  assert.equal(h.nodes.manage.hidden, false);
  let newProof; h.proof(() => new Promise((resolve) => { newProof = resolve; }));
  h.buttons()[0].click(); await settle();
  oldProof("old-proof"); await settle();
  assert.equal(h.nodes.dismiss.disabled, true);
  assert.equal(h.buttons()[0].disabled, true);
  h.buttons()[0].click(); await settle();
  assert.equal(h.proofs.length, 2, "new action stays busy after the old promise settles");
  newProof("new-proof"); await settle();
  assert.equal(h.nodes.dismiss.disabled, false);
  assert.equal(h.calls.filter(([action]) => action === "approve").length, 1);
  h.prompt.stop();
});
