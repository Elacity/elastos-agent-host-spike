import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import test from "node:test";
import { BrowserTabs, MinimalWebSocketClient, answerBrowserPageQuestion, browserTabsInput, currentBrowserPageState, ownerBrowserInput } from "./browser-selkies-control-service.mjs";

// In-memory socket and peer.
function wire(t, respond = () => {}, signalTimeoutMs = 2000) {
  const page = { debugger_url: "ws://fixture.invalid/page" };
  const inputs = [];
  let connections = 0;
  t.mock.method(MinimalWebSocketClient.prototype, "connect", async function () {
    const connection = ++connections;
    this.closed = false;
    this.socket = {
      destroy() { this.destroyed = true; },
      write: frame => {
        if (frame[0] === 0x88) return;
        assert.equal(frame[0], 0x81);
        assert.ok(frame[1] & 0x80);
        const size = frame[1] & 127;
        const offset = size === 127 ? 10 : size === 126 ? 4 : 2;
        const length = size === 127 ? Number(frame.readBigUInt64BE(2)) : size === 126 ? frame.readUInt16BE(2) : size;
        const body = frame.subarray(offset + 4);
        assert.equal(length, body.length);
        for (let i = 0; i < length; ++i) body[i] ^= frame[offset + i % 4];
        const message = JSON.parse(body.toString());
        if (message.method.startsWith("Input.")) inputs.push(message);
        queueMicrotask(() => {
          if (!respond(message, connection, this)) {
            this.textHandler(JSON.stringify({ id: message.id, sessionId: message.sessionId, result: {} }));
          }
        });
      },
    };
  });
  const send = event => ownerBrowserInput({ signalTimeoutMs }, page, { type: "paste_text", ...event });
  return { page, inputs, send, connections: () => connections };
}

test("one masked frame per full or escaped paste", async t => {
  const { inputs, send } = wire(t);
  for (const text of ["x".repeat(65536), "\n".repeat(33000), '"é"\t'.repeat(13000)]) {
    assert.equal((await send({ text })).accepted, true);
    assert.equal(inputs.length, 1);
    const { method, params } = inputs.shift();
    assert.equal(method, "Input.insertText");
    assert.deepEqual(params, { text });
  }
  await assert.rejects(send({ text: "x".repeat(65537) }), /too large/);
  assert.deepEqual(inputs, []);
});

test("only paste gets larger frames in a tab", async t => {
  const { page, inputs, send } = wire(t);
  await send({ text: "first" });
  const tabs = new BrowserTabs({ config: {
    browserControl: { endpoint: "http://fixture.invalid", timeoutMs: 2000 },
    displaySurface: { stream: { width: 1280, height: 720 } },
  } });
  tabs.browser = page._cdp;
  const tab = await tabs.prepare("session", "target");
  const text = "x".repeat(65536);
  await ownerBrowserInput({}, tab, { type: "paste_text", text });
  assert.equal(inputs.length, 2);
  assert.equal(inputs[1].sessionId, "session");
  assert.equal(inputs[1].params.text, text);
  assert.throws(() => tab._cdp.request("Other", { text }), /too large/);
});

test("a tab has the time zone and the languages of its session before it runs, and only those", async t => {
  const sent = [], held = [];
  let runs = false;
  const { page } = wire(t, ({ id, sessionId, method, params }, _, socket) => {
    if (!sessionId) return false;
    // Chromium answers a page that waits for its start when the page runs.
    sent.push([method, params]);
    held.push({ id, sessionId, result: {} });
    runs ||= method === "Runtime.runIfWaitingForDebugger";
    if (runs) for (const answer of held.splice(0)) socket.textHandler(JSON.stringify(answer));
    return true;
  });
  await ownerBrowserInput({}, page, { type: "paste_text", text: "first" });
  const settings = async (viewer) => {
    const tabs = new BrowserTabs({ launchRequest: { viewer }, config: {
      browserControl: { endpoint: "http://fixture.invalid", timeoutMs: 2000 },
      displaySurface: { stream: { width: 1280, height: 720 } },
    } });
    tabs.browser = page._cdp;
    sent.length = held.length = 0;
    runs = false;
    await tabs.prepare("session", "target");
    const run = sent.findIndex(([method]) => method === "Runtime.runIfWaitingForDebugger");
    const all = sent.filter(([method]) => /Timezone|Locale|UserAgent/.test(method));
    assert.deepEqual(sent.slice(0, run).filter(one => all.includes(one)), all, "a setting comes after the start");
    return all;
  };
  assert.deepEqual(await settings({ time_zone: "Europe/Berlin", languages: ["de-DE", "en"] }), [
    ["Emulation.setTimezoneOverride", { timezoneId: "Europe/Berlin" }],
    ["Emulation.setLocaleOverride", { locale: "de-DE" }],
    ["Emulation.setUserAgentOverride", { userAgent: "", acceptLanguage: "de-DE,en" }],
  ]);
  // A Home that did not say them: the website learns nothing about the person's device.
  assert.deepEqual(await settings(undefined), []);
  assert.deepEqual(await settings({ time_zone: null, languages: [] }), []);
});

