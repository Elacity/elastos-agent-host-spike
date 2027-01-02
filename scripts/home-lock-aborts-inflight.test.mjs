import { VIEW } from "./lib/home-desk-pretended.mjs";
import assert from "node:assert/strict";
import test from "node:test";

const windowListeners = new Map();
const documentListeners = new Map();
const intervals = new Map();
let nextIntervalId = 1;
const requests = [];
let holdRefresh = false;
let releaseRefresh = null;
let holdLaunch = false;
let releaseLaunch = null;
let launchSignal = null;
let launchAsComponent = false;
let launchIgnoresAbort = false;
let holdStepUpBegin = false;
let releaseStepUpBegin = null;
let holdPasskeyAddBegin = false;
let releasePasskeyAddBegin = null;
let holdMintBegin = false;
let releaseMintBegin = null;
let holdCredentialGet = false;
let releaseCredentialGet = null;
let mintRequests = [];
let publisherRequests = [];
let credentialGets = 0;
let credentialCreates = 0;
let stepUpBeginSignal = null;
let mintBeginSignal = null;
let passkeyAddBeginSignal = null;
let credentialGetSignal = null;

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
    this.tagName = String(selector).toUpperCase();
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
  append(child) {
    this.children.push(child);
    return child;
  }
  replaceChildren(...nodes) {
    this.children = [...nodes];
  }
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] || elementForSelector(`${this.selector} ${selector}`);
  }
  querySelectorAll(selector) {
    const found = [];
    const visit = (node) => {
      if (!node || typeof node !== "object") return;
      if (selector === "button" && (node.tagName === "BUTTON" || node.selector === "button")) {
        found.push(node);
      }
      for (const child of node.children || []) visit(child);
    };
    for (const child of this.children) visit(child);
    return found;
  }
  contains(node) {
    if (node === this) return true;
    return this.children.some((child) => child.contains?.(node));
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
    headers: { get: () => null },
  };
}

function abortError() {
  const error = new Error("aborted");
  error.name = "AbortError";
  return error;
}

