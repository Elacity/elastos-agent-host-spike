import { VIEW } from "./lib/home-desk-pretended.mjs";
import assert from "node:assert/strict";
import test from "node:test";

const windowListeners = new Map();
const documentListeners = new Map();
const intervals = new Map();
const createdDialogs = [];
let nextIntervalId = 1;
const requests = [];
let mintWait = null;
let mintRequests = [];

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
  set innerHTML(value) {
    this._innerHTML = String(value);
  }
  get innerHTML() {
    return this._innerHTML || "";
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
  contains() {
    return false;
  }
  replaceChildren() {
    this.children = [];
  }
  append(child) {
    this.children.push(child);
    return child;
  }
  remove() {}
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

const cliMintPrompt = elementForSelector("#home-cli-mint-prompt");
const publisherPrompt = elementForSelector("#home-publisher-trust-prompt");
const clipboardPrompt = elementForSelector("#home-clipboard-prompt");
const transactionDialog = elementForSelector("#home-transaction");
cliMintPrompt.hidden = true;
publisherPrompt.hidden = true;
clipboardPrompt.hidden = true;
cliMintPrompt.classList.add("home-prompt");
publisherPrompt.classList.add("home-prompt");
clipboardPrompt.classList.add("home-prompt");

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
  createElement: (tag) => {
    const element = new FakeElement(tag);
    if (tag === "dialog") createdDialogs.push(element);
    return element;
  },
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
    if (selector === "dialog") return [transactionDialog, ...createdDialogs];
    return [];
  },
};
Object.defineProperty(globalThis, "navigator", {
  configurable: true,
  value: { credentials: { get: async () => null } },
});
globalThis.window = {
  sessionStorage: { getItem: () => null },
  PublicKeyCredential: function PublicKeyCredential() {},
  atob: (value) => Buffer.from(String(value), "base64").toString("binary"),
  btoa: (value) => Buffer.from(String(value), "binary").toString("base64"),
  crypto: { randomUUID: () => "home-lock-clears-prompts" },
  location: {
    href: "http://localhost:61180/apps/home/",
    origin: "http://localhost:61180",
    hostname: "localhost",
  },
  localStorage: { getItem: () => null, removeItem() {}, setItem() {} },
  matchMedia: () => ({ matches: false }),
  performance: { now: () => Date.now() },
  innerWidth: 1280,
  addEventListener(type, callback) {
    if (!windowListeners.has(type)) windowListeners.set(type, []);
    windowListeners.get(type).push(callback);
  },
  dispatchEvent() {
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

globalThis.fetch = async (url, init = {}) => {
  requests.push({ url: String(url), method: init.method || "GET" });
  if (url === "/api/apps/home/summary") {
    return jsonResponse({
      app: { id: "home", route: "/apps/home/" },
      authority: { signed_in: true, proof_binding_id: "proof:passkey:host" },
      identity: { profile: { display_name: "Verified Person" } },
      active_shell: {
        schema: "elastos.home.active-shell/v1",
        active: "home-desk",
        candidates: [{ name: "home-desk", launchable: true, title: "Home GUI" }],
      },
      runtime: { version: "lock-test" },
      targets: [{ target: "system" }],
    });
  }
  if (url === "/api/auth/passkey/status") {
    return jsonResponse({ registered: true, guest_registration_enabled: false });
  }
  if (url === "/api/auth/sessions/refresh") {
    return jsonResponse({ home_token: "trusted-home-host-token" });
  }
  if (url === "/api/apps/home/launch") {
    const target = JSON.parse(init.body).target;
    assert.equal(target, "home-desk");
    return jsonResponse(VIEW);
  }
  if (url === "/api/home/cli-mint/waiting") {
    if (mintWait) await mintWait;
    return jsonResponse({
      schema: "elastos.home.cli-mint.waiting.result/v1",
      requests: mintRequests,
    });
  }
  if (String(url).startsWith("/api/home/publisher-trust/")) {
    return jsonResponse({ requests: [], trusted_publishers: [] });
  }
  return jsonResponse({ ok: true });
};

const pause = () => new Promise((resolve) => setTimeout(resolve, 0));
async function waitUntil(condition, message) {
  for (let attempt = 0; attempt < 40 && !condition(); attempt += 1) await pause();
  assert.equal(condition(), true, message);
}

test("locking Home hides prompts, stops pollers, and clears the authority token", async () => {
  const { cancelHomeWalletSignin } = await import(
    "../capsules/home/browser/shell-auth.js?v=home-sixth-1"
  );
  try {
  const { getHomeAuthorityToken } = await import(
    "../capsules/home/browser/shell-core.js?v=home-wallpaper-20261030b"
  );
  await import("../capsules/home/browser/home-shell-host.js?v=home-31-1");
  await waitUntil(
    () => getHomeAuthorityToken() === "trusted-home-host-token",
    "signed-in Home did not keep its authority token",
  );
  await waitUntil(
    () => requests.some((request) => request.url === "/api/apps/home/summary"),
    "signed-in Home did not read its summary",
  );
  await waitUntil(
    () => requests.some((request) => request.url === "/api/home/cli-mint/waiting"),
    "signed-in Home did not start the CLI-mint poller",
  );
  await waitUntil(
    () => requests.some((request) => request.url.startsWith("/api/home/publisher-trust/")),
    "signed-in Home did not start the publisher-trust poller",
  );

  const shellFrame = elementForSelector("#active-shell-frame");
  const shellRoot = elementForSelector("#active-shell-root");
  shellRoot.dataset.target = "home-gui";
  const shellRoute = "/apps/home/gui/#home_token=surviving-shell-token";
  shellFrame.dataset.route = shellRoute;
  shellFrame.src = shellRoute;
  const shellWindow = { postMessage() {} };
  shellFrame.contentWindow = shellWindow;

  cliMintPrompt.hidden = false;
  publisherPrompt.hidden = false;
  clipboardPrompt.hidden = false;
  transactionDialog.open = true;
  const typed = ["#home-recovery-password", "#home-owner-recovery-code"].map(elementForSelector);
  for (const field of typed) field.value = "typed before the lock";

  let releaseMint;
  mintWait = new Promise((resolve) => {
    releaseMint = resolve;
  });
  mintRequests = [{
    request_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    status: "pending",
  }];
  const { refreshHomeCliMintPrompt, manageWalletSignin } = await import(
    "../capsules/home/browser/shell-auth.js?v=home-sixth-1"
  );
  const mintRefresh = refreshHomeCliMintPrompt();
  await waitUntil(
    () => requests.filter((request) => request.url === "/api/home/cli-mint/waiting").length >= 2,
    "the delayed CLI-mint poll did not start",
  );

  let releaseWalletLoad;
  let walletLoadStarted = false;
  const walletLoad = new Promise((resolve) => {
    releaseWalletLoad = resolve;
  });
  void manageWalletSignin({
    action: "add",
    loadConnected: async () => {
      walletLoadStarted = true;
      await walletLoad;
      return [];
    },
    sessionCurrent: () => true,
    isCurrent: () => true,
  });
  await waitUntil(
    () => walletLoadStarted,
    "wallet management did not start loading",
  );

  for (const listener of windowListeners.get("message") || []) {
    listener({
      origin: "null",
      source: shellWindow,
      data: {
        type: "home:request-unlock",
        requestId: "lock-1",
        homeToken: "surviving-shell-token",
      },
    });
  }
  await waitUntil(
    () => elementForSelector("#home-unlock").hidden === false,
    "lock request did not show the lock screen",
  );

  assert.equal(cliMintPrompt.hidden, true, "CLI-mint prompt stayed above the lock screen");
  assert.equal(
    publisherPrompt.hidden,
    true,
    "publisher-trust prompt stayed above the lock screen",
  );
  assert.equal(clipboardPrompt.hidden, true, "Home prompt stayed above the lock screen");
  assert.equal(transactionDialog.open, false, "an open dialog stayed above the lock screen");
  assert.equal(getHomeAuthorityToken(), "", "locking Home kept the authority token");
  assert.deepEqual(typed.map((field) => field.value), ["", ""], "the sign-in form kept what was typed before the lock");
  const mintPollsBefore = requests.filter((request) =>
    request.url === "/api/home/cli-mint/waiting"
    || request.url.startsWith("/api/home/publisher-trust/"),
  ).length;
  for (const timer of intervals.values()) {
    if (timer.delay === 2000) timer.callback();
  }
  await pause();
  const mintPollsAfter = requests.filter((request) =>
    request.url === "/api/home/cli-mint/waiting"
    || request.url.startsWith("/api/home/publisher-trust/"),
  ).length;
  assert.equal(
    mintPollsAfter,
    mintPollsBefore,
    "locking Home left a CLI-mint or publisher-trust poller running",
  );

  releaseMint();
  releaseWalletLoad();
  await mintRefresh;
  await pause();
  await pause();
  assert.equal(
    cliMintPrompt.hidden,
    true,
    "an in-flight CLI-mint poll reopened the prompt above the lock screen",
  );
  assert.equal(
    createdDialogs.some((dialog) => dialog.open) || transactionDialog.open,
    false,
    "a wallet management dialog reopened above the lock screen",
  );
  mintWait = null;
  mintRequests = [];

  const summaryReadsBefore = requests.filter((request) =>
    request.url === "/api/apps/home/summary"
  ).length;
  document.hidden = false;
  for (const listener of documentListeners.get("visibilitychange") || []) listener();
  for (const listener of windowListeners.get("pageshow") || []) listener();
  await pause();
  await pause();
  assert.equal(
    elementForSelector("#home-unlock").hidden,
    false,
    "a tab switch hid the lock screen",
  );
  assert.equal(
    requests.filter((request) => request.url === "/api/apps/home/summary").length,
    summaryReadsBefore,
    "a tab switch refreshed Home while it was locked",
  );
  assert.equal(
    document.body.dataset.homeAuthority,
    "unsigned",
    "a tab switch restored signed Home authority while locked",
  );
  } finally {
    await cancelHomeWalletSignin();
  }
});