// Chromium with one window: it knows its pages, and is gone with the last one.
async function windowWith(t, first, { wallet, proxy } = {}) {
  const chromium = { pages: new Map([[first, "session:0"]]), made: [], told: [], ended: false, shown: first };
  let count = 0, socket = null;
  const say = (message) => socket.textHandler(JSON.stringify(message));
  const { page: line } = wire(t, ({ id, sessionId, method, params }, _, connection) => {
    socket = connection;
    if (sessionId && method === "Runtime.evaluate") chromium.told.push(params);
    if (sessionId) say({ id, sessionId, result: method === "Runtime.evaluate" ? { result: { value: "visible" } } : {} });
    else if (method !== "Target.createTarget") return false;
    else if (chromium.ended) say({ id, error: { message: "no window" } });
    else {
      const targetId = `made:${++count}`;
      chromium.made.push(params);
      say({ id, result: { targetId } });
      chromium.opens(targetId);
    }
    return true;
  });
  chromium.opens = (targetId, openerId = "") => {
    chromium.pages.set(targetId, `session:${targetId}`);
    say({ method: "Target.attachedToTarget", params: { sessionId: `session:${targetId}`, targetInfo: { type: "page", targetId, openerId } } });
  };
  chromium.says = (targetId, method, params) => say({ sessionId: chromium.pages.get(targetId), method, params });
  chromium.closes = (targetId) => {
    chromium.pages.delete(targetId);
    chromium.ended ||= chromium.pages.size === 0;
    say({ method: "Target.targetDestroyed", params: { targetId } });
  };
  const control = http.createServer((request, response) => {
    const [, , deed, targetId] = decodeURIComponent(request.url).split("/");
    if (deed === "activate") chromium.shown = targetId;
    response.end("{}");
    if (deed === "close") chromium.closes(targetId);
  });
  await new Promise((resolve) => control.listen(0, "127.0.0.1", resolve));
  t.after(() => { control.closeAllConnections(); control.close(); });
  await ownerBrowserInput({}, line, { type: "paste_text", text: "first" });
  const session = { pageId: "page:test", browserPage: null, wallet, config: {
    runtimeFetchProxyUrl: proxy,
    browserControl: { kind: "cdp_http", endpoint: `http://127.0.0.1:${control.address().port}`, timeoutMs: 2000 },
    displaySurface: { stream: { width: 1280, height: 720 } },
  } };
  const tabs = session.tabs = new BrowserTabs(session);
  tabs.browser = line._cdp;
  session.browserPage = await tabs.prepare("session:0", first, "");
  t.after(async () => {
    session.browserPage._stopWalletBridgeWatch();
    await tabs.close();
  });
  tabs.browser.onEvent("Target.attachedToTarget", (params) => tabs.attached(params));
  tabs.browser.onEvent("Target.targetDestroyed", (params) => tabs.destroyed(params.targetId));
  tabs.list(session.browserPage);
  const until = async (label, is) => {
    for (let left = 200; left > 0; left -= 1) {
      if (is()) return;
      await new Promise(resolve => setTimeout(resolve, 10));
    }
    assert.fail(`${label}: ${JSON.stringify(tabs.state())}`);
  };
  return { chromium, session, tabs, until };
}

