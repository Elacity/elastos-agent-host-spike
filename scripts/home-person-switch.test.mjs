// A Home tab whose signed-in person changed closes every open window and
// loads the new person's desktop. The summary refresh is the one path every
// tab takes after another tab signs in.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { registerHooks } from "node:module";
import { asWindow } from "../capsules/home/browser/home-screen-frames.js";
import { createHomeView, homeViewFacts } from "../capsules/home/browser/home-view-frame.js";
import { spoken } from "./words.mjs";
import { lateFile } from "../capsules/home/browser/home-later-part.js";
import { createHomeLinkStatus, LINK_RETRY_MS } from "../capsules/home/browser/home-link-status.js";

const homeOrigin = "https://home.fixture";
const hostURL = new URL("../capsules/home/browser/home-shell-host.js", import.meta.url);
const hostSource = spoken(readFileSync(hostURL, "utf8"));
const hostImports = [...hostSource.matchAll(/import\s*\{([^}]+)\}\s*from\s*["']([^"']+)["']/g)];
let fixtureNumber = 0;

function summaryFor(person) {
  return {
    authority: {
      signed_in: true,
      principal_id: person,
      session_id: `session:${person}`,
      proof_binding_id: `proof:${person}`,
    },
    active_shell: {
      active: "home-desk",
      candidates: [
        { name: "home-desk", launchable: true, title: "Desktop" },
        { name: "home-cli", launchable: true, title: "Terminal" },
      ],
    },
  };
}

function unsignedSummary() {
  return {
    authority: { signed_in: false },
    active_shell: {
      active: "home-desk",
      candidates: [
        { name: "home-desk", launchable: true, title: "Desktop" },
        { name: "home-cli", launchable: true, title: "Terminal" },
      ],
    },
  };
}

async function settled() {
  for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
}

// A line that was cut without a word: no answer and no error, until whoever asks gives up.
function neverAnswered(signal) {
  return new Promise((_, reject) => signal?.addEventListener("abort", () => reject(signal.reason), { once: true }));
}

/** A Home that answers until `cut`, and the page's real link to it. */
async function cutLine(more = {}) {
  const line = { cut: false, looks: 0, summary: summaryFor("alice"), link: null };
  const f = await fixture({
    fetchJson: async (url, { signal } = {}) => {
      if (url !== "/api/apps/home/summary") return {};
      line.looks += 1;
      return line.cut ? neverAnswered(signal) : line.summary;
    },
    createHomeLinkStatus: (options) => (line.link = createHomeLinkStatus(options)),
    ...more,
  });
  await settled();
  return { f, line };
}

