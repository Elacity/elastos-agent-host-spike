#!/usr/bin/env node
// A person finds a paid app, sees its price and buys its pass: once as it should go, and once on each unlucky way. The
// page runs in a sealed frame as in Home. Home's answers are a fixture here; scripts/v3-acceptance/path-22 proves the
// same journey on an installed Home, with a chain that only the test has.
import assert from "node:assert/strict";
import { createServer } from "./lib/stand-in.mjs";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const pages = join(root, "scripts/fixtures/former-pages/marketplace/browser");
const shots = process.env.SMOKE_SCREENSHOTS || "";
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".png": "image/png", ".woff2": "font/woff2" };
const API = "/api/apps/marketplace/capsules";
const COIN = "0x0000000000000000000000000000000000000000";
const terms = (price) => ({ seller: "0x4444444444444444444444444444444444444444", price, quantity: "0x1", pay_token: COIN,
  payment_processor: null, currency: { symbol: "ETH", decimals: 18 } });
const forSale = (price = "0x2386f26fc10000") => ({ state: "offered", chain: "Base", offers: [terms(price)] });

const sale = { app_name: "a-second-app-with-a-long-name-of-its-own", price: "0x2386f26fc10000", pay_token: COIN, currency: { symbol: "ETH", decimals: 18 },
  copies: 100, channel: `0x${"c7".repeat(20)}`, mine: true, state: "on_sale",
  item: { chain: "base-mainnet", contract: `0x${"c7".repeat(20)}`, item_id: "1234567890".repeat(7) } };

const home = {};
const fresh = () => Object.assign(home, { trusted: true, asked: false, installed: false, pass: forSale(), buy: [], calls: [], lost: 0, ended: false, late: null,
  sales: { on: true, currencies: [{ symbol: "ETH", address: COIN, decimals: 18 }], passes: [sale], unread: 0 } });
const announcement = { payload: { name: "pro-notes" }, signature: "s" };
const offer = () => ({
  bundle_cid: "bafypro", name: "pro-notes", version: "0.1.0", description: "Notes for work.",
  publisher_did: "did:key:z6MkPublisher", publisher_fingerprint: "ab12-cd34-ef56-7890",
  access: { chain: "base-mainnet", contract: "0x5555555555555555555555555555555555555555", item_id: "7" },
  trust_state: home.trusted ? "trusted" : home.asked ? "asked" : "untrusted",
  install_state: home.installed ? "installed" : "available", human_asks: "", announcement,
});
const installedApp = {
  name: "pro-notes", title: "Pro notes", version: "0.1.0", role: "app", installed: true, launchable: true, launch_target: "pro-notes",
  active_cid: "bafypro", cid: "bafypro", publisher_did: "did:key:z6MkPublisher", requires: [], source: "installed-app",
  publisher_key: "ab12-cd34-ef56-7890", publisher_approved: true, install_number: 1,
};

function answer(path, body) {
  home.calls.push({ path, body });
  if (path === "/api/capsules/catalog") return [200, { capsules: home.installed ? [installedApp] : [] }];
  if (path === "/api/capsules/interfaces") return [200, { interfaces: [] }];
  if (path === API) return [200, { capsules: home.ended ? [] : [offer()] }];
  if (path === "/api/apps/marketplace/passes") return [200, home.sales];
  if (path === `${API}/pass`) return [200, home.pass];
  if (path === `${API}/buy`) {
    if (!home.trusted) {
      home.asked = true;
      return [409, { code: "publisher_trust_required" }];
    }
    // Each press or question gets the next answer. The last one stays.
    const now = home.buy.length > 1 ? home.buy.shift() : home.buy[0];
    return [now.state === "refused" ? 409 : 200, now];
  }
  if (path === `${API}/install`) {
    if (home.pass.state !== "held") return [400, { code: "capsule_request_refused", message: "You need the pass for this app." }];
    home.installed = true;
    return [200, { active_cid: "bafypro" }];
  }
  return [404, {}];
}

