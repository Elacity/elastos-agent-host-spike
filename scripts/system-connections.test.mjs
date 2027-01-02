import assert from "node:assert/strict";
import test from "node:test";
import { choices, connectionName, messageLine } from "../capsules/home/browser/settings/connections-section.js";
import { chromium, jsonResponse, makeAppearanceRecord, makeSystemSummary, startSystemFixtureServer } from "./system-uiux-fixture.mjs";

const LINE = "bafy-quiet-line";
const NOT_FOR_A_PERSON = /\b([Ii]nternet|[Nn]etworks?|[Cc]arrier|DID|did:key)\b/;
const VIEW = {
  supported: true, modules: [{ bundle_cid: LINE, name: "Quiet Line", publisher_did: "did:key:z6Mk" }],
  first: "built-in", second: LINE, second_in_use: LINE, problem: null, everything: null,
  apps: [{ id: "chat-room", rule: null }], people: [{ id: "1f", name: "Bob", rule: null }], messages: [],
};

test("two connections distinguish bundles with the same publisher, name and version", () => {
  const modules = ["0123456789", "9876543210"].map((suffix) => ({
    ...VIEW.modules[0], version: "1.2.3", bundle_cid: LINE + suffix,
  }));
  const view = { ...VIEW, modules };
  assert.equal(connectionName(view, modules[0].bundle_cid), "Quiet Line 1.2.3 · …0123456789");
  assert.equal(connectionName(view, modules[1].bundle_cid), "Quiet Line 1.2.3 · …9876543210");
});

test("a message's line says who, how it went and by which connection", () => {
  const line = (more) => messageLine(VIEW, { app: "chat-room", person: "Bob", connection: LINE, instead_of: null, ...more }, "10:32");
  assert.equal(line({ became: "arrived" }), "10:32  Chat to Bob: arrived by Quiet Line.");
  assert.equal(line({ became: "arrived", connection: "built-in", instead_of: LINE }),
    "10:32  Chat to Bob: arrived by Built-in connection. Quiet Line gave no answer.");
  assert.equal(line({ became: "unknown", app: "mail" }), "10:32  mail to Bob: was sent by Quiet Line, no answer yet.");
  assert.equal(line({ became: "not_sent", connection: null, person: null }),
    "10:32  Chat to somebody who is no longer a contact: is not sent yet.");
  assert.equal(connectionName(VIEW, "gone"), "A module that is no longer approved");
  assert.deepEqual(choices(VIEW).map((entry) => entry.text), ["Built-in connection, then Quiet Line",
    "Quiet Line, then Built-in connection", "Only Built-in connection", "Only Quiet Line"]);
});