async function waitForHold(hold, init) {
  if (init?.signal?.aborted) throw abortError();
  if (hold) await hold;
  if (init?.signal?.aborted) throw abortError();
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
  createElementNS: (_ns, tag) => new FakeElement(tag),
  createTextNode: (text) => {
    const node = new FakeElement("#text");
    node.textContent = String(text);
    return node;
  },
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
      get: async (options) => {
        credentialGetSignal = options?.signal || null;
        if (options?.signal?.aborted) throw abortError();
        if (holdCredentialGet) {
          await waitForHold(
            new Promise((resolve) => {
              releaseCredentialGet = resolve;
            }),
            options,
          );
        }
        if (options?.signal?.aborted) throw abortError();
        credentialGets += 1;
        return {
          id: "cred",
          rawId: new Uint8Array([1]).buffer,
          type: "public-key",
          response: {
            clientDataJSON: new Uint8Array([1]).buffer,
            authenticatorData: new Uint8Array([1]).buffer,
            signature: new Uint8Array([1]).buffer,
            userHandle: null,
          },
        };
      },
      create: async (options) => {
        if (options?.signal?.aborted) throw abortError();
        credentialCreates += 1;
        return {
          id: "cred",
          rawId: new Uint8Array([1]).buffer,
          type: "public-key",
          authenticatorAttachment: "platform",
          response: {
            clientDataJSON: new Uint8Array([1]).buffer,
            attestationObject: new Uint8Array([1]).buffer,
            getTransports: () => ["internal"],
          },
        };
      },
    },
  },
});
globalThis.window = {
  sessionStorage: { getItem: () => null, removeItem() {} },
  PublicKeyCredential: function PublicKeyCredential() {},
  atob: (value) => Buffer.from(String(value), "base64").toString("binary"),
  btoa: (value) => Buffer.from(String(value), "binary").toString("base64"),
  crypto: {
    randomUUID: () => "home-lock-aborts-inflight",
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
    getItem: () => null,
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
  return {
    app: { id: "home", route: "/apps/home/" },
    authority: { signed_in: true, principal_id: "principal:host", session_id: "session:host", proof_binding_id: "proof:passkey:host" },
    identity: { profile: { display_name: "Verified Person" } },
    active_shell: {
      schema: "elastos.home.active-shell/v1",
      active: "home-desk",
      candidates: [{ name: "home-desk", launchable: true, title: "Home GUI" }],
    },
    runtime: { version: "lock-abort-test" },
    targets: [{ target: "system" }, { target: "wallet" }, { target: "home-gui" }],
  };
}

globalThis.fetch = async (url, init = {}) => {
  if (init?.signal?.aborted) throw abortError();
  requests.push({
    url: String(url),
    method: init.method || "GET",
    body: init.body ? JSON.parse(init.body) : null,
  });
  if (url === "/api/apps/home/summary") {
    return jsonResponse(signedSummary());
  }
  if (url === "/api/auth/passkey/status") {
    return jsonResponse({ registered: true, guest_registration_enabled: false });
  }
  if (url === "/api/auth/sessions/refresh") {
    if (holdRefresh) {
      await new Promise((resolve) => {
        releaseRefresh = resolve;
      });
    }
    return jsonResponse({
      home_token: "trusted-home-host-token",
      principal_id: "principal:host",
      session_id: "session:host",
      proof_binding_id: "proof:passkey:host",
    });
  }
  if (url === "/api/apps/home/runtime/ensure") {
    return jsonResponse({ ok: true });
  }
  if (url === "/api/apps/home/launch") {
    launchSignal = init.signal || null;
    if (holdLaunch) {
      await waitForHold(
        new Promise((resolve) => {
          releaseLaunch = resolve;
        }),
        launchIgnoresAbort ? {} : init,
      );
    }
    if (!launchIgnoresAbort && init?.signal?.aborted) throw abortError();
    const target = JSON.parse(init.body).target;
    if (target === "home-desk") return jsonResponse(VIEW);
    if (launchAsComponent) {
      return jsonResponse({
        target,
        attach_kind: "component",
        capsule_id: target,
        launch_status: "launched",
        title: "Documents",
        route: `/apps/${target}/`,
        expires_at: Math.floor(Date.now() / 1000) + 3600,
      });
    }
    return jsonResponse({
      target,
      attach_kind: "iframe",
      route: `/apps/${target}/#home_token=${target}-token`,
      expires_at: Math.floor(Date.now() / 1000) + 3600,
    });
  }
  if (url === "/api/home/cli-mint/waiting") {
    return jsonResponse({
      schema: "elastos.home.cli-mint.waiting.result/v1",
      requests: mintRequests,
    });
  }
  if (url === "/api/home/cli-mint/begin") {
    mintBeginSignal = init.signal || null;
    if (holdMintBegin) {
      await waitForHold(
        new Promise((resolve) => {
          releaseMintBegin = resolve;
        }),
        init,
      );
    }
    if (init?.signal?.aborted) throw abortError();
    return jsonResponse({
      schema: "elastos.home.cli-mint.begin.result/v1",
      request_id: mintRequests[0]?.request_id,
      options: { publicKey: { challenge: "YQ", allowCredentials: [] } },
    });
  }
  if (url === "/api/home/cli-mint/approve") {
    return jsonResponse({
      schema: "elastos.home.cli-mint.approve.result/v1",
      request_id: mintRequests[0]?.request_id,
      status: "approved",
    });
  }
  if (url === "/api/home/cli-mint/cancel") {
    return jsonResponse({ ok: true });
  }
  if (url === "/api/home/publisher-trust/waiting") {
    return jsonResponse({ requests: publisherRequests, trusted_publishers: [] });
  }
  if (String(url).startsWith("/api/home/publisher-trust/")) {
    return jsonResponse({ requests: publisherRequests, trusted_publishers: [] });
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
      principal_id: "principal:host",
      session_id: "session:host",
      proof_binding_id: "proof:passkey:host",
      profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
    });
  }
  if (url === "/api/auth/passkey/authenticate/cancel") {
    return jsonResponse({ ok: true });
  }
  if (url === "/api/auth/passkey-step-up/begin") {
    stepUpBeginSignal = init.signal || null;
    if (holdStepUpBegin) {
      await waitForHold(
        new Promise((resolve) => {
          releaseStepUpBegin = resolve;
        }),
        init,
      );
    }
    return jsonResponse({
      schema: "elastos.auth.passkey-step-up.begin.result/v1",
      ceremony_id: "step-up-1",
      options: { publicKey: { challenge: "YQ", allowCredentials: [] } },
    });
  }
  if (url === "/api/auth/passkey-step-up/complete") {
    return jsonResponse({
      schema: "elastos.auth.passkey-step-up.complete.result/v1",
      step_up_token: "fresh-approval",
    });
  }
  if (url === "/api/auth/passkey-step-up/cancel") {
    return jsonResponse({ status: "cancelled" });
  }
  if (url === "/api/auth/passkey/add/begin") {
    passkeyAddBeginSignal = init.signal || null;
    if (holdPasskeyAddBegin) {
      await waitForHold(
        new Promise((resolve) => {
          releasePasskeyAddBegin = resolve;
        }),
        init,
      );
    }
    return jsonResponse({
      schema: "elastos.auth.passkey.add.begin/v1",
      ceremony_id: "add-1",
      options: {
        publicKey: {
          challenge: "YQ",
          user: { id: "AQ", name: "Owner", displayName: "Owner" },
        },
      },
    });
  }
  if (url === "/api/auth/passkey/add/complete") {
    return jsonResponse({
      schema: "elastos.auth.passkey.add.result/v1",
      role: "admin",
    });
  }
  return jsonResponse({ ok: true });
};

