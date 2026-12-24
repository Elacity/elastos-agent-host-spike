import assert from "node:assert/strict";
import test from "node:test";

const dialogs = [];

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
}

class FakeElement {
  constructor(tag = "div") {
    this.tagName = String(tag).toUpperCase();
    this.children = [];
    this.dataset = {};
    this.style = { setProperty() {}, removeProperty() {} };
    this.hidden = false;
    this.disabled = false;
    this.open = false;
    this.textContent = "";
    this.className = "";
    this.attributes = new Map();
    this.listeners = new Map();
    this.classList = new FakeClassList();
    this.onclick = null;
  }
  addEventListener(type, callback) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push(callback);
  }
  append(...nodes) {
    for (const node of nodes) this.children.push(node);
  }
  appendChild(child) {
    this.children.push(child);
    return child;
  }
  replaceChildren(...nodes) {
    this.children = [...nodes];
    this.textContent = "";
  }
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] || null;
  }
  querySelectorAll(selector) {
    const found = [];
    const visit = (node) => {
      if (!node || typeof node !== "object") return;
      if (selector === "button" && node.tagName === "BUTTON") found.push(node);
      if (selector.startsWith(".") && node.className?.split?.(" ").includes(selector.slice(1))) {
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
  }
  getAttribute(name) {
    return this.attributes.get(name) || "";
  }
  remove() {
    this.open = false;
  }
  close() {
    this.open = false;
  }
  showModal() {
    this.open = true;
  }
  focus() {}
  click() {
    this.onclick?.();
  }
}

globalThis.HTMLElement = FakeElement;
const elements = new Map();
function elementForSelector(selector) {
  if (!elements.has(selector)) elements.set(selector, new FakeElement(selector));
  return elements.get(selector);
}

globalThis.document = {
  hidden: false,
  activeElement: null,
  body: Object.assign(elementForSelector("body"), { dataset: {} }),
  documentElement: elementForSelector("html"),
  getElementById: (id) => elementForSelector(`#${id}`),
  addEventListener() {},
  createElement(tag) {
    const element = new FakeElement(tag);
    if (tag === "dialog") dialogs.push(element);
    return element;
  },
  createElementNS(_ns, tag) {
    return new FakeElement(tag);
  },
  createTextNode(text) {
    const node = new FakeElement("#text");
    node.textContent = String(text);
    return node;
  },
  querySelector: elementForSelector,
  querySelectorAll() {
    return [];
  },
};
Object.defineProperty(globalThis, "navigator", {
  configurable: true,
  value: {},
});
globalThis.window = globalThis;
globalThis.location = {
  href: "http://localhost:61180/apps/home/",
  origin: "http://localhost:61180",
  hostname: "localhost",
};
globalThis.localStorage = { getItem: () => null, setItem() {}, removeItem() {} };
globalThis.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
globalThis.addEventListener = () => {};
globalThis.matchMedia = () => ({ matches: true });
if (typeof globalThis.crypto?.getRandomValues !== "function") {
  Object.defineProperty(globalThis, "crypto", {
    value: {
      getRandomValues(bytes) {
        bytes.fill(7);
        return bytes;
      },
    },
  });
}

const pause = () => new Promise((resolve) => setTimeout(resolve, 0));
async function waitUntil(condition, message) {
  for (let attempt = 0; attempt < 80 && !condition(); attempt += 1) await pause();
  assert.equal(condition(), true, message);
}

function jsonResponse(value) {
  return {
    ok: true,
    status: 200,
    json: async () => value,
    text: async () => JSON.stringify(value),
    headers: { get: () => null },
  };
}

test("locking Home stops an in-flight wallet change so its dialog cannot reopen", async () => {
  let sessionLive = true;
  let releaseComplete;
  const completeHold = new Promise((resolve) => {
    releaseComplete = resolve;
  });
  let completeStarted = false;
  const method = {
    proof_binding_id: "wallet:one",
    connector: "metamask",
    address: `0x${"12".repeat(20)}`,
    chain_id: 20,
    network: "",
    sign_in_enabled: true,
  };

  globalThis.fetch = async (url) => {
    const path = String(url);
    if (path === "/api/auth/wallet-methods/begin") {
      return jsonResponse({
        ceremony_id: "ceremony-remove",
        message: "Remove this wallet",
        expires_at: Date.now() / 1000 + 120,
        approval: {
          operation: "auth.wallet.method.change",
          request: {
            ceremony_id: "ceremony-remove",
            action: "remove",
            principal_id: "principal:alex",
            proof_binding_id: method.proof_binding_id,
          },
        },
      });
    }
    if (path === "/api/auth/wallet-methods/complete") {
      completeStarted = true;
      await completeHold;
      if (!sessionLive) {
        const error = new Error("Home session changed");
        error.status = 401;
        throw error;
      }
      return jsonResponse({
        status: "removed",
        proof_binding_id: method.proof_binding_id,
        sign_in_enabled: false,
      });
    }
    if (path === "/api/auth/wallet-methods") {
      return jsonResponse({ principal_id: "principal:alex", methods: [method] });
    }
    return jsonResponse({ ok: true });
  };

  const { createHomeWalletSignin } = await import(
    "../capsules/home/browser/wallet-signin-view.mjs"
  );
  const walletSignin = createHomeWalletSignin({
    approve: async () => "step-up",
    onSignin: async () => {},
    onPasskey: async () => {},
  });
  void walletSignin.start({
    action: "remove",
    method,
    token: "trusted-home-host-token",
    account: "Alex",
    accountId: "principal:alex",
    isCurrent: () => sessionLive,
    sessionCurrent: () => sessionLive,
  });
  await waitUntil(() => completeStarted, "wallet removal did not reach completion");
  assert.equal(
    dialogs.some((dialog) => dialog.open),
    true,
    "wallet removal did not show its dialog",
  );

  sessionLive = false;
  await walletSignin.cancel();
  assert.equal(
    dialogs.some((dialog) => dialog.open),
    false,
    "lock left the wallet dialog open",
  );

  releaseComplete();
  await pause();
  await pause();
  await pause();
  assert.equal(
    dialogs.some((dialog) => dialog.open),
    false,
    "an in-flight wallet change reopened a dialog after lock",
  );
  await walletSignin.cancel();
});

test("hiding the lock screen after unlock leaves a later wallet dialog open", async () => {
  const method = {
    proof_binding_id: "wallet:one",
    connector: "metamask",
    address: `0x${"12".repeat(20)}`,
    chain_id: 20,
    network: "",
    sign_in_enabled: true,
  };
  const sent = [];
  let releaseComplete;
  const completeHold = new Promise((resolve) => {
    releaseComplete = resolve;
  });
  globalThis.fetch = async (url) => {
    const path = String(url);
    sent.push(path);
    if (path === "/api/auth/passkey/status") {
      return jsonResponse({ registered: true, guest_registration_enabled: false });
    }
    if (path === "/api/auth/wallet-methods/begin") {
      return jsonResponse({
        ceremony_id: "ceremony-remove",
        message: "Remove this wallet",
        expires_at: Date.now() / 1000 + 120,
        approval: {
          operation: "auth.wallet.method.change",
          request: {
            ceremony_id: "ceremony-remove",
            action: "remove",
            principal_id: "principal:alex",
            proof_binding_id: method.proof_binding_id,
          },
        },
      });
    }
    if (path === "/api/auth/wallet-methods/complete") {
      await completeHold;
      return jsonResponse({
        status: "removed",
        proof_binding_id: method.proof_binding_id,
        sign_in_enabled: false,
      });
    }
    if (path === "/api/auth/wallet-methods") {
      return jsonResponse({ principal_id: "principal:alex", methods: [method] });
    }
    if (path === "/api/auth/passkey-step-up/begin") {
      return jsonResponse({
        schema: "elastos.auth.passkey-step-up.begin.result/v1",
        ceremony_id: "step-up-wallet",
        options: { publicKey: { challenge: "YQ", allowCredentials: [] } },
      });
    }
    if (path === "/api/auth/passkey-step-up/complete") {
      return jsonResponse({
        schema: "elastos.auth.passkey-step-up.complete.result/v1",
        step_up_token: "wallet-step-up",
      });
    }
    return jsonResponse({ ok: true });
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
  globalThis.window.PublicKeyCredential = function PublicKeyCredential() {};
  globalThis.window.atob = (value) => Buffer.from(String(value), "base64").toString("binary");
  globalThis.window.btoa = (value) => Buffer.from(String(value), "binary").toString("base64");
  globalThis.window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  globalThis.window.matchMedia = () => ({ matches: true });

  const { hideHomeUnlock, manageWalletSignin } = await import(
    "../capsules/home/browser/shell-auth.js?v=home-sixth-1"
  );
  const unlockPanel = elementForSelector("#home-unlock");
  unlockPanel.hidden = true;
  void manageWalletSignin({
    action: "remove",
    method,
    token: "trusted-home-host-token",
    account: "Alex",
    accountId: "principal:alex",
    isCurrent: () => true,
    sessionCurrent: () => true,
  });
  await waitUntil(
    () => dialogs.some((dialog) => dialog.open),
    "wallet removal did not show its dialog after unlock",
  );
  hideHomeUnlock();
  await pause();
  await pause();
  assert.equal(
    dialogs.some((dialog) => dialog.open),
    true,
    "hiding the lock screen after unlock closed a wallet dialog opened later",
  );
  assert.equal(
    sent.includes("/api/auth/wallet/cancel") || sent.includes("/api/auth/wallet-methods/cancel"),
    false,
    "hiding the lock screen after unlock cancelled the later wallet change",
  );
  releaseComplete();
});
