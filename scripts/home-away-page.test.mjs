// "Your Home is not answering": the page that a device keeps, in a real browser
// with the real worker, the real Home page and a Home that falls silent.
import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { homeIsOpen, openBrowser, pageIsKept, startHome, until } from "./lib/home-silence-fixture.mjs";

let home;
let browser;
let phone;

before(async () => {
  home = await startHome();
  ({ browser, phone } = await openBrowser());
});
after(async () => {
  await browser?.close();
  await home?.stop();
});

// A device of its own for each test, with nothing kept from the one before.
async function device(options, address = home.away) {
  await home.silent("");
  Object.assign(home, { version: "3.1.0", signedIn: true, replace: {} });
  const context = await browser.newContext(options);
  const page = await context.newPage();
  await page.goto(address);
  return { context, page };
}
async function keepingDevice(options, address) {
  const opened = await device(options, address);
  await homeIsOpen(opened.page);
  await pageIsKept(opened.page);
  return opened;
}
const card = async (page) => {
  await page.locator(".home-away-card").waitFor({ timeout: 15_000 });
  const rows = await page.locator(".home-away-words").allInnerTexts();
  return {
    title: await page.locator(".home-away-title").innerText(),
    lead: await page.locator(".home-away-lead").innerText(),
    looking: await page.locator(".home-away-looking").innerText(),
    stays: await page.locator(".home-away-stays").innerText(),
    rows: rows.map((row) => row.split("\n")),
    fine: await page.locator(".home-away-mark").first().getAttribute("data-fine"),
  };
};
const fitsTheScreen = async (page) => {
  const box = await page.locator(".home-away-card").boundingBox();
  const { width, height } = page.viewportSize();
  assert.ok(box.x >= 0 && box.y >= 0 && box.x + box.width <= width && box.y + box.height <= height, JSON.stringify({ box, width, height }));
};

test("a phone opens a silent Home, reads which side is silent, and Home opens by itself", async () => {
  const { context, page } = await keepingDevice(phone);
  await home.silent("closed");
  await page.goto(home.away);
  const said = await card(page);
  assert.equal(said.title, "Your Home is not answering");
  assert.equal(said.lead.replace(/\s+/g, " "), "Most often the computer is asleep or switched off. Wake it, and this page opens by itself.");
  assert.deepEqual(said.rows[0], ["This phone", "Connected"]);
  assert.equal(said.fine, "true");
  assert.equal(said.rows[1][0], "Your computer at home");
  assert.match(said.rows[1][1], /^Last seen today at \d/);
  assert.equal(said.looking.trim(), "Looking for it every few seconds");
  assert.equal(said.stays.replace(/\s+/g, " "), "Your files stay where they are, on that computer.");
  assert.equal(page.url(), home.away, "the address stays Home's own");
  assert.equal(await page.title(), "Your Home is not answering · ElastOS");
  assert.equal(await page.getByRole("button").count(), 0, "nothing to press");
  // Its picture, its letters and its look come from the device, too.
  assert.deepEqual(await page.locator("img").evaluateAll((all) => all.map((img) => img.naturalWidth > 0)), [true, true]);
  assert.equal(await page.locator(".home-away-card").evaluate((node) => getComputedStyle(node).borderRadius), "20px");
  await fitsTheScreen(page);
  await home.silent("");
  await homeIsOpen(page);
  assert.equal(page.url(), home.away);
  await context.close();
});

test("a sleeping computer keeps nobody waiting before a white page", async () => {
  const { context, page } = await keepingDevice(phone);
  await home.silent("asleep");
  const asked = Date.now();
  await page.goto(home.away, { waitUntil: "commit" });
  assert.equal((await card(page)).title, "Your Home is not answering");
  assert.ok(Date.now() - asked < 12_000, `${Date.now() - asked} ms`);
  await home.silent("");
  await homeIsOpen(page);
  await context.close();
});

test("an answer from somebody in front of Home proves the way up to there", async () => {
  const { context, page } = await keepingDevice(phone);
  await home.silent("between");
  await page.goto(home.away);
  await until(async () => (await card(page)).rows[0][1] === "Works fine", "the first look found the one in front");
  assert.equal((await card(page)).title, "Your Home is not answering");
  await home.silent("");
  await homeIsOpen(page);
  await context.close();
});

