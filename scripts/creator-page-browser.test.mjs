// The real Creator page in a browser, with a small Home behind it. What the
// form says is what goes to Home, and what cannot go is said before the upload.
import { pageFolder } from "./lib/app-page-folder.mjs";
import assert from "node:assert/strict";
import * as http from "./lib/stand-in.mjs";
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
  const home = { payTokens: [USDC, ETH], uploads: 0, published: [], unfinished: [], discarded: 0, refusal: null };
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
      if (op === "discard_protection") home.discarded += 1;
      if (op === "publish" && home.refusal) return json({ status: "error", message: "An earlier attempt stands.", attempt_conflict: home.refusal });
      if (op === "publish") home.published.push(JSON.parse(body));
      return json({ status: "ok", data: {
        roots: { roots: [{ id: "home", uri: "localhost://Users/person" }] },
        stat: { object: { revision: "r1" } },
        publish: { content_security: { mint_id: "ab".repeat(32) } },
        unfinished_protections: { unfinished: home.unfinished },
        discard_protection: { schema: "elastos.library.protection-discarded/v1", uri: body && JSON.parse(body).uri, discarded: true },
      }[op] || {} });
    }
    const [, app, file] = url.pathname.match(/^\/apps\/([a-z-]+)\/(.*)$/) || [];
    const path = resolve(root, pageFolder(app || ""), file || "index.html");
    assert(path.startsWith(root), url.pathname);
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
  const address = `http://127.0.0.1:${server.address().port}/apps/creator/#home_token=person`;
  await page.goto(address);
  await page.locator(`#channel option[value="${CHANNEL}"]`).waitFor({ state: "attached" });
  await page.locator("#creator-shell:not(.gated)").waitFor();
  const submit = page.locator("#submit-button");
  return {
    home,
    page,
    address,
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

test("Creator says who gets what of a resale, and sends the number that it says", { timeout: 60_000 }, async (t) => {
  const { home, page, address, submit, fill, list } = await openCreator(t);
  const field = page.getByLabel("The reseller's share (%)");
  const said = page.locator("#reseller-cut-hint");
  const rest = "goes to the royalty holders of the item, as its contract shares it.";
  const shares = (reseller) => `Of each resale, ${reseller}% goes to the person who sells their copy. The rest ${rest}`;
  await fill();
  assert.equal(await field.isVisible(), false, "a copy that is not resold has no share to set");
  await page.locator('.method[data-method="buy_and_resell"]').click();
  assert.equal(await field.inputValue(), "90");
  assert.equal(await said.textContent(), shares(90));
  for (const [typed, sentence, sent] of [["82.5", shares(82.5), 825], ["95", shares(95), 950], ["", shares(90), 900], ["0", shares(0), 0]]) {
    await fill();
    await page.locator('.method[data-method="buy_and_resell"]').click();
    // More than the contract takes, less than nothing, or what would be rounded never goes.
    for (const refused of ["95.1", "95.04", "89.96", "-0.04", "100", "-1", "90e"]) {
      await field.press("ControlOrMeta+a");
      await field.pressSequentially(refused);
      assert.equal(await submit.isEnabled(), false, refused);
      assert.equal(await said.textContent(), `Enter a share from 0 to 95%, with one decimal at most. The rest of each resale ${rest}`);
    }
    await field.fill(typed);
    assert.equal(await said.textContent(), sentence);
    assert.equal((await list()).listing.reseller_cut, sent);
    await page.locator("#reset-button").click();
  }

  // Terms that come back bring their own share, not the usual one.
  const terms = { access_method: "buy_and_resell", reseller_cut: 800, copies: "0x1", price: "0x2710", channel: CHANNEL, pay_token: USDC.address };
  home.unfinished = [{ uri: "localhost://Users/person/Page.pdf", name: "Page.pdf", recoverable: true, stage: "assemble", resume: "recorded_terms", can_start_over: true, terms }];
  await page.goto("about:blank");
  await page.goto(address);
  await page.locator("#unfinished-dialog").getByRole("button", { name: "Resume", exact: true }).waitFor();
  await page.locator("#unfinished-dialog").getByRole("button", { name: "Start over", exact: true }).click();
  await page.locator("#resell-field:not(.hidden)").waitFor();
  assert.equal(await field.inputValue(), "80");
  assert.equal(await said.textContent(), shares(80));

  // An earlier version took the whole sale, and the contract never does. Where the
  // chain has not answered yet, Resume still finds out what became of it.
  for (const over of [true, false]) {
    home.unfinished = [{ ...home.unfinished[0], can_start_over: over, terms: { ...terms, reseller_cut: 1000 } }];
    await page.goto("about:blank");
    await page.goto(address);
    const dialog = page.locator("#unfinished-dialog");
    await dialog.getByRole("button").first().waitFor();
    const buttons = await dialog.getByRole("button").allTextContents();
    assert.deepEqual([buttons.includes("Resume"), buttons.includes("Start over")], [!over, over]);
    assert.equal(await dialog.getByText(`The reseller's share of this one is more than 95%, and the contract ${over
      ? "never takes that. Start over and enter a smaller share."
      : "takes no more. If a wallet still asks you to approve it, decline. Resume shows what became of it."}`, { exact: true }).count(), 1);
  }
  await page.goto("about:blank");
  home.unfinished[0].can_start_over = true;
  await page.goto(address);
  await page.locator("#unfinished-dialog").getByRole("button", { name: "Start over", exact: true }).click();
  await page.locator("#resell-field:not(.hidden)").waitFor();
  assert.equal(await field.inputValue(), "100");
  assert.match(await said.textContent(), /^Enter a share from 0 to 95%/);
});

test("Start over sets nothing aside while a share on the form cannot go", { timeout: 60_000 }, async (t) => {
  const { home, page, submit, fill } = await openCreator(t);
  const field = page.getByLabel("The reseller's share (%)");
  const row = page.locator(".royalty-row").nth(0).locator(".ry-pct");
  const again = page.locator("#recovery-actions").getByRole("button", { name: "Start over", exact: true });
  const said = page.locator("#status-text");
  await fill();
  await page.locator('.method[data-method="buy_and_resell"]').click();
  home.refusal = { reason: "media_preparation_failed", can_start_over: true };
  await submit.click();
  await again.waitFor();
  await field.fill("100");
  await again.click();
  assert.match(await said.textContent(), /^Enter a share from 0 to 95%/);
  await field.fill("95");
  await row.fill("50");
  await again.click();
  assert.equal(await said.textContent(), "Payee 1 needs a valid 0x address.");
  assert.equal(home.discarded, 0);
  await row.fill("95");
  home.refusal = null;
  await again.click();
  await page.locator("#success-panel:not(.hidden)").waitFor();
  assert.deepEqual([home.discarded, home.published.at(-1).protection.listing.reseller_cut], [1, 950]);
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

test("Creator calls a film a film when the browser does not know its type, also when it goes on with one", { timeout: 60_000 }, async (t) => {
  const { home, page, address } = await openCreator(t);
  const badge = page.locator("#drop-badge");
  const converts = () => page.locator('li[data-stage="transcode"]').evaluate((row) => !row.classList.contains("hidden"));
  const choose = async (name, mimeType) => {
    await page.locator("#file-input").setInputFiles({ name, mimeType, buffer: Buffer.from("bytes") });
    assert.equal(await page.locator("#drop-title").textContent(), name);
  };
  // As in a browser that does not know the ending, whatever this one's own list says.
  await page.evaluate(() => Object.defineProperty(File.prototype, "type", { get: () => "" }));
  await choose("Film.mkv", "");
  assert.equal(await badge.textContent(), "media");
  assert.match(await page.locator("#drop-meta-text").textContent(), /plays in Elacity Player$/);
  assert.equal(await converts(), true);
  await choose("Page.pdf", "");
  assert.equal(await badge.textContent(), "object");
  assert.match(await page.locator("#drop-meta-text").textContent(), /opens in Elacity Reader$/);
  assert.equal(await converts(), false);

  // Home lists a mint that stopped by the name of its file alone.
  for (const [name, kind] of [["Film.mkv", "media"], ["Page.pdf", "object"]]) {
    home.unfinished = [{ uri: `localhost://Users/person/${name}`, name, recoverable: true, stage: "assemble", resume: "enter_terms" }];
    await page.goto("about:blank");
    await page.goto(address);
    await page.locator("#unfinished-dialog").getByRole("button", { name: "Resume", exact: true }).click();
    assert.equal(await page.locator("#drop-title").textContent(), name);
    assert.equal(await badge.textContent(), kind);
    assert.equal(await converts(), kind === "media", name);
  }
});
