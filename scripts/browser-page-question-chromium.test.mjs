import { withBrowserLaunchRecovery } from "./lib/browser-launch-recovery.mjs";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import http from "node:http";
import net from "node:net";
import test from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

import {
  SelkiesPage, currentBrowserPageState, ownerBrowserInput, quickBrowserPageState,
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

async function freePort() {
  const server = net.createServer();
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  await new Promise((resolve) => server.close(resolve));
  return port;
}

async function openForm(t) {
  const asked = [];
  const server = http.createServer((request, response) => {
    asked.push(request.url);
    const page = PAGES[request.url];
    response.writeHead(page ? 200 : 404, { "content-type": "text/html" }).end(`<!doctype html>${page || ""}`);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => { server.closeAllConnections(); server.close(); });
  // The browser is started without pages of the test tool: that tool answers
  // questions by itself, and here only the engine may.
  const port = await freePort();
  const chrome = await chromium.launch({ headless: true, args: [`--remote-debugging-port=${port}`] });
  t.after(() => chrome.close());
  const origin = `http://127.0.0.1:${server.address().port}`;
  const config = {
    selkiesWsUrl: new URL("ws://127.0.0.1:1"), runtimeFetchProxyUrl: new URL(origin), signalTimeoutMs: 20_000,
    browserControl: { kind: "cdp_http", endpoint: new URL(`http://127.0.0.1:${port}`), timeoutMs: 20_000 },
    displaySurface: { stream: { width: 1280, height: 720 } }, iceServers: [],
  };
  const session = new SelkiesPage(config, { page_id: "page:test", stream_id: "stream:test", url: `${origin}/form`, wallet: {} });
  const page = session.adoptLaunchBrowserPage(await session.openLaunchBrowserPage({}), {});
  t.after(() => session.closeAndPersist());
  const read = async (expression) => (await page._cdp.request("Runtime.evaluate", { expression, returnByValue: true })).result?.value;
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