test("a phone without a connection says that this side is silent", async () => {
  const { context, page } = await keepingDevice(phone);
  await home.silent("closed");
  await page.goto(home.away);
  await card(page);
  await context.setOffline(true);
  await until(async () => (await card(page)).title === "This phone is not connected", "the phone noticed");
  const said = await card(page);
  assert.deepEqual(said.rows[0], ["This phone", "Not connected"]);
  assert.equal(said.fine, "false");
  assert.equal(await page.locator(".home-away-mark").nth(1).isVisible(), false, "nobody could ask Home, so it is not to blame");
  assert.equal(said.looking.trim(), "Waiting for the connection");
  await fitsTheScreen(page);
  await home.silent("");
  await context.setOffline(false);
  await homeIsOpen(page);
  await context.close();
});

test("on Home's own computer the page does not speak of sleep", async () => {
  const { context, page } = await keepingDevice({ viewport: { width: 1280, height: 800 } }, home.here);
  await home.silent("closed");
  await page.goto(home.here);
  const said = await card(page);
  assert.equal(said.lead.replace(/\s+/g, " "), "Most often it was closed. Open it again, and this page opens by itself.");
  assert.deepEqual(said.rows.map((row) => row[0]), ["This computer", "Your Home"]);
  assert.equal(said.stays, "Your files stay where they are, on this computer.");
  await home.silent("");
  await homeIsOpen(page);
  await context.close();
});

test("a device keeps the parts of this page and the time, and nothing else", async () => {
  const { context, page } = await keepingDevice(phone);
  // Once more with the worker in front: what passes through it is not kept.
  await page.reload();
  await homeIsOpen(page);
  const kept = await page.evaluate(async () => {
    const all = [];
    for (const name of await caches.keys()) {
      for (const request of await (await caches.open(name)).keys()) all.push(new URL(request.url).pathname);
    }
    return { all: all.sort(), notes: Object.keys(localStorage).sort(), time: Number(localStorage.getItem("elastos.home.last-seen")) };
  });
  assert.deepEqual(kept.all, ["assets/fonts/Inter-latin-var.woff2", "away.html", "away.js", "elastos-home-icon.svg", "elastos-logo.svg",
    "elastos-ui.css", "home-language.js", "home-link-status.js", "style.css", "wallpaper.webp", "words.js"].map((name) => `/home/kept/${name}`));
  assert.ok(Math.abs(Date.now() - kept.time) < 60_000);
  // The first two are Home's older notes, of the view and of this browser.
  const older = ["elastos.home.active-shell-hint", "elastos.home.browser-context-id"];
  assert.deepEqual(kept.notes.filter((name) => !older.includes(name)), ["elastos.home.last-seen"]);
  await context.close();
});

test("the browser of somebody who did not sign in keeps nothing", async () => {
  await home.silent("");
  const context = await browser.newContext(phone);
  home.signedIn = false;
  const page = await context.newPage();
  await page.goto(home.away);
  await page.locator("#home-unlock").waitFor({ timeout: 15_000 });
  // The page of a signed-in person registers as soon as the browser is idle.
  await page.evaluate(() => new Promise((done) => requestIdleCallback(() => setTimeout(done, 500))));
  assert.deepEqual(await page.evaluate(async () => [(await navigator.serviceWorker.getRegistrations()).length,
    (await caches.keys()).length, localStorage.getItem("elastos.home.last-seen")]), [0, 0, null]);
  await context.close();
});

test("the worker never answers with older code of Home, and an update renews the page", async () => {
  const { context, page } = await keepingDevice({ viewport: { width: 1280, height: 800 } });
  await page.reload();
  await homeIsOpen(page);
  assert.equal(await page.evaluate(() => Boolean(navigator.serviceWorker.controller)), true, "this page has the worker in front");
  const mine = await (await fetch(new URL("home-link-status.js", home.here))).text();
  home.asked.length = 0;
  Object.assign(home, { version: "3.1.1", replace: {
    "/home/home-link-status.js": `${mine}\nwindow.__newCode = true;`,
    "/home/elastos-logo.svg": '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2 1"/>',
  } });
  await page.reload();
  await homeIsOpen(page);
  assert.equal(await page.evaluate(() => window.__newCode), true);
  for (const path of ["/home/", "/home/home-shell-host.js", "/home/shell-core.js", "/home/shell-auth.js", "/home/home-frame.js"]) {
    assert.ok(home.asked.includes(`GET ${path}`), `${path} came from Home`);
  }
  await until(() => page.evaluate(async () => {
    const logo = await (await caches.open("elastos-away-1")).match("/home/kept/elastos-logo.svg");
    return (await logo.text()).includes('viewBox="0 0 2 1"');
  }), "the kept page is the new Home's");
  await context.close();
});