const pause = () => new Promise((resolve) => setTimeout(resolve, 0));
async function waitUntil(condition, message) {
  for (let attempt = 0; attempt < 80 && !condition(); attempt += 1) await pause();
  assert.equal(condition(), true, message);
}

function dispatchMessage(source, data) {
  for (const listener of windowListeners.get("message") || []) {
    listener({ origin: "null", source, data });
  }
}

async function lockSignedHome(shellWindow, requestId) {
  const shellFrame = elementForSelector("#active-shell-frame");
  const shellRoot = elementForSelector("#active-shell-root");
  shellRoot.hidden = false;
  shellRoot.dataset.target = "home-gui";
  const shellRoute = "/apps/home/gui/#home_token=home-gui-token";
  shellFrame.dataset.route = shellRoute;
  shellFrame.src = shellRoute;
  shellFrame.contentWindow = shellWindow;
  dispatchMessage(shellWindow, {
    type: "home:request-unlock",
    requestId,
    homeToken: "home-gui-token",
  });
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
  await waitUntil(
    () => elementForSelector("#home-unlock").hidden === true,
    "unlock did not hide the lock screen",
  );
}

async function launchSystem(shellWindow, shellMessages, requestId) {
  dispatchMessage(shellWindow, {
    type: "home:launch-target",
    requestId,
    target: "system",
    query: {},
    homeToken: "home-gui-token",
  });
  await waitUntil(
    () => shellMessages.some(
      (message) => message?.requestId === requestId && message?.result?.route,
    ),
    `Home did not launch System: ${JSON.stringify(shellMessages)}`,
  );
}