test("the owner opens a second connection, chooses for one person and goes back", async () => {
  let several = false, broken = false;
  let view = { ...VIEW, second: null, second_in_use: null };
  const asked = [], sent = [];
  const server = await startSystemFixtureServer({
    title: "Two connections",
    hostScript: `window.approvals = [];
      window.addEventListener("message", event => {
        if (event.source !== document.querySelector("iframe").contentWindow) return;
        if (event.data?.type !== "elastos.home.passkey-step-up.request/v1") return;
        window.approvals.push(event.data);
        event.source.postMessage({type:"elastos.home.passkey-step-up.result/v1", requestId:event.data.requestId, stepUpToken:"fixture-approval"}, "*");
      });`,
    async onApiRequest({ request, response, url }) {
      if (url.pathname === "/api/apps/system/summary") {
        jsonResponse(response, makeSystemSummary(makeAppearanceRecord()));
        return true;
      }
      if (url.pathname === "/api/apps/system/connection") {
        const one = { supported: true, in_use: null, chosen: null, restart_needed: false, problem: null, modules: VIEW.modules };
        jsonResponse(response, several ? { ...one, several } : one);
        return true;
      }
      if (url.pathname !== "/api/apps/system/connections") return false;
      asked.push(request.method);
      if (request.method === "POST") {
        let body = "";
        for await (const chunk of request) body += chunk;
        const change = JSON.parse(body);
        sent.push(change);
        if (broken) {
          jsonResponse(response, { error: "It did not open. Nothing was changed." }, 409);
          return true;
        }
        if (change.change === "second") view = { ...view, second: change.connection, second_in_use: change.connection, problem: null, people: VIEW.people };
        if (change.change === "person") view = { ...view, people: [{ ...view.people[0], rule: change.rule }] };
        if (change.change === "everything") view = { ...view, everything: change.rule };
      }
      jsonResponse(response, view);
      return true;
    },
  });
  const browser = await chromium.launch({ headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    const open = async () => {
      await page.goto(`${server.baseUrl}/fixture?settings=about`);
      const frame = await page.waitForSelector("#system-frame").then((handle) => handle.contentFrame());
      await frame.waitForSelector("#connection", { state: "visible" });
      return frame;
    };
    // Switched off, the page is the one of 3.0 and asks for nothing more.
    let frame = await open();
    await frame.waitForFunction(() => document.querySelector("[data-connection=now]").textContent === "Built-in connection");
    assert.equal(await frame.locator("#connections").isVisible(), false);
    assert.equal(await frame.locator("#connection-alone").isVisible(), true);
    assert.deepEqual(asked, []);

    several = true;
    frame = await open();
    const at = (name) => frame.locator(`#connections [data-connections=${name}]`);
    const says = (words) => frame.waitForFunction((wanted) =>
      document.querySelector("[data-connections=status]").textContent === wanted, words);
    await frame.waitForSelector("#connections", { state: "visible" });
    assert.equal(await at("second").isVisible(), false, "it is under Advanced, closed");
    await at("more").click();
    assert.equal(await at("more").getAttribute("aria-expanded"), "true");
    assert.equal(await at("rules").isVisible(), false);
    assert.equal(await at("warning").isVisible(), false);
    broken = true;
    await at("second").selectOption(LINE);
    assert.equal(await at("warning").isVisible(), true);
    await at("open").click();
    await says("It did not open. Nothing was changed.");
    assert.equal(await at("second").inputValue(), "");
    assert.equal(await frame.locator("#connection-alone").isVisible(), true);
    broken = false;
    await at("second").selectOption(LINE);
    await at("open").click();
    await says("The second connection is in use.");
    assert.deepEqual(sent.at(-1), { change: "second", connection: LINE, step_up_token: "fixture-approval" });
    assert.deepEqual(await page.evaluate(() => window.approvals.map((a) => [a.operation, a.request])),
      Array(2).fill(["system.connections.second", { connection: LINE }]));
    assert.equal(await frame.locator("#connection-alone").isVisible(), false);
    assert.equal(await frame.locator("#connection-beside").textContent(), " and Quiet Line");

    const bob = at("people").getByLabel("Bob");
    const only = { connection: LINE, only: true };
    await bob.selectOption(JSON.stringify(only));
    await says("Saved. It counts from the next message on.");
    assert.deepEqual(sent.at(-1), { change: "person", person: "1f", rule: only });
    // The module is gone for now. The page says what that means for Bob.
    view = { ...view, second_in_use: null, problem: "The module was withdrawn, so Home stopped it.",
      messages: [{ at: 1, app: "chat-room", person: "Bob", connection: null, instead_of: null, became: "not_sent" }] };
    await at("everything").selectOption(JSON.stringify({ connection: LINE, only: false }));
    await frame.waitForFunction(() => /^Bob \(messages wait/.test(document.querySelector("[data-connections=people] span").textContent));
    assert.equal(await at("problem").isVisible(), true);
    assert.match(await at("messages").textContent(), /Chat to Bob: is not sent yet\.$/);

    for (const width of [390, 1280]) {
      await page.setViewportSize({ width, height: 844 });
      const wide = await frame.evaluate(() => {
        const box = document.querySelector("#connection").getBoundingClientRect();
        return [...document.querySelectorAll("#connections *")].filter((node) => {
          const own = node.getBoundingClientRect();
          return own.width > 0 && (own.left < box.left - 1 || own.right > box.right + 1);
        }).map((node) => node.outerHTML.slice(0, 80));
      });
      assert.deepEqual(wide, [], `everything fits at ${width}px`);
      const tall = await frame.evaluate(() => Math.max(...[...document.querySelectorAll("#connections select")].map((node) => node.offsetHeight)));
      assert.ok(tall < 60, `a choice is ${tall}px tall at ${width}px`);
    }
    const words = await frame.locator("#connection").evaluate((node) => node.innerText);
    assert.doesNotMatch(words, NOT_FOR_A_PERSON);

    assert.match(words, /the other Home must have this connection open too\. Files always use the first one\./);
    assert.match(words, /If messages keep waiting, ask the person to open the same connection, or choose both here\./);

    await at("close").click();
    await says("Your Home uses one connection again.");
    assert.deepEqual(sent.at(-1), { change: "second", connection: null });
    assert.equal(await page.evaluate(() => window.approvals.length), 2, "the way back needs no passkey");
    assert.equal(await at("close").isVisible(), false);
    // The saved choice cannot be read: Home names no second connection, and the way back is there.
    const unread = "The saved choice of connections cannot be read. Messages wait until you choose again.";
    view = { ...VIEW, second: null, second_in_use: null, problem: unread };
    frame = await open();
    await frame.waitForSelector("#connections", { state: "visible" });
    await at("more").click();
    assert.equal(await at("problem").textContent(), unread);
    const before = sent.length;
    await at("close").click();
    await says("Your Home uses one connection again.");
    assert.deepEqual(sent.slice(before), [{ change: "second", connection: null }]);
    assert.equal(await page.evaluate(() => window.approvals.length), 0, "nor does it here");
    assert.equal(await at("close").isVisible(), false);
    assert.deepEqual(server.requestFailures, []);
  } finally {
    await browser.close();
    await server.close();
  }
});

// The panel root owns selection and focus. Only its document creates nodes.
function controls() {
  const fields = new Map();
  const at = (key) => {
    if (!fields.has(key)) fields.set(key, node());
    return fields.get(key);
  };
  function node() {
    return Object.assign(new EventTarget(), {
      querySelector: at, value: "", children: [], dataset: {}, isConnected: true,
      setAttribute(key, value) { this[key] = value; },
      append(...items) { this.children.push(...items); },
      replaceChildren(...items) { this.children = items; },
      focus() { root.activeElement = this; },
    });
  }
  const root = { querySelector: at, ownerDocument: { createElement: node } };
  const advanced = (key) => at(`[data-connections=${key}]`);
  const addresses = (key) => at(`[data-addresses=${key}]`);
  at("#connection").hidden = at("#connections").hidden = advanced("body").hidden = true;
  return { root, at, advanced, addresses };
}

test("an old advanced read cannot replace a newer choice or reopen a hidden list", async () => {
  const { bindConnections } = await import("../capsules/home/browser/settings/connections-section.js");
  const { root, at, advanced } = controls();
  const first = Promise.withResolvers();
  const last = Promise.withResolvers();
  const replies = [first.promise, VIEW, last.promise];
  const show = bindConnections(root, () => replies.shift(), () => ({}));
  const old = show(true);
  await show(true);
  assert.equal(advanced("second").value, LINE);
  first.resolve({ ...VIEW, second: null, second_in_use: null });
  await old;
  assert.equal(advanced("second").value, LINE);
  const late = show(true);
  await show(false);
  last.resolve(VIEW);
  await late;
  assert.equal(at("#connections").hidden, true);
  assert.equal(at("#connection-beside").hidden, true);
  assert.equal(at("#connection-alone").hidden, false);
});

test("Home can close during a read, reopen, copy once and stop both refresh timers", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const settings = "../capsules/home/browser/settings/";
  const [{ bindConnection }, { bindConnections }, { bindConnectionAddresses }] = await Promise.all(
    ["connection-section.js", "connections-section.js", "connection-addresses.js"].map((name) => import(settings + name)));
  const schedule = setTimeout;
  let fired = 0;
  const timers = t.mock.method(globalThis, "setTimeout", (callback, delay) => schedule(() => {
    fired += 1;
    return callback();
  }, delay));
  const calls = [], copies = [];
  const first = Promise.withResolvers();
  const list = { port: 1234, outside: "", lines: [{ id: "b", name: "Ben", state: "waiting" }] };
  const home = {
    words: elastosWords, shellHeaders: () => ({}),
    clipboard: { writeText: (...args) => copies.push(args) },
    async fetchJson(path, init) {
      calls.push({ path, init });
      if (calls.length === 1) return first.promise;
      if (path.endsWith("/connections")) return VIEW;
      if (path.endsWith("/addresses")) return init.body ? { ...list, text: "for Ben" } : list;
      return { supported: true, modules: VIEW.modules, several: true, addresses: true };
    },
  };
  const open = () => {
    const fields = controls();
    const controller = new AbortController();
    // As system.js puts the three together. The panel's own fetch ends with it (here.js).
    const { signal } = controller;
    const { root } = fields;
    const parts = [];
    const fetchJson = (path, init) => home.fetchJson(path, { ...init, signal });
    const several = bindConnections(root, fetchJson, home.shellHeaders, undefined, { signal });
    const addresses = bindConnectionAddresses(root, fetchJson, home.shellHeaders,
      (text) => home.clipboard.writeText(text, { purpose: "connection.address" }), { signal });
    const load = bindConnection(root, fetchJson, home.shellHeaders, undefined,
      (on) => parts.push(several(on)), (on) => parts.push(addresses(on)), { signal });
    return { ...fields, ready: load().then(() => Promise.all(parts)), close: () => controller.abort() };
  };
  const previous = open();
  previous.close();
  assert.equal(calls[0].init.signal.aborted, true);
  const { at, advanced, addresses, close, ready } = open();
  await ready;
  first.resolve({ supported: true, modules: [], several: true, addresses: true });
  await previous.ready;
  assert.equal(previous.at("#connection").hidden, true);
  assert.equal(advanced("second").value, LINE);
  assert.equal(addresses("port").textContent, "1234");
  assert.equal(calls.length, 4);
  const show = addresses("list").children[0].children[1].children[0];
  await show.onclick();
  await addresses("copy").onclick();
  assert.deepEqual(copies, [["for Ben", { purpose: "connection.address" }]]);
  assert.equal(calls.length, 5);
  assert.deepEqual(JSON.parse(calls[4].init.body), { show: { id: "b" } });
  assert.deepEqual(timers.mock.calls.map(({ arguments: args }) => args[1]), [4000, 4000]);
  close();
  assert.equal(addresses("made-text").value, "");
  assert.equal(addresses("copy").onclick, null);
  assert.equal(at("[data-connection=save]").onclick, null);
  assert.equal(advanced("more").onclick, null);
  assert.equal(show.onclick, null);
  assert.ok(calls.every(({ init }) => init.signal.aborted));
  t.mock.timers.tick(8000);
  assert.equal(fired, 0, "neither refresh timer fires after close");
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls.length, 5);
});

