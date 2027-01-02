// What Home's open page asks of Home while nobody touches it. The page runs with a clock of its own, so an hour is
// counted in requests and takes no hour. More requests than here cost a laptop its battery.
import { VIEW } from "./lib/home-desk-pretended.mjs";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import test from "node:test";
import { runInThisContext } from "node:vm";

const HOUR = 60 * 60 * 1000;
let now = 0;
const clock = Date.now;
Date.now = () => now;
const timers = new Map();
let nextTimer = 1;
const later = (callback, delay = 0, every = 0) => {
  timers.set(nextTimer, { callback, at: now + Number(delay || 0), every });
  return nextTimer++;
};
const settle = async () => { for (let turn = 0; turn < 12; turn += 1) await new Promise(resolve => setImmediate(resolve)); };
async function pass(ms) {
  const end = now + ms;
  await settle();
  for (let steps = 0; ; steps += 1) {
    assert(steps < 20_000, "the page goes on without a pause");
    const [id, timer] = [...timers].filter(([, one]) => one.at <= end).sort((a, b) => a[1].at - b[1].at)[0] || [];
    if (!timer) break;
    now = Math.max(now, timer.at);
    if (timer.every) timer.at = now + timer.every;
    else timers.delete(id);
    timer.callback();
    await settle();
  }
  now = end;
}

class FakeElement {
  constructor(selector = "") {
    Object.assign(this, { selector, children: [], dataset: {}, hidden: false, disabled: false, inert: false, open: false,
      textContent: "", title: "", className: "", attributes: new Map(), listeners: new Map(), tokens: new Set() });
    this.style = { setProperty() {}, removeProperty() {} };
    const { tokens } = this;
    this.classList = { add: (...all) => all.forEach(one => tokens.add(one)), remove: (...all) => all.forEach(one => tokens.delete(one)),
      contains: one => tokens.has(one), toggle: (one, on = !tokens.has(one)) => (on ? tokens.add(one) : tokens.delete(one), on) };
  }
  get src() { return this.attributes.get("src") || ""; }
  set src(value) { this.attributes.set("src", String(value)); }
  addEventListener(type, callback) { this.listeners.set(type, [...(this.listeners.get(type) || []), callback]); }
  appendChild(child) { this.children.push(child); return child; }
  append(child) { this.children.push(child); return child; }
  querySelector(selector) { return element(`${this.selector} ${selector}`); }
  querySelectorAll() { return []; }
  contains() { return false; }
  replaceChildren() { this.children = []; }
  remove() {}
  setAttribute(name, value) { this.attributes.set(name, String(value)); }
  getAttribute(name) { return this.attributes.get(name) || ""; }
  removeAttribute(name) { this.attributes.delete(name); }
  focus() {}
  close() { this.open = false; }
  showModal() { this.open = true; }
  getBoundingClientRect() { return { left: 0, top: 0, width: 1024, height: 768, right: 1024, bottom: 768 }; }
}
const elements = new Map();
const element = selector => elements.get(selector) || (elements.set(selector, new FakeElement(selector)), elements.get(selector));
const listeners = { window: new Map(), document: new Map() };
const listen = where => (type, callback) => listeners[where].set(type, [...(listeners[where].get(type) || []), callback]);
const fire = (where, event) => (listeners[where].get(event.type) || []).forEach(callback => callback(event));

globalThis.HTMLElement = FakeElement;
const newDocument = () => ({ hidden: false, activeElement: null, body: element("body"), documentElement: element("html"),
  getElementById: id => element(`#${id}`), addEventListener: listen("document"), createElement: tag => new FakeElement(tag),
  createElementNS: (_, tag) => new FakeElement(tag), createTextNode: text => Object.assign(new FakeElement("#text"), { textContent: String(text) }),
  querySelector: element, querySelectorAll: () => [] });