test("locking Home aborts in-flight refresh and passkey prompts", async () => {
  const { getHomeAuthorityToken } = await import(
    "../capsules/home/browser/shell-core.js?v=home-wallpaper-20261030b"
  );
  await import("../capsules/home/browser/home-shell-host.js?v=home-31-1");
  await waitUntil(
    () => getHomeAuthorityToken() === "trusted-home-host-token",
    "signed-in Home did not keep its authority token",
  );
  await waitUntil(
    () => requests.some((request) => request.url === "/api/apps/home/launch"),
    "signed-in Home did not mount a shell",
  );

  const shellMessages = [];
  const shellWindow = { postMessage(payload) { shellMessages.push(payload); } };
  const shellFrame = elementForSelector("#active-shell-frame");
  const shellRoot = elementForSelector("#active-shell-root");
  shellRoot.hidden = false;
  shellRoot.dataset.target = "home-gui";
  shellFrame.dataset.route = "/apps/home/gui/#home_token=home-gui-token";
  shellFrame.src = shellFrame.dataset.route;
  shellFrame.contentWindow = shellWindow;

  holdRefresh = true;
  releaseRefresh = null;
  window.dispatchEvent({ type: "online" });
  await waitUntil(
    () => typeof releaseRefresh === "function",
    "session refresh did not start",
  );
  await lockSignedHome(shellWindow, "lock-refresh");
  releaseRefresh();
  holdRefresh = false;
  await pause();
  await pause();
  await pause();
  assert.equal(
    getHomeAuthorityToken(),
    "",
    "an in-flight session refresh restored the authority token while locked",
  );

  await unlockSignedHome();
  shellRoot.hidden = false;
  shellRoot.dataset.target = "home-gui";
  shellFrame.dataset.route = "/apps/home/gui/#home_token=home-gui-token";
  shellFrame.src = shellFrame.dataset.route;
  shellFrame.contentWindow = shellWindow;
  await launchSystem(shellWindow, shellMessages, "launch-system-1");
  const systemWindow = { postMessage() {} };
  dispatchMessage(systemWindow, {
    type: "home:app-ready",
    homeToken: "system-token",
  });

  holdStepUpBegin = true;
  releaseStepUpBegin = null;
  const getsBefore = credentialGets;
  dispatchMessage(systemWindow, {
    type: "elastos.home.passkey-step-up.request/v1",
    requestId: "step-up-1",
    homeToken: "system-token",
    operation: "auth.passkey.add",
    request: { schema: "elastos.auth.passkey.add.intent/v1" },
  });
  await waitUntil(
    () => typeof releaseStepUpBegin === "function",
    "passkey step-up did not start",
  );
  await lockSignedHome(shellWindow, "lock-step-up");
  releaseStepUpBegin();
  holdStepUpBegin = false;
  await pause();
  await pause();
  await pause();
  assert.equal(
    stepUpBeginSignal?.aborted,
    true,
    "locking Home did not abort the in-flight passkey question",
  );
  assert.equal(
    credentialGets,
    getsBefore,
    "locking Home still opened a passkey prompt",
  );

  await unlockSignedHome();
  shellRoot.hidden = false;
  shellRoot.dataset.target = "home-gui";
  shellFrame.dataset.route = "/apps/home/gui/#home_token=home-gui-token";
  shellFrame.src = shellFrame.dataset.route;
  shellFrame.contentWindow = shellWindow;
  await launchSystem(shellWindow, shellMessages, "launch-system-2");
  dispatchMessage(systemWindow, {
    type: "home:app-ready",
    homeToken: "system-token",
  });

  holdStepUpBegin = false;
  holdPasskeyAddBegin = true;
  releasePasskeyAddBegin = null;
  const createsBefore = credentialCreates;
  dispatchMessage(systemWindow, {
    type: "elastos.home.passkey-add.request/v1",
    requestId: "passkey-add-1",
    homeToken: "system-token",
  });
  await waitUntil(
    () => typeof releasePasskeyAddBegin === "function",
    "passkey add did not start",
  );
  await lockSignedHome(shellWindow, "lock-passkey-add");
  releasePasskeyAddBegin();
  holdPasskeyAddBegin = false;
  await pause();
  await pause();
  await pause();
  assert.equal(
    passkeyAddBeginSignal?.aborted,
    true,
    "locking Home did not abort the in-flight passkey add",
  );
  assert.equal(
    credentialCreates,
    createsBefore,
    "locking Home still opened a passkey creation prompt",
  );
});

async function restoreShell(shellWindow) {
  const shellFrame = elementForSelector("#active-shell-frame");
  const shellRoot = elementForSelector("#active-shell-root");
  shellRoot.hidden = false;
  shellRoot.dataset.target = "home-gui";
  shellFrame.dataset.route = "/apps/home/gui/#home_token=home-gui-token";
  shellFrame.src = shellFrame.dataset.route;
  shellFrame.contentWindow = shellWindow;
}

