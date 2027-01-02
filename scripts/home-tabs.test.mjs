// The part of Home that starts the apps with a browser tab of their own and
// answers what those tabs ask (home-tabs.js), without a browser.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test, { mock } from "node:test";
import { TAB_APPS, createOpenings } from "./lib/tab-opening.mjs";

const read = (path) => readFile(new URL(`../${path}`, import.meta.url), "utf8");
const names = (text) => [...text.matchAll(/"([a-z-]+)"/g)].map(([, name]) => name).sort();

test("the four lists of the apps with a tab are one list", async () => {
  const server = await read("elastos/crates/elastos-server/src/api/gateway_home_tab.rs");
  const known = Object.fromEntries([...`${server}\n${await read("elastos/crates/elastos-server/src/api/gateway.rs")}\n${
    (await read("elastos/crates/elastos-server/src/file_viewer.rs"))}`
    .matchAll(/const ([A-Z_]+): &str = "([a-z-]+)";/g)].map(([, name, value]) => [name, value]));
  const counts = server.match(/const APPS: \[&str; 5\] = \[([^\]]*)\]/)[1]
    .split(",").map((name) => name.trim().split("::").pop()).filter(Boolean).map((name) => known[name]).sort();
  assert.equal(new Set(counts).size, 5);
  const { OPENS_IN_TAB } = await import("../capsules/home/browser/gui/shell-system.js");
  assert.deepEqual([...OPENS_IN_TAB].sort(), counts);
  assert.deepEqual(names((await read("capsules/home/browser/home-tab.js")).match(/const apps = new Set\(\[(.*?)\]\)/)[1]), counts);
  assert.deepEqual(names((await read("capsules/home/browser/home-shell-host.js")).match(/const OPENS_IN_TAB = new Set\(\[(.*?)\]\)/)[1]), counts);
});

