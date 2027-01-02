#!/usr/bin/env node
// Chromium desktop and phone, --phone for WebKit, --model for the timed
// stand-in alone. No installed Home or purchase is needed for 5b.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const files = new Map();
for (const name of ["home-tab.js", "tab-client.js", "words.js", "words-client.js",
  "yes-no-sheet.js", "style.css", "answers.js"]) {
  files.set("/apps/home/" + name, await readFile(new URL("../capsules/home/browser/" + name, import.meta.url)));
}

const root = "https://home.test";
const header = '<meta name="viewport" content="width=device-width, initial-scale=1">';
const homePage = header + `<link rel="stylesheet" href="/apps/home/style.css">
  <div id="list" style="height:120px;overflow:auto">
    <div style="height:90px"></div><button id="row">Library</button><div style="height:200px"></div>
  </div><button id="other">Other</button>
  <script type="module">
    import { openHomeTab } from "/apps/home/home-tab.js";
    window.answers = [];
    window.returns = [];
    window.begin = (answer, direct) => {
      row.focus();
      list.scrollTop = 60;
      openHomeTab(answer, {
        direct, source: { window: 7, row: answer.opening, control: row, scroll: list },
        onReturn: (choice, source) => returns.push([choice, source.window, source.row])
      }).then(ok => answers.push(ok));
    };
    row.onclick = () => begin(window.prepared, true);
    document.addEventListener("click", event => {
      if (window.block && event.target.closest("a")) event.preventDefault();
    }, true);
  </script>`;
const appPage = header + `<main hidden></main><button id="back">Back</button>
  <script type="module">
    import { createTabClient } from "/apps/home/tab-client.js";
    const content = document.querySelector("main");
    const target = location.pathname.split("/")[2];
    window.stops = 0;
    window.client = createTabClient({ target, stop() { content.hidden = true; stops++; } });
    window.loaded = client.open(async start => {
      if (start.fail) throw Error("load failed");
      content.textContent = JSON.stringify(start);
      content.hidden = false;
    });
    back.onclick = () => client.done();
  </script>`;

// 5a stand-in. Each retry exchanges an unacknowledged opening for one
// successor, even if the response is lost. A reload reads the same item.
function runtime() {
  const rows = new Map();
  function launch(target, start, title = "Player") {
    const opening = crypto.randomUUID();
    const answer = { destination: "tab", target, opening, title };
    const request = { successes: 0 };
    rows.set(opening, { answer, start, request, status: "pending", acknowledged: false, reads: 0 });
    return answer;
  }
  function call({ opening, action, choice, visit, ask, ok, result, ...wish }) {
    const row = rows.get(opening);
    assert.ok(row);
    const { answer, request } = row;
    const state = () => ({ opening, status: row.status, acknowledged: row.acknowledged, choice: row.choice });
    row.asks ??= [];
    if (action === "retry" && row.next) return { ...state(), next: row.next };
    if (action === "cancel") {
      if (row.next) call({ opening: row.next.opening, action });
      row.status = "ended";
    }
    if (row.status === "ended") return state();
    switch (action) {
      case "status": {
        if (visit === undefined) return { ...state(), asks: row.asks.filter(it => !it.answer).map(({ id, wish }) => ({ id, wish })) };
        const answers = row.asks.filter(it => it.answer).map(it => it.answer);
        row.asks = row.asks.filter(it => !it.answer);
        return { ...state(), answers };
      }
      case "request": {
        const id = crypto.randomUUID();
        row.asks.push({ id, wish });
        return { ...state(), ask: id };
      }
      case "answer": {
        const waits = row.asks.find(it => it.id === ask && !it.answer);
        assert.ok(waits, "nobody waits for this answer");
        waits.answer = { ask, ok, ...(result && { result }) };
        break;
      }
      case "take_back":
        row.asks = row.asks.filter(it => it.id !== ask);
        break;
      case "start":
        row.reads++;
        row.left = false;
        row.visit = crypto.randomUUID();
        return { ...state(), target: answer.target, start: row.start, source: "Library", visit: row.visit };
      case "ready":
        if (visit === row.visit && row.status === "pending") {
          row.status = "ready";
          row.acknowledged = true;
          request.successes++;
        }
        break;
      case "failed":
        if (visit === row.visit && !row.acknowledged) row.status = "failed";
        break;
      case "leave":
        if (visit === row.visit) row.left = true; // Runtime expires it after the reload grace period.
        break;
      case "done":
        if (visit === row.visit && row.status === "ready") {
          row.status = "ended";
          row.choice = choice;
        }
        break;
      case "retry":
        if (row.acknowledged) break;
        row.status = "ended";
        row.next = launch(answer.target, row.start, answer.title);
        rows.get(row.next.opening).request = request;
        return { ...state(), next: row.next };
      default: assert.fail(action);
    }
    return state();
  }
  return { launch, call, rows };
}

