#!/usr/bin/env node

import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { createBrowserFrameFence } from "../capsules/browser/browser/browser-resize.js";
import { browserViewerSettings, createRuntimeApi, normalizeUrl, requireBrowserViewer } from "../capsules/browser/browser/browser-runtime-api.js";
import { friendlyOpenError, isAuthoritySessionError } from "../capsules/browser/browser/browser-status.js";
import { sameRuntimePageOwner } from "../capsules/browser/browser/browser-page-cleanup.js";
import { refusalOf } from "../capsules/home/browser/gui/desk/contents.js";
import { spoken } from "./words.mjs";

const browserSource = spoken(fs.readFileSync(
  new URL("../capsules/browser/browser/browser.js", import.meta.url),
  "utf8",
));
const browserCleanupSource = spoken(fs.readFileSync(
  new URL("../capsules/browser/browser/browser-page-cleanup.js", import.meta.url),
  "utf8",
));
const deskContentsSource = spoken(fs.readFileSync(
  new URL("../capsules/home/browser/gui/desk/contents.js", import.meta.url),
  "utf8",
));
const deskMountSource = spoken(fs.readFileSync(
  new URL("../capsules/home/browser/gui/desk/mount.js", import.meta.url),
  "utf8",
));
const homeShellHostSource = spoken(fs.readFileSync(
  new URL("../capsules/home/browser/home-shell-host.js", import.meta.url),
  "utf8",
));
const homeRuntimeSource = fs.readFileSync(
  new URL(
    "../elastos/crates/elastos-server/src/api/gateway_home_runtime.rs",
    import.meta.url,
  ),
  "utf8",
);

function extractFunction(source, name) {
  const markers = [`async function ${name}(`, `function ${name}(`];
  const start = markers
    .map((marker) => source.indexOf(marker))
    .filter((index) => index >= 0)
    .sort((left, right) => left - right)[0];
  assert.notEqual(start, undefined, `${name} function not found`);
  const parametersOpen = source.indexOf("(", start);
  let parameterDepth = 0;
  let parametersClose = -1;
  for (let index = parametersOpen; index < source.length; index += 1) {
    if (source[index] === "(") parameterDepth += 1;
    if (source[index] === ")") parameterDepth -= 1;
    if (parameterDepth === 0) {
      parametersClose = index;
      break;
    }
  }
  const open = source.indexOf("{", parametersClose);
  let depth = 0;
  for (let index = open; index < source.length; index += 1) {
    if (source[index] === "{") depth += 1;
    if (source[index] === "}") depth -= 1;
    if (depth === 0) return source.slice(start, index + 1);
  }
  throw new Error(`${name} function body is not balanced`);
}

test("Copy writes the translated status the person sees", async () => {
  const source = fs.readFileSync(new URL("../capsules/browser/browser/browser.js", import.meta.url), "utf8");
  const words = fs.readFileSync(new URL("../capsules/browser/browser/words.js", import.meta.url), "utf8");
  const language = {};
  vm.runInNewContext(words, language);
  language.elastosWords.set("de");
  const nodes = [], copied = [];
  const context = {
    statusTimer: 0, STATUS_TTL_MS: 1,
    window: { clearTimeout() {}, setTimeout() {} },
    document: { createElement: () => ({ setAttribute() {}, addEventListener(type, act) { this[type] = act; } }) },
    statusNode: { dataset: {}, replaceChildren() {}, append(node) { nodes.push(node); } },
    say: language.say,
    homeClipboard: { canRequest: () => true, writeText: async text => copied.push(text) },
  };
  vm.runInNewContext(extractFunction(source, "showStatus"), context);
  const key = "browser.browser_did_not_finish_starting";
  context.showStatus(language.say.english(key), { sticky: true });
  const [message, button] = nodes;
  assert.equal(message.textContent, language.say(key));
  assert.notEqual(message.textContent, language.say.english(key));
  await button.click({ preventDefault() {}, stopPropagation() {} });
  assert.deepEqual(copied, [message.textContent]);
});

function numericConstant(source, name) {
  const match = source.match(
    new RegExp(`(?:export )?const ${name} = ([0-9_]+);`),
  );
  assert.ok(match, `${name} constant not found`);
  return Number(match[1].replaceAll("_", ""));
}

function numericArrayConstant(source, name) {
  const match = source.match(
    new RegExp(`(?:export )?const ${name} = \\[([^\\]]+)\\];`),
  );
  assert.ok(match, `${name} array constant not found`);
  return [...match[1].matchAll(/[0-9_]+/g)].map((value) =>
    Number(value[0].replaceAll("_", "")),
  );
}

// Arithmetic constants such as `5 * 60_000`, evaluated from the actual source.
function arithmeticConstant(source, name) {
  const match = source.match(new RegExp(`const ${name} = ([0-9_ *+]+);`));
  assert.ok(match, `${name} constant not found`);
  return Function(`return (${match[1]});`)();
}

const closeTimingConstants = Object.fromEntries([
  "BROWSER_OPEN_POLL_TIMEOUT_MS",
  "HOME_CLOSE_PENDING_NOTICE_MS",
  "WINDOW_CLOSE_OPEN_POLL_MS",
  "WINDOW_CLOSE_PROBE_TIMEOUT_MS",
].map((name) => [name, arithmeticConstant(browserSource, name)]));

const handshakeSource = [
  "resetPageInputDelivery",
  "currentRuntimePageOwner",
  "finalizeRuntimePageClose",
  "hasExactMessageKeys",
  "isHomeBrowserWindowCloseRequest",
  "postHomeBrowserWindowCloseResult",
  "deliverPendingHomeBrowserWindowClose",
  "runtimeOpenResultPage",
  "pendingWindowCloseOwnership",
  "terminalRuntimeOpenOutcome",
  "terminalWindowCloseAbsence",
  "proveRuntimeOwnershipAbsentBeforeDispatch",
  "normalizeRuntimeOpenUrl",
  "settleUnresolvedRuntimeOpenForWindowClose",
  "classifyFreshWindowCloseSummary",
  "resolveRuntimeOwnershipForWindowClose",
  "settleInitialRuntimeOpenPostFailure",
  "requestFreshRuntimeAuthority",
  "handleHomeBrowserWindowCloseRequest",
  "resumeDeferredHomeBrowserWindowClose",
  "closeHomeBrowserWindow",
  "fetchWindowCloseProbe",
  "awaitRuntimeOwnershipForWindowClose",
]
  .map((name) => extractFunction(browserSource, name))
  .join("\n");

const authorityRenewalSource = [
  "hasExactMessageKeys",
  "browserAuthorityRenewalRequestId",
  "clearBrowserAuthorityRenewalRequest",
  "postBrowserAuthorityRenewalRequest",
  "scheduleBrowserAuthorityRenewalRetry",
  "settleBrowserAuthorityRenewal",
  "isHomeBrowserAuthorityRenewalResult",
  "handleHomeBrowserAuthorityRenewalResult",
  "requestHomeRelaunch",
  "requestFreshRuntimeAuthority",
  "handlePageObservationFailure",
  "startPageStatusPolling",
  "startPageHeartbeat",
]
  .map((name) => extractFunction(browserSource, name))
  .join("\n");

function createActiveAuthorityExpiryHarness(surface) {
  const error = new Error(surface === "status" ? "unauthorized" : "home launch token expired");
  error.status = surface === "status" ? 401 : 403;
  const owner = Object.freeze({
    page_id: `page-${surface}`,
    generation: 4,
    runtime_cleanup: Object.freeze({
      schema: "elastos.browser.cleanup-handle/v1",
      id: `cleanup-${surface}`,
    }),
  });
  const page = {
    page_id: owner.page_id,
    runtime_cleanup: owner.runtime_cleanup,
  };
  const posts = [];
  const timers = new Map();
  let nextTimer = 1;
  let cleanupCalls = 0;
  const parent = {};
  const top = {
    postMessage(message, origin) {
      posts.push({ message, origin });
    },
  };
  let renewalRequestSerial = 0;
  const context = vm.createContext({
    BROWSER_AUTHORITY_RENEWAL_REQUEST_TYPE:
      "elastos.home.browser-authority-renew.request/v1",
    BROWSER_AUTHORITY_RENEWAL_RESULT_TYPE:
      "elastos.home.browser-authority-renew.result/v1",
    BROWSER_AUTHORITY_RENEWAL_ACK_TIMEOUT_MS: 40_000,
    BROWSER_AUTHORITY_RENEWAL_RETRY_DELAYS_MS: [1_200, 3_000, 10_000, 30_000],
    PAGE_HEARTBEAT_INTERVAL_MS: 60_000,
    PAGE_STATUS_FIRST_POLL_MS: 1_200,
    PAGE_STATUS_INTERVAL_MS: 2_500,
    currentPage: page,
    unloadCleanupStarted: false,
    pageHeartbeatTimer: 0,
    pageStatusTimer: 0,
    pageStatusPollingRun: null,
    pageHeartbeatRun: null,
    relaunchRequested: false,
    browserAuthorityRenewal: null,
    browserAuthorityRenewalRetryTimer: 0,
    browserAuthorityRenewalAttempts: 0,
    browserInstanceId: "browser:authority-renewal-exact",
    launchToken: "expired-browser-authority",
    homeParentOrigin: "http://localhost:61180",
    document: { hidden: false },
    window: {
      parent,
      top,
      crypto: {
        randomUUID() {
          renewalRequestSerial += 1;
          return `browser-renewal-${renewalRequestSerial}`;
        },
      },
      setTimeout(callback, delay) {
        const id = nextTimer++;
        timers.set(id, { callback, delay });
        return id;
      },
      clearTimeout(id) {
        timers.delete(id);
      },
    },
    isAuthoritySessionError,
    friendlyOpenError,
    showStatus() {},
    stopPageStatusPolling() {
      context.pageStatusPollingRun = null;
      for (const [id, timer] of timers) {
        if (timer.delay !== 60_000) timers.delete(id);
      }
      context.pageStatusTimer = 0;
    },
    stopPageHeartbeat() {
      context.pageHeartbeatRun = null;
      for (const [id, timer] of timers) {
        if (timer.delay === 60_000) timers.delete(id);
      }
      context.pageHeartbeatTimer = 0;
    },
    isAddressEditing() {
      return false;
    },
    async fetchPageStatus() {
      if (surface === "status") throw error;
      return { schema: "elastos.browser.page-status/v1" };
    },
    async fetchJson() {
      if (surface === "heartbeat") throw error;
      return { ok: true };
    },
    async failRuntimeOwnedPage() {
      cleanupCalls += 1;
    },
    runtimePageCleanup: { status: () => null },
    currentRuntimePageOwner: () => owner,
    sameRuntimePageOwner,
  });
  vm.runInContext(
    `${authorityRenewalSource}\nthis.authority = { handleHomeBrowserAuthorityRenewalResult, requestHomeRelaunch, startPageStatusPolling, startPageHeartbeat };`,
    context,
  );
  return {
    owner,
    page,
    posts,
    cleanupCalls: () => cleanupCalls,
    handleRenewalResult(message, options = {}) {
      return context.authority.handleHomeBrowserAuthorityRenewalResult({
        origin: options.origin || "http://localhost:61180",
        source: options.source || top,
        data: message,
      });
    },
    requestAgain: () => context.authority.requestHomeRelaunch("duplicate"),
    start: surface === "status"
      ? context.authority.startPageStatusPolling
      : context.authority.startPageHeartbeat,
    async fire(delay) {
      const timer = [...timers.entries()].find(([, value]) => value.delay === delay);
      assert.ok(timer, `expected ${surface} timer ${delay}`);
      timers.delete(timer[0]);
      await timer[1].callback();
    },
    pendingTimers: () => [...timers.values()].map((timer) => timer.delay),
  };
}

