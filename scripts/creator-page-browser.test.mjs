// The real Creator page in a browser, with a small Home behind it. What the
// form says is what goes to Home, and what cannot go is said before the upload.
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";
import { readFile } from "node:fs/promises";
import { extname, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const { chromium } = await importProductSmokePlaywright();
const root = fileURLToPath(new URL("../", import.meta.url));
const TYPES = { ".js": "text/javascript", ".css": "text/css", ".html": "text/html", ".svg": "image/svg+xml" };
const CHANNEL = `0x${"c".repeat(40)}`;
const USDC = { symbol: "USDC", address: `0x${"1".repeat(40)}`, decimals: 6 };
const ETH = { symbol: "ETH", address: `0x${"0".repeat(40)}`, decimals: 18 };

async function openCreator(t) {
  const home = { payTokens: [USDC, ETH], uploads: 0, published: [] };
  const server = http.createServer(async (request, response) => {
    const url = new URL(request.url, "http://creator.invalid");
    const json = (value) => {
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify(value));
    };
    let body = "";
    if (request.method !== "GET") for await (const chunk of request) body += chunk;
    if (url.pathname === "/api/apps/creator/public-ipfs") return json({ admin: true, gate_open: false, store: {} });
    if (url.pathname === "/api/creator/channels") {
      return json({ channels: [{ address: CHANNEL, name: "Mine" }], payTokens: home.payTokens, pools: [{ pool_did: "did:key:pool", label: "Main pool" }], stale: true });
    }
    if (url.pathname === "/api/provider/object/upload") {
      home.uploads += 1;
      return json({ status: "ok", data: {} });
    }
    if (url.pathname.startsWith("/api/provider/object/")) {
      const op = url.pathname.split("/").pop();
      if (op === "publish") home.published.push(JSON.parse(body));
      return json({ status: "ok", data: {
        roots: { roots: [{ id: "home", uri: "localhost://Users/person" }] },
        stat: { object: { revision: "r1" } },
        publish: { content_security: { mint_id: "ab".repeat(32) } },
      }[op] || {} });
    }
    const [, app, file] = url.pathname.match(/^\/apps\/([a-z-]+)\/(.*)$/) || [];
    const path = resolve(root, "capsules", app || "", "browser", file || "index.html");
    assert(path.startsWith(`${root}capsules${sep}`), url.pathname);
    const bytes = await readFile(path).catch(() => null);
    response.writeHead(bytes ? 200 : 404, { "content-type": TYPES[extname(path)] || "application/octet-stream" });
    response.end(bytes || "");
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(async () => {
    await browser.close();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  });
  const page = await browser.newPage({ viewport: { width: 1000, height: 1200 } });
  await page.goto(`http://127.0.0.1:${server.address().port}/apps/creator/#home_token=person`);
  await page.locator(`#channel option[value="${CHANNEL}"]`).waitFor({ state: "attached" });
  await page.locator("#creator-shell:not(.gated)").waitFor();
  const submit = page.locator("#submit-button");
  return {
    home,
    page,
    submit,
    /** A picture with every term but the ones a test is about. */
    async fill({ price = "0.01", file = "picture.png" } = {}) {
      await page.locator("#file-input").setInputFiles({ name: file, mimeType: "image/png", buffer: Buffer.from("picture") });
      await page.locator("#channel").selectOption(CHANNEL);
      await page.locator("#copies-input").fill("10");
      await page.locator("#price-input").fill(price);
    },
    async list() {
      const before = home.published.length;
      await submit.click();
      await page.locator("#success-panel:not(.hidden)").waitFor();
      assert.equal(home.published.length, before + 1);
      return home.published.at(-1).protection;
    },
  };
}

test("Creator sells in the currency that was chosen, or not at all", { timeout: 60_000 }, async (t) => {
  const { home, page, submit, fill, list } = await openCreator(t);
  const currency = page.locator("#currency");
  assert.equal(await currency.inputValue(), "USDC", "the first one is the default");
  await fill();
  await currency.selectOption("ETH");
  assert.equal((await list()).pay_token, ETH.address);

  // The next file is sold in the same currency.
  await page.locator("#reset-button").click();
  assert.equal(await currency.inputValue(), "ETH");
  await fill();
  assert.equal((await list()).pay_token, ETH.address);

  // The list is read again beside a typed price.
  await page.locator("#reset-button").click();
  await fill();
  const readAgain = async () => {
    await page.locator("#channel-approve").evaluate((button) => {
      document.querySelector("#currency option").id = "read-before";
      button.dataset.recheck = "true";
      button.click();
    });
    await page.locator("#read-before").waitFor({ state: "detached" });
  };
  await readAgain();
  assert.equal(await currency.inputValue(), "ETH");
  assert.equal(await submit.isEnabled(), true);
  // It is not offered any more: nothing is sold in another one.
  home.payTokens = [USDC];
  await readAgain();
  assert.equal(await currency.inputValue(), "");
  assert.equal(await submit.isEnabled(), false);
  await currency.selectOption("USDC");
  // The price was meant in the currency that is gone, so it is asked again.
  assert.equal(await page.locator("#price-input").inputValue(), "");
  assert.equal(await submit.isEnabled(), false);
  await page.locator("#price-input").fill("2");
  assert.equal((await list()).pay_token, USDC.address);
});

test("Creator sends every share that the form shows, or says which row it cannot send", { timeout: 60_000 }, async (t) => {
  const { page, submit, fill, list } = await openCreator(t);
  const row = (index) => page.locator(".royalty-row").nth(index);
  const said = page.locator("#royalty-total");
  const mine = `0x${"A".repeat(40)}`;
  const partner = `0x${"b".repeat(40)}`;
  await fill();
  assert.equal(await submit.isEnabled(), true, "the rows as they came need no address");
  await row(0).locator(".ry-pct").fill("65");
  assert.equal(await submit.isEnabled(), false);
  await page.locator("#royalty-add").click();
  await row(2).locator(".ry-addr").fill(partner);
  await row(2).locator(".ry-pct").fill("30");
  assert.equal(await submit.isEnabled(), false);
  assert.equal(await said.textContent(), "Payee 1 needs a valid 0x address.");
  await row(0).locator(".ry-addr").fill(mine);
  assert.equal(await said.textContent(), "Total royalty is 100% ✓");
  // All shares have to be named before anything goes.
  await row(2).locator(".ry-pct").fill("20");
  assert.equal(await submit.isEnabled(), false);
  assert.equal(await said.textContent(), "Creator and collaborator split is 850 of 950 units.");
  await row(2).locator(".ry-pct").fill("30");
  assert.deepEqual((await list()).listing.royalties, [
    { address: mine.toLowerCase(), units: 650 }, { address: partner, units: 300 },
  ]);
  // A free item has no shares to split.
  await page.locator("#reset-button").click();
  await fill();
  await row(0).locator(".ry-pct").fill("50");
  assert.equal(await submit.isEnabled(), false);
  await page.locator('.method[data-method="free"]').click();
  assert.equal(await submit.isEnabled(), true);
});

test("Creator says what is wrong with the cover or the title before it uploads", { timeout: 60_000 }, async (t) => {
  const { home, page, submit, fill, list } = await openCreator(t);
  const cover = (size) => page.locator("#thumb-input").setInputFiles({ name: "cover.png", mimeType: "image/png", buffer: Buffer.alloc(size, 1) });
  const said = page.locator("#thumb-drop-meta");
  await fill();
  await cover(4 * 1024 * 1024);
  assert.equal(await said.textContent(), "This picture has 4.0 MB. A cover can have up to 2 MB.");
  assert.equal(await page.locator("#thumb-preview-wrap").isVisible(), false);
  await cover(2 * 1024 * 1024);
  assert.equal(await page.locator("#thumb-preview-wrap").isVisible(), true);
  await page.locator("#thumb-remove").click();
  assert.equal(await said.textContent(), "click or drop");

  await page.locator("#title").fill("  ");
  await submit.click();
  assert.equal(await page.locator("#status-text").textContent(), "Give this listing a title.");
  assert.deepEqual([home.uploads, home.published.length], [0, 0], "nothing went to Home");
  await page.locator("#title").fill("A picture");
  assert.equal((await list()).listing.title, "A picture");
  assert.equal(home.uploads, 1);
});
