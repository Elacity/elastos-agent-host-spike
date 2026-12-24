import assert from "node:assert/strict";
import test from "node:test";

// The real shell-auth module on a minimal page: lock face, card and buttons.
class FakeElement {
  constructor() {
    this.hidden = false;
    this.disabled = false;
    this.textContent = "";
    this.value = "";
    this.title = "";
    this.type = "";
    this.className = "";
    this.dataset = {};
    this.children = [];
    this.attributes = new Map();
    this.listeners = new Map();
    this.style = { setProperty() {}, removeProperty() {} };
    this.classList = { add() {}, remove() {}, toggle() {}, contains: () => false };
  }

  get firstChild() {
    return this.children[0] || null;
  }

  appendChild(child) {
    this.children.push(child);
    return child;
  }

  removeChild(child) {
    const index = this.children.indexOf(child);
    if (index >= 0) this.children.splice(index, 1);
    return child;
  }

  setAttribute(name, value) {
    this.attributes.set(name, String(value));
  }

  addEventListener(type, callback) {
    this.listeners.set(type, callback);
  }

  click() {
    this.listeners.get("click")?.({ target: this });
  }

  focus() {
    globalThis.document.activeElement = this;
  }
}

const elements = new Map();
const element = (selector) => {
  if (!elements.has(selector)) elements.set(selector, new FakeElement());
  return elements.get(selector);
};
globalThis.document = {
  body: { dataset: {} },
  activeElement: null,
  querySelector: element,
  querySelectorAll: () => [],
  getElementById: (id) => element(`#${id}`),
  createElement: () => new FakeElement(),
};
globalThis.location = new URL("http://localhost:61180/home/");
const windowListeners = new Map();
globalThis.window = {
  PublicKeyCredential: function PublicKeyCredential() {},
  location: globalThis.location,
  sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} },
  matchMedia: () => ({ matches: false }),
  setTimeout,
  clearTimeout,
  setInterval: () => 1,
  clearInterval() {},
  addEventListener(type, callback) {
    const listeners = windowListeners.get(type) || [];
    listeners.push(callback);
    windowListeners.set(type, listeners);
  },
  dispatchEvent() { return true; },
  dispatchEvent() { return true; },
  atob,
  btoa,
};

let credentials = {};
Object.defineProperty(globalThis, "navigator", {
  configurable: true,
  value: { credentials: { get: (...args) => credentials.get(...args), create: (...args) => credentials.create(...args) } },
});

let routes = {};
const requests = [];
function abortError() {
  const error = new Error("aborted");
  error.name = "AbortError";
  return error;
}

globalThis.fetch = async (url, init = {}) => {
  requests.push({
    url,
    body: init.body ? JSON.parse(init.body) : null,
    headers: init.headers || {},
    signal: init.signal,
  });
  if (init.signal?.aborted) throw abortError();
  const route = routes[url];
  if (!route) throw new TypeError("Failed to fetch");
  const { status = 200, body = {}, retryAfter } = await route();
  return {
    ok: status >= 200 && status < 300,
    status,
    statusText: status === 403 ? "Forbidden" : "",
    headers: { get: name => name === "retry-after" ? retryAfter : null },
    text: async () => (typeof body === "string" ? body : JSON.stringify(body)),
    json: async () => body,
  };
};

const fakeCredential = () => ({
  id: "AQ",
  rawId: new Uint8Array([1]).buffer,
  type: "public-key",
  response: {
    clientDataJSON: new Uint8Array([2]).buffer,
    authenticatorData: new Uint8Array([3]).buffer,
    signature: new Uint8Array([4]).buffer,
    attestationObject: new Uint8Array([5]).buffer,
    userHandle: null,
  },
});

const settle = async () => {
  for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
};

const {
  addAccountPasskey,
  approveHomeCliMintRequest,
  bindHomeUnlock,
  cancelShownHomeCliMint,
  closeWalletSignin,
  recoveryImportIncompleteMessage,
  profileReadinessActionTarget,
  refreshHomeCliMintPrompt,
  refreshHomeSession,
  requestPasskeyStepUp,
  setHomeAuthorityToken,
  showHomeUnlock,
  stopHomeCliMintWatch,
  terminalRequestCode,
} = await import("./shell-auth.js");
const { getHomeAuthorityToken } = await import("./shell-core.js?v=home-wallpaper-20261030b");

routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
await showHomeUnlock(() => {});
bindHomeUnlock();
const faceStatus = element("#home-unlock-face-status");