test("locking Home drops a late passkey question from before the lock", async () => {
  const shellMessages = [];
  const shellWindow = { postMessage(payload) { shellMessages.push(payload); } };
  await unlockSignedHome();
  await restoreShell(shellWindow);
  await launchSystem(shellWindow, shellMessages, "launch-system-late");
  const systemWindow = { postMessage() {} };
  dispatchMessage(systemWindow, {
    type: "home:app-ready",
    homeToken: "system-token",
  });

  const getsBefore = credentialGets;
  const beginsBefore = requests.filter(
    (request) => request.url === "/api/auth/passkey-step-up/begin",
  ).length;
  const completesBefore = requests.filter(
    (request) => request.url === "/api/auth/passkey-step-up/complete",
  ).length;
  dispatchMessage(systemWindow, {
    type: "elastos.home.passkey-step-up.request/v1",
    requestId: "step-up-late",
    homeToken: "system-token",
    operation: "auth.passkey.add",
    request: { schema: "elastos.auth.passkey.add.intent/v1" },
  });
  dispatchMessage(shellWindow, {
    type: "home:request-unlock",
    requestId: "lock-late-step-up",
    homeToken: "home-gui-token",
  });
  await waitUntil(
    () => elementForSelector("#home-unlock").hidden === false,
    "lock request did not show the lock screen",
  );
  await pause();
  await pause();
  await pause();
  assert.equal(
    credentialGets,
    getsBefore,
    "a passkey question from before the lock still opened a prompt",
  );
  assert.equal(
    requests.filter((request) => request.url === "/api/auth/passkey-step-up/begin").length,
    beginsBefore,
    "a passkey question from before the lock still began",
  );
  assert.equal(
    requests.filter((request) => request.url === "/api/auth/passkey-step-up/complete").length,
    completesBefore,
    "a passkey question from before the lock still completed",
  );
});

test("the box about web access comes with its question, and never for an app that closed or over a locked Home", async () => {
  const shellMessages = [], answers = [];
  const shellWindow = { postMessage(payload) { shellMessages.push(payload); } };
  const appWindow = { postMessage(payload) { answers.push(payload); } };
  const box = elementForSelector("#home-web-access");
  const begins = () => requests.filter(({ url }) => url === "/api/auth/passkey-step-up/begin").length;
  await unlockSignedHome();
  await restoreShell(shellWindow);
  const open = async (requestId) => {
    dispatchMessage(shellWindow, { type: "home:launch-target", requestId, target: "wallet", query: {}, homeToken: "home-gui-token" });
    await waitUntil(() => shellMessages.some((message) => message?.requestId === requestId && message.result?.route), "Home did not launch Wallet");
    dispatchMessage(appWindow, { type: "home:app-ready", homeToken: "wallet-token" });
  };
  const ask = (requestId, request = { hosts: ["one.example"] }) => dispatchMessage(appWindow, {
    type: "elastos.home.passkey-step-up.request/v1", requestId, homeToken: "wallet-token", operation: "web-access.allow", request });
  const answer = async (requestId) => {
    await waitUntil(() => answers.some((message) => message.requestId === requestId), `${requestId}: no answer`);
    return answers.find((message) => message.requestId === requestId);
  };
  const refused = "Web access was not allowed.";
  const before = begins();

  await open("wallet-closes");
  ask("closed");
  dispatchMessage(appWindow, { type: "home:app-retired", homeToken: "wallet-token" });
  assert.equal((await answer("closed")).error, refused);

  await open("wallet-locks");
  ask("locked");
  dispatchMessage(shellWindow, { type: "home:request-unlock", requestId: "lock-web-access", homeToken: "home-gui-token" });
  assert.equal((await answer("locked")).error, refused);
  await waitUntil(() => elementForSelector("#home-unlock").hidden === false, "lock request did not show the lock screen");
  assert.equal(box.open, false, "the box stood over a locked Home");
  assert.equal(begins(), before, "a passkey was asked for an app that was gone");

  await unlockSignedHome();
  await restoreShell(shellWindow);
  await open("wallet-stays");
  ask("unreadable", { hosts: [] });
  assert.equal((await answer("unreadable")).error, refused);
  assert.equal(begins(), before);
  ask("allowed");
  const { stepUpToken, error } = await answer("allowed");
  assert.equal(error, undefined);
  assert.ok(stepUpToken);
  assert.equal(box.querySelector("#home-web-access-copy").textContent, "Wallet asks to use this address:");
  assert.equal(begins(), before + 1);
});