const server = createServer(async (request, response) => {
  const url = new URL(request.url, `http://${request.headers.host}`);
  const send = (status, type, body) => {
    response.writeHead(status, { "content-type": type, "access-control-allow-origin": "null",
      "access-control-allow-headers": "content-type,x-elastos-home-token" });
    response.end(body);
  };
  if (request.method === "OPTIONS") return send(204, "text/plain", "");
  if (url.pathname === "/") {
    const app = `/apps/marketplace/?home_origin=${encodeURIComponent(url.origin)}#home_token=t`;
    return send(200, "text/html", `<!doctype html><body style="margin:0"><iframe id="app" sandbox="allow-scripts allow-forms"
      style="border:0;width:100%;height:100vh" src="${app}"></iframe>
      <script>window.asked = []; addEventListener("message", (event) => window.asked.push(event.data));</script>`);
  }
  if (url.pathname.startsWith("/api/")) {
    let body = "";
    for await (const part of request) body += part;
    const [status, value] = answer(url.pathname, body);
    // A list as it was when it was asked for, which arrives later.
    if (url.pathname === API) await home.late;
    return send(status, "application/json", JSON.stringify(value));
  }
  const file = ["/apps/home/home-navigation-client.js", "/apps/home/words-client.js"].includes(url.pathname)
    ? join(root, "capsules/home/browser", url.pathname.split("/").at(-1))
    : join(pages, normalize(url.pathname.replace("/apps/marketplace/", "/")).replace(/\/$/, "/index.html"));
  try {
    return send(200, types[extname(file)] || "application/octet-stream", await readFile(file));
  } catch {
    return send(404, "text/plain", "");
  }
});
await new Promise((ready) => server.listen(0, "127.0.0.1", ready));

const waiting = (stage) => ({ state: "waiting", stage });
const refused = (code, more = {}) => ({ state: "refused", started: false, code, ...more });
// Every wait ends: with what it waits for, or with a word.
const until = async (done, what) => {
  for (const end = Date.now() + 10_000; !done();) {
    assert.ok(Date.now() < end, `Timed out: ${what}`);
    await new Promise((next) => setTimeout(next, 25));
  }
};
const bought = () => home.calls.filter((call) => call.path === `${API}/buy`).map((call) => JSON.parse(call.body));