function authorityRenewalResult(post, overrides = {}) {
  return {
    type: "elastos.home.browser-authority-renew.result/v1",
    requestId: post.message.requestId,
    homeToken: post.message.homeToken,
    browserInstance: post.message.browserInstance,
    ok: false,
    freshHomeToken: "",
    reason: "renewal_failed",
    ...overrides,
  };
}

function createHarness({
  outcome,
  closeError = null,
  openInFlight = 0,
  recoverable = false,
  ownerless = false,
  unsettledOpen = null,
  terminallyAbsent = false,
  fetchResponses = [],
} = {}) {
  const parent = {
    postMessage(message, origin) {
      posted.push({ message, origin });
    },
  };
  const page = {
    page_id: "page-exact",
    runtime_cleanup: {
      schema: "elastos.browser.cleanup-handle/v1",
      id: "cleanup-exact",
    },
  };
  const owner = Object.freeze({
    page_id: page.page_id,
    generation: recoverable || ownerless ? 0 : 7,
    runtime_cleanup: Object.freeze({ ...page.runtime_cleanup }),
  });
  const closeCalls = [];
  const fetchCalls = [];
  const posted = [];
  const statuses = [];
  const renewalRequests = [];
  const context = vm.createContext({ performance,
    BROWSER_WINDOW_CLOSE_REQUEST_TYPE:
      "elastos.browser.window-close.request/v1",
    BROWSER_WINDOW_CLOSE_RESULT_TYPE:
      "elastos.browser.window-close.result/v1",
    HOME_GUI_OPAQUE_ORIGIN: "null",
    browserInstanceId: "browser:0123456789abcdef0123456789abcdef",
    launchToken: "launch-token-exact",
    currentPage: recoverable || ownerless ? null : page,
    currentPageGeneration: 7, unloadCleanupStarted: false,
    lastDatachannelInputAt: 0, datachannelDrainedAt: 0, datachannelSendDisplay: null, datachannelSendGeneration: 0,
    resizeFrameFence: createBrowserFrameFence({}),
    currentBrowserEngineId: "engine-exact",
    currentRemoteExitId: "exit-exact",
    browserSummaryPromise: null,
    browserSummary: null,
    runtimeOpenInFlight: openInFlight,
    unsettledRuntimeOpen: unsettledOpen,
    runtimeOwnershipTerminallyAbsent: terminallyAbsent,
    homeWindowCloseInFlight: false,
    deferredHomeWindowClose: null,
    homeWindowTerminalCloseConfirmed: false,
    pendingHomeWindowCloseDelivery: null,
    windowCloseAbortControllers: new Set(),
    AbortController,
    setTimeout,
    clearTimeout,
    async wait() {},
    ...closeTimingConstants,
    window: { parent },
    recoverableRuntimePage() {
      return recoverable ? page : null;
    },
    runtimePageOwner(candidate, generation) {
      return candidate?.page_id === page.page_id &&
        candidate?.runtime_cleanup?.id === page.runtime_cleanup.id &&
        generation === owner.generation
        ? owner
        : null;
    },
    sameRuntimePageOwner(left, right) {
      return Boolean(
        left &&
          right &&
          left.page_id === right.page_id &&
          left.generation === right.generation &&
          left.runtime_cleanup?.id === right.runtime_cleanup?.id
      );
    },
    publishRuntimePageForHost() {},
    stopPageStatusPolling() {},
    stopPageHeartbeat() {},
    closeRemoteDisplay() {},
    updateMetricsNode() {},
    updateNavState() {},
    isAuthoritySessionError,
    friendlyOpenError,
    requestHomeRelaunch(reason) {
      renewalRequests.push(reason);
      return true;
    },
    browserViewerSettings,
    normalizeUrl(value) {
      if (value === "invalid-initial-url") {
        throw new Error("invalid initial URL");
      }
      return String(value);
    },
    async closeRuntimePage(candidate, options) {
      closeCalls.push({ candidate, options });
      if (closeError) throw closeError;
      return outcome;
    },
    showStatus(message, options) {
      statuses.push({ message, options });
    },
    async fetchJson(path, options) {
      if (path === "/api/apps/browser/internet") { assert.equal(options.body.action,"end"); return {status:"ended"}; }
      fetchCalls.push({ path, options });
      const response = fetchResponses.shift();
      if (response instanceof Error) throw response;
      return response;
    },
  });
  vm.runInContext(
    `${handshakeSource}\nthis.handshake = { deliverPendingHomeBrowserWindowClose, finalizeRuntimePageClose, handleHomeBrowserWindowCloseRequest, normalizeRuntimeOpenUrl, requestFreshRuntimeAuthority, resumeDeferredHomeBrowserWindowClose, settleInitialRuntimeOpenPostFailure };`,
    context,
  );
  const request = {
    type: "elastos.browser.window-close.request/v1",
    requestId: "request-exact",
    homeToken: "launch-token-exact",
    browserInstance: "browser:0123456789abcdef0123456789abcdef",
  };
  return {
    closeCalls,
    context,
    fetchCalls,
    owner,
    parent,
    posted,
    request,
    renewalRequests,
    statuses,
    deliver: context.handshake.deliverPendingHomeBrowserWindowClose,
    finalize: context.handshake.finalizeRuntimePageClose,
    handle: context.handshake.handleHomeBrowserWindowCloseRequest,
    normalizeOpenUrl: context.handshake.normalizeRuntimeOpenUrl,
    refreshAuthority: context.handshake.requestFreshRuntimeAuthority,
    resume: context.handshake.resumeDeferredHomeBrowserWindowClose,
    settleInitial: context.handshake.settleInitialRuntimeOpenPostFailure,
  };
}

test("exact parent request closes the exact owner and returns terminal receipt", async () => {
  const harness = createHarness({
    outcome: {
      state: "terminal",
      page_id: "page-exact",
      generation: 7,
      terminal_kind: "closed",
    },
  });
  const accepted = await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(accepted, true);
  assert.equal(harness.closeCalls.length, 1);
  assert.equal(harness.closeCalls[0].candidate, harness.owner);
  assert.deepEqual(
    { ...harness.closeCalls[0].options },
    { explicitRetry: true },
  );
  assert.equal(harness.posted.length, 2);
  assert.equal(harness.posted[0].message.state, "pending");
  assert.equal(harness.posted[0].message.reason, "cleanup_in_flight");
  assert.equal(harness.posted[0].message.pageId, "page-exact");
  assert.equal(harness.posted[0].message.cleanupId, "cleanup-exact");
  assert.deepEqual(Object.keys(harness.posted[1].message).sort(), [
    "browserInstance",
    "cleanupId",
    "generation",
    "homeToken",
    "pageId",
    "reason",
    "requestId",
    "state",
    "terminalKind",
    "type",
  ]);
  assert.deepEqual(
    { ...harness.posted[1].message },
    {
      type: "elastos.browser.window-close.result/v1",
      requestId: "request-exact",
      homeToken: "launch-token-exact",
      browserInstance: "browser:0123456789abcdef0123456789abcdef",
      state: "terminal",
      pageId: "page-exact",
      generation: 7,
      cleanupId: "cleanup-exact",
      terminalKind: "closed",
      reason: "",
    },
  );
  assert.equal(harness.posted[0].origin, "*");
  assert.equal(harness.posted[1].origin, "*");
});

test("policy 403 leaves renewal idle and preserves an in-flight exact window close", async () => {
  let finishClose;
  const harness = createHarness({ outcome: new Promise(resolve => { finishClose = resolve; }) });
  const closing = harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  const denied = Object.assign(new Error("private host blocked: localhost"), { status: 403 });
  try {
    assert.equal(harness.posted[0].message.state, "pending");
    assert.equal(harness.refreshAuthority(denied), false);
    assert.deepEqual(harness.renewalRequests, []);
    await Promise.resolve();
    assert.equal(harness.closeCalls.length, 1);
    assert.equal(harness.closeCalls[0].candidate, harness.owner);
  } finally {
    finishClose({ state: "terminal", page_id: "page-exact", generation: 7, terminal_kind: "closed" });
    await closing;
  }
  const receipt = harness.posted[1].message;
  assert.equal(harness.posted.length, 2);
  assert.equal(receipt.state, "terminal");
  assert.equal(receipt.terminalKind, "closed");
  assert.equal(receipt.pageId, harness.owner.page_id);
  assert.equal(receipt.cleanupId, harness.owner.runtime_cleanup.id);
  assert.equal(receipt.generation, harness.owner.generation);
  assert.equal(receipt.requestId, harness.request.requestId);
  assert.equal(receipt.homeToken, harness.request.homeToken);
  assert.equal(receipt.browserInstance, harness.request.browserInstance);
  assert.deepEqual(harness.renewalRequests, []);
});