test("a failed rule change restores the saved rule and a late answer leaves the closed section alone", async () => {
  const { bindConnections } = await import("../capsules/home/browser/settings/connections-section.js");
  const { root, advanced } = controls();
  const controller = new AbortController();
  const only = { connection: LINE, only: true };
  const view = { ...VIEW, second_in_use: null, people: [{ ...VIEW.people[0], rule: only }] };
  const sent = [];
  const late = Promise.withResolvers();
  const show = bindConnections(root, async (_, init) => {
    if (!init.body) return view;
    sent.push(JSON.parse(init.body));
    if (sent.length === 1) throw new Error();
    return late.promise;
  }, () => ({}), undefined, { signal: controller.signal });
  await show(true);
  advanced("more").onclick();
  assert.equal(advanced("body").hidden, false);
  assert.equal(advanced("none").hidden, false);
  const person = () => advanced("people").children[0].children;
  assert.match(person()[0].textContent, /^Bob \(messages wait/);
  person()[1].value = "";
  await person()[1].onchange();
  assert.equal(person()[1].value, JSON.stringify(only));
  assert.match(advanced("status").textContent, /did not save/);
  const app = advanced("apps").children[0].children[1];
  app.value = JSON.stringify(only);
  const saving = app.onchange();
  assert.deepEqual(sent, [{ change: "person", person: "1f", rule: null }, { change: "app", app: "chat-room", rule: only }]);
  const current = person()[1];
  controller.abort();
  late.resolve({ ...VIEW, people: [] });
  await saving;
  assert.equal(current.onchange, null);
  assert.equal(advanced("body").hidden, true);
  assert.equal(advanced("everything").onchange, null);
  assert.equal(advanced("second").onchange, null);
  assert.equal(advanced("status").textContent.includes("Saved."), false);
});

test("reopening addresses clears the old warning before the new read finishes", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { bindConnectionAddresses } = await import("../capsules/home/browser/settings/connection-addresses.js");
  const { root, addresses } = controls();
  const replies = [Promise.reject(new Error()), { port: 1234, outside: "", lines: [] }];
  const display = bindConnectionAddresses(root, () => replies.shift(), () => ({}));
  const old = addresses("old");
  await display(true);
  assert.equal(old.hidden, false);
  assert.match(old.textContent, /this list may be old/);
  display(false);
  const reading = display(true);
  assert.equal(old.hidden, true);
  assert.equal(old.textContent, "");
  await reading;
  display(false);
});

