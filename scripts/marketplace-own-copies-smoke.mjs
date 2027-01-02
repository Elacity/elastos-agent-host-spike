#!/usr/bin/env node
// Two people and the numbered copies of a little book: one buys a copy, looks at it, lends it, gives it away and sells
// one on; the other finds each offer without a new page. The page runs in a sealed frame as in Home. Home's register is
// a small fixture here; the server's own tests prove its rules.
import assert from "node:assert/strict";
import { createServer } from "./lib/stand-in.mjs";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { setPhoneFormFactor } from "./lib/phone-drawer-assert.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const pages = join(root, "scripts/fixtures/former-pages/marketplace/browser");
const shots = process.env.SMOKE_SCREENSHOTS || "";
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".png": "image/png", ".woff2": "font/woff2" };
const COPIES = "/api/apps/marketplace/copies";
const EDITION = "owned-copies-test:0x80e9870f3bc9d9316695298cdfb12d53d1744aae:1";
const may = { give: true, lend_days: 14, sell: true, maker_share: 10 };

const home = {};
const fresh = (on = true) => Object.assign(home, { on, owners: [], loan: null, open: null, coins: { ada: 100, ben: 100 }, calls: [], refuse: null });
const names = { ada: "Ada", ben: "Ben" };
const id = (person) => `did:key:z${person}`;
const now = () => Math.floor(Date.now() / 1000);

function view(me) {
  const other = me === "ada" ? "ben" : "ada";
  const named = (person) => (person === me ? "you" : names[person]);
  const row = { copy: { edition: EDITION, number: 1 }, title: "Four seasons", copies: 3 };
  const owner = home.owners.at(-1)?.[0];
  const open = home.open;
  const seen = { coins: home.coins[me], yours: [], borrowed: [], offers: [], people: [{ id: id(other), name: names[other] }],
    editions: [{ edition: EDITION, title: "Four seasons", copies: 3, left: owner ? 2 : 3, price: 5, may, maker: "somebody with the key ab12-cd34" }] };
  if (owner === me) {
    seen.yours.push({ ...row, may, lent: home.loan && { to: named(home.loan.to), until: home.loan.until },
      offered: open && { to: open.to && named(open.to), offer: open.offer },
      owners: home.owners.map(([person, since]) => ({ name: named(person), since })) });
  } else if (open && (!open.to || open.to === me)) {
    seen.offers.push({ ...row, from: named(owner), offer: open.offer, for_you: Boolean(open.to) });
  }
  if (home.loan?.to === me) seen.borrowed.push({ ...row, from: named(owner), until: home.loan.until });
  return seen;
}

function take(me, step) {
  if (home.refuse) return [409, { code: "changed", message: home.refuse }];
  if (step.step === "buy") {
    home.coins[me] -= step.price;
    home.owners.push([me, now()]);
  }
  if (step.step === "offer") home.open = { to: Object.keys(names).find((person) => id(person) === step.to) || null, offer: step.offer };
  if (step.step === "withdraw") home.open = null;
  if (step.step === "return") home.loan = null;
  if (step.step === "take") {
    const { offer } = home.open;
    home.open = null;
    if (offer.kind === "loan") home.loan = { to: me, until: now() + offer.minutes * 60 };
    else {
      if (offer.kind === "sale") {
        home.coins[me] -= offer.price;
        home.coins[home.owners.at(-1)[0]] += offer.price * 0.9;
      }
      home.owners.push([me, now()]);
    }
  }
  return [200, view(me)];
}