Object.defineProperty(globalThis, "navigator", { configurable: true, value: { credentials: { get: async () => null } } });
const streams = [];
class FakeEventSource {
  constructor() { this.listeners = new Map(); this.closed = false; streams.push(this); }
  addEventListener(type, callback) { this.listeners.set(type, callback); }
  close() { this.closed = true; }
  tell(kinds) {
    this.listeners.get("runtime-events")({ data: JSON.stringify({ schema: "elastos.home.events/v1", cursor: `v1:${now}`,
      events: kinds.map(kind => ({ kind, scope: kind.split(".")[1], at: 0 })) }) });
  }
}
const place = { href: "http://localhost:61180/apps/home/", origin: "http://localhost:61180", hostname: "localhost" };
globalThis.EventSource = FakeEventSource;
globalThis.location = place;
globalThis.window = { EventSource: FakeEventSource, location: place, navigator: globalThis.navigator, innerWidth: 1280,
  sessionStorage: { getItem: () => null }, localStorage: { getItem: () => null, removeItem() {}, setItem() {} },
  PublicKeyCredential: function PublicKeyCredential() {}, crypto: { randomUUID: () => "home-idle-requests" },
  matchMedia: () => ({ matches: false }), performance: { now: () => now }, addEventListener: listen("window"),
  dispatchEvent: event => (fire("window", event), true),
  setInterval: (callback, delay) => later(callback, delay, delay), clearInterval: id => timers.delete(id),
  setTimeout: (callback, delay) => later(callback, delay), clearTimeout: id => timers.delete(id) };