test("locking Home drops a terminal approval and never sends approve", async () => {
  const shellWindow = { postMessage() {} };
  const { refreshHomeCliMintPrompt } = await import(
    "../capsules/home/browser/shell-auth.js?v=home-sixth-1"
  );
  try {
    await unlockSignedHome();
    await restoreShell(shellWindow);
    mintRequests = [{
      request_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      status: "pending",
    }];
    await refreshHomeCliMintPrompt();
    await waitUntil(
      () => elementForSelector("#home-cli-mint-prompt").hidden === false,
      "terminal approval prompt did not show",
    );

    holdMintBegin = true;
    releaseMintBegin = null;
    const getsBefore = credentialGets;
    const approvesBefore = requests.filter(
      (request) => request.url === "/api/home/cli-mint/approve",
    ).length;
    elementForSelector("#home-cli-mint-approve").click();
    await waitUntil(
      () => typeof releaseMintBegin === "function",
      "terminal approval did not begin",
    );
    await lockSignedHome(shellWindow, "lock-cli-mint");
    releaseMintBegin();
    holdMintBegin = false;
    await pause();
    await pause();
    await pause();
    assert.equal(
      mintBeginSignal?.aborted,
      true,
      "locking Home did not abort the in-flight terminal approval",
    );
    assert.equal(
      credentialGets,
      getsBefore,
      "locking Home still opened a terminal passkey prompt",
    );
    assert.equal(
      requests.filter((request) => request.url === "/api/home/cli-mint/approve").length,
      approvesBefore,
      "locking Home still approved the terminal",
    );

    mintRequests = [{
      request_id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      status: "pending",
    }];
    await unlockSignedHome();
    await restoreShell(shellWindow);
    await refreshHomeCliMintPrompt();
    await refreshHomeCliMintPrompt();
    await waitUntil(
      () => elementForSelector("#home-cli-mint-prompt").hidden === false
        && elementForSelector("#home-cli-mint-prompt").dataset.requestId
          === "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      "second terminal approval prompt did not show",
    );
    await waitUntil(
      () => elementForSelector("#home-cli-mint-approve").disabled === false,
      "terminal approval stayed busy after lock",
    );
    holdMintBegin = false;
    holdCredentialGet = true;
    releaseCredentialGet = null;
    elementForSelector("#home-cli-mint-approve").click();
    await waitUntil(
      () => typeof releaseCredentialGet === "function",
      "terminal approval did not ask for a passkey",
    );
    await lockSignedHome(shellWindow, "lock-cli-mint-get");
    releaseCredentialGet();
    holdCredentialGet = false;
    await pause();
    await pause();
    await pause();
    assert.equal(
      credentialGetSignal?.aborted,
      true,
      "locking Home did not abort the terminal passkey prompt",
    );
    assert.equal(
      requests.filter((request) => request.url === "/api/home/cli-mint/approve").length,
      approvesBefore,
      "a passkey answer after lock still approved the terminal",
    );
  } finally {
    holdMintBegin = false;
    holdCredentialGet = false;
    releaseMintBegin?.();
    releaseCredentialGet?.();
    mintRequests = [];
  }
});