async function fixture(overrides = {}) {
  const timers = new Map();
  const timerDelays = new Map();
  let next = 0;
  let launches = 0;
  let current = summaryFor("alice");
  let person = "alice";
  let token = "token:alice";
  let mintStops = 0;
  let mintStarts = 0;
  let hideUnlocks = 0;
  let walletCloses = 0;
  const sources = [];
  const frameLoads = [];
  const webAccess = {
    open: false,
    close(value) {
      this.open = false;
      this.returnValue = value;
    },
  };
  const shellState = {
    currentSummary: null,
    activeShellRootTarget: "",
    activeShellRootRoute: "",
    activeShellRootHomeToken: "",
    activeShellRootLaunchSeq: 0,
    pendingAppliedShellTarget: "",
    homeGuiMounted: false,
  };
  const frame = {
    hidden: true,
    title: "Active Home shell",
    src: "",
    dataset: { route: "" },
    contentWindow: { postMessage() {} },
    addEventListener(type, listener) { if (type === "load") frameLoads.push(listener); },
    getAttribute(name) { return name === "src" ? this.src : null; },
  };
  const root = { hidden: true, dataset: { target: "" } };
  const element = () => ({
    hidden: true, dataset: {}, style: {},
    setAttribute() {}, addEventListener() {}, close() {},
  });
  const v2Children = [];
  const v2Frame = {
    hidden: true,
    dataset: {},
    children: v2Children,
    ownerDocument: {
      activeElement: null,
      body: {},
      documentElement: {},
      createElement(tag) {
        return {
          tagName: String(tag).toUpperCase(),
          dataset: {},
          children: [],
          style: {},
          textContent: "",
          setAttribute() {},
          appendChild(child) { this.children.push(child); return child; },
        };
      },
      getElementById() { return v2Status; },
    },
    get firstChild() { return v2Children[0] || null; },
    setAttribute() {},
    removeAttribute() {},
    addEventListener() {},
    appendChild(child) {
      child.parentNode = v2Frame;
      v2Children.push(child);
      return child;
    },
    removeChild(child) {
      const index = v2Children.indexOf(child);
      if (index >= 0) v2Children.splice(index, 1);
      child.parentNode = null;
      return child;
    },
    replaceChildren(...nodes) {
      v2Children.length = 0;
      for (const node of nodes) v2Frame.appendChild(node);
    },
    querySelectorAll() { return []; },
  };
  const v2Close = {
    dataset: { framePart: "close" },
    addEventListener() {},
    focus() {},
  };
  v2Frame.appendChild(v2Close);
  const v2Status = { id: "home-v2-frame-status", textContent: "" };
  const home = {
    location: { origin: homeOrigin, href: homeOrigin },
    setTimeout(fn, delay) { timers.set(++next, fn); timerDelays.set(next, delay); return next; },
    clearTimeout(id) { timers.delete(id); timerDelays.delete(id); },
    setInterval() { return 1; },
    clearInterval() {},
    addEventListener(type, listener) {
      if (type === "message") this.message = listener;
    },
    localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
  };
  const clipboardHost = { handle: () => false, retireFrame() {}, resetFrame() {} };
  const dependencies = {
    shellState,
    activeShellFrame: frame,
    activeShellRoot: root,
    homeShellBootMask: element(),
    shellHostRecovery: element(),
    HOME_GUI_SHELL_ID: "home-gui",
    SYSTEM_APP_ID: "system",
    HOME_SHELL_HOST_ID: "home-shell-host",
    homeActiveShellName: (value) => (typeof value === "string" ? value.trim() : ""),
    hasHomeAuthorityToken: () => Boolean(token),
    getHomeAuthorityToken: () => token,
    clearHomeAuthorityToken: () => { token = ""; },
    fetchJson: overrides.fetchJson || (async (url) => {
      if (url === "/api/apps/home/summary") return current;
      return {};
    }),
    createHomeBackgroundImageReader: () => null,
    createHomeAuthorityCheck: () => () => true,
    startHomeFrame() {}, createHomeView, homeViewFacts, asWindow,
    HOME_DESK_SHELL_ID: "home-desk",
    createHomeDesk: () => ({ hide() {}, message: () => false,
      launch: async () => ({ ...await launchHomeTarget("home-gui"), shown() {} }) }),
    createAppQuestion: () => ({ start() {} }),
    targetById: () => null,
    shellHostRecoveryHomeButton: null,
    shellHostRecoveryTerminalButton: null, shellHostRecoverySystemButton: null,
    shellHostRecoveryReloadButton: null,
    shellHostRecoverySignOutButton: null,
    createHomeClipboardPrompt: () => ({}),
    createHomeClipboardHost: () => clipboardHost,
    createHomeExternalLinkPrompt: () => ({ retire() {}, transfer() {}, clear() {} }),
    createLaterPart: () => ({ retire() {}, transfer() {}, close() {}, ask() {}, shown: false }), lateFile, styleSheet: async () => {},
    LINK_RETRY_MS,
    createHomeLinkStatus: overrides.createHomeLinkStatus
      || (() => ({ replay() {}, reachable: () => true, reportSuccess() {}, reportFailure: () => false })),
    createHomeAway: () => ({ seen() {}, linkChanged() {}, leaves() {}, notOpened() {} }),
    clearOlderWorkers: async () => {},
    keepAwayPage: async () => false,
    isGatewayUnreachable: () => false,
    lookForHome: async () => "home",
    bindKeyboardInsetRelay() {},
    bindHomeUnlock() {},
    hideHomeUnlock() { hideUnlocks += 1; },
    releaseHomeUnlock() {},
    rememberPerson() {},
    showHomeUnlock: async () => {},
    handleHomeWalletConnectorEffect: () => false,
    isHomeAuthError: () => false,
    homeSignInRanOut: () => false, homeSignsOut: false,
    refreshHomeSession: overrides.refreshHomeSession || (async () => {
      token = `token:${person}`;
      return {
        home_token: token,
        principal_id: person,
        session_id: `session:${person}`,
      };
    }),
    startHomeCliMintWatch: () => { mintStarts += 1; },
    stopHomeCliMintWatch: () => { mintStops += 1; },
    closeWalletSignin: () => { walletCloses += 1; },
    dropRecovery() {},
    abortHomeLock() {},
    abortHomeSessionRefresh() {},
    renewHomeLockAbort() {},
    homeLockSignal: () => undefined,
  };
  home.EventSource = class FakeEventSource {
    constructor() {
      this.closed = false;
      sources.push(this);
    }
    addEventListener() {}
    close() { this.closed = true; }
  };
  globalThis.EventSource = home.EventSource;
  globalThis.window = home;
  globalThis.document = {
    hidden: false,
    body: { dataset: { homeAuthority: "signed" } },
    documentElement: { dataset: {} },
    querySelector: (selector) => (selector === "#home-web-access" ? webAccess : element()),
    querySelectorAll: () => [],
    getElementById: (id) => {
      if (id === "home-v2-frame") return v2Frame;
      if (id === "home-v2-frame-status") return v2Status;
      return null;
    },
    addEventListener() {},
  };
  globalThis.localStorage = home.localStorage;
  globalThis.__homePersonSwitchDependencies = dependencies;
  const launchHomeTarget = async (requested) => {
    if (token !== `token:${person}`) {
      const error = new Error("conflicting Home launch-token authorities");
      error.status = 403;
      throw error;
    }
    launches += 1;
    const route = `/apps/${requested}/#home_token=shell-${launches}`;
    frame.src = route;
    frame.dataset.route = route;
    return { target: requested, attach_kind: "iframe", expires_at: 120, route };
  };
  globalThis.__homePersonSwitchLaunch = launchHomeTarget;
  const url = `${hostURL.href}?person-switch=${++fixtureNumber}`;
  const hooks = registerHooks({
    resolve(specifier, options, nextResolve) {
      // The words of the page are its own; nothing stands in for them.
      if (options.parentURL === url && specifier !== "./words.js") {
        const declaration = hostImports.find((match) => match[2] === specifier);
        assert.ok(declaration, `unexpected host dependency: ${specifier}`);
        const exports = declaration[1].split(",").map((name) => name.trim()).filter(Boolean).map((name) =>
          `export const ${name} = Object.hasOwn(globalThis.__homePersonSwitchDependencies, ${JSON.stringify(name)})
            ? globalThis.__homePersonSwitchDependencies[${JSON.stringify(name)}]
            : (() => { throw new Error("Unexpected dependency: ${name}"); });`).join("\n");
        return { shortCircuit: true, url: `data:text/javascript,${encodeURIComponent(exports)}#${fixtureNumber}` };
      }
      return nextResolve(specifier, options);
    },
    load(moduleURL, options, nextLoad) {
      const loaded = nextLoad(moduleURL, options);
      if (moduleURL !== url) return loaded;
      return {
        ...loaded,
        source: `${loaded.source}
        launchHomeTarget = globalThis.__homePersonSwitchLaunch;
        export { launchedAppContexts, refreshShellSummary, enterHostAuthGate, keepChatDrafts, chatTextLeft,
          refreshSignedHomeSession, requestShellSummaryRefresh };
        export function configureFixture(overrides) {
          launchHomeTarget = overrides.launchHomeTarget;
        }
      `,
      };
    },
  });
  let api;
  try { api = await import(url); }
  finally {
    hooks.deregister();
    delete globalThis.__homePersonSwitchDependencies;
    delete globalThis.__homePersonSwitchLaunch;
  }
  api.configureFixture({ launchHomeTarget });
  return {
    api,
    frame,
    frames: api.launchedAppContexts,
    launches: () => launches,
    sources,
    webAccess,
    mintStops: () => mintStops,
    mintStarts: () => mintStarts,
    hideUnlocks: () => hideUnlocks,
    walletCloses: () => walletCloses,
    token: () => token,
    recovery: dependencies.shellHostRecovery,
    v2Frame,
    v2Close,
    shellState,
    setToken(next) {
      token = next;
    },
    setPerson(next) {
      person = next;
      current = summaryFor(next);
    },
    setDesktop(desktop) {
      current = { ...summaryFor(person), desktop_objects: desktop };
    },
    timerDelays: () => [...timerDelays.values()],
    async pass(delay) {
      for (const [id, fn] of [...timers]) {
        if (!timers.has(id) || timerDelays.get(id) !== delay) continue;
        timers.delete(id); timerDelays.delete(id);
        fn();
      }
      await settled();
    },
    async shellLoaded() {
      for (const listener of frameLoads.splice(0)) listener();
      await settled();
    },
    personName() {
      return person;
    },
    setUnsigned() {
      current = unsignedSummary();
    },
    refreshHomeSession: (...args) => dependencies.refreshHomeSession(...args),
  };
}

