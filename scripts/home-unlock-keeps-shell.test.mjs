import assert from "node:assert/strict";
import test from "node:test";

const windowListeners = new Map();
const documentListeners = new Map();
const intervals = new Map();
let nextIntervalId = 1;
const requests = [];
let summaryCalls = 0;
let failSummaryAfterEnsure = false;
let failSummaryAuthAfterEnsure = false;
let runtimeEnsured = false;
let holdRuntimeEnsure = false;
let releaseRuntimeEnsure = null;
let holdActiveShellReset = false;
let releaseActiveShellReset = null;
let failActiveShellReset = false;
let failSummaryAfterFallback = false;
let fallbackPosted = false;
let summaryMode = "desktop";

class FakeClassList {
  constructor() {
    this.values = new Set();
  }
  add(...tokens) {
    for (const token of tokens) this.values.add(token);
  }
  remove(...tokens) {
    for (const token of tokens) this.values.delete(token);
  }
  contains(token) {
    return this.values.has(token);
  }
  toggle(token, force) {
    const next = force === undefined ? !this.values.has(token) : Boolean(force);
    if (next) this.values.add(token);
    else this.values.delete(token);
    return next;
  }
}

class FakeElement {
  constructor(selector = "") {
    this.selector = selector;
    this.children = [];
    this.dataset = {};
    this.style = { setProperty() {}, removeProperty() {} };
    this.hidden = false;
    this.disabled = false;
    this.inert = false;
    this.open = false;
    this.textContent = "";
    this.title = "";
    this.attributes = new Map();
    this.listeners = new Map();
    this.classList = new FakeClassList();
    this.className = "";
  }
  get src() {
    return this.attributes.get("src") || "";
  }
  set src(value) {
    this.attributes.set("src", String(value));
  }
  addEventListener(type, callback) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push(callback);
  }
  appendChild(child) {
    this.children.push(child);
    return child;
  }
  querySelector(selector) {
    return elementForSelector(`${this.selector} ${selector}`);
  }
  querySelectorAll() {
    return [];
  }
  setAttribute(name, value) {
    this.attributes.set(name, String(value));
    this[name] = String(value);
  }
  getAttribute(name) {
    return this.attributes.get(name) || "";
  }
  removeAttribute(name) {
    this.attributes.delete(name);
  }
  focus() {}
  click() {
    for (const callback of this.listeners.get("click") || []) callback({ preventDefault() {} });
  }
  close() {
    this.open = false;
  }
  showModal() {
    this.open = true;
  }
  getBoundingClientRect() {
    return { left: 0, top: 0, width: 1024, height: 768, right: 1024, bottom: 768 };
  }
}

const elementCache = new Map();
function elementForSelector(selector) {
  if (!elementCache.has(selector)) elementCache.set(selector, new FakeElement(selector));
  return elementCache.get(selector);
}

function jsonResponse(value) {
  return {
    ok: true,
    status: 200,
    statusText: "OK",
    json: async () => value,
    text: async () => JSON.stringify(value),
  };
}

function failedResponse() {
  return {
    ok: false,
    status: 500,
    statusText: "Error",
    json: async () => ({}),
    text: async () => "home summary failed",
  };
}

const cliMintPrompt = elementForSelector("#home-cli-mint-prompt");
const publisherPrompt = elementForSelector("#home-publisher-trust-prompt");
const clipboardPrompt = elementForSelector("#home-clipboard-prompt");
cliMintPrompt.hidden = true;
publisherPrompt.hidden = true;
clipboardPrompt.hidden = true;

