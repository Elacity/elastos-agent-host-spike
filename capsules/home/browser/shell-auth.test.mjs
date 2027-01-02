import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { MAX_RECOVERY_KIT_FILE_BYTES, RECOVERY_KIT_SIZE_MESSAGE } from "./recovery-kit-file.js";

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
  const { status = 200, body = {}, retryAfter, sinceLock = null } = await route();
  return {
    ok: status >= 200 && status < 300,
    status,
    statusText: status === 403 ? "Forbidden" : "",
    headers: { get: name => name === "retry-after" ? retryAfter : name === "x-elastos-since-lock" ? sinceLock : null },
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

const savedRegistration = () => {
  const createdAt = Date.now() - 1_000;
  return {
    schema: "elastos.home.pending-registration/v1",
    created_at: createdAt,
    expires_at: createdAt + (12 * 60 * 60 * 1000),
    intent: { purpose: "create", public_name: "Saved profile" },
    ceremony_id: "saved-create",
    response: {
      id: "AQ",
      rawId: "AQ",
      type: "public-key",
      authenticatorAttachment: null,
      response: {
        transports: [],
        clientDataJson: "Ag",
        attestationObject: "BQ",
      },
    },
  };
};

const settle = async () => {
  for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
};

const {
  abortHomeLock,
  addAccountPasskey,
  approveHomeCliMintRequest,
  canRequestAppPasskeyStepUp,
  bindHomeUnlock,
  cancelShownHomeCliMint,
  closeWalletSignin,
  hideHomeUnlock,
  homeSignInRanOut,
  clearPendingRegistration,
  profileReadinessActionTarget,
  refreshHomeCliMintPrompt,
  refreshHomeSession,
  renewHomeLockAbort,
  requestPasskeyStepUp,
  setHomeAuthorityToken,
  showHomeUnlock,
  stopHomeCliMintWatch,
  terminalRequestCode,
} = await import("./shell-auth.js");
const { recoveryImportIncompleteMessage, recoveryKeptMessage, recoveryRefusedMessage } = await import("./home-recovery-kit.js");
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
  assert.equal(await signInOnLockFace(), "No passkey was used. Select your account to try again. Use the browser, phone or key where you saved it. If it is gone, choose Recover.");
  assert.equal(faceStatus.dataset.tone, "muted");
});

test("a busy or unreachable Home is named, not shown as a status code", async () => {
  routes["/api/auth/passkey/authenticate/begin"] = () => ({ status: 429, body: "Passkey sign-in is busy." });
  assert.equal(await signInOnLockFace(), "Sign-in is busy. Try again in 300 seconds.");
  delete routes["/api/auth/passkey/authenticate/begin"];
  assert.equal(
    await signInOnLockFace(),
    "Home is not responding. If it is not running, open the ElastOS Home icon on its computer. If there is none, open a terminal there and run: elastos home --browser",
  );
});

// Ten seconds pass at once for whoever waits exactly that long.
function tenSeconds(t) {
  const waiting = new Set(), real = window.setTimeout, clear = window.clearTimeout;
  window.setTimeout = (fn, ms, ...rest) => {
    if (ms !== 10_000) return real(fn, ms, ...rest);
    waiting.add(fn);
    return fn;
  };
  window.clearTimeout = (timer) => waiting.delete(timer) || clear(timer);
  t.after(() => Object.assign(window, { setTimeout: real, clearTimeout: clear }));
  return async () => {
    for (const fn of [...waiting]) { waiting.delete(fn); fn(); }
    await settle();
  };
}

const SILENT = "Home is not responding. If it is not running, open the ElastOS Home icon on its computer. If there is none, open a terminal there and run: elastos home --browser";

test("a sign-in that gets no answer gives the buttons back, and lets a late one go at Home", async (t) => {
  const pass = tenSeconds(t);
  const cancelled = () => requests.filter(({ url }) => url === "/api/auth/passkey/authenticate/cancel").map(({ body }) => body.ceremony_id);
  let answer;
  routes["/api/auth/passkey/authenticate/begin"] = () => new Promise((resolve) => { answer = resolve; });
  routes["/api/auth/passkey/authenticate/cancel"] = () => ({ body: {} });
  let asked = 0;
  credentials = { get: async () => { asked += 1; return null; } };
  requests.length = 0;
  element("#home-unlock-person").click();
  await settle();
  assert.equal(element("#home-unlock-person").disabled, true);
  await pass();
  assert.equal(element("#home-unlock-person").disabled, false);
  assert.equal(faceStatus.textContent, SILENT);
  assert.deepEqual(cancelled(), []);
  answer(begin());
  await settle();
  assert.deepEqual(cancelled(), ["c1"], "Home keeps no place for it");
  assert.equal(asked, 0, "a late answer asks for no passkey");
  assert.equal(faceStatus.textContent, SILENT);
});

test("a passkey that was not used is told, also when Home does not answer any more", async (t) => {
  const pass = tenSeconds(t);
  const never = () => new Promise(() => {});
  credentials = { get: async () => null };
  routes["/api/auth/passkey/authenticate/begin"] = begin;
  routes["/api/auth/passkey/authenticate/cancel"] = never;
  element("#home-unlock-person").click();
  await settle();
  await pass();
  assert.equal(element("#home-unlock-person").disabled, false);
  assert.match(faceStatus.textContent, /^No passkey was used\./);
  delete routes["/api/auth/passkey/authenticate/cancel"];

  routes["/api/auth/passkey-step-up/begin"] = () => ({ body: {
    schema: "elastos.auth.passkey-step-up.begin.result/v1", ceremony_id: "s1", options: { publicKey: { challenge: "AA" } },
  } });
  routes["/api/auth/passkey-step-up/cancel"] = never;
  let said = "waits";
  requestPasskeyStepUp("system-launch", "auth.passkey.add", {}).catch((error) => { said = error.message; });
  await settle();
  await pass();
  assert.match(said, /passkey/);
  delete routes["/api/auth/passkey-step-up/cancel"];
});

test("passkey sign-in shows the server wait rounded up to whole seconds", async () => {
  routes["/api/auth/passkey/authenticate/begin"] = () => ({status:429,retryAfter:"181",body:"Busy"});
  assert.equal(await signInOnLockFace(), "Sign-in is busy. Try again in 181 seconds.");
});

test("a right passkey on a full disk is not called a wrong one", async () => {
  routes["/api/auth/passkey/authenticate/begin"] = begin;
  routes["/api/auth/passkey/authenticate/complete"] = () => ({ status: 507, body: "No space left on device (os error 28)" });
  credentials = { get: async () => fakeCredential() };
  assert.equal(await signInOnLockFace(), "Home could not save. Check free disk space, then try again.");
});

test("Marketplace requests passkey approval only for connecting the default pool, and an app with a tab through that tab", () => {
  assert.equal(canRequestAppPasskeyStepUp("marketplace", "protected_content.default_pool.connect"), true);
  assert.equal(canRequestAppPasskeyStepUp("marketplace", "auth.passkey.add"), false);
  for (const actor of ["creator", "custody"]) {
    assert.equal(canRequestAppPasskeyStepUp(actor, "protected_content.default_pool.connect"), false, actor);
  }
  assert.equal(canRequestAppPasskeyStepUp("library", "protected_content.default_pool.connect"), false);
  assert.equal(canRequestAppPasskeyStepUp("system", "auth.passkey.add"), true);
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
      options: { publicKey: { challenge: "AA", user: { id: "AQ", name: "Alice · ElastOS Home (localhost:8090)", displayName: "Alice · ElastOS Home (localhost:8090)" } } },
    },
  });
  routes["/api/auth/passkey/add/complete"] = () => ({
    body: { schema: "elastos.auth.passkey.add.result/v1", proof_binding_id: "proof:passkey:new", role: "admin" },
  });
  credentials = {
    get: async () => { calls.push("approve"); return fakeCredential(); },
    create: async ({ publicKey }) => {
      assert.equal(publicKey.user.name, "Alice · ElastOS Home (localhost:8090)");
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
  assert.equal(recoveryImportIncompleteMessage(imported("incomplete", "restored", "complete")),
    "Your account and Profile were recovered, but Wallet is not finished yet. Choose the same kit again to finish.");
  assert.equal(recoveryImportIncompleteMessage(imported("complete", "incomplete", "incomplete")),
    "Your account and Wallet were recovered, but your Profile or contacts are not back yet. Choose the same kit again to finish.");
  assert.match(recoveryImportIncompleteMessage(imported("complete", "absent", "complete")),
    /has no signed Profile or name/);
  // The same kit again would not bring a Profile that this Home cannot use.
  const refused = imported("complete", "incomplete", "complete");
  refused.people_identity_restore.reason = "the Profile in this Recovery Kit cannot be used";
  assert.equal(recoveryImportIncompleteMessage(refused),
    "Your account and Wallet were recovered, but Home cannot use the Profile in this kit. Reload this page and sign in. This Home then shows the next step for your Profile.");
  // Nor the contacts, and then the Profile is back.
  const contacts = imported("complete", "incomplete", "complete");
  contacts.people_identity_restore.reason = "the contacts in this Recovery Kit cannot be used. Your Profile is back";
  assert.equal(recoveryImportIncompleteMessage(contacts),
    "Your account, Profile and Wallet were recovered, but Home cannot use the contacts in this kit. Keep this kit. Reload this page and sign in.");
  for (const response of [refused, contacts]) {
    response.wallet_restore.status = "incomplete";
    assert.match(recoveryImportIncompleteMessage(response), /Choose the same kit again to finish\.$/);
  }
  // A closed Wallet takes no keys from any kit, so the person signs in and sees why.
  const closed = imported("incomplete", "restored", "complete");
  closed.wallet_restore.reason_code = "wallet_locked";
  assert.equal(recoveryImportIncompleteMessage(closed),
    "Your account and Profile were recovered, but Wallet is closed, so Home could not bring back its keys. Keep this kit. Reload this page and sign in, then open Home keys to see why.");
});

test("the sign-in page names what is back, what is not, and the step that helps, after every recovery", () => {
  const back = { all: "account, Profile and Wallet were", profile: "account and Profile were", wallet: "account and Wallet were", none: "account was" };
  const cannot = (part) => `Home cannot use the ${part} in this kit`;
  const lost = "your Profile or contacts are not back yet", partly = "Wallet is not finished yet";
  const locked = "Wallet is closed, so Home could not bring back its keys";
  const again = "Choose the same kit again to finish.", keep = "Keep this kit. Reload this page and sign in.";
  const open = "Keep this kit. Reload this page and sign in, then open Home keys to see why.";
  const system = "Reload this page and sign in. This Home then shows the next step for your Profile.";
  // For a complete, a partly finished and a closed Wallet: what is back, what is not, what helps.
  const table = [
    ["restored", "", [null, ["profile", partly, again], ["profile", locked, open]]],
    ["incomplete", "the contacts in this Recovery Kit cannot be used. Your Profile is back", [["all", cannot("contacts"), keep],
      ["profile", `${cannot("contacts")}, and ${partly}`, again], ["profile", `${cannot("contacts")}, and ${locked}`, open]]],
    ["incomplete", "the Profile in this Recovery Kit cannot be used", [["wallet", cannot("Profile"), system],
      ["none", `${cannot("Profile")}, and ${partly}`, again], ["none", `${cannot("Profile")}, and ${locked}`, open]]],
    ["incomplete", "no space left", [["wallet", lost, again], ["none", `${lost}, and ${partly}`, again], ["none", `${lost}, and ${locked}`, open]]],
    // The owner's old kit holds no Profile, so nothing says that one was recovered.
    ["absent", "", [null, ["none", partly, again], ["none", locked, open]]],
  ];
  for (const [status, reason, rows] of table) rows.forEach((row, wallet) => {
    const said = recoveryImportIncompleteMessage({
      schema: "elastos.full-recovery-bundle.import.response/v2", people_identity_restore: { status, reason },
      wallet_restore: wallet ? { status: "incomplete", reason_code: wallet === 2 ? "wallet_locked" : "wallet_provider_rejected" } : { status: "complete" },
      runtime_audit: { status: "complete" },
    }, status === "absent");
    assert.equal(said, row ? `Your ${back[row[0]]} recovered, but ${row[1]}. ${row[2]}` : "");
  });
});

