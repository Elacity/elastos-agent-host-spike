import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const HOME = "home-authority-token";
const DID = "did:key:z6MkOwner";
const APP = "hello";
const FINGERPRINT = "abcd-ef01-2345-6789";
const CID = "bafyvalidstagedcid";
const HELLO = "Hello from Bus v2";
const GRANT = "internal-grant-token";
const PROOF = "passkey-proof";

test("a passkey owner trusts a publisher, starts a staged capsule, and sees Hello with no token exported", async () => {
  const html = readFileSync(new URL("./index.html", import.meta.url), "utf8");
  assert.match(html, /Closing this panel leaves the resident running/);
  assert.match(html, /Ctrl\+C/);
  assert.match(html, /id="home-publisher-trust-did"/);
  assert.match(html, /id="home-publisher-trust-cid"/);
  assert.equal(html.includes(">Stop<"), false);

  const previous = {
    document: globalThis.document,
    fetch: globalThis.fetch,
    window: globalThis.window,
    navigator: globalThis.navigator,
    random: crypto.getRandomValues,
  };
  const sizes = [];
  crypto.getRandomValues = (bytes) => {
    sizes.push(bytes.length);
    return previous.random.call(crypto, bytes);
  };
  const elements = new Map();
  function node() {
    return {
      hidden: true, disabled: false, textContent: "", value: "", tag: "", attrs: {},
      children: [], listeners: {}, isConnected: true, classList: { add() {}, remove() {}, toggle() {}, contains: () => false },
      dataset: {},
      setAttribute(name, value) { this.attrs[name] = value; },
      getAttribute(name) { return this.attrs[name]; },
      addEventListener(type, fn) { this.listeners[type] = fn; },
      appendChild(child) { this.children.push(child); },
      replaceChildren() { this.children = []; },
      querySelectorAll(selector) {
        return this.children.flatMap((child) => [
          ...(child.tag === selector ? [child] : []),
          ...child.querySelectorAll(selector),
        ]);
      },
      querySelector(selector) { return this.querySelectorAll(selector)[0]; },
      contains(target) { return this === target || this.children.some((child) => child.contains(target)); },
      focus() {},
      click() { this.listeners.click?.(); },
    };
  }
  const element = (selector) => {
    if (!elements.has(selector)) elements.set(selector, node());
    return elements.get(selector);
  };
  globalThis.document = {
    activeElement: null,
    querySelector: (selector) => element(selector),
    createElement: (tag) => Object.assign(node(), { tag }),
  };
  let releaseCredential = () => {};
  globalThis.window = {
    PublicKeyCredential: function PublicKeyCredential() {},
    sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    setInterval: () => 7,
    clearInterval() {},
    setTimeout: () => 8,
    clearTimeout() {},
    atob, btoa,
  };
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: { credentials: { get: () => new Promise((done) => { releaseCredential = done; }) } },
  });
  const seen = [];
  let waiting = [];
  let trusted = [];
  let launches = 0;
  const ok = (body) => ({ ok: true, status: 200, statusText: "OK", json: async () => body, text: async () => JSON.stringify(body) });
  const fail = (status, error) => ({
    ok: false, status, statusText: status === 401 ? "Unauthorized" : "Bad Request",
    text: async () => error, json: async () => ({ error }),
  });
  globalThis.fetch = async (url, init = {}) => {
    const token = init.headers?.["x-elastos-home-token"];
    const body = init.body ? JSON.parse(init.body) : null;
    seen.push({ url: String(url), token, body });
    assert.equal(String(url).includes("://"), false, url);
    if (url === "/api/auth/sessions/sign-out") return ok({});
    if (url === "/api/home/cli-mint/waiting") {
      return ok({ schema: "elastos.home.cli-mint.waiting.result/v1", requests: [] });
    }
    if (url === "/api/auth/passkey-step-up/begin") {
      return ok({ schema: "elastos.auth.passkey-step-up.begin.result/v1", ceremony_id: "step-1", options: { publicKey: { challenge: "AA" } } });
    }
    if (url === "/api/auth/passkey-step-up/complete") {
      return ok({ schema: "elastos.auth.passkey-step-up.complete.result/v1", step_up_token: PROOF });
    }
    if (String(url).startsWith("/api/home/publisher-trust/") || url === "/api/apps/home/launch/resident" || String(url).startsWith("/api/apps/home/frame?app=")) {
      if (token !== HOME) return fail(401, "missing home launch token");
    }
    if (url === "/api/home/publisher-trust/request") {
      if (body.did === "did:key:refused") return fail(403, "publisher trust refused");
      waiting = [{ request_id: "req-1", did: body.did, fingerprint: FINGERPRINT, app_name: body.app_name }];
      return ok({ request_id: "req-1", fingerprint: FINGERPRINT });
    }
    if (url === "/api/home/publisher-trust/waiting") return ok({ requests: waiting, trusted_publishers: trusted });
    if (url === "/api/home/publisher-trust/approve") {
      if (body.step_up_token !== PROOF) return fail(403, "publisher trust refused");
      trusted = waiting.map(({ request_id, ...row }) => row);
      waiting = [];
      return ok({});
    }
    if (url === "/api/apps/home/launch/resident") {
      if (body.cid === "expired") return fail(401, "session expired");
      if (body.cid !== CID) return fail(400, "invalid cid");
      launches += 1;
      return ok({ resident_id: `resident-${launches}`, token: GRANT });
    }
    if (String(url).startsWith("/api/apps/home/frame?app=")) {
      return ok({ nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: HELLO }] }] });
    }
    return fail(404, "not found");
  };
  const settle = async () => {
    for (let i = 0; i < 30; i += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  const textOf = (selector) => element(selector).textContent;
  const pageText = () => [...elements.values()].map((item) => `${item.textContent}\n${item.value}`).join("\n");
  try {
    const { setHomeAuthorityToken, clearHomeAuthorityToken, fetchJson } = await import("./shell-core.js?v=home-owner-launch-r1");
    const shellAuth = await import("./shell-auth.js");
    setHomeAuthorityToken(HOME);
    shellAuth.startHomeCliMintWatch();
    await settle();
    element("#home-publisher-trust-manage").click();
    await settle();
    element("#home-publisher-trust-did").value = DID;
    element("#home-publisher-trust-app").value = APP;
    element("#home-publisher-trust-ask").click();
    await settle();
    const request = seen.find((call) => call.url === "/api/home/publisher-trust/request");
    assert.equal(request.token, HOME);
    assert.deepEqual(
      { did: request.body.did, app_name: request.body.app_name },
      { did: DID, app_name: APP },
    );
    assert.match(request.body.requester_secret, /^[A-Za-z0-9_-]{43}$/);
    const rowText = element("#home-publisher-trust-rows").children.map((child) => child.children.map((part) => part.textContent).join("\n")).join("\n");
    assert.match(rowText, new RegExp(FINGERPRINT));
    assert.match(rowText, new RegExp(DID.replace(/[.]/g, "\\.")));
    element("#home-publisher-trust-rows").querySelector("button").click();
    await settle();
    const begin = seen.find((call) => call.url === "/api/auth/passkey-step-up/begin");
    assert.equal(begin.body.app_token, HOME);
    assert.deepEqual(begin.body.request, { request_id: "req-1", did: DID, fingerprint: FINGERPRINT });
    releaseCredential({
      id: "AQ", rawId: new Uint8Array([1]).buffer, type: "public-key",
      response: {
        clientDataJSON: new Uint8Array([2]).buffer,
        authenticatorData: new Uint8Array([3]).buffer,
        signature: new Uint8Array([4]).buffer,
        userHandle: null,
      },
    });
    await settle();
    const approve = seen.find((call) => call.url === "/api/home/publisher-trust/approve");
    assert.equal(approve.token, HOME);
    assert.deepEqual(approve.body, { request_id: "req-1", step_up_token: PROOF });
    element("#home-publisher-trust-cid").value = CID;
    element("#home-publisher-trust-start").click();
    await settle();
    assert.equal(textOf("#home-publisher-trust-frame"), HELLO);
    assert.equal(element("#home-publisher-trust-frame").children.length, 0);
    assert.equal(textOf("#home-publisher-trust-result"), "Resident resident-1");
    assert.equal(element("#home-publisher-trust-launch").getAttribute("data-state"), "frame");
    const firstLaunch = seen.filter((call) => call.url === "/api/apps/home/launch/resident");
    assert.deepEqual(firstLaunch[0].body, { cid: CID });
    assert.equal(firstLaunch[0].token, HOME);
    element("#home-publisher-trust-start").click();
    await settle();
    assert.equal(textOf("#home-publisher-trust-result"), "Resident resident-2");
    assert.equal(textOf("#home-publisher-trust-frame"), HELLO);
    assert.equal(seen.filter((call) => call.url === "/api/apps/home/launch/resident").length, 2);
    element("#home-publisher-trust-refresh").click();
    await settle();
    assert.equal(seen.filter((call) => call.url.startsWith("/api/apps/home/frame?app=")).at(-1).token, HOME);
    assert.equal(textOf("#home-publisher-trust-frame"), HELLO);
    element("#home-publisher-trust-cid").value = "not-a-cid";
    element("#home-publisher-trust-start").click();
    await settle();
    assert.match(textOf("#home-publisher-trust-status"), /This CID cannot start/);
    assert.equal(textOf("#home-publisher-trust-frame"), HELLO);
    element("#home-publisher-trust-dismiss").click();
    assert.equal(element("#home-publisher-trust-prompt").hidden, true);
    assert.equal(textOf("#home-publisher-trust-frame"), HELLO);
    assert.equal(seen.some((call) => call.url.includes("stop")), false);
    element("#home-publisher-trust-did").value = "did:key:refused";
    element("#home-publisher-trust-app").value = APP;
    element("#home-publisher-trust-ask").click();
    await settle();
    assert.match(textOf("#home-publisher-trust-status"), /publisher trust refused/);
    assert.equal(seen.filter((call) => call.url === "/api/home/publisher-trust/approve").length, 1);
    const marked = seen.length;
    for (const url of [
      "/api/apps/home/launch/residents",
      "/api/apps/home/launch/resident?x=1",
      "/api/apps/home/frame",
      "/api/apps/home/frame?application=hello",
    ]) {
      await fetchJson(url, { method: "POST", body: "{}" }).catch(() => {});
    }
    for (const call of seen.slice(marked)) assert.equal(call.token, undefined, call.url);
    element("#home-publisher-trust-cid").value = "expired";
    element("#home-publisher-trust-start").click();
    await settle();
    const expired = seen.find((call) => call.body?.cid === "expired");
    assert.equal(expired.token, HOME);
    assert.equal(element("#home-publisher-trust-prompt").hidden, true);
    assert.equal(textOf("#home-publisher-trust-status"), "Sign in to Home.");
    assert.equal(textOf("#home-publisher-trust-frame"), HELLO);
    const launchesBeforeSignOut = seen.filter((call) => call.url === "/api/apps/home/launch/resident").length;
    await shellAuth.signOutHome();
    assert.equal(seen.some((call) => call.url === "/api/auth/sessions/sign-out"), true);
    element("#home-publisher-trust-start").click();
    await settle();
    assert.equal(seen.filter((call) => call.url === "/api/apps/home/launch/resident").length, launchesBeforeSignOut);
    assert.equal(textOf("#home-publisher-trust-status"), "Sign in to Home.");
    clearHomeAuthorityToken();
    const leaked = pageText();
    for (const secret of seen.filter((call) => call.url.endsWith("/request")).map((call) => call.body.requester_secret)) {
      assert.equal(leaked.includes(secret), false);
    }
    for (const hidden of [HOME, GRANT, PROOF]) assert.equal(leaked.includes(hidden), false);
    assert.ok(sizes.filter((size) => size === 32).length >= 2);
    assert.ok(seen.filter((call) => call.url.endsWith("/request")).length >= 2);
    const secrets = seen.filter((call) => call.url.endsWith("/request")).map((call) => call.body.requester_secret);
    assert.equal(new Set(secrets).size, secrets.length);
  } finally {
    crypto.getRandomValues = previous.random;
    globalThis.document = previous.document;
    globalThis.fetch = previous.fetch;
    globalThis.window = previous.window;
    if (previous.navigator === undefined) delete globalThis.navigator;
    else Object.defineProperty(globalThis, "navigator", { configurable: true, value: previous.navigator });
  }
});