async function signInOnLockFace() {
  assert.equal(element(".home-unlock-face").hidden, false, "the lock face is the sign-in surface");
  assert.equal(element(".home-unlock-card").hidden, true);
  element("#home-unlock-person").click();
  await settle();
  assert.equal(faceStatus.hidden, false, "the failure is visible on the lock face");
  assert.doesNotMatch(faceStatus.textContent.replace(/\b\d+ seconds\b/g, ""), /\d{3}|request failed|enrollment|credential|Error/i);
  return faceStatus.textContent;
}

const begin = () => ({ body: { ceremony_id: "c1", options: { publicKey: { challenge: "AA" } } } });

test("a passkey Home rejects shows one plain reason and one next step on the lock face", async () => {
  routes["/api/auth/passkey/authenticate/begin"] = begin;
  routes["/api/auth/passkey/authenticate/complete"] = () => ({ status: 403, body: "owner enrollment unavailable" });
  credentials = { get: async () => fakeCredential() };
  assert.equal(
    await signInOnLockFace(),
    "Home did not accept this passkey. Use the passkey you created for this Home.",
  );
  assert.equal(faceStatus.dataset.tone, "error");
});

test("a cancelled passkey prompt says so and how to retry", async () => {
  routes["/api/auth/passkey/authenticate/begin"] = begin;
  credentials = { get: async () => null };
  assert.equal(await signInOnLockFace(), "No passkey was used. Select your account to try again.");
  assert.equal(faceStatus.dataset.tone, "muted");
});

test("a busy or unreachable Home is named, not shown as a status code", async () => {
  routes["/api/auth/passkey/authenticate/begin"] = () => ({ status: 429, body: "Passkey sign-in is busy." });
  assert.equal(await signInOnLockFace(), "Sign-in is busy. Try again in 300 seconds.");
  delete routes["/api/auth/passkey/authenticate/begin"];
  assert.equal(
    await signInOnLockFace(),
    "Home is not responding. Check that ElastOS is running, then try again.",
  );
});

test("passkey sign-in shows the server wait rounded up to whole seconds", async () => {
  routes["/api/auth/passkey/authenticate/begin"] = () => ({status:429,retryAfter:"181",body:"Busy"});
  assert.equal(await signInOnLockFace(), "Sign-in is busy. Try again in 181 seconds.");
});

test("adding a passkey takes a fresh approval first and carries the System launch", async () => {
  requests.length = 0;
  const calls = [];
  routes["/api/auth/passkey-step-up/begin"] = () => ({
    body: {
      schema: "elastos.auth.passkey-step-up.begin.result/v1",
      ceremony_id: "step-up-1",
      options: { publicKey: { challenge: "AA" } },
    },
  });
  routes["/api/auth/passkey-step-up/complete"] = () => ({
    body: { schema: "elastos.auth.passkey-step-up.complete.result/v1", step_up_token: "fresh-approval" },
  });
  routes["/api/auth/passkey/add/begin"] = () => ({
    body: {
      schema: "elastos.auth.passkey.add.begin/v1",
      ceremony_id: "add-1",
      options: { publicKey: { challenge: "AA", user: { id: "AQ", name: "Anders · ElastOS Home (localhost:8090)", displayName: "Anders · ElastOS Home (localhost:8090)" } } },
    },
  });
  routes["/api/auth/passkey/add/complete"] = () => ({
    body: { schema: "elastos.auth.passkey.add.result/v1", proof_binding_id: "proof:passkey:new", role: "admin" },
  });
  credentials = {
    get: async () => { calls.push("approve"); return fakeCredential(); },
    create: async ({ publicKey }) => {
      assert.equal(publicKey.user.name, "Anders · ElastOS Home (localhost:8090)");
      assert.equal(publicKey.user.displayName, publicKey.user.name);
      assert.deepEqual(new Uint8Array(publicKey.user.id), new Uint8Array([1]));
      calls.push("create");
      const credential = fakeCredential();
      credential.authenticatorAttachment = "cross-platform";
      credential.response.getTransports = () => ["hybrid", "internal"];
      return credential;
    },
  };
  assert.deepEqual(await addAccountPasskey("system-launch"), { role: "admin" });
  assert.deepEqual(calls, ["approve", "create"]);
  const byUrl = Object.fromEntries(requests.map((request) => [request.url, request.body]));
  assert.equal(byUrl["/api/auth/passkey-step-up/begin"].operation, "auth.passkey.add");
  assert.equal(byUrl["/api/auth/passkey-step-up/begin"].app_token, "system-launch");
  assert.equal(byUrl["/api/auth/passkey/add/begin"].step_up_token, "fresh-approval");
  assert.equal(byUrl["/api/auth/passkey/add/begin"].app_token, "system-launch");
  assert.equal(byUrl["/api/auth/passkey/add/complete"].ceremony_id, "add-1");
  assert.equal(byUrl["/api/auth/passkey/add/complete"].response.authenticatorAttachment, "cross-platform");
  assert.deepEqual(byUrl["/api/auth/passkey/add/complete"].response.response.transports, ["hybrid", "internal"]);
  assert.equal(byUrl["/api/auth/passkey/add/complete"].app_token, "system-launch");
});