test("a person reads what this Home could not take from the kit before it opens", () => {
  const left = "Not everything in this Recovery Kit came back.";
  assert.equal(recoveryKeptMessage({ people_identity_restore: { status: "restored" } }), "");
  assert.equal(recoveryKeptMessage({ left_in_kit: left }), left);
  assert.equal(recoveryKeptMessage({ left_in_kit: left, people_identity_restore: { profile_kept: true } }),
    `Recovery finished. Home kept the Profile already on it. Only what was missing came from the kit. ${left}`);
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

test("an owner who signed in with a wallet reads that a terminal waits, and closing it sends nothing", async () => {
  setHomeAuthorityToken("home-admin-token");
  waitingRoute([]);
  const prompt = element("#home-cli-mint-prompt");
  await refreshHomeCliMintPrompt();
  const waiting = (sign_in) => {
    routes["/api/home/cli-mint/waiting"] = () => ({
      body: { schema: "elastos.home.cli-mint.waiting.result/v1", requests: [], ...(sign_in ? { sign_in } : {}) },
    });
  };
  for (const close of [
    () => element("#home-cli-mint-cancel").click(),
    () => windowListeners.get("keydown").forEach((listener) => listener({ key: "Escape" })),
  ]) {
    waiting("Sign in with your passkey to do this.");
    await refreshHomeCliMintPrompt();
    assert.equal(prompt.hidden, false);
    assert.equal(element("#home-cli-mint-copy").textContent,
      "A terminal is waiting for your answer. Sign in with your passkey to do this.");
    assert.equal(element("#home-cli-mint-approve").hidden, true, "a wallet session cannot allow it");
    assert.equal(element("#home-cli-mint-cancel").textContent, "Close");
    requests.length = 0;
    close();
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(prompt.hidden, true);
    assert.deepEqual(requests, [], "closing it answers nothing");
    await refreshHomeCliMintPrompt();
    assert.equal(prompt.hidden, true, "Home says it once for what waits");
    // Nothing waits any more, so a later terminal is announced again.
    waiting("");
    await refreshHomeCliMintPrompt();
  }
  waitingRoute([CLI_REQUEST]);
  await refreshHomeCliMintPrompt();
  assert.equal(prompt.dataset.mode, "approve");
  assert.equal(element("#home-cli-mint-approve").hidden, false);
  assert.equal(element("#home-cli-mint-cancel").textContent, "Cancel");
  waitingRoute([]);
  await refreshHomeCliMintPrompt();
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
    element("#home-unlock-name").value = "Alice";
    const label = "Alice · ElastOS Home (localhost:61180)";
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

test("a Home that takes no more sign-ups says when to try again", async () => {
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: true } });
  const full = "Guest sign-up is full. Use an existing account or try again later.";
  for (const [retryAfter, wait] of [["39001", "in about 11 hours"], ["241", "in 5 minutes"], ["45", "in 45 seconds"], [null, "later"]]) {
    window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
    await showHomeUnlock(() => {});
    element("#home-unlock-create").click();
    element("#home-unlock-name").value = "Alice";
    routes["/api/auth/passkey/register/begin"] = () => ({ status: 429, retryAfter, body: full });
    element("#home-unlock-primary").click();
    await settle();
    assert.equal(faceStatus.textContent, `This Home cannot add an account yet. Try again ${wait}.`);
  }
});

// The first page makes a new account. Its quiet line leads to the kit and back.
const choose = (purpose) => {
  const line = element("#home-enrollment-switch");
  if ((line.textContent === "Back") !== (purpose === "recover")) line.click();
};

test("a Recovery Kit that has to wait is told so, on a new Home and as a guest", async () => {
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } });
  // The short limit and a full Home give the same answer with another time.
  for (const guest of [false, true]) for (const [retryAfter, wait] of [["45", "in 45 seconds"], ["39001", "in about 11 hours"]]) {
    for (const [purpose, action] of [["recover", "recover an account"], ["create", "add an account"]]) {
      routes["/api/auth/passkey/status"] = () => ({ body: { registered: guest, guest_registration_enabled: guest } });
      window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
      await showHomeUnlock(() => {});
      if (guest) element("#home-unlock-create").click();
      choose(purpose);
      element("#home-unlock-name").value = "Alice";
      if (purpose === "recover") {
        element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
        await element("#home-recovery-file").listeners.get("change")();
      }
      routes["/api/auth/passkey/register/begin"] = () => ({ status: 429, retryAfter, body: "" });
      requests.length = 0;
      await pressAndWait();
      assert.deepEqual(requests.map(({ url, body }) => [url, body?.intent.purpose]).filter(([, sent]) => sent),
        [["/api/auth/passkey/register/begin", purpose]]);
      assert.equal(faceStatus.textContent, `This Home cannot ${action} yet. Try again ${wait}.`, `guest=${guest}`);
    }
  }
});

const card = () => element("#home-unlock-status").textContent;
const setupBegin = () => ({ body: {
  schema: "elastos.auth.passkey.register.begin/v1", ceremony_id: "setup",
  options: { publicKey: { challenge: "AA", user: { id: "AQ", name: "Alice", displayName: "Alice" } } },
} });
const setupRefusal = () => ({ status: 403, body: "owner enrollment unavailable" });

async function firstSetup(status) {
  const saved = new Map();
  window.sessionStorage = { getItem: (key) => saved.get(key) || null, setItem: (key, value) => saved.set(key, value), removeItem: (key) => saved.delete(key) };
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: false, ...status } });
  routes["/api/auth/passkey/register/begin"] = setupBegin;
  let created = 0;
  credentials = { create: async () => { created += 1; return fakeCredential(); } };
  await showHomeUnlock(() => {});
  choose("create");
  element("#home-unlock-name").value = "Alice";
  return { saved, created: () => created, press: async () => { element("#home-unlock-primary").click(); await settle(); } };
}

test("a first passkey that came too late is dropped, and the next press makes a new one", async () => {
  const {readFile} = await import("node:fs/promises");
  assert.match(await readFile(new URL("../../../elastos/crates/elastos-server/src/auth.rs", import.meta.url), "utf8"),
    /write_str\("owner enrollment unavailable"\)/, "the page knows Home's refusal by this sentence");
  const setup = await firstSetup();
  routes["/api/auth/passkey/register/complete"] = setupRefusal;
  await setup.press();
  assert.equal(card(), "This took too long. Create the passkey again.");
  assert.equal(setup.saved.size, 0, "the refused passkey is kept and would be sent again");
  assert.equal(element("#home-unlock-primary").textContent, "Continue");
  assert.equal(element("#home-unlock-name").value, "Alice");
  routes["/api/auth/passkey/register/complete"] = () => ({ body: {
    schema: "elastos.auth.passkey.verify/v2", principal_id: "owner", session_id: "session", home_token: "grant" } });
  await setup.press();
  assert.equal(setup.created(), 2);
  assert.equal(card(), "Opening Home");
});

test("a refused setup of a Home that has an owner keeps the saved passkey and leads to sign-in", async () => {
  const setup = await firstSetup();
  routes["/api/auth/passkey/register/complete"] = () => {
    routes["/api/auth/passkey/status"] = () => ({ body: { registered: true } });
    return setupRefusal();
  };
  await setup.press();
  assert.equal(card(), "Home does not take this setup any more. Choose Back to sign in and try your passkey. If that does not work, ask the owner of this Home to allow new guest accounts.");
  assert.equal(element("#home-unlock-secondary").hidden, false);
  assert.equal(element("#home-unlock-secondary").textContent, "Back to sign in");
  assert.equal(setup.saved.size, 1);
});

test("a refused guest is not told to have a passkey, and a new tab begins again", async () => {
  const guestSetup = async () => {
    const setup = await firstSetup({ registered: true, guest_registration_enabled: true });
    element("#home-unlock-create").click();
    return setup;
  };
  const refused = "Home does not take this setup any more. Choose Back to sign in and try your passkey. If that does not work, open this Home in a new tab and begin again there.";
  const setup = await guestSetup();
  routes["/api/auth/passkey/register/complete"] = setupRefusal;
  await setup.press();
  assert.equal(card(), refused);
  assert.equal(setup.saved.size, 1);
  await showHomeUnlock(() => {});
  assert.equal(element("#home-unlock-title").textContent, "Resume setup");
  await setup.press();
  assert.equal(card(), refused, "a saved setup of a guest gets the same answer after a reload");
  assert.equal(setup.created(), 1);
  element("#home-unlock-secondary").click();
  assert.equal(element(".home-unlock-face").hidden, false, "Back to sign in shows the sign-in");
  const tab = await guestSetup();
  routes["/api/auth/passkey/register/complete"] = () => ({ body: {
    schema: "elastos.auth.passkey.verify/v2", principal_id: "guest", session_id: "session", home_token: "grant" } });
  await tab.press();
  assert.equal(tab.created(), 1, "the new tab makes a passkey of its own");
  assert.equal(card(), "Opening Home");
});

const PENDING = "elastos.home.pending-registration/v1";
const ANSWER = { id: "AQ", rawId: "AQ", type: "public-key", response: { clientDataJson: "AQ", attestationObject: "AQ" } };

// The page opens in a browser that still holds an attempt.
async function openWithAttempt({ owner, answer, purpose = "recover" }, status) {
  const now = Date.now(), intent = purpose === "recover" ? { purpose } : { purpose, public_name: "Olga" };
  const saved = new Map([[PENDING, JSON.stringify({ schema: PENDING, created_at: now, expires_at: now + 12 * 60 * 60 * 1000, intent,
    ceremony_id: answer ? "one" : null, response: answer ? ANSWER : null, ...(owner ? { owner: true } : {}) })]]);
  window.sessionStorage = { getItem: (key) => saved.get(key) || null, setItem: (key, value) => saved.set(key, value), removeItem: (key) => saved.delete(key) };
  routes["/api/auth/passkey/status"] = () => ({ body: status });
  await showHomeUnlock(() => {});
  return saved;
}

const NO_OWNER = { registered: false, setup_completed: false, owner_setup_pending: false };
const SETUP_OPEN = { registered: true, setup_completed: false, owner_setup_pending: true };
const SET_UP = { registered: true, setup_completed: true, owner_setup_pending: false };
// Without a passkey answer there is nothing to go on with, so the recovery begins anew.
const FIRST = "Choose your Recovery Kit first. Home will then use a passkey to restore your signed Profile and its name.";
const RESUME = "Choose your Recovery Kit again, then resume recovery with your passkey.";
const OWNER_WAY = "This Home is set up. Sign in with your passkey for it. If you have none, choose Recover.";
const GUEST_WAY = "To bring your old account back, sign in if you have a passkey for this Home. If not, create a new guest account. "
  + "Ask an admin to make that account an admin too. Then import your Recovery Kit in This Home.";
const GUEST_ASKS = GUEST_WAY.replace("If not, create", "If not, ask an admin to allow new guest accounts, then create");

test("every saved recovery opens the page that works, and says so", async () => {
  // Who began it, whether its passkey answer is saved, the Home now: the page and its words, with guests allowed and without.
  const table = [
    ["owner", "no answer", NO_OWNER, ["Welcome to your Home", FIRST], ["Welcome to your Home", FIRST]],
    ["owner", "answer", NO_OWNER, ["Resume setup", RESUME], ["Resume setup", RESUME]],
    ["owner", "no answer", SETUP_OPEN, ["Resume setup", FIRST], ["Resume setup", FIRST]],
    ["owner", "answer", SETUP_OPEN, ["Resume setup", RESUME], ["Resume setup", RESUME]],
    ["owner", "no answer", SET_UP, ["Sign in", OWNER_WAY], ["Sign in", OWNER_WAY]],
    ["owner", "answer", SET_UP, ["Resume setup", RESUME], ["Resume setup", RESUME]],
    ["guest", "no answer", NO_OWNER, ["Welcome to your Home", FIRST], ["Welcome to your Home", FIRST]],
    ["guest", "answer", NO_OWNER, ["Resume setup", RESUME], ["Resume setup", RESUME]],
    ["guest", "no answer", SETUP_OPEN, ["Resume setup", FIRST], ["Resume setup", FIRST]],
    ["guest", "answer", SETUP_OPEN, ["Resume setup", RESUME], ["Resume setup", RESUME]],
    ["guest", "no answer", SET_UP, ["Create guest account", GUEST_WAY], ["Sign in", GUEST_ASKS]],
    ["guest", "answer", SET_UP, ["Create guest account", GUEST_WAY], ["Sign in", GUEST_ASKS]],
  ];
  for (const [who, answer, home, ...pages] of table) for (const [index, [title, words]] of pages.entries()) {
    const row = `${who}, ${answer}, ${JSON.stringify(home)}, guests ${index === 0}`;
    const saved = await openWithAttempt({ owner: who === "owner", answer: answer === "answer" }, { ...home, guest_registration_enabled: index === 0 });
    const resumes = words === RESUME || words === FIRST;
    assert.equal(element("#home-unlock-title").textContent, title, row);
    assert.equal(resumes ? element("#home-unlock-copy").textContent : card(), words, row);
    if (resumes) assert.equal(card(), "", row);
    assert.equal(faceStatus.textContent, card(), row);
    assert.equal(element(".home-unlock-face").hidden, title !== "Sign in", row);
    assert.equal(element("#home-recovery-kit").hidden, !resumes, row);
    assert.equal(element("#home-unlock-name").hidden, title !== "Create guest account", row);
    assert.equal(element("#home-unlock-primary").textContent, resumes ? "Choose Recovery Kit" : title === "Sign in" ? "Sign in" : "Continue", row);
    assert.equal(saved.size, 1, `a reload says the same: ${row}`);
  }
});