globalThis.HTMLElement = FakeElement;
globalThis.document = {
  hidden: false,
  activeElement: null,
  body: elementForSelector("body"),
  documentElement: elementForSelector("html"),
  getElementById: (id) => elementForSelector(`#${id}`),
  addEventListener(type, callback) {
    if (!documentListeners.has(type)) documentListeners.set(type, []);
    documentListeners.get(type).push(callback);
  },
  createElement: (tag) => new FakeElement(tag),
  querySelector: elementForSelector,
  querySelectorAll(selector) {
    if (selector === ".home-prompt") {
      return [cliMintPrompt, publisherPrompt, clipboardPrompt];
    }
    if (selector === "dialog") return [];
    return [];
  },
};
Object.defineProperty(globalThis, "navigator", {
  configurable: true,
  value: {
    credentials: {
      get: async () => ({
        id: "cred",
        rawId: new Uint8Array([1]).buffer,
        type: "public-key",
        response: {
          clientDataJSON: new Uint8Array([1]).buffer,
          authenticatorData: new Uint8Array([1]).buffer,
          signature: new Uint8Array([1]).buffer,
          userHandle: null,
        },
      }),
    },
  },
});
globalThis.window = {
  sessionStorage: { getItem: () => null, removeItem() {} },
  PublicKeyCredential: function PublicKeyCredential() {},
  atob: (value) => Buffer.from(String(value), "base64").toString("binary"),
  btoa: (value) => Buffer.from(String(value), "binary").toString("base64"),
  crypto: {
    randomUUID: () => "home-unlock-keeps-shell",
    getRandomValues(bytes) {
      bytes.fill(7);
      return bytes;
    },
  },
  location: {
    href: "http://localhost:61180/apps/home/",
    origin: "http://localhost:61180",
    hostname: "localhost",
  },
  localStorage: {
    getItem: (key) => (key === "elastos.home.active-shell-hint" ? "home-cli" : null),
    removeItem() {},
    setItem() {},
  },
  matchMedia: () => ({ matches: false }),
  performance: { now: () => Date.now() },
  innerWidth: 1280,
  addEventListener(type, callback) {
    if (!windowListeners.has(type)) windowListeners.set(type, []);
    windowListeners.get(type).push(callback);
  },
  dispatchEvent(event) {
    for (const listener of windowListeners.get(event.type) || []) listener(event);
    return true;
  },
  clearInterval(id) {
    intervals.delete(id);
  },
  clearTimeout(id) {
    if (id) clearImmediate(id);
  },
  setInterval(callback, delay) {
    const id = nextIntervalId++;
    intervals.set(id, { callback, delay });
    return id;
  },
  setTimeout(callback) {
    if (typeof callback === "function") return setImmediate(callback);
    return 0;
  },
};
globalThis.window.navigator = globalThis.navigator;
globalThis.location = globalThis.window.location;
globalThis.EventSource = class FakeEventSource {
  constructor() {
    this.listeners = new Map();
  }
  addEventListener(type, callback) {
    this.listeners.set(type, callback);
  }
  close() {}
};
globalThis.window.EventSource = globalThis.EventSource;

elementForSelector("#home-unlock").hidden = true;
elementForSelector("#shell-host-recovery").hidden = true;
elementForSelector("#active-shell-root").hidden = false;
elementForSelector("#active-shell-frame").hidden = false;

function signedSummary() {
  if (summaryMode === "cli-unavailable") {
    return {
      app: { id: "home", route: "/apps/home/" },
      authority: { signed_in: true, proof_binding_id: "proof:passkey:host" },
      identity: { profile: { display_name: "Verified Person" } },
      active_shell: {
        schema: "elastos.home.active-shell/v1",
        active: "home-cli",
        candidates: [
          { name: "home-gui", launchable: true, title: "Home GUI" },
          { name: "home-cli", launchable: false, title: "Home CLI" },
        ],
      },
      runtime: { version: "unlock-test" },
      targets: [{ target: "system" }],
    };
  }
  if (summaryMode === "none-launchable") {
    return {
      app: { id: "home", route: "/apps/home/" },
      authority: { signed_in: true, proof_binding_id: "proof:passkey:host" },
      identity: { profile: { display_name: "Verified Person" } },
      active_shell: {
        schema: "elastos.home.active-shell/v1",
        active: "home-gui",
        candidates: [{ name: "home-gui", launchable: false, title: "Home GUI" }],
      },
      runtime: { version: "unlock-test" },
      targets: [{ target: "system" }],
    };
  }
  return {
    app: { id: "home", route: "/apps/home/" },
    authority: { signed_in: true, proof_binding_id: "proof:passkey:host" },
    identity: { profile: { display_name: "Verified Person" } },
    active_shell: {
      schema: "elastos.home.active-shell/v1",
      active: "home-gui",
      candidates: [{ name: "home-gui", launchable: true, title: "Home GUI" }],
    },
    runtime: { version: "unlock-test" },
    targets: [{ target: "system" }],
  };
}

