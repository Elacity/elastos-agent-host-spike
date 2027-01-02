#!/usr/bin/env node
// The screens of the Inbox app (capsules/inbox/sealed/screens.json, which its own tests write), drawn by Home's page in
// a real browser, on a desk and on a phone. Home around the page is a stand-in: it keeps what the person did, shows
// Home's question and makes the passkey step.
import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { createServer } from "./lib/stand-in.mjs";
import { extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { SCREEN_PAGE, screenPageFile } from "./lib/screen-page.mjs";

const root = resolve(fileURLToPath(new URL("../", import.meta.url)));
const pages = join(root, "capsules/home/browser");
const screens = JSON.parse(await readFile(join(root, "capsules/inbox/sealed/screens.json"), "utf8"));
const { chromium } = requireProductSmokePlaywright();
const shots = process.env.SMOKE_SCREENSHOTS || "";
const TOKEN = "launch-of-inbox";
const TECHNICAL = /\b([Ii]nternet|[Nn]etwork|[Cc]arrier|DID)\b/;

// -- Home, as far as this page needs it ----------------------------------------
const home = { revision: 0, screen: null, questions: [], did: [], answers: [], waiting: [], hearing: [], parts: null };
function news(change) {
  change(home);
  home.revision += 1;
  for (const answer of home.waiting.splice(0)) answer();
}
const show = (name) => news((it) => { assert.ok(screens[name], name); it.screen = screens[name]; it.parts = null; });
const heard = () => { for (const go of home.hearing.splice(0)) go(); };
/** The same screen with thousands of requests. The rows come in parts, as the page asks for them. */
function showThousands(total) {
  const { elements, rows } = structuredClone(screens.custody);
  const list = elements.find(({ id }) => id === "requests").body.rows;
  Object.assign(list, { total, version: 900, chosen: [], show: null });
  const row = (place) => {
    const own = structuredClone(rows.rows[0]);
    own.key = `r${place}`;
    own.cells[0] = [{ ...own.cells[0][0], text: `Request ${place}` }];
    return own;
  };
  news((it) => { it.screen = { elements, rows: null }; it.parts = { total, row, from: 0, count: 100, asked: 0 }; });
}
const ask = (questions) => news((it) => { it.questions = questions; });

function view() {
  const { elements, rows } = home.screen;
  const { parts } = home;
  const list = rows ? { requests: { version: rows.version, rows: rows.rows.map((row, at) => [rows.first + at, row]) } } : {};
  if (parts) {
    const count = Math.min(parts.count, parts.total - parts.from);
    list.requests = { version: 900, rows: Array.from({ length: count }, (_, at) => [parts.from + at, parts.row(parts.from + at)]) };
  }
  return {
    revision: home.revision, notices: [], pictures: [], questions: home.questions,
    windows: [{ id: 0, title: "Inbox", width: "wide", order: elements.map(({ id }) => id), elements, rows: list, texts: [] }],
  };
}

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2", ".svg": "image/svg+xml" };
const HOME_PAGE = `<!doctype html><html><head><title>Home</title><meta name="viewport" content="width=device-width, initial-scale=1"><style>html,body{margin:0;height:100%}iframe{border:0;width:100%;height:100%}</style></head>
<body><iframe id="app" title="Inbox" sandbox="allow-scripts"></iframe><script>
  window.steps = []; window.said = [];
  addEventListener("message", (event) => {
    const data = event.data || {};
    window.said.push(data.type + " " + Object.keys(data.ask || {}).join());
    if (data.type !== "elastos.home.passkey-step-up.request/v1") return;
    window.steps.push({ operation: data.operation, request: data.request, homeToken: data.homeToken });
    const failed = window.steps.length === 1 && window.failFirst;
    event.source.postMessage({ type: "elastos.home.passkey-step-up.result/v1", requestId: data.requestId,
      ...(failed ? { error: "The passkey was not read" } : { stepUpToken: "proof" }) }, "*");
  });
  document.getElementById("app").src = "${SCREEN_PAGE}?app=inbox&run=run-1&home_origin=" + encodeURIComponent(location.origin) + "#home_token=${TOKEN}";
</script></body></html>`;

const server = createServer(async (request, response) => {
  const url = new URL(request.url, "http://localhost");
  const headers = { "access-control-allow-origin": "*", "access-control-allow-headers": "x-elastos-home-token, content-type", "cache-control": "no-store" };
  const json = (value) => {
    response.writeHead(200, { ...headers, "content-type": "application/json" });
    response.end(JSON.stringify(value));
  };
  if (request.method === "OPTIONS") return response.writeHead(204, headers).end();
  if (url.pathname === "/favicon.ico") return response.writeHead(204, headers).end();
  if (url.pathname === "/") {
    const language = url.searchParams.get("language");
    const page = language ? HOME_PAGE.replace("app=inbox&", `app=inbox&elastos_language=${language}&`) : HOME_PAGE;
    return response.writeHead(200, { "content-type": "text/html" }).end(page);
  }
  const part = /^\/api\/apps\/inbox\/screen\/(\w+)$/.exec(url.pathname)?.[1];
  if (part) {
    assert.equal(request.headers["x-elastos-home-token"], TOKEN, "the page shows the launch of this one app");
    assert.equal(url.searchParams.get("run"), "run-1");
    let body = "";
    for await (const piece of request) body += piece;
    if (part === "view") {
      if (Number(url.searchParams.get("after")) < home.revision) return json(view());
      home.waiting.push(() => json(view()));
      return undefined;
    }
    if (part === "say") {
      const said = JSON.parse(body);
      home.did.push(...said.map((it) => it.did?.what));
      heard();
      json(said.map(() => ({ ok: null })));
      const wanted = said.map((it) => it.did?.what?.rows_wanted).filter(Boolean).at(-1);
      if (wanted && home.parts) news((it) => { [it.parts.from, it.parts.count] = wanted.slice(2); it.parts.asked += 1; });
      return undefined;
    }
    assert.equal(part, "answer");
    home.answers.push(JSON.parse(body).question);
    heard();
    json({});
    return ask([]);
  }
  try {
    const alone = screenPageFile(url.pathname);
    const file = alone || resolve(join(pages, url.pathname.replace(/^\/apps\/home\//, "")));
    assert.ok(alone || file.startsWith(pages));
    const bytes = await readFile(file);
    return response.writeHead(200, { ...headers, "content-type": TYPES[extname(file)] || "application/octet-stream" }).end(bytes);
  } catch {
    return response.writeHead(404, headers).end();
  }
});
await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
const origin = `http://127.0.0.1:${server.address().port}`;

// What each screen says, and what a person can press there.
const EXPECTED = {
  empty: [["No requests"], []],
  custody: [["Mona asks this Home to hold custody", "Owner: Mona", "Run by: Mona Ltd", "5 pending."], ["Details", "Accept", "Decline"]],
  details: [["Owner's Home: home-of-mona"], ["Show less"]],
  "home asks": [["Home asks you now."], []],
  "said no": [["Nothing was changed."], ["Accept"]],
  wallet: [["Send transaction", "Site in Browser: https://shop.example"], ["Review in Wallet", "Reject"]],
  community: [["Show yourself in Community?"], ["Always while Home is online", "Only while Community is open", "Later", "Never", "Dismiss"]],
  answered: [["ann wants to add you", "Request declined."], []],
  "needs review": [["Needs review (3)"], []],
  gone: [["This request is unavailable. Go back to the app and start a new request."], []],
  refused: [["Inbox cannot show your requests", "The owner did not allow this."], ["Try again"]],
};
const PHONE = {
  "phone answers": [["4 things need your answer", "Mona asks this Home to hold custody", "ann wants to add you"], ["Show all", "Review in Wallet", "Reject", "Accept", "Decline"]],
  phone: [["Mona asks this Home to hold custody", "ann wants to add you"], ["Refresh"]],
  "phone request": [["Owner: Mona", "Location: Bangkok"], ["Accept", "Decline"]],
};
const REQUEST = {
  title: "Mona asks this Home to hold custody", body: "Owner: Mona", outside: ["Mona"], site: null, on: null, sure: null,
  facts: [{ label: "Owner", value: "Mona" }, { label: "Expires", value: "", at: 1_800_000_000_000 }],
  yes: "Approve", no: "Not now", danger: false,
  passkey: { operation: "custody.node_request.approve", request: { request_id: "r1" } },
};
const question = (number, more = {}) => ({
  number, title: REQUEST.title, text: REQUEST.body, yes: "Approve", danger: false, passkey: REQUEST.passkey, request: { ...REQUEST, ...more },
});

/** Waits until what the page said to Home has this sign. */
async function until(sign, what) {
  const limit = AbortSignal.timeout(10_000);
  while (!sign()) {
    await new Promise((heard, late) => {
      home.hearing.push(heard);
      limit.addEventListener("abort", () => late(new Error(`it never came: ${what}`)), { once: true });
    });
  }
}

assert.deepEqual(Object.keys(screens).sort(), [...Object.keys(EXPECTED), ...Object.keys(PHONE)].sort(), "each screen is drawn here");
const browser = await chromium.launch(productSmokeLaunchOptions());
let drawn = 0;
try {
  for (const [name, size, screensHere] of [["desk", { width: 1100, height: 760 }, EXPECTED], ["phone", { width: 390, height: 844 }, PHONE]]) {
    home.screen = screens[Object.keys(screensHere)[0]];
    home.revision += 1;
    const page = await browser.newPage({ viewport: size, hasTouch: name === "phone", isMobile: name === "phone" });
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    page.on("console", (message) => { if (message.type() === "error") errors.push(message.text()); });
    // The same Inbox in German: Home's words are German, and a name stays as it is.
    await page.goto(`${origin}/?language=de`);
    for (const [screen, words] of name === "phone"
      ? [["phone answers", ["4 Sachen brauchen deine Antwort", "Alle zeigen", "Später", "Mona bittet dieses Home um Verwahrung"]]]
      : [["custody", ["Alle (5)", "Zu prüfen (4)", "Eigentümer: Mona", "Ablehnen", "Einzelheiten"]], ["home asks", ["Home fragt dich jetzt."]]]) {
      show(screen);
      for (const text of words) await page.frameLocator("#app").getByText(text).filter({ visible: true }).first().waitFor({ timeout: 10_000 })
        .catch(() => { throw new Error(`${name}, ${screen} in German: ${text} is not on the screen`); });
      if (shots) await page.screenshot({ path: join(shots, `inbox-${name}-${screen.replaceAll(" ", "-")}-de.png`) });
    }
    home.screen = screens[Object.keys(screensHere)[0]];
    home.revision += 1;
    await page.goto(origin);
    const app = page.frameLocator("#app");
    const frame = await (await page.locator("#app").elementHandle()).contentFrame();
    for (const [screen, [words, buttons]] of Object.entries(screensHere)) {
      show(screen);
      for (const text of words) await app.getByText(text, { exact: false }).filter({ visible: true }).first().waitFor({ timeout: 10_000 })
        .catch(() => { throw new Error(`${name}, ${screen}: ${text} is not on the screen. ${errors.join("; ")}`); });
      for (const label of buttons) {
        const button = app.getByRole("button", { name: label, exact: true }).filter({ visible: true }).first();
        await button.waitFor({ timeout: 10_000 }).catch(() => { throw new Error(`${name}, ${screen}: no button ${label}`); });
        const box = await button.boundingBox();
        assert.ok(box.width >= 24 && box.height >= 24, `${name}, ${screen}: ${label} is too small to press`);
        assert.ok(box.x >= 0 && box.x + box.width <= size.width + 1, `${name}, ${screen}: ${label} lies outside the window`);
      }
      const shown = await frame.evaluate(() => ({
        text: document.body.innerText, wide: document.documentElement.scrollWidth - innerWidth,
      }));
      assert.ok(shown.wide <= 1, `${name}, ${screen}: ${shown.wide} px stand outside the window`);
      assert.ok(!TECHNICAL.test(shown.text), `${name}, ${screen} has a technical word`);
      if (shots) {
        await mkdir(shots, { recursive: true });
        await page.screenshot({ path: join(shots, `inbox-${name}-${screen.replaceAll(" ", "-")}.png`) });
      }
      drawn += 1;
    }

    // What waits stands on a phone with its own answers, all of them within reach, and a press names its request.
    if (name === "phone") {
      show("phone answers");
      home.did.length = 0;
      // The request that was open before has the same button.
      await app.getByText("4 things need your answer").filter({ visible: true }).first().waitFor();
      await app.getByRole("button", { name: "Decline", exact: true }).filter({ visible: true }).first().click();
      await until(() => home.did.some((what) => /^card\.answer\.[a-z0-9]+\.decline$/.test(what?.pressed || "")), "the press on Decline in the list");
    }

    // The list has a name, and a row opens with the hand and with the keyboard.
    show(name === "phone" ? "phone" : "custody");
    const list = app.getByLabel("Inbox entries").first();
    await list.waitFor();
    home.did.length = 0;
    await app.getByText("ann wants to add you").filter({ visible: true }).first().click();
    await until(() => home.did.some((what) => what?.row_opened?.[1] === "ann" || what?.rows_chosen?.[1]?.[0] === "ann"), "a row opens");

    // Thousands of requests: the page keeps the rows near the view, and asks for the others on the way.
    showThousands(5_000);
    await app.getByText("Request 0", { exact: true }).filter({ visible: true }).waitFor();
    await list.focus();
    await page.keyboard.press("End");
    await app.getByText("Request 4999", { exact: true }).filter({ visible: true }).waitFor();
    const drawnRows = await frame.evaluate(() => document.querySelectorAll("[role=option]").length);
    assert.ok(drawnRows > 3 && drawnRows < 200, `${name}: ${drawnRows} of 5000 rows stand in the page`);
    assert.ok(home.parts.asked > 0, "the page asks for the rows at the end");
    home.did.length = 0;
    await page.keyboard.press("Enter");
    await until(() => home.did.some((what) => what?.row_opened?.[1] === "r4999"), "the last row opens with the keyboard");

    // A button says which content it was for.
    show(name === "phone" ? "phone request" : "custody");
    await app.getByRole("button", { name: "Decline", exact: true }).filter({ visible: true }).first().click();
    await until(() => home.did.some((what) => /^answer\.[a-z0-9]+\.decline$/.test(what?.pressed || "")), "the press on Decline");

    // On a phone the way back shows the list, and the keyboard goes on there.
    if (name === "phone") {
      home.did.length = 0;
      await app.getByRole("button", { name: "Requests", exact: true }).click();
      await app.getByText("ann wants to add you").filter({ visible: true }).first().waitFor({ timeout: 10_000 })
        .catch(() => { throw new Error("phone: there is no way back to the list"); });
      await until(() => home.did.some((what) => what?.left === "panes"), "the way back");
      assert.equal(await frame.evaluate(() => Boolean(document.activeElement.closest(".s-split-box > :first-child"))), true, "the keyboard is not in the list");
      show("phone");
      show("phone request");
      await app.getByRole("button", { name: "Decline", exact: true }).filter({ visible: true }).first().waitFor();
    }

    // Home's question: Escape is a no, and the yes brings the passkey over the request on the screen.
    const dialog = app.getByRole("dialog");
    ask([question(1)]);
    await dialog.waitFor();
    for (const text of ["Home asks", REQUEST.title, "Owner", "2027", "Your passkey confirms it."]) {
      assert.ok((await dialog.innerText()).includes(text), `the question does not say ${text}`);
    }
    const chosen = await frame.evaluate(() => document.activeElement?.textContent);
    assert.equal(chosen, "Not now", "the no has the keyboard when the question appears");
    if (shots) await page.screenshot({ path: join(shots, `inbox-${name}-question.png`) });
    const box = await dialog.boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= size.width && box.y >= 0 && box.y + box.height <= size.height, "the question stands outside the window");
    await page.keyboard.press("Escape");
    await until(() => home.answers.length === 1, "the no");
    assert.deepEqual(home.answers[0], { number: 1 });

    await page.evaluate(() => { window.failFirst = true; window.steps.length = 0; });
    ask([question(2, { facts: Array.from({ length: 80 }, (_, at) => ({ label: `Asks ${at}`, value: "read ".repeat(20) })) })]);
    await dialog.waitFor();
    const yes = dialog.getByRole("button", { name: "Approve", exact: true });
    assert.ok(await yes.isVisible(), "a long request pushes the buttons out of the window");
    await yes.click();
    assert.ok((await dialog.innerText()).includes("Your passkey confirms it."), "a press in the first moment is no yes");
    const failed = dialog.getByText("The passkey was not read. Nothing was changed.");
    for (let press = 0; !(await failed.waitFor({ timeout: 250 }).then(() => true, () => false)); press += 1) {
      assert.ok(press < 20, "the question never takes the yes");
      await yes.click();
    }
    await yes.click();
    await until(() => home.answers.length === 2, "the yes");
    assert.deepEqual(home.answers[1], { number: 2, consent: { yes: true, step_up_token: "proof" } });
    const steps = await page.evaluate(() => window.steps);
    assert.deepEqual(steps[1], { ...REQUEST.passkey, homeToken: TOKEN });
    home.answers.length = 0;

    // A request that is longer than the Inbox shows is here whole, and takes its answer as any other.
    const many = Array.from({ length: 3_000 }, (_, at) => ({ label: `Asks ${at}`, value: "read" }));
    for (const [place, long] of [
      { body: `${"long ".repeat(200_000)}The last word.`, facts: [] },
      { title: `${"Long ".repeat(1_000)}title`, body: "x".repeat(100_000), facts: [...many, { label: "", value: "The last word." }] },
    ].entries()) {
      home.answers.length = 0;
      ask([question(10 + place, { ...long, passkey: null })]);
      await dialog.waitFor({ timeout: 10_000 }).catch(() => { throw new Error(`${name}: Home does not ask about a long request`); });
      const shown = await dialog.evaluate((node) => {
        const text = node.querySelector(".request-question-text");
        text.scrollTop = text.scrollHeight;
        const last = document.createRange();
        const words = text.lastElementChild.lastElementChild || text.lastElementChild;
        last.selectNodeContents(words);
        const [end, frame] = [last.getClientRects(), text.getBoundingClientRect()];
        return { all: text.textContent, room: frame.height, below: end[end.length - 1].bottom - frame.bottom };
      });
      assert.ok(shown.all.endsWith("The last word."), `${name}: the end of a long request is missing`);
      assert.ok(shown.room >= 80, `${name}: a long title leaves ${shown.room} px for the request`);
      assert.ok(shown.below <= 1, `${name}: the end of a long request lies ${shown.below} px below what a person can reach`);
      const [frameBox, yesBox] = [await dialog.boundingBox(), await yes.boundingBox()];
      assert.ok(yesBox.y + yesBox.height <= frameBox.y + frameBox.height + 1, `${name}: the yes of a long request is out of reach`);
      if (shots) await page.screenshot({ path: join(shots, `inbox-${name}-long-${place}.png`) });
      const gone = () => dialog.waitFor({ state: "detached", timeout: 250 }).then(() => true, () => false);
      for (let press = 0; press === 0 || !(await gone()); press += 1) {
        assert.ok(press < 20, "the question of a long request never takes the yes");
        await yes.click();
      }
      await until(() => home.answers.length > 0, "the yes to a long request");
      assert.deepEqual(home.answers, [{ number: 10 + place, consent: { yes: true } }]);
    }
    home.answers.length = 0;

    // A question that Home does not ask any more goes away, and nobody answers it.
    ask([question(3)]);
    await dialog.waitFor();
    ask([]);
    await dialog.waitFor({ state: "detached" });
    ask([question(4)]);
    await dialog.waitFor();
    await page.keyboard.press("Escape");
    await until(() => home.answers.length > 0, "the no to the next question");
    assert.deepEqual(home.answers, [{ number: 4 }]);
    home.answers.length = 0;
    assert.deepEqual(errors, [], `${name}: the page had an error`);
    await page.close();
  }
} finally {
  await browser.close();
  server.closeAllConnections();
  server.close();
}
console.log(`[inbox-screens] ${drawn} screens, a list of 5,000, the press and Home's question on a desk and on a phone: PASS`);