test("Recover answers on the sign-in page, whatever this browser saved", async () => {
  for (const purpose of ["recover", "create"]) for (const owner of [true, false]) for (const answer of [true, false]) {
    if (!owner && !answer && purpose === "create") continue; // It opens the guest's own setup, which has no such button.
    await openWithAttempt({ owner, answer, purpose }, { ...SET_UP, guest_registration_enabled: false });
    if (element(".home-unlock-face").hidden) element("#home-unlock-secondary").click();
    assert.equal(element(".home-unlock-face").hidden, false);
    element("#home-recover-owner").click();
    assert.equal(element("#home-unlock-title").textContent, "Recover this Home", `${purpose}, owner=${owner}, answer=${answer}`);
    assert.equal(element("#home-owner-recovery-code").hidden, false);
  }
});

test("an owner whose begin got no answer is still the owner after a reload", async () => {
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } });
  for (const purpose of ["recover", "create"]) {
    const setup = await firstSetup();
    choose(purpose);
    if (purpose === "recover") {
      element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
      await element("#home-recovery-file").listeners.get("change")();
    }
    routes["/api/auth/passkey/register/begin"] = () => ({ status: 502, body: "" });
    await setup.press();
    assert.equal(setup.saved.size, 1);
    // Setup ends in another browser.
    routes["/api/auth/passkey/status"] = () => ({ body: { ...SET_UP, guest_registration_enabled: true } });
    await showHomeUnlock(() => {});
    assert.equal(element("#home-unlock-title").textContent, "Sign in");
    assert.equal(card(), OWNER_WAY);
  }
});

test("a new guest account takes the name typed for it, not an owner's or a recovery's attempt", async () => {
  for (const attempt of [{ owner: true, answer: false, purpose: "create" }, { owner: true, answer: true, purpose: "create" },
    { owner: true, answer: false }, { owner: true, answer: true }, { owner: false, answer: true }]) {
    const saved = await openWithAttempt(attempt, { ...SET_UP, guest_registration_enabled: true }), row = JSON.stringify(attempt);
    if (element(".home-unlock-face").hidden) element("#home-unlock-secondary").click();
    element("#home-unlock-create").click();
    assert.equal(element("#home-unlock-name").hidden, false, row);
    assert.equal(element("#home-unlock-name").disabled, false, row);
    assert.equal(element("#home-recovery-kit").hidden, true, row);
    element("#home-unlock-name").value = "Bo";
    routes["/api/auth/passkey/register/begin"] = () => ({ status: 502, body: "" });
    requests.length = 0;
    element("#home-unlock-primary").click();
    await settle();
    assert.deepEqual(requests.filter(({ url }) => url.endsWith("/register/begin")).map(({ body }) => body.intent), [{ purpose: "create", public_name: "Bo" }], row);
    assert.equal(JSON.parse(saved.get(PENDING)).owner, undefined, row);
  }
});

test("after a sign-in the next sign-in page does not come back to a saved recovery", async () => {
  for (const attempt of [{ owner: true, answer: false }, { owner: true, answer: true }, { owner: false, answer: false }]) {
    const saved = await openWithAttempt(attempt, { ...SET_UP, guest_registration_enabled: true });
    if (element(".home-unlock-face").hidden) element("#home-unlock-secondary").click();
    routes["/api/auth/passkey/authenticate/begin"] = begin;
    routes["/api/auth/passkey/authenticate/complete"] = () => ({ body: { schema: "elastos.auth.passkey.verify/v2", principal_id: "owner", session_id: "session", home_token: "grant" } });
    credentials = { get: async () => fakeCredential() };
    element("#home-unlock-person").click();
    await settle();
    assert.equal(card(), "Opening Home");
    assert.equal(saved.size, 0);
    await showHomeUnlock(() => {});
    assert.equal(element("#home-unlock-title").textContent, "Sign in");
    assert.equal(card(), "");
  }
});

test("a setup that another browser holds is one plain sentence, and the name stays", async () => {
  const setup = await firstSetup();
  routes["/api/auth/passkey/register/begin"] = setupRefusal;
  await setup.press();
  assert.equal(card(), "Setup of this Home was already started, in another browser or with another name. Finish it there, or try again here in five minutes.");
  assert.equal(setup.created(), 0);
  assert.equal(setup.saved.size, 1);
});

test("a Home whose list of passkeys is missing does not offer to be set up", async () => {
  const known = { registered: false, setup_completed: true, owner_setup_pending: false };
  routes["/api/auth/passkey/status"] = () => ({ body: known });
  await showHomeUnlock(() => {});
  assert.match(card(), /^This Home is set up, but .* identity\/credentials\.json, is missing\. .* put that file back from a backup .* with your Recovery Kit\.$/);
  assert.equal(element("#home-unlock-title").textContent, "Sign in");
  assert.equal(element("#home-enrollment-switch").hidden, true);
  assert.equal(element("#home-unlock-primary").disabled, true);
  routes["/api/auth/passkey/status"] = () => ({ body: { ...known, wallet_signin_connectors: ["wallet-metamask"] } });
  await showHomeUnlock(() => {});
  assert.equal(element("#home-unlock-primary").disabled, false, "a wallet that signs in still opens this Home");
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: false, setup_completed: false } });
  await showHomeUnlock(() => {});
  assert.equal(element("#home-unlock-title").textContent, "Welcome to your Home");
  assert.equal(card(), "");
});

test("a setup that only its first browser can finish names the way out", async () => {
  const wayOut = /^Only the browser that began this setup can finish it, .* has no owner and no personal files yet\. .* stop Home and give its data folder \(usually .*\) and the program .* other names\. Then run the install command again\.$/;
  const resumed = await firstSetup({ owner_setup_pending: true });
  assert.equal(element("#home-unlock-title").textContent, "Resume setup");
  routes["/api/auth/passkey/register/begin"] = setupRefusal;
  await resumed.press();
  assert.match(card(), wayOut);
  const finished = await firstSetup();
  routes["/api/auth/passkey/register/complete"] = () => {
    routes["/api/auth/passkey/status"] = () => ({ body: { registered: false, owner_setup_pending: true } });
    return setupRefusal();
  };
  await finished.press();
  assert.match(card(), wayOut);
  assert.equal(finished.saved.size, 1, "this browser may be the one that can finish");
});

test("a new Home names the folder that is in the way of its first account", async () => {
  const said = "This Home has no owner yet, but there is something in its Users folder. Stop Home and move the Users folder out of Home's data folder.";
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: false } });
  const storage = new Map();
  window.sessionStorage = { getItem: (key) => storage.get(key) || null, setItem: (key, value) => storage.set(key, value), removeItem: (key) => storage.delete(key) };
  await showHomeUnlock(() => {});
  element("#home-unlock-name").value = "Alice";
  routes["/api/auth/passkey/register/begin"] = () => ({ status: 403, body: said });
  element("#home-unlock-primary").click();
  await settle();
  assert.equal(element("#home-unlock-status").textContent, said);
  window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
});

test("a saved attempt without a credential can restart public owner setup", async () => {
  const key = "elastos.home.pending-registration/v1";
  const pending = { ...savedRegistration(), ceremony_id: null, response: null };
  const storage = new Map([[key, JSON.stringify(pending)]]);
  window.sessionStorage = {
    getItem: (name) => storage.get(name) ?? null,
    setItem: (name, value) => storage.set(name, value),
    removeItem: (name) => storage.delete(name),
  };
  const previousLocation = globalThis.location;
  const publicLocation = new URL("https://home.example/home/");
  globalThis.location = publicLocation;
  window.location = publicLocation;
  try {
    routes["/api/auth/passkey/status"] = () => ({ body: { registered: false, guest_registration_enabled: false } });
    await showHomeUnlock(() => {});

    assert.equal(element("#home-unlock-title").textContent, "Welcome to your Home");
    assert.equal(element("#home-unlock-primary").textContent, "Continue");
    assert.equal(element("#home-owner-token").hidden, false);
    element("#home-owner-token").value = "fresh-owner-claim";
    routes["/api/auth/passkey/register/begin"] = () => ({ body: {
      schema: "elastos.auth.passkey.register.begin/v1",
      ceremony_id: "fresh-owner",
      options: { publicKey: { challenge: "AA", user: { id: "AQ", name: "Saved profile", displayName: "Saved profile" } } },
    } });
    credentials = { create: async () => null };
    requests.length = 0;
    element("#home-unlock-primary").click();
    await settle();

    const begin = requests.find(({ url }) => url === "/api/auth/passkey/register/begin");
    assert.equal(begin.headers["x-elastos-owner-enrollment"], "fresh-owner-claim");
    assert.deepEqual(begin.body, { intent: { purpose: "create", public_name: "Saved profile" } });
    assert.equal(requests.some(({ url }) => url === "/api/auth/passkey/register/complete"), false);
  } finally {
    globalThis.location = previousLocation;
    window.location = previousLocation;
  }
});

test("a saved recovery intent without a credential shows a guest the way that works, or returns to sign in", async () => {
  const key = "elastos.home.pending-registration/v1";
  const pending = {
    ...savedRegistration(),
    intent: { purpose: "recover" },
    ceremony_id: null,
    response: null,
  };
  const storage = new Map([[key, JSON.stringify(pending)]]);
  window.sessionStorage = {
    getItem: (name) => storage.get(name) ?? null,
    setItem: (name, value) => storage.set(name, value),
    removeItem: (name) => storage.delete(name),
  };
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: true } });
  await showHomeUnlock(() => {});

  // Home takes the kit of another account only from an admin, so it does not offer to go on with it.
  assert.equal(element("#home-unlock-title").textContent, "Create guest account");
  assert.equal(card(), GUEST_WAY);
  assert.equal(element("#home-unlock-primary").textContent, "Continue");
  assert.equal(element("#home-unlock-secondary").textContent, "Back to sign in");
  assert.equal(element("#home-unlock-secondary").hidden, false);
  assert.equal(storage.has(key), true);

  element("#home-unlock-secondary").click();
  assert.equal(element("#home-unlock-title").textContent, "Sign in");
});

test("a saved create intent without a credential restarts as a guest", async () => {
  const key = "elastos.home.pending-registration/v1";
  const pending = { ...savedRegistration(), ceremony_id: null, response: null };
  const storage = new Map([[key, JSON.stringify(pending)]]);
  window.sessionStorage = {
    getItem: (name) => storage.get(name) ?? null,
    setItem: (name, value) => storage.set(name, value),
    removeItem: (name) => storage.delete(name),
  };
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: true } });
  await showHomeUnlock(() => {});

  assert.equal(element("#home-unlock-title").textContent, "Resume setup");
  assert.equal(element("#home-unlock-primary").textContent, "Continue");
  routes["/api/auth/passkey/register/begin"] = () => ({ body: {
    schema: "elastos.auth.passkey.register.begin/v1",
    ceremony_id: "fresh-guest",
    options: { publicKey: { challenge: "AA", user: { id: "AQ", name: "Saved profile", displayName: "Saved profile" } } },
  } });
  credentials = { create: async () => null };
  requests.length = 0;
  element("#home-unlock-primary").click();
  await settle();

  assert.deepEqual(requests.find(({ url }) => url === "/api/auth/passkey/register/begin")?.body,
    { intent: { purpose: "create", public_name: "Saved profile" } });
  assert.equal(requests.some(({ url }) => url === "/api/auth/passkey/register/complete"), false);
});