test("a refused or cancelled passkey add is one plain sentence", async () => {
  credentials = {
    get: async () => fakeCredential(),
    create: async () => null,
  };
  await assert.rejects(addAccountPasskey("system-launch"), {
    message: "No new passkey was created. Select Add passkey to try again.",
  });
  routes["/api/auth/passkey/add/begin"] = () => ({ status: 403, body: "passkey step-up token has already been used" });
  await assert.rejects(addAccountPasskey("system-launch"), {
    message: "Home did not add the passkey. Select Add passkey to try again.",
  });
});

test("recovery says it worked when only the Home's recovery record is missing", () => {
  const imported = (wallet, people, audit) => ({
    schema: "elastos.full-recovery-bundle.import.response/v2",
    wallet_restore: { status: wallet },
    people_identity_restore: { status: people },
    runtime_audit: { status: audit },
  });
  assert.equal(recoveryImportIncompleteMessage(imported("complete", "restored", "complete")), "");
  const auditOnly = recoveryImportIncompleteMessage(imported("complete", "restored", "incomplete"));
  assert.match(auditOnly, /^Your account, Profile and Wallet were recovered\./);
  assert.doesNotMatch(auditOnly, /could not finish|failed|needs completion/i);
  assert.match(auditOnly, /Choose the same kit again to finish it\.$/);
  for (const response of [
    imported("incomplete", "restored", "complete"),
    imported("complete", "incomplete", "incomplete"),
  ]) {
    assert.equal(recoveryImportIncompleteMessage(response),
      "The root was recovered. Profile or Wallet recovery still needs completion. Choose the same kit again to retry safely.");
  }
  assert.match(recoveryImportIncompleteMessage(imported("complete", "absent", "complete")),
    /has no signed Profile or name/);
});

const CLI_REQUEST = "ab".repeat(16);

function cliMintRoutes() {
  routes["/api/home/cli-mint/waiting"] = () => ({
    body: {
      schema: "elastos.home.cli-mint.waiting.result/v1",
      requests: [{
        request_id: CLI_REQUEST,
        operation: "home-cli.export-grant",
        expires_at: 1,
        status: "pending",
      }],
    },
  });
  routes["/api/home/cli-mint/begin"] = () => ({
    body: {
      schema: "elastos.home.cli-mint.begin.result/v1",
      request_id: CLI_REQUEST,
      options: { publicKey: { challenge: "AA", allowCredentials: [] } },
      expires_at: 1,
    },
  });
  routes["/api/home/cli-mint/approve"] = () => ({
    body: {
      schema: "elastos.home.cli-mint.approve.result/v1",
      request_id: CLI_REQUEST,
      status: "approved",
    },
  });
}

test("a waiting terminal shows the passkey prompt and begin runs before approve", async () => {
  setHomeAuthorityToken("home-admin-token");
  cliMintRoutes();
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  requests.length = 0;
  await refreshHomeCliMintPrompt();
  assert.equal(prompt.hidden, false);
  assert.match(element("#home-cli-mint-copy").textContent, /passkey/);
  assert.match(element("#home-cli-mint-copy").textContent, /ABAB-ABAB/);
  assert.equal(prompt.dataset.requestId, CLI_REQUEST);
  assert.equal(prompt.dataset.mode, "approve");
  requests.length = 0;
  const calls = [];
  credentials = {
    get: async () => {
      calls.push("get");
      return fakeCredential();
    },
  };
  element("#home-cli-mint-approve").click();
  await settle();
  assert.deepEqual(calls, ["get"]);
  const urls = requests.map((request) => request.url);
  assert.deepEqual(urls, ["/api/home/cli-mint/begin", "/api/home/cli-mint/approve"]);
  assert.ok(urls.indexOf("/api/home/cli-mint/begin") < urls.indexOf("/api/home/cli-mint/approve"));
  assert.equal(requests[0].body.schema, "elastos.home.cli-mint.begin/v1");
  assert.equal(requests[0].body.request_id, CLI_REQUEST);
  assert.equal(requests[0].headers["x-elastos-home-token"], "home-admin-token");
  assert.equal(requests[1].body.schema, "elastos.home.cli-mint.approve/v1");
  assert.equal(requests[1].body.request_id, CLI_REQUEST);
  assert.equal(requests[1].headers["x-elastos-home-token"], "home-admin-token");
  assert.equal(requests[1].body.response.type, "public-key");
  assert.equal(prompt.hidden, true);
});