async function exercise(browser, phone) {
  const context = await browser.newContext(phone
    ? { isMobile: true, hasTouch: true, viewport: { width: 375, height: 667 }, locale: "de-DE" }
    : { locale: "en-US" });
  context.setDefaultTimeout(8000);
  const { launch, rows, call } = runtime();
  const errors = [];
  context.on("page", page => page.on("pageerror", error => errors.push(error.message)));
  await context.route("**/*", async route => {
    const request = route.request();
    const { pathname } = new URL(request.url());
    if (pathname === "/api/apps/home/tab") {
      assert.equal(request.method(), "POST");
      const body = request.postDataJSON();
      const row = rows.get(body.opening);
      if (body.action === "ready") await row.hold;
      const json = call(body);
      if (body.action === "retry" && row.loseReply) {
        row.loseReply = false;
        return route.abort();
      }
      return route.fulfill({ json });
    }
    if (files.has(pathname)) return route.fulfill({ body: files.get(pathname),
      contentType: pathname.endsWith(".css") ? "text/css" : "text/javascript" });
    if (pathname === "/home/" || /^\/apps\/[a-z-]+\/$/.test(pathname)) {
      return route.fulfill({ contentType: "text/html; charset=utf-8", body: pathname === "/home/" ? homePage : appPage });
    }
    return route.fulfill({ status: 404 });
  });
  const home = await context.newPage();
  await home.goto(root + "/home/");
  const link = home.getByRole("link");
  const button = name => home.getByRole("button", { name, exact: true });
  const rowFor = answer => rows.get(answer.opening);
  const begin = async (answer, block = false) => {
    await home.evaluate(({ answer, block }) => { window.block = block; begin(answer, false); }, { answer, block });
    await link.waitFor();
    assert.equal(await link.getAttribute("target"), "_blank");
    assert.equal(await link.getAttribute("rel"), "noopener noreferrer");
    assert.equal(await link.evaluate(node => node.href), root + "/apps/" + answer.target + "/#opening=" + answer.opening);
    assert.ok((await link.boundingBox()).height >= 44);
  };
  const open = async (answer, direct = false) => {
    await home.evaluate(answer => { window.prepared = answer; window.block = false; }, answer);
    const page = context.waitForEvent("page");
    const press = direct ? home.locator("#row") : link;
    if (phone) await press.tap();
    else await press.click();
    const tab = await page;
    await tab.waitForLoadState();
    assert.deepEqual(await tab.evaluate(() => [!!window.opener, document.referrer]), [false, ""]);
    assert.equal(tab.url(), root + "/apps/" + answer.target + "/#opening=" + answer.opening);
    assert.equal(home.url(), root + "/home/");
    assert.equal(home.frames().length, 1);
    return tab;
  };
  const answered = async ok => {
    await home.waitForFunction(() => answers.length);
    assert.deepEqual(await home.evaluate(() => answers.splice(0)), [ok]);
  };
  const returned = async (answer, choice = "done") => {
    await home.bringToFront();
    await home.waitForFunction(() => returns.length);
    assert.deepEqual(await home.evaluate(() => returns.splice(0)), [[choice, 7, answer.opening]]);
    if (choice === "done") assert.deepEqual(await home.evaluate(() => [document.activeElement.id, list.scrollTop]), ["row", 60]);
  };
  const first = launch("file-viewer", { file: "first/report.pdf" }, "File Viewer");
  await begin(first);
  assert.equal(await link.innerText(), phone ? "File Viewer in neuem Tab öffnen" : "Open File Viewer in a new tab");
  const tab = await open(first);
  await answered(true);
  assert.equal(await tab.evaluate(() => loaded), true);
  await tab.reload();
  assert.equal(await tab.evaluate(() => loaded), true);
  assert.equal(rowFor(first).reads, 2);
  assert.deepEqual(JSON.parse(await tab.locator("main").innerText()), rowFor(first).start);
  await home.evaluate(() => { other.focus(); list.scrollTop = 0; });
  if (phone) {
    // A standalone browser may keep the tab open after Back.
    await tab.evaluate(() => { window.close = () => {}; });
    await tab.locator("#back").tap();
    await tab.getByText(/Schließe diesen Tab.*Home.*Library/).waitFor();
    const openHome = tab.getByRole("link", { name: "Home öffnen" });
    assert.equal(await openHome.getAttribute("href"), "/home/");
    assert.ok((await openHome.boundingBox()).height >= 44);
    assert.equal(await tab.evaluate(() => stops), 1);
    await returned(first);
    await tab.close();
  } else {
    // A native close can leave no final message. Simulate Runtime expiry.
    await tab.close();
    rowFor(first).status = "ended";
    await returned(first);
  }
  assert.equal(rowFor(first).request.successes, 1);
  if (!phone) {
    const slow = launch("elacity-player", { mint_id: "a".repeat(64) });
    let release;
    rowFor(slow).hold = new Promise(resolve => { release = resolve; });
    const pending = await open(slow, true);
    const again = button("Open again");
    await again.waitFor();
    assert.deepEqual(await home.evaluate(() => answers), []);
    assert.equal(rowFor(slow).reads, 1);
    release();
    await answered(true);
    assert.equal(await pending.evaluate(() => loaded), true);
    assert.equal(rowFor(slow).request.successes, 1);
    await pending.evaluate(() => { void client.done({ target: "library" }); });
    await returned(slow, { target: "library" });

    const cancelled = launch("creator", {}, "Creator");
    rowFor(cancelled).hold = new Promise(resolve => { release = resolve; });
    await begin(cancelled);
    const late = await open(cancelled);
    await late.locator("main").waitFor();
    await button("Cancel").click();
    await answered(false);
    release();
    assert.equal(await late.evaluate(() => loaded), false);
    assert.equal(rowFor(cancelled).request.successes, 0);
    await late.close();

    const blocked = launch("elacity-reader", { mint_id: "b".repeat(64) }, "Reader");
    await begin(blocked, true);
    await link.click();
    await again.waitFor();
    assert.match(await home.locator("dialog").innerText(), /The tab has not opened yet\. Check your tabs or allow pop-ups for Home\./);
    assert.deepEqual(await home.evaluate(() => answers), []);
    assert.equal(rowFor(blocked).reads, 0);
    assert.equal(context.pages().length, 1);
    rowFor(blocked).loseReply = true;
    await again.click();
    await button("Retry").click();
    const retry = rowFor(blocked).next;
    const reader = await open(retry);
    await answered(true);
    assert.equal(rowFor(blocked).status, "ended");
    assert.equal(rowFor(blocked).request.successes, 1);
    assert.deepEqual(JSON.parse(await reader.locator("main").innerText()), rowFor(blocked).start);
    assert.equal(context.pages().length, 2);
    await reader.locator("#back").click();
    await returned(blocked);

    const failed = launch("custody", { fail: true }, "Custody");
    await begin(failed);
    const broken = await open(failed);
    await button("Retry").waitFor();
    assert.equal(rowFor(failed).status, "failed");
    assert.deepEqual(await home.evaluate(() => answers), []);
    await button("Retry").click();
    await link.waitFor();
    await home.keyboard.press("Escape");
    await answered(false);
    assert.equal(rowFor(rowFor(failed).next).status, "ended");
    assert.equal(rowFor(failed).request.successes, 0);
    await broken.reload();
    await broken.getByText(/Reopen.*Home/).waitFor();
    assert.equal(await broken.locator("main").isVisible(), false);
    await broken.close();
  }
  assert.deepEqual(await home.evaluate(() => [answers, returns]), [[], []]);
  assert.deepEqual(errors, []);
  await context.close();
}