let requests = [], looks = [];
const asked = path => requests.filter(one => one === path).length;
let answers;
const newAnswers = () => ({
  "/api/apps/home/summary": { app: { id: "home", route: "/apps/home/" }, authority: { signed_in: true, proof_binding_id: "proof:passkey:host" },
    identity: { profile: { display_name: "Verified Person" } }, runtime: { version: "idle-test" }, targets: [{ target: "system" }],
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-desk", candidates: [{ name: "home-desk", launchable: true, title: "Home GUI" }] } },
  "/api/auth/passkey/status": { registered: true, guest_registration_enabled: false },
  "/api/auth/sessions/refresh": { home_token: "trusted-home-host-token" },
  "/api/apps/home/launch": VIEW,
  "/api/home/cli-mint/waiting": { schema: "elastos.home.cli-mint.waiting.result/v1", requests: [] },
  "/api/home/publisher-trust/waiting": { requests: [], trusted_publishers: [] },
});
globalThis.fetch = async (url, init) => {
  if (String(url).startsWith("/api/apps/home/summary")) looks.push(init?.headers?.["x-elastos-home-desktop"]);
  requests.push(String(url).split("?")[0]);
  const body = answers[String(url).split("?")[0]] || { ok: true };
  return { ok: true, status: 200, statusText: "OK", json: async () => body, text: async () => JSON.stringify(body) };
};

const MINT = "/api/home/cli-mint/waiting", TRUST = "/api/home/publisher-trust/waiting", SESSION = "/api/auth/passkeys";
const heard = [];
const stream = () => streams.at(-1);
const open = async () => { stream().listeners.get("open")(); await pass(3000); };
// Each case has a page of its own: modules that nobody ran before, a clock at nine, and no timer of another case.
let visit = 0;
const files = new URL("../capsules/home/browser/", import.meta.url).href;
const hooks = registerHooks({ resolve(name, about, next) {
  const found = next(name, about);
  if (!found.url.startsWith(files)) return found;
  const url = new URL(found.url);
  url.searchParams.set("visit", visit);
  return { ...found, url: url.href };
} });
let leave = () => {};
/** Home's open page, signed in, that listens to Home. */
async function openPage() {
  leave();
  visit += 1;
  now = Date.UTC(2026, 11, 24, 9);
  for (const old of [timers, elements, listeners.window, listeners.document]) old.clear();
  streams.length = requests.length = heard.length = looks.length = 0;
  answers = newAnswers();
  globalThis.document = newDocument();
  for (const id of ["#home-cli-mint-prompt", "#home-publisher-trust-prompt", "#home-clipboard-prompt", "#home-unlock",
    "#shell-host-recovery", "#home-publisher-trust-status"]) element(id).hidden = true;
  const { cancelHomeWalletSignin } = await import("../capsules/home/browser/shell-auth.js?v=home-sixth-1");
  leave = () => cancelHomeWalletSignin?.();
  await import("../capsules/home/browser/home-shell-host.js?v=home-sixth-1");
  await pass(3000);
  // A browser says that the desktop's page has come. The page's own requests wait for that.
  (element("#active-shell-frame").listeners.get("load") || []).forEach(callback => callback());
  await pass(3000);
  element("#active-shell-root").dataset.target = "home-gui";
  element("#active-shell-frame").contentWindow = { postMessage: message => heard.push(message) };
  assert.equal(streams.length, 1, "the page listens to Home");
  await open();
}
test.beforeEach(openPage);
test.after(() => {
  leave();
  hooks.deregister();
  Date.now = clock;
});

test("the page says with each look at Home which desktop it draws", async () => {
  // Without this Home takes it for a page from before an update, which knows the Desktop by another name.
  runInThisContext(readFileSync(new URL("../capsules/home/browser/home-boot-hint.js", import.meta.url), "utf8"));
  stream().tell(["home.summary.changed"]);
  await pass(3000);
  assert(looks.length >= 3, `looked ${looks.length} times`);
  assert.deepEqual([...new Set(looks)], ["home-desk"]);
});

test("an hour of an open page that hears from Home", async () => {
  requests = [];
  // The desktop looks at its windows each time a question of Home comes or goes. One that is away does not go again.
  const written = [], mint = element("#home-cli-mint-prompt");
  Object.defineProperty(mint, "hidden", { get: () => true, set: (now) => { written.push(now); } });
  await pass(HOUR);
  assert.deepEqual(written, [], "Home hides what is hidden");
  assert(asked(MINT) <= 121 && asked(TRUST) <= 121, `asked for questions ${asked(MINT)} and ${asked(TRUST)} times`);
  assert(asked(MINT) >= 100 && asked(TRUST) >= 100, "a lost word is made up for within half a minute");
  assert(asked(SESSION) >= 350, "the sign-in is checked as often as before");
  const all = requests.length;
  assert(all <= 640, `${all} requests in an hour in which nobody did anything`);
});

test("a question is asked for as soon as Home tells of it, and no app hears of it", async () => {
  requests = [];
  heard.length = 0;
  stream().tell(["home.prompts.changed", "people.changed"]);
  await settle();
  assert.deepEqual([asked(MINT), asked(TRUST)], [1, 1]);
  const kinds = heard.filter(one => one.type === "elastos:runtime-events").flatMap(one => one.events.map(event => event.kind));
  assert.deepEqual(kinds, ["people.changed"]);
});

test("a question on the screen is followed every two seconds", async () => {
  const mintPrompt = element("#home-cli-mint-prompt");
  await pass(5000);
  requests = [];
  mintPrompt.hidden = false;
  answers[MINT] = { ...answers[MINT], requests: [{ request_id: "a".repeat(32), status: "pending" }] };
  await pass(20_000);
  assert(asked(MINT) >= 9, `asked ${asked(MINT)} times in 20 seconds`);
  answers[MINT] = { ...answers[MINT], requests: [] };
  await pass(4000);
  assert.equal(mintPrompt.hidden, true, "it goes when it has ended");
});

test("a page that does not hear from Home asks as often as before", async () => {
  stream().onerror(new Error("lost"));
  requests = [];
  assert.equal(document.body.dataset.homeEvents, undefined);
  await pass(2000);
  assert(asked(MINT) >= 1 && asked(TRUST) >= 1);
});

test("a page that nobody sees asks for nothing and is told nothing", async () => {
  answers["/api/apps/home/events"] = { schema: "elastos.home.events/v1", cursor: "v1:home=1", events: [] };
  stream().onerror(new Error("lost"));
  await pass(60_000);
  await open();
  assert.equal(stream().closed, false);
  document.hidden = true;
  fire("document", { type: "visibilitychange" });
  stream().tell(["home.summary.changed"]);
  await pass(60_000);
  assert.equal(stream().closed, true, "Home need not look for a page that nobody sees");
  requests = [];
  const listened = streams.length;
  await pass(HOUR);
  assert.deepEqual([asked(MINT), asked(TRUST), asked(SESSION)], [0, 0, 0]);
  // The sign-in is renewed every ten minutes, so that it is still there when the person comes back.
  assert(requests.length <= 12, `${requests.length} requests of a hidden page: ${[...new Set(requests)]}`);
  // Home answers a page without a cursor with every kind of change. An open app hears of its own only.
  answers["/api/apps/home/events"].events = ["people.changed", "wallet.requests.changed", "inbox.changed"]
    .map(kind => ({ kind, scope: kind.split(".")[0], at: 0 }));
  heard.length = 0;
  document.hidden = false;
  fire("document", { type: "visibilitychange" });
  await pass(3000);
  assert.equal(streams.length, listened + 1, "shown again, the page listens again");
  assert(asked("/api/apps/home/summary") >= 1 && asked(MINT) >= 1 && asked(TRUST) >= 1, "and asks what it missed");
  const scopes = new Set(heard.filter(one => one.type === "elastos:runtime-events").flatMap(one => one.events.map(event => event.scope)));
  assert.deepEqual(["people", "wallet", "inbox"].filter(scope => !scopes.has(scope)), [], "an open app is not told what it missed");
});