test("the card names the one change a terminal asks for", async () => {
  setHomeAuthorityToken("home-admin-token");
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  routes["/api/home/cli-mint/waiting"] = () => ({ body: {
    schema: "elastos.home.cli-mint.waiting.result/v1",
    requests: [{ request_id: CLI_REQUEST, status: "pending", summary: "Remove notes and keep its saved data." }],
  } });
  await refreshHomeCliMintPrompt();
  const copy = element("#home-cli-mint-copy").textContent;
  assert.match(copy, /asks for one change: Remove notes and keep its saved data\. Use your passkey to allow only this/);
  assert.doesNotMatch(copy, /launch Home apps/);
  prompt.hidden = true;
});

test("the terminal prompt does not approve when begin fails", async () => {
  setHomeAuthorityToken("home-admin-token");
  cliMintRoutes();
  routes["/api/home/cli-mint/begin"] = () => ({ status: 400, body: "cli mint request is not waiting for approval" });
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  prompt.dataset.mode = "approve";
  prompt.dataset.requestId = CLI_REQUEST;
  requests.length = 0;
  credentials = { get: async () => fakeCredential() };
  await assert.rejects(approveHomeCliMintRequest(), /request failed: 400/);
  assert.match(
    element("#home-cli-mint-status").textContent,
    /did not approve the terminal/,
  );
  assert.deepEqual(requests.map((request) => request.url), ["/api/home/cli-mint/begin"]);
});

const OTHER_REQUEST = "cd".repeat(16);
const MIXED_REQUEST = "0123456789abcdef0123456789abcdef";

function waitingRoute(ids) {
  routes["/api/home/cli-mint/waiting"] = () => ({
    body: {
      schema: "elastos.home.cli-mint.waiting.result/v1",
      requests: ids.map((requestId) => ({
        request_id: requestId,
        operation: "home-cli.export-grant",
        expires_at: 1,
        status: "pending",
      })),
    },
  });
}

test("the prompt shows the same code the terminal prints", async () => {
  assert.equal(terminalRequestCode(MIXED_REQUEST), "0123-4567");
  assert.equal(terminalRequestCode(CLI_REQUEST), "ABAB-ABAB");
  assert.match(terminalRequestCode(MIXED_REQUEST), /^[0-9A-F]{4}-[0-9A-F]{4}$/);
  setHomeAuthorityToken("home-admin-token");
  waitingRoute([MIXED_REQUEST]);
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  delete prompt.dataset.requestId;
  delete prompt.dataset.mode;
  await refreshHomeCliMintPrompt();
  const copy = element("#home-cli-mint-copy").textContent;
  assert.match(copy, /0123-4567/);
  assert.equal(copy.includes(MIXED_REQUEST), false);
  assert.equal(prompt.dataset.requestId, MIXED_REQUEST);
});

test("two pending requests ask the owner to pick and show both codes", async () => {
  setHomeAuthorityToken("home-admin-token");
  waitingRoute([CLI_REQUEST, OTHER_REQUEST]);
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  delete prompt.dataset.requestId;
  delete prompt.dataset.mode;
  delete prompt.dataset.choiceKey;
  await refreshHomeCliMintPrompt();
  const copy = element("#home-cli-mint-copy").textContent;
  assert.match(copy, /Choose/);
  assert.match(copy, /ABAB-ABAB/);
  assert.match(copy, /CDCD-CDCD/);
  assert.equal(prompt.dataset.mode, "pick");
  assert.equal(prompt.dataset.requestId, undefined);
  assert.equal(element("#home-cli-mint-approve").hidden, true);
  const labels = element("#home-cli-mint-choices").children.map((child) => child.textContent);
  assert.deepEqual(labels, ["ABAB-ABAB", "CDCD-CDCD"]);
  element("#home-cli-mint-choices").children[1].click();
  assert.equal(prompt.dataset.mode, "approve");
  assert.equal(prompt.dataset.requestId, OTHER_REQUEST);
  assert.match(element("#home-cli-mint-copy").textContent, /CDCD-CDCD/);
  assert.equal(element("#home-cli-mint-approve").hidden, false);
});

test("an open prompt stays bound to the request it opened for", async () => {
  setHomeAuthorityToken("home-admin-token");
  waitingRoute([CLI_REQUEST]);
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  delete prompt.dataset.requestId;
  delete prompt.dataset.mode;
  await refreshHomeCliMintPrompt();
  assert.equal(prompt.dataset.requestId, CLI_REQUEST);
  waitingRoute([OTHER_REQUEST, CLI_REQUEST]);
  await refreshHomeCliMintPrompt();
  assert.equal(prompt.dataset.mode, "approve");
  assert.equal(prompt.dataset.requestId, CLI_REQUEST);
  assert.match(element("#home-cli-mint-copy").textContent, /ABAB-ABAB/);
  waitingRoute([OTHER_REQUEST]);
  await refreshHomeCliMintPrompt();
  assert.equal(prompt.hidden, true);
  assert.notEqual(prompt.dataset.requestId, OTHER_REQUEST);
  await refreshHomeCliMintPrompt();
  assert.equal(prompt.dataset.requestId, OTHER_REQUEST);
  assert.equal(prompt.hidden, false);
});