test("a tab whose signed-in person changed closes open windows and loads the new desktop", async () => {
  const f = await fixture();
  await f.api.refreshShellSummary();
  assert.equal(f.launches(), 1);
  f.frames.set("alice-library", {
    targetId: "library",
    source: { postMessage() {} },
    origin: "null",
    expiresAt: Date.now() + 60_000,
  });
  const aliceRoute = f.frame.dataset.route;
  f.setPerson("bob");
  await f.api.refreshShellSummary();
  assert.equal(f.frames.has("alice-library"), false, "Alice's open window stays closed");
  assert.equal(f.launches(), 2, "the desktop loads again for the new person");
  assert.notEqual(f.frame.dataset.route, aliceRoute);
});

for (const next of ["alice", "bob"]) {
  test(`a new session for ${next} starts without Alice's Chat drafts or a lost-text warning`, async () => {
    const f = await fixture();
    await readyAlice(f);
    f.api.keepChatDrafts("alice", { closed: true }, [[null, "Unsent"]]);
    f.setToken("");
    await f.api.refreshShellSummary();
    assert.equal(f.api.chatTextLeft(), true, "refreshing the same session keeps the draft");

    f.shellState.currentSummary.authority.session_id = "previous-session";
    f.setPerson(next);
    await f.api.refreshShellSummary();
    const warning = f.api.chatTextLeft();
    const replies = [];
    f.api.keepChatDrafts(next, { postMessage: ({ drafts }) => replies.push(drafts) }, null);
    assert.deepEqual({ warning, replies }, { warning: false, replies: [[]] });
  });
}