test("a website that closes the only tab leaves an empty one, and Browser goes on", async t => {
  const { chromium, session, tabs, until } = await windowWith(t, "shop");
  assert.deepEqual(chromium.made, [], "a session without pages of websites has no page that nobody sees");
  chromium.opens("sign-in", "shop");
  await until("the sign-in in front", () => tabs.state().tabs.length === 2 && session.browserPage.target_id === "sign-in" && tabs.empty);
  assert.deepEqual(chromium.made, [{ url: "about:blank", background: true }]);
  assert.equal(chromium.shown, "sign-in", "the page that stands ready is behind");
  assert.equal(tabs.state().tabs.length, 2, "and on no list");

  await tabs.closeTab("tab:1");
  chromium.closes("sign-in");
  await until("an empty tab in front", () => tabs.state().tabs.length === 1 && tabs.state().front === tabs.state().tabs[0].id
    && session.browserPage.target_id === "made:1" && chromium.shown === "made:1");
  assert.equal(chromium.ended, false);
  assert.equal(session.browserPage._cdp.closed, false, "the tab in front is alive");
  assert.equal(tabs.empty, null);

  // The next website gets the same, and a page that stands ready is not left behind.
  chromium.opens("print", "made:1");
  await until("the next one", () => session.browserPage.target_id === "print" && tabs.empty);
  chromium.closes(tabs.empty.target_id);
  await until("one that is gone does not stand ready", () => !tabs.empty);
  chromium.opens("help", "print");
  await until("another one ready", () => session.browserPage.target_id === "help" && tabs.empty);
  await tabs.close();
  assert.deepEqual([...chromium.pages.keys()], ["help"], "the session closes the page in front itself");
});

test("the answer about another tab says whether that one asks something", async t => {
  const { chromium, session, tabs, until } = await windowWith(t, "shop");
  chromium.opens("bank", "shop");
  await until("the bank in front", () => session.browserPage.target_id === "bank" && tabs.empty);
  session.browserPage._cdp.question = { id: "page-question:1", kind: "confirm" };
  const show = async (tab) => {
    const answer = await browserTabsInput(session, { type: "tabs", command: "show", tab });
    assert.equal(answer.accepted, true);
    return [answer.page_question, answer.wallet_notice];
  };
  assert.deepEqual(await show("tab:1"), [null, null]);
  assert.deepEqual(await show("tab:2"), [{ id: "page-question:1", kind: "confirm" }, null]);
});