test("a worker of an older build goes, and this one stays", async () => {
  const { context, page } = await device(phone);
  await homeIsOpen(page);
  home.replace["/home/old-worker.js"] = "self.addEventListener('fetch', () => {});";
  await page.evaluate(() => navigator.serviceWorker.register("/home/old-worker.js", { scope: "/home/old/" }));
  await page.reload();
  await homeIsOpen(page);
  await pageIsKept(page);
  await until(() => page.evaluate(async () => (await navigator.serviceWorker.getRegistrations())
    .map((one) => new URL((one.active ?? one.waiting ?? one.installing).scriptURL).pathname).join() === "/home/away-worker.js"),
  "only the worker of this page is left");
  await context.close();
});

const ownCard = (page) => page.locator(".home-host-shell > .home-away");

test("an open page keeps what is in it: the card comes, goes, and nothing was loaded again", async () => {
  const { context, page } = await keepingDevice(phone);
  await page.evaluate(() => { window.__sameHome = true; });
  await home.silent("asleep");
  await ownCard(page).waitFor({ state: "visible", timeout: 45_000 });
  const said = await card(page);
  assert.equal(said.title, "Your Home is not answering");
  assert.equal(said.stays, "What you have open is still here.");
  await fitsTheScreen(page);
  // Who wants to read on, may.
  await page.getByRole("button", { name: "Show what is open" }).click();
  await ownCard(page).waitFor({ state: "hidden" });
  const reconnecting = () => page.evaluate(() => document.querySelector("[data-home-link=reconnecting]") !== null);
  assert.equal(await reconnecting(), true, "the bar goes on saying it");
  await home.silent("");
  await until(async () => !(await reconnecting()), "the desktop heard that Home is back", 30_000);
  assert.equal(await page.evaluate(() => window.__sameHome), true);
  await context.close();
});

test("a Home that updates says so before it goes, and is back in the same page", async () => {
  const { context, page } = await keepingDevice(phone);
  await until(() => home.streams.size > 0, "the page listens");
  await page.evaluate(() => { window.__sameHome = true; });
  home.leaves("update");
  // The word is on its way before the line is cut, as when the Runtime stops.
  await page.evaluate(() => new Promise((done) => setTimeout(done, 200)));
  await home.silent("closed");
  const silentAt = Date.now();
  await ownCard(page).waitFor({ state: "visible", timeout: 15_000 });
  assert.ok(Date.now() - silentAt < 10_000, "it need not wait: the reason is known");
  const said = await card(page);
  assert.equal(said.title, "Home will be right back");
  assert.match(said.lead, /^It is putting in an update\./);
  assert.equal(said.rows[1][1], "Putting in the update");
  home.version = "3.1.1";
  await home.silent("");
  await ownCard(page).waitFor({ state: "hidden", timeout: 30_000 });
  await page.locator("#home-update-bar").waitFor({ state: "visible", timeout: 15_000 });
  assert.equal(await page.evaluate(() => window.__sameHome), true);
  await context.close();
});

test("Home that falls silent while its page fills opens again by itself", async () => {
  await home.silent("");
  const context = await browser.newContext(phone);
  const page = await context.newPage();
  // Only the first page comes through, as when Home stops a moment later.
  const silent = (route) => route.request().isNavigationRequest() ? route.continue() : route.abort();
  await page.route(/\/api\/|\/home\/$/, silent);
  Object.assign(home, { signedIn: true, version: "3.1.0", replace: {} });
  await page.goto(home.away);
  await ownCard(page).waitFor({ state: "visible", timeout: 15_000 });
  assert.equal((await card(page)).title, "Your Home is not answering");
  assert.equal(await page.getByRole("button", { name: "Show what is open" }).isVisible(), false, "nothing is open yet");
  await page.unroute(/\/api\/|\/home\/$/, silent);
  await homeIsOpen(page);
  await context.close();
});

test("a fault of the page itself is not called a silent Home", async () => {
  await home.silent("");
  Object.assign(home, { signedIn: true, version: "3.1.0", replace: {} });
  const context = await browser.newContext(phone);
  const page = await context.newPage();
  await page.addInitScript(() => {
    const real = window.fetch;
    window.fetch = (...all) => String(all[0]).includes("/sessions/refresh")
      ? Promise.reject(new TypeError("x is not a function")) : real(...all);
  });
  let opened = 0;
  page.on("domcontentloaded", () => { opened += 1; });
  await page.goto(home.away);
  await page.locator("#shell-host-recovery").waitFor({ state: "visible", timeout: 15_000 });
  assert.equal(await page.locator("#shell-host-recovery-title").textContent(), "Home didn't open");
  assert.equal(await ownCard(page).count(), 0);
  assert.equal(opened, 1, "and the page is not opened again and again");
  await context.close();
});