test("leaving a saved setup starts a new guest ceremony", async () => {
  const key = "elastos.home.pending-registration/v1";
  const storage = new Map([[key, JSON.stringify(savedRegistration())]]);
  window.sessionStorage = {
    getItem: (name) => storage.get(name) ?? null,
    setItem: (name, value) => storage.set(name, value),
    removeItem: (name) => storage.delete(name),
  };
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: true } });
  await showHomeUnlock(() => {});
  assert.equal(element("#home-unlock-title").textContent, "Resume setup");

  element("#home-unlock-secondary").click();
  assert.equal(element("#home-unlock-title").textContent, "Sign in");
  assert.equal(storage.has(key), false);
  element("#home-unlock-create").click();
  assert.equal(element("#home-unlock-title").textContent, "Create guest account");
  assert.equal(element("#home-unlock-primary").textContent, "Continue");
  assert.doesNotMatch(element("#home-unlock-copy").textContent, /Saved profile|Resume setup/);
  element("#home-unlock-name").value = "New guest";

  const label = "New guest · ElastOS Home (localhost:61180)";
  routes["/api/auth/passkey/register/begin"] = () => ({ body: {
    schema: "elastos.auth.passkey.register.begin/v1",
    ceremony_id: "new-guest",
    options: { publicKey: { challenge: "AA", user: { id: "AQ", name: label, displayName: label } } },
  } });
  delete routes["/api/auth/passkey/register/complete"];
  let created = false;
  credentials = { create: async () => { created = true; return null; } };
  requests.length = 0;
  element("#home-unlock-primary").click();
  await settle();

  assert.equal(created, true);
  assert.deepEqual(
    requests.filter(({ url }) => url === "/api/auth/passkey/register/begin").map(({ body }) => body),
    [{ intent: { purpose: "create", public_name: "New guest" } }],
  );
  assert.equal(requests.some(({ url }) => url === "/api/auth/passkey/register/complete"), false);
});

test("a damaged saved setup offers Dismiss as its only action", async () => {
  const key = "elastos.home.pending-registration/v1";
  const storage = new Map([[key, "{"]]);
  window.sessionStorage = {
    getItem: (name) => storage.get(name) ?? null,
    setItem: (name, value) => storage.set(name, value),
    removeItem: (name) => storage.delete(name),
  };
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: true } });
  await showHomeUnlock(() => {});

  assert.equal(element("#home-unlock-primary").textContent, "Dismiss");
  assert.equal(element("#home-unlock-secondary").hidden, true);
  assert.equal(element("#home-enrollment-dismiss").hidden, true);

  requests.length = 0;
  element("#home-unlock-primary").click();
  await settle();
  assert.equal(storage.has(key), false);
  assert.equal(element("#home-unlock-title").textContent, "Sign in");
  assert.equal(element("#home-unlock-primary").textContent, "Sign in");
  assert.equal(requests.some(({ url }) => url.includes("/register/")), false);
});

test("Recover account explains an oversized kit and accepts a password kit on the next selection", async () => {
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true } });
  window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  await showHomeUnlock(() => {});
  element("#home-recover-owner").click();
  const picker = element("#home-recovery-file");
  const password = element("#home-recovery-password");
  const status = element("#home-unlock-status");
  requests.length = 0;
  const block = new Blob(["a".repeat(1024 * 1024)]);
  const content = Array(MAX_RECOVERY_KIT_FILE_BYTES / block.size).fill(block);
  picker.files = [new Blob(['{"value":"', ...content, '"}'])];
  await picker.listeners.get("change")();
  assert.equal(status.textContent, RECOVERY_KIT_SIZE_MESSAGE);
  assert.equal(status.dataset.tone, "error");
  assert.equal(password.hidden, true);

  const kit = { schema: "elastos.full-recovery-bundle.package/v1" };
  picker.files = [{ name: "fixture.json", size: MAX_RECOVERY_KIT_FILE_BYTES, text: async () => JSON.stringify(kit) }];
  await picker.listeners.get("change")();
  assert.match(status.textContent, /Kit selected: fixture.json.*Enter its password/);
  assert.equal(password.hidden, false);
  assert.equal(requests.length, 0);
  picker.files = [];
  await picker.listeners.get("change")();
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

const LATER_KIT = "A later version of Home made this Recovery Kit, and this version cannot check its keys safely. Update Home first.";

test("recovery that has to wait does not call the code or the kit wrong", async () => {
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } });
  const begun = () => ({ body: {
    schema: "elastos.auth.passkey.register.begin/v1", ceremony_id: "limited-recovery",
    options: { publicKey: { challenge: "AA", user: { id: "AQ", name: "A", displayName: "A" } } },
  } });
  const limited = () => ({ status: 429, retryAfter: "45", body: "Too many passkey sign-up attempts." });
  const refused = () => ({ status: 403, body: "" });
  const wait = "This Home cannot recover an account yet. Try again in 45 seconds.";
  for (const [begin, complete, said] of [
    [limited, null, wait],
    [begun, limited, wait],
    [refused, null, "This code was not accepted. Run the command again and enter the new code."],
    [begun, refused, "Recovery was not accepted. Use the Recovery Kit of this Home's owner and its password, then try again."],
    [begun, () => ({ status: 422, body: LATER_KIT }), `Recovery could not finish. Home says: ${LATER_KIT} Your kit is unchanged. Choose it again to retry.`],
  ]) {
    routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
    window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
    await showHomeUnlock(() => {});
    element("#home-recover-owner").click();
    element("#home-owner-recovery-code").value = "fixture-code";
    element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
    await element("#home-recovery-file").listeners.get("change")();
    routes["/api/auth/owner-recovery/begin"] = begin;
    routes["/api/auth/owner-recovery/complete"] = complete;
    credentials = { create: async () => fakeCredential() };
    await pressAndWait();
    assert.equal(faceStatus.textContent, said);
  }
});

test("a recovery that gets no answer gives the buttons back and keeps the code and the kit", async (t) => {
  const pass = tenSeconds(t);
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } });
  await showHomeUnlock(() => {});
  element("#home-recover-owner").click();
  element("#home-owner-recovery-code").value = "fixture-code";
  element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
  await element("#home-recovery-file").listeners.get("change")();
  routes["/api/auth/owner-recovery/begin"] = () => new Promise(() => {});
  element("#home-unlock-primary").click();
  await settle();
  await pass();
  assert.equal(element("#home-unlock-primary").disabled, false);
  assert.equal(faceStatus.textContent, SILENT);
  assert.equal(element("#home-owner-recovery-code").value, "fixture-code");
  assert.equal(element("#home-unlock-primary").textContent, "Continue with passkey", "the chosen kit stays");
});

test("a kit that Home did not look at stays with its password for the next press", async () => {
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle.package/v1", ciphertext: "secret" });
  const grant = { schema: "elastos.auth.passkey.verify/v2", principal_id: "owner", session_id: "session", home_token: "grant" };
  const busy = { status: 429, retryAfter: "45", body: "" }, full = { status: 507, body: "" }, refused = { status: 403, body: "" };
  const answer = (given) => () => { if (!given) throw new TypeError("Failed to fetch"); return given; };
  const cancelled = async () => { throw Object.assign(new Error("not allowed"), { name: "NotAllowedError" }); };
  const recoverWith = async (setup, { begin, complete, create, keys, status } = {}) => {
    window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
    routes["/api/auth/passkey/status"] = () => ({ body: { registered: !setup, guest_registration_enabled: false } });
    routes["/api/auth/home/lock-status"] = keys || (() => ({ body: { locked: false, kek_backend: "passphrase-argon2id" } }));
    routes["/api/auth/recovery/status"] = status || (() => refused);
    const path = setup ? "passkey/register" : "owner-recovery";
    routes[`/api/auth/${path}/begin`] = begin || setupBegin;
    routes[`/api/auth/${path}/complete`] = complete || (() => ({ body: grant }));
    credentials = { create: create || (async () => fakeCredential()) };
    renewHomeLockAbort();
    await showHomeUnlock(() => {});
    if (setup) choose("recover");
    else {
      element("#home-recover-owner").click();
      element("#home-owner-recovery-code").value = "fixture-code";
    }
    element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
    await element("#home-recovery-file").listeners.get("change")();
    element("#home-recovery-password").value = "kit password";
    await pressAndWait();
    const stays = [element("#home-unlock-primary").textContent !== "Choose Recovery Kit", element("#home-recovery-password").value];
    const said = card();
    await hideHomeUnlock();
    return [...stays, said];
  };
  for (const setup of [false, true]) {
    const row = setup ? "a new Home" : "the owner";
    for (const given of [busy, full, null]) for (const step of ["begin", "complete"]) {
      const [kitStays, password, said] = await recoverWith(setup, { [step]: answer(given) });
      assert.deepEqual([kitStays, password], [true, "kit password"], `${row}, ${step}, ${given?.status}`);
      if (!given) assert.equal(said, SILENT, `${row}, ${step}`);
    }
    assert.deepEqual((await recoverWith(setup, { create: cancelled })).slice(0, 2), [true, "kit password"], row);
    for (const step of ["keys", "status"]) {
      assert.deepEqual(await recoverWith(setup, { [step]: answer(null) }), [true, "kit password", SILENT], `${row}, ${step}`);
    }
    // Locked while it looked: the kit may belong to somebody who is gone.
    assert.deepEqual((await recoverWith(setup, { status: () => { abortHomeLock(); throw new TypeError("Failed to fetch"); } })).slice(0, 2),
      [false, ""], row);
    // Home looked, and said no.
    assert.deepEqual((await recoverWith(setup)).slice(0, 2), [false, ""], row);
  }
  assert.deepEqual((await recoverWith(false, { complete: answer(refused) })).slice(0, 2), [false, ""]);
  renewHomeLockAbort();
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
});

test("the owner's setup code stays when Home did not look at it", async () => {
  const token = element("#home-owner-token");
  const location = window.location;
  window.location = new URL("https://home.example/home/");
  try {
    for (const [given, stays] of [[{ status: 429, retryAfter: "45", body: "" }, "typed code"], [null, "typed code"], [setupRefusal(), ""]]) {
      const setup = await firstSetup();
      routes["/api/auth/passkey/register/begin"] = () => { if (!given) throw new TypeError("Failed to fetch"); return given; };
      token.value = "typed code";
      requests.length = 0;
      await setup.press();
      assert.equal(requests.find(({ url }) => url.endsWith("/register/begin")).headers["x-elastos-owner-enrollment"], "typed code");
      assert.equal(token.value, stays, String(given?.status));
    }
  } finally {
    window.location = location;
    token.value = "";
  }
});

test("a recovery that Home did not look at does not blame the code or the kit", async () => {
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } });
  const recovery = "/api/auth/owner-recovery/";
  const recoverWith = async (step, answer) => {
    await showHomeUnlock(() => {});
    element("#home-recover-owner").click();
    element("#home-owner-recovery-code").value = "fixture-code";
    element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
    await element("#home-recovery-file").listeners.get("change")();
    credentials = { create: async () => fakeCredential() };
    routes[`${recovery}begin`] = setupBegin;
    delete routes[`${recovery}complete`];
    if (answer) routes[recovery + step] = () => answer; else delete routes[recovery + step];
    await pressAndWait();
    return card();
  };
  for (const step of ["begin", "complete"]) {
    assert.equal(await recoverWith(step, { status: 429, retryAfter: "41", body: "Too many passkey sign-up attempts." }),
      "This Home cannot recover an account yet. Try again in 41 seconds.", step);
    assert.equal(await recoverWith(step, { status: 507, body: "No space left on device (os error 28)" }),
      "Home could not save. Check free disk space, then try again.", step);
    assert.equal(await recoverWith(step, null), "Home is not responding. If it is not running, open the ElastOS Home icon on its computer. If there is none, open a terminal there and run: elastos home --browser", step);
  }
  assert.match(await recoverWith("begin", { status: 403, body: "owner enrollment unavailable" }), /^This code was not accepted\./);
  assert.match(await recoverWith("complete", { status: 403, body: "recovery kit does not match" }), /^Recovery was not accepted\./);
});