async function browserSmoke() {
  const { chromium, webkit } = await importProductSmokePlaywright();
  const phone = process.argv.includes("--phone");
  const browser = phone ? await webkit.launch() : await chromium.launch(productSmokeLaunchOptions());
  try {
    if (!phone) await exercise(browser, false);
    await exercise(browser, true);
    console.log("Home tab smoke passed", phone ? "WebKit phone layout" : "Chromium desktop and phone");
  } finally {
    await browser.close();
  }
}

// Drive races at exact points between polls, also on machines without a
// browser (--model). Use the same modules, operations and launch fixture.
async function model() {
  const { mock } = await import("node:test");
  const { openHomeTab } = await import("../capsules/home/browser/home-tab.js");
  const { createTabClient, tabOperation, tabsOfHome } = await import("../capsules/home/browser/tab-client.js");
  const { launch, rows, call } = runtime();
  const dialogs = [];
  function element(tag) {
    return {
      tag, style: {}, children: [], isConnected: true,
      append(...nodes) { this.children.push(...nodes); },
      replaceChildren(...nodes) { this.children = nodes; },
      setAttribute(name, value) { this[name] = value; },
      showModal() { assert.ok(this.isConnected); this.open = true; dialogs.push(this); },
      close() { this.open = false; },
      remove() { this.isConnected = false; },
      click() { this.onclick({ preventDefault() {} }); },
      focus() { document.activeElement = this; },
    };
  }
  globalThis.document = Object.assign(new EventTarget(), { body: element("body"), createElement: element });
  globalThis.window = Object.assign(new EventTarget(), { close() {} });
  globalThis.location = {};
  globalThis.fetch = mock.fn(async (path, options) => {
    assert.equal(path, "/api/apps/home/tab");
    assert.equal(options.method, "POST");
    const request = JSON.parse(options.body);
    const row = rows.get(request.opening);
    row.calls ??= [];
    row.calls.push(request.action);
    if (request.action === "status" && row.httpStatus) return { ok: false, status: row.httpStatus };
    const response = call(request);
    if (request.visit && row.visit && request.visit !== row.visit && row.status !== "ended") {
      Object.assign(response, { status: "ended", acknowledged: false, elsewhere: row.left ? "left" : "open" });
    }
    if (request.action === "start") Object.assign(response, row.startFields);
    if (request.action === "start") await row.holdStart;
    if (request.action === "retry" && row.retryFields) response.next = { ...response.next, ...row.retryFields };
    if (request.action === row.loseReply) {
      row.loseReply = false;
      throw Error("reply lost");
    }
    return { ok: true, json: () => response };
  });
  mock.timers.enable({ apis: ["setTimeout"] });
  const tick = async ms => {
    mock.timers.tick(ms);
    await new Promise(resolve => setImmediate(resolve));
  };
  const actions = () => dialogs.findLast(dialog => dialog.open && dialog.className === "home-sheet")
    .children.at(-1).children;
  const button = text => {
    const node = actions().find(node => node.textContent === text);
    assert.ok(node, "Missing " + text);
    return node;
  };
  const seen = [];
  const answers = [];
  const row = answer => rows.get(answer.opening);
  const control = element("button");
  const scroll = { isConnected: true, scrollTop: 40, scrollLeft: 0,
    scrollTo(x, y) { this.scrollTop = y; this.scrollLeft = x; } };
  function begin(answer, direct = false) {
    const result = openHomeTab(answer, { direct, source: { window: 7, row: answer.opening, control, scroll },
      onReturn: (choice, source) => seen.push([choice, source.row, source.window]) });
    assert.equal(openHomeTab(answer), result);
    result.then(ok => answers.push(ok));
    const link = actions()[0];
    assert.equal(link.target, "_blank");
    assert.equal(link.rel, "noopener noreferrer");
    assert.equal(link.href, "/apps/" + answer.target + "/#opening=" + answer.opening);
    return link;
  }
  function client(answer, more = {}) {
    location.hash = "#opening=" + answer.opening;
    return createTabClient({ ...more, target: answer.target, stop() { row(answer).stops = (row(answer).stops || 0) + 1; } });
  }

  const contentLaunch = launch("content", {}, "Reader");
  for (const fields of [{ destination: "window" }, { target: "unknown" }, { opening: "a/b" }, { title: " " }]) {
    assert.throws(() => openHomeTab({ ...contentLaunch, target: "creator", ...fields }), /invalid app launch/);
  }
  const person = new AbortController();
  const viewing = openHomeTab({ ...contentLaunch, viewer: "elacity-reader" }, { signal: person.signal });
  assert.equal(actions()[0].href, "/apps/elacity-reader/#opening=" + contentLaunch.opening);
  actions()[0].click();
  person.abort();
  await tick(0);
  assert.deepEqual(row(contentLaunch).calls, ["cancel"]);
  assert.equal(row(contentLaunch).status, "ended");
  assert.equal(await viewing, false);

  for (const hash of ["", "#opening=a/b"]) {
    location.hash = hash;
    const calls = fetch.mock.callCount();
    let stops = 0;
    const invalid = createTabClient({ target: "creator", stop() { stops++; } });
    assert.equal(await invalid.open(() => assert.fail("invalid opening")), false);
    assert.equal(fetch.mock.callCount(), calls);
    assert.equal(stops, 1);
  }

  for (const field of ["target", "opening"]) {
    const item = launch("creator", {});
    row(item).status = "failed";
    row(item).retryFields = field === "target" ? { target: "custody" } : { opening: item.opening };
    begin(item, true);
    await tick(0);
    button("Retry").click();
    await tick(0);
    assert.deepEqual(row(item).calls, ["status", "status", "retry"]);
    button("Retry");
    button("Cancel").click();
    await tick(0);
    assert.deepEqual(answers.splice(0), [false]);
    assert.equal(row(row(item).next).status, "ended");
  }

  const offered = launch("creator", {});
  const offer = begin(offered);
  row(offered).httpStatus = 503;
  window.dispatchEvent(new Event("pageshow"));
  document.dispatchEvent(new Event("visibilitychange"));
  await tick(400);
  assert.equal(row(offered).calls, undefined);
  assert.equal(actions()[0], offer);
  row(offered).httpStatus = 0;
  offer.click();
  document.dispatchEvent(new Event("visibilitychange"));
  await tick(0);
  await tick(3000);
  button("Open again");
  button("Cancel").click();
  await tick(0);
  assert.deepEqual(answers.splice(0), [false]);

  const fast = launch("creator", {});
  const link = begin(fast);
  const opened = client(fast);
  assert.equal(await opened.open(() => {}), true);
  document.dispatchEvent(new Event("visibilitychange"));
  link.click();
  await new Promise(resolve => setImmediate(resolve)); // Let an in-flight status beat the click timer.
  await tick(0);
  assert.deepEqual(answers.splice(0), [true]);
  await opened.done();
  await tick(3000);
  assert.deepEqual(seen.splice(0), [["done", fast.opening, 7]]);

  const expired = launch("creator", {});
  begin(expired, true);
  row(expired).status = "ended";
  await tick(0);
  assert.deepEqual(answers.splice(0), [false]);
  assert.deepEqual(seen, [], "An unopened tab cannot report Done");

  for (const fields of [{ source: undefined }, { source: " " }, { source: 1 }, { start: [] },
    { visit: 1 }, { visit: " " }, { target: "custody" }]) {
    const item = launch("creator", {});
    row(item).startFields = fields;
    let reads = 0;
    assert.equal(await client(item).open(() => reads++), false, JSON.stringify(fields));
    assert.equal(reads, 0);
    assert.deepEqual(row(item).calls, ["start"]);
    assert.equal(row(item).stops, 1);
  }

  for (const status of [401, 403, 423]) {
    const item = launch("file-viewer", { file: "private.pdf" });
    const content = element("main");
    assert.equal(await client(item).open(() => document.body.replaceChildren(content)), true);
    row(item).httpStatus = 503;
    await tick(5000);
    assert.equal(document.body.children[0], content);
    row(item).httpStatus = status;
    if (status === 403) document.dispatchEvent(new Event("visibilitychange"));
    await tick(status === 403 ? 0 : 5000);
    assert.equal(row(item).stops, 1, "Stop on HTTP " + status);
    assert.match(document.body.children[0].children[0].textContent, /Reopen.*Home/);
    await tick(5000);
    assert.deepEqual(row(item).calls, ["start", "ready", "status", "status"]);
  }

  const blocked = launch("elacity-player", { mint_id: "a".repeat(64) });
  begin(blocked).click();
  await tick(0);
  await tick(3000);
  assert.deepEqual(answers, []);
  assert.equal(row(blocked).reads, 0);
  row(blocked).loseReply = "retry";
  button("Open again").click();
  await tick(0);
  await tick(1000); // The first retry succeeded but Home lost the reply.
  assert.deepEqual(answers, []);
  button("Retry").click();
  await tick(0);
  const replacement = row(blocked).next;
  assert.equal(row(blocked).status, "ended");
  assert.deepEqual(row(blocked).calls.slice(-4), ["status", "retry", "status", "retry"]);
  assert.ok(actions()[0].href.endsWith(replacement.opening));
  actions()[0].click();
  await tick(0);
  const second = client(replacement);
  row(replacement).loseReply = "ready";
  assert.equal(await second.open(start => assert.deepEqual(start, row(blocked).start)), true);
  await tick(400);
  assert.deepEqual(answers.splice(0), [true]);
  assert.equal(row(blocked).request.successes, 1);
  await second.done({ target: "library" });
  await tick(2000);
  assert.deepEqual(seen.splice(0), [[{ target: "library" }, blocked.opening, 7]]);

  const slow = launch("creator", {}, "Creator");
  begin(slow, true);
  await tick(0);
  const waiting = client(slow);
  let accept;
  const loading = waiting.open(() => new Promise(resolve => { accept = resolve; }));
  await tick(3000);
  assert.deepEqual(answers, []);
  accept();
  assert.equal(await loading, true);
  button("Open again").click(); // Ready arrived between the warning and retry.
  await tick(0);
  assert.deepEqual(answers.splice(0), [true]);
  assert.equal(row(slow).next, undefined);
  assert.equal(row(slow).request.successes, 1);
  document.hidden = true;
  document.dispatchEvent(new Event("visibilitychange"));
  scroll.scrollTop = 0;
  document.activeElement = null;
  document.hidden = false;
  document.dispatchEvent(new Event("visibilitychange"));
  await tick(0);
  assert.equal(document.activeElement, control);
  assert.equal(scroll.scrollTop, 40);
  assert.deepEqual(seen, []);
  assert.equal(row(slow).status, "ready");
  document.hidden = true;
  document.dispatchEvent(new Event("visibilitychange"));
  await waiting.done();
  await tick(2000);
  assert.deepEqual(seen, []);
  document.hidden = false;
  document.dispatchEvent(new Event("visibilitychange"));
  assert.deepEqual(seen.splice(0), [["done", slow.opening, 7]]);
  assert.equal(document.activeElement, control);
  assert.equal(scroll.scrollTop, 40);
  assert.match(dialogs.at(-1).children[0].textContent, /Close this tab and select Home.*Library/);
  assert.equal(dialogs.at(-1).children[1].href, "/home/");
  assert.ok(parseInt(dialogs.at(-1).children[1].style.minHeight, 10) >= 44);

  const cancel = launch("custody", {}, "Custody");
  begin(cancel).click();
  await tick(0);
  let pendingSignal;
  const late = client(cancel).open((start, signal) => new Promise(resolve => {
    pendingSignal = signal;
    accept = resolve;
  }));
  await tick(0);
  button("Cancel").click();
  await tick(0);
  await tick(5000);
  assert.equal(pendingSignal.aborted, true);
  accept();
  assert.equal(await late, false);
  assert.deepEqual(answers.splice(0), [false]);
  assert.equal(row(cancel).request.successes, 0);

  const failed = launch("elacity-reader", { mint_id: "b".repeat(64) }, "Reader");
  begin(failed).click();
  await tick(0);
  assert.equal(await client(failed).open(() => { throw Error("load"); }), false);
  await tick(400);
  const retryControl = button("Retry");
  await tick(400);
  assert.equal(button("Retry"), retryControl, "Polling must keep the focused Retry control");
  button("Retry").click();
  await tick(0);
  assert.equal(row(failed).status, "ended");
  button("Cancel").click();
  await tick(0);
  assert.equal(row(row(failed).next).status, "ended");
  assert.deepEqual(answers.splice(0), [false]);
  assert.equal(row(failed).request.successes, 0);

  const files = ["a", "b"].map(dir => launch("file-viewer", { file: dir + "/report.pdf" }, "File Viewer"));
  for (const answer of files) {
    begin(answer).click();
    await tick(0);
    const tab = client(answer);
    const load = tab.open(start => assert.deepEqual(start, row(answer).start));
    assert.equal(tab.open(() => assert.fail("duplicate read")), load);
    assert.equal(await load, true);
    await tick(400);
  }
  assert.deepEqual(answers.splice(0), [true, true]);
  window.dispatchEvent(new Event("pagehide"));
  for (const answer of files) {
    assert.equal(row(answer).left, true);
    assert.equal(await client(answer).open(start => assert.deepEqual(start, row(answer).start)), true);
    assert.equal(row(answer).reads, 2);
    assert.equal(row(answer).request.successes, 1);
    row(answer).status = "ended"; // Native close or expiry, no Done.
    await tick(2000);
    assert.deepEqual(seen.splice(0), [["done", answer.opening, 7]]);
    assert.equal(await client(answer).open(() => assert.fail("stale read")), false);
  }
  await tick(5000);
  assert.deepEqual([answers, seen], [[], []]);
  // The tab asks Home, which asks the person while they look at it, one thing at a time.
  const asker = launch("custody", {}, "Custody");
  const put = [];
  openHomeTab(asker, { direct: true, onAsk: (wish, about) => new Promise(resolve => put.push({ wish, about, resolve })) }).then(ok => answers.push(ok));
  await tick(0);
  const asks = client(asker);
  assert.equal(await asks.open(() => {}), true);
  await tick(400);
  assert.deepEqual(answers.splice(0), [true]);
  const sheetOf = () => dialogs.findLast(dialog => dialog.open && dialog.children[0]?.textContent.startsWith("Switch to Home"));
  const outcome = promise => { const is = { settled: false }; promise.then(value => Object.assign(is, { settled: true, value })); return is; };
  document.hidden = true;
  const yes = outcome(asks.ask("home:passkey", { step: "pool", request: { id: 1 } }));
  await tick(2000);
  assert.ok(sheetOf(), "the tab says where to go on");
  assert.equal(put.length, 0, "nobody looks at Home");
  document.hidden = false;
  document.dispatchEvent(new Event("visibilitychange"));
  await tick(0);
  assert.deepEqual([put.length, put[0].wish], [1, { operation: "home:passkey", step: "pool", request: { id: 1 } }]);
  assert.deepEqual([put[0].about.opening, put[0].about.app, put[0].about.title], [asker.opening, "custody", "Custody"]);
  await tick(4000);
  assert.equal(put.length, 1, "one question is put once");
  put.shift().resolve({ ok: true, result: { step_up_token: "proof" } });
  await tick(0);
  await tick(1000);
  await tick(0);
  assert.deepEqual(yes.value, { ok: true, result: { step_up_token: "proof" } });
  assert.equal(sheetOf(), undefined, "the draft is there again");
  // A no carries nothing. Cancel in the tab takes the question away in Home too.
  const no = outcome(asks.ask("home:copy", { purpose: "Card", text: "abc" }));
  await tick(2000);
  put.shift().resolve({ ok: false, result: { step_up_token: "proof" } });
  await tick(0);
  await tick(1000);
  await tick(0);
  assert.deepEqual(no.value, { ok: false, result: undefined });
  const back = outcome(asks.ask("home:recovery"));
  await tick(2000);
  assert.equal(put[0].about.signal.aborted, false);
  sheetOf().children[1].onclick();
  await tick(0);
  assert.deepEqual(back.value, { ok: false, cancelled: true });
  await tick(2000);
  assert.equal(put[0].about.signal.aborted, true, "Home's sheet stays although nobody waits");
  put.shift().resolve({ ok: true, result: { late: true } });
  await tick(0);
  assert.equal(row(asker).calls.filter(action => action === "answer").length, 2, "a late answer goes nowhere");
  // A tab that ends asks for nothing any more.
  const last = outcome(asks.ask("home:recovery"));
  await tick(2000);
  row(asker).status = "ended";
  await tick(2000);
  assert.deepEqual([last.value, put.shift().about.signal.aborted, sheetOf()], [{ ok: false }, true, undefined]);
  // Who speaks: a tab names its opening, and Home's page has its own launch.
  const spoken = () => fetch.mock.calls.at(-1).arguments[1].headers["x-elastos-home-token"];
  await tabOperation(asker.opening, "status");
  assert.equal(spoken(), undefined);
  tabsOfHome(() => "home-launch");
  await tabOperation(asker.opening, "status");
  assert.equal(spoken(), "home-launch");
  globalThis.origin = "null";
  await tabOperation(asker.opening, "status");
  assert.equal(spoken(), asker.opening);
  delete globalThis.origin;

  // The same link in a second tab. A draft in the first one stays, and the person says which goes on.
  const twice = launch("creator", {}, "Creator");
  let draft = true;
  const page = element("main");
  const shown = () => document.body.children[0];
  const beside = () => dialogs.findLast((dialog) => dialog.open && dialog["aria-label"]?.includes("another tab"));
  const firstTab = client(twice, { keeps: () => draft });
  assert.equal(await firstTab.open(() => document.body.replaceChildren(page)), true);
  const secondTab = client(twice, { keeps: () => draft });
  assert.equal(await secondTab.open(() => {}), true);
  const waits = outcome(firstTab.ask("home:recovery"));
  await tick(0);
  assert.deepEqual([shown(), waits.value, row(twice).stops], [page, { ok: false }, undefined], "the draft is gone");
  assert.match(beside().children[0].textContent, /another tab.*still here/);
  await tick(5000);
  assert.equal(shown(), page);
  row(twice).loseReply = "start";
  await beside().children[1].onclick();
  assert.match(beside().children[0].textContent, /did not work/);
  await beside().children[1].onclick();
  assert.equal(beside(), undefined);
  await tick(5000);
  assert.ok(beside(), "now the other one says it");
  await tick(5000);
  // The one that has the item closes, and the other goes on by itself.
  row(twice).left = true;
  await tick(5000);
  await tick(0);
  assert.equal(beside(), undefined);
  assert.equal(row(twice).left, false);
  // Without a draft there is nothing to keep, and a locked Home keeps nothing on the screen.
  draft = false;
  await tick(5000);
  assert.equal(row(twice).stops, 1);
  assert.match(shown().children[0].textContent, /Reopen.*Home/);
  draft = true;
  const lock = launch("creator", {}, "Creator");
  assert.equal(await client(lock, { keeps: () => true }).open(() => document.body.replaceChildren(page)), true);
  row(lock).visit = "of another page";
  await tick(5000);
  assert.ok(beside());
  row(lock).httpStatus = 423;
  await tick(5000);
  assert.deepEqual([row(lock).stops, shown() === page], [1, false], "a draft stands on a locked Home");

  // The person presses "Go on here", and the browser says at the same moment that the page is in front again.
  const racing = launch("elacity-player", { mint_id: "c".repeat(64) }, "Player");
  let paused = 0;
  assert.equal(await client(racing, { keeps: () => true, pause: () => { paused += 1; } })
    .open(() => document.body.replaceChildren(page)), true);
  row(racing).visit = "of another page";
  await tick(5000);
  assert.equal(paused, 1, "the film goes on behind the question");
  let arrive;
  row(racing).holdStart = new Promise((resolve) => { arrive = resolve; });
  const sheet = beside();
  const pressed = [sheet.children[1].onclick(), sheet.children[1].onclick()];
  document.dispatchEvent(new Event("visibilitychange"));
  await tick(0);
  arrive();
  await Promise.all(pressed);
  await tick(0);
  assert.equal(sheet.open, false);
  await tick(5000);
  await tick(0);
  assert.deepEqual([shown() === page, row(racing).stops, beside() === sheet, paused], [true, undefined, false, 1], "the item came back and went away again");
  assert.equal(row(racing).calls.filter((action) => action === "start").length, 2, "two presses take it back twice");
  row(racing).status = "ended";
  await tick(5000);
  assert.equal(row(racing).stops, 1);

  const restored = launch("creator", {}, "Creator");
  assert.equal(await client(restored).open(() => {}), true);
  const persisted = type => Object.assign(new Event(type), { persisted: true });
  window.dispatchEvent(persisted("pagehide"));
  assert.equal(document.body.hidden, true);
  row(restored).status = "ended";
  window.dispatchEvent(persisted("pageshow"));
  await tick(0);
  assert.equal(row(restored).stops, 1);
  assert.equal(document.body.hidden, false);
  assert.match(dialogs.at(-1).children[0].textContent, /Reopen.*Home/);
  const leaving = launch("creator", {}, "Creator");
  begin(leaving).click();
  await tick(0);
  window.dispatchEvent(new Event("pagehide"));
  await tick(0);
  assert.equal(row(leaving).status, "ended");
  assert.deepEqual(answers, [false]);
  mock.timers.reset();
  console.log("Home tab lifecycle passed");
}

if (!process.argv.includes("--model")) await browserSmoke();
await model();
