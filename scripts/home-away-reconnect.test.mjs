// A fast restart that never drops the link still forgets Home's last word.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { CARD_AFTER_MS, createHomeAway, createHomeLinkStatus } from "../capsules/home/browser/home-link-status.js";

const host = readFileSync(new URL("../capsules/home/browser/home-shell-host.js", import.meta.url), "utf8");

function functionSource(name) {
  const start = host.indexOf(`function ${name}(`);
  assert.ok(start >= 0, name);
  const from = host.slice(start - 6, start) === "async " ? start - 6 : start;
  let depth = 0;
  for (let i = host.indexOf("{", start); i < host.length; i += 1) {
    if (host[i] === "{") depth += 1;
    if (host[i] === "}") {
      depth -= 1;
      if (depth === 0) return host.slice(from, i + 1);
    }
  }
  throw new Error(name);
}

class Part {
  constructor(tag) {
    Object.assign(this, { tag, className: "", hidden: false, dataset: {}, parts: [], attributes: {}, text: "", presses: [] });
  }
  append(...parts) { this.parts.push(...parts); }
  replaceChildren(...parts) { this.parts = parts; }
  get firstChild() { return this.parts[0]; }
  setAttribute(name, value) { this.attributes[name] = value; }
  addEventListener(type, press) { if (type === "click") this.presses.push(press); }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text; }
  all() { return [this, ...this.parts.flatMap((part) => part instanceof Part ? part.all() : [])]; }
  querySelector(name) { return this.all().find((part) => ` ${part.className} `.includes(` ${name.slice(1)} `)) ?? null; }
}

function page() {
  const document = { createElement: (tag) => new Part(tag), createElementNS: (_space, tag) => new Part(tag) };
  const root = new Part("body");
  const timers = new Map();
  let clock = Date.now();
  let next = 0;
  const away = createHomeAway({
    view: {
      document,
      matchMedia: () => ({ matches: true }),
      screen: { width: 390, height: 844 },
      location: { hostname: "home.example.com", pathname: "/home/" },
      navigator: { onLine: true },
    },
    root: () => root,
    storage: () => ({ getItem: () => null, setItem() {} }),
    look: async () => "",
    reopen() {},
    now: () => clock,
    setTimer: (callback, ms) => { timers.set(++next, { callback, due: clock + ms }); return next; },
    clearTimer: (timer) => timers.delete(timer),
  });
  return {
    away,
    layer: () => root.querySelector(".home-away"),
    async pass(ms) {
      const end = clock + ms;
      for (;;) {
        const due = [...timers].filter(([, timer]) => timer.due <= end).sort((a, b) => a[1].due - b[1].due)[0];
        if (!due) break;
        timers.delete(due[0]);
        clock = due[1].due;
        await due[1].callback();
      }
      clock = end;
    },
  };
}

function reconnectFixture() {
  const open = page();
  const summary = { authority: { signed_in: true } };
  const context = vm.createContext({
    homeAway: open.away,
    homeHostLocked: false,
    homeEventsChannelActive: true,
    homeEventsChannelGeneration: 1,
    homeEventsPollController: null,
    homeEventsReconnectAttempts: 1,
    homeEventsReconnectController: null,
    homeEventsReconnectInFlight: null,
    HOME_EVENTS_WAIT_MS: 25_000,
    HOME_EVENTS_RECONNECT_TIMEOUT_MS: 10_000,
    HOME_EVENTS_POLL_TIMEOUT_MS: 35_000,
    HOME_EVENTS_RETRY_MS: 2_000,
    shellState: {
      currentSummary: summary,
      homeEventsInFlight: false,
      homeEventsSource: null,
      homeEventsStreamFailed: true,
      homeEventsCursor: "",
      homeEventsTimer: null,
      shellIsThere: true,
    },
    document: { hidden: false, body: { dataset: {} } },
    window: { clearTimeout() {}, setTimeout() {}, EventSource: function EventSource() {} },
    URLSearchParams,
    AbortController,
    homeSummarySignedIn: (value) => value?.authority?.signed_in === true,
    homeSummaryHasProofBoundSession: () => true,
    withHomeEventRequestDeadline: async (_controller, _ms, run) => run(undefined),
    fetchJson: async () => ({ schema: "elastos.home.events/v1", retry_after_ms: 2000 }),
    homeLink: { reportSuccess() {}, reportFailure: () => false },
    refreshHomeSession: async () => {},
    refreshShellSummary: async () => summary,
    renewExpiringFrames() {},
    broadcastHomeRuntimeEvents() {},
    handleHomeEventsPayload() {},
    scheduleHomeEventPoll() {},
    ensureHomeEventStream() {},
    retryHomeEventChannel() {},
    isHomeAuthError: () => false,
    leaveLockedHome: () => false,
    Date,
    console,
  });
  vm.runInContext(
    [functionSource("refreshHomeAfterEventReconnect"), functionSource("pollHomeEvents")].join("\n"),
    context,
  );
  open.away.leaves("update");
  return { open, context };
}

test("a failed refresh keeps Home's leaving message", async () => {
  const { open, context } = reconnectFixture();
  context.refreshShellSummary = async () => { throw new Error("offline"); };
  context.homeLink.reportFailure = () => true;
  await context.pollHomeEvents();
  open.away.linkChanged(false);
  await open.pass(CARD_AFTER_MS);
  assert.equal(open.layer()?.querySelector(".home-away-title")?.textContent, "Home will be right back");
});

test("an events reply on a dropped link keeps Home's leaving message until refresh succeeds", async () => {
  const { open, context } = reconnectFixture();
  context.homeLink = createHomeLinkStatus({
    post: ({ reachable }) => open.away.linkChanged(reachable),
    retry() {},
    setTimer: context.window.setTimeout,
    clearTimer: context.window.clearTimeout,
  });
  context.homeLink.reportFailure(new TypeError("offline"));
  let refreshAttempted = false;
  context.refreshShellSummary = async () => {
    refreshAttempted = true;
    throw new TypeError("offline");
  };
  await context.pollHomeEvents();
  assert.equal(refreshAttempted, true);
  await open.pass(CARD_AFTER_MS);
  assert.equal(open.layer()?.querySelector(".home-away-title")?.textContent, "Home will be right back");
});

test("a reconnect that never dropped the link forgets Home's last word", async () => {
  const { open, context } = reconnectFixture();
  await context.pollHomeEvents();
  open.away.linkChanged(false);
  await open.pass(CARD_AFTER_MS);
  const title = open.layer()?.querySelector(".home-away-title")?.textContent || "";
  assert.notEqual(title, "Home will be right back");
  assert.match(open.layer()?.querySelector(".home-away-lead")?.textContent || "", /^Most often /);
});
