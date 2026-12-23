// A Home tab whose signed-in person changed closes every open window and
// loads the new person's desktop. The summary refresh is the one path every
// tab takes after another tab signs in.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { registerHooks } from "node:module";

const homeOrigin = "https://home.fixture";
const hostURL = new URL("../capsules/home/browser/home-shell-host.js", import.meta.url);
const hostSource = readFileSync(hostURL, "utf8");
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
      active: "home-gui",
      candidates: [{ name: "home-gui", launchable: true, title: "Desktop" }],
    },
  };
}

async function fixture() {
  const timers = new Map();
  let next = 0;
  let launches = 0;
  let current = summaryFor("alice");
  let person = "alice";
  let token = "token:alice";
  let mintStops = 0;
  let mintStarts = 0;
  const sources = [];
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
    addEventListener() {},
    getAttribute(name) { return name === "src" ? this.src : null; },
  };
  const root = { hidden: true, dataset: { target: "" } };
  const element = () => ({
    hidden: true, dataset: {}, style: {},
    setAttribute() {}, addEventListener() {}, close() {},
  });
  const home = {
    location: { origin: homeOrigin, href: homeOrigin },
    setTimeout(fn) { timers.set(++next, fn); return next; },
    clearTimeout(id) { timers.delete(id); },
    setInterval() { return 1; },
    clearInterval() {},
    addEventListener() {},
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
    fetchJson: async (url) => {
      if (url === "/api/apps/home/summary") return current;
      return {};
    },
    createHomeBackgroundImageReader: () => null,
    createHomeAuthorityCheck: () => () => true,
    targetById: () => null,
    shellHostRecoveryHomeButton: null,
    shellHostRecoveryReloadButton: null,
    shellHostRecoverySignOutButton: null,
    createHomeClipboardPrompt: () => ({}),
    createHomeClipboardHost: () => clipboardHost,
    createHomeExternalLinkPrompt: () => ({ retire() {}, transfer() {}, clear() {} }),
    createHomeLinkStatus: () => ({ replay() {}, reportSuccess() {}, reportFailure: () => false }),
    bindKeyboardInsetRelay() {},
    bindHomeUnlock() {},
    hideHomeUnlock() {},
    handleHomeWalletConnectorEffect: () => false,
    handleWalletAppUse: () => false,
    retireWalletAppUse() {},
    isHomeAuthError: () => false,
    refreshHomeSession: async () => {
      token = `token:${person}`;
      return { home_token: token };
    },
    startHomeCliMintWatch: () => { mintStarts += 1; },
    stopHomeCliMintWatch: () => { mintStops += 1; },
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
    getElementById: () => null,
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
      if (options.parentURL === url) {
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
        export { launchedAppContexts, refreshShellSummary };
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
    token: () => token,
    setPerson(next) {
      person = next;
      current = summaryFor(next);
    },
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