function authFailedResponse() {
  return {
    ok: false,
    status: 401,
    statusText: "Unauthorized",
    headers: { get: () => null },
    json: async () => ({}),
    text: async () => "home session ended",
  };
}

globalThis.fetch = async (url, init = {}) => {
  requests.push({ url: String(url), method: init.method || "GET" });
  if (url === "/api/apps/home/summary") {
    summaryCalls += 1;
    if (failSummaryAuthAfterEnsure && runtimeEnsured) return authFailedResponse();
    if (failSummaryAfterEnsure && runtimeEnsured) return failedResponse();
    if (failSummaryAfterFallback && fallbackPosted) return failedResponse();
    return jsonResponse(signedSummary());
  }
  if (url === "/api/apps/home/active-shell") {
    if (holdActiveShellReset) {
      await new Promise((resolve) => {
        releaseActiveShellReset = resolve;
      });
    }
    if (failActiveShellReset) return failedResponse();
    fallbackPosted = true;
    summaryMode = "desktop";
    return jsonResponse({ ok: true });
  }
  if (url === "/api/auth/passkey/status") {
    return jsonResponse({ registered: true, guest_registration_enabled: false });
  }
  if (url === "/api/auth/sessions/refresh") {
    return jsonResponse({ home_token: "trusted-home-host-token" });
  }
  if (url === "/api/apps/home/runtime/ensure") {
    if (holdRuntimeEnsure) {
      await new Promise((resolve) => {
        releaseRuntimeEnsure = resolve;
      });
    }
    runtimeEnsured = true;
    return jsonResponse({ ok: true });
  }
  if (url === "/api/apps/home/launch") {
    const target = JSON.parse(init.body).target;
    return jsonResponse({
      target,
      attach_kind: "iframe",
      route: "/apps/home-gui/#home_token=surviving-shell-token",
    });
  }
  if (url === "/api/home/cli-mint/waiting") {
    return jsonResponse({
      schema: "elastos.home.cli-mint.waiting.result/v1",
      requests: [],
    });
  }
  if (String(url).startsWith("/api/home/publisher-trust/")) {
    return jsonResponse({ requests: [], trusted_publishers: [] });
  }
  if (url === "/api/auth/passkey/authenticate/begin") {
    return jsonResponse({
      ceremony_id: "ceremony-1",
      options: { publicKey: { challenge: "YQ", allowCredentials: [] } },
    });
  }
  if (url === "/api/auth/passkey/authenticate/complete") {
    return jsonResponse({
      home_token: "trusted-home-host-token",
      profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
    });
  }
  if (url === "/api/auth/passkey/authenticate/cancel") {
    return jsonResponse({ ok: true });
  }
  return jsonResponse({ ok: true });
};

const pause = () => new Promise((resolve) => setTimeout(resolve, 0));
async function waitUntil(condition, message) {
  for (let attempt = 0; attempt < 80 && !condition(); attempt += 1) await pause();
  assert.equal(condition(), true, message);
}

function requestUnlock(shellWindow, requestId) {
  for (const listener of windowListeners.get("message") || []) {
    listener({
      origin: "null",
      source: shellWindow,
      data: {
        type: "home:request-unlock",
        requestId,
        homeToken: "surviving-shell-token",
      },
    });
  }
}

