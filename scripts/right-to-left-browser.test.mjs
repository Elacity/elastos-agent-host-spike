// Hebrew, Arabic and Persian read from the right, also with a number or a Latin
// word inside. Real style sheets, the real renderer of an answer, a real browser.
import { pageFolder } from "./lib/app-page-folder.mjs";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { chromium } from "./system-uiux-fixture.mjs";

globalThis.window = Object.assign(new EventTarget(), { location: { href: "http://home.invalid/", hash: "" }, setTimeout, clearTimeout, setInterval, clearInterval });
const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const assistant = pageFolder("assistant");
const chat = pageFolder("chat-room");
const { renderMarkdown } = await import(`../${assistant}/agent-stream.js`);

const HEBREW = "שלחתי לך 3 קבצים מ-Library, ראית?";
const PERSIAN = "سلام، فایل report.pdf را دیدی؟";
const ENGLISH = "Did you see the 3 files from Library?";

/** Which side the first word of an element is on, and which side its line touches. */
function sides(node) {
  const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
  const texts = [];
  while (walker.nextNode()) if (walker.currentNode.data.trim()) texts.push(walker.currentNode);
  const range = document.createRange();
  range.setStart(texts[0], 0);
  range.setEnd(texts[0], 1);
  const first = range.getBoundingClientRect();
  const last = texts.at(-1);
  range.setStart(last, last.data.trimEnd().length - 1);
  range.setEnd(last, last.data.trimEnd().length);
  const end = range.getBoundingClientRect();
  const box = node.getBoundingClientRect();
  return { reads: first.left > end.left ? "rtl" : "ltr", nearRight: box.right - Math.max(first.right, end.right) < 40, nearLeft: Math.min(first.left, end.left) - box.left < 40 };
}

async function withPage(html, css, body) {
  const browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 900, height: 900 } });
    await page.setContent(`<!doctype html><html lang="en"><style>${css}</style><body style="overflow:auto">${html}</body></html>`);
    await body(page, (selector) => page.locator(selector).evaluate(sides));
  } finally { await browser.close(); }
}

/** Two lines, a long one and a short one: where the long one begins and where the short one stands. */
function lines(node) {
  const text = node.firstChild, range = document.createRange(), end = text.data.indexOf("\n");
  const at = (index) => { range.setStart(text, index); range.setEnd(text, index + 1); return range.getBoundingClientRect(); };
  const box = node.getBoundingClientRect(), short = [at(end + 1), at(text.data.length - 1)];
  const near = (gap) => gap < 40;
  return { reads: at(0).left > at(end - 1).left ? "rtl" : "ltr", short: short[0].left > short[1].left ? "rtl" : "ltr",
    shortNearRight: near(box.right - Math.max(...short.map((letter) => letter.right))), shortNearLeft: near(Math.min(...short.map((letter) => letter.left)) - box.left) };
}

const right = { reads: "rtl", nearRight: true, nearLeft: false };
const left = { reads: "ltr", nearRight: false, nearLeft: true };

test("Chat's messages and names read from the side of their language", async () => {
  const messages = [`${HEBREW}\nכן`, `${PERSIAN}\nبله`, `${ENGLISH}\nYes`, `${HEBREW}\nok`].map((text, at) => `<li class="message"><div class="message-meta"><span>דן (Work)</span><span>10:00</span></div><div class="message-body" id="m${at}">${text}</div></li>`).join("");
  const field = read(`${chat}/index.html`).match(/<textarea id="message-input"[^>]*>/)[0];
  assert.match(field, / dir="auto"/);
  await withPage(`<ul>${messages}</ul><h2 id="conversation-title">דן (Work)</h2>`, read(`${chat}/style.css`), async (page, side) => {
    const both = (id) => page.locator(id).evaluate(lines);
    const fromRight = { reads: "rtl", short: "rtl", shortNearRight: true, shortNearLeft: false };
    assert.deepEqual(await both("#m0"), fromRight);
    assert.deepEqual(await both("#m1"), fromRight);
    assert.deepEqual(await both("#m2"), { reads: "ltr", short: "ltr", shortNearRight: false, shortNearLeft: true });
    assert.deepEqual(await both("#m3"), { reads: "rtl", short: "ltr", shortNearRight: false, shortNearLeft: true }, "each line on its own side");
    assert.deepEqual(await side("#conversation-title"), { reads: "rtl", nearRight: false, nearLeft: true }, "a name stays in its place");
  });
  assert.ok(read("capsules/chat-room-ui/src/lib.rs").includes('body.set_class_name("message-body");'), "Chat draws its messages with this class");
});