test("Home declines a wallet question withdrawn while its text is loading", async () => {
  const reading = Promise.withResolvers();
  const text = Promise.withResolvers();
  const answers = [];
  const f = await fixture({ fetchJson: async (url, init) => {
    if (url === "/api/apps/home/wallet-question") {
      reading.resolve();
      return text.promise;
    }
    if (url === "/api/apps/home/wallet-question/answer") answers.push(JSON.parse(init.body));
    return summaryFor("alice");
  } });
  await readyAlice(f);
  const shown = [];
  document.createElement = () => ({
    setAttribute() {}, addEventListener() {}, append() {}, focus() {},
    showModal() { this.open = true; shown.push(this); },
    replaceChildren() {}, close() { this.open = false; }, remove() {},
  });
  document.body.append = () => {};
  const replies = [];
  const source = { postMessage: (reply) => replies.push(reply) };
  const number = "a".repeat(32);
  f.frames.set("wallet", { targetId: "wallet", origin: "null", source });
  const send = (data) => window.message({ origin: "null", source, data: { homeToken: "wallet", number, ...data } });
  send({ type: "elastos.home.wallet-question.request/v1", requestId: "one" });
  await reading.promise;
  send({ type: "elastos.home.wallet-question.request/v1", requestId: "repeat" });
  send({ type: "elastos.home.wallet-question.end/v1" });
  await new Promise((resolve) => setImmediate(resolve));
  text.resolve({ title: "Continue?", parts: [], yes: "Continue" });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(shown.length, 0);
  assert.deepEqual(answers, [{ number, yes: false }]);
  assert.deepEqual(replies, ["one", "repeat"].map((requestId) => ({ type: "elastos.home.wallet-question.result/v1", requestId })));

  const next = "b".repeat(32);
  send({ type: "elastos.home.wallet-question.request/v1", number: next, requestId: "two" });
  await new Promise((resolve) => setImmediate(resolve));
  send({ type: "elastos.home.wallet-question.end/v1" });
  assert.equal(shown.length, 1);
  assert.equal(shown[0].open, true, "the previous number cannot close the new question");
  send({ type: "elastos.home.wallet-question.end/v1", number: next });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(shown[0].open, false);
  assert.deepEqual(answers, [{ number, yes: false }, { number: next, yes: false }]);
  assert.deepEqual(replies[2], { type: "elastos.home.wallet-question.result/v1", requestId: "two" });
});

