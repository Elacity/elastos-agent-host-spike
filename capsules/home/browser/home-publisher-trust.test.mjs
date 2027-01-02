import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { createPublisherTrustPrompt, publisherTrustPost } from "./home-publisher-trust.js";
import { spoken } from "../../../scripts/words.mjs";

const row = { request_id: "request-1", did: "did:key:full-key", fingerprint: "0123-4567-89ab-cdef", app_name: "<img src=x>" };
const settle = () => new Promise((resolve) => setImmediate(resolve));
function harness() {
  const windowListeners = [];
  const document = {
    activeElement: null,
    defaultView: {
      addEventListener(type, fn) {
        if (type === "keydown") windowListeners.push(fn);
      },
    },
  };
  function node() {
    return {
      hidden: true, disabled: false, textContent: "", children: [], listeners: {}, isConnected: true,
      attributes: new Map(), style: {},
      setAttribute(name, value) { this.attributes.set(name, String(value)); },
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
  let approveHeld = null, waitingHeld = null;
  const calls = [], proofs = [], schedules = [], cleared = [];
  const prompt = createPublisherTrustPrompt({
    document,
    post: async (action, body) => {
      calls.push([action, body]);
      if (action === "waiting") { const seen = data; await waitingHeld; if (postError?.status) throw postError; return seen; }
      if (postError) throw new Error(postError);
      if (action === "approve") await approveHeld;
      if (action === "approve") data = { requests: [], trusted_publishers: [row] };
      if (action === "cancel") data = { ...data, requests: [] };
      if (action === "revoke") data = { ...data, trusted_publishers: data.trusted_publishers.filter((item) => item.did !== body.did) };
      return {};
    },
    stepUp: async (...args) => { proofs.push(args); return getProof(); },
    schedule: (callback) => { schedules.push(callback); return schedules.length; },
    unschedule: (id) => cleared.push(id),
  });
  return { nodes, document, prompt, calls, proofs, schedules, cleared, windowListeners,
    data: (value) => { data = value; },
    holdApprove: (held) => { approveHeld = held; },
    holdWaiting: (held) => { waitingHeld = held; },
    proof: (fn) => { getProof = fn; }, error: (value) => { postError = value; },
    buttons: () => nodes.rows.querySelectorAll("button"),
  };
}
test("Home shows literal app name, fingerprint and full DID; approval waits for the exact passkey intent and offers undo", async () => {
  const h = harness();
  h.prompt.start(); await settle();
  assert.equal(h.nodes.prompt.hidden, false);
  const [name, fingerprint, did] = h.nodes.rows.children[0].children;
  assert.equal(name.children[0].textContent, row.app_name);
  assert.equal(name.children[0].attributes.get("dir"), "auto");
  assert.equal(name.children[0].style.unicodeBidi, "isolate");
  assert.equal(h.windowListeners.length, 1, "publisher keys bind once on the window");
  assert.equal(fingerprint.textContent, `Publisher key: ${row.fingerprint}`);
  assert.equal(did.textContent, row.did);
  let resolve;
  h.proof(() => new Promise((done) => { resolve = done; }));
  h.buttons()[0].click(); h.buttons()[0].click(); await settle();
  assert.equal(h.proofs.length, 1);
  assert.equal(h.proofs[0][0], "home.publisher-trust.approve");
  assert.deepEqual(h.proofs[0][1], { request_id: row.request_id, did: row.did, fingerprint: row.fingerprint });
  assert.equal(Boolean(h.proofs[0][2]?.signal), true, "the passkey question can be aborted");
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

test("an expired request gives the person a next step that also fits Marketplace", async () => {
  const h = harness(); h.prompt.start(); await settle();
  h.error("publisher request is not waiting");
  h.buttons()[0].click(); await settle();
  assert.equal(h.nodes.status.textContent, "This request ended. Start the installation again.");
  h.prompt.stop();
});

test("the card names the key as Marketplace does and needs no terminal", () => {
  const read = (path) => spoken(readFileSync(new URL(path, import.meta.url), "utf8"));
  const [, instructions] = read("./index.html").match(/<p id="home-publisher-trust-instructions">([^<]*)<\/p>/);
  assert.match(instructions, /Compare the publisher key with the one the publisher gave you\. Cancel installs nothing\./);
  assert.doesNotMatch(instructions, /terminal|fingerprint/i);
  assert.match(read("../../marketplace/sealed/src/view/sheets.rs"), /"Publisher key \{\}", offer\.key/);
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
test("undoing an approval first names the installed apps that stop, and keeps it until the second press", async () => {
  const h = harness(); h.data({ requests: [], trusted_publishers: [{ ...row, app_name: undefined, apps: ["notes", "chess\u202e"] }] });
  h.prompt.start(); await settle(); h.nodes.manage.click(); await settle();
  const words = () => h.nodes.rows.querySelectorAll("p").map((line) => line.textContent);
  const revoked = () => h.calls.filter(([action]) => action === "revoke");
  assert.ok(words().includes("Installed: notes, chess\ufffd"), words().join("|"));
  h.buttons()[0].click(); await settle();
  assert.deepEqual(revoked(), [], "one press undid the approval");
  assert.ok(words().includes("These apps stop and do not open until you approve this publisher again: notes, chess\ufffd. Their saved data stays."), words().join("|"));
  assert.deepEqual(h.buttons().map((button) => button.textContent), ["Keep approval", "Undo and stop the apps"]);
  assert.equal(h.document.activeElement, h.buttons()[0], "a second key press keeps the approval");
  // Home's own look at the list leaves the open question alone.
  await h.schedules[0](); assert.equal(h.buttons().length, 2);
  h.buttons()[0].click(); await settle();
  assert.deepEqual(h.buttons().map((button) => button.textContent), ["Undo approval"]);
  assert.deepEqual(revoked(), []);
  h.buttons()[0].click(); await settle(); h.buttons()[1].click(); await settle();
  assert.deepEqual(revoked(), [["revoke", { did: row.did }]]);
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
test("an owner who signed in with a wallet reads that a publisher waits, and closing it sends nothing", async () => {
  const h = harness();
  const sign_in = "Sign in with your passkey to do this.";
  h.data({ requests: [], trusted_publishers: [], sign_in });
  h.prompt.start(); await settle();
  assert.equal(h.nodes.prompt.hidden, false);
  assert.equal(h.nodes.title.textContent, "Approve a publisher");
  assert.equal(h.nodes.copy.textContent, `A publisher is waiting for your answer. ${sign_in}`);
  assert.equal(h.nodes.instructions.hidden, true);
  assert.equal(h.buttons().length, 0, "a wallet session cannot answer");
  h.nodes.dismiss.click(); await settle();
  await h.prompt.refresh();
  assert.equal(h.nodes.prompt.hidden, true, "Home says it once for what waits");
  h.data({ requests: [], trusted_publishers: [], sign_in: null }); await h.prompt.refresh();
  assert.equal(h.nodes.prompt.hidden, true);
  h.data({ requests: [], trusted_publishers: [], sign_in }); await h.prompt.refresh();
  assert.equal(h.nodes.prompt.hidden, false, "a later publisher is announced again");
  h.data({ requests: [], trusted_publishers: [], sign_in: null }); await h.prompt.refresh();
  assert.equal(h.nodes.prompt.hidden, true, "the note ends with the question");
  assert.deepEqual([...new Set(h.calls.map(([action]) => action))], ["waiting"]);
  h.prompt.stop();
});
test("an authority error stops polling and hides saved controls", async () => {
  const h = harness(); h.prompt.start(); await settle();
  h.error(Object.assign(new Error("Guest"), { status: 403 }));
  await h.prompt.refresh();
  assert.deepEqual(h.cleared, [1]);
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
    else h.windowListeners[0]({ key: "Escape" });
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
      this.style = {};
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
    setTimeout,
    clearTimeout,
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

test("a publisher install question shows direction marks as a visible sign", async () => {
  const h = harness();
  h.data({
    requests: [{ ...row, app_name: "invoice_\u202Efdp.exe" }],
    trusted_publishers: [],
  });
  h.prompt.start();
  await settle();
  const isolated = h.nodes.rows.children[0].children[0].children[0];
  assert.equal(isolated.textContent, "invoice_\uFFFDfdp.exe");
  assert.equal(isolated.attributes.get("dir"), "auto");
  assert.equal(isolated.style.unicodeBidi, "isolate");
  assert.equal(isolated.textContent.includes("\u202E"), false);
  h.prompt.stop();
});

test("Escape closes a publisher request while approval is waiting", async () => {
  const h = harness();
  h.prompt.start();
  await settle();
  let release;
  h.proof(() => new Promise((done) => { release = done; }));
  h.buttons()[0].click();
  await settle();
  h.windowListeners[0]({ key: "Escape" });
  assert.equal(h.nodes.prompt.hidden, true, "Escape means no while the passkey is waiting");
  release("late-proof");
  await settle();
  assert.equal(h.calls.some(([action]) => action === "approve"), false, "Escape does not approve the publisher");
  assert.equal(h.calls.some(([action]) => action === "cancel"), true, "Escape tells Home to cancel the open request");
  h.prompt.stop();
});

test("Close during a waiting publisher request cancels it and a late proof is unused", async () => {
  const h = harness();
  h.prompt.start();
  await settle();
  let release;
  h.proof(() => new Promise((done) => { release = done; }));
  h.buttons()[0].click();
  await settle();
  h.nodes.dismiss.disabled = false;
  h.nodes.dismiss.click();
  release("late-proof");
  await settle();
  assert.equal(h.calls.some(([action]) => action === "approve"), false, "Close does not approve the publisher");
  assert.equal(h.calls.some(([action]) => action === "cancel"), true, "Close tells Home to cancel the open request");
  h.prompt.stop();
});

test("a publisher request focuses Cancel and Escape on the window closes it", async () => {
  const h = harness();
  h.document.activeElement = { id: "app-frame" };
  h.prompt.start();
  await settle();
  assert.equal(h.nodes.prompt.hidden, false);
  assert.equal(h.document.activeElement, h.buttons()[1]);
  assert.equal(h.buttons()[1].textContent, "Cancel");
  assert.equal(h.windowListeners.length > 0, true);
  h.windowListeners[0]({ key: "Escape" });
  await settle();
  assert.equal(h.nodes.prompt.hidden, true);
  assert.equal(h.calls.some(([action]) => action === "approve"), false, "Escape does not approve the publisher");
  assert.equal(h.calls.some(([action]) => action === "cancel"), true, "Escape tells Home to cancel the open request");
  h.prompt.stop();
});

for (const late of ["answers", "fails"]) test(`a person switch ends a waiting publisher passkey that ${late} late`, async () => {
  const h = harness();
  h.prompt.start();
  await settle();
  let release;
  h.proof(() => new Promise((done, fail) => {
    release = late === "answers" ? done : () => fail(new Error("Passkey cancelled."));
  }));
  h.buttons()[0].click();
  await settle();
  const signal = h.proofs[0][2].signal;
  elastosSheet.retireAll();
  assert.equal(signal.aborted, true, "the passkey question ends");
  assert.equal(h.nodes.prompt.hidden, true, "the sheet closes");
  // The next person sees their own questions while the old answer is still out.
  h.data({ requests: [{ ...row, request_id: "request-2" }], trusted_publishers: [] });
  h.prompt.start();
  await settle();
  assert.equal(h.nodes.prompt.hidden, false, "the next person's question is not blocked");
  release("late-proof");
  await settle();
  assert.equal(h.nodes.status.textContent, "", "the old answer writes nothing on the new sheet");
  assert.equal(h.calls.some(([action]) => action === "approve"), false, "the late passkey approves nothing");
  assert.equal(h.calls.some(([action]) => action === "cancel"), false, "nobody cancels in the next person's name");
  h.windowListeners[0]({ key: "Escape" });
  await settle();
  assert.deepEqual(h.calls.filter(([action]) => action === "cancel"), [["cancel", { request_id: "request-2" }]],
    "Escape cancels only the question on screen");
  h.prompt.stop();
});

test("Escape after Home approved a publisher says that it is done", async () => {
  const h = harness();
  h.prompt.start();
  await settle();
  let release;
  h.holdApprove(new Promise((done) => { release = done; }));
  h.buttons()[0].click();
  await settle();
  assert.equal(h.calls.some(([action]) => action === "approve"), true);
  h.windowListeners[0]({ key: "Escape" });
  assert.equal(h.nodes.prompt.hidden, true);
  release();
  await settle();
  await settle();
  assert.equal(h.nodes.prompt.hidden, false, "Home opens the sheet with the result");
  assert.equal(h.nodes.status.textContent, "Publisher approved. Use Undo approval to remove this trust.");
  h.prompt.stop();
});

async function escapeDuringApproval() {
  const h = harness();
  h.prompt.start();
  await settle();
  let approved;
  h.holdApprove(new Promise((done) => { approved = done; }));
  h.buttons()[0].click();
  await settle();
  h.windowListeners[0]({ key: "Escape" });
  await settle();
  return { h, approved };
}

test("a person switch while Home lists a late approval shows the next person nothing of it", async () => {
  const { h, approved } = await escapeDuringApproval();
  let listed;
  h.holdWaiting(new Promise((done) => { listed = done; }));
  approved();
  await settle();
  elastosSheet.retireAll();
  listed();
  await settle();
  h.holdWaiting(null);
  h.data({ requests: [], trusted_publishers: [] });
  h.prompt.start();
  await settle();
  assert.equal(h.nodes.status.textContent, "", "the next person does not read the last person's result");
  assert.equal(h.nodes.prompt.hidden, true, "no sheet opens for the next person");
  h.prompt.stop();
});

test("a late approval does not write over the next question under way", async () => {
  const { h, approved } = await escapeDuringApproval();
  h.data({ requests: [{ ...row, request_id: "request-2" }], trusted_publishers: [] });
  await h.prompt.refresh();
  h.proof(() => new Promise(() => {}));
  h.buttons()[0].click();
  await settle();
  approved();
  await settle();
  assert.equal(h.nodes.status.textContent, "Waiting for your answer…");
  h.prompt.stop();
});

test("a late approval is said as done after an earlier error on the sheet", async () => {
  const { h, approved } = await escapeDuringApproval();
  h.error(Object.assign(new Error("Home is unavailable."), { status: 500 }));
  h.nodes.manage.click();
  await settle();
  assert.match(h.nodes.status.textContent, /Home will try again/);
  h.error(null);
  approved();
  await settle();
  await settle();
  assert.equal(h.nodes.status.textContent, "Publisher approved. Use Undo approval to remove this trust.");
  h.prompt.stop();
});

for (const late of [false, true]) test(`a saved approval stays said when the list read fails ${late ? "after Escape" : "on the open sheet"}`, async () => {
  const h = harness();
  h.prompt.start();
  await settle();
  let approved;
  h.holdApprove(new Promise((done) => { approved = done; }));
  h.buttons()[0].click();
  await settle();
  if (late) h.windowListeners[0]({ key: "Escape" });
  h.error(Object.assign(new Error("Home is unavailable."), { status: 500 }));
  approved();
  await settle();
  await settle();
  const done = "Publisher approved. Use Undo approval to remove this trust.";
  assert.equal(h.nodes.prompt.hidden, false);
  assert.equal(h.nodes.status.textContent, `${done} Home is unavailable. Home will try again.`);
  await h.schedules[0]();
  assert.equal(h.nodes.status.textContent, `${done} Home is unavailable. Home will try again.`, "said once, not once for each read");
  h.error(null);
  await h.schedules[0]();
  assert.equal(h.nodes.status.textContent, done, "only the error leaves when Home answers again");
  assert.deepEqual(h.buttons().map((button) => button.textContent), ["Undo approval"]);
  h.windowListeners[0]({ key: "Escape" });
  h.error(Object.assign(new Error("Home is unavailable."), { status: 500 }));
  h.nodes.manage.click();
  await settle();
  assert.equal(h.nodes.status.textContent, "Home is unavailable. Home will try again.", "a closed result does not come back");
  h.prompt.stop();
});

test("a list read that fails does not write over the question under way", async () => {
  const h = harness();
  h.prompt.start();
  await settle();
  let listed;
  h.holdWaiting(new Promise((done) => { listed = done; }));
  const read = h.schedules[0]();
  h.proof(() => new Promise(() => {}));
  h.buttons()[0].click();
  await settle();
  h.error(Object.assign(new Error("Home is unavailable."), { status: 500 }));
  listed();
  await read;
  assert.equal(h.nodes.status.textContent, "Waiting for your answer…");
  h.prompt.stop();
});

test("the last result does not stand beside a later answer that failed", async () => {
  const h = harness();
  h.prompt.start();
  await settle();
  h.buttons()[0].click();
  await settle();
  assert.match(h.nodes.status.textContent, /^Publisher approved/);
  h.error(Object.assign(new Error("Home is unavailable."), { status: 500 }));
  h.buttons()[0].click();
  await settle();
  assert.equal(h.nodes.status.textContent, "Home is unavailable. Home will try again.");
  h.prompt.stop();
});