test("Assistant's answers and the person's own words do too", async () => {
  assert.match(read(`${assistant}/index.html`), /id="agent-composer-input"\s+class="agent-composer-input"\s+dir="auto"/);
  const answer = (text) => renderMarkdown(`${text}\n\n## ${text}\n\n1. ${text}\n2. ${text}\n\n> ${text}\n\n| ${text} | x |\n| --- | --- |\n| ${text} | 3 |`);
  const row = (id, text) => `<div class="agent-msg agent-msg-agent" id="${id}"><div class="agent-msg-body">${answer(text)}</div></div>`;
  const own = (id, text) => `<div class="agent-msg agent-msg-user"><div class="agent-msg-body"><div class="agent-msg-user-text" id="${id}">${text}\nok</div></div></div>`;
  await withPage(row("he", HEBREW) + row("en", ENGLISH) + own("mine", HEBREW), `:root { --text: #222; }${read(`${assistant}/agent-harness.css`)}`, async (page, side) => {
    for (const block of [".agent-md-p", ".agent-md-h", ".agent-md-quote"]) {
      assert.deepEqual(await side(`#he ${block}`), right, `Hebrew ${block}`);
      assert.deepEqual(await side(`#en ${block}`), left, `English ${block}`);
    }
    assert.equal((await side("#he li:first-child")).reads, "rtl");
    assert.equal((await side("#en li:first-child")).reads, "ltr");
    const style = (selector, name) => page.locator(selector).evaluate((node, key) => getComputedStyle(node)[key], name);
    assert.equal(await style("#he ol", "paddingLeft"), "0px", "numbers stand on the right");
    assert.notEqual(await style("#he ol", "paddingRight"), "0px");
    assert.equal(await style("#en ol", "paddingRight"), "0px");
    assert.equal(await style("#he .agent-md-quote", "borderRightWidth"), "2px");
    assert.equal(await style("#en .agent-md-quote", "borderLeftWidth"), "2px");
    const cells = (id) => page.locator(`${id} tbody td`).evaluateAll((nodes) => nodes.map((node) => node.getBoundingClientRect().left));
    const [firstHebrew, secondHebrew] = await cells("#he");
    assert.ok(firstHebrew > secondHebrew, "the first column is on the right");
    const number = (id) => page.locator(`${id} tbody td:last-child`).evaluate((node) => {
      const range = document.createRange();
      range.selectNodeContents(node);
      const text = range.getBoundingClientRect(), cell = node.getBoundingClientRect();
      return cell.right - text.right < 12 && text.left - cell.left > 12 ? "right" : text.left - cell.left < 12 ? "left" : "between";
    });
    assert.equal(await number("#he"), "right", "a number stands under the title of its column");
    assert.equal(await number("#en"), "left");
    const [firstEnglish, secondEnglish] = await cells("#en");
    assert.ok(firstEnglish < secondEnglish);
    assert.deepEqual(await page.locator("#mine").evaluate(lines), { reads: "rtl", short: "ltr", shortNearRight: false, shortNearLeft: true });
  });
});

test("a page with modules says its fixed texts in the language of the browser", async () => {
  const pages = ["library", "wallet", "marketplace", "system"].map(pageFolder);
  const browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
  try {
    const page = await browser.newPage({ locale: "de-DE" });
    for (const folder of pages) {
      // The page as it stands, with its words and without its program.
      await page.route("**/*", (route) => {
        const path = new URL(route.request().url()).pathname;
        if (path === "/") return route.fulfill({ contentType: "text/html", body: read(`${folder}/index.html`) });
        return path === "/words.js" ? route.fulfill({ contentType: "text/javascript", body: read(`${folder}/words.js`) }) : route.abort();
      });
      await page.goto("http://page.fixture/");
      const said = await page.evaluate(() => [...document.querySelectorAll("[data-say]")]
        .filter((node) => !node.dataset.say.includes(" ") && elastosWords.has(node.dataset.say) && say.english(node.dataset.say) !== say(node.dataset.say))
        .map((node) => [node.textContent.replace(/\s+/g, " ").trim(), say(node.dataset.say)]).filter(([text]) => text));
      assert.ok(said.length > 5, `${folder}: ${said.length} texts`);
      assert.deepEqual(said.filter(([text, german]) => !text.includes(german)), [], folder);
      await page.unroute("**/*");
    }
  } finally { await browser.close(); }
});