test("a tab that is not in front asks Wallet when the person goes to it, and not before", async t => {
  const asked = [];
  const home = http.createServer(async (request, response) => {
    let body = "";
    for await (const part of request) body += part;
    asked.push([new URL(request.url).pathname, JSON.parse(body).page_url]);
    response.end(JSON.stringify({ approval_request: { request_id: `request:${asked.length}`, status: "pending", expires_at: 1 } }));
  });
  await new Promise((resolve) => home.listen(0, "127.0.0.1", resolve));
  t.after(() => { home.closeAllConnections(); home.close(); });
  const wallet = { home_token: "token", account_access_url: "http://home.invalid/ask", accounts: [{
    account_id: "wallet:one", chain_namespace: "eip155:20", address: `0x${"1".repeat(40)}`, proof_type: "managed_evm",
  }] };
  const { chromium, session, tabs, until } = await windowWith(t, "shop", { wallet, proxy: new URL(`http://127.0.0.1:${home.address().port}`) });
  const stands = (page, number) => {
    chromium.says(page, "Page.frameNavigated", { frame: { id: page, url: `https://${page}.example/pay` } });
    chromium.says(page, "Runtime.executionContextCreated", { context: { id: number, uniqueId: `${page}:${number}`, origin: `https://${page}.example`, auxData: { isDefault: true, frameId: page } } });
  };
  const asks = (page, number, message = { action: "requestAccounts", body: {} }) =>
    chromium.says(page, "Runtime.bindingCalled", { name: "__elastosBrowserWalletRuntime", executionContextId: number, payload: JSON.stringify({ id: `wallet:${number}`, ...message }) });
  const answered = (page, number) => chromium.told.find((told) => told.uniqueContextId === `${page}:${number}` && told.expression.includes("WalletRuntimeResult"));
  const show = (tab) => browserTabsInput(session, { type: "tabs", command: "show", tab });

  stands("shop", 1);
  asks("shop", 1);
  await until("the tab in front asks at once", () => asked.length === 1 && answered("shop", 1));

  chromium.opens("bank", "shop");
  await until("the bank in front", () => session.browserPage.target_id === "bank" && tabs.empty);
  stands("shop", 2);
  asks("shop", 2);
  await new Promise((resolve) => setTimeout(resolve, 600));
  assert.equal(asked.length, 1, "nobody looks at the shop now");
  assert.equal(answered("shop", 2), undefined, "and it is told nothing");
  await show("tab:1");
  await until("the shop asks when it is in front", () => asked.length === 2 && answered("shop", 2));
  assert.deepEqual(asked.at(-1), ["/ask", "https://shop.example/pay"]);

  stands("bank", 3);
  asks("bank", 3);
  chromium.says("bank", "Runtime.executionContextDestroyed", { executionContextId: 3 });
  stands("bank", 4);
  await show("tab:2");
  await new Promise((resolve) => setTimeout(resolve, 600));
  assert.equal(asked.length, 2, "a page that is gone asks nothing any more");

  await show("tab:1");
  asks("bank", 4);
  await new Promise((resolve) => setTimeout(resolve, 600));
  chromium.says("bank", "Runtime.executionContextDestroyed", { executionContextId: 4 });
  stands("bank", 5);
  await show("tab:2");
  await new Promise((resolve) => setTimeout(resolve, 600));
  assert.equal(asked.length, 2, "nor does one that went while it waited");

  // The person takes another address while the shop waits for them.
  const { walletRuntime } = tabs.tabs.get("tab:1")._cdp;
  walletRuntime.pendingAccountAccess.clear();
  asks("shop", 2);
  await new Promise((resolve) => setTimeout(resolve, 300));
  assert.equal(asked.length, 2);
  const [one] = walletRuntime.wallet.accounts;
  walletRuntime.wallet.accounts = [{ ...one, account_id: "wallet:two", address: `0x${"2".repeat(40)}` }];
  walletRuntime.wallet.default_account_id = "wallet:two";
  await show("tab:1");
  await until("the shop asks again", () => asked.length === 3 && walletRuntime.pendingAccountAccess.size === 1);
  assert.equal([...walletRuntime.pendingAccountAccess.values()][0].accountId, "wallet:two", "it waits for the address that Wallet asks about");

  // Nobody comes. The page hears it while Home still has half a minute for an answer.
  let ahead = 0;
  const now = performance.now();
  t.mock.method(performance, "now", () => now + ahead);
  asks("bank", 5);
  await new Promise((resolve) => setTimeout(resolve, 300));
  ahead = 19_999;
  await new Promise((resolve) => setTimeout(resolve, 600));
  assert.equal(answered("bank", 5), undefined, "it still waits");
  ahead = 20_000;
  await until("the bank hears that nobody came", () => answered("bank", 5));
  assert.match(answered("bank", 5).expression, /code\W+-32002\b/, "not now, which is no refusal of the person");
  await show("tab:2");
  await new Promise((resolve) => setTimeout(resolve, 600));
  assert.equal(asked.length, 3, "and Wallet is not asked for it any more");
});

test("the first tab of a window knows whether it is in front, and over a new connection too", async t => {
  let drop = false;
  const { page, send } = wire(t, ({ method }, n, socket) => drop && n === 1 && method === "Page.enable" && disconnect(socket));
  await send({ text: "first" });
  const first = page._cdp;
  assert.equal(first.inFront, undefined, "a page without tabs has nobody beside it");
  const session = { browserPage: page, config: { browserControl: { timeoutMs: 2000 } } };
  page._stopWalletBridgeWatch = () => {};
  new BrowserTabs(session).list(page);
  drop = true;
  await send({ text: "second" });
  assert.notEqual(page._cdp, first, "the connection is another one");
  for (const cdp of [first, page._cdp]) assert.equal(cdp.inFront(), true);
  session.browserPage = { target_id: "another" };
  for (const cdp of [first, page._cdp]) assert.equal(cdp.inFront(), false, "another tab is in front now");
});

const letter = { text: "a", press: { code: "KeyA", shift: false, repeat: false } };
const turn = () => new Promise(resolve => setImmediate(resolve));
function disconnect(socket) { socket.closeHandler(); return true; }