test("no question of the sign-in page keeps its buttons off when Home does not answer", async (t) => {
  const pass = tenSeconds(t);
  const grant = { schema: "elastos.auth.passkey.verify/v2", principal_id: "owner", session_id: "session", home_token: "grant" };
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } });
  const never = () => new Promise(() => {});
  const home = () => {
    renewHomeLockAbort();
    window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
    routes["/api/auth/passkey/status"] = () => ({ body: NO_OWNER });
    routes["/api/auth/home/lock-status"] = () => ({ body: { locked: false, kek_backend: "passphrase-argon2id" } });
    routes["/api/auth/passkey/register/begin"] = setupBegin;
    routes["/api/auth/passkey/register/complete"] = () => ({ body: grant });
    routes["/api/auth/recovery/status"] = () => ({ body: { principal_id: "owner", localhost_root: "root" } });
    routes["/api/auth/recovery/full-import"] = () => ({ body: { schema: "elastos.full-recovery-bundle.import.response/v2",
      people_identity_restore: { status: "restored", profile_did: "did" }, wallet_restore: { status: "complete" }, runtime_audit: { status: "complete" } } });
    routes["/api/auth/sessions/refresh"] = () => ({ body: grant });
    importApproval();
    routes["/api/auth/passkey-step-up/cancel"] = () => ({ body: {} });
    credentials = { create: async () => fakeCredential(), get: async () => fakeCredential() };
  };
  // Presses, and lets ten seconds pass as often as it takes.
  const press = async (row) => {
    element("#home-unlock-primary").click();
    const late = Date.now() + 5_000;
    do {
      await settle();
      await pass();
      assert.ok(Date.now() < late, `${row}: the page is still busy`);
    } while (element("#home-unlock-primary").disabled);
    return card();
  };

  // A new name.
  home();
  let answer, created = 0;
  await showHomeUnlock(() => {});
  choose("create");
  element("#home-unlock-name").value = "Alice";
  routes["/api/auth/passkey/register/begin"] = () => new Promise((resolve) => { answer = resolve; });
  credentials.create = async () => { created += 1; return fakeCredential(); };
  assert.equal(await press("begin"), SILENT);
  assert.equal(element("#home-unlock-name").value, "Alice");
  answer(setupBegin());
  await settle();
  assert.equal(created, 0, "a late answer asks for no passkey");
  assert.equal(card(), SILENT);
  // The setup was refused, and then the line was cut.
  routes["/api/auth/passkey/register/begin"] = () => { routes["/api/auth/passkey/status"] = never; return setupRefusal(); };
  assert.match(await press("refused begin"), /^Home did not accept|^Setup of this Home/);
  routes["/api/auth/passkey/status"] = () => ({ body: NO_OWNER });
  routes["/api/auth/passkey/register/begin"] = setupBegin;
  routes["/api/auth/passkey/register/complete"] = () => { routes["/api/auth/passkey/status"] = never; return setupRefusal(); };
  assert.equal(await press("refused passkey"), SILENT);
  await hideHomeUnlock();

  // A kit.
  for (const path of ["recovery/status", "passkey-step-up/begin", "home/summary"]) {
    home();
    routes[path === "home/summary" ? "/api/apps/home/summary" : `/api/auth/${path}`] = never;
    await showHomeUnlock(() => {});
    choose("recover");
    element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
    await element("#home-recovery-file").listeners.get("change")();
    assert.equal(await press(path), SILENT, path);
    await hideHomeUnlock();
  }

  // The page itself. An older look that ends late changes nothing on the page of now.
  home();
  routes["/api/auth/passkey/status"] = never;
  void showHomeUnlock(() => {});
  await settle();
  assert.equal(element("#home-unlock-primary").disabled, true);
  await pass();
  assert.equal(element("#home-unlock-primary").disabled, false);
  assert.equal(faceStatus.textContent, SILENT);
  void showHomeUnlock(() => {});
  routes["/api/auth/passkey/status"] = () => ({ body: NO_OWNER });
  await showHomeUnlock(() => {});
  assert.equal(element("#home-unlock-title").textContent, "Welcome to your Home");
  await pass();
  assert.equal(element("#home-unlock-title").textContent, "Welcome to your Home");
  assert.equal(card(), "");
  // Neither does one that is answered late, nor one that ends when Home is open.
  routes["/api/auth/passkey/status"] = () => new Promise((resolve) => { answer = resolve; });
  void showHomeUnlock(() => {});
  await settle();
  routes["/api/auth/passkey/status"] = () => ({ body: NO_OWNER });
  await showHomeUnlock(() => {});
  answer({ body: SET_UP });
  await settle();
  assert.equal(element("#home-unlock-title").textContent, "Welcome to your Home");
  routes["/api/auth/passkey/status"] = never;
  void showHomeUnlock(() => {});
  await settle();
  await hideHomeUnlock();
  await pass();
  assert.notEqual(card(), SILENT);
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
  delete routes["/api/apps/home/summary"];
});

test("a passkey question that Home does not begin ends, and a late one is let go", async (t) => {
  const pass = tenSeconds(t);
  const said = async (asked) => {
    let words = "waits";
    asked.catch((error) => { words = error.message; });
    await settle();
    await pass();
    return words;
  };
  let answer, asked = 0;
  importApproval();
  const approval = routes["/api/auth/passkey-step-up/begin"];
  routes["/api/auth/passkey-step-up/cancel"] = () => ({ body: {} });
  routes["/api/auth/passkey-step-up/begin"] = () => new Promise((resolve) => { answer = resolve; });
  credentials = { get: async () => { asked += 1; return fakeCredential(); } };
  requests.length = 0;
  assert.equal(await said(requestPasskeyStepUp("system-launch", "auth.passkey.add", {})), SILENT);
  const cancelled = () => requests.filter(({ url }) => url.endsWith("/passkey-step-up/cancel")).map(({ body }) => body.ceremony_id);
  assert.deepEqual(cancelled(), []);
  answer(approval());
  await settle();
  assert.deepEqual(cancelled(), ["approve-import"], "Home keeps no place for it");
  assert.equal(asked, 0);

  routes["/api/auth/passkey-step-up/begin"] = approval;
  routes["/api/auth/passkey/add/begin"] = () => new Promise(() => {});
  assert.equal(await said(addAccountPasskey("system-launch")), SILENT);
  delete routes["/api/auth/passkey-step-up/cancel"];
  delete routes["/api/auth/passkey/add/begin"];
});

// The check of the kit's bytes ends on another thread, so this waits for the
// button to come back and not for a number of turns.
const pressAndWait = async () => {
  element("#home-unlock-primary").click();
  const late = Date.now() + 5_000;
  do {
    await settle();
    assert.ok(Date.now() < late, "the page is still busy");
  } while (element("#home-unlock-primary").disabled);
};

// The new passkey answers once more, for the kit that is about to be sent.
const importApproval = () => {
  routes["/api/auth/passkey-step-up/begin"] = () => ({ body: {
    schema: "elastos.auth.passkey-step-up.begin.result/v1", ceremony_id: "approve-import", options: { publicKey: { challenge: "AA" } } } });
  routes["/api/auth/passkey-step-up/complete"] = () => ({ body: {
    schema: "elastos.auth.passkey-step-up.complete.result/v1", step_up_token: "approved-import" } });
};

test("an owner's old kit without a Profile opens the Home that still has one", async () => {
  const grant = { schema: "elastos.auth.passkey.verify/v2", principal_id: "owner", session_id: "session", home_token: "grant" };
  const recoverWith = async (kit, readiness, wallet = "complete") => {
    let opened = null;
    routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
    routes["/api/auth/home/lock-status"] = () => ({ body: { locked: false, kek_backend: "passphrase-argon2id" } });
    routes["/api/auth/owner-recovery/begin"] = setupBegin;
    routes["/api/auth/owner-recovery/complete"] = () => ({ body: grant });
    routes["/api/auth/recovery/status"] = () => ({ body: { principal_id: "owner", localhost_root: "root" } });
    routes["/api/auth/recovery/full-import"] = () => ({ body: { schema: "elastos.full-recovery-bundle.import.response/v2", home_token: "grant",
      people_identity_restore: { status: "absent" }, wallet_restore: { status: wallet }, runtime_audit: { status: "complete" } } });
    routes["/api/auth/sessions/refresh"] = () => ({ body: grant });
    routes["/api/apps/home/summary"] = () => ({ body: { authority: { signed_in: true },
      identity: { profile_readiness: { status: readiness }, profile: { display_name: readiness === "ready" ? "Alice" : "" } } } });
    importApproval();
    credentials = { create: async () => fakeCredential(), get: async () => fakeCredential() };
    await showHomeUnlock(() => { opened = true; });
    element("#home-recover-owner").click();
    element("#home-owner-recovery-code").value = "fixture-code";
    const text = JSON.stringify(kit);
    element("#home-recovery-file").files = [{ size: text.length, text: async () => text }];
    await element("#home-recovery-file").listeners.get("change")();
    element("#home-recovery-password").value = "kit password";
    await pressAndWait();
    const said = card();
    await hideHomeUnlock();
    return opened ? "opened" : said;
  };
  const plain = { schema: "elastos.full-recovery-bundle/v1" };
  const encrypted = { schema: "elastos.full-recovery-bundle.package/v1" };
  for (const kit of [plain, encrypted]) {
    assert.equal(await recoverWith(kit, "ready"), "opened");
    assert.match(await recoverWith(kit, "setup_required"),
      /^Your new passkey opens this Home\. .* Reload this page and sign in\. This Home then shows the next step for your Profile\.$/);
    assert.equal(await recoverWith(kit, "ready", "incomplete"),
      "Your account was recovered, but Wallet is not finished yet. Choose the same kit again to finish.");
  }
});

test("recovery import keeps the kit and its password when the approval is cancelled", async () => {
  const { createHash } = await import("node:crypto");
  const { Blob } = await import("node:buffer");
  let opened = false, asked = 0;
  const kit = { schema: "elastos.full-recovery-bundle.package/v1", ciphertext: "secret" };
  const grant = { schema: "elastos.auth.passkey.verify/v2", principal_id: "owner", session_id: "session", home_token: "home:recovered" };
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
  routes["/api/auth/home/lock-status"] = () => ({ body: { locked: false, kek_backend: "passphrase-argon2id" } });
  routes["/api/auth/owner-recovery/begin"] = setupBegin;
  routes["/api/auth/owner-recovery/complete"] = () => ({ body: grant });
  routes["/api/auth/recovery/status"] = () => ({ body: { principal_id: "owner", localhost_root: "root:localhost" } });
  routes["/api/auth/recovery/full-import"] = () => ({ body: { schema: "elastos.full-recovery-bundle.import.response/v2",
    people_identity_restore: { status: "restored", profile_did: "did" }, wallet_restore: { status: "complete" }, runtime_audit: { status: "complete" } } });
  routes["/api/auth/sessions/refresh"] = () => ({ body: grant });
  routes["/api/apps/home/summary"] = () => ({ body: { authority: { signed_in: true },
    identity: { profile_readiness: { status: "ready" }, profile: { display_name: "Alice" } } } });
  importApproval();
  // The person closes the first question about the passkey.
  credentials = { create: async () => fakeCredential(), get: async () => {
    asked += 1;
    if (asked === 1) throw Object.assign(new Error("The operation was not allowed."), { name: "NotAllowedError" });
    return fakeCredential();
  } };
  await showHomeUnlock(() => { opened = true; });
  element("#home-recover-owner").click();
  element("#home-owner-recovery-code").value = "fixture-code";
  // The blank lines of the file are not part of what is approved and sent.
  element("#home-recovery-file").files = [new Blob([" ".repeat(1024), JSON.stringify(kit, null, 2)])];
  await element("#home-recovery-file").listeners.get("change")();
  element("#home-recovery-password").value = "kit password";
  requests.length = 0;
  await pressAndWait();
  const sent = (path) => requests.filter(({ url }) => url === path);
  assert.equal(card(), "You did not confirm with your passkey, so Home did not go on.");
  assert.equal(sent("/api/auth/recovery/full-import").length, 0);
  assert.equal(element("#home-recovery-password").value, "kit password", "the typed password stays");
  assert.equal(element("#home-unlock-primary").textContent, "Continue with passkey", "the chosen kit stays");

  await pressAndWait();
  assert.equal(opened, true);
  assert.equal(sent("/api/auth/owner-recovery/complete").length, 1, "one new passkey is enough");
  const [imported] = sent("/api/auth/recovery/full-import");
  const approval = sent("/api/auth/passkey-step-up/begin").at(-1).body;
  assert.equal(imported.headers["x-elastos-step-up-token"], "approved-import");
  assert.equal(imported.headers["content-type"], "application/json");
  assert.deepEqual(imported.body, {
    schema: "elastos.full-recovery-bundle.import.request/v1", principal_id: "owner", localhost_root: "root:localhost",
    bundle: null, package: kit, password: "kit password", reassign_to_current_principal: true, did_recovery_proof: null,
    require_profile: false,
  });
  assert.deepEqual(approval, {
    schema: "elastos.auth.passkey-step-up.begin.request/v1", app_token: "home:recovered", operation: "auth.full-recovery-bundle.import",
    request: { schema: "elastos.full-recovery-bundle.import.step-up-intent/v1",
      request_sha256: `sha256:${createHash("sha256").update(JSON.stringify(imported.body)).digest("hex")}` },
  });
  await hideHomeUnlock();
});