test("a Desktop that Home could not read yet keeps its files, and the page asks again", async () => {
  const file = { uri: "localhost://Users/alice/Desktop/photo.jpg", name: "photo.jpg", kind: "file" };
  const f = await fixture();
  const shown = () => f.shellState.currentSummary.desktop_objects;
  const asksAgain = () => f.timerDelays().includes(5_000);
  f.setDesktop({ objects: [file], stale: false, error: null });
  await f.api.refreshShellSummary();
  assert.deepEqual([shown().objects, asksAgain()], [[file], false]);

  f.setDesktop({ objects: [], stale: true, error: null });
  await f.api.refreshShellSummary();
  assert.deepEqual([shown().objects, shown().stale, asksAgain()], [[file], true, true]);

  // Another person never sees them.
  f.setPerson("bob");
  f.setDesktop({ objects: [], stale: true, error: null });
  await f.api.refreshShellSummary();
  assert.deepEqual(shown().objects, []);

  f.setDesktop({ objects: [], stale: false, error: null });
  await f.api.refreshShellSummary();
  assert.deepEqual([shown().objects, shown().stale], [[], false]);
});

test("a tab whose signed-in person is unchanged keeps its open windows", async () => {
  const f = await fixture();
  await f.api.refreshShellSummary();
  f.frames.set("alice-library", {
    targetId: "library",
    source: { postMessage() {} },
    origin: "null",
    expiresAt: Date.now() + 60_000,
  });
  const aliceRoute = f.frame.dataset.route;
  await f.api.refreshShellSummary();
  assert.equal(f.frames.has("alice-library"), true);
  assert.equal(f.launches(), 1);
  assert.equal(f.frame.dataset.route, aliceRoute);
});

test("a person switch refreshes the Home token before the desktop launch", async () => {
  const f = await fixture();
  await f.api.refreshShellSummary();
  assert.equal(f.token(), "token:alice");
  f.webAccess.open = true;
  const aliceSource = f.sources.at(-1);
  f.setPerson("bob");
  await f.api.refreshShellSummary();
  assert.equal(f.token(), "token:bob", "Bob's tab holds Bob's Home token");
  assert.equal(f.launches(), 2, "the desktop loads again for the new person");
  assert.equal(f.webAccess.open, false, "Alice's web-access sheet closes");
  assert.equal(aliceSource?.closed, true, "Alice's event stream closes");
  assert.equal(f.sources.length >= 2, true, "Bob's event stream starts");
  assert.equal(f.mintStops() >= 1, true, "Alice's terminal watch stops");
  assert.equal(f.mintStarts() >= 1, true, "Bob's terminal watch starts");
});

test("a person switch hides leftover recovery and loads the new desktop", async () => {
  const f = await fixture();
  await f.api.refreshShellSummary();
  await Promise.resolve();
  await f.api.refreshShellSummary();
  const launchesBefore = f.launches();
  f.shellState.activeShellRootRoute = "";
  f.shellState.pendingAppliedShellTarget = "home-cli";
  f.recovery.hidden = false;
  f.recovery.dataset.target = "home-gui";
  f.setPerson("bob");
  await f.api.refreshShellSummary();
  assert.equal(f.recovery.hidden, true, "Alice's recovery screen stays hidden for Bob");
  assert.equal(f.shellState.pendingAppliedShellTarget, "", "Alice's pending shell switch is cleared");
  assert.equal(f.launches(), launchesBefore + 1, "the desktop loads again for the new person");
  assert.match(f.frame.dataset.route, /home-gui/, "Bob lands on the desktop");
  assert.equal(f.token(), "token:bob");
});

test("two summary refreshes during a person switch keep Bob on the desktop", async () => {
  let releaseRefresh;
  let refreshEntered;
  const entered = new Promise((resolve) => {
    refreshEntered = resolve;
  });
  const held = new Promise((resolve) => {
    releaseRefresh = resolve;
  });
  let current = summaryFor("alice");
  let person = "alice";
  const f = await fixture({
    fetchJson: async (url) => {
      if (url === "/api/apps/home/summary") {
        await Promise.resolve();
        return current;
      }
      return {};
    },
    refreshHomeSession: async () => {
      refreshEntered();
      await held;
      f.setToken(`token:${person}`);
      return {
        home_token: `token:${person}`,
        principal_id: person,
        session_id: `session:${person}`,
      };
    },
  });
  await f.api.refreshShellSummary();
  person = "bob";
  current = summaryFor("bob");
  f.setPerson("bob");
  const first = f.api.refreshShellSummary();
  await entered;
  const second = f.api.refreshShellSummary();
  releaseRefresh();
  await Promise.all([first, second]);
  assert.equal(f.token(), "token:bob", "Bob's tab holds Bob's Home token");
  assert.equal(f.launches(), 2, "the desktop loads again for the new person");
  assert.equal(f.recovery.hidden, true);
});