test("a dismissed passkey cancels the terminal request", async () => {
  setHomeAuthorityToken("home-admin-token");
  cliMintRoutes();
  routes["/api/home/cli-mint/cancel"] = () => ({
    body: {
      schema: "elastos.home.cli-mint.cancel.result/v1",
      request_id: CLI_REQUEST,
      status: "cancelled",
    },
  });
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = false;
  prompt.dataset.mode = "approve";
  prompt.dataset.requestId = CLI_REQUEST;
  requests.length = 0;
  credentials = {
    get: async () => {
      const error = new Error("The operation either timed out or was not allowed.");
      error.name = "NotAllowedError";
      throw error;
    },
  };
  await assert.rejects(approveHomeCliMintRequest(), /not allowed/);
  const cancel = requests.find((request) => request.url === "/api/home/cli-mint/cancel");
  assert.equal(cancel.body.request_id, CLI_REQUEST);
  assert.match(element("#home-cli-mint-status").textContent, /No passkey was used/);
  assert.doesNotMatch(element("#home-cli-mint-status").textContent, /Use passkey to try again/);
});

test("an already started request does not offer the same passkey again", async () => {
  setHomeAuthorityToken("home-admin-token");
  cliMintRoutes();
  routes["/api/home/cli-mint/begin"] = () => ({
    status: 400,
    body: "cli mint request is already waiting for approval",
  });
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = false;
  prompt.dataset.mode = "approve";
  prompt.dataset.requestId = CLI_REQUEST;
  requests.length = 0;
  credentials = { get: async () => { throw new Error("the passkey prompt must not open"); } };
  await assert.rejects(approveHomeCliMintRequest(), /already waiting/);
  assert.match(element("#home-cli-mint-status").textContent, /Select Cancel/);
  assert.doesNotMatch(element("#home-cli-mint-status").textContent, /Use passkey to try again/);
  assert.deepEqual(requests.map((request) => request.url), ["/api/home/cli-mint/begin"]);
});

test("a failed approval cancels the begun request", async () => {
  setHomeAuthorityToken("home-admin-token");
  cliMintRoutes();
  routes["/api/home/cli-mint/approve"] = () => ({ status: 400, body: "Signature verification failed" });
  routes["/api/home/cli-mint/cancel"] = () => ({
    body: {
      schema: "elastos.home.cli-mint.cancel.result/v1",
      request_id: CLI_REQUEST,
      status: "cancelled",
    },
  });
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = false;
  prompt.dataset.mode = "approve";
  prompt.dataset.requestId = CLI_REQUEST;
  requests.length = 0;
  credentials = { get: async () => fakeCredential() };
  await assert.rejects(approveHomeCliMintRequest(), /request failed: 400/);
  assert.ok(requests.some((request) => request.url === "/api/home/cli-mint/cancel"));
  assert.match(element("#home-cli-mint-status").textContent, /Run the command again/);
  assert.doesNotMatch(element("#home-cli-mint-status").textContent, /Use passkey to try again/);
});

test("a cancel during the commit window does not say Home did not approve", async () => {
  setHomeAuthorityToken("home-admin-token");
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = false;
  prompt.dataset.mode = "approve";
  prompt.dataset.requestId = CLI_REQUEST;
  routes["/api/home/cli-mint/cancel"] = () => ({
    status: 400,
    body: "cli mint request is already decided",
  });
  requests.length = 0;
  await cancelShownHomeCliMint();
  const status = element("#home-cli-mint-status").textContent;
  assert.match(status, /Too late to cancel/);
  assert.match(status, /sign out/i);
  assert.doesNotMatch(status, /did not approve/);
  assert.equal(prompt.hidden, false);
  assert.equal(prompt.dataset.requestId, CLI_REQUEST);
});