for (const step of ["Page.enable", "Runtime.enable"]) {
  for (const event of [letter, { text: "word" }]) {
    test(`retry ${event.text} after a drop in ${step}`, async t => {
      let drop = false;
      const { send, inputs, connections } = wire(t, ({ method }, n, socket) =>
        drop && n === 1 && method === step && disconnect(socket));
      await send({ text: "first" });
      inputs.length = 0;
      drop = true;
      assert.equal((await send(event)).accepted, true);
      assert.equal(connections(), 2);
      assert.deepEqual(inputs.map(m => m.params.type ?? m.method),
        event.press ? ["keyDown", "keyUp"] : ["Input.insertText"]);
    });
  }
}

for (const event of [letter, { text: "word" }]) {
  test(`${event.text} goes once over the next connection when the first one closes just before it`, async t => {
    let drop = false;
    const { send, inputs, connections } = wire(t, ({ id, method }, n, socket) => {
      if (!drop || n !== 1 || method !== "Runtime.enable") return false;
      socket.textHandler(JSON.stringify({ id, result: {} }));
      return disconnect(socket);
    });
    await send({ text: "first" });
    inputs.length = 0;
    drop = true;
    assert.equal((await send(event)).accepted, true);
    assert.equal(connections(), 2);
    assert.deepEqual(inputs.map(m => m.params.type ?? m.method),
      event.press ? ["keyDown", "keyUp"] : ["Input.insertText"]);
  });
}

for (const [name, event] of [["pasted text", { text: "word" }], ["a typed letter", { type: "key", key: "b" }]]) {
  test(`${name} is not sent again when its reply is lost`, async t => {
    let drop = false;
    const { send, inputs, connections } = wire(t, ({ method }, _, socket) =>
      drop && method === "Input.insertText" && disconnect(socket));
    await send({ text: "first" });
    drop = true;
    await assert.rejects(send(event), /WebSocket closed/);
    assert.equal(connections(), 1);
    assert.deepEqual(inputs.filter(m => m.method === "Input.insertText").map(m => m.params.text), ["first", event.text ?? event.key]);
  });
}

// A page with a file field that asks. The connection breaks once, at `step`.
async function fileField(t, step) {
  const given = [];
  let drop = false;
  const { page, send, connections } = wire(t, ({ id, method, params }, _, socket) => {
    if (method === "DOM.setFileInputFiles") given.push(params.objectId);
    if (drop && method === step) {
      drop = false;
      return disconnect(socket);
    }
    if (method !== "DOM.resolveNode") return false;
    socket.textHandler(JSON.stringify({ id, result: { object: { objectId: `node-${params.backendNodeId}` } } }));
    return true;
  });
  t.after(() => { for (const file of page.upload_temp_files ?? []) fs.rmSync(path.dirname(file), { recursive: true, force: true }); });
  await send({ text: "first" });
  const asked = { request_id: "file-chooser:1", backend_node_id: 7, address: "https://site.example/" };
  page.file_chooser.pending = asked;
  drop = true;
  const give = () => send({ type: "file_upload", request_id: asked.request_id, file_name: "a.txt", content_base64: "ZGF0YQ==" });
  return { page, asked, given, give, connections };
}

test("a website does not get a file a second time when its reply is lost", async t => {
  const { page, asked, given, give, connections } = await fileField(t, "DOM.setFileInputFiles");
  await assert.rejects(give(), /WebSocket closed/);
  assert.deepEqual(given, ["node-7"]);
  assert.equal(connections(), 1);
  assert.equal(page.file_chooser.pending, asked, "the person can choose again");
});

test("a file that has not left yet goes over the next connection, once", async t => {
  const { page, given, give, connections } = await fileField(t, "DOM.resolveNode");
  assert.equal((await give()).accepted, true);
  assert.deepEqual(given, ["node-7"]);
  assert.equal(connections(), 2);
  assert.equal(page.file_chooser.pending, null);
});