const { chromium } = requireProductSmokePlaywright();
const browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
try {
  for (const [name, viewport] of [["desktop", { width: 1280, height: 900 }], ["phone", { width: 390, height: 844 }]]) {
    const errors = [];
    const open = async () => {
      const page = await browser.newPage({ viewport });
      page.on("pageerror", (error) => errors.push(String(error)));
      // The browser says so when the page asks for a focus that it does not get in Home's frame.
      page.on("console", (said) => { if (/autofocus/i.test(said.text())) errors.push(said.text()); });
      await page.goto(`http://127.0.0.1:${server.address().port}/`);
      const app = page.frameLocator("#app");
      const row = app.locator("#found-apps .store-row");
      await row.waitFor();
      return { page, app, row, detail: app.locator("#detail-content"), price: app.locator("#found-pass") };
    };
    const shot = async (page, step) => {
      if (!shots) return;
      await page.waitForTimeout(600); // panels fade in
      await page.screenshot({ path: join(shots, `paid-app-${name}-${step}.png`) });
    };

    // The price stands before any button that costs something.
    fresh();
    let { page, app, row, detail, price } = await open();
    assert.equal(await row.locator(".store-pill").innerText(), "View");
    await row.locator(".store-pill").click();
    await price.getByText("0.01 ETH").waitFor();
    const text = await detail.innerText();
    for (const words of ["Sold by 0x444444…444444 on Base", "What you get", "One pass for pro-notes."]) {
      assert.ok(text.includes(words), `${name}: the details do not show "${words}": ${text}`);
    }
    assert.doesNotMatch(text, /did:key|Internet|network|Carrier/);
    const box = await detail.boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= viewport.width, `${name}: the details do not fit`);
    assert.equal(bought().length, 0, "looking at the price is not buying");
    await shot(page, "1-price");

    // Buy: Wallet waits, the payment is sent, the pass arrives, and the app installs by itself.
    home.buy = [waiting("purchase_approval")];
    await price.getByRole("button", { name: "Buy for 0.01 ETH" }).click();
    await price.getByText("Wallet waits for your answer.").waitFor();
    assert.equal(await price.getByRole("button", { name: /^Buy/ }).count(), 0, "a second press could start another purchase");
    await price.getByRole("button", { name: "Open Wallet" }).click();
    // Home opens Wallet for Marketplace only without a query, or with the choice of a connection in it.
    await page.waitForFunction(() => window.asked.some((m) => m?.type === "home:open-target" && m.target === "wallet" && !("query" in m)));
    await shot(page, "2-wallet");
    home.buy = [waiting("access_evidence")];
    await price.getByText("Your payment is confirmed. Home is checking for your pass.").waitFor({ timeout: 10000 });
    await shot(page, "3-sent");
    // The page asks again, and a screen reader hears the same words only once.
    await price.evaluate((box) => { window.said = 0; new MutationObserver(() => { window.said += 1; }).observe(box, { childList: true }); });
    const before = bought().length;
    while (bought().length < before + 2) await page.waitForResponse(/marketplace\/capsules\/buy$/);
    assert.equal(await price.evaluate(() => window.said), 0, `${name}: the same words are said again`);
    home.pass = { state: "held" };
    home.buy = [{ state: "held" }];
    await app.getByText("You have the pass. pro-notes is installed.").waitFor({ timeout: 10000 });
    // Home has recorded it after the first answer. From then on the page only goes on with that one.
    for (const [place, sent] of bought().entries()) {
      assert.deepEqual(sent, { announcement, agreed: { seller: terms().seller, price: "0x2386f26fc10000", pay_token: COIN },
        ...(place ? { go_on: true } : {}) });
    }
    const mine = app.locator(".store-row[data-app^='installed:']").first();
    await mine.getByRole("button", { name: "Open" }).click();
    await page.waitForFunction(() => window.asked.some((m) => m?.type === "home:open-target" && m.target === "pro-notes"));
    await page.close();

    // Refused in Wallet: it says so, nothing asks again by itself, and the price is there for another decision.
    fresh();
    home.buy = [waiting("purchase_approval"), refused("declined")];
    ({ page, app, row, detail, price } = await open());
    await row.locator(".store-row-title").click();
    await price.getByRole("button", { name: /^Buy/ }).click();
    await price.getByText("You declined this in your wallet. Nothing was paid.").waitFor({ timeout: 10000 });
    const asked = bought().length;
    await page.waitForTimeout(5000);
    assert.equal(bought().length, asked, `${name}: the page asked again after a refusal`);
    await shot(page, "4-refused");
    // Not enough money, and a price that changed: the new one is on the button.
    const looks = () => home.calls.filter((call) => call.path === `${API}/pass`).length;
    const looked = looks();
    home.buy = [refused("not_enough_money")];
    await price.getByRole("button", { name: /^Buy/ }).click();
    await price.getByText("Your wallet has less than the price and the fee. Nothing was paid.").waitFor();
    // The page asks for the price again after a refusal. That answer still has the old one.
    await until(() => looks() > looked, "the page asks for the price again");
    home.buy = [refused("terms_changed", { current: terms("0x4") })];
    home.pass = forSale("0x470de4df820000");
    await price.getByRole("button", { name: "Buy for 0.01 ETH" }).click();
    await price.getByText("The price changed.").waitFor();
    await price.getByRole("button", { name: "Buy for 0.02 ETH" }).waitFor();
    await page.close();

    // The page was closed after Buy: the same purchase goes on, on its own terms, and no price stands beside it.
    fresh();
    home.pass = { state: "buying", mine: true, paid: false, chain: "Base", offer: terms("0x2386f26fc10000") };
    home.buy = [waiting("access_evidence")];
    ({ page, app, row, detail, price } = await open());
    await row.locator(".store-row-title").click();
    await price.getByText("You started to buy this pass for 0.01 ETH.").waitFor();
    assert.equal(bought().length, 0, "opening the page again asked Wallet");
    assert.equal(await price.getByRole("button", { name: /^Buy/ }).count(), 0, "a second purchase is offered");
    await shot(page, "5-again");
    await price.getByRole("button", { name: "Continue" }).click();
    await price.getByText("Your payment is confirmed. Home is checking for your pass.").waitFor();
    assert.equal(bought()[0].agreed.price, "0x2386f26fc10000");
    // The chain is silent for a while. Nobody is told that nothing was paid.
    home.buy = [refused("unavailable", { started: true })];
    await price.getByText("There is no answer yet.").waitFor({ timeout: 10000 });
    assert.doesNotMatch(await detail.innerText(), /Nothing was paid/);
    await page.close();

    // A missing currency leaves the saved terms intact. Only Continue resumes the purchase.
    fresh();
    const token = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
    const saved = { ...terms("0x4c4b40"), pay_token: token, currency: null };
    home.pass = { state: "buying", mine: true, paid: false, chain: "Base", offer: saved };
    home.buy = [waiting("purchase_approval")];
    ({ page, app, row, detail, price } = await open());
    await row.locator(".store-row-title").click();
    await price.getByText("Home could not load the price.").waitFor();
    assert.equal(await price.getByRole("button", { name: /^(Buy|Continue)/ }).count(), 0);
    saved.currency = { symbol: "USDC", decimals: 6 };
    await price.getByRole("button", { name: "Look again" }).click();
    await price.getByText("You started to buy this pass for 5 USDC.").waitFor();
    assert.equal(bought().length, 0);
    await price.getByRole("button", { name: "Continue" }).click();
    await price.getByText("Wallet waits for your answer.").waitFor();
    assert.deepEqual(bought(), [{ announcement, agreed: { seller: saved.seller, price: saved.price, pay_token: token }, go_on: true }]);
    await page.close();

    // The offer ends while its details stand open: no button is left that does nothing. A purchase that runs goes on,
    // and whoever has the pass by then hears that too.
    fresh();
    ({ page, app, row, detail, price } = await open());
    const again = () => app.locator("body").evaluate(() => window.dispatchEvent(new MessageEvent("message",
      { origin: "null", source: window.parent, data: { type: "elastos:menu-command", cmd: "refresh" } })));
    await row.locator(".store-row-title").click();
    home.buy = [waiting("access_evidence")];
    await price.getByRole("button", { name: /^Buy/ }).click();
    await price.getByText("Your payment is confirmed. Home is checking for your pass.").waitFor({ timeout: 10000 });
    home.ended = true;
    await again();
    await row.waitFor({ state: "detached" });
    await price.getByText("Your payment is confirmed. Home is checking for your pass.").waitFor();
    assert.equal(await detail.getByText("This offer changed or ended.").count(), 0, `${name}: a purchase that runs is not over`);
    home.pass = { state: "held" };
    home.buy = [{ state: "held" }];
    await app.getByText("You have the pass. This app is no longer offered.").waitFor({ timeout: 10000 });
    // The details that stand open say the end as well, and wait for nothing.
    await price.getByText("You have the pass for this app.").waitFor({ timeout: 5000 });
    await detail.getByText("This offer changed or ended. Close it and look again.", { exact: true }).waitFor();
    assert.equal(await detail.getByRole("button", { name: /^(Buy|Install|Open|Continue)/ }).count(), 0);
    assert.doesNotMatch(await detail.innerText(), /Buying|not confirmed/);
    await page.close();
    fresh();
    ({ page, app, row, detail, price } = await open());
    await row.locator(".store-row-title").click();
    home.buy = [waiting("access_evidence")];
    await price.getByRole("button", { name: /^Buy/ }).click();
    await price.getByText("Your payment is confirmed. Home is checking for your pass.").waitFor({ timeout: 10000 });
    home.ended = true;
    await again();
    await row.waitFor({ state: "detached" });
    home.buy = [refused("declined")];
    await price.getByText("You declined this in your wallet. Nothing was paid.").waitFor({ timeout: 10000 });
    assert.equal(await detail.getByRole("button", { name: /^(Buy|Install|Open|Continue)/ }).count(), 0);
    await page.close();

    // Two looks at the list run at once, and the older answer comes last: it changes nothing.
    const lists = () => home.calls.filter((call) => call.path === API).length;
    const overtaken = async (before, after) => {
      let arrive;
      Object.assign(home, before, { late: new Promise((done) => { arrive = done; }) });
      const asked = lists();
      await again();
      await until(() => lists() > asked, "the first look");
      const old = page.waitForResponse((response) => response.url().endsWith(API) && response.request() === first);
      Object.assign(home, after, { late: null });
      const second = page.waitForResponse((response) => response.url().endsWith(API), { timeout: 10000 });
      await again();
      await (await second).finished();
      await after.seen();
      arrive();
      await (await old).finished();
      await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
    };
    let first = null;
    const listAsked = (request) => { if (request.method() === "GET" && request.url().endsWith(API)) first ||= request; };
    fresh();
    ({ page, app, row, detail, price } = await open());
    page.on("request", listAsked);
    await overtaken({ ended: false }, { ended: true, seen: () => row.waitFor({ state: "detached" }) });
    assert.equal(await row.count(), 0, `${name}: an older list brought the ended offer back`);
    await page.close();
    first = null;
    fresh();
    ({ page, app, row, detail, price } = await open());
    page.on("request", listAsked);
    await row.locator(".store-row-title").click();
    await price.getByRole("button", { name: /^Buy/ }).waitFor();
    await overtaken({ ended: true }, { ended: false, seen: async () => {} });
    assert.equal(await row.count(), 1, `${name}: an older list took a valid offer away`);
    assert.equal(await price.getByRole("button", { name: /^Buy/ }).count(), 1);
    await page.close();

    // Nothing is running any more, and the offer ends.
    fresh();
    ({ page, app, row, detail, price } = await open());
    await row.locator(".store-row-title").click();
    await price.getByRole("button", { name: /^Buy/ }).waitFor();
    home.ended = true;
    await again();
    await detail.getByText("This offer changed or ended. Close it and look again.", { exact: true }).waitFor();
    assert.equal(await detail.getByRole("button", { name: /^(Buy|Install)/ }).count(), 0);
    await page.close();

    // A new publisher is asked about first, and a no costs nothing.
    fresh();
    home.trusted = false;
    home.buy = [waiting("purchase_approval")];
    ({ page, app, row, detail, price } = await open());
    await row.locator(".store-row-title").click();
    await price.getByRole("button", { name: /^Buy/ }).click();
    await app.getByText("Home asks if you trust this publisher.").waitFor();
    home.asked = false;
    await price.getByText("The publisher was not approved. Nothing was paid.").waitFor({ timeout: 10000 });
    await price.getByRole("button", { name: /^Buy/ }).click();
    await app.getByText("Home asks if you trust this publisher.").waitFor();
    home.trusted = true;
    await price.getByText("Wallet waits for your answer.").waitFor({ timeout: 10000 });
    await page.close();

    // The sheet where a maker sells a pass: it fits, a finger finds each field, and a phone does not zoom into one.
    fresh();
    ({ page, app } = await open());
    if (name === "phone") await app.locator("html").evaluate((html) => html.setAttribute("data-el-form-factor", "phone"));
    await app.locator("#open-paid-apps").evaluate((entry) => entry.click());
    const sheet = app.locator("#paid-apps-dialog");
    await sheet.getByText("a-second-app-with-a-long-name-of-its-own: On sale").waitFor();
    assert.equal(await sheet.evaluate((dialog) => dialog.ownerDocument.activeElement.id), "paid-apps-title", `${name}: the sheet starts at its top`);
    const beyond = await sheet.evaluate((dialog) => [...dialog.querySelectorAll("*")]
      .filter((part) => part.getBoundingClientRect().right > dialog.getBoundingClientRect().right + 1).map((part) => part.outerHTML.slice(0, 80)));
    assert.deepEqual(beyond, [], `${name}: the sheet for paid apps does not fit`);
    const controls = await sheet.locator("input, select, button").evaluateAll((all) => all.filter((one) => one.offsetParent)
      .map((one) => ({ what: one.id || one.textContent || one.value, height: Math.round(one.getBoundingClientRect().height), font: parseFloat(getComputedStyle(one).fontSize), field: !one.matches("button") })));
    assert.equal(controls.filter((one) => one.field).length, 6, `${name}: the command and the five fields stand there`);
    if (name === "phone") {
      assert.deepEqual(controls.filter((one) => one.height < 44 || (one.field && one.font < 16)), [], "a phone needs 44 px, and 16 px letters in a field");
    }
    // Closed and opened again, with a new answer of Home: what was typed is still there.
    await sheet.locator("#paid-app-name").fill("pro-notes");
    await sheet.locator("#paid-app-price").fill("4.50");
    await shot(page, "6-sheet");
    home.sales.passes = [{ ...sale, state: "sold_out" }];
    await sheet.getByRole("button", { name: "Look again", exact: true }).click();
    await sheet.getByText(`${sale.app_name}: Sold out`).waitFor();
    assert.equal(await sheet.getByRole("button", { name: "Continue" }).count(), 0);
    home.sales.passes = [sale];
    await sheet.getByRole("button", { name: "Look again", exact: true }).click();
    await sheet.getByText(`${sale.app_name}: On sale`).waitFor();
    await sheet.getByText("Sold out").waitFor({ state: "detached" });
    await sheet.getByRole("button", { name: "Close" }).click();
    home.sales = { ...home.sales, passes: [] };
    await app.locator("#open-paid-apps").evaluate((entry) => entry.click());
    await sheet.getByText("On sale").waitFor({ state: "detached" });
    assert.deepEqual([await sheet.locator("#paid-app-name").inputValue(), await sheet.locator("#paid-app-price").inputValue()], ["pro-notes", "4.50"]);
    await page.close();

    assert.deepEqual(errors, []);
  }
  console.log("marketplace-paid-app-smoke: OK (desktop and phone)");
} finally {
  await browser.close();
  server.close();
}