test("first-account and guest creation preserve Runtime's passkey label and user id", async () => {
  for (const guest of [false, true]) {
    routes["/api/auth/passkey/status"] = () => ({ body: { registered: guest, guest_registration_enabled: guest } });
    const storage = new Map();
    window.sessionStorage = {
      getItem: (key) => storage.get(key) || null,
      setItem: (key, value) => storage.set(key, value),
      removeItem: (key) => storage.delete(key),
    };
    await showHomeUnlock(() => {});
    if (guest) element("#home-unlock-create").click();
    element("#home-unlock-name").value = "Anders";
    const label = "Anders · ElastOS Home (localhost:61180)";
    routes["/api/auth/passkey/register/begin"] = () => ({ body: {
      schema: "elastos.auth.passkey.register.begin/v1", ceremony_id: "named-create",
      options: { publicKey: { challenge: "AA", user: { id: "AQ", name: label, displayName: label } } },
    } });
    let created;
    credentials = { create: async ({ publicKey }) => { created = publicKey.user; return null; } };
    element("#home-unlock-primary").click();
    await settle();
    assert.equal(created?.name, label, `guest=${guest}`);
    assert.equal(created.displayName, label);
    assert.deepEqual(new Uint8Array(created.id), new Uint8Array([1]));
  }
});

test("owner recovery preserves Runtime's passkey label and user id", async () => {
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
  window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  await showHomeUnlock(() => {});
  element("#home-recover-owner").click();
  element("#home-owner-recovery-code").value = "fixture-code";
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } });
  element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
  await element("#home-recovery-file").listeners.get("change")();
  const label = "Account recovery · ElastOS Home (localhost:61180)";
  routes["/api/auth/owner-recovery/begin"] = () => ({ body: {
    schema: "elastos.auth.passkey.register.begin/v1", ceremony_id: "named-recovery",
    options: { publicKey: { challenge: "AA", user: { id: "AQ", name: label, displayName: label } } },
  } });
  let created;
  credentials = { create: async ({ publicKey }) => { created = publicKey.user; return null; } };
  element("#home-unlock-primary").click();
  await settle();
  assert.equal(created?.name, label);
  assert.equal(created.displayName, label);
  assert.deepEqual(new Uint8Array(created.id), new Uint8Array([1]));
});
test("wallet sign-in opens the account when the contract result has no enrollment metadata", () => {
  const response = {app_token:"home", session_id:"session", principal_id:"principal:alex", proof_binding_id:"wallet:one"};
  assert.equal(profileReadinessActionTarget(response, {walletSignin:true}), "");
  assert.equal(profileReadinessActionTarget({}), "system", "passkey enrollment keeps its Profile check");
  assert.equal(profileReadinessActionTarget({...response, profile_readiness:{schema:"elastos.profile.readiness/v1",status:"setup_required"}}, {walletSignin:true}), "system", "explicit Runtime readiness still owns setup");
  assert.equal(profileReadinessActionTarget({...response, profile_readiness:{schema:"elastos.profile.readiness/v1",status:"ready"}}, {walletSignin:true}), "");
});

test("Home has one Sign in entry and offers choices in its sign-in sheet", async () => {
  const {readFile} = await import("node:fs/promises");
  const markup = await readFile(new URL("./index.html", import.meta.url), "utf8");
  assert.doesNotMatch(markup, /Other options|data-home-signin-options/);
  routes["/api/auth/passkey/status"] = () => ({body:{registered:true,wallet_signin_available:true,wallet_signin_connectors:["wallet-metamask"]}});
  await showHomeUnlock(() => {});
  assert.equal(element("#home-unlock-person").disabled, false);
  routes["/api/auth/passkey/status"] = () => ({body:{registered:true}});
});

test("opening Home keeps wallet identities out of browser storage", async () => {
 const values=new Map();
 globalThis.localStorage={getItem:k=>values.get(k),setItem:(k,v)=>values.set(k,v),removeItem:k=>values.delete(k)};
 try {
  routes['/api/auth/passkey/status']=()=>({body:{registered:true}});
  await showHomeUnlock(()=>{});assert.deepEqual([...values.keys()],[]);
 } finally {delete globalThis.localStorage;}
});

function pressEscape() {
  for (const listener of windowListeners.get("keydown") || []) {
    listener({ key: "Escape", preventDefault() {} });
  }
}

test("Escape cancels a waiting terminal grant", async () => {
  setHomeAuthorityToken("home-admin-token");
  cliMintRoutes();
  routes["/api/home/cli-mint/cancel"] = () => ({
    body: {
      schema: "elastos.home.cli-mint.cancel.result/v1",
      request_id: CLI_REQUEST,
      status: "cancelled",
    },
  });
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  requests.length = 0;
  await refreshHomeCliMintPrompt();
  assert.equal(prompt.hidden, false);
  pressEscape();
  await settle();
  assert.equal(prompt.hidden, true);
  assert.equal(requests.some((request) => request.url === "/api/home/cli-mint/cancel"), true);
});