test("timed-out open remains pending while its exact Runtime job is pending", async () => {
  const harness = createHarness({
    ownerless: true,
    unsettledOpen: {
      body: {
        url: "https://example.com/",
        async_open: true,
        browser_instance: "browser:0123456789abcdef0123456789abcdef",
      },
      failed: false,
      page: null,
      statusUrl: "/api/apps/browser/open/open-exact",
    },
    fetchResponses: [{
      schema: "elastos.browser.open-status/v1",
      open_id: "open-exact",
      status: "pending",
    }],
  });
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.closeCalls.length, 0);
  assert.equal(harness.fetchCalls.length, 1);
  assert.equal(harness.fetchCalls[0].path, "/api/apps/browser/open/open-exact");
  assert.equal(harness.posted[0].message.state, "pending");
  assert.equal(harness.posted[0].message.terminalKind, "");
  assert.equal(harness.posted[0].message.reason, "runtime_open_status_pending");
});

test("timed-out open resolves its completed exact owner before terminal close", async () => {
  const harness = createHarness({
    ownerless: true,
    unsettledOpen: {
      body: {
        url: "https://example.com/",
        async_open: true,
        browser_instance: "browser:0123456789abcdef0123456789abcdef",
      },
      failed: false,
      page: null,
      statusUrl: "/api/apps/browser/open/open-exact",
    },
    fetchResponses: [{
      schema: "elastos.browser.open-status/v1",
      open_id: "open-exact",
      status: "completed",
      result: {
        schema: "elastos.browser.open-result/v1",
        engine_page: {
          schema: "elastos.browser.engine.page/v1",
          page_id: "page-exact",
        },
        runtime_cleanup: {
          schema: "elastos.browser.cleanup-handle/v1",
          id: "cleanup-exact",
        },
      },
    }],
    outcome: {
      state: "terminal",
      page_id: "page-exact",
      generation: 0,
      terminal_kind: "closed",
    },
  });
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.fetchCalls.length, 1);
  assert.equal(harness.closeCalls.length, 1);
  assert.equal(harness.closeCalls[0].candidate, harness.owner);
  assert.deepEqual(
    { ...harness.closeCalls[0].options },
    { explicitRetry: true },
  );
  assert.equal(harness.posted[0].message.state, "pending");
  assert.equal(harness.posted.at(-1).message.state, "terminal");
  assert.equal(harness.posted.at(-1).message.pageId, "page-exact");
  assert.equal(harness.posted.at(-1).message.cleanupId, "cleanup-exact");
});

test("ambiguous initial open replays the exact intent and remains nonterminal", async () => {
  const body = {
    url: "https://example.com/",
    async_open: true,
    browser_instance: "browser:0123456789abcdef0123456789abcdef",
  };
  const harness = createHarness({
    ownerless: true,
    unsettledOpen: {
      body,
      page: null,
      statusUrl: "",
    },
    fetchResponses: [{
      schema: "elastos.browser.open-accepted/v1",
      open_id: "open-exact",
      status: "pending",
      status_url: "/api/apps/browser/open/open-exact",
    }],
  });
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.closeCalls.length, 0);
  assert.equal(harness.fetchCalls[0].path, "/api/apps/browser/open");
  assert.equal(harness.fetchCalls[0].options.method, "POST");
  assert.equal(harness.fetchCalls[0].options.body, body);
  assert.equal(harness.posted[0].message.state, "pending");
  assert.equal(harness.posted[0].message.reason, "runtime_open_status_pending");
});

test("only an exact typed terminal open outcome proves ownerless absence", async () => {
  const harness = createHarness({
    ownerless: true,
    unsettledOpen: {
      body: { url: "https://example.com/", async_open: true },
      page: null,
      statusUrl: "/api/apps/browser/open/open-exact",
    },
    fetchResponses: [{
      schema: "elastos.browser.open-status/v1",
      open_id: "open-exact",
      status: "failed",
      error: {
        outcome: {
          schema: "elastos.browser.open-outcome/v1",
          state: "terminal_post_effect_cleanup",
        },
      },
    }],
  });
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.closeCalls.length, 0);
  assert.equal(harness.fetchCalls.length, 1);
  assert.equal(harness.posted[0].message.state, "terminal");
  assert.equal(harness.posted[0].message.terminalKind, "no_page");
  assert.equal(harness.posted[0].message.reason, "");
});

test("cleanup-pending outcome plus an empty summary never proves absence", async () => {
  const harness = createHarness({
    ownerless: true,
    unsettledOpen: {
      body: { url: "https://example.com/", async_open: true },
      page: null,
      statusUrl: "/api/apps/browser/open/open-exact",
    },
    fetchResponses: [
      {
        schema: "elastos.browser.open-status/v1",
        open_id: "open-exact",
        status: "failed",
        error: {
          outcome: {
            schema: "elastos.browser.open-outcome/v1",
            state: "cleanup_pending",
          },
        },
      },
      {
        schema: "elastos.browser.runtime/v1",
        sessions: {
          schema: "elastos.browser.session-capacity/v1",
          status: "configured",
          launching_sessions: 0,
          launch_reconciliation_obligations: 0,
          engine_cleanup_obligations: 0,
          recoverable_page: null,
        },
      },
    ],
  });
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.closeCalls.length, 0);
  assert.equal(harness.fetchCalls.length, 2);
  assert.match(harness.fetchCalls[1].path, /browser_instance=/);
  assert.equal(harness.posted[0].message.state, "pending");
  assert.equal(harness.posted[0].message.terminalKind, "");
  assert.equal(harness.posted[0].message.reason, "runtime_ownership_unproven");
});

test("fresh close accepts only Runtime's exact instance-bound absence receipt", async () => {
  const instance = "browser:0123456789abcdef0123456789abcdef";
  for (const [proof, recoverablePage, terminal] of [
    [{ schema: "elastos.browser.window-close-ownership/v1", browser_instance: instance, state: "absent" }, null, true],
    [{ schema: "elastos.browser.window-close-ownership/v1", browser_instance: "browser:ffffffffffffffffffffffffffffffff", state: "absent" }, null, false],
    [{ schema: "elastos.browser.window-close-ownership/v1", browser_instance: instance, state: "unresolved" }, null, false],
    [null, null, false],
    [{ schema: "elastos.browser.window-close-ownership/v1", browser_instance: instance, state: "absent" }, { state: "unknown" }, false],
  ]) {
    const harness = createHarness({
      ownerless: true,
      fetchResponses: [{
        schema: "elastos.browser.runtime/v1",
        sessions: {
          schema: "elastos.browser.session-capacity/v1",
          status: "configured",
          recoverable_page: recoverablePage,
          window_close_ownership: proof,
        },
      }],
    });
    await harness.handle({
      origin: "null",
      source: harness.parent,
      data: harness.request,
    });
    assert.equal(harness.closeCalls.length, 0);
    assert.match(harness.fetchCalls[0].path, /browser_instance=/);
    assert.equal(harness.posted[0].message.state, terminal ? "terminal" : "pending");
    assert.equal(harness.posted[0].message.terminalKind, terminal ? "no_page" : "");
  }
});

test("exact internal terminal cleanup proves absence to the later window close", async () => {
  const harness = createHarness();
  assert.equal(harness.finalize(harness.owner), true);
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.fetchCalls.length, 0);
  assert.equal(harness.closeCalls.length, 0);
  assert.equal(harness.posted[0].message.state, "terminal");
  assert.equal(harness.posted[0].message.terminalKind, "no_page");
});

test("received initial authority failure proves pre-dispatch absence for relaunch close", async () => {
  const settlement = {
    body: { url: "https://example.com/", async_open: true },
    page: null,
    statusUrl: "",
  };
  const harness = createHarness({
    ownerless: true,
    unsettledOpen: settlement,
  });
  assert.equal(harness.settleInitial(settlement, { status: 401 }), true);
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.fetchCalls.length, 0);
  assert.equal(harness.closeCalls.length, 0);
  assert.equal(harness.posted[0].message.state, "terminal");
  assert.equal(harness.posted[0].message.terminalKind, "no_page");
});

test("status-less initial transport failure remains unsettled", async () => {
  const settlement = {
    body: { url: "https://example.com/", async_open: true },
    page: null,
    statusUrl: "",
  };
  const harness = createHarness({
    ownerless: true,
    unsettledOpen: settlement,
    fetchResponses: [new Error("still offline")],
  });
  assert.equal(harness.settleInitial(settlement, new Error("offline")), false);
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.fetchCalls.length, 1);
  assert.equal(harness.posted[0].message.state, "pending");
  assert.equal(
    harness.posted[0].message.reason,
    "runtime_open_status_unavailable",
  );
});

test("initial 409 conflict never proves Browser ownership absent", async () => {
  const settlement = {
    body: { url: "https://example.com/", async_open: true },
    page: null,
    statusUrl: "",
  };
  const conflict = new Error("Browser instance already owns an open");
  conflict.status = 409;
  const harness = createHarness({
    ownerless: true,
    unsettledOpen: settlement,
    fetchResponses: [conflict],
  });
  assert.equal(harness.settleInitial(settlement, conflict), false);
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.fetchCalls.length, 1);
  assert.equal(harness.posted[0].message.state, "pending");
  assert.equal(harness.posted[0].message.terminalKind, "");
  assert.equal(
    harness.posted[0].message.reason,
    "runtime_open_status_unavailable",
  );
});

