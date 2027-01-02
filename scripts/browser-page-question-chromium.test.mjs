import { withBrowserLaunchRecovery } from "./lib/browser-launch-recovery.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import { createRequire } from "node:module";
import http from "node:http";
import path from "node:path";
import test from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

import {
  SelkiesPage, currentBrowserPageState, normalizeWalletBridge, ownerBrowserInput, quickBrowserPageState, walletInitScript, walletNoticeOf,
} from "./browser-selkies-control-service.mjs";

// The engine's own page code drives a real Chromium with local pages that ask
// the person something, or that are busy.
const require = createRequire(new URL("../elastos/tools/browser-playwright-engine/package.json", import.meta.url));
const { chromium } = withBrowserLaunchRecovery(require(process.env.ELASTOS_PLAYWRIGHT_MODULE || process.env.PLAYWRIGHT_MODULE || "playwright"));

const PAGES = {
  "/form": `<title>Form</title><style>* { margin: 0 } input, button { display: block; width: 400px; height: 50px }</style>
    <input id="typed">
    <button onclick="answer.textContent = confirm('Delete everything?') ? 'deleted' : 'kept'">Delete</button>
    <button onclick="answer.textContent = 'name: ' + prompt('Your name?', 'nobody')">Name</button>
    <button onclick="navigator.sendBeacon('/busy'); for (const end = performance.now() + 7000; performance.now() < end;); answer.textContent = 'worked'">Work</button>
    <input type="file" onchange="alert('Got ' + files[0].name); answer.textContent = 'uploaded'">
    <p id="answer"></p>
    <script>addEventListener("beforeunload", (event) => { if (typed.value) event.preventDefault(); });</script>`,
  "/next": "<title>Next</title>",
};
const INPUT = 25, DELETE = 75, NAME = 125, WORK = 175, FILE = 225, ANSWER = 275;

async function until(read, label) {
  const deadline = Date.now() + 10_000;
  for (;;) {
    const value = await read();
    if (value) return value;
    if (Date.now() > deadline) throw new Error(`did not happen within 10 s: ${label}`);
    await sleep(25);
  }
}

async function within(ms, label, work) {
  const timer = sleep(ms, null, { ref: false }).then(() => { throw new Error(`${label} took more than ${ms} ms`); });
  return Promise.race([work, timer]);
}

/** The control port that this Chromium chose for itself. It writes it into its own profile. */
async function controlPort(chrome) {
  const session = await chrome.newBrowserCDPSession();
  const given = (await session.send("Browser.getBrowserCommandLine")).arguments;
  await session.detach();
  const profile = given.find((one) => one.startsWith("--user-data-dir=")).slice("--user-data-dir=".length);
  const file = path.join(profile, "DevToolsActivePort");
  return until(() => fs.existsSync(file) && fs.readFileSync(file, "utf8").split("\n")[0], "Chromium's control port");
}