function answer(path, me, body) {
  home.calls.push({ path, me, body: body && JSON.parse(body) });
  if (path === "/api/capsules/catalog") return [200, { capsules: [], policy: home.on ? { owned_copies: true } : {} }];
  if (path === "/api/capsules/interfaces") return [200, { interfaces: [] }];
  if (path === "/api/apps/marketplace/capsules") return [200, { capsules: [] }];
  if (path === COPIES && home.on) return body ? take(me, JSON.parse(body)) : [200, view(me)];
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
    const app = `/apps/marketplace/?home_origin=${encodeURIComponent(url.origin)}#home_token=${url.searchParams.get("who")}`;
    return send(200, "text/html", `<!doctype html><body style="margin:0"><iframe id="app" sandbox="allow-scripts allow-forms"
      style="border:0;width:100%;height:100vh" src="${app}"></iframe>`);
  }
  if (url.pathname.startsWith("/api/")) {
    let body = "";
    for await (const part of request) body += part;
    const [status, value] = answer(url.pathname, request.headers["x-elastos-home-token"], body);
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

const steps = () => home.calls.filter((call) => call.path === COPIES && call.body).map(({ me, body }) => ({ me, ...body }));
const { chromium } = requireProductSmokePlaywright();
const browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
try {
  for (const [size, viewport] of [["desktop", { width: 1280, height: 900 }], ["phone", { width: 390, height: 844 }]]) {
    const errors = [];
    const arrive = async (who) => {
      const page = await browser.newPage({ viewport });
      page.on("pageerror", (error) => errors.push(String(error)));
      await page.goto(`http://127.0.0.1:${server.address().port}/?who=${who}`);
      const app = page.frameLocator("#app");
      await app.locator("#store-title").waitFor();
      if (viewport.width < 600) await setPhoneFormFactor(page.frames().find((frame) => frame.url().includes("/apps/marketplace/")));
      await app.getByText("No apps to show").waitFor();
      return { page, app, sheet: app.locator("#detail-content"), tab: app.locator('[data-destination="copies"]') };
    };
    const show = async ({ app, tab }) => {
      if (viewport.width < 600) await app.getByRole("button", { name: "Show sidebar" }).click();
      await tab.click();
      await app.locator("#store-title").getByText("Your copies").waitFor();
    };
    const shot = async (page, step) => {
      if (!shots) return;
      await page.waitForTimeout(600); // panels fade in
      await page.screenshot({ path: join(shots, `own-copies-${size}-${step}.png`) });
    };
    const fits = async ({ page }, what) => {
      const wide = await page.frames().find((frame) => frame.url().includes("/apps/marketplace/"))
        .evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      assert.ok(wide <= 0, `${size}: ${what} is ${wide} pixels too wide`);
    };

    // Switched off, nothing of it is there and Home is not asked.
    fresh(false);
    const off = await arrive("ada");
    assert.equal(await off.tab.isVisible(), false);
    assert.equal(await off.tab.getAttribute("hidden"), "");
    assert.equal(home.calls.some((call) => call.path === COPIES), false, `${size}: the page asks for copies while they are off`);
    await off.page.close();

    fresh();
    const ada = await arrive("ada");
    const ben = await arrive("ben");
    await show(ada);
    await show(ben);
    await ada.app.getByText("3 of 3 copies left. Made by somebody with the key ab12-cd34.").waitFor();
    await shot(ada.page, "1-for-sale");
    await ada.app.getByRole("button", { name: "Buy for 5 test coins" }).click();
    await ada.app.getByText("You have 95 test coins.").waitFor();
    await ada.app.getByText("Copy 1 of 3. Yours.").waitFor();
    await fits(ada, "the list");
    await shot(ada.page, "2-yours");

    // The sheet: what she may do, and only the fields that belong to it.
    const view = () => ada.app.getByRole("button", { name: "View", exact: true }).click();
    await view();
    await ada.sheet.getByText("Lend it for up to 14 days.").waitFor();
    const field = (name) => ada.sheet.getByLabel(name);
    assert.deepEqual([await field("For how long").isVisible(), await field("Price in test coins").isVisible()], [false, false]);
    await ada.sheet.getByText("Then it is theirs, and you can no longer open it.").waitFor();
    await field("What").selectOption("loan");
    assert.equal(await field("For how long").isVisible(), true);
    assert.deepEqual(await field("For how long").locator("option").allInnerTexts(), ["2 minutes, to try it", "1 hour", "1 day", "1 week"]);
    await field("For how long").selectOption({ label: "1 day" });
    await fits(ada, "the sheet");
    await shot(ada.page, "3-lend");
    await ada.sheet.getByRole("button", { name: "Offer it" }).click();
    await ada.app.getByText("Copy 1 of 3. Offered to Ben for 1 day.").waitFor();

    // Ben has the page open and does nothing. The offer comes to him.
    await ben.app.getByText("Copy 1 of 3. A loan from Ada for 1 day.").waitFor({ timeout: 15000 });
    await shot(ben.page, "4-offered");
    await ben.app.getByRole("button", { name: "Borrow it" }).click();
    await ben.app.getByText(/Copy 1 of 3\. From Ada, until /).waitFor();
    await ada.app.getByText(/Copy 1 of 3\. Lent to Ben until /).waitFor({ timeout: 15000 });
    await view();
    assert.equal(await ada.sheet.getByRole("button", { name: "Offer it" }).count(), 0, `${size}: a lent copy can be passed on`);
    await ada.sheet.getByRole("button", { name: "Close" }).last().click();
    await ben.app.getByRole("button", { name: "Give back" }).click();
    await ben.app.getByText("You gave the copy back.").waitFor();
    await ada.app.getByText("Copy 1 of 3. Yours.").waitFor({ timeout: 15000 });

    // An offer can be taken back, and then sold to whoever pays.
    await view();
    await ada.sheet.getByRole("button", { name: "Offer it" }).click();
    await ada.app.getByText("Copy 1 of 3. Offered to Ben as a gift.").waitFor();
    await view();
    await ada.sheet.getByRole("button", { name: "Take the offer back" }).click();
    await ada.app.getByText("Copy 1 of 3. Yours.").waitFor();
    await view();
    await field("What").selectOption("sale");
    await field(/^To/).selectOption({ label: "Whoever pays first" });
    await field("Price in test coins").fill("30");
    await ada.sheet.getByRole("button", { name: "Offer it" }).click();
    await ada.app.getByText("Copy 1 of 3. For sale for 30 test coins.").waitFor();
    const buy = ben.app.getByRole("button", { name: "Buy for 30 test coins" });
    await buy.waitFor({ timeout: 15000 });
    // Home says no: its sentence stands there, and nothing looks bought.
    home.refuse = "The offer changed. Look at it again before you say yes.";
    await buy.click();
    await ben.app.getByText(home.refuse).waitFor();
    assert.equal(await ben.app.getByText("Copy 1 of 3. Yours.").count(), 0);
    home.refuse = null;
    await buy.click();
    await ben.app.getByText("You have 70 test coins.").waitFor();
    await ben.app.getByRole("button", { name: "View", exact: true }).click();
    await ben.sheet.getByText(/Ada, since /).waitFor();
    await ben.sheet.getByText(/you, since /).waitFor();
    await shot(ben.page, "5-owners");
    await ada.app.getByText("You have 122 test coins.").waitFor({ timeout: 15000 });
    assert.equal(await ada.app.getByText("Yours", { exact: true }).count(), 0);

    const copy = { edition: EDITION, number: 1 };
    const [loan, gift, sale] = [{ kind: "loan", minutes: 1440 }, { kind: "gift" }, { kind: "sale", price: 30 }];
    assert.deepEqual(steps(), [
      { me: "ada", step: "buy", edition: EDITION, price: 5 },
      { me: "ada", step: "offer", copy, to: id("ben"), offer: loan },
      { me: "ben", step: "take", copy, seen: loan },
      { me: "ben", step: "return", copy },
      { me: "ada", step: "offer", copy, to: id("ben"), offer: gift },
      { me: "ada", step: "withdraw", copy },
      { me: "ada", step: "offer", copy, to: null, offer: sale },
      { me: "ben", step: "take", copy, seen: sale },
      { me: "ben", step: "take", copy, seen: sale },
    ]);
    // Away from the page, Home is no longer asked.
    await ada.page.close();
    await ben.sheet.getByRole("button", { name: "Close" }).last().click();
    if (viewport.width < 600) await ben.app.getByRole("button", { name: "Show sidebar" }).click();
    await ben.app.locator('[data-destination="discover"]').click();
    const asked = () => home.calls.filter((call) => call.path === COPIES).length;
    const before = asked();
    await ben.page.waitForTimeout(11000);
    assert.equal(asked(), before, `${size}: a page that is not shown asks on`);
    await ben.page.close();
    assert.deepEqual(errors, []);
  }
  console.log("marketplace-own-copies-smoke: OK (desktop and phone)");
} finally {
  await browser.close();
  server.close();
}