test("recovery on the sign-in page asks for the passkey, and a lock during it ends the question", async (t) => {
  t.after(renewHomeLockAbort);
  const grant = { schema: "elastos.auth.passkey.verify/v2", principal_id: "owner", session_id: "session", home_token: "grant" };
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } });
  window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  const recoverWith = async (setup, lockedWhile = "") => {
    let opened = false, asked = 0;
    const answer = (step, body) => () => {
      if (step === lockedWhile) abortHomeLock();
      return { body };
    };
    routes["/api/auth/passkey/status"] = () => ({ body: { registered: !setup, guest_registration_enabled: false } });
    routes["/api/auth/home/lock-status"] = () => ({ body: { locked: false, kek_backend: "passphrase-argon2id" } });
    for (const path of ["passkey/register", "owner-recovery"]) {
      routes[`/api/auth/${path}/begin`] = setupBegin;
      routes[`/api/auth/${path}/complete`] = () => ({ body: grant });
    }
    routes["/api/auth/recovery/status"] = answer("status", { principal_id: "owner", localhost_root: "root" });
    routes["/api/auth/recovery/full-import"] = () => ({ body: { schema: "elastos.full-recovery-bundle.import.response/v2",
      people_identity_restore: { status: "restored", profile_did: "did" }, wallet_restore: { status: "complete" }, runtime_audit: { status: "complete" } } });
    routes["/api/auth/sessions/refresh"] = () => ({ body: grant });
    routes["/api/apps/home/summary"] = () => ({ body: { authority: { signed_in: true },
      identity: { profile_readiness: { status: "ready" }, profile: { display_name: "Alice" } } } });
    importApproval();
    credentials = { create: async () => fakeCredential(), get: async () => {
      asked += 1;
      if (lockedWhile === "question") abortHomeLock();
      return fakeCredential();
    } };
    // Home locks its page before it shows the sign-in.
    abortHomeLock();
    await showHomeUnlock(() => { opened = true; });
    if (setup) choose("recover");
    else {
      element("#home-recover-owner").click();
      element("#home-owner-recovery-code").value = "fixture-code";
    }
    element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
    await element("#home-recovery-file").listeners.get("change")();
    requests.length = 0;
    await pressAndWait();
    const imports = requests.filter(({ url }) => url === "/api/auth/recovery/full-import").length;
    const result = { opened, asked, imports, kitStays: element("#home-unlock-primary").textContent !== "Choose Recovery Kit" };
    await hideHomeUnlock();
    return result;
  };
  for (const setup of [false, true]) {
    const { kitStays: _, ...done } = await recoverWith(setup);
    assert.deepEqual(done, { opened: true, asked: 1, imports: 1 });
    assert.deepEqual(await recoverWith(setup, "status"), { opened: false, asked: 0, imports: 0, kitStays: false });
    assert.deepEqual(await recoverWith(setup, "question"), { opened: false, asked: 1, imports: 0, kitStays: false });
  }
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
});

test("a recovery under way ends when another window ends the sign-in, and its session goes with it", async (t) => {
  t.after(renewHomeLockAbort);
  const grant = { schema: "elastos.auth.passkey.verify/v2", principal_id: "owner", session_id: "session", home_token: "grant" };
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle.package/v1", ciphertext: "secret" });
  window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  let revoked = false;
  // The other window signs out, and Home takes that sign-in no longer.
  const endElsewhere = () => {
    revoked = true;
    for (const heard of windowListeners.get("storage")) heard({ key: "elastos.home.sign-in-ends/v1", newValue: null });
  };
  const choice = async () => {
    element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
    await element("#home-recovery-file").listeners.get("change")();
    element("#home-recovery-password").value = "kit password";
  };
  const sent = (path) => requests.filter(({ url }) => url === path).length;
  const WAY = "This Home is set up. Sign in with your passkey for it. If you have none, choose Recover.";
  for (const setup of [false, true]) for (const step of ["create", "complete", "question"]) {
    const row = `${setup ? "a new Home" : "the owner"}, ${step}`, path = setup ? "passkey/register" : "owner-recovery";
    let endsAt = step, registered = !setup;
    revoked = false;
    routes["/api/auth/passkey/status"] = () => ({ body: { registered, setup_completed: registered, guest_registration_enabled: false } });
    routes["/api/auth/home/lock-status"] = () => ({ body: { locked: false, kek_backend: "passphrase-argon2id" } });
    routes[`/api/auth/${path}/begin`] = setupBegin;
    routes[`/api/auth/${path}/complete`] = () => {
      registered = true;
      revoked = false;
      if (endsAt === "complete") endElsewhere();
      return { body: grant };
    };
    routes["/api/auth/recovery/status"] = () => revoked ? { status: 401, body: "" } : { body: { principal_id: "owner", localhost_root: "root" } };
    routes["/api/auth/recovery/full-import"] = () => ({ status: 403, body: "" });
    importApproval();
    // The browser's own window about the passkey closes with the lock, as `signal` tells it. The page
    // catches whatever is thrown here, so it is looked at below.
    let closes;
    const asks = (at) => async ({ signal }) => {
      if (endsAt !== at) return fakeCredential();
      endElsewhere();
      closes = signal?.aborted;
      throw abortError();
    };
    credentials = { create: asks("create"), get: asks("question") };
    abortHomeLock();
    await showHomeUnlock(() => {});
    if (setup) choose("recover");
    else {
      element("#home-recover-owner").click();
      element("#home-owner-recovery-code").value = "fixture-code";
    }
    await choice();
    requests.length = 0;
    await pressAndWait();
    await settle();
    assert.equal(closes, step === "complete" ? undefined : true, `${row}: the question about the passkey stays open`);
    assert.equal(sent("/api/auth/recovery/full-import"), 0, row);
    assert.deepEqual([element("#home-recovery-password").value, element("#home-owner-recovery-code").value], ["", ""], row);
    if (step === "create") {
      // Nothing is used up, and whoever chooses the kit again goes on from there.
      assert.equal(sent(`/api/auth/${path}/complete`), 0, row);
      assert.equal(card(), "Recovery Kit selection expired. Choose the kit again.", row);
      endsAt = "";
      if (!setup) element("#home-owner-recovery-code").value = "fixture-code";
      await choice();
      await pressAndWait();
      assert.equal(sent("/api/auth/recovery/full-import"), 1, row);
    } else {
      // The new passkey is there, its session is not: the page asks for that passkey.
      assert.equal(getHomeAuthorityToken(), "", row);
      assert.equal(faceStatus.textContent, WAY, row);
      assert.equal(element("#home-recovery-kit").hidden, true, row);
    }
    await hideHomeUnlock();
  }
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
});

// Home ends the owner's earlier sign-ins with the new passkey. A window that had one is refused and
// says so to the others. Nobody locked Home or signed out, so the recovery goes on to its end.
test("a recovery goes on when it ended the sign-in of another window", async (t) => {
  t.after(renewHomeLockAbort);
  const ENDS = "elastos.home.sign-in-ends/v1", saved = window.localStorage;
  const kept = new Map([[ENDS, String(Date.now() + 3_600_000)]]), told = [];
  const write = (key, value) => {
    const before = kept.get(key) ?? null;
    if (value === null) kept.delete(key); else kept.set(key, value);
    if (key !== ENDS || before === value) return;
    told.push(value);
    for (const heard of windowListeners.get("storage")) heard({ key, newValue: value });
  };
  window.localStorage = { getItem: (key) => kept.get(key) ?? null, setItem: (key, value) => write(key, String(value)), removeItem: (key) => write(key, null) };
  window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  t.after(() => { window.localStorage = saved; });
  const grant = { schema: "elastos.auth.passkey.verify/v2", principal_id: "owner", session_id: "session", home_token: "grant" };
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } });
  let opened = false;
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
  routes["/api/auth/home/lock-status"] = () => ({ body: { locked: false, kek_backend: "passphrase-argon2id" } });
  routes["/api/auth/owner-recovery/begin"] = setupBegin;
  routes["/api/auth/owner-recovery/complete"] = () => ({ body: grant });
  routes["/api/auth/recovery/status"] = () => {
    // The other window asks Home now whether it is still signed in.
    assert.equal(homeSignInRanOut(), false);
    return { body: { principal_id: "owner", localhost_root: "root" } };
  };
  routes["/api/auth/recovery/full-import"] = () => ({ body: { schema: "elastos.full-recovery-bundle.import.response/v2",
    people_identity_restore: { status: "restored", profile_did: "did" }, wallet_restore: { status: "complete" }, runtime_audit: { status: "complete" } } });
  routes["/api/auth/sessions/refresh"] = () => ({ body: grant });
  routes["/api/apps/home/summary"] = () => ({ body: { authority: { signed_in: true },
    identity: { profile_readiness: { status: "ready" }, profile: { display_name: "Alice" } } } });
  importApproval();
  credentials = { create: async () => fakeCredential(), get: async () => fakeCredential() };
  abortHomeLock();
  await showHomeUnlock(() => { opened = true; });
  element("#home-recover-owner").click();
  element("#home-owner-recovery-code").value = "fixture-code";
  element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
  await element("#home-recovery-file").listeners.get("change")();
  requests.length = 0;
  await pressAndWait();
  assert.equal(requests.filter(({ url }) => url === "/api/auth/recovery/full-import").length, 1);
  assert.equal(opened, true);
  assert.equal(told[0], "0", "the other window said that its sign-in was refused");
  await hideHomeUnlock();
});

// What the page does while it stands there: every two seconds it can look at Home.
async function withLooks(t, act) {
  let now = 1000, tick = null;
  const { setInterval: later } = window, clock = t.mock.method(performance, "now", () => now);
  t.after(() => { window.setInterval = later; clock.mock.restore(); });
  window.setInterval = (look, ms) => { if (ms === 2_000) tick = look; return 1; };
  await hideHomeUnlock();
  // The page before goes slowly, and its looks end with it.
  await new Promise((resolve) => setTimeout(resolve, 400));
  await act(async (seconds = 2) => { now += seconds * 1000; await tick(); await settle(); });
}