test("unlock keeps the lock screen until the shell mounts and recovers from a failed refresh", async () => {
  const { getHomeAuthorityToken } = await import(
    "../capsules/home/browser/shell-core.js?v=home-wallpaper-20261030b"
  );
  await import("../capsules/home/browser/home-shell-host.js?v=home-sixth-1");
  await waitUntil(
    () => getHomeAuthorityToken() === "trusted-home-host-token",
    "signed-in Home did not keep its authority token",
  );
  await waitUntil(
    () => requests.some((request) => request.url === "/api/apps/home/launch"),
    "signed-in Home did not mount a shell",
  );

  const shellFrame = elementForSelector("#active-shell-frame");
  const shellRoot = elementForSelector("#active-shell-root");
  shellRoot.hidden = false;
  shellRoot.dataset.target = "home-gui";
  const shellRoute = "/apps/home-gui/#home_token=surviving-shell-token";
  shellFrame.dataset.route = shellRoute;
  shellFrame.src = shellRoute;
  const shellWindow = { postMessage() {} };
  shellFrame.contentWindow = shellWindow;

  requestUnlock(shellWindow, "lock-1");
  await waitUntil(
    () => elementForSelector("#home-unlock").hidden === false,
    "lock request did not show the lock screen",
  );

  runtimeEnsured = false;
  failSummaryAfterEnsure = false;
  holdRuntimeEnsure = true;
  releaseRuntimeEnsure = null;
  const ensureCallsBeforeUnlock = requests.filter(
    (request) => request.url === "/api/apps/home/runtime/ensure",
  ).length;
  await waitUntil(
    () => (elementForSelector("#home-unlock-primary").listeners.get("click") || []).length > 0,
    "unlock control was not bound",
  );
  elementForSelector("#home-unlock-primary").click();
  await waitUntil(
    () => requests.some((request) => request.url === "/api/auth/passkey/authenticate/complete"),
    "unlock did not finish passkey sign-in",
  );
  await waitUntil(
    () => requests.filter((request) => request.url === "/api/apps/home/runtime/ensure").length
      > ensureCallsBeforeUnlock,
    "unlock did not wait for Runtime before mounting the shell",
  );
  await pause();
  await pause();
  assert.equal(
    elementForSelector("#home-unlock").hidden,
    false,
    "unlock hid the lock screen before the shell mounted",
  );
  assert.equal(
    elementForSelector("#active-shell-root").hidden,
    true,
    "unlock mounted the shell before Runtime finished",
  );
  holdRuntimeEnsure = false;
  releaseRuntimeEnsure();
  await waitUntil(
    () => elementForSelector("#home-unlock").hidden === true,
    "unlock hid the lock screen only after Home opened",
  );
  assert.equal(
    elementForSelector("#active-shell-root").hidden,
    false,
    "unlock left the shell unmounted",
  );

  shellRoot.hidden = false;
  shellRoot.dataset.target = "home-gui";
  shellFrame.dataset.route = shellRoute;
  shellFrame.src = shellRoute;
  shellFrame.contentWindow = shellWindow;
  requestUnlock(shellWindow, "lock-2");
  await waitUntil(
    () => elementForSelector("#home-unlock").hidden === false,
    "second lock request did not show the lock screen",
  );

  runtimeEnsured = false;
  failSummaryAfterEnsure = true;
  elementForSelector("#home-unlock-primary").click();
  await waitUntil(
    () => elementForSelector("#shell-host-recovery").hidden === false,
    "failed post-unlock refresh left a blank page",
  );
  assert.equal(
    elementForSelector("#home-unlock").hidden,
    true,
    "failed post-unlock refresh kept the lock screen over recovery",
  );
});

async function lockSignedHome(shellWindow, requestId) {
  const shellFrame = elementForSelector("#active-shell-frame");
  const shellRoot = elementForSelector("#active-shell-root");
  shellRoot.hidden = false;
  shellRoot.dataset.target = "home-gui";
  const shellRoute = "/apps/home-gui/#home_token=surviving-shell-token";
  shellFrame.dataset.route = shellRoute;
  shellFrame.src = shellRoute;
  shellFrame.contentWindow = shellWindow;
  requestUnlock(shellWindow, requestId);
  await waitUntil(
    () => elementForSelector("#home-unlock").hidden === false,
    "lock request did not show the lock screen",
  );
}

async function unlockSignedHome() {
  await waitUntil(
    () => (elementForSelector("#home-unlock-primary").listeners.get("click") || []).length > 0,
    "unlock control was not bound",
  );
  const completesBefore = requests.filter(
    (request) => request.url === "/api/auth/passkey/authenticate/complete",
  ).length;
  elementForSelector("#home-unlock-primary").click();
  await waitUntil(
    () => requests.filter(
      (request) => request.url === "/api/auth/passkey/authenticate/complete",
    ).length > completesBefore,
    "unlock did not finish passkey sign-in",
  );
}