test("initial normalization rejection before dispatch proves local absence", async () => {
  const harness = createHarness({ ownerless: true });
  assert.throws(
    () => harness.normalizeOpenUrl("invalid-initial-url"),
    /invalid initial URL/,
  );
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.fetchCalls.length, 0);
  assert.equal(harness.closeCalls.length, 0);
  assert.equal(harness.posted[0].message.state, "terminal");
  assert.equal(harness.posted[0].message.terminalKind, "no_page");
});

test("active authority expiry retries exact renewal and accepts only its bound success", async () => {
  for (const [surface, delay] of [
    ["status", 1_200],
    ["heartbeat", 60_000],
  ]) {
    const harness = createActiveAuthorityExpiryHarness(surface);
    harness.start();
    await harness.fire(delay);
    assert.equal(harness.cleanupCalls(), 0, `${surface} attempted cleanup`);
    assert.equal(harness.posts.length, 1, `${surface} did not request relaunch`);
    assert.deepEqual(
      { ...harness.posts[0].message },
      {
        type: "elastos.home.browser-authority-renew.request/v1",
        requestId: "browser-renewal-1",
        homeToken: "expired-browser-authority",
        browserInstance: "browser:authority-renewal-exact",
      },
    );
    assert.equal(harness.posts[0].origin, "http://localhost:61180");
    assert.equal(harness.requestAgain(), false, `${surface} duplicated renewal`);
    const forgedSuccess = authorityRenewalResult(harness.posts[0], {
      ok: true,
      freshHomeToken: "fresh-browser-authority",
      reason: "",
    });
    assert.equal(
      harness.handleRenewalResult(forgedSuccess, { source: {} }),
      false,
      `${surface} accepted a substituted result source`,
    );
    assert.deepEqual(harness.pendingTimers(), [40_000]);
    assert.equal(
      harness.handleRenewalResult(authorityRenewalResult(harness.posts[0])),
      true,
    );
    assert.deepEqual(harness.pendingTimers(), [1_200]);
    await harness.fire(1_200);
    assert.equal(harness.posts.length, 2, `${surface} did not retry renewal`);
    assert.equal(harness.posts[1].message.requestId, "browser-renewal-2");
    assert.equal(
      harness.handleRenewalResult(
        authorityRenewalResult(harness.posts[1], {
          ok: true,
          freshHomeToken: "fresh-browser-authority",
          reason: "",
        }),
      ),
      true,
    );
    assert.equal(harness.page.page_id, harness.owner.page_id);
    assert.deepEqual(harness.pendingTimers(), []);
  }
});

test("authority renewal remains live at the capped retry interval", async () => {
  const harness = createActiveAuthorityExpiryHarness("status");
  harness.start();
  await harness.fire(1_200);
  for (const retryDelay of [1_200, 3_000, 10_000, 30_000, 30_000]) {
    const current = harness.posts.at(-1);
    assert.equal(harness.handleRenewalResult(authorityRenewalResult(current)), true);
    assert.deepEqual(harness.pendingTimers(), [retryDelay]);
    await harness.fire(retryDelay);
    assert.equal(harness.requestAgain(), false);
  }
  assert.equal(harness.posts.length, 6);
  assert.equal(harness.cleanupCalls(), 0);
  assert.deepEqual(harness.pendingTimers(), [40_000]);
});

test("GUI launch timeout precedes host and Browser renewal timeouts", () => {
  const guiTimeout = numericConstant(deskMountSource, "REQUEST_MS");
  const hostTimeout = numericConstant(
    homeShellHostSource,
    "BROWSER_AUTHORITY_RENEWAL_TIMEOUT_MS",
  );
  const browserTimeout = numericConstant(
    browserSource,
    "BROWSER_AUTHORITY_RENEWAL_ACK_TIMEOUT_MS",
  );
  assert.ok(guiTimeout < hostTimeout);
  assert.ok(hostTimeout < browserTimeout);
});

function pageLaunchWaitMs(source) {
  assert.match(source, /timeoutMs \|\| \(renewHomeToken \? REQUEST_MS : LAUNCH_MS\)/);
  return numericConstant(source, "LAUNCH_MS");
}

function homeLaunchLimitMs(source) {
  const match = source.match(
    /HOME_LAUNCH_LIMIT: Duration = Duration::from_secs\(([0-9_]+)\)/,
  );
  assert.ok(match, "HOME_LAUNCH_LIMIT not found");
  return Number(match[1].replaceAll("_", "")) * 1_000;
}

test("page launch wait stays above Home launch limit", () => {
  assert.ok(
    pageLaunchWaitMs(deskMountSource) > homeLaunchLimitMs(homeRuntimeSource),
  );
});

test("page and Home launch limit search words fire", () => {
  const waits = "timeoutMs || (renewHomeToken ? REQUEST_MS : LAUNCH_MS)";
  assert.equal(pageLaunchWaitMs(`const LAUNCH_MS = 315_000;\n${waits}`), 315_000);
  assert.equal(
    homeLaunchLimitMs(
      "HOME_LAUNCH_LIMIT: Duration = Duration::from_secs(300)",
    ),
    300_000,
  );
  assert.throws(() => pageLaunchWaitMs("const LAUNCH_MS = 315_000;"));
  assert.throws(() => homeLaunchLimitMs("HOME_LAUNCH_LIMIT missing"));
});

test("a dropped or truncated Home POST reply reaches the desktop as unconfirmed without replay", async () => {
  const core = spoken(fs.readFileSync(new URL("../capsules/home/browser/shell-core.js", import.meta.url), "utf8"));
  const counts = homeShellHostSource.match(/^let v2Openings = [\s\S]*?^const V2_LAUNCH_DEADLINE_MS = .*$/m);
  assert.ok(counts, "the page's count of openings");
  for (const fault of ["drop", "truncated", "refused", "before fetch"]) {
    const requests = [];
    const context = vm.createContext({
      createHomeAuthorityCheck: () => () => true, showV2App() {}, bringHomeV2FrameBack: () => null, asWindow: (answer) => answer,
      homeLockSignal: () => new AbortController().signal, homeHostLocked: false,
      HOME_GUI_SHELL_ID: "home-gui", HOME_CLI_SHELL_ID: "home-cli", HOME_DESK_SHELL_ID: "home-desk", SYSTEM_APP_ID: "system",
      UNLISTED_WINDOW_TARGETS: new Set(), AbortController, AbortSignal, shellState: { currentSummary: {} }, targetById: () => null,
      homeAuthorityToken: "fixture", OPAQUE_FRAME_TARGET: "*", console: { error() {} },
      window: { location: { origin: "http://localhost" }, setTimeout: () => 1, clearTimeout() {} },
      fetch: async (url, init) => {
        requests.push([url, init.method, JSON.parse(init.body).target]);
        if (fault === "drop") throw new TypeError("connection closed");
        if (fault === "truncated") return new Response('{"target":"documents"');
        return Response.json({ error: "Runtime refused this request." }, { status: 400 });
      },
    });
    vm.runInContext([counts[0], extractFunction(homeShellHostSource, "launchHomeTarget"), extractFunction(core, "fetchJson"),
      extractFunction(homeShellHostSource, "replyToShellRequest")].join("\n"), context);
    const lost = fault === "drop" || fault === "truncated";
    const asked = fault === "before fetch" ? ["library", { mode: "attach" }] : ["documents", { uri: "note.md" }];
    const told = [];
    await assert.rejects(context.launchHomeTarget(...asked), (error) => {
      if (fault === "before fetch") assert.equal(error.message, "Open a new Library picker from the receiving app.");
      context.replyToShellRequest({ source: { postMessage: (message) => told.push(message) } }, "one", null, error);
      return true;
    });
    assert.deepEqual(requests, fault === "before fetch" ? [] : [["/api/apps/home/launch", "POST", "documents"]]);
    assert.deepEqual([told.length, told[0].type, told[0].status, told[0].launchUnconfirmed === true],
      [1, "home:shell-response", fault === "refused" ? 400 : 0, lost]);
    // What the person reads in the window that waited for it.
    const { words } = refusalOf({ message: told[0].error, launchUnconfirmed: lost }, "Documents");
    assert.equal(words, lost ? "Documents may still be opening. If it does not appear, try again."
      : fault === "refused" ? "Runtime refused this request." : "The app did not start. Try again.");
  }
});

test("the desktop shows the refused part and its reason, and why a web page does not open", () => {
  for (const why of ["was changed after the app was signed", "is missing"]) {
    const words = `The app's part "greeting" ${why}.`;
    assert.equal(refusalOf({ launchStatus: "part_refused", launchDetail: words }).words, words);
  }
  const told = JSON.parse(fs.readFileSync(new URL("../words/en/server.json", import.meta.url), "utf8"))["server.home_opens_no_app_that_is_a_web_page"];
  const refused = Object.assign(new Error(`request failed: 409 Conflict ${JSON.stringify({ code: "app_is_a_web_page", error: told })}`), { status: 409 });
  assert.equal(refusalOf(refused).words, told);
});