// Five pages, the middle one in front, so that a step too far has a page to go to. The connection breaks once, after `lost` was done.
async function pages(t, lost) {
  const chromium = { at: 2, reloads: 0 };
  let drop = false;
  const { page, send, connections } = wire(t, ({ id, method, params }, _, socket) => {
    const say = (message) => socket.textHandler(JSON.stringify(message));
    if (method === "Page.navigateToHistoryEntry") chromium.at = params.entryId - 10;
    if (method === "Page.reload") chromium.reloads += 1;
    if (drop && method === lost) {
      drop = false;
      return disconnect(socket);
    }
    let result = {};
    if (method === "Page.getNavigationHistory") result = { currentIndex: chromium.at, entries: [10, 11, 12, 13, 14].map((id) => ({ id })) };
    if (method === "Runtime.evaluate" && params.expression.includes("navigator.onLine")) result = { result: { value: '{"online":true}' } };
    say({ id, result });
    if (["Page.navigateToHistoryEntry", "Page.reload"].includes(method)) say({ method: "Page.domContentEventFired", params: {} });
    return true;
  });
  await send({ text: "first" });
  drop = true;
  const command = (name) => ownerBrowserInput({ signalTimeoutMs: 2000, runtimeFetchProxyUrl: "http://runtime.invalid", browserControl: {} },
    page, { type: "browser_command", command: name });
  return { chromium, command, connections };
}

for (const [name, at] of [["back", 1], ["forward", 3]]) {
  for (const lost of ["Page.navigateToHistoryEntry", "Network.enable"]) {
    test(`${name} goes one page when the connection breaks in ${lost}`, async t => {
      const { chromium, command, connections } = await pages(t, lost);
      assert.equal((await command(name)).accepted, true);
      assert.equal(connections(), 2);
      assert.equal(chromium.at, at);
    });
  }
}

test("a page is not loaded again a second time when the reply is lost", async t => {
  const { chromium, command, connections } = await pages(t, "Page.reload");
  await assert.rejects(command("reload"), /WebSocket closed/);
  assert.equal(chromium.reloads, 1);
  assert.equal(connections(), 1);
});

for (const step of ["keyDown", "keyUp"]) {
  const events = step === "keyDown" ? ["keyDown"] : ["keyDown", "keyUp"];
  test(`drop on ${step} preserves the press result`, async t => {
    const { send, inputs, connections } = wire(t, ({ params }, _, socket) =>
      params.type === step && disconnect(socket));
    await send({ text: "first" });
    if (step === "keyDown") await assert.rejects(send(letter), /WebSocket closed/);
    else assert.equal((await send(letter)).accepted, true);
    assert.equal(connections(), 1);
    assert.deepEqual(inputs.map(m => m.params.type ?? m.method), ["Input.insertText", ...events]);
  });

  test(`a question on ${step} reaches the person`, async t => {
    const { send, inputs } = wire(t, ({ params }, _, socket) => {
      if (params.type !== step) return;
      socket.textHandler(JSON.stringify({
        method: "Page.javascriptDialogOpening", params: { type: "confirm", message: "Continue?" },
      }));
      return true;
    });
    const answer = await send(letter);
    assert.equal(answer.accepted, true);
    assert.equal(answer.page_question.message, "Continue?");
    assert.deepEqual(inputs.map(m => m.params.type), events);
  });
}

for (const limit of [2000, 250]) {
  test(`failed press caps release at min(1000, ${limit}) ms`, async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const { send, inputs } = wire(t, ({ method }) => method === "Input.dispatchKeyEvent", limit);
    let failed = false;
    const result = assert.rejects(send(letter), /timed out/).then(() => { failed = true; });
    await turn();
    t.mock.timers.tick(limit);
    await turn();
    assert.deepEqual(inputs.map(m => m.params.type), ["keyDown", "keyUp"]);
    t.mock.timers.tick(Math.min(limit, 1000));
    await turn();
    assert.ok(failed, "the failed press is still waiting for its release");
    await result;
  });
}

test("a successful press waits for a slow release", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { send } = wire(t, ({ id, params }, _, socket) => {
    if (params.type === "keyUp") {
      setTimeout(() => socket.textHandler(JSON.stringify({ id, result: {} })), 1500);
      return true;
    }
  });
  let done = false;
  const result = send(letter).finally(() => { done = true; });
  await turn();
  t.mock.timers.tick(1499);
  await turn();
  assert.equal(done, false);
  t.mock.timers.tick(1);
  assert.equal((await result).accepted, true);
});