test("what was typed on the sign-in page goes at each lock, also at one that is over by now", async (t) => {
  t.after(renewHomeLockAbort);
  window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle.package/v1", ciphertext: "secret" });
  // A new passphrase that somebody typed blind stands in two fields.
  const phrase = element("#home-keys[open] #keys-phrase"), again = element("#home-keys[open] #keys-again");
  phrase.dispatchEvent = again.dispatchEvent = () => {};
  let state = { since_lock: 7, locked: false };
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
  routes["/api/auth/home/lock-status"] = () => { if (!state) throw new TypeError("Failed to fetch"); return { body: state }; };
  const code = element("#home-owner-recovery-code"), password = element("#home-recovery-password");
  await withLooks(t, async (look) => {
    await showHomeUnlock(() => {});
    element("#home-recover-owner").click();
    await settle();
    const type = async () => {
      code.value = "a code";
      phrase.value = again.value = "a passphrase";
      element("#home-recovery-file").files = [{ size: kit.length, text: async () => kit }];
      await element("#home-recovery-file").listeners.get("change")();
      password.value = "a password";
    };
    const all = () => [code.value, phrase.value, again.value, password.value], none = ["", "", "", ""];
    const full = ["a code", "a passphrase", "a passphrase", "a password"];
    await type();
    await look();
    assert.deepEqual(all(), full, "Home is open as before");
    // It was locked and opened again while this page was asleep.
    state = { since_lock: 8, locked: false };
    await look();
    assert.deepEqual(all(), none);
    await type();
    state = { since_lock: 8, locked: true };
    await look();
    assert.deepEqual(all(), full, "the lock before is not a new one");
    // Another window of this browser says that it locked Home. Its number is no second lock.
    state = { since_lock: 9, locked: true };
    for (const heard of windowListeners.get("storage")) heard({ key: "elastos.home.sign-in-ends/v1", newValue: null });
    assert.deepEqual(all(), none);
    await type();
    await look();
    assert.deepEqual(all(), full);
    // The code alone, and the passphrase alone.
    for (const field of [code, phrase, again]) {
      code.value = phrase.value = again.value = "";
      element("#home-recovery-file").files = [];
      await element("#home-recovery-file").listeners.get("change")();
      field.value = "typed";
      state = { since_lock: state.since_lock + 1, locked: true };
      await look();
      assert.equal(field.value, "");
    }
    // A short silence takes nothing. After a minute the page does not know any more.
    await type();
    await look();
    state = null;
    await look(30);
    assert.deepEqual(all(), full);
    await look(31);
    assert.deepEqual(all(), none);
    // Nothing stands there, so Home is not asked.
    requests.length = 0;
    await look();
    assert.equal(requests.length, 0);
    // Home refuses: the key of its files is lost, and the person needs the kit, or it cannot tell. It names its last
    // lock there too. What does not name one, as another program in Home's place, is silence.
    const words = JSON.parse(readFileSync(new URL("../../../words/en/server.json", import.meta.url), "utf8"));
    const open = routes["/api/auth/home/lock-status"];
    const lost = words["server.this_home_has_a_passphrase_but_its_key_file"], unknown = words["server.home_lock_status_is_unavailable"];
    assert.ok(lost && unknown);
    for (const [status, body, names] of [[503, lost, true], [503, unknown, true], [503, lost, false], [502, "Bad Gateway", false]]) {
      let number = 20;
      state = { since_lock: number, locked: true };
      routes["/api/auth/home/lock-status"] = open;
      await type();
      await look();
      await type();
      await look();
      assert.deepEqual(all(), full);
      routes["/api/auth/home/lock-status"] = () => ({ status, body, ...(names && { sinceLock: String(number) }) });
      for (let at = 0; at < 4; at++) await look(31);
      assert.deepEqual(all(), names ? full : none, `${status} ${body} ${names}`);
      if (!names) continue;
      // Somebody locks Home while it refuses.
      number = 21;
      await look();
      assert.deepEqual(all(), none, body);
      await type();
      await look();
      assert.deepEqual(all(), full, "the same lock counts once");
      // The minute of silence begins with the last answer.
      routes["/api/auth/home/lock-status"] = open;
      state = null;
      await look(30);
      assert.deepEqual(all(), full, body);
      // A lock in the meantime: the next good answer names it.
      state = { since_lock: 22, locked: true };
      await look();
      assert.deepEqual(all(), none, body);
    }
    routes["/api/auth/home/lock-status"] = open;
  });
  phrase.value = again.value = "";
  await hideHomeUnlock();
});

test("a guest is not offered to bring another account here", async () => {
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: true } });
  window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  await showHomeUnlock(() => {});
  // Who looked at Recover first begins with their name, not with a kit.
  element("#home-recover-owner").click();
  element("#home-unlock-secondary").click();
  element("#home-unlock-create").click();
  assert.equal(element("#home-unlock-title").textContent, "Create guest account");
  assert.equal(element("#home-enrollment-switch").hidden, true);
  assert.equal(element("#home-unlock-name").hidden, false);
  assert.equal(element("#home-unlock-primary").textContent, "Continue");
  assert.equal(recoveryRefusedMessage(Object.assign(new Error("request failed"), {
    status: 403, detail: "admin passkey required for full recovery bundle reassignment" }), true),
  "Only an admin of this Home can bring another account here. Ask an admin to make this account an admin too. Then import your kit in This Home.");
});

test("whatever stops Home after an import, a person reads what stayed in the kit", async () => {
  const left = "Not everything in this Recovery Kit came back. It has a part that this version of Home does not know. Keep this kit, and import it again when a later version can use that part.";
  const grant = { schema: "elastos.auth.passkey.verify/v2", principal_id: "owner", session_id: "session", home_token: "grant" };
  const text = JSON.stringify({ schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } });
  const recoverWith = async (owner, { left_in_kit = left, wallet = "complete", people = "restored", audit = "complete",
    refresh = { body: grant }, readiness = "ready" }) => {
    routes["/api/auth/passkey/status"] = () => ({ body: { registered: owner, guest_registration_enabled: false } });
    routes["/api/auth/home/lock-status"] = () => ({ body: { locked: false, kek_backend: "passphrase-argon2id" } });
    for (const begin of ["owner-recovery/begin", "passkey/register/begin"]) routes[`/api/auth/${begin}`] = setupBegin;
    for (const complete of ["owner-recovery/complete", "passkey/register/complete"]) routes[`/api/auth/${complete}`] = () => ({ body: grant });
    routes["/api/auth/recovery/status"] = () => ({ body: { principal_id: "owner", localhost_root: "root" } });
    routes["/api/auth/recovery/full-import"] = () => ({ body: { schema: "elastos.full-recovery-bundle.import.response/v2", home_token: "grant",
      people_identity_restore: { status: people, profile_did: "did:key:owner" }, wallet_restore: { status: wallet }, runtime_audit: { status: audit }, left_in_kit } });
    routes["/api/auth/sessions/refresh"] = () => refresh;
    routes["/api/apps/home/summary"] = () => ({ body: { authority: { signed_in: true },
      identity: { profile_readiness: { status: readiness }, profile: { display_name: "Owner" } } } });
    importApproval();
    credentials = { create: async () => fakeCredential(), get: async () => fakeCredential() };
    await showHomeUnlock(() => {});
    if (owner) {
      element("#home-recover-owner").click();
      element("#home-owner-recovery-code").value = "fixture-code";
    } else if (element("#home-enrollment-switch").textContent !== "Back") {
      element("#home-enrollment-switch").click();
    }
    element("#home-recovery-file").files = [{ size: text.length, text: async () => text }];
    await element("#home-recovery-file").listeners.get("change")();
    await pressAndWait();
    const said = card();
    await hideHomeUnlock();
    return said;
  };
  const record = "Your account, Profile and Wallet were recovered. This Home's recovery record did not save. Choose the same kit again to finish it.";
  const noWallet = "Your account and Profile were recovered, but Wallet is not finished yet. Choose the same kit again to finish.";
  const noProfile = "Your account and Wallet were recovered, but your Profile or contacts are not back yet. Choose the same kit again to finish.";
  for (const owner of [true, false]) {
    assert.equal(await recoverWith(owner, { audit: "incomplete" }), `${record} ${left}`);
    assert.equal(await recoverWith(owner, { wallet: "incomplete" }), `${noWallet} ${left}`);
    assert.equal(await recoverWith(owner, { people: "incomplete" }), `${noProfile} ${left}`);
    assert.equal(await recoverWith(owner, { readiness: "setup_required" }),
      `Recovery finished, but Home could not confirm your signed Profile and name. Choose the same kit again to retry. ${left}`);
    assert.equal(await recoverWith(owner, { refresh: { status: 429, retryAfter: "41", body: "Busy" } }),
      `This Home cannot recover an account yet. Try again in 41 seconds. ${left}`);
    // A whole kit leaves nothing to add.
    assert.equal(await recoverWith(owner, { audit: "incomplete", left_in_kit: null }), record.replace("This Home's", "Only this Home's"));
  }
});

test("a refused kit is told with Home's reason, and with the password only when it can be the password", () => {
  const refused = (status, detail, withPassword = true) =>
    recoveryRefusedMessage(Object.assign(new Error("request failed"), { status, detail }), withPassword);
  const password = "Recovery could not finish. Choose your kit again, check its password, and retry.";
  assert.equal(refused(403, "invalid full recovery bundle password or ciphertext"), password);
  const plain = refused(409, JSON.stringify({ schema: "s", code: "declared_plaintext_objects", plaintext_object_count: 2 }));
  assert.match(plain, /^Recovery did not start: 2 file\(s\) in this account's folder on this Home are not encrypted\./);
  assert.match(plain, /move the Users folder out of Home's data folder/);
  const other = refused(500, "recovery root reassignment failed: recovery kit does not hold this Home's root key for the recovered principal");
  assert.match(other, /^Recovery could not finish\. Home says: recovery root reassignment failed: /);
  // Without a reason the password stays a possible cause, but only of a kit that has one.
  assert.equal(refused(500, ""), password);
  assert.equal(refused(413, "<html>"), password);
  // Home did give a reason, only not in words for a person. Its own word for a wrong password is another one.
  const hidden = refused(403, "recovered profile signing seed does not control the recovered Profile DID");
  const long = refused(500, `unknown field ${"x".repeat(400)}`);
  assert.deepEqual([hidden, long], Array(2).fill("Recovery could not finish. Your kit is unchanged. Choose it again to retry."));
  const later = refused(422, LATER_KIT);
  assert.equal(later, "Recovery could not finish. Home says: A later version of Home made this Recovery Kit, and this version cannot check its keys safely. Update Home first. Your kit is unchanged. Choose it again to retry.");
  for (const text of [plain, other, hidden, long, later, refused(500, "", false), refused(413, "<html>", false)]) {
    assert.doesNotMatch(text, /password|request failed|[<>{}]/, text);
  }
});

test("the recovery page takes every kit that Home saves", async () => {
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
  await showHomeUnlock(() => {});
  element("#home-recover-owner").click();
  const kit = JSON.stringify({ schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } });
  const choose = async (size) => {
    element("#home-recovery-file").files = [{ name: "kit.json", size, text: async () => kit }];
    await element("#home-recovery-file").listeners.get("change")();
    return element("#home-unlock-status").textContent;
  };
  assert.match(await choose(MAX_RECOVERY_KIT_FILE_BYTES), /^Kit selected: kit\.json\./);
  // Above it the file is read in parts. What is still too long is told with the way out.
  const long = new Blob([`{"schema":"elastos.full-recovery-bundle/v1","label":"`, "x".repeat(MAX_RECOVERY_KIT_FILE_BYTES), `"}`]);
  element("#home-recovery-file").files = [long];
  await element("#home-recovery-file").listeners.get("change")();
  assert.equal(element("#home-unlock-status").textContent, RECOVERY_KIT_SIZE_MESSAGE);
});

test("a kit file of the next format is told apart from a file that is no kit", async () => {
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
  await showHomeUnlock(() => {});
  element("#home-recover-owner").click();
  const choose = async (kit) => {
    const text = JSON.stringify(kit);
    element("#home-recovery-file").files = [{ name: "kit.json", size: text.length, text: async () => text }];
    await element("#home-recovery-file").listeners.get("change")();
    return element("#home-unlock-status").textContent;
  };
  const later = "A later version of Home made this Recovery Kit. Update Home first, then choose the kit again.";
  for (const schema of ["elastos.full-recovery-bundle/v2", "elastos.full-recovery-bundle.package/v10"]) assert.equal(await choose({ schema }), later);
  for (const schema of ["elastos.full-recovery-bundle/v0", "elastos.another/v2", 2, undefined]) {
    assert.equal(await choose({ schema }), "Choose a valid full Recovery Kit JSON file.");
  }
});

test("recovery import binds a fresh passkey approval to the exact request", async () => {
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
  window.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  await showHomeUnlock(() => {});
  element("#home-recover-owner").click();
  element("#home-owner-recovery-code").value = "fixture-code";
  const kit = { schema: "elastos.full-recovery-bundle/v1", people_identity: { profile_authority_bundle: {} } };
  // Formatting beyond the old picker limit must leave the approved import bytes unchanged.
  element("#home-recovery-file").files = [new Blob([" ".repeat(1024 * 1024), JSON.stringify(kit, null, 2)])];
  await element("#home-recovery-file").listeners.get("change")();

  routes["/api/auth/owner-recovery/begin"] = () => ({ body: {
    schema: "elastos.auth.passkey.register.begin/v1",
    ceremony_id: "owner-recovery",
    options: { publicKey: { challenge: "AA", user: { id: "AQ", name: "Recovered", displayName: "Recovered" } } },
  } });
  routes["/api/auth/owner-recovery/complete"] = () => ({ body: {
    schema: "elastos.auth.passkey.verify/v2",
    principal_id: "principal:recovered",
    session_id: "session:recovered",
    home_token: "home:recovered",
  } });
  routes["/api/auth/recovery/status"] = () => ({ body: {
    principal_id: "principal:recovered",
    localhost_root: "root:localhost",
  } });
  routes["/api/auth/passkey-step-up/begin"] = () => ({ body: {
    schema: "elastos.auth.passkey-step-up.begin.result/v1",
    ceremony_id: "approve-import",
    options: { publicKey: { challenge: "AA" } },
  } });
  routes["/api/auth/passkey-step-up/complete"] = () => ({ body: {
    schema: "elastos.auth.passkey-step-up.complete.result/v1",
    step_up_token: "approved-import",
  } });
  const importReceived = new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error("Timed out waiting for the recovery import request")), 5_000);
    routes["/api/auth/recovery/full-import"] = () => {
      clearTimeout(timeout);
      resolve();
      return { body: {
        schema: "elastos.full-recovery-bundle.import.response/v2",
        wallet_restore: { status: "complete" },
        people_identity_restore: { status: "restored" },
        runtime_audit: { status: "incomplete" },
      } };
    };
  });
  credentials = { create: async () => fakeCredential(), get: async () => fakeCredential() };
  requests.length = 0;
  element("#home-unlock-primary").click();
  await importReceived;

  const approval = requests.find(({ url }) => url === "/api/auth/passkey-step-up/begin")?.body;
  assert.deepEqual(approval, {
    schema: "elastos.auth.passkey-step-up.begin.request/v1",
    app_token: "home:recovered",
    operation: "auth.full-recovery-bundle.import",
    request: {
      schema: "elastos.full-recovery-bundle.import.step-up-intent/v1",
      request_sha256: "sha256:8839f793e2e6b93d050dbba02bfc7aabcfe9f17ce85b3ccde8beec7a3f60b536",
    },
  });
  const imported = requests.find(({ url }) => url === "/api/auth/recovery/full-import")?.body;
  const importRequest = requests.find(({ url }) => url === "/api/auth/recovery/full-import");
  assert.equal(importRequest.headers["x-elastos-step-up-token"], "approved-import");
  assert.equal(imported.step_up_token, undefined);
  assert.deepEqual(imported, {
    schema: "elastos.full-recovery-bundle.import.request/v1",
    principal_id: "principal:recovered",
    localhost_root: "root:localhost",
    bundle: kit,
    package: null,
    password: null,
    reassign_to_current_principal: true,
    did_recovery_proof: null,
    // The owner's own Profile is still on this Home.
    require_profile: false,
  });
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