function frameText(node) {
  if (!node) return "";
  const own = typeof node.textContent === "string" ? node.textContent : "";
  const kids = Array.isArray(node.children) ? node.children.map(frameText).join("") : "";
  return own + kids;
}

test("a person switch clears the previous person's Bus v2 document", async () => {
  const revoked = [];
  const originalRevoke = URL.revokeObjectURL;
  URL.revokeObjectURL = (url) => {
    revoked.push(url);
  };
  try {
    const f = await fixture();
    await f.api.refreshShellSummary();
    await Promise.resolve();
    const heading = { dataset: { framePart: "heading" }, textContent: "Documents", children: [] };
    const picture = {
      dataset: {},
      children: [],
      src: "blob:alice-picture",
      getAttribute(name) { return name === "src" ? this.src : null; },
    };
    const body = {
      dataset: { framePart: "body" },
      textContent: "Alice secret notes",
      children: [picture],
    };
    f.v2Frame.hidden = false;
    f.v2Frame.dataset.app = "documents";
    f.v2Frame.dataset.title = "Documents";
    f.v2Frame.replaceChildren(f.v2Close, heading, body);
    f.setPerson("bob");
    await f.api.refreshShellSummary();
    assert.equal(f.v2Frame.hidden, true, "Bob does not inherit Alice's open Bus v2 frame");
    assert.equal(
      frameText(f.v2Frame).includes("Alice secret notes"),
      false,
      "Alice's rendered Bus v2 document leaves the frame",
    );
    assert.equal(f.v2Frame.children.includes(f.v2Close), true, "Home's Close control stays");
    assert.equal(f.v2Frame.dataset.app, undefined);
    assert.deepEqual(revoked, ["blob:alice-picture"]);
  } finally {
    URL.revokeObjectURL = originalRevoke;
  }
});

async function readyAlice(f) {
  await f.api.refreshShellSummary();
  await Promise.resolve();
  await f.api.refreshShellSummary();
}

test("an unsigned summary closes Alice's host prompts before Bob signs in", async () => {
  const f = await fixture();
  await readyAlice(f);
  f.webAccess.open = true;
  f.shellState.pendingAppliedShellTarget = "home-cli";
  const mintStopsBefore = f.mintStops();
  f.setUnsigned();
  await f.api.refreshShellSummary();
  assert.equal(f.webAccess.open, false, "Alice's web-access sheet closes while signed out");
  assert.equal(f.mintStops() > mintStopsBefore, true, "Alice's terminal watch stops while signed out");
  assert.equal(f.shellState.pendingAppliedShellTarget, "", "Alice's pending shell switch is cleared");
});

test("Bob recovers after this tab stored an unsigned summary", async () => {
  const f = await fixture();
  await readyAlice(f);
  f.webAccess.open = true;
  f.setUnsigned();
  await f.api.refreshShellSummary();
  const launchesBefore = f.launches();
  const hideBefore = f.hideUnlocks();
  const mintStartsBefore = f.mintStarts();
  f.setPerson("bob");
  await f.api.refreshShellSummary();
  assert.equal(f.token(), "token:bob", "Bob's tab holds Bob's Home token");
  assert.equal(f.launches(), launchesBefore + 1, "the desktop loads again for Bob");
  assert.equal(f.recovery.hidden, true, "Bob's desktop is not left on the recovery screen");
  assert.equal(f.hideUnlocks() > hideBefore, true, "the lock overlay leaves Bob's desktop");
  assert.equal(f.mintStarts() > mintStartsBefore, true, "Bob's terminal watch starts");
  assert.equal(f.webAccess.open, false, "Alice's web-access sheet stays closed");
});