test("changing selection cancels removal and a late address save cannot refill a closed list", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { bindConnectionAddresses } = await import("../capsules/home/browser/settings/connection-addresses.js");
  const { root, at, addresses } = controls();
  const controller = new AbortController();
  const answer = Promise.withResolvers();
  const list = { port: 1234, outside: "", lines: [{ id: "b", name: "Ben", state: "waiting" }] };
  const sent = [];
  const display = bindConnectionAddresses(root, async (_, init) => {
    if (!init.body) return list;
    sent.push(JSON.parse(init.body));
    return answer.promise;
  }, () => ({}), undefined, { signal: controller.signal });
  await display(true);
  const remove = () => addresses("list").children[0].children[1].children[1];
  remove().onclick();
  assert.equal(remove().textContent, "Yes, remove");
  at("#connection").dispatchEvent(new Event("change"));
  assert.equal(remove().textContent, "Remove");
  assert.deepEqual(sent, []);
  at("#connection-address-name").value = "Anna";
  at("#connection-address-outside").value = "home.example.org";
  const saving = addresses("make").onclick();
  controller.abort();
  answer.resolve({ ...list, line_id: "a", lines: [{ id: "a", name: "Anna", state: "waiting" }], text: "for Anna" });
  await saving;
  assert.deepEqual(sent, [{ make: { name: "Anna", outside: "home.example.org" } }]);
  assert.equal(addresses("made-text").value, "");
  assert.equal(addresses("list").children.length, 0);
  assert.equal(addresses("status").textContent, "");
});
