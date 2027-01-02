import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";
import { failed, watchHome, tabLaunch, NotConnected } from "./lib/app4-home.mjs";

const base = "http://localhost:8090";
test("each launch needs the requested destination, a title and a fresh opening", () => {
  const openings = new Set();
  for (const id of ["creator", "custody", "elacity-player", "elacity-reader", "file-viewer"]) {
    const answer = { destination: "tab", target: id, title: id, opening: id + "_1" };
    assert.throws(() => tabLaunch(id, { ...answer, destination: "window" }, openings), NotConnected);
    assert.throws(() => tabLaunch(id, { ...answer, viewer: "another" }, openings), /destination/);
    assert.throws(() => tabLaunch(id, { ...answer, title: "" }, openings), /title/);
    assert.throws(() => tabLaunch(id, { ...answer, opening: "" }, openings), /opening/);
    tabLaunch(id, answer, openings);
    assert.throws(() => tabLaunch(id, answer, openings), /opening/);
  }
});
function fixture() {
  const page = new EventEmitter(), context = new EventEmitter();
  const main = { page: () => page };
  page.mainFrame = () => main;
  page.context = () => context;
  const cdp = new EventEmitter();
  const watch = watchHome(page, base, cdp);
  function request(path, type = "document", frame = main) {
    const event = { resourceType: () => type, frame: () => frame, url: () => new URL(path, base).href };
    context.emit("request", event);
    if (frame === main) page.emit("request", event);
  }
  function home() {
    request("/home/");
    request("/home/home-shell-host.js?v=2", "script");
  }
  return { page, context, cdp, watch, request, home };
}

test("Home owns its shared answers module, even on a cache hit", () => {
  const { home, watch, cdp } = fixture();
  home();
  cdp.emit("Debugger.scriptParsed", { url: base + "/apps/home/answers.js?v=1" });
  watch.check();
  cdp.emit("Debugger.scriptParsed", { url: base + "/apps/creator/app.js" });
  assert.throws(() => watch.check(), /script/);
});

test("Home is watched before its first document, through lock and after reopening", () => {
  const { home, watch, page } = fixture();
  assert.throws(() => watch.check(), /document/);
  home();
  watch.check();
  page.emit("frameattached", {});
  page.emit("framedetached", {});
  assert.throws(() => watch.check(), /child frame/);
  assert.throws(() => watch.check(), /child frame/);
});

test("a reload is explicit and starts another one-document interval", () => {
  const { home, watch, request } = fixture();
  home();
  watch.reload();
  home();
  watch.check();
  request("/home/");
  assert.throws(() => watch.check(), /document/);
});

test("a Home that may load itself again does so once at most, and only itself", () => {
  for (const [paths, right] of [[[], true], [["/home/"], true], [["/home/", "/home/"], false], [["/apps/system/"], false]]) {
    const { home, watch, request } = fixture();
    home();
    watch.reload(true);
    for (const path of paths) request(path);
    if (right) watch.check();
    else assert.throws(() => watch.check(), /document/);
    // The next one is expected again.
    if (right) {
      watch.reload();
      assert.throws(() => watch.check(), /document/);
    }
  }
});