test("a stale session refresh cannot reinstall the previous person", async () => {
  let releaseRefresh;
  const held = new Promise((resolve) => {
    releaseRefresh = resolve;
  });
  let holdStale = false;
  let inFlight = null;
  let seq = 0;
  let currentPerson = "alice";
  let freshCalled = false;
  const fixtureRef = { current: null };
  const f = await fixture({
    refreshHomeSession: (options = {}) => {
      if (!options.fresh && inFlight) return inFlight;
      if (options.fresh) freshCalled = true;
      const mySeq = ++seq;
      const startedPerson = currentPerson;
      inFlight = (async () => {
        if (holdStale && !options.fresh) await held;
        if (mySeq !== seq) {
          return {
            home_token: `token:${startedPerson}`,
            principal_id: startedPerson,
            session_id: `session:${startedPerson}`,
          };
        }
        fixtureRef.current?.setToken(`token:${startedPerson}`);
        return {
          home_token: `token:${startedPerson}`,
          principal_id: startedPerson,
          session_id: `session:${startedPerson}`,
        };
      })().finally(() => {
        if (mySeq === seq) inFlight = null;
      });
      return inFlight;
    },
  });
  fixtureRef.current = f;
  await f.api.refreshShellSummary();
  holdStale = true;
  const stale = f.refreshHomeSession();
  currentPerson = "bob";
  f.setPerson("bob");
  const switched = f.api.refreshShellSummary();
  try {
    for (let i = 0; i < 20; i += 1) await Promise.resolve();
    assert.equal(freshCalled, true, "the person switch starts a fresh session refresh");
    releaseRefresh();
    await Promise.all([stale, switched]);
    assert.equal(f.token(), "token:bob", "Bob's tab holds Bob's Home token");
    assert.equal(f.launches(), 2, "the desktop loads again for the new person");
    assert.equal(document.body.dataset.homeAuthority, "signed");
  } finally {
    releaseRefresh();
    await Promise.allSettled([stale, switched]);
  }
});

test("a refresh for the previous person shows the sign-in gate", async () => {
  const fixtureRef = { current: null };
  const f = await fixture({
    refreshHomeSession: async () => {
      fixtureRef.current?.setToken("token:alice");
      return {
        home_token: "token:alice",
        principal_id: "alice",
        session_id: "session:alice",
      };
    },
  });
  fixtureRef.current = f;
  await f.api.refreshShellSummary();
  const launchesBefore = f.launches();
  f.setPerson("bob");
  await f.api.refreshShellSummary();
  assert.equal(f.launches(), launchesBefore, "the previous person's desktop stays closed");
  assert.equal(document.body.dataset.homeAuthority, "unsigned", "Home asks for sign-in");
  assert.equal(f.token(), "", "the previous person's token is cleared");
});

test("the lock overlay leaves after another tab signs Bob in", async () => {
  const f = await fixture();
  await readyAlice(f);
  f.webAccess.open = true;
  f.shellState.pendingAppliedShellTarget = "home-cli";
  const mintStopsBefore = f.mintStops();
  f.api.enterHostAuthGate();
  f.setToken("");
  assert.equal(f.webAccess.open, false, "the sign-in gate closes Alice's web-access sheet");
  assert.equal(f.mintStops() > mintStopsBefore, true, "the sign-in gate stops Alice's terminal watch");
  assert.equal(f.shellState.pendingAppliedShellTarget, "", "the sign-in gate clears Alice's pending shell");
  const launchesBefore = f.launches();
  const hideBefore = f.hideUnlocks();
  f.setPerson("bob");
  await f.api.refreshShellSummary();
  assert.equal(f.token(), "token:bob", "Bob's tab holds Bob's Home token");
  assert.equal(f.hideUnlocks() > hideBefore, true, "the lock overlay leaves Bob's desktop");
  assert.equal(f.launches(), launchesBefore + 1, "the desktop loads again for Bob");
  assert.equal(f.recovery.hidden, true, "Bob's desktop is not left on the recovery screen");
});

test("a person switch closes the wallet sign-in sheet", async () => {
  const f = await fixture();
  await readyAlice(f);
  const closesBefore = f.walletCloses();
  f.setPerson("bob");
  await f.api.refreshShellSummary();
  assert.equal(f.walletCloses() > closesBefore, true, "Alice's wallet sheet closes for Bob");
  assert.equal(f.token(), "token:bob");
});