test("a fresh session refresh ignores an older in-flight grant", async () => {
  setHomeAuthorityToken("token:alice");
  let releaseAlice;
  const aliceHeld = new Promise((resolve) => {
    releaseAlice = resolve;
  });
  let refreshCount = 0;
  routes["/api/auth/sessions/refresh"] = async () => {
    refreshCount += 1;
    if (refreshCount === 1) {
      await aliceHeld;
      return {
        body: {
          home_token: "token:alice",
          principal_id: "alice",
          session_id: "session:alice",
        },
      };
    }
    return {
      body: {
        home_token: "token:bob",
        principal_id: "bob",
        session_id: "session:bob",
      },
    };
  };
  const first = refreshHomeSession();
  try {
    await settle();
    const firstSignal = requests.find((request) => request.url === "/api/auth/sessions/refresh")?.signal;
    const second = refreshHomeSession({ fresh: true });
    await settle();
    assert.equal(refreshCount, 2, "a fresh refresh starts its own request");
    const bob = await second;
    assert.equal(firstSignal?.aborted, true, "the older refresh is aborted");
    assert.equal(bob.principal_id, "bob");
    assert.equal(getHomeAuthorityToken(), "token:bob");
    releaseAlice();
    await first;
    await settle();
    assert.equal(getHomeAuthorityToken(), "token:bob", "the older grant does not return");
  } finally {
    releaseAlice();
    await first.catch(() => {});
  }
});

test("Escape closes the terminal picker without approving", async () => {
  setHomeAuthorityToken("home-admin-token");
  waitingRoute([CLI_REQUEST, OTHER_REQUEST]);
  routes["/api/home/cli-mint/cancel"] = () => ({
    body: {
      schema: "elastos.home.cli-mint.cancel.result/v1",
      request_id: CLI_REQUEST,
      status: "cancelled",
    },
  });
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  delete prompt.dataset.requestId;
  delete prompt.dataset.mode;
  delete prompt.dataset.choiceKey;
  requests.length = 0;
  await refreshHomeCliMintPrompt();
  assert.equal(prompt.dataset.mode, "pick");
  pressEscape();
  await settle();
  assert.equal(prompt.hidden, true);
  const cancelled = requests
    .filter((request) => request.url === "/api/home/cli-mint/cancel")
    .map((request) => request.body.request_id)
    .sort();
  assert.deepEqual(cancelled, [CLI_REQUEST, OTHER_REQUEST].sort());
});

test("a waiting terminal prompt moves focus to Cancel", async () => {
  setHomeAuthorityToken("home-admin-token");
  cliMintRoutes();
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  document.activeElement = { id: "app-frame" };
  await refreshHomeCliMintPrompt();
  assert.equal(prompt.hidden, false);
  assert.equal(document.activeElement, element("#home-cli-mint-cancel"));
});

test("the terminal picker keeps Cancel visible", async () => {
  setHomeAuthorityToken("home-admin-token");
  waitingRoute([CLI_REQUEST, OTHER_REQUEST]);
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  await refreshHomeCliMintPrompt();
  assert.equal(prompt.dataset.mode, "pick");
  assert.equal(element("#home-cli-mint-cancel").hidden, false, "the picker keeps a Cancel button");
  assert.equal(element("#home-cli-mint-approve").hidden, true);
});

test("Escape cancels a waiting terminal grant while approve is busy", async () => {
  setHomeAuthorityToken("home-admin-token");
  cliMintRoutes();
  routes["/api/home/cli-mint/cancel"] = () => ({
    body: {
      schema: "elastos.home.cli-mint.cancel.result/v1",
      request_id: CLI_REQUEST,
      status: "cancelled",
    },
  });
  let releaseBegin;
  routes["/api/home/cli-mint/begin"] = () => new Promise((resolve) => {
    releaseBegin = () => resolve({
      body: {
        schema: "elastos.home.cli-mint.begin.result/v1",
        request_id: CLI_REQUEST,
        options: { publicKey: { challenge: "AA", allowCredentials: [] } },
        expires_at: 1,
      },
    });
  });
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  requests.length = 0;
  await refreshHomeCliMintPrompt();
  const approving = approveHomeCliMintRequest();
  await settle();
  pressEscape();
  await settle();
  assert.equal(requests.some((request) => request.url === "/api/home/cli-mint/cancel"), true);
  let passkeyAsked = 0;
  credentials.get = async () => {
    passkeyAsked += 1;
    return fakeCredential();
  };
  releaseBegin();
  await approving.catch(() => {});
  assert.equal(passkeyAsked, 0, "Escape does not open a passkey after the prompt closed");
  assert.equal(
    requests.some((request) => request.url === "/api/home/cli-mint/approve"),
    false,
    "Escape does not approve the terminal",
  );
});