test("Home alone gives a page in a tab its rules", async () => {
  assert.equal(TAB_APPS.length, 5);
  // Safari never matches 'self' in a page without an origin, so rules in the page itself stop all of it.
  for (const app of TAB_APPS) assert.doesNotMatch(await read(`capsules/${app}/browser/index.html`), /http-equiv="?Content-Security-Policy/i, app);
});

function element(tag) {
  return {
    tag, style: {}, children: [], isConnected: true, textContent: "",
    append(...nodes) { this.children.push(...nodes); },
    after(node) { this.detail = node; },
    replaceChildren(...nodes) { this.children = nodes; },
    setAttribute(name, value) { this[name] = value; },
    showModal() { this.open = true; },
    close() { this.open = false; },
    remove() { this.isConnected = false; },
    click() { return this.onclick({ preventDefault() {} }); },
    focus() {},
  };
}

/** Home's page with one person at it, and what Home did for the tabs. */
async function home() {
  const sheets = [];
  globalThis.document = Object.assign(new EventTarget(), {
    body: Object.assign(element("body"), { append: (sheet) => sheets.push(sheet) }), createElement: element, hidden: false,
  });
  globalThis.window = Object.assign(new EventTarget(), { close() {} });
  globalThis.location = {};
  const openings = createOpenings();
  const did = [];
  globalThis.fetch = async (path, { body, headers }) => {
    assert.equal(headers["x-elastos-home-token"], "home-launch");
    if (!body) {
      did.push(["copy", path]);
      return { ok: true, blob: async () => "bytes" };
    }
    const [, told] = openings.home(JSON.parse(body));
    return { ok: true, json: async () => told };
  };
  const { createHomeTabs } = await import("../capsules/home/browser/home-tabs.js");
  const answers = [];
  // What Home's page answers for a launch.
  const fetchJson = async (path, { method, body }) => {
    assert.deepEqual([path, method], ["/api/apps/home/launch", "POST"]);
    const { target, query, source } = JSON.parse(body);
    did.push(["launch", target, query, source]);
    const next = answers.shift();
    if (next) return next();
    const { opening } = openings.open(target, query, source);
    return { destination: "tab", target, title: target === "custody" ? "Custody" : "Creator", opening, launch_status: "launched" };
  };
  const tabs = createHomeTabs({
    fetchJson, token: () => "home-launch", homeLockSignal: () => undefined, titleOf: (app) => ({ library: "Library", creator: "Creator" })[app],
    front: (homeToken) => did.push(["front", homeToken]),
    open: async (target, { query, requestId }) => { assert.ok(requestId); did.push(["open", target, query]); return target !== "marketplace"; },
    requestPasskeyStepUp: async (opening, step, request, { signal }) => {
      assert.ok(signal instanceof AbortSignal);
      did.push(["passkey", opening, step, request]);
      return "proof";
    },
    copyShownText: async (text) => { did.push(["clipboard", text]); },
    link: async (opening, url) => { did.push(["link", opening, url]); return true; },
    outside: (opening, run) => run({ offer: ({ name, owner, load }) => {
      did.push(["outside", name, owner]);
      load().catch(() => {});
      return true;
    } }, opening),
  });
  const sheet = () => sheets.findLast((it) => it.open);
  const words = () => sheet()?.children[1].textContent;
  const press = (text) => {
    const found = sheet().children.at(-1).children.find((it) => it.textContent === text);
    assert.ok(found, `no ${text} in ${sheet().children.at(-1).children.map((it) => it.textContent)}`);
    return found.click();
  };
  const settle = async (ms = 0) => {
    mock.timers.tick(ms);
    for (let turn = 0; turn < 3; turn += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  const ready = async (opening) => {
    Object.assign(openings.rows.get(opening), { status: "ready", acknowledged: true });
    await settle(400);
    await settle(400);
  };
  return { tabs, did, answers, openings, sheet, words, press, settle, ready, newest: () => [...openings.rows.keys()].at(-1) };
}

test("a launch that fails says why and can be tried again, and Cancel opens nothing", async () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  try {
    const { tabs, did, answers, sheet, words, press, settle, ready, newest } = await home();
    const refused = (status, detail) => () => { throw Object.assign(new Error("no"), { status, detail }); };
    answers.push(
      refused(400, '{"error":"Open a film or a book from Library."}'),
      refused(502, "<html>"),
      // Home answered, but the app did not start.
      async () => ({ target: "creator", launch_status: "failed", launch_detail: "Creator is being updated." }),
    );
    const opened = tabs.open("creator", { a: "1" }, { from: "library", token: "t1" });
    await settle();
    assert.equal(words(), "Open a film or a book from Library.");
    await press("Try again");
    await settle();
    assert.match(words(), /could not open/i);
    assert.ok(!words().includes("<html>"));
    await press("Try again");
    await settle();
    assert.equal(words(), "Creator is being updated.");
    await press("Try again");
    await settle();
    await ready(newest());
    assert.equal(await opened, true);
    assert.equal(sheet(), undefined);
    assert.deepEqual(did, Array(4).fill(["launch", "creator", { a: "1" }, "Library"]));

    answers.push(refused(503, ""));
    const left = tabs.open("creator", {});
    await settle();
    await press("Cancel");
    assert.equal(await left, false);
    assert.equal(did.length, 5, "nothing starts after Cancel");

    // A Home that locks has its own words for it.
    answers.push(refused(423, ""));
    await assert.rejects(tabs.open("creator", {}));
    assert.equal(sheet(), undefined);
  } finally {
    mock.timers.reset();
  }
});

test("Home does for a tab only what the person said yes to, and only while that tab is there", async () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  try {
    const { tabs, did, openings, sheet, words, press, settle, ready, newest } = await home();
    const opened = tabs.open("custody", {}, { from: "library", token: "t1", direct: true });
    await settle();
    const opening = newest();
    assert.equal(tabs.isLive(opening), true, "a link of it may be asked about");
    await ready(opening);
    assert.equal(await opened, true);
    const row = openings.rows.get(opening);
    did.length = 0;
    const asks = async (wish) => {
      row.asks = [{ id: `ask-${JSON.stringify(wish)}`, wish }];
      await settle(2000);
      await settle(2000);
    };
    const answer = async () => { await settle(); return row.asks[0].answer; };

    await asks({ operation: "home:passkey", step: "custody.pool.install", request: { pool: "a" } });
    assert.match(words(), /Custody/);
    assert.deepEqual(did, [], "the passkey waits for a press here");
    await press("Continue");
    assert.deepEqual((await answer()).result, { step_up_token: "proof" });
    assert.deepEqual(did.splice(0), [["passkey", opening, "custody.pool.install", { pool: "a" }]]);

    // It has its own rule for each purpose, and the person sees just what goes to the clipboard.
    const print = `sha256:${"ab".repeat(32)}`;
    await asks({ operation: "home:copy", purpose: "custody.fingerprint", text: "send your recovery key" });
    assert.deepEqual([(await answer()).ok, did, sheet()], [false, [], undefined]);
    await asks({ operation: "home:copy", purpose: "custody.fingerprint", text: print });
    assert.equal(sheet().children[1].detail.children[0].textContent, print);
    await press("Cancel");
    assert.deepEqual([(await answer()).ok, did], [false, []]);
    await asks({ operation: "home:copy", purpose: "custody.fingerprint", text: print });
    await press("Copy");
    assert.deepEqual([(await answer()).ok, did.splice(0)], [true, [["clipboard", print]]]);

    await asks({ operation: "home:recovery" });
    await press("Continue");
    assert.deepEqual([(await answer()).ok, did.splice(0)], [true, [["open", "system", { settings: "security" }]]]);
    await asks({ operation: "home:reveal", to: { target: "marketplace", listing_uri: "elastos://a" } });
    assert.deepEqual([(await answer()).ok, did.splice(0)], [false, [["open", "marketplace", { listing_uri: "elastos://a" }]]],
      "what did not open is no yes");

    await asks({ operation: "home:format-disk" });
    assert.deepEqual([(await answer()).ok, did, sheet()], [false, [], undefined]);

    await asks({ operation: "home:open-external", url: "https://example.org/" });
    assert.deepEqual([(await answer()).ok, did.splice(0)], [true, [["link", opening, "https://example.org/"]]]);

    await asks({ operation: "home:open-outside" });
    assert.equal((await answer()).ok, true);
    assert.deepEqual(did.splice(0), [["outside", "Custody", opening],
      ["copy", `/api/apps/home/tab/copy?${new URLSearchParams({ opening, ask: row.asks[0].id })}`]]);

    // Custody has one draft. A second press leads there, or starts anew when the tab is lost.
    const again = tabs.open("custody", {});
    await settle();
    await press("Cancel");
    assert.equal(await again, true);
    assert.deepEqual(did, [], "no second draft beside the first");

    row.asks = [];
    Object.assign(row, { status: "ended", choice: { target: "library", uri: "localhost://Users/me/a.pdf" } });
    await settle(2000);
    await settle(2000);
    assert.deepEqual(did.splice(0), [["open", "library", { uri: "localhost://Users/me", objectUri: "localhost://Users/me/a.pdf" }]]);
    assert.equal(tabs.isLive(opening), false);
    const next = tabs.open("custody", {}, { token: "t2", direct: true });
    await settle();
    await ready(newest());
    assert.equal(await next, true, "after its end it opens without a question");
    Object.assign(openings.rows.get(newest()), { status: "ended", choice: "done" });
    await settle(2000);
    await settle(2000);
    assert.deepEqual(did.at(-1), ["front", "t2"], "the window that asked is in front again");

    // A second try has a name of its own, and both go when the tab does.
    const slow = tabs.open("custody", {}, { direct: true });
    await settle();
    const tried = newest();
    openings.rows.get(tried).status = "failed";
    await settle(400);
    await press("Retry");
    await settle();
    await sheet().children.at(-1).children[0].click();
    const retried = newest();
    assert.notEqual(retried, tried);
    await ready(retried);
    assert.equal(await slow, true);
    openings.rows.get(retried).asks = [{ id: "link", wish: { operation: "home:open-external", url: "https://example.org/" } }];
    await settle(2000);
    await settle(2000);
    assert.equal(tabs.isLive(retried), true);
    // Home locks: nothing of it is there for who comes next.
    globalThis.elastosSheet.retireAll();
    await settle();
    assert.deepEqual([tried, retried].map(tabs.isLive), [false, false]);
    const before = did.length;
    const anew = tabs.open("custody", {});
    await settle();
    assert.equal(did.length, before + 1, "Custody does not stand open for the next person");
    await press("Cancel");
    assert.equal(await anew, false);
  } finally {
    mock.timers.reset();
  }
});