test("the sign-in gate closes the wallet sheet and clears the Home token", async () => {
  const f = await fixture();
  await readyAlice(f);
  const closesBefore = f.walletCloses();
  f.api.enterHostAuthGate();
  assert.equal(f.walletCloses() > closesBefore, true, "the sign-in gate closes the wallet sheet");
  assert.equal(f.token(), "", "the sign-in gate clears the Home token");
});

test("a signed-in tab with no Home token refreshes the session", async () => {
  const f = await fixture();
  await f.api.refreshShellSummary();
  f.setToken("");
  await f.api.refreshShellSummary();
  assert.equal(f.token(), "token:alice", "a missing Home token is refreshed");
});

test("a timed-out person switch still refreshes Bob on the next summary", async () => {
  let failOnce = false;
  const fixtureRef = { current: null };
  const f = await fixture({
    refreshHomeSession: async () => {
      if (failOnce) {
        failOnce = false;
        const error = new Error("Home session refresh timed out.");
        error.name = "TimeoutError";
        throw error;
      }
      const name = fixtureRef.current ? fixtureRef.current.personName() : "alice";
      if (fixtureRef.current) fixtureRef.current.setToken(`token:${name}`);
      return {
        home_token: `token:${name}`,
        principal_id: name,
        session_id: `session:${name}`,
      };
    },
  });
  fixtureRef.current = f;
  await f.api.refreshShellSummary();
  f.setPerson("bob");
  failOnce = true;
  await assert.rejects(() => f.api.refreshShellSummary());
  assert.equal(
    f.shellState.currentSummary.authority.principal_id,
    "alice",
    "a timed-out switch keeps Alice as the stored person so the retry still switches",
  );
  await f.api.refreshShellSummary();
  assert.equal(f.token(), "token:bob", "Bob's tab holds Bob's Home token after the retry");
  assert.equal(f.launches() >= 2, true, "the desktop loads again for Bob after the retry");
});

test("a look at Home that hangs ends, and the next one brings what is new", async () => {
  const { f, line } = await cutLine();
  await f.api.refreshShellSummary();
  line.cut = true;
  const hangs = f.api.refreshShellSummary().catch((error) => error.name);
  await settled();
  line.cut = false;
  line.summary = { ...summaryFor("alice"), targets: [{ target: "new-app" }] };
  let next = "waits";
  void f.api.refreshShellSummary().then(() => { next = "drawn"; });
  await f.pass(10_000);
  assert.deepEqual([await Promise.race([hangs, "hangs"]), next], ["TimeoutError", "drawn"]);
  assert.equal(f.shellState.currentSummary.targets[0].target, "new-app");
});

test("a look that hung is made again, also when another question was answered meanwhile", async () => {
  const { f, line } = await cutLine();
  await f.api.refreshShellSummary();
  line.cut = true;
  f.api.requestShellSummaryRefresh({ delay: 0 });
  await f.pass(0);
  const before = line.looks;
  await f.pass(10_000);
  assert.equal(line.link.reachable(), false, "the page says that Home does not answer");
  line.cut = false;
  line.link.reportSuccess();
  await f.pass(LINK_RETRY_MS);
  await f.pass(0);
  assert.equal(line.looks, before + 1);
  assert.equal(line.link.reachable(), true);
});

test("a renewal of the sign-in that hangs ends, and the page looks at Home again", async () => {
  let cut = false;
  const { f, line } = await cutLine({ refreshHomeSession: ({ signal } = {}) => cut
    ? neverAnswered(signal)
    : Promise.resolve({ home_token: "token:alice", principal_id: "alice", session_id: "session:alice" }) });
  await f.api.refreshShellSummary();
  cut = true;
  let ended = false;
  void f.api.refreshSignedHomeSession().then(() => { ended = true; });
  await f.pass(10_000);
  assert.equal(ended, true);
  assert.equal(line.link.reachable(), false);
  const before = line.looks;
  await f.pass(LINK_RETRY_MS);
  await f.pass(0);
  assert.equal(line.looks, before + 1);
});

test("a Home that is slow right after it opened is not one that did not open", async () => {
  const { f, line } = await cutLine();
  line.cut = true;
  const before = line.looks;
  await f.shellLoaded();
  assert.equal(line.looks, before + 1, "the second look of the start");
  await f.pass(10_000);
  assert.equal(f.recovery.hidden, true);
  assert.equal(line.link.reachable(), false);
});