test("Escape aborts an open terminal passkey and drops the late answer", async () => {
  setHomeAuthorityToken("home-admin-token");
  cliMintRoutes();
  routes["/api/home/cli-mint/cancel"] = () => ({
    body: {
      schema: "elastos.home.cli-mint.cancel.result/v1",
      request_id: CLI_REQUEST,
      status: "cancelled",
    },
  });
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  requests.length = 0;
  await refreshHomeCliMintPrompt();
  let passkeySignal;
  let finishPasskey;
  credentials.get = (options) => new Promise((resolve, reject) => {
    passkeySignal = options?.signal;
    finishPasskey = () => resolve(fakeCredential());
    options?.signal?.addEventListener("abort", () => reject(abortError()), { once: true });
  });
  const approving = approveHomeCliMintRequest();
  await settle();
  pressEscape();
  await settle();
  assert.equal(Boolean(passkeySignal), true, "the terminal passkey question can be aborted");
  assert.equal(passkeySignal.aborted, true, "Escape aborts the open terminal passkey");
  finishPasskey?.();
  await approving.catch(() => {});
  assert.equal(
    requests.some((request) => request.url === "/api/home/cli-mint/approve"),
    false,
    "Escape does not approve the terminal after a late passkey",
  );
  assert.equal(requests.some((request) => request.url === "/api/home/cli-mint/cancel"), true);
});

test("the terminal picker moves focus onto the prompt", async () => {
  setHomeAuthorityToken("home-admin-token");
  waitingRoute([CLI_REQUEST, OTHER_REQUEST]);
  const prompt = element("#home-cli-mint-prompt");
  prompt.hidden = true;
  document.activeElement = { id: "app-frame" };
  await refreshHomeCliMintPrompt();
  assert.equal(prompt.dataset.mode, "pick");
  const choices = element("#home-cli-mint-choices");
  assert.equal(
    document.activeElement === prompt || document.activeElement === choices.firstChild,
    true,
  );
});

for (const [change, end] of [["a person switch", () => closeWalletSignin()], ["a stopped watch", () => stopHomeCliMintWatch()]]) {
  test(`${change} ends a waiting terminal passkey and sends nothing`, async () => {
    setHomeAuthorityToken("token:alice");
    cliMintRoutes();
    const prompt = element("#home-cli-mint-prompt");
    prompt.hidden = true;
    await refreshHomeCliMintPrompt();
    let passkeySignal;
    let finishPasskey;
    credentials.get = (options) => new Promise((resolve) => {
      passkeySignal = options.signal;
      finishPasskey = () => resolve(fakeCredential());
    });
    const approving = approveHomeCliMintRequest();
    await settle();
    requests.length = 0;
    end();
    assert.equal(passkeySignal.aborted, true, "the passkey question ends");
    assert.equal(prompt.hidden, true, "the sheet closes");
    setHomeAuthorityToken("token:bob");
    waitingRoute([OTHER_REQUEST]);
    await refreshHomeCliMintPrompt();
    assert.equal(prompt.dataset.requestId, OTHER_REQUEST, "Bob's own question is not blocked");
    finishPasskey();
    await approving;
    await settle();
    assert.equal(prompt.hidden, false, "Alice's late answer leaves Bob's sheet alone");
    assert.equal(prompt.dataset.requestId, OTHER_REQUEST);
    assert.equal(element("#home-cli-mint-status").textContent, "");
    const sent = requests.map((request) => request.url);
    assert.equal(sent.includes("/api/home/cli-mint/approve"), false, "the late passkey approves nothing");
    assert.equal(sent.includes("/api/home/cli-mint/cancel"), false, "nobody cancels in Bob's name");
    stopHomeCliMintWatch();
  });
}

test("a person switch ends an app's waiting passkey and sends no proof", async () => {
  setHomeAuthorityToken("token:alice");
  routes["/api/auth/passkey-step-up/begin"] = () => ({ body: {
    schema: "elastos.auth.passkey-step-up.begin.result/v1", ceremony_id: "alice-ceremony",
    options: { publicKey: { challenge: "AA", allowCredentials: [] } },
  } });
  routes["/api/auth/passkey-step-up/cancel"] = () => ({ body: {} });
  let passkeySignal;
  let finishPasskey;
  credentials.get = (options) => new Promise((resolve) => {
    passkeySignal = options.signal;
    finishPasskey = () => resolve(fakeCredential());
  });
  requests.length = 0;
  const proof = requestPasskeyStepUp("wallet-token", "wallet.send", { amount: "1" });
  await settle();
  closeWalletSignin();
  assert.equal(passkeySignal.aborted, true, "the passkey question ends");
  finishPasskey();
  await assert.rejects(proof, { name: "AbortError" });
  assert.equal(requests.some((request) => request.url === "/api/auth/passkey-step-up/complete"), false,
    "the late passkey proves nothing");
});