async function openForm(t, wallet = () => ({})) {
  const asked = [];
  const server = http.createServer((request, response) => {
    asked.push(request.url);
    // This page never begins.
    if (request.url === "/slow") return;
    // Home's own answers come through the engine's way out, with the whole address.
    if (request.url.endsWith("/wallet-bridge")) return response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(wallet(origin)));
    const page = PAGES[request.url];
    response.writeHead(page ? 200 : 404, { "content-type": "text/html" }).end(`<!doctype html>${page || ""}`);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => { server.closeAllConnections(); server.close(); });
  // The browser is started without pages of the test tool: that tool answers
  // questions by itself, and here only the engine may.
  // Chromium tells its command line, and with it its profile, only with the second switch.
  const chrome = await chromium.launch({ headless: true, args: ["--remote-debugging-port=0", "--enable-automation"] });
  t.after(() => chrome.close());
  const port = await controlPort(chrome);
  const origin = `http://127.0.0.1:${server.address().port}`;
  const config = {
    selkiesWsUrl: new URL("ws://127.0.0.1:1"), runtimeFetchProxyUrl: new URL(origin), signalTimeoutMs: 20_000,
    browserControl: { kind: "cdp_http", endpoint: new URL(`http://127.0.0.1:${port}`), timeoutMs: 20_000 },
    displaySurface: { stream: { width: 1280, height: 720 } }, iceServers: [],
  };
  const session = new SelkiesPage(config, { page_id: "page:test", stream_id: "stream:test", url: `${origin}/form`, wallet: wallet(origin) });
  const page = session.adoptLaunchBrowserPage(await session.openLaunchBrowserPage(wallet(origin)), wallet(origin));
  t.after(() => session.closeAndPersist());
  const read = async (expression) => (await page._cdp.request("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true })).result?.value;
  const input = (event) => ownerBrowserInput(config, page, event);
  return {
    asked, chrome, origin, page, session, read, input,
    click: (y) => input({ type: "click", x: 200, y }),
    answer: (question, accept, text) => input({ type: "page_answer", question_id: question.id, accept, text }),
    state: () => currentBrowserPageState(page, 20_000),
    quick: () => quickBrowserPageState(page, 20_000),
  };
}

test("a website hears presses, activates Space and writes each uncanceled character once", async (t) => {
  const { read, input } = await openForm(t);
  await read(`{
    window.heard = [];
    window.clicks = 0;
    const button = document.createElement("button");
    button.onclick = () => clicks++;
    document.body.append(button);
    button.focus();
    for (const type of ["keydown", "keypress", "keyup"]) {
      document.addEventListener(type, e => {
        heard.push([e.type, e.key, e.code, e.shiftKey, e.repeat]);
        if (e.key === "k") e.preventDefault();
      });
    }
  }`);
  const press = (text, code, shift = false, repeat = false) =>
    input({ type: "paste_text", text, press: { code, shift, repeat } });
  await press(" ", "Space");
  await press(" ", "Space", false, true);
  await press(" ", "Space", false, true);
  assert.equal(await read("clicks"), 1);
  assert.deepEqual(await read("heard.splice(0)"), ["keydown", "keypress", "keyup"].map(type =>
    [type, " ", "Space", false, false]));

  await read("typed.focus()");
  await press("k", "KeyK");
  assert.deepEqual(await read("heard.splice(0)"), [["keydown", "k", "KeyK", false, false], ["keyup", "k", "KeyK", false, false]]);
  assert.equal(await read("typed.value"), "");
  await press("A", "KeyQ", true);
  await press("A", "KeyQ", true, true);
  assert.equal(await read("typed.value"), "AA");
  assert.deepEqual(await read("heard.splice(0).filter(e => e[0] === 'keydown')"), [
    ["keydown", "A", "KeyQ", true, false], ["keydown", "A", "KeyQ", true, true],
  ]);
  await input({ type: "paste_text", text: "日" });
  assert.equal(await read("typed.value"), "AA日");
  assert.deepEqual(await read("heard"), []);
  await press(" ", "Space");
  await press(" ", "Space", false, true);
  assert.equal(await read("typed.value"), "AA日  ");

  await read('typed.addEventListener("keydown", e => { window.comma = [e.key, e.code, e.keyCode]; }, { once: true })');
  await press(",", "KeyM");
  assert.deepEqual(await read("window.comma"), [",", "KeyM", 188]);
  const text = '"é"'.repeat(16384);
  await input({ type: "paste_text", text });
  assert.equal(await read("typed.value"), "AA日  ," + text);
});

test("a question from a website goes to Browser at once, and the person's answer goes back", async (t) => {
  const browser = await openForm(t);
  await browser.click(INPUT);
  await browser.input({ type: "paste_text", text: "a long letter" });

  const clicked = await within(5000, "the click that makes the page ask", browser.click(DELETE));
  assert.equal(clicked.accepted, true);
  assert.equal(clicked.page_question.kind, "confirm");
  assert.equal(clicked.page_question.message, "Delete everything?");
  assert.equal(clicked.page_question.site, new URL(browser.origin).host);
  assert.equal(clicked.url, `${browser.origin}/form`);
  for (const state of [browser.quick(), await within(1000, "the state of the page", browser.state())]) {
    assert.deepEqual(state.page_question, clicked.page_question);
    assert.equal(state.title, "Form");
  }

  // Nothing reaches the page behind the question, and an old answer is none.
  const behind = await within(1000, "input behind the question", browser.click(NAME));
  assert.equal(behind.accepted, false);
  assert.equal((await browser.answer({ id: "page-question:old" }, true)).accepted, false);
  assert.deepEqual(browser.quick().page_question, clicked.page_question);

  const answered = await within(5000, "the answer", browser.answer(clicked.page_question, true));
  assert.equal(answered.accepted, true);
  assert.equal(answered.page_question ?? null, null);
  assert.equal(await browser.read("answer.textContent"), "deleted");
  assert.equal(await browser.read("typed.value"), "a long letter", "the page and its text stay");

  const again = await browser.click(DELETE);
  assert.notEqual(again.page_question.id, clicked.page_question.id);
  await browser.answer(again.page_question, false);
  assert.equal(await browser.read("answer.textContent"), "kept");
});

test("a website that asks for a word gets the word", async (t) => {
  const browser = await openForm(t);
  const { page_question: question } = await browser.click(NAME);
  assert.equal(question.kind, "prompt");
  assert.equal(question.default_text, "nobody");
  await browser.answer(question, true, "Zoë");
  assert.equal(await browser.read("answer.textContent"), "name: Zoë");
  await browser.answer((await browser.click(NAME)).page_question, false, "Zoë");
  assert.equal(await browser.read("answer.textContent"), "name: null");
});

test("a website that asks about a file has the file", async (t) => {
  const browser = await openForm(t);
  await browser.click(FILE);
  const chooser = await until(() => browser.quick().file_chooser.request_id, "the question for a file");
  const upload = { type: "file_upload", request_id: chooser, file_name: "plan.txt", mime_type: "text/plain", content_base64: "cGxhbg==" };
  const sent = await within(5000, "the file", browser.input(upload));
  assert.equal(sent.accepted, true);
  assert.equal(sent.file_upload.request_id, chooser);
  const { page_question: question } = browser.quick();
  assert.equal(question.message, "Got plan.txt");
  await browser.answer(question, true);
  assert.equal(await browser.read("answer.textContent"), "uploaded");
});

for (const moment of ["before", "after"]) test(`a file that a question kept from its field is not called given: ${moment} the field is found`, async (t) => {
  const browser = await openForm(t);
  await browser.click(FILE);
  const chooser = await until(() => browser.quick().file_chooser.request_id, "the question for a file");
  const upload = { type: "file_upload", request_id: chooser, file_name: "plan.txt", mime_type: "text/plain", content_base64: "cGxhbg==" };
  const { _cdp: cdp } = browser.page;
  const { request } = cdp;
  const pageAsks = async () => {
    void request.call(cdp, "Runtime.evaluate", { expression: "alert('Hello')" }).catch(() => {});
    await until(() => cdp.question, "the page's question");
  };
  cdp.request = async function (method, ...rest) {
    if (method !== "DOM.resolveNode") return request.call(cdp, method, ...rest);
    cdp.request = request;
    if (moment === "before") await pageAsks();
    const found = await request.call(cdp, method, ...rest);
    if (moment === "after") await pageAsks();
    return found;
  };
  const sent = await within(5000, "the answer about the file", browser.input(upload));
  assert.equal(sent.accepted, false);
  assert.equal(sent.file_upload, undefined);
  await browser.answer(browser.quick().page_question, true);
  assert.equal(browser.quick().file_chooser.request_id, chooser, "the website still asks");
  assert.equal((await within(5000, "the file", browser.input(upload))).accepted, true);
  assert.equal(browser.quick().page_question.message, "Got plan.txt");
});

test("one file choice gives the website one input and one change", async (t) => {
  const browser = await openForm(t);
  await browser.read(`{
    const field = document.querySelector('input[type=file]');
    field.oninput = () => answer.textContent += "input ";
    field.onchange = () => answer.textContent += field.files[0].name;
  }`);
  await browser.click(FILE);
  const chooser = await until(() => browser.quick().file_chooser.request_id, "the question for a file");
  const sent = await within(5000, "the file", browser.input({
    type: "file_upload", request_id: chooser, file_name: "plan.txt", mime_type: "text/plain", content_base64: "cGxhbg==",
  }));
  assert.equal(sent.accepted, true);
  assert.equal(sent.file_upload.file_name, "plan.txt");
  assert.equal(await browser.read("answer.textContent"), "input plan.txt");
});

test("a half-filled page is left only when the person says so", async (t) => {
  const browser = await openForm(t);
  await browser.click(INPUT);
  await browser.input({ type: "paste_text", text: "half" });
  const target = browser.page.target_id;
  const go = () => within(5000, "leaving the page", browser.input({ type: "browser_command", command: "navigate", url: `${browser.origin}/next` }));

  const first = await go();
  assert.equal(first.page_question.kind, "beforeunload");
  await browser.answer(first.page_question, false);
  assert.equal(await browser.read("typed.value"), "half", "the person stays with what they typed");
  assert.equal((await browser.state()).url, `${browser.origin}/form`);

  await browser.answer((await go()).page_question, true);
  await until(async () => (await browser.state()).title === "Next", "the next page");
  assert.equal(browser.page.target_id, target);
  assert.equal(browser.quick().url, `${browser.origin}/next`);
});

test("a busy page stays open and comes back by itself", async (t) => {
  const browser = await openForm(t);
  await browser.click(INPUT);
  await browser.input({ type: "paste_text", text: "a long letter" });
  const work = browser.click(WORK);
  await until(() => browser.asked.includes("/busy"), "the page's long work");
  const state = await within(4000, "the state of a busy page", browser.state());
  assert.equal(state.url, `${browser.origin}/form`);
  assert.equal(state.title, "Form");
  assert.equal(browser.quick().url, `${browser.origin}/form`);
  assert.equal((await work).accepted, true);
  assert.equal(await browser.read("answer.textContent"), "worked");
  assert.equal(await browser.read("typed.value"), "a long letter");
});

test("a click that leads to a page which does not begin is taken, and the page before it stays", async (t) => {
  const browser = await openForm(t);
  await browser.read(`answer.innerHTML = '<button onclick="location.href = String.fromCharCode(47) + this.textContent">slow</button>'`);
  const clicked = await within(4000, "the click", browser.click(ANSWER));
  assert.equal(clicked.accepted, true);
  await until(() => browser.asked.includes("/slow"), "the question for the next page");
  assert.equal((await within(4000, "the state of the page", browser.state())).url, `${browser.origin}/form`);
});

test("a half-filled page that the person closes goes without a wait", async (t) => {
  const browser = await openForm(t);
  await browser.click(INPUT);
  await browser.input({ type: "paste_text", text: "half" });
  await within(10_000, "closing the page", browser.session.closeAndPersist());
});

test("a page that is gone is still reported as gone", async (t) => {
  const browser = await openForm(t);
  await browser.chrome.close();
  await assert.rejects(browser.state());
  await until(() => { try { browser.quick(); return false; } catch { return true; } }, "the quick state tells that the page is gone");
});

const ADDRESS = `0x${"1".repeat(40)}`;
const walletWith = (accounts) => (origin) => ({
  schema: "elastos.browser.wallet-bridge/v1", principal_id: "person", session_id: "session", launch_id: "launch", home_token: "fixture-token",
  bridge_url: `${origin}/wallet-bridge`, account_access_url: `${origin}/none`, accounts,
  default_chain_namespace: accounts[0]?.chain_namespace || "", default_account_id: accounts[0]?.account_id || "",
});
const asks = (method, params = []) => `ethereum.request(${JSON.stringify({ method, params })}).then(answer => ["yes", answer], error => [error.code, error.message])`;

test("a site that wants a chain which Wallet does not have, and the person, hear what is true", async (t) => {
  const account = { account_id: "wallet:one", address: ADDRESS, proof_type: "managed_evm" };
  const browser = await openForm(t, walletWith([{ ...account, chain_namespace: "eip155:20" }, { ...account, chain_namespace: "eip155:8453" }]));
  assert.equal(browser.quick().wallet_notice, null);
  for (const [method, chainId, chain] of [["wallet_switchEthereumChain", "0x1", "eip155:1"], ["wallet_addEthereumChain", "0x89", "eip155:137"]]) {
    const answer = await browser.read(asks(method, [{ chainId }]));
    assert.deepEqual(answer, [4902, `ElastOS Wallet has no ${chain}. Sites can use eip155:20 (Elastos Smart Chain) and eip155:8453 (Base) here.`]);
    const notice = await until(() => { const note = browser.quick().wallet_notice; return note?.chain === chain && note; }, "the notice for the person");
    assert.deepEqual({ ...notice, id: "" }, { schema: "elastos.browser.wallet-notice/v1", id: "", about: "chain", site: new URL(browser.origin).host, chain });
  }
  // One that Wallet has is no reason for a notice, and no reason to look for another chain.
  const { id } = browser.quick().wallet_notice;
  assert.deepEqual(await browser.read(asks("wallet_switchEthereumChain", [{ chainId: "0x2105" }])), [4100, "Connect this site to ElastOS Wallet first."]);
  await browser.read(asks("wallet_switchEthereumChain", [{ chainId: "0x89" }]));
  assert.equal(browser.quick().wallet_notice.id, id, "asking again at once is the same notice");
});

test("a site that asks for an address learns that none can be used, and the person too", async (t) => {
  const browser = await openForm(t, walletWith([]));
  assert.deepEqual(await browser.read(asks("eth_accounts")), ["yes", []]);
  assert.equal(browser.quick().wallet_notice, null, "looking is not asking");
  assert.deepEqual(await browser.read(asks("eth_requestAccounts")), [4100, "ElastOS Wallet has no address that a site can use."]);
  const { about, site } = browser.quick().wallet_notice;
  assert.deepEqual([about, site], ["address", new URL(browser.origin).host]);
  // The notice belongs to the site that asked.
  assert.equal(walletNoticeOf({ ...browser.page, url: "https://other.example/", _cdp: { walletRuntime: browser.page._cdp.walletRuntime } }), null);
});

test("a form posts once in the one window or in the frame it names", async (t) => {
  const browser = await chromium.launch({ headless: true });
  t.after(() => browser.close());
  const context = await browser.newContext();
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  await page.addInitScript(walletInitScript(normalizeWalletBridge({ accounts: [] })));
  const shop = "https://shop.example/";
  const posts = [], opened = [];
  context.on("page", (other) => opened.push(other.url()));
  let html;
  // The mouse needs no function of the page, and some of these pages have spoiled theirs.
  const pressButton = async () => {
    const { x, y } = await page.evaluate(() => {
      const place = document.getElementsByTagName("button")[0].getBoundingClientRect();
      return { x: place.x + place.width / 2, y: place.y + place.height / 2 };
    });
    await page.mouse.click(x, y);
  };
  await context.route("**/*", (route) => {
    const request = route.request();
    if (request.method() === "POST") posts.push([request.url(), request.postData()]);
    const body = request.url() === shop ? html : request.url().endsWith("/holder")
      ? '<iframe name="receipt" src="https://other.example/initial"></iframe>' : "<title>Result</title>";
    return route.fulfill({ contentType: "text/html", body });
  });
  for (const [before, target, button, framed, attributes = ""] of [
    ['<input id="receipt">', "receipt", "", false],
    ['<base target="receipt">', "", "", false],
    ["", "", "", false, `onsubmit="this.target='_blank'"`],
    ['<script>document.addEventListener("submit", e => { e.target.target = "_blank"; })</script>', "", "", false],
    ["", "_blank", "", false, 'onsubmit="event.stopPropagation()"'],
    ['<base target="_blank">', "", "", false, 'target=""'],
    ['<base target="_blank"><iframe name="receipt" src="/initial"></iframe>', "receipt", 'formtarget=""', false],
    ["", "_blank", "", false],
    ['<script>var receipt = "text"</script><iframe name="receipt" src="/initial"></iframe>', "receipt", "", true],
    ['<iframe src="/holder"></iframe>', "receipt", "", true],
    ['<iframe src="https://other.example/holder"></iframe>', "receipt", "", true],
    ['<iframe name="receipt" src="/initial"></iframe>', "receipt", 'formtarget="_blank"', false],
    // A number is a name too, and on a page of another origin it is also a frame's place.
    ['<iframe src="https://other.example/holder"></iframe>', "0", "", false],
    ['<iframe name="0" src="/initial"></iframe>', "0", "", "0"],
    // Chromium opens a window for a name like this one, also when a frame has it.
    ['<iframe name="a&#10;&lt;" src="/initial"></iframe>', "a&#10;&lt;", "", false],
    // The names of a page's own things do not stand in for what Browser asks them.
    ['<output form="own" name="getAttribute"></output><output form="own" name="setAttribute"></output><output form="own" name="removeAttribute"></output>',
      "_blank", "", false, 'id="own"'],
    ['<img name="querySelector"><base target="_blank">', "", "", false],
    ['<script>window.HTMLFormElement = Element.prototype.getAttribute = null</script>', "_blank", "", false],
    ['<script>var length = 0</script><iframe name="receipt" src="/initial"></iframe>', "receipt", "", true],
    ['<iframe name="toString" src="/initial"></iframe>', "toString", "", "toString"],
    // A page can put something of its own where its next frame would be.
    ['<script>Window.prototype[0] = "a"</script>', "receipt", "", false],
    ['<script>Window.prototype[0] = window</script>', "receipt", "", false],
    ['<script>Window.prototype[0] = { name: "receipt" }</script>', "receipt", "", false],
    ['<script>Window.prototype[1] = window</script><iframe src="/holder"></iframe>', "receipt", "", true],
    ['<script>Window.prototype[1] = window</script><iframe src="/initial"></iframe>', "receipt", "", false],
    ['<iframe name="blank" src="/initial"></iframe>', "blank", "", "blank"],
  ]) {
    html = `${before}<form method="post" action="/send" ${attributes} ${target ? `target="${target}"` : ""}>
      <input name="amount" value="5"><button ${button}>Send</button></form>`;
    for (const direct of [false, true]) {
      await page.goto(shop);
      const frame = page.frame({ name: typeof framed === "string" ? framed : "receipt" });
      const destination = framed || (direct && button) ? frame : page.mainFrame();
      const moves = [];
      const record = (changed) => moves.push(changed.url());
      page.on("framenavigated", record);
      if (frame) {
        // Looking up a frame for a cancelled submission must leave its page intact.
        await page.evaluate(() => {
          const form = document.forms[0];
          form.addEventListener("submit", (event) => event.preventDefault(), { once: true });
          form.requestSubmit();
        });
        assert.equal(await frame.title(), "Result");
      }
      await Promise.all([
        destination.waitForURL(shop + "send"),
        direct ? page.evaluate(() => document.forms[0].submit()) : pressButton(),
      ]);
      page.off("framenavigated", record);
      assert.deepEqual(moves, [shop + "send"]);
      assert.deepEqual(posts.splice(0), [[shop + "send", "amount=5"]]);
      assert.equal(page.url(), destination === frame ? shop : shop + "send");
      assert.deepEqual(opened, []);
    }
  }
});

test("no form and no link opens a window that nobody sees, wherever it stands", async (t) => {
  const browser = await chromium.launch({ headless: true });
  t.after(() => browser.close());
  const context = await browser.newContext();
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  await page.addInitScript(walletInitScript(normalizeWalletBridge({ accounts: [] })));
  const shop = "https://shop.example/";
  const opened = [];
  context.on("page", (other) => opened.push(other.url()));
  let html;
  await context.route("**/*", (route) => route.fulfill({
    contentType: "text/html", body: route.request().url() === shop ? html : "<title>Result</title>",
  }));
  const receipt = '<iframe name="receipt" src="/initial"></iframe>';
  const part = (inner) => `<div><template shadowrootmode="open">${inner}</template></div>`;
  const link = (rest) => `<a ${rest}>Go</a>`;
  const press = () => page.locator("a, button").first().click();
  for (const [name, body, act, framed] of [
    ["form in a part of its own", part('<form method="post" action="/end" target="_blank"><button>Go</button></form>')],
    ["the same with Enter", part('<form method="post" action="/end" target="_blank"><input></form>'), async () => {
      await page.locator("input").focus();
      await page.keyboard.press("Enter");
    }],
    ["the same to its frame", part('<form method="post" action="/end" target="receipt"><button>Go</button></form>') + receipt, press, true],
    ["link in a part of its own", part(link('href="/end" target="_blank"'))],
    ["link to a name that no frame has", link('href="/end" target="shop"')],
    ["link to a name in the page's base", `<base target="_blank">${link('href="/end"')}`],
    ["link that the page sends to a new window", link(`href="/end" onclick="this.target = '_blank'"`)],
    ["link in a picture", `<svg width="90" height="90"><a href="/end" target="_blank"><rect width="90" height="90"></rect></a></svg>`,
      () => page.locator("rect").click()],
    ["link to a frame", link('href="/end" target="receipt"') + receipt, press, true],
    ["script to a frame", receipt, () => page.evaluate(() => { open("/end", "receipt"); }), true],
    ["script to a name that no frame has", "", () => page.evaluate(() => { open("/end", "shop"); })],
    ["script to an empty name", "", () => page.evaluate(() => { open("/end", ""); })],
    ["link beside a text in the place of a frame", `<script>Object.prototype[0] = "a"</script>${link('href="/end" target="shop"')}`],
    ["link beside the page itself in the place of a frame", `<script>Window.prototype[0] = window</script>${link('href="/end" target="shop"')}`],
    ["link beside a thing with the name of a frame", `<script>Window.prototype[0] = { name: "shop" }</script>${link('href="/end" target="shop"')}`],
    ["script beside the page itself in the place of a frame", "<script>Window.prototype[0] = window</script>", () => page.evaluate(() => { open("/end", "shop"); })],
    ["link to a frame called blank", link('href="/end" target="blank"') + '<iframe name="blank" src="/initial"></iframe>', press, "blank"],
    ["link to blank, which no frame is called", link('href="/end" target="blank"')],
  ]) {
    html = body;
    await page.goto(shop);
    const place = framed ? page.frame({ name: framed === true ? "receipt" : framed }) : page.mainFrame();
    await Promise.all([place.waitForURL(`${shop}end`), (act || press)()]).catch((error) => assert.fail(`${name}: ${error.message}`));
    assert.equal(page.url(), framed ? shop : `${shop}end`, name);
    assert.deepEqual(opened, [], name);
  }
  // What a page does itself with a press stays its own.
  html = `<base target="_blank">${link('href="#" onclick="document.title = \'pressed\'; return false"')}`;
  await page.goto(shop);
  await press();
  assert.equal(await page.title(), "pressed");
  assert.equal(page.url(), shop);
  await until(async () => await page.locator("a").getAttribute("target") === null, "the link is as the page made it");
  assert.deepEqual(opened, []);
});

// Browser has one page. A link that saves a file leaves it, and what stands in
// it, alone; no link opens a window that nobody sees.
test("a link that saves a file leaves the page and what was typed in it", { timeout: 60_000 }, async (t) => {
  const listen = async (answer) => {
    const server = http.createServer((request, response) => {
      const [type, body] = request.url === "/page" ? ["text/html", answer] : ["text/plain", "a file that can be shown"];
      response.writeHead(200, { "content-type": type }).end(body);
    });
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    t.after(() => { server.closeAllConnections(); server.close(); });
    return `http://127.0.0.1:${server.address().port}`;
  };
  const other = await listen("");
  const site = await listen(`<title>Files</title><textarea></textarea>
    <a id="bare" target="_blank" download href="/bare.txt">Save</a>
    <a id="named" target="_blank" download="my.txt" href="/named.txt">Save as</a>
    <a id="elsewhere" target="_blank" download="far.txt" href="${other}/far.txt">Elsewhere</a>`);
  const browser = await chromium.launch({ headless: true });
  t.after(() => browser.close());
  const context = await browser.newContext({ acceptDownloads: true });
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  await page.addInitScript(walletInitScript(normalizeWalletBridge({ accounts: [] })));
  await page.goto(`${site}/page`);
  await page.locator("textarea").fill("half a letter");
  for (const link of ["bare", "named"]) {
    const [download] = await Promise.all([page.waitForEvent("download"), page.locator(`#${link}`).click()]);
    assert.match(download.url(), new RegExp(`/${link}\\.txt$`));
    assert.equal(page.url(), `${site}/page`);
    assert.equal(await page.locator("textarea").inputValue(), "half a letter");
  }
  await page.locator("#elsewhere").click();
  await page.waitForURL(`${other}/far.txt`);
  assert.equal(context.pages().length, 1, "no window that nobody sees");
});