test("locking Home drops a publisher approval and never sends approve", async () => {
  const shellWindow = { postMessage() {} };
  publisherRequests = [{
    request_id: "publisher-1",
    did: "did:key:publisher",
    fingerprint: "0123-4567-89ab-cdef",
    app_name: "Notes",
  }];
  await unlockSignedHome();
  await restoreShell(shellWindow);
  const publisherPrompt = elementForSelector("#home-publisher-trust-prompt");
  const rows = elementForSelector("#home-publisher-trust-rows");
  for (const timer of intervals.values()) {
    if (timer.delay === 2000) timer.callback();
  }
  await waitUntil(
    () => rows.querySelectorAll("button").some((button) => button.textContent === "Trust publisher"),
    "publisher approval prompt did not show",
  );

  holdStepUpBegin = true;
  releaseStepUpBegin = null;
  const getsBefore = credentialGets;
  rows.querySelectorAll("button").find((button) => button.textContent === "Trust publisher").click();
  await waitUntil(
    () => typeof releaseStepUpBegin === "function",
    "publisher approval did not start passkey verification",
  );
  await lockSignedHome(shellWindow, "lock-publisher");
  releaseStepUpBegin();
  holdStepUpBegin = false;
  await pause();
  await pause();
  await pause();
  assert.equal(
    stepUpBeginSignal?.aborted,
    true,
    "locking Home did not abort the in-flight publisher approval",
  );
  assert.equal(
    credentialGets,
    getsBefore,
    "locking Home still opened a publisher passkey prompt",
  );
  assert.equal(
    requests.some((request) => request.url === "/api/home/publisher-trust/approve"),
    false,
    "locking Home still approved the publisher",
  );
  assert.equal(publisherPrompt.hidden, true, "publisher prompt stayed above the lock screen");
  publisherRequests = [];
});

test("locking Home drops an in-flight app start and never shows the app", async () => {
  await import("../capsules/home/browser/home-shell-host.js?v=home-31-1");
  const shellWindow = { postMessage() {} };
  const shellMessages = [];
  shellWindow.postMessage = (payload) => {
    shellMessages.push(payload);
  };
  await unlockSignedHome();
  await restoreShell(shellWindow);
  const frame = elementForSelector("#home-v2-frame");
  frame.hidden = true;
  holdLaunch = true;
  launchAsComponent = true;
  releaseLaunch = null;
  launchSignal = null;
  dispatchMessage(shellWindow, {
    type: "home:launch-target",
    requestId: "launch-during-lock",
    target: "system",
    query: {},
    homeToken: "home-gui-token",
  });
  await waitUntil(
    () => typeof releaseLaunch === "function",
    "app start did not reach Home launch",
  );
  await lockSignedHome(shellWindow, "lock-launch");
  releaseLaunch();
  holdLaunch = false;
  launchAsComponent = false;
  await pause();
  await pause();
  await pause();
  assert.equal(
    launchSignal?.aborted,
    true,
    "locking Home did not abort the in-flight app start",
  );
  assert.equal(frame.hidden, true, "a late app start showed the app on the lock screen");
  assert.equal(
    shellMessages.some(
      (message) => message?.requestId === "launch-during-lock" && message?.result?.capsule_id,
    ),
    false,
    "a late app start still handed the app to the shell",
  );
});

test("a launch reply that arrives after lock never shows the app", async () => {
  await import("../capsules/home/browser/home-shell-host.js?v=home-31-1");
  const shellWindow = { postMessage() {} };
  const shellMessages = [];
  shellWindow.postMessage = (payload) => {
    shellMessages.push(payload);
  };
  await unlockSignedHome();
  await restoreShell(shellWindow);
  const frame = elementForSelector("#home-v2-frame");
  frame.hidden = true;
  holdLaunch = true;
  launchAsComponent = true;
  launchIgnoresAbort = true;
  releaseLaunch = null;
  launchSignal = null;
  dispatchMessage(shellWindow, {
    type: "home:launch-target",
    requestId: "launch-reply-after-lock",
    target: "system",
    query: {},
    homeToken: "home-gui-token",
  });
  await waitUntil(
    () => typeof releaseLaunch === "function",
    "app start did not reach Home launch",
  );
  await lockSignedHome(shellWindow, "lock-late-launch-reply");
  releaseLaunch();
  await pause();
  await pause();
  await pause();
  holdLaunch = false;
  launchAsComponent = false;
  launchIgnoresAbort = false;
  assert.equal(frame.hidden, true, "a late launch reply showed the app on the lock screen");
  assert.equal(
    shellMessages.some(
      (message) => message?.requestId === "launch-reply-after-lock" && message?.result?.capsule_id,
    ),
    false,
    "a late launch reply still handed the app to the shell",
  );
});