test("a launch refusal explains the cause", () => {
  for (const [detail, copy] of [
    ["runtime_launch_deadline", "The app did not start. Home ran out of time before it could send the request. Try again."],
    ["runtime_unavailable", "Home could not reach Runtime. Open Home again."],
    ["runtime_attach_failed", "Home could not connect to the running Runtime. Open Home again."],
    ["managed local runtime could not start", "Home could not start Runtime. Open Home again."],
    ["access_not_held", "You need the pass for this app."],
    ["access_no_copy", "You have no copy of this app that you can open now. Look under Your copies in Marketplace."],
    ["access_no_wallet", "You need the pass for this app. Add the wallet that holds it to Home."],
    ["access_sign_in", "Sign in to open this app."],
    ["access_unchecked", "Home could not check your pass right now. Try again."],
    ["access_web", "Home may not ask for your pass yet. An owner can allow it in System > Models > Web access."],
    ["access_wallet_yes", "Your wallet has to say yes once for this app. Answer the request in Wallet, then open the app again."],
    ["access_contract_wallet", "The pass for this app is in a contract wallet, and this app cannot take its yes. Your pass is not affected. The app opens when an ordinary wallet holds the pass."],
    ["access_not_supported", "This Home cannot check the pass for this app. Your pass is not affected. If paid apps are turned off in this Home, its owner can turn them on in Marketplace, under Paid apps. If that changes nothing, this Home cannot open the app."],
    ["runtime launch failed (400 Bad Request): the app did not start: Compute error: app_too_large: this app is too large to open; its program is over 24 MiB",
      "This app is too large to open."],
    ["runtime launch failed (400 Bad Request): Compute error: component is larger than the 8388608 byte limit",
      "This app is too large to open."],
    ["runtime launch failed (400 Bad Request): the app did not start: Compute error: app_not_prepared: the program that compiles this app stopped: early eof",
      "This app could not be prepared. Open it again."],
    ["runtime launch failed (400 Bad Request): the app did not start: Compute error: v2 resident cap 16",
      "Too many apps are open. Close one that you do not need. One that nobody looks at makes room: yours after 2 minutes, somebody else's after an hour."],
    ["runtime launch failed (503 Service Unavailable): the app did not start: v2 places are busy",
      "Home could not make room for this app in time. Close the window of one, or wait a moment. Then try again."],
    ["runtime launch failed (503 Service Unavailable): the app did not start: v2 person share is used up",
      "You have as many apps open as this Home keeps for one person. Close the window of one that you do not need. After 2 minutes it makes room for another one."],
    ["runtime launch failed (400 Bad Request): Invalid manifest", "Runtime refused to open this app."],
    ["runtime launch failed (403 Forbidden): access_not_held", "Runtime refused to open this app."],
  ]) {
    assert.equal(refusalOf({ launchStatus: "failed", launchDetail: detail }).words, copy);
  }
});

test("Browser keeps the remote tool and repair location through cleanup", () => {
  const message = "Browser could not use python3. On the computer running the Engine, close Home, run elastos setup, then start Home again.";
  for (const state of ["terminal_post_effect_cleanup", "cleanup_pending"]) {
    const outcome = { schema: "elastos.browser.open-outcome/v1", state,
      effects: { page_acquired: false, vm_acquired: false, stream_acquired: true } };
    const payload = { code: "browser_host_setup_required", stage: "engine_readiness", message, outcome };
    const text = friendlyOpenError({ status: 409, payload });
    assert.ok(text.startsWith(message), text);
    assert.equal(text.length > message.length, state === "cleanup_pending");
  }
});

test("the desktop shows the module repair message from Home", () => {
  const message = "A part of Home was changed or is damaged: charts. Close Home, then start it again. Home puts this part back by itself.";
  const detail = JSON.stringify({ code: "capsule_admission_refused", error: "private detail", message });
  const error = Object.assign(new Error("request failed: 403 Forbidden " + detail), { status: 403 });
  assert.equal(refusalOf(error).words, message);
});

test("the desktop names the missing app and shows how to get it back", () => {
  const detail = "This app needs charts. Get charts again from the publisher, then try again.";
  assert.equal(refusalOf({ launchStatus: "bundle_missing", launchDetail: detail }).words, detail);
});

test("a renewal that comes too late cannot start a Browser launch", async () => {
  const results = [];
  let renewals = 0;
  const context = vm.createContext({
    REQUEST_MS: numericConstant(deskMountSource, "REQUEST_MS"), RENEWED: "elastos.home.browser-authority-renew.result/v1", console: { warn() {} },
    toHome: (message) => results.push({ ...message }),
    contents: { renewBrowser: async () => { renewals += 1; return { freshHomeToken: "unexpected-fresh-token" }; } },
  });
  vm.runInContext(`${extractFunction(deskContentsSource, "hasKeys")}\n${extractFunction(deskMountSource, "renewBrowser")}\nthis.renew = renewBrowser;`, context);
  const command = { type: "home:gui-command", command: "renew-browser-authority", requestId: "late", oldHomeToken: "old",
    browserInstance: "browser:late", expiresAt: 0 };
  assert.equal(await context.renew(command), false);
  assert.equal(renewals, 0);
  assert.deepEqual(results, [{ type: "elastos.home.browser-authority-renew.result/v1", requestId: "late", oldHomeToken: "old",
    browserInstance: "browser:late", ok: false, freshHomeToken: "", reason: "renewal_failed" }]);
  assert.equal(await context.renew({ ...command, expiresAt: Date.now() + 60_000 }), true);
  assert.deepEqual([renewals, results.at(-1).ok, results.at(-1).freshHomeToken], [1, true, "unexpected-fresh-token"]);
});

test("pending cleanup returns a retryable nonterminal receipt", async () => {
  const harness = createHarness({
    outcome: {
      state: "pending",
      page_id: "page-exact",
      generation: 7,
      reason: "transport_failure",
    },
  });
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.posted[0].message.reason, "cleanup_in_flight");
  assert.equal(harness.posted[1].message.state, "pending");
  assert.equal(harness.posted[1].message.reason, "transport_failure");
  assert.match(harness.statuses[0].message, /again to retry/);
  assert.equal(harness.statuses[0].options.sticky, true);
  for (const substitutedOwner of [
    { ...harness.owner, page_id: "page-substituted" },
    { ...harness.owner, generation: 8 },
    {
      ...harness.owner,
      runtime_cleanup: {
        ...harness.owner.runtime_cleanup,
        id: "cleanup-substituted",
      },
    },
  ]) {
    assert.equal(
      await harness.deliver(substitutedOwner, {
        state: "terminal",
        page_id: substitutedOwner.page_id,
        generation: substitutedOwner.generation,
        terminal_kind: "already_absent",
      }),
      false,
    );
    assert.equal(harness.posted.length, 2);
  }
  assert.equal(
    await harness.deliver(harness.owner, {
      state: "terminal",
      page_id: "page-exact",
      generation: 7,
      terminal_kind: "already_absent",
    }),
    true,
  );
  assert.equal(harness.posted.length, 3);
  assert.deepEqual(
    { ...harness.posted[2].message },
    {
      type: "elastos.browser.window-close.result/v1",
      requestId: "request-exact",
      homeToken: "launch-token-exact",
      browserInstance: "browser:0123456789abcdef0123456789abcdef",
      state: "terminal",
      pageId: "page-exact",
      generation: 7,
      cleanupId: "cleanup-exact",
      terminalKind: "already_absent",
      reason: "",
    },
  );
  assert.equal(
    await harness.deliver(harness.owner, {
      state: "terminal",
      page_id: "page-exact",
      generation: 7,
      terminal_kind: "already_absent",
    }),
    false,
  );
  assert.equal(harness.posted.length, 3);
  assert.equal(harness.closeCalls.length, 1);
});

test("delayed terminal delivery supports an exact restored owner", async () => {
  const harness = createHarness({
    recoverable: true,
    outcome: {
      state: "pending",
      page_id: "page-exact",
      generation: 0,
      reason: "transport_failure",
    },
  });
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.posted[0].message.reason, "cleanup_in_flight");
  assert.equal(harness.posted[1].message.state, "pending");
  assert.equal(
    await harness.deliver(harness.owner, {
      state: "terminal",
      page_id: "page-exact",
      generation: 0,
      terminal_kind: "already_absent",
    }),
    true,
  );
  assert.equal(harness.posted[2].message.state, "terminal");
  assert.equal(harness.posted[2].message.generation, 0);
  assert.equal(harness.posted[2].message.terminalKind, "already_absent");
});

test("a retry replaces the sole pending Home delivery for the same owner", async () => {
  const harness = createHarness({
    outcome: {
      state: "pending",
      page_id: "page-exact",
      generation: 7,
      reason: "transport_failure",
    },
  });
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  const retryRequest = { ...harness.request, requestId: "request-retry" };
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: retryRequest,
  });
  assert.equal(harness.closeCalls.length, 2);
  assert.deepEqual(
    harness.posted.map(({ message }) => message.requestId),
    ["request-exact", "request-exact", "request-retry", "request-retry"],
  );
  assert.equal(
    await harness.deliver(harness.owner, {
      state: "terminal",
      page_id: "page-exact",
      generation: 7,
      terminal_kind: "already_absent",
    }),
    true,
  );
  assert.deepEqual(
    harness.posted.map(({ message }) => message.requestId),
    [
      "request-exact",
      "request-exact",
      "request-retry",
      "request-retry",
      "request-retry",
    ],
  );
});

test("Home close deadline covers the complete bounded Runtime retry schedule", () => {
  const homeTimeout = numericConstant(deskContentsSource, "CLOSE_MS");
  const attemptTimeout = numericConstant(
    browserCleanupSource,
    "RUNTIME_PAGE_CLOSE_TIMEOUT_MS",
  );
  const retryDelays = numericArrayConstant(
    browserCleanupSource,
    "RUNTIME_PAGE_CLEANUP_RETRY_DELAYS_MS",
  );
  const runtimeBound =
    attemptTimeout * (retryDelays.length + 1) +
    retryDelays.reduce((sum, delay) => sum + delay, 0);
  assert.ok(homeTimeout > runtimeBound, { homeTimeout, runtimeBound });
});

test("pending Home close blocks creation of a replacement Runtime owner", async () => {
  const context = vm.createContext({ performance,
    runtimeOpenInFlight: 0,
    homeWindowCloseInFlight: false,
    pendingHomeWindowCloseDelivery: {},
    homeWindowTerminalCloseConfirmed: false,
    currentPage: { page_id: "page-exact" },
    currentPageGeneration: 7, unloadCleanupStarted: false,
    cleanupPendingError(outcome) {
      const error = new Error("cleanup pending");
      error.cleanupOutcome = outcome;
      return error;
    },
  });
  vm.runInContext(
    `${extractFunction(browserSource, "requestRuntimeOpen")}\nthis.requestRuntimeOpen = requestRuntimeOpen;`,
    context,
  );
  await assert.rejects(
    context.requestRuntimeOpen("https://example.com/"),
    (error) => error?.cleanupOutcome?.reason === "home_window_close_pending",
  );
});