// Exercise just the installed checks with fake controls. Importing either entry point starts a browser.
test("Terminal sign-out expects one reload even if Confirm returns before navigation", async () => {
  const script = readFileSync(new URL("./terminal-view-installed-browser.mjs", import.meta.url), "utf8");
  const [cleanup] = script.match(/await ask\.getByText[\s\S]*?(?=assert\.equal\(await view)/);
  for (const immediate of [true, false]) {
    const { watch, home } = fixture();
    home();
    const ask = { getByText: () => ({ waitFor() {} }), getByRole: () => ({ click() { if (immediate) home(); } }) };
    const page = { locator: () => ({ waitFor() { if (!immediate) home(); } }) };
    await runInNewContext(`(async () => { ${cleanup} })()`, { ask, page, watch, wait: {} });
    watch.check();
  }
});

test("the desktop waits for the delay before pressing and removes it even if the press fails", async () => {
  const script = readFileSync(new URL("./home-desk-installed-browser.mjs", import.meta.url), "utf8");
  const [steps] = script.match(/async function press\([\s\S]*?(?=async function tabs\()/);
  for (const file of [null, "Film.ddrm"]) {
    const events = [];
    let installed;
    const fail = new Error("press failed");
    const target = { waitFor: () => events.push("ready"), hover: () => events.push("reached") };
    const page = {
      async route(pattern, handler) {
        assert.equal(pattern, "**/api/**");
        await Promise.resolve();
        installed = handler;
        events.push("installed");
      },
      waitForResponse() { events.push("watch"); },
      async unroute(pattern, handler) {
        assert.equal(pattern, "**/api/**");
        assert.equal(handler, installed);
        events.push("removed");
      },
      mouse: { down() { events.push("press"); throw fail; } },
    };
    const sheet = runInNewContext(`${steps}\nsheet`, {
      page, wait: {}, base, library: {}, libraryRow: () => target,
      cell: id => id === "dock.apps" ? { click() {} } : target,
    });
    await assert.rejects(sheet(file ? "elacity-player" : "creator", "App", file), fail);
    assert.deepEqual(events, ["ready", "installed", "watch", "reached", "press", "removed"]);
  }
});

test("Home hears everything until the button is down, and nothing of the press for nine seconds", async () => {
  const script = readFileSync(new URL("./home-desk-installed-browser.mjs", import.meta.url), "utf8");
  const [steps] = script.match(/async function press\([\s\S]*?(?=async function tabs\()/);
  for (const [file, times] of [[null, 1], ["Film.ddrm", 2]]) {
    const timers = [], events = [], asked = [], turn = () => new Promise(resolve => setImmediate(resolve));
    let installed, end, reach;
    const ask = name => asked.push(installed({ continue: async () => { events.push(name); } }));
    const target = { waitFor() {}, hover: () => new Promise(resolve => { reach = resolve; }) };
    const page = {
      async route(_, handler) { installed = handler; },
      waitForResponse: () => new Promise((_, reject) => { end = reject; }),
      async unroute() {},
      mouse: {
        async down({ clickCount }) { events.push(`down ${clickCount}`); },
        // What the press asks for goes out when the button is let go.
        async up({ clickCount }) { events.push(`up ${clickCount}`); if (clickCount === times) ask("the press"); },
      },
    };
    const sheet = runInNewContext(`${steps}\nsheet`, {
      page, wait: {}, base, library: {}, libraryRow: () => target, cell: id => id === "dock.apps" ? { click() {} } : target,
      setTimeout: (go, after) => timers.push([go, after]),
    });
    const opened = sheet(file ? "elacity-player" : "creator", "App", file);
    await turn();
    // Something lies over the row until Library has its rows.
    ask("the rows");
    await turn();
    assert.deepEqual(events, ["the rows"], "the rows waited for a press that waits for them");
    reach();
    await turn();
    const pressed = times === 1 ? ["down 1", "up 1"] : ["down 1", "up 1", "down 2", "up 2"];
    assert.deepEqual(events, ["the rows", ...pressed], "Home heard of the press too early");
    assert.deepEqual(timers.map(([, after]) => after), [9000]);
    timers[0][0]();
    await Promise.all(asked);
    assert.equal(events.at(-1), "the press");
    end(new Error("enough"));
    await assert.rejects(opened, /enough/);
  }
});

test("Back restores the exact active Library row or the dock button in its own root", () => {
  const script = readFileSync(new URL("./home-desk-installed-browser.mjs", import.meta.url), "utf8");
  const [check] = script.match(/source\.evaluate\([\s\S]*?\)(?=\);)/);
  const root = { activeElement: null };
  const el = { id: "r-files-1", getRootNode: () => root, contains: node => node === el };
  const source = { evaluate: (fn, arg) => fn(el, arg) };
  const focused = file => runInNewContext(check, { document: { activeElement: {} }, file, source });
  const list = id => ({ contains: node => node === el, getAttribute: key => key === "aria-activedescendant" ? id : null });
  root.activeElement = list(el.id);
  assert.equal(focused("Film.ddrm"), true);
  assert.equal(focused(null), false);
  root.activeElement = list("r-files-2");
  assert.equal(focused("Film.ddrm"), false);
  root.activeElement = el;
  assert.equal(focused(null), true);
});

test("control timeouts fail with the selector and only explicit gaps exit 2", t => {
  const { watch, home } = fixture();
  home();
  const log = t.mock.method(console, "error", () => {});
  const previous = process.exitCode;
  t.after(() => { process.exitCode = previous; });
  const timeout = Object.assign(new Error("waiting for #home-unlock-person"), { name: "TimeoutError" });
  failed(timeout, watch, "keyboard commands");
  assert.equal(process.exitCode, 1);
  assert.deepEqual(log.mock.calls[0].arguments, ["keyboard commands", timeout.message]);
  failed(new NotConnected("missing tab"), watch, "creator open");
  assert.equal(process.exitCode, 2);
  assert.deepEqual(log.mock.calls[1].arguments, ["NOT CONNECTED", "creator open", "missing tab"]);
});

test("an app document or script never belongs to Home", () => {
  for (const [path, kind] of [["/apps/creator/", "document"], ["/apps/file-viewer/reading/index.html", "document"],
                              ["/apps/wallet/app.js", "script"], ["https://other.test/home/main.js", "script"]]) {
    const { home, watch, request } = fixture();
    home();
    request(path, kind);
    assert.throws(() => watch.check(), /document|script/);
  }
});

test("a cached app navigation in Home cannot escape the request log", () => {
  const { home, watch, page } = fixture();
  home();
  const main = page.mainFrame();
  main.url = () => base + "/apps/creator/";
  page.emit("framenavigated", main);
  main.url = () => base + "/home/";
  page.emit("framenavigated", main);
  assert.throws(() => watch.check(), /document/);
});

test("only the Viewer target can load its parser and every opening needs a new target", () => {
  for (const name of ["creator", "file-viewer"]) {
    const { watch, home, context, request, page } = fixture();
    home();
    const tab = {};
    context.emit("page", tab);
    request("/apps/file-viewer/reading/index.html", "document", { page: () => tab });
    watch.opened(name, tab);
    if (name === "creator") assert.throws(() => watch.check(), /parser/);
    else watch.check();
    assert.throws(() => watch.opened(name, tab), /target/);
    assert.throws(() => watch.opened(name, page), /target/);
  }
});

test("even a target that closed during Cancel is counted", () => {
  const { home, watch, context } = fixture();
  home();
  context.emit("page", {});
  assert.throws(() => watch.check(), /target/);
});
