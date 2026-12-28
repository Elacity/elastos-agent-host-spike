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
const INPUT = 25, DELETE = 75, NAME = 125, WORK = 175, FILE = 225;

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
  const state = await within(6500, "the state of a busy page", browser.state());
  assert.equal(state.url, `${browser.origin}/form`);
  assert.equal(state.title, "Form");
  assert.equal(browser.quick().url, `${browser.origin}/form`);
  assert.equal((await work).accepted, true);
  assert.equal(await browser.read("answer.textContent"), "worked");
  assert.equal(await browser.read("typed.value"), "a long letter");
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