test("unlock returns to the lock screen when the post-ensure refresh loses the session", async () => {
  const shellWindow = { postMessage() {} };
  failSummaryAfterEnsure = false;
  failSummaryAuthAfterEnsure = false;
  summaryMode = "desktop";
  holdRuntimeEnsure = false;
  holdActiveShellReset = false;
  runtimeEnsured = true;
  elementForSelector("#shell-host-recovery").hidden = true;

  await lockSignedHome(shellWindow, "lock-auth");
  const summariesBefore = requests.filter((request) => request.url === "/api/apps/home/summary").length;
  failSummaryAuthAfterEnsure = true;
  runtimeEnsured = false;
  await unlockSignedHome();
  await waitUntil(
    () => runtimeEnsured
      && requests.filter((request) => request.url === "/api/apps/home/summary").length > summariesBefore,
    "unlock did not refresh Home after Runtime started",
  );
  await pause();
  await pause();
  assert.equal(
    elementForSelector("#home-unlock").hidden,
    false,
    "post-ensure session loss hid the lock screen",
  );
  assert.equal(
    elementForSelector("#shell-host-recovery").hidden,
    true,
    "post-ensure session loss showed recovery instead of the lock screen",
  );
});

test("unlock hides the lock screen after a desktop fallback or recovery", async () => {
  const shellWindow = { postMessage() {} };
  failSummaryAfterEnsure = false;
  failSummaryAuthAfterEnsure = false;
  holdRuntimeEnsure = false;
  runtimeEnsured = true;
  summaryMode = "desktop";
  elementForSelector("#shell-host-recovery").hidden = true;

  await lockSignedHome(shellWindow, "lock-cli");
  summaryMode = "cli-unavailable";
  holdActiveShellReset = true;
  releaseActiveShellReset = null;
  runtimeEnsured = false;
  await unlockSignedHome();
  await waitUntil(
    () => requests.some((request) => request.url === "/api/apps/home/runtime/ensure"),
    "unlock did not ask Runtime to start",
  );
  await waitUntil(
    () => typeof releaseActiveShellReset === "function",
    "unavailable Terminal did not start the Desktop fallback",
  );
  await pause();
  await pause();
  assert.equal(
    elementForSelector("#home-unlock").hidden,
    false,
    "unlock hid the lock screen before Desktop mounted",
  );
  holdActiveShellReset = false;
  releaseActiveShellReset();
  await waitUntil(
    () => elementForSelector("#home-unlock").hidden === true,
    "Desktop fallback left the lock screen over Home",
  );
  assert.equal(
    elementForSelector("#active-shell-root").hidden,
    false,
    "Desktop fallback left the shell unmounted",
  );

  await lockSignedHome(shellWindow, "lock-recovery");
  summaryMode = "none-launchable";
  runtimeEnsured = false;
  await unlockSignedHome();
  await waitUntil(
    () => elementForSelector("#shell-host-recovery").hidden === false,
    "unlock with no launchable shell did not show recovery",
  );
  assert.equal(
    elementForSelector("#home-unlock").hidden,
    true,
    "recovery stayed under the lock screen",
  );

  await lockSignedHome(shellWindow, "lock-fallback-fail");
  summaryMode = "cli-unavailable";
  failActiveShellReset = true;
  fallbackPosted = false;
  runtimeEnsured = false;
  elementForSelector("#shell-host-recovery").hidden = true;
  await unlockSignedHome();
  await waitUntil(
    () => elementForSelector("#shell-host-recovery").hidden === false,
    "failed Desktop fallback did not show recovery",
  );
  assert.equal(
    elementForSelector("#home-unlock").hidden,
    true,
    "failed Desktop fallback kept the lock screen over recovery",
  );
  failActiveShellReset = false;

  await lockSignedHome(shellWindow, "lock-fallback-refresh-fail");
  summaryMode = "cli-unavailable";
  failSummaryAfterFallback = false;
  fallbackPosted = false;
  holdActiveShellReset = true;
  releaseActiveShellReset = null;
  runtimeEnsured = false;
  elementForSelector("#shell-host-recovery").hidden = true;
  await unlockSignedHome();
  await waitUntil(
    () => typeof releaseActiveShellReset === "function",
    "unavailable Terminal did not start the Desktop fallback",
  );
  failSummaryAfterFallback = true;
  holdActiveShellReset = false;
  releaseActiveShellReset();
  await waitUntil(
    () => elementForSelector("#shell-host-recovery").hidden === false,
    "failed fallback summary refresh did not show recovery",
  );
  assert.equal(
    elementForSelector("#home-unlock").hidden,
    true,
    "failed fallback summary refresh kept the lock screen over recovery",
  );
  failSummaryAfterFallback = false;
  fallbackPosted = false;
});