test("viewer denial preserves an existing page before close or open dispatch", async () => {
  const page = { page_id: "page-kept" };
  const loading = [];
  const context = vm.createContext({ performance,
    runtimeOpenInFlight: 0,
    homeWindowCloseInFlight: false,
    pendingHomeWindowCloseDelivery: null,
    homeWindowTerminalCloseConfirmed: false,
    currentPage: page,
    currentPageGeneration: 7, unloadCleanupStarted: false,
    currentRemoteExitId: "exit-kept",
    currentBrowserEngineId: "engine-kept",
    selectedRemoteExitId: "exit-next",
    selectedBrowserEngineId: "engine-next",
    runtimeOwnershipTerminallyAbsent: false,
    normalizeRuntimeOpenUrl: (value) => value,
    visibleAddressForUrl: (value) => value,
    browserEngineLabel: (value) => value,
    browserExitLabel: (value) => value,
    setLoading: (value) => loading.push(value),
    showStatus() {},
    launchContractForOpen: async () => ({ displayMode: "webrtc_remote_display" }),
    requireViewer: (mode) => requireBrowserViewer(mode, {}),
    closeRuntimePage: () => assert.fail("Viewer rejection must preserve the old page"),
    fetchJson: () => assert.fail("Viewer rejection must precede Engine dispatch"),
    isAuthoritySessionError: () => false,
    friendlyOpenError: (error) => error.message,
    resumeDeferredHomeBrowserWindowClose() {},
    AbortController,
    windowCloseAbortControllers: new Set(),
  });
  vm.runInContext(
    `${extractFunction(browserSource, "proveRuntimeOwnershipAbsentBeforeDispatch")}\n${extractFunction(browserSource, "requestRuntimeOpen")}\nthis.requestRuntimeOpen = requestRuntimeOpen;`,
    context,
  );
  await assert.rejects(
    context.requestRuntimeOpen("https://example.com/"),
    (error) => error.payload?.code === "viewer_unavailable",
  );
  assert.equal(context.currentPage, page);
  assert.equal(context.currentPageGeneration, 7);
  assert.equal(context.runtimeOwnershipTerminallyAbsent, false);
  assert.equal(context.runtimeOpenInFlight, 0);
  assert.deepEqual(loading, [true, false]);
});

test("Close during an in-flight open waits silently, then closes once the open settles", async () => {
  const harness = createHarness({
    openInFlight: 1,
    outcome: {
      state: "terminal",
      page_id: "page-exact",
      generation: 7,
      terminal_kind: "closed",
    },
  });
  await harness.handle({ origin: "null", source: harness.parent, data: harness.request });
  assert.equal(harness.closeCalls.length, 0);
  assert.deepEqual(
    [harness.posted[0].message.state, harness.posted[0].message.reason, harness.posted[0].message.pageId,
      harness.posted[0].message.cleanupId, harness.posted[0].message.terminalKind],
    ["pending", "runtime_open_in_flight", "", "", ""],
    "a lifecycle-free pending receipt lets the later close bind the opened page",
  );
  assert.deepEqual(harness.statuses, [], "Close must not ask the person to close again");
  harness.resume();
  assert.equal(harness.closeCalls.length, 0, "Close waits while the open is still in flight");
  harness.context.runtimeOpenInFlight = 0;
  harness.resume();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(harness.closeCalls.length, 1);
  assert.equal(harness.closeCalls[0].candidate, harness.owner);
  assert.deepEqual(
    [harness.posted.at(-1).message.requestId, harness.posted.at(-1).message.state, harness.posted.at(-1).message.terminalKind],
    ["request-exact", "terminal", "closed"],
  );
  harness.resume();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(harness.closeCalls.length, 1, "a settled deferred Close runs once");
});

test("Close during an open that fails still closes the window", async () => {
  const harness = createHarness({ openInFlight: 1, ownerless: true, outcome: null });
  await harness.handle({ origin: "null", source: harness.parent, data: harness.request });
  // The failed open proved Runtime holds no page for this window.
  harness.context.runtimeOwnershipTerminallyAbsent = true;
  harness.context.runtimeOpenInFlight = 0;
  harness.resume();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(harness.closeCalls.length, 0);
  assert.deepEqual(
    [harness.posted.at(-1).message.state, harness.posted.at(-1).message.terminalKind, harness.posted.at(-1).message.pageId],
    ["terminal", "no_page", ""],
  );
  assert.equal(harness.context.homeWindowTerminalCloseConfirmed, true);
});

