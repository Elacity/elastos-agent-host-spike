import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const HOME = "home-authority-token";
const OWNER_B = "owner-b-authority-token";
const DID = "did:key:z6MkOwner";
const APP = "hello";
const FINGERPRINT = "abcd-ef01-2345-6789";
const CID = "bafyvalidstagedcid";
const RESERVED_CID = "bafyreservednamecid";
const FRAME_FAIL_CID = "bafyframefailcid";
const HELLO = "Hello from Bus v2";
const IMAGE = "banner.png";
const PROOF = "passkey-proof";

test("a passkey owner trusts a publisher, starts a staged capsule, and sees its frame with real error, expiry, and cleanup behavior", async (t) => {
  const html = readFileSync(new URL("./index.html", import.meta.url), "utf8");
  assert.match(html, /Closing this panel leaves the resident running/);
  assert.match(html, /Ctrl\+C/);
  assert.match(html, /id="home-publisher-trust-did"/);
  assert.match(html, /id="home-publisher-trust-cid"/);
  assert.equal(html.includes(">Stop<"), false);
  assert.equal(html.includes("<<<<<<<"), false);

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
  function node(tag = "", hidden = true) {
    return {
      hidden, disabled: false, textContent: "", value: "", tag, attrs: {},
      children: [], listeners: {}, isConnected: true,
      classList: { add() {}, remove() {}, toggle() {}, contains: () => false },
      style: { setProperty() {}, removeProperty() {} },
      dataset: {},
      setAttribute(name, value) { this.attrs[name] = value; },
      getAttribute(name) { return this.attrs[name]; },
      addEventListener(type, fn) { this.listeners[type] = fn; },
      appendChild(child) { this.children.push(child); },
      replaceChildren() { this.children = []; },
      querySelectorAll(selector) {
        const tags = selector.split(",").map((part) => part.trim());
        return this.children.flatMap((child) => [
          ...(tags.includes(child.tag) ? [child] : []),
          ...child.querySelectorAll(selector),
        ]);
      },
      querySelector(selector) { return this.querySelectorAll(selector)[0]; },
      contains(target) { return this === target || this.children.some((child) => child.contains(target)); },
      focus() { globalThis.document.activeElement = this; },
      click() { this.listeners.click?.(); },
    };
  }
  const element = (selector) => {
    if (!elements.has(selector)) elements.set(selector, node());
    return elements.get(selector);
  };
  globalThis.document = {
    activeElement: null,
    body: { dataset: {} },
    querySelector: (selector) => element(selector),
    getElementById: (id) => element(`#${id}`),
    createElement: (tag) => node(tag, false),
  };
  // Wire panel children in DOM order so Tab-trap and control checks match index.html.
  const panelControls = [
    ["#home-publisher-trust-did", "input"],
    ["#home-publisher-trust-app", "input"],
    ["#home-publisher-trust-ask", "button"],
    ["#home-publisher-trust-cid", "input"],
    ["#home-publisher-trust-start", "button"],
    ["#home-publisher-trust-refresh", "button"],
    ["#home-publisher-trust-rows", "div"],
    ["#home-publisher-trust-dismiss", "button"],
  ];
  for (const [selector, tag] of panelControls) {
    const control = element(selector);
    control.tag = tag;
    control.hidden = false;
    element("#home-publisher-trust-prompt").appendChild(control);
  }
  const timers = new Map();
  let timerId = 0;
  let releaseCredential = () => {};
  globalThis.window = Object.assign(new EventTarget(), {
    PublicKeyCredential: function PublicKeyCredential() {},
    location: { protocol: "http:", origin: "http://localhost:61180" },
    sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    setInterval: (callback, delay) => { ++timerId; if (delay === 2000) timers.set(timerId, callback); return timerId; },
    clearInterval: (id) => timers.delete(id),
    setTimeout: () => 8,
    clearTimeout() {},
    atob, btoa,
  });
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: { credentials: { get: () => new Promise((done) => { releaseCredential = done; }) } },
  });
  const seen = [];
  const held = new Map();
  const expiry = new Map();
  const LAUNCH = "/api/apps/home/launch/resident";
  const FRAME = "/api/apps/home/frame?app=resident-";
  const TRUST_WAITING = "/api/home/publisher-trust/waiting";
  const CLI_WAITING = "/api/home/cli-mint/waiting";
  // Plain-text bodies from gateway_frontdoor.rs::gateway_admission/refused.
  const expiryBody = (url) => url === LAUNCH
    ? "home_page_only" : "Gateway request requires an admitted host and caller";
  const hold = (url) => {
    let release;
    const promise = new Promise((resolve) => { release = resolve; });
    held.set(url, promise);
    return () => { held.delete(url); release(); };
  };
  let activeToken = HOME;
  let waiting = [];
  let trusted = [];
  let launches = 0;
  let failNextFrame = false;
  let failNextCliWaiting = false;
  let successfulTrustRequests = 0;
  const ok = (body) => ({ ok: true, status: 200, statusText: "OK", json: async () => body, text: async () => JSON.stringify(body) });
  const fail = (status, error) => ({
    ok: false, status,
    statusText: status === 401 ? "Unauthorized" : status === 403 ? "Forbidden" : status === 503 ? "Service Unavailable" : "Bad Request",
    text: async () => error, json: async () => ({ error }),
  });
  globalThis.fetch = async (url, init = {}) => {
    const token = init.headers?.["x-elastos-home-token"];
    const body = init.body ? JSON.parse(init.body) : null;
    seen.push({ url: String(url), token, body });
    assert.equal(String(url).includes("://"), false, url);
    const route = String(url).startsWith(FRAME) ? FRAME : url;
    if (held.has(route)) await held.get(route);
    if (expiry.has(route)) return fail(403, expiry.get(route));
    if (url === "/api/auth/passkey/status") {
      return ok({ registered: true, guest_registration_enabled: false });
    }
    if (url === "/api/auth/sessions/sign-out") return ok({});
    if (url === "/api/home/cli-mint/waiting") {
      if (failNextCliWaiting) {
        failNextCliWaiting = false;
        return fail(503, "Home is starting");
      }
      return ok({ schema: "elastos.home.cli-mint.waiting.result/v1", requests: [] });
    }
    if (url === "/api/auth/passkey-step-up/begin") {
      return ok({ schema: "elastos.auth.passkey-step-up.begin.result/v1", ceremony_id: "step-1", options: { publicKey: { challenge: "AA" } } });
    }
    if (url === "/api/auth/passkey-step-up/complete") {
      return ok({ schema: "elastos.auth.passkey-step-up.complete.result/v1", step_up_token: PROOF });
    }
    if ((String(url).startsWith("/api/home/publisher-trust/") && !String(url).endsWith("/request")) || url === "/api/apps/home/launch/resident" || String(url).startsWith("/api/apps/home/frame?app=")) {
      if (token !== activeToken) return fail(403, expiryBody(url));
    }
    if (url === "/api/home/publisher-trust/request") {
      if (body.did === "did:key:refused") return fail(403, "publisher trust refused");
      waiting = [{ request_id: "req-1", did: body.did, fingerprint: FINGERPRINT, app_name: body.app_name }];
      successfulTrustRequests += 1;
      return ok({ request_id: "req-1", fingerprint: FINGERPRINT });
    }
    if (url === "/api/home/publisher-trust/waiting") return ok({ requests: waiting, trusted_publishers: trusted });
    if (url === "/api/home/publisher-trust/approve") {
      if (body.step_up_token !== PROOF) return fail(403, "publisher trust refused");
      trusted = waiting.map(({ request_id, ...row }) => row);
      waiting = [];
      return ok({});
    }
    if (url === "/api/home/publisher-trust/revoke") {
      trusted = trusted.filter((row) => row.did !== body.did);
      return ok({});
    }
    if (url === "/api/apps/home/launch/resident") {
      if (body.cid === "expired") return fail(403, expiryBody(url));
      if (body.cid === RESERVED_CID) return fail(403, "resident_name_reserved");
      if (body.cid === FRAME_FAIL_CID) {
        launches += 1;
        failNextFrame = true;
        return ok({ id: `resident-${launches}`, name: APP, status: "starting", session_id: `resident-${launches}` });
      }
      if (body.cid !== CID) return fail(400, "cid_form_invalid");
      launches += 1;
      return ok({ id: `resident-${launches}`, name: APP, status: "starting", session_id: `resident-${launches}` });
    }
    if (String(url).startsWith("/api/apps/home/frame?app=")) {
      if (failNextFrame) {
        failNextFrame = false;
        return fail(503, "frame backend unavailable");
      }
      return ok({
        nodes: [
          { kind: "text", text: HELLO },
          { kind: "image", resource: IMAGE },
        ],
      });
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
    const shellAuth = await import("./shell-auth.js?v=home-sync202-2");
    setHomeAuthorityToken(HOME);
    shellAuth.startHomeCliMintWatch();
    await settle();
    element("#home-publisher-trust-manage").click();
    await settle();

    // Starting before any publisher is trusted must refuse without calling launch.
    element("#home-publisher-trust-cid").value = CID;
    element("#home-publisher-trust-start").click();
    await settle();
    assert.equal(textOf("#home-publisher-trust-status"), "Approve the publisher before starting a staged app.");
    assert.equal(seen.filter((call) => call.url === "/api/apps/home/launch/resident").length, 0);

    // Tab trap includes enabled visible inputs and buttons.
    element("#home-publisher-trust-did").focus();
    let prevented = false;
    element("#home-publisher-trust-prompt").listeners.keydown({
      key: "Tab", shiftKey: true, preventDefault() { prevented = true; },
    });
    assert.equal(prevented, true);
    assert.equal(document.activeElement, element("#home-publisher-trust-dismiss"));
    prevented = false;
    element("#home-publisher-trust-prompt").listeners.keydown({
      key: "Tab", shiftKey: false, preventDefault() { prevented = true; },
    });
    assert.equal(prevented, true);
    assert.equal(document.activeElement, element("#home-publisher-trust-did"));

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

    // Launch returns real LaunchResponse { id, name, status, session_id }; frame preserves text and image lines.
    const expectedFrame = `${HELLO}\n[image: ${IMAGE}]`;
    element("#home-publisher-trust-cid").value = CID;
    const releaseLaunch = hold(LAUNCH);
    element("#home-publisher-trust-start").click();
    await settle();
    assert.equal(element("#home-publisher-trust-start").disabled, true);
    element("#home-publisher-trust-start").click();
    assert.equal(seen.filter((call) => call.url === LAUNCH).length, 1);
    releaseLaunch();
    await settle();
    assert.equal(textOf("#home-publisher-trust-frame"), expectedFrame);
    assert.equal(element("#home-publisher-trust-frame").children.length, 0);
    assert.equal(textOf("#home-publisher-trust-result"), "Resident resident-1");
    assert.equal(element("#home-publisher-trust-launch").getAttribute("data-state"), "frame");
    const firstLaunch = seen.filter((call) => call.url === "/api/apps/home/launch/resident");
    assert.deepEqual(firstLaunch[0].body, { cid: CID });
    assert.equal(firstLaunch[0].token, HOME);

    // A 403 launch policy refusal (reserved name) must NOT sign out or hide the panel.
    element("#home-publisher-trust-cid").value = RESERVED_CID;
    element("#home-publisher-trust-start").click();
    await settle();
    assert.equal(element("#home-publisher-trust-prompt").hidden, false);
    assert.equal(element("#home-publisher-trust-manage").hidden, false);
    assert.equal(element("#home-unlock").hidden, true);
    assert.match(textOf("#home-publisher-trust-status"), /reserved by Home/);
    assert.equal(textOf("#home-publisher-trust-frame"), expectedFrame);

    // A readFrame failure on a new resident clears stale frame text and reports the real frame cause.
    element("#home-publisher-trust-cid").value = FRAME_FAIL_CID;
    element("#home-publisher-trust-start").click();
    await settle();
    assert.equal(textOf("#home-publisher-trust-result"), "Resident resident-2");
    assert.equal(textOf("#home-publisher-trust-frame"), "");
    assert.equal(element("#home-publisher-trust-frame").hidden, true);
    assert.equal(element("#home-publisher-trust-launch").getAttribute("data-state"), "result");
    assert.match(textOf("#home-publisher-trust-status"), /could not read the resident frame/i);
    assert.match(textOf("#home-publisher-trust-status"), /frame backend unavailable/);
    assert.equal(/This CID cannot start/.test(textOf("#home-publisher-trust-status")), false);

    // Refresh recovers and displays the frame for resident-2.
    element("#home-publisher-trust-refresh").click();
    await settle();
    assert.equal(seen.filter((call) => call.url.startsWith("/api/apps/home/frame?app=")).at(-1).url, "/api/apps/home/frame?app=resident-2");
    assert.equal(seen.filter((call) => call.url.startsWith("/api/apps/home/frame?app=")).at(-1).token, HOME);
    assert.equal(textOf("#home-publisher-trust-frame"), expectedFrame);

    // Bad CID reports launch refusal and leaves running frame intact.
    element("#home-publisher-trust-cid").value = "not-a-cid";
    element("#home-publisher-trust-start").click();
    await settle();
    assert.match(textOf("#home-publisher-trust-status"), /This CID cannot start/);
    assert.equal(textOf("#home-publisher-trust-frame"), expectedFrame);

    // Closing the panel leaves the resident running (no stop route called).
    element("#home-publisher-trust-dismiss").click();
    assert.equal(element("#home-publisher-trust-prompt").hidden, true);
    assert.equal(textOf("#home-publisher-trust-frame"), expectedFrame);
    assert.equal(seen.some((call) => call.url.includes("stop")), false);

    // Refused publisher trust request stays in the panel without calling approve.
    element("#home-publisher-trust-manage").click();
    await settle();
    element("#home-publisher-trust-did").value = "did:key:refused";
    element("#home-publisher-trust-app").value = APP;
    element("#home-publisher-trust-ask").click();
    await settle();
    assert.match(textOf("#home-publisher-trust-status"), /publisher trust refused/);
    assert.equal(seen.filter((call) => call.url === "/api/home/publisher-trust/approve").length, 1);

    // Unrelated paths never receive x-elastos-home-token.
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

    // Undo keeps Start disabled until its waiting refresh updates trustedCount.
    const releaseUndoRefresh = hold(TRUST_WAITING);
    const launchesBeforeRefresh = seen.filter((call) => call.url === LAUNCH).length;
    element("#home-publisher-trust-rows").querySelector("button").click();
    await settle();
    assert.equal(element("#home-publisher-trust-start").disabled, true);
    element("#home-publisher-trust-cid").value = CID;
    element("#home-publisher-trust-start").click();
    element("#home-publisher-trust-start").click();
    await settle();
    assert.equal(seen.filter((call) => call.url === LAUNCH).length, launchesBeforeRefresh);
    releaseUndoRefresh();
    await settle();
    assert.equal(element("#home-publisher-trust-start").disabled, false);
    assert.match(textOf("#home-publisher-trust-status"), /Publisher approval removed/);
    const launchesBeforeUndoStart = seen.filter((call) => call.url === "/api/apps/home/launch/resident").length;
    element("#home-publisher-trust-cid").value = CID;
    element("#home-publisher-trust-start").click();
    await settle();
    assert.equal(textOf("#home-publisher-trust-status"), "Approve the publisher before starting a staged app.");
    assert.equal(seen.filter((call) => call.url === "/api/apps/home/launch/resident").length, launchesBeforeUndoStart);

    // Re-trust so we can verify gateway 403 expiry clears all prior session state and shows Sign in visibly.
    trusted = [{ did: DID, fingerprint: FINGERPRINT, app_name: APP }];
    element("#home-publisher-trust-manage").click();
    await settle();
    element("#home-publisher-trust-did").value = DID;
    element("#home-publisher-trust-app").value = APP;
    element("#home-publisher-trust-cid").value = "expired";
    element("#home-publisher-trust-start").click();
    await settle();
    const expiredCall = seen.find((call) => call.body?.cid === "expired");
    assert.equal(expiredCall.token, HOME);
    assert.equal(element("#home-publisher-trust-prompt").hidden, true);
    assert.equal(element("#home-publisher-trust-manage").hidden, true);
    assert.equal(element("#home-unlock").hidden, false);
    assert.equal(textOf("#home-publisher-trust-frame"), "");
    assert.equal(element("#home-publisher-trust-frame").hidden, true);
    assert.equal(textOf("#home-publisher-trust-result"), "");
    assert.equal(element("#home-publisher-trust-result").hidden, true);
    assert.equal(element("#home-publisher-trust-did").value, "");
    assert.equal(element("#home-publisher-trust-app").value, "");
    assert.equal(element("#home-publisher-trust-cid").value, "");
    assert.equal(element("#home-publisher-trust-launch").getAttribute("data-state"), "start");

    // Owner B signs in without a page reload and sees zero state from Owner A.
    activeToken = OWNER_B;
    trusted = [];
    waiting = [];
    element("#home-unlock").hidden = true;
    setHomeAuthorityToken(OWNER_B);
    shellAuth.startHomeCliMintWatch();
    await settle();
    element("#home-publisher-trust-manage").click();
    await settle();
    const framesBeforeOwnerB = seen.filter((call) => call.url.startsWith("/api/apps/home/frame?app=")).length;
    element("#home-publisher-trust-refresh").click();
    await settle();
    assert.equal(textOf("#home-publisher-trust-status"), "Start a staged app first.");
    assert.equal(seen.filter((call) => call.url.startsWith("/api/apps/home/frame?app=")).length, framesBeforeOwnerB);
    const launchesBeforeOwnerB = seen.filter((call) => call.url === "/api/apps/home/launch/resident").length;
    element("#home-publisher-trust-cid").value = CID;
    element("#home-publisher-trust-start").click();
    await settle();
    assert.equal(textOf("#home-publisher-trust-status"), "Approve the publisher before starting a staged app.");
    assert.equal(seen.filter((call) => call.url === "/api/apps/home/launch/resident").length, launchesBeforeOwnerB);

    // Sign out blocks Request trust, Start, and Refresh without network calls.
    const callsBeforeSignOut = seen.length;
    await shellAuth.signOutHome();
    assert.equal(seen.some((call) => call.url === "/api/auth/sessions/sign-out"), true);
    const postSignOutCount = seen.length;
    for (const selector of ["#home-publisher-trust-ask", "#home-publisher-trust-start", "#home-publisher-trust-refresh"]) {
      element("#home-publisher-trust-status").textContent = "";
      element(selector).click();
      await settle();
      assert.equal(textOf("#home-publisher-trust-status"), "Sign in to Home.", selector);
    }
    assert.equal(seen.length, postSignOutCount);
    assert.ok(postSignOutCount > callsBeforeSignOut);

    const core = await import("./shell-core.js?v=home-owner-launch-r1");
    let authExpiredCalls = 0;
    shellAuth.setHomeAuthExpiredHandler(() => {
      authExpiredCalls += 1;
      shellAuth.showHomeUnlock(null, { presentation: "prompt" }).catch(() => {});
    });
    async function signedIn() {
      shellAuth.stopHomeCliMintWatch();
      expiry.clear();
      activeToken = HOME;
      trusted = [{ did: DID, fingerprint: FINGERPRINT, app_name: APP }];
      setHomeAuthorityToken(HOME);
      element("#home-unlock").hidden = true;
      shellAuth.startHomeCliMintWatch();
      await settle();
      element("#home-publisher-trust-manage").click();
      await settle();
      element("#home-publisher-trust-cid").value = CID;
      authExpiredCalls = 0;
    }
    function assertExpired() {
      assert.equal(core.homeAuthorityToken, "");
      assert.equal(authExpiredCalls, 1, "one expiry transition per signed-in session");
      assert.equal(element("#home-unlock").hidden, false);
      assert.equal(element("#home-publisher-trust-prompt").hidden, true);
      assert.equal(element("#home-publisher-trust-manage").hidden, true);
      assert.equal(timers.size, 0, "both pollers stop on expiry");
    }
    await t.test("a Guest waiting refusal starts neither owner poller and keeps Home signed in", async () => {
      shellAuth.stopHomeCliMintWatch();
      expiry.clear();
      activeToken = HOME;
      setHomeAuthorityToken(HOME);
      element("#home-unlock").hidden = true;
      expiry.set(CLI_WAITING, "admin passkey required");
      const before = seen.length;
      const expiredBefore = authExpiredCalls;
      await shellAuth.startHomeCliMintWatch();
      await settle();
      assert.equal(timers.size, 0);
      assert.equal(seen.slice(before).filter((call) => call.url === TRUST_WAITING).length, 0);
      assert.equal(core.homeAuthorityToken, HOME);
      assert.equal(authExpiredCalls, expiredBefore);
      assert.equal(element("#home-unlock").hidden, true);
      assert.equal(element("#home-publisher-trust-manage").hidden, true);
    });
    await t.test("a transient boot failure retries and starts both pollers after owner confirmation", async () => {
      shellAuth.stopHomeCliMintWatch();
      expiry.clear();
      activeToken = HOME;
      setHomeAuthorityToken(HOME);
      failNextCliWaiting = true;
      const before = seen.length;
      await shellAuth.startHomeCliMintWatch();
      await settle();
      assert.equal(timers.size, 1, "keep the CLI retry timer after a transient failure");
      assert.equal(seen.slice(before).filter((call) => call.url === TRUST_WAITING).length, 0);
      assert.equal(element("#home-publisher-trust-manage").hidden, true);
      [...timers.values()][0]();
      await settle();
      assert.equal(timers.size, 2, "owner confirmation starts the publisher timer too");
      assert.equal(element("#home-publisher-trust-manage").hidden, false);
      const recovered = seen.length;
      for (const poll of [...timers.values()]) poll();
      await settle();
      assert.equal(timers.size, 2, "later owner probes keep one timer per poller");
      assert.equal(seen.slice(recovered).filter((call) => call.url === CLI_WAITING).length, 1);
      assert.equal(seen.slice(recovered).filter((call) => call.url === TRUST_WAITING).length, 1);
    });
    for (const route of [CLI_WAITING, TRUST_WAITING]) {
      await t.test(`owner policy 403 on ${route} stops both pollers and preserves the signed-in session`, async () => {
        await signedIn();
        const expiredBefore = authExpiredCalls;
        expiry.set(route, route === CLI_WAITING ? "admin passkey required" : '{"error":"admin passkey required"}');
        for (const poll of [...timers.values()]) poll();
        await settle();
        assert.equal(timers.size, 0);
        assert.equal(core.homeAuthorityToken, HOME);
        assert.equal(authExpiredCalls, expiredBefore);
        assert.equal(element("#home-unlock").hidden, true);
        assert.equal(element("#home-publisher-trust-manage").hidden, true);
        assert.equal(element("#home-publisher-trust-prompt").hidden, true);
      });
    }
    for (const route of [LAUNCH, FRAME, TRUST_WAITING]) {
      await t.test(`real gateway 403 on ${route} opens Sign in directly`, async () => {
        await signedIn();
        expiry.set(route, expiryBody(route));
        if (route === TRUST_WAITING) {
          [...timers.values()][0]();
        } else {
          element("#home-publisher-trust-start").click();
        }
        await settle();
        assertExpired();
      });
    }
    // Ordinary 403s keep their refusal path, including errors returned by waiting.
    await t.test("a publisher waiting policy refusal keeps Home signed in", async () => {
      await signedIn();
      expiry.set(TRUST_WAITING, "publisher trust refused");
      [...timers.values()][0]();
      await settle();
      assert.equal(core.homeAuthorityToken, HOME);
      assert.equal(authExpiredCalls, 0);
      assert.equal(element("#home-unlock").hidden, true);
    });
    for (const busyRoute of [null, LAUNCH, "/api/home/publisher-trust/request"]) {
      for (const cliFirst of [true, false]) {
        await t.test(`expiry race: ${busyRoute || "idle poll"}, ${cliFirst ? "CLI" : "publisher"} finishes first`, async () => {
          await signedIn();
          const publisherRoute = busyRoute?.endsWith("/request") ? TRUST_WAITING : busyRoute || TRUST_WAITING;
          const requestsBefore = successfulTrustRequests;
          const releasePublisher = hold(publisherRoute);
          const releaseCli = hold(CLI_WAITING);
          expiry.set(publisherRoute, expiryBody(publisherRoute));
          expiry.set(CLI_WAITING, expiryBody(CLI_WAITING));
          const callbacks = [...timers.values()];
          if (busyRoute === LAUNCH) element("#home-publisher-trust-start").click();
          if (busyRoute?.endsWith("/request")) {
            element("#home-publisher-trust-did").value = DID;
            element("#home-publisher-trust-app").value = APP;
            element("#home-publisher-trust-ask").click();
          }
          callbacks.forEach((callback) => callback());
          await settle();
          if (busyRoute?.endsWith("/request")) {
            assert.equal(successfulTrustRequests, requestsBefore + 1, "request returns 200 before waiting expires");
          }
          try {
            (cliFirst ? releaseCli : releasePublisher)();
            await settle();
            assertExpired();
            (cliFirst ? releasePublisher : releaseCli)();
            await settle();
            assertExpired();
          } finally {
            releasePublisher();
            releaseCli();
            await settle();
          }
        });
      }
    }
    shellAuth.stopHomeCliMintWatch();
    shellAuth.setHomeAuthExpiredHandler(null);

    clearHomeAuthorityToken();
    const leaked = pageText();
    for (const secret of seen.filter((call) => call.url.endsWith("/request")).map((call) => call.body.requester_secret)) {
      assert.equal(leaked.includes(secret), false);
    }
    for (const hidden of [HOME, OWNER_B, PROOF]) assert.equal(leaked.includes(hidden), false);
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