test("plainUnlockErrorMessage replaces raw WebAuthn spec URLs on cancel", async () => {
  const { plainUnlockErrorMessage } = await import("./shell-auth.js?v=home-wallpaper-20261030b");
  const scrubbed = plainUnlockErrorMessage(
    Object.assign(new Error("The operation either timed out or was not allowed. https://www.w3.org/TR/webauthn-2/#sctn-createCredential"), { name: "NotAllowedError" }),
  );
  assert.equal(scrubbed.message, "Passkey check was cancelled. Try again when ready.");
  assert.equal(scrubbed.tone, "muted");
});

test("showHomeUnlock lets returning sign-in proceed cleanly when sessionStorage read is blocked", async () => {
  const { showHomeUnlock } = await import("./shell-auth.js?v=home-wallpaper-20261030b");
  window.sessionStorage = {
    getItem() { throw new Error("blocked"); },
    setItem() { throw new Error("blocked"); },
    removeItem() { throw new Error("blocked"); },
  };
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true } });
  await assert.doesNotReject(() => showHomeUnlock(() => {}));
  assert.equal(element("#home-unlock-status").textContent, "");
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

test("a passkey that was not used is one plain sentence, and Home lets the question go", async () => {
  setHomeAuthorityToken("token:alice");
  routes["/api/auth/passkey-step-up/begin"] = () => ({ body: {
    schema: "elastos.auth.passkey-step-up.begin.result/v1", ceremony_id: "alice-ceremony",
    options: { publicKey: { challenge: "AA", allowCredentials: [] } },
  } });
  routes["/api/auth/passkey-step-up/cancel"] = () => ({ body: {} });
  const refused = Object.assign(new Error("The operation either timed out or was not allowed. See: https://www.w3.org/TR/webauthn-2/#sctn-privacy-considerations-client."), { name: "NotAllowedError" });
  for (const get of [async () => { throw refused; }, async () => null]) {
    credentials.get = get;
    requests.length = 0;
    await assert.rejects(requestPasskeyStepUp("system-token", "auth.full-recovery-bundle.export", {}),
      { name: "NotAllowedError", message: "You did not confirm with your passkey, so Home did not go on." });
    assert.deepEqual(requests.map((request) => request.url), ["/api/auth/passkey-step-up/begin", "/api/auth/passkey-step-up/cancel"]);
  }
  // Any other failure keeps its own words.
  credentials.get = async () => { throw new Error("the security key is full"); };
  await assert.rejects(requestPasskeyStepUp("system-token", "auth.full-recovery-bundle.export", {}), { message: "the security key is full" });
});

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

test("registration completion uses fail-closed clearPendingRegistration", async () => {
  const key = "elastos.home.pending-registration/v1";
  const pending = savedRegistration();
  const storage = new Map([[key, JSON.stringify(pending)]]);
  let removeThrows = false;
  window.sessionStorage = {
    getItem: (name) => storage.get(name) ?? null,
    setItem: (name, value) => storage.set(name, value),
    removeItem: (name) => {
      if (removeThrows) throw new Error("blocked");
      storage.delete(name);
    },
  };
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: false } });
  await showHomeUnlock(() => {});
  assert.equal(element("#home-unlock-title").textContent, "Resume setup");
  removeThrows = true;
  assert.equal(clearPendingRegistration(), false);
  assert.match(element("#home-unlock-status").textContent, /cannot clear/);
  assert.equal(storage.has(key), true);
  removeThrows = false;
  assert.equal(clearPendingRegistration(), true);
  assert.equal(storage.has(key), false);
  const { spoken } = await import("../../../scripts/words.mjs");
  const source = spoken(await import("node:fs").then((fs) =>
    fs.readFileSync(new URL("./shell-auth.js", import.meta.url), "utf8"),
  ));
  assert.match(source, /if \(!clearPendingRegistration\(\)\) \{\s*\n\s*throw new Error\("Home cannot clear setup retry data\. Check browser storage and retry\."\);/);
});

test("Change name / Start over on an unregistered Home returns to first-time setup", async () => {
  const { spoken } = await import("../../../scripts/words.mjs");
  const source = spoken(await import("node:fs").then((fs) =>
    fs.readFileSync(new URL("./shell-auth.js", import.meta.url), "utf8"),
  ));
  const dismiss = source.slice(
    source.indexOf("function dismissPendingSetup"),
    source.indexOf("function renderEnrollmentChoice"),
  );
  assert.match(dismiss, /showHomeUnlock\(unlockCallback\)/);
  assert.doesNotMatch(dismiss, /renderUnlockMode\(\{ registered: true/);

  const key = "elastos.home.pending-registration/v1";
  const pending = { ...savedRegistration(), ceremony_id: null, response: null };
  const storage = new Map([[key, JSON.stringify(pending)]]);
  window.sessionStorage = {
    getItem: (name) => storage.get(name) ?? null,
    setItem: (name, value) => storage.set(name, value),
    removeItem: (name) => storage.delete(name),
  };
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: true, guest_registration_enabled: true } });
  await showHomeUnlock(() => {});
  clearPendingRegistration();
  routes["/api/auth/passkey/status"] = () => ({ body: { registered: false, guest_registration_enabled: false } });
  await showHomeUnlock(() => {});
  assert.equal(element("#home-unlock-title").textContent, "Welcome to your Home");
  assert.equal(element("#home-unlock-primary").textContent, "Continue");
  assert.equal(element("#home-unlock-name").hidden, false);
});

test("in another language too, a kit leaves out what the owner agreed to, and names what it lacks", async () => {
  const sent = [];
  const refusals = ["Home cannot read your Wallet keys and contacts now, so this Recovery Kit would not have them. You can save it without them.",
    "Home could not prepare your Recovery Kit: the disk is full. After that, select Download Recovery Kit again."];
  // Home loads this part when it is needed, and by then the person has their language.
  elastosWords.set("de");
  const { recoveryImportIncompleteMessage, recoveryKeptMessage, saveRecoveryKit } = await import("./home-recovery-kit.js?in-german");
  const save = (without) => saveRecoveryKit({ homeToken: "t", password: "", without, stepUp: async () => "yes",
    fetchJson: async (path, options) => {
      if (path.endsWith("/status")) return { principal_id: "p", localhost_root: "r" };
      sent.push(JSON.parse(options.body).leave_out);
      throw Object.assign(new Error("no"), { detail: refusals[sent.length - 1] });
    } }).then(() => null, (error) => error);
  try {
    const first = await save();
    assert.match(first.why, /Schlüssel der Wallet und Kontakte/);
    const second = await save(first.without);
    assert.deepEqual(sent, [undefined, ["wallet_keys", "contacts"]]);
    assert.equal(second.without, "");
    const bad = (reason) => recoveryImportIncompleteMessage({ schema: "elastos.full-recovery-bundle.import.response/v2",
      wallet_restore: { status: "complete" }, people_identity_restore: { status: "failed", reason } });
    const profile = bad("the Profile in this Recovery Kit cannot be used");
    assert.ok(profile.includes(say("home.reload_this_page_and_sign_in_system_then")), profile);
    const contacts = bad("the contacts in this Recovery Kit cannot be used. Your Profile is back");
    assert.ok(contacts.includes(say("home.keep_this_kit_reload_this_page_and_sign_in_2")) && contacts.includes("Kontakte"), contacts);
    assert.match(recoveryKeptMessage({ people_identity_restore: { profile_kept: true, contact_store_kept: true } }), /Profil und Kontakte/);
  } finally {
    elastosWords.set("en");
  }
});

test("the card says in the person's language what a command does to the passphrase", async () => {
  setHomeAuthorityToken("home-admin-token");
  const prompt = element("#home-cli-mint-prompt");
  const copy = element("#home-cli-mint-copy");
  elastosWords.add((await import("./answers.js")).default);
  const asked = "server.set_a_new_home_passphrase_without_the";
  cliMintRoutes();
  routes["/api/home/cli-mint/waiting"] = () => ({ body: {
    schema: "elastos.home.cli-mint.waiting.result/v1",
    requests: [{ request_id: CLI_REQUEST, status: "pending", summary: say.english(asked) }],
  } });
  try {
    for (const [language, words] of [["en", /Set a new Home passphrase without the present one\./], ["de", /Eine neue Passphrase für Home setzen, ohne die jetzige\./]]) {
      elastosWords.set(language);
      prompt.hidden = true;
      await refreshHomeCliMintPrompt();
      assert.equal(prompt.hidden, false);
      assert.match(copy.textContent, words);
      assert.doesNotMatch(copy.textContent, /launch Home apps|Apps von Home/);
      // Home hears that this page shows such sentences, and which one the owner
      // read: in Home's words, whatever the language of the page.
      requests.length = 0;
      credentials = { get: async () => fakeCredential() };
      element("#home-cli-mint-approve").click();
      await settle();
      assert.equal(requests[0].url, "/api/home/cli-mint/begin");
      assert.equal(requests[0].body.shown, say.english(asked), language);
      requests.length = 0;
      await refreshHomeCliMintPrompt();
      assert.equal(requests[0].body.shows_changes, true);
    }
    // A question about starting apps has no such sentence, also right after one
    // that had it.
    prompt.hidden = true;
    cliMintRoutes();
    await refreshHomeCliMintPrompt();
    assert.equal(prompt.hidden, false);
    requests.length = 0;
    element("#home-cli-mint-approve").click();
    await settle();
    assert.equal(requests[0].url, "/api/home/cli-mint/begin");
    assert.equal("shown" in requests[0].body, false);
  } finally {
    elastosWords.set("en");
    prompt.hidden = true;
  }
});
