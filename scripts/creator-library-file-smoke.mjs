// "Protect and list" in Library opens Creator with that file: it stands there
// already, needs no upload, and is the one that is listed, in a browser tab of its
// own, on a desk and on a phone. A small Home of this file answers in place of the
// real one.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "./lib/stand-in.mjs";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { soon } from "./lib/app-screen-fixture.mjs";
import { tabRules, createOpenings } from "./lib/tab-opening.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const PAGES = fileURLToPath(new URL("../capsules/creator/browser/", import.meta.url));
const HOME = fileURLToPath(new URL("../capsules/home/browser/", import.meta.url));
const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css" };
const FOLDER = "localhost://Users/me/Documents";
const CHANNEL = "0x0000000000000000000000000000000000000022";
const asked = [];
const openings = createOpenings();
const tokens = new Set();
let listing = null;
let pool = null;
let gate = { gate_open: false };
let revision = "rev:1";
const server = createServer(async (request, response) => {
  const url = new URL(request.url, "http://localhost");
  const send = (status, body, type = "application/json", rules = null) => {
    response.writeHead(status, {
      "content-type": type, "cache-control": "no-store", "access-control-allow-origin": "*",
      "access-control-allow-headers": "content-type, x-elastos-home-token, accept",
      ...(rules && { "content-security-policy": rules }),
    });
    response.end(typeof body === "string" || Buffer.isBuffer(body) ? body : JSON.stringify(body));
  };
  const answer = (data) => send(200, { status: "ok", data });
  if (request.method === "OPTIONS") return send(204, "");
  const token = request.headers["x-elastos-home-token"];
  if (url.pathname.startsWith("/api/")) tokens.add(token);
  const sent = async () => {
    const parts = [];
    for await (const part of request) parts.push(part);
    return JSON.parse(Buffer.concat(parts).toString() || "{}");
  };
  if (url.pathname === "/api/apps/home/tab") return send(...openings.tab(await sent(), token));
  if (["/apps/home/tab-client.js", "/apps/home/words-client.js"].includes(url.pathname)) {
    return send(200, await readFile(join(HOME, url.pathname.split("/").at(-1))), TYPES[".js"]);
  }
  if (url.pathname === "/api/protected-content/default-pool/connect") {
    pool = await sent();
    return send(200, { configured: true, connected: true });
  }
  if (url.pathname === "/api/apps/creator/public-ipfs") return send(200, gate);
  if (url.pathname === "/api/creator/channels") {
    return send(200, { channels: [{ address: CHANNEL, name: "Mine" }],
      pools: [{ pool_did: "did:key:z6MkPool", label: "My pool" }],
      payTokens: [{ address: `0x${"0".repeat(40)}`, symbol: "ELA", decimals: 18 }] });
  }
  if (url.pathname.startsWith("/api/provider/object/")) {
    const parts = [];
    for await (const part of request) parts.push(part);
    const operation = url.pathname.split("/").at(-1);
    const body = operation === "upload" ? null : JSON.parse(Buffer.concat(parts).toString() || "{}");
    asked.push([operation, body]);
    if (operation === "roots") return answer({ roots: [{ id: "home", uri: "localhost://Users/me" }] });
    if (operation === "stat") return answer({ object: { uri: body.uri, revision } });
    if (operation === "publish") {
      await listing?.held;
      return answer({ content_security: { mint_id: "ab" } });
    }
    return answer({});
  }
  const name = normalize(url.pathname.replace(/^\/apps\/creator\/?/, "") || "index.html");
  try {
    assert.ok(url.pathname.startsWith("/apps/creator/") && !name.startsWith(".."));
    return send(200, await readFile(join(PAGES, name)), TYPES[extname(name)] || "application/octet-stream", tabRules("creator", `http://${request.headers.host}`));
  } catch {
    return send(404, "");
  }
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));

const playwright = await importProductSmokePlaywright();
let browser;
try {
  for (const engine of ["chromium", "webkit"]) {
    browser = await playwright[engine].launch(engine === "chromium" ? productSmokeLaunchOptions() : {});
    for (const phone of [false, true]) await inATab(phone);
    await browser.close();
    console.log(`ok ${engine}`);
  }
  console.log("creator-library-file-smoke: PASS");
} finally {
  await browser?.close();
  server.closeAllConnections();
  server.close();
}