test("a second Close during the in-flight open or close does not close twice", async () => {
  let finishClose;
  const harness = createHarness({ openInFlight: 1, outcome: null });
  harness.context.closeRuntimePage = async (candidate, options) => {
    harness.closeCalls.push({ candidate, options });
    await new Promise((resolve) => { finishClose = resolve; });
    harness.context.currentPage = null;
    return { state: "terminal", page_id: "page-exact", generation: 7, terminal_kind: "closed" };
  };
  const second = { ...harness.request, requestId: "request-second" };
  const third = { ...harness.request, requestId: "request-third" };
  await harness.handle({ origin: "null", source: harness.parent, data: harness.request });
  await harness.handle({ origin: "null", source: harness.parent, data: second });
  harness.context.runtimeOpenInFlight = 0;
  harness.resume();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(harness.closeCalls.length, 1);
  await harness.handle({ origin: "null", source: harness.parent, data: third });
  assert.equal(harness.posted.at(-1).message.reason, "window_close_in_flight");
  finishClose();
  for (let turn = 0; turn < 4; turn += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(harness.closeCalls.length, 1, "the page is closed once");
  const results = harness.posted.map(({ message }) => [message.requestId, message.state, message.terminalKind]);
  assert.deepEqual(results.filter(([, state]) => state === "terminal"), [
    ["request-second", "terminal", "closed"],
    ["request-third", "terminal", "no_page"],
  ]);
  assert.deepEqual(harness.statuses, []);
});

function openHarness(overrides = {}) {
  const events = [];
  const statuses = [];
  const context = vm.createContext({ performance,
    ...closeTimingConstants, setTimeout, clearTimeout,
    runtimeOpenInFlight: 0,
    homeWindowCloseInFlight: false,
    pendingHomeWindowCloseDelivery: null,
    homeWindowTerminalCloseConfirmed: false,
    deferredHomeWindowClose: null,
    currentPage: null,
    currentPageGeneration: 0,
    nextPageGeneration: 3,
    unsettledRuntimeOpen: null,
    runtimeOwnershipTerminallyAbsent: false,
    currentRemoteExitId: "",
    currentBrowserEngineId: "",
    selectedRemoteExitId: "",
    selectedBrowserEngineId: "",
    browserInstanceId: "browser:0123456789abcdef0123456789abcdef",
    lastRequestedUrl: "",
    browserViewerSettings,
    normalizeRuntimeOpenUrl: (value) => value,
    visibleAddressForUrl: (value) => value,
    browserEngineLabel: (value) => value,
    browserExitLabel: (value) => value,
    setLoading() {},
    showStatus: (message) => statuses.push(message),
    clearAddressDraft() {},
    setCurrentUrl() {},
    launchContractForOpen: async () => ({ displayMode: "webrtc_remote_display", guaranteeLevel: "isolated" }),
    requireViewer() {},
    recoverableRuntimePage: () => null,
    runtimePageOwner: (page, generation) => (page ? { page_id: page.page_id, generation, runtime_cleanup: page.runtime_cleanup } : null),
    currentRuntimePageOwner: () => (context.currentPage ? { page_id: context.currentPage.page_id } : null),
    sameRuntimePageOwner,
    closeRuntimePage: async () => ({ state: "terminal" }),
    requireTerminalRuntimePageCloseOutcome: (outcome) => outcome,
    fetchJson: async () => ({ schema: "elastos.browser.open-accepted/v1", status_url: "/status" }),
    settleInitialRuntimeOpenPostFailure() {},
    proveRuntimeOwnershipAbsentBeforeDispatch: () => events.push(["absent"]),
    isAuthoritySessionError: () => false,
    friendlyOpenError: (error) => error.message,
    resetPageInputDelivery() {},
    publishRuntimePageForHost: (page) => events.push(["publish", page?.page_id]),
    connectRemoteDisplay: () => assert.fail("a closing window must not connect the display"),
    resumeDeferredHomeBrowserWindowClose: () => events.push(["resume", context.runtimeOpenInFlight]),
    AbortController,
    windowCloseAbortControllers: new Set(),
    cleanupPendingError: (outcome) => Object.assign(new Error("cleanup pending"), { cleanupOutcome: outcome }),
    ...overrides,
  });
  vm.runInContext(
    `${extractFunction(browserSource, "requestRuntimeOpen")}\nthis.requestRuntimeOpen = requestRuntimeOpen;`,
    context,
  );
  return { context, events, statuses };
}

for (const stalled of ["POST", "GET"]) test(`startup interrupts a stalled ${stalled} body at five minutes`, async t => {
  let now = 0, timer, reading, loading;
  const api = createRuntimeApi({});
  t.mock.method(globalThis, "fetch", async (_path, { signal, method }) => ({
    ok: true,
    text() {
      if (method !== stalled) {
        now += 500;
        return JSON.stringify({ schema: "elastos.browser.open-accepted/v1", status_url: "/status" });
      }
      reading = signal;
      return new Promise((_, reject) => {
        signal.addEventListener("abort", () => reject(signal.reason), { once: true });
      });
    },
  }));
  const { context, statuses } = openHarness({
    performance: { now: () => now },
    setTimeout(fn, ms) { timer = { fn, at: now + ms }; return timer; },
    clearTimeout(id) { if (timer === id) timer = null; },
    wait: async ms => { now += ms; },
    BROWSER_OPEN_POLL_INTERVAL_MS: numericConstant(browserSource, "BROWSER_OPEN_POLL_INTERVAL_MS"),
    BROWSER_OPEN_ELAPSED_VISIBLE_SECONDS: numericConstant(browserSource, "BROWSER_OPEN_ELAPSED_VISIBLE_SECONDS"),
    fetchJson: api.fetchJson, friendlyOpenError,
    setLoading(value) { loading = value; },
  });
  vm.runInContext(extractFunction(browserSource, "waitForRuntimeOpen"), context);
  const opening = context.requestRuntimeOpen("https://example.test/");
  await new Promise(resolve => setImmediate(resolve));
  assert.ok(reading && loading);
  assert.equal(timer?.at, 300_000);
  now = timer.at;
  timer.fn();
  await assert.rejects(opening, /Refresh Browser/);
  assert.equal(reading.aborted, true);
  assert.equal(loading, false);
  assert.match(statuses.at(-1), /Refresh Browser/);
  assert.equal(timer, null);
  assert.equal(context.runtimeOpenInFlight, 0);
  assert.equal(context.unsettledRuntimeOpen.body.url, "https://example.test/");
});

test("an open that completes after Close was requested never connects its display", async () => {
  const opened = {
    page_id: "page-opened",
    runtime_cleanup: { schema: "elastos.browser.cleanup-handle/v1", id: "cleanup-opened" },
    display_session: { mode: "webrtc_remote_display" },
  };
  const { context, events } = openHarness({
    async waitForRuntimeOpen() {
      // Home asks to close the window while the open is still pending.
      context.deferredHomeWindowClose = { requestId: "request-exact" };
      return { stream_session: {} };
    },
    runtimeOpenResultPage: () => opened,
  });
  await context.requestRuntimeOpen("https://example.com/");
  assert.equal(context.currentPage, opened, "the deferred Close needs the opened page to close it");
  assert.deepEqual(events, [["publish", "page-opened"], ["resume", 0]]);
});

test("Close aborts an open or summary still on the network", async () => {
  const harness = createHarness({
    openInFlight: 1,
    outcome: { state: "terminal", page_id: "page-exact", generation: 7, terminal_kind: "closed" },
  });
  const network = new AbortController();
  harness.context.windowCloseAbortControllers.add(network);
  await harness.handle({ origin: "null", source: harness.parent, data: harness.request });
  assert.equal(network.signal.aborted, true);
  assert.deepEqual(harness.statuses, []);
});

test("a hung open POST is aborted by Close; the close then owns its settlement", async () => {
  let posted = null;
  const { context, events, statuses } = openHarness({
    fetchJson: (path, options) => new Promise((_, reject) => {
      posted = { path, options };
      options.signal.addEventListener("abort", () => reject(new Error("Browser connection interrupted.")), { once: true });
    }),
  });
  const opening = context.requestRuntimeOpen("https://example.com/");
  for (let turn = 0; turn < 4 && !posted; turn += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(posted?.path, "/api/apps/browser/open");
  assert.equal(context.windowCloseAbortControllers.size, 1);
  const before = statuses.length;
  // What the Close handler does with an open still on the network.
  for (const controller of context.windowCloseAbortControllers) controller.abort();
  await assert.rejects(opening, /interrupted/);
  assert.deepEqual(statuses.slice(before), [], "a closing window shows no open error");
  assert.deepEqual(events, [["resume", 0]]);
  assert.equal(context.windowCloseAbortControllers.size, 0);
  assert.equal(context.unsettledRuntimeOpen?.body?.url, "https://example.com/", "the close settles the dispatched open");
  assert.ok(Number.isFinite(context.unsettledRuntimeOpen.startedAt));
});

test("Close during hung display signaling closes exactly the page the open retained", async () => {
  const harness = createHarness({
    ownerless: true,
    outcome: { state: "terminal", page_id: "page-exact", generation: 0, terminal_kind: "closed" },
    fetchResponses: [{ schema: "elastos.browser.open-accepted/v1", status_url: "/api/apps/browser/open/open-exact" }],
  });
  let connectSignal = null;
  Object.assign(harness.context, {
    nextPageGeneration: 0, lastRequestedUrl: "", selectedBrowserEngineId: "engine-exact", selectedRemoteExitId: "",
    currentDisplayMode: "", currentView: null, canGoBack: false, canGoForward: false,
    visibleAddressForUrl: (value) => value, browserEngineLabel: (value) => value, browserExitLabel: (value) => value,
    setLoading() {}, clearAddressDraft() {}, setCurrentUrl() {}, requireViewer() {},
    launchContractForOpen: async () => ({ displayMode: "webrtc_remote_display", guaranteeLevel: "isolated" }),
    requireTerminalRuntimePageCloseOutcome: (outcome) => outcome,
    cleanupPendingError: (outcome) => Object.assign(new Error("cleanup pending"), { cleanupOutcome: outcome }),
    waitForRuntimeOpen: async () => ({
      schema: "elastos.browser.open-result/v1",
      engine_page: { schema: "elastos.browser.engine.page/v1", page_id: "page-exact", display_session: { mode: "webrtc_remote_display" } },
      runtime_cleanup: { schema: "elastos.browser.cleanup-handle/v1", id: "cleanup-exact" },
    }),
    syncDisplayInputFromSession() {}, viewFromDisplaySession: () => null, syncViewFromResponse() {}, syncBrowserLocation() {},
    connectRemoteDisplay: (_session, _page, signal) => new Promise((_, reject) => {
      connectSignal = signal;
      signal.addEventListener("abort", () => reject(new Error("Browser connection interrupted.")), { once: true });
    }),
    startPageStatusPolling: () => assert.fail("a closing window must not start page polling"),
    startPageHeartbeat() {},
    remoteDisplay: { isTrackReady: () => false },
    failRuntimeOwnedPage: () => assert.fail("Close, not the failed open, cleans up the retained page"),
  });
  vm.runInContext(`${extractFunction(browserSource, "requestRuntimeOpen")}\nthis.requestRuntimeOpen = requestRuntimeOpen;`, harness.context);
  const opening = harness.context.requestRuntimeOpen("https://example.com/");
  for (let turn = 0; turn < 8 && !connectSignal; turn += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.ok(connectSignal, "the display connect received Close's signal");
  await harness.handle({ origin: "null", source: harness.parent, data: harness.request });
  await assert.rejects(opening, /interrupted/);
  for (let turn = 0; turn < 8; turn += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(harness.closeCalls.filter((call) => call.candidate).map((call) => call.candidate), [harness.owner]);
  assert.deepEqual(
    [harness.posted.at(-1).message.state, harness.posted.at(-1).message.terminalKind,
      harness.posted.at(-1).message.pageId, harness.posted.at(-1).message.cleanupId],
    ["terminal", "closed", "page-exact", "cleanup-exact"],
  );
  assert.equal(harness.statuses.some(({ message }) => /interrupted/.test(message)), false);
  assert.equal(harness.context.windowCloseAbortControllers.size, 0);
});

test("a hung ownership probe ends at its deadline instead of holding the close", async () => {
  const timers = [];
  const harness = createHarness({
    ownerless: true,
    unsettledOpen: { body: {}, page: null, statusUrl: "/api/apps/browser/open/open-exact" },
  });
  harness.context.setTimeout = (fn, ms) => timers.push({ fn, ms });
  harness.context.clearTimeout = () => {};
  harness.context.fetchJson = (path, options) => new Promise((_, reject) => {
    options.signal.addEventListener("abort", () => reject(new Error("aborted")), { once: true });
  });
  const closing = harness.handle({ origin: "null", source: harness.parent, data: harness.request });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(timers[0]?.ms, closeTimingConstants.WINDOW_CLOSE_PROBE_TIMEOUT_MS);
  timers[0].fn();
  await closing;
  assert.deepEqual(
    [harness.posted.at(-1).message.state, harness.posted.at(-1).message.reason],
    ["pending", "runtime_open_status_unavailable"],
  );
  assert.equal(harness.context.homeWindowCloseInFlight, false, "a Close retry is not held behind the hung probe");
});

test("a 60 s open with Close at 1 s keeps Home's request alive, then closes the late page", async () => {
  const clock = { now: 1_000 };
  const result = {
    schema: "elastos.browser.open-result/v1",
    engine_page: { schema: "elastos.browser.engine.page/v1", page_id: "page-exact" },
    runtime_cleanup: { schema: "elastos.browser.cleanup-handle/v1", id: "cleanup-exact" },
  };
  const harness = createHarness({
    ownerless: true,
    unsettledOpen: { body: {}, page: null, statusUrl: "/api/apps/browser/open/open-exact", startedAt: 0 },
    outcome: { state: "terminal", page_id: "page-exact", generation: 0, terminal_kind: "closed" },
  });
  const posts = [];
  harness.parent.postMessage = (message) => posts.push({ ...message, at: clock.now });
  harness.context.performance = { now: () => clock.now };
  harness.context.wait = async (ms) => { clock.now += ms; };
  harness.context.fetchJson = async () => clock.now < 60_000
    ? { schema: "elastos.browser.open-status/v1", status: "pending" }
    : { schema: "elastos.browser.open-status/v1", status: "completed", result };
  await harness.handle({ origin: "null", source: harness.parent, data: harness.request });
  const gaps = [1_000, ...posts.map((post) => post.at)].map((at, index, all) => (all[index + 1] ?? at) - at);
  assert.ok(Math.max(...gaps) <= closeTimingConstants.HOME_CLOSE_PENDING_NOTICE_MS, JSON.stringify(gaps));
  assert.ok(posts.filter((post) => post.reason === "runtime_open_status_pending").length >= 5);
  assert.equal(harness.closeCalls.length, 1);
  assert.equal(harness.closeCalls[0].candidate, harness.owner);
  assert.deepEqual(
    [posts.at(-1).state, posts.at(-1).terminalKind, posts.at(-1).pageId, posts.at(-1).cleanupId],
    ["terminal", "closed", "page-exact", "cleanup-exact"],
  );
  assert.ok(posts.at(-1).at >= 60_000);
});

function homeCloseHarness() {
  const clock = { now: 0 };
  const timers = new Map();
  let timerId = 0;
  const frameWindow = { postMessage() {} };
  const heard = new Set();
  const entry = { frame: { contentWindow: frameWindow }, route: "/apps/browser/#home_token=home-token", query: { browser_instance: "browser-instance" },
    closing: null, ends: [] };
  const context = vm.createContext({
    CLOSE_MS: numericConstant(deskContentsSource, "CLOSE_MS"), CLOSE_MOST_MS: numericConstant(deskContentsSource, "CLOSE_MOST_MS"),
    OPAQUE: "null", tokenOf: () => "home-token", uuid: () => "request-1",
    view: {
      performance: { now: () => clock.now },
      addEventListener: (_type, act) => heard.add(act), removeEventListener: (_type, act) => heard.delete(act),
      setTimeout: (fn, ms) => { timers.set(++timerId, { fn, at: clock.now + ms }); return timerId; },
      clearTimeout: (id) => timers.delete(id),
    },
  });
  vm.runInContext(`${extractFunction(deskContentsSource, "hasKeys")}\n${extractFunction(deskContentsSource, "closeBrowser")}\nthis.close = closeBrowser;`, context);
  const advanceTo = (at) => {
    for (;;) {
      const due = [...timers].filter(([, timer]) => timer.at <= at).sort((a, b) => a[1].at - b[1].at)[0];
      if (!due) break;
      timers.delete(due[0]);
      clock.now = due[1].at;
      due[1].fn();
    }
    clock.now = at;
  };
  const result = (fields) => [...heard].forEach((act) => act({
    origin: "null",
    source: frameWindow,
    data: {
      type: "elastos.browser.window-close.result/v1", requestId: "request-1", homeToken: "home-token",
      browserInstance: "browser-instance", state: "pending", pageId: "", generation: 0, cleanupId: "",
      terminalKind: "", reason: "runtime_open_status_pending", ...fields,
    },
  }));
  let settled = null;
  context.close(entry).then((value) => { settled = value; });
  return { advanceTo, result, settled: () => settled };
}

const settleTurn = () => new Promise((resolve) => setImmediate(resolve));

test("Home keeps a close alive on each pending and removes the window when Browser reports terminal", async () => {
  const home = homeCloseHarness();
  for (let at = 10_000; at <= 60_000; at += 10_000) {
    home.advanceTo(at);
    home.result({});
  }
  home.advanceTo(61_000);
  home.result({ pageId: "page-exact", cleanupId: "cleanup-exact", reason: "cleanup_in_flight" });
  home.result({ state: "terminal", pageId: "page-exact", cleanupId: "cleanup-exact", terminalKind: "closed", reason: "" });
  await settleTurn();
  assert.equal(home.settled(), true);
});

test("Home gives up a close after 50 s without a pending from a hung frame", async () => {
  const home = homeCloseHarness();
  home.advanceTo(49_999);
  await settleTurn();
  assert.equal(home.settled(), null);
  home.advanceTo(50_000);
  await settleTurn();
  assert.equal(home.settled(), false);
});

test("Home stops extending at the cap and offers Retry", async () => {
  const home = homeCloseHarness();
  const cap = numericConstant(deskContentsSource, "CLOSE_MOST_MS");
  for (let at = 10_000; at < cap; at += 10_000) {
    home.advanceTo(at);
    home.result({});
  }
  await settleTurn();
  assert.equal(home.settled(), null);
  home.advanceTo(cap);
  await settleTurn();
  assert.equal(home.settled(), false);
});

test("Home's extension window and cap fit Browser's keep-alive and open deadline", () => {
  const idle = numericConstant(deskContentsSource, "CLOSE_MS");
  const cap = numericConstant(deskContentsSource, "CLOSE_MOST_MS");
  const { HOME_CLOSE_PENDING_NOTICE_MS, WINDOW_CLOSE_PROBE_TIMEOUT_MS, WINDOW_CLOSE_OPEN_POLL_MS, BROWSER_OPEN_POLL_TIMEOUT_MS } = closeTimingConstants;
  assert.ok(HOME_CLOSE_PENDING_NOTICE_MS + WINDOW_CLOSE_PROBE_TIMEOUT_MS + WINDOW_CLOSE_OPEN_POLL_MS < idle);
  assert.ok(cap > BROWSER_OPEN_POLL_TIMEOUT_MS + idle, "the cap covers the open deadline plus one close");
});

test("recoverable Runtime owner is closed exactly when no current page exists", async () => {
  const harness = createHarness({
    recoverable: true,
    outcome: {
      state: "terminal",
      page_id: "page-exact",
      generation: 0,
      terminal_kind: "already_absent",
    },
  });
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.closeCalls.length, 1);
  assert.equal(harness.closeCalls[0].candidate, harness.owner);
  assert.equal(harness.posted[0].message.state, "pending");
  assert.equal(harness.posted.at(-1).message.state, "terminal");
  assert.equal(harness.posted.at(-1).message.terminalKind, "already_absent");
  assert.equal(harness.posted.at(-1).message.cleanupId, "cleanup-exact");
});

test("source, token, instance, origin, type, and shape substitutions fail closed", async () => {
  const mutations = [
    (harness) => ({ source: {} }),
    () => ({ origin: "http://localhost:61180" }),
    (harness) => ({ data: { ...harness.request, homeToken: "wrong" } }),
    (harness) => ({ data: { ...harness.request, browserInstance: "browser:wrong" } }),
    (harness) => ({ data: { ...harness.request, type: "browser:close" } }),
    (harness) => ({ data: { ...harness.request, extra: true } }),
  ];
  for (const mutate of mutations) {
    const harness = createHarness({ outcome: { state: "terminal" } });
    const event = {
      origin: "null",
      source: harness.parent,
      data: harness.request,
      ...mutate(harness),
    };
    assert.equal(await harness.handle(event), false);
    assert.equal(harness.closeCalls.length, 0);
    assert.equal(harness.posted.length, 0);
  }
});

test("unexpected close errors return error receipts without implying terminal", async () => {
  const harness = createHarness({ closeError: new Error("boom") });
  await harness.handle({
    origin: "null",
    source: harness.parent,
    data: harness.request,
  });
  assert.equal(harness.posted[0].message.state, "pending");
  assert.equal(harness.posted.at(-1).message.state, "error");
  assert.equal(harness.posted.at(-1).message.terminalKind, "");
  assert.equal(harness.posted.at(-1).message.reason, "close_error");
});

test("iframe unload and refresh remain teardown-only", () => {
  const unloadBlock = extractFunction(browserSource, "releaseRuntimePageForUnload");
  assert.doesNotMatch(unloadBlock, /closeRuntimePage\s*\(/);
  assert.doesNotMatch(unloadBlock, /display_attach/);
  assert.doesNotMatch(unloadBlock, /prepareRecoverableDisplayAttach/);
  assert.doesNotMatch(unloadBlock, /startRecoverableDisplayAttach/);
  assert.doesNotMatch(browserSource, /prepareRecoverableDisplayAttach/);
  assert.match(browserSource, /function startRecoverableDisplayAttach/);
  assert.match(
    browserSource,
    /window\.addEventListener\("beforeunload", \(\) => \{\s*startRecoverableDisplayAttach\(\);\s*releaseRuntimePageForUnload\(\);\s*\}\);/,
  );
  assert.match(
    browserSource,
    /window\.addEventListener\("pagehide", \(event\) => \{/,
  );
});

const tick = () => new Promise((resolve) => setImmediate(resolve));

function browserNavigateReceiver() {
  const parent = { name: "home-desk" };
  const top = { name: "home-shell" };
  const context = {
    window: { parent, top },
    launchToken: "tok-1",
    HOME_GUI_OPAQUE_ORIGIN: "null",
    normalizeUrl,
  };
  vm.runInNewContext(
    `${extractFunction(browserSource, "hasExactMessageKeys")}\n${extractFunction(browserSource, "homeBrowserNavigateUrl")}\nglobalThis.receive = homeBrowserNavigateUrl;`,
    context,
  );
  const message = (overrides = {}) => ({ type: "elastos.browser.navigate/v1", homeToken: "tok-1", url: "https://example.org/", ...overrides });
  return { receive: context.receive, parent, top, message, context };
}

test("Browser accepts Home's navigate request only from its Home parent with its own token", () => {
  const { receive, parent, top, message, context } = browserNavigateReceiver();
  assert.equal(receive({ origin: "null", source: parent, data: message() }), "https://example.org/");
  assert.equal(receive({ origin: "null", source: top, data: message() }), "", "top");
  assert.equal(receive({ origin: "null", source: { name: "sibling" }, data: message() }), "", "sibling frame");
  assert.equal(receive({ origin: "http://127.0.0.1:61180", source: parent, data: message() }), "", "wrong origin");
  assert.equal(receive({ origin: "null", source: parent, data: message({ homeToken: "tok-2" }) }), "", "wrong token");
  assert.equal(receive({ origin: "null", source: parent, data: message({ homeToken: "" }) }), "", "empty token");
  assert.equal(receive({ origin: "null", source: parent, data: { ...message(), extra: 1 } }), "", "extra keys");
  for (const url of ["javascript:alert(1)", "file:///etc/passwd", "elastos://home", "", "   "]) {
    assert.equal(receive({ origin: "null", source: parent, data: message({ url }) }), "", url);
  }
  context.launchToken = "";
  assert.equal(receive({ origin: "null", source: parent, data: message({ homeToken: "" }) }), "", "no launch token");
});

test("Browser handles Home's navigate request before the top-level host guard", () => {
  const listener = browserSource.slice(browserSource.indexOf("const homeNavigateUrl = homeBrowserNavigateUrl(event);"));
  assert.ok(listener.indexOf("navigateAddress(homeNavigateUrl)") < listener.indexOf("event.source !== window.top"));
});