async function inATab(phone) {
  const context = await browser.newContext(phone
    ? { viewport: { width: 390, height: 780 }, hasTouch: true, isMobile: true } : { viewport: { width: 1040, height: 940 } });
  context.setDefaultTimeout(8_000);
  const errors = [];
  const origin = `http://localhost:${server.address().port}`;
  const open = async (row) => {
    const page = await context.newPage();
    page.on("pageerror", (error) => errors.push(String(error)));
    await page.goto(origin + row.address);
    return page;
  };
  const report = (more = {}) => openings.open("creator", { library_uri: `${FOLDER}/report 1.pdf`, library_name: "report 1.pdf", library_revision: "rev:1", ...more });
  const drop = (page) => page.locator("#drop-title").textContent();
  const status = (page) => page.locator("#status-text").textContent();
  const terms = async (page) => {
    await page.locator(`#channel option[value="${CHANNEL}"]`).waitFor({ state: "attached" });
    await page.locator("#channel").selectOption(CHANNEL);
    await page.locator("#copies-input").fill("3");
    await page.locator("#price-input").fill("0.5");
  };
  const press = (page, name) => page.locator(name)[phone ? "tap" : "click"]();
  tokens.clear();

  // A kind that cannot be listed says so, whatever terms are entered.
  const odd = report({ library_uri: `${FOLDER}/odd.xyz`, library_name: "odd.xyz" });
  const oddly = await open(odd);
  await soon("a kind that cannot be listed", async () => /cannot be protected yet/.test(await status(oddly)));
  await terms(oddly);
  assert.equal(await oddly.locator("#submit-button").isDisabled(), true);
  await oddly.close({ runBeforeUnload: false });
  // An address of somewhere else is no file of Library.
  const wrong = await open(report({ library_uri: "https://example.org/wrong.pdf", library_name: "wrong.pdf" }));
  await soon("no file", async () => /Choose a file/.test(await drop(wrong)));
  await wrong.close({ runBeforeUnload: false });

  // The file that was chosen, its version, and nothing of it in the address.
  const first = report();
  const page = await open(first);
  await soon("the file of Library stands in the tab", async () => await drop(page) === "report 1.pdf");
  await soon("Home hears that it is there", () => first.status === "ready");
  assert.equal(page.url(), origin + first.address);
  assert.equal(await page.evaluate(() => globalThis.origin), "null", "the tab has no origin of its own");
  await terms(page);
  // Add starts empty, in a tab of its own, and takes nothing from the first.
  const empty = openings.open("creator", {}, "Marketplace");
  const other = await open(empty);
  await soon("the empty Creator", () => empty.status === "ready");
  assert.match(await drop(other), /Choose a file/);
  assert.equal(await drop(page), "report 1.pdf");
  assert.equal(await page.locator("#price-input").inputValue(), "0.5");

  // Back asks before it loses what was entered. An empty one just goes.
  const back = page.locator("#creator-back");
  if (phone) {
    await page.locator("#price-input").focus();
    const box = await back.boundingBox();
    assert.ok(box && box.y >= 0 && box.y < 60 && box.height >= 44, `Back is out of reach: ${JSON.stringify(box)}`);
  }
  await press(page, "#creator-back");
  await page.getByText("What you entered here is not kept.").waitFor();
  await page.getByRole("button", { name: "Stay", exact: true }).click();
  assert.equal(await page.locator("#price-input").inputValue(), "0.5");
  assert.equal(first.status, "ready");
  await other.locator("#creator-back").click();
  await soon("the way back of the empty one", () => empty.status === "ended");
  assert.equal(empty.choice, "done");

  // The passkey, Recovery and the draft: Home asks, and this tab waits with all that is in it.
  const waits = (operation) => soon(operation, () => first.asks.find((ask) => !ask.answer && ask.wish.operation === operation));
  await page.evaluate(() => {
    for (const id of ["pool-readiness"]) document.getElementById(id)?.classList.remove("hidden");
    document.getElementById("pool-connect-button").disabled = false;
  });
  const connect = page.locator("#pool-connect-button");
  await connect.evaluate((node) => node.click());
  const asks = await waits("home:passkey");
  assert.equal(typeof asks.wish.step, "string");
  assert.equal(asks.wish.request && typeof asks.wish.request, "object");
  await page.getByText("Switch to Home to continue.").waitFor();
  first.answers(false);
  await soon("the refused passkey", async () => /refused/i.test(await status(page)));
  assert.equal(pool, null);
  await connect.evaluate((node) => node.click());
  await waits("home:passkey");
  first.answers(true, { step_up_token: "proof" });
  await soon("the pool", () => pool !== null);
  assert.deepEqual(pool, { ...asks.wish.request, step_up_token: "proof" });
  pool = null;
  await page.locator("#recovery-bundle-open-system").evaluate((node) => node.click());
  await waits("home:recovery");
  await page.getByText("Switch to Home to continue.").waitFor();
  first.answers(true);
  await soon("Recovery is open", async () => /open in This Home/.test(await status(page)));
  await page.locator("#recovery-bundle-open-system").evaluate((node) => node.click());
  await waits("home:recovery");
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  await soon("the question is taken back", () => first.asks.length === 0);
  assert.deepEqual([await drop(page), await page.locator("#price-input").inputValue()], ["report 1.pdf", "0.5"], "the draft is as it was");

  // The same link once more: the second tab starts anew, and the draft stays in the first.
  const twin = await open(first);
  await page.getByText("This item is open in another tab now.").waitFor();
  assert.equal(await twin.locator("#price-input").inputValue(), "");
  await page.getByRole("button", { name: "Go on here", exact: true }).click();
  await soon("the first has it again", async () => await page.locator("dialog[open]").count() === 0);
  assert.deepEqual([await drop(page), await page.locator("#price-input").inputValue()], ["report 1.pdf", "0.5"], "the draft is as it was");
  await twin.getByText("This item is open in another tab now.").waitFor();
  await twin.close({ runBeforeUnload: false });
  // The browser asks before a draft goes with its tab.
  const question = page.waitForEvent("dialog");
  void page.close({ runBeforeUnload: true });
  const ask = await question;
  assert.equal(ask.type(), "beforeunload");
  await ask.dismiss();
  assert.equal(await page.locator("#price-input").inputValue(), "0.5");

  // A file that changed since is not listed.
  revision = "rev:2";
  const before = asked.filter(([operation]) => operation === "publish").length;
  await press(page, "#submit-button");
  await soon("the changed file", async () => /changed after you opened it/.test(await page.locator("body").innerText()));
  assert.equal(asked.filter(([operation]) => operation === "publish").length, before);
  revision = "rev:1";
  await page.close({ runBeforeUnload: false });

  // Listed: the result stays here, and Home shows it beside this tab.
  const second = report();
  const lists = await open(second);
  await soon("the file of the second", async () => await drop(lists) === "report 1.pdf");
  assert.equal(await lists.locator("#title").inputValue(), "", "a file's own name can be private, so it is no title by itself");
  await terms(lists);
  let settle;
  listing = { held: new Promise((resolve) => { settle = resolve; }) };
  asked.length = 0;
  await press(lists, "#submit-button");
  const [, body] = await soon("the listing", () => asked.find(([operation]) => operation === "publish"));
  assert.equal(body.uri, `${FOLDER}/report 1.pdf`);
  assert.deepEqual([body.protection.copies, body.protection.price, body.protection.channel], ["0x3", "0.5", CHANNEL]);
  assert.equal(body.protection.listing.title, "Protected content");
  assert.ok(!asked.some(([operation]) => operation === "upload"), "it is in Library already");
  settle();
  await lists.locator("#success-panel").waitFor();
  await press(lists, "#open-library-button");
  const shown = await soon("Library shows it", () => second.asks.find((ask) => ask.wish.operation === "home:reveal"));
  assert.deepEqual(shown.wish.to, { target: "library", uri: `${FOLDER}/report 1.pdf` });
  await lists.getByRole("button", { name: "Cancel", exact: true }).click();
  assert.equal(await lists.locator("#success-panel").isVisible(), true);
  const sorry = lists.getByText("Home could not show it. Try again.");
  assert.equal(await sorry.count(), 0, "who cancels knows it");
  await press(lists, "#open-library-button");
  await soon("asked once more", () => second.asks.find((ask) => !ask.answer && ask.wish.operation === "home:reveal"));
  second.answers(false);
  await sorry.waitFor();
  await press(lists, "#creator-back");
  await soon("nothing is asked after the listing", () => second.status === "ended");

  // A link of yesterday opens nothing.
  const stale = await open(second);
  await stale.getByText(/Reopen this item from Home/).waitFor();
  assert.ok([...tokens].every((token) => openings.rows.has(token)), `a request of another launch: ${[...tokens]}`);
  assert.deepEqual(errors, []);
  await context.close();
}
