// Two people use one computer. What Home copied for the first and the name it
// greeted them with do not wait there for the next one.
import assert from "node:assert/strict";
import test from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { firstRequest } from "./lib/first-request.mjs";
import { DESK, NEVER, PHONE, PHRASE, RESTARTED, fits, gate, openDoor, openSystem } from "./lib/home-door-fixture.mjs";
import { bringPageToFront, pressTopPageControl } from "./lib/home-top-page-press.mjs";
import { button, element, plain } from "./lib/app-screen-fixture.mjs";
import { pointerSeen } from "./lib/home-pages-fixture.mjs";
import { pressIcon } from "./lib/home-place.mjs";
import { makeAppearanceRecord, makeSystemSummary } from "./system-uiux-fixture.mjs";

const KEY = JSON.stringify({ schema: "elastos.wallet.recovery-key/v1", private_key_hex: "a-key-of-nobody" }, null, 2);
const STAYS = "Something copied in Home may still be on this device's clipboard. Copy something else to replace it.";
const MINE = "copied in another program";
const URI = `wc:${"a".repeat(64)}@2?relay-protocol=irn&symKey=${"b".repeat(64)}`;
const SAM = { person: "person:local:two", name: "Sam" };

// Wallet's window as far as it matters here: a button that copies the recovery key.
const wallet = plain("Wallet", [element("key", "button", button("Copy key", { copies: KEY }))]);

const ready = (desktop) => desktop.locator('body[data-home-status="ready"] #desktop').waitFor();
const picture = (page) => page.locator("#home-unlock-person:enabled");
const line = (page) => page.locator("#home-unlock-copied");
// What a person sees: all of the words are on the screen, and nothing lies over them.
async function says(page, where = line(page).getByText(STAYS, { exact: true })) {
  await where.waitFor();
  await where.evaluate((node) => Promise.all(document.getAnimations().map((one) => one.playState === "running" && one.effect.getTiming().iterations !== Infinity && one.finished.catch(() => {}))));
  await fits(page, where);
  assert.deepEqual(await where.evaluate((node) => {
    const { left, top, width, height } = node.getBoundingClientRect();
    return [[0.1, 0.2], [0.9, 0.2], [0.5, 0.5], [0.1, 0.8], [0.9, 0.8]].filter(([x, y]) => !node.contains(document.elementFromPoint(left + x * width, top + y * height)));
  }), [], "something lies over it");
}
const done = (page) => page.getByRole("button", { name: "I copied something else", exact: true });
const print = (page) => page.evaluate(() => localStorage.getItem("elastos.home.copied/v1"));
const clipboard = (page) => page.evaluate(() => window.readClipboard());
const looks = (page) => page.evaluate(() => Number(sessionStorage.getItem("test.looks")));
const settled = (page) => page.evaluate(() => fetch("/api/auth/passkey/status").then(() => fetch("/apps/home/home-copied.js")).then(() => {}));

async function open(t, browser, { allowed = true, options = DESK, ...state } = {}) {
  const view = await openDoor(t, browser, { ...RESTARTED, locked: false, session: "auth:1", signIns: 1, ownerElsewhere: true, screens: { wallet },
    layout: { taskbar: ["wallet"], desktop: {}, desktopLabels: {}, desktopHidden: [], desktopIconsVisible: true, firstWishDue: false }, ...state }, options);
  const { context, page, address } = view;
  // Every browser lets a page write after a press. Reading is what somebody has to allow.
  await context.grantPermissions(["clipboard-write", ...(allowed ? ["clipboard-read"] : [])], { origin: new URL(address).origin });
  // Home's own looks at the clipboard are counted. The test looks past them.
  await context.addInitScript(() => {
    if (window.top !== window || !navigator.clipboard) return;
    const read = navigator.clipboard.readText.bind(navigator.clipboard);
    window.readClipboard = read;
    navigator.clipboard.readText = () => {
      sessionStorage.setItem("test.looks", Number(sessionStorage.getItem("test.looks")) + 1);
      return read();
    };
  });
  await page.reload();
  await ready(view.desktop);
  return view;
}

// A press goes to what the browser has drawn.
async function press(page, place) {
  await place.waitFor();
  await pointerSeen(place, { timeout: 10_000 });
  await place.click();
}

async function copyKey({ page, desktop }) {
  const app = desktop.locator('section.window[data-target="wallet"] .window-frame');
  if (!await app.getByRole("button", { name: "Copy key" }).isVisible()) await pressIcon(desktop, "wallet");
  await press(page, app.getByRole("button", { name: "Copy key" }));
  await app.getByText("Copied.", { exact: true }).waitFor();
}

async function menu({ page, desktop }, entry) {
  await press(page, desktop.getByRole("button", { name: "ElastOS menu" }));
  await press(page, desktop.locator(`[data-id="${entry}"]`));
}
// Home asks first while an app is open.
async function agree({ page }, name) {
  const question = page.getByRole("dialog", { name: `${name}?` });
  await page.locator("#home-lock[open], #home-unlock:not([hidden])").first().waitFor();
  if (await question.isVisible()) await pressTopPageControl(question.getByRole("button", { name }));
}
async function lock(view) {
  await press(view.page, view.desktop.getByRole("button", { name: "ElastOS menu" }));
  await press(view.page, view.desktop.getByRole("menuitem", { name: "Lock Screen" }));
  await agree(view, "Lock Screen");
  await picture(view.page).waitFor();
}
async function signOut(view) {
  const again = view.page.waitForEvent("load");
  await menu(view, "home.leave");
  await agree(view, "Sign Out");
  await again;
  await picture(view.page).waitFor();
}
async function signIn({ home, page, desktop }, who = {}) {
  Object.assign(home, who);
  await press(page, picture(page));
  await ready(desktop);
  await page.locator("#home-unlock").waitFor({ state: "hidden" });
}
// The sign-in ends in another tab, and this page hears that at once.
async function endedElsewhere({ home, page }) {
  Object.assign(home, { session: "", locked: !home.ownerElsewhere });
  await page.evaluate(() => window.dispatchEvent(new StorageEvent("storage", { key: "elastos.home.sign-in-ends/v1", newValue: null })));
  await picture(page).waitFor();
}
const emptied = (page) => page.evaluate(() => { window.lastRead = null; }).then(() => page.waitForFunction(() => {
  window.readClipboard().then((text) => { window.lastRead = text; });
  return window.lastRead === "";
}));

test("what Home copied goes when that person goes", { timeout: 240_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());

  for (const [name, leave] of [
    ["Lock Screen", lock],
    ["Sign Out", signOut],
    ["a sign-in that ended elsewhere", endedElsewhere],
  ]) await t.test(name, async (t) => {
    const view = await open(t, browser), { page, errors } = view;
    await copyKey(view);
    assert.equal(await clipboard(page), KEY);
    await leave(view);
    await emptied(page);
    assert.equal(await line(page).filter({ visible: true }).count(), 0, "there is nothing left to say");
    assert.equal(await looks(page), 1);
    // The next lock has nothing to look for.
    await signIn(view);
    await page.evaluate((text) => navigator.clipboard.writeText(text), MINE);
    await lock(view);
    await settled(page);
    assert.deepEqual([await clipboard(page), await looks(page), errors], [MINE, 1, []]);
  });

  await t.test("a page that was loaded again still knows it", async (t) => {
    const view = await open(t, browser), { page, desktop } = view;
    await copyKey(view);
    assert.ok(!(await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]))).includes("a-key-of-nobody"),
      "the text itself is kept nowhere");
    await page.reload();
    await ready(desktop);
    await lock(view);
    await emptied(page);
  });

  await t.test("what the person in another tab copied stays while they are there, and goes when somebody signs in over them", async (t) => {
    const view = await open(t, browser), { page, home, errors } = view;
    await copyKey(view);
    // This tab still shows the first person, and the copy is of the one who has signed in since.
    Object.assign(home, SAM, { session: "auth:2" });
    const others = "Somebody else has signed in to Home in another tab. Their Home stays open.";
    await page.route("**/api/auth/sessions/sign-out", (route) => route.fulfill({ status: 412, body: others }));
    await lock(view);
    await page.locator("#home-unlock-face-status").filter({ hasText: others }).waitFor();
    await settled(page);
    assert.deepEqual([await clipboard(page), await looks(page), home.session], [KEY, 0, "auth:2"]);
    await signIn(view, { person: "person:local:three", name: "Kim" });
    await emptied(page);
    await page.waitForFunction(() => !localStorage.getItem("elastos.home.copied/v1"));
    assert.deepEqual([await looks(page), errors], [1, []]);
  });

  await t.test("what somebody copied in another program stays", async (t) => {
    const view = await open(t, browser), { page } = view;
    await copyKey(view);
    await page.evaluate((text) => navigator.clipboard.writeText(text), MINE);
    await lock(view);
    await page.waitForFunction(() => sessionStorage.getItem("test.looks") === "1");
    await settled(page);
    assert.equal(await clipboard(page), MINE);
    assert.equal(await line(page).filter({ visible: true }).count(), 0);
  });

  await t.test("who copied nothing in Home is not looked at", async (t) => {
    const view = await open(t, browser), { page } = view;
    await page.evaluate((text) => navigator.clipboard.writeText(text), MINE);
    await lock(view);
    await settled(page);
    await signIn(view);
    await signOut(view);
    await settled(page);
    assert.deepEqual([await clipboard(page), await looks(page)], [MINE, 0]);
  });

  for (const [size, options] of [["computer", DESK], ["phone", PHONE]]) {
    await t.test(`${size}: where the browser does not let Home look, the picture says so and Home asks nothing`, async (t) => {
      const view = await open(t, browser, { allowed: false, options, ownerElsewhere: false });
      const { page, desktop, context, address } = view;
      if (size === "computer") {
        await copyKey(view);
        await lock(view);
      } else {
        // The desktop of a phone opens windows in another way. Home copies the same.
        await page.evaluate(async (text) => (await import("/apps/home/home-clipboard-host.js?v=home-31-1")).copyShownText(text), KEY);
        await endedElsewhere(view);
      }
      await says(page);
      assert.doesNotMatch(STAYS, NEVER);
      const field = page.getByRole("textbox", { name: "Home passphrase", exact: true });
      await field.waitFor();
      // The longest time of the day, whenever this runs.
      const clock = page.locator("#home-unlock-time");
      await clock.evaluate((node) => { node.textContent = "10:58 AM"; });
      assert.equal(await clock.evaluate((node) => { const all = document.createRange(); all.selectNodeContents(node); return new Set([...all.getClientRects()].map((it) => Math.round(it.top))).size; }), 1, "the clock breaks");
      for (const part of [clock, line(page), field, page.locator("#home-unlock-greeting"), page.getByRole("button", { name: "Not me" }), done(page)]) await fits(page, part);
      if (process.env.SMOKE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/copied-${size}.png`, animations: "disabled" });
      assert.equal(await looks(page), 0);
      // The words go with this lock and come back with the next one, because the key is still there.
      const unlock = async () => {
        await field.fill(PHRASE);
        await field.press("Enter");
        await page.locator("#home-unlock").waitFor({ state: "hidden" });
        await ready(desktop);
        assert.equal(await line(page).filter({ visible: true }).count(), 0);
      };
      await unlock();
      await endedElsewhere(view);
      await says(page);
      // Who presses it does not read them again, here or at the next lock.
      await press(page, done(page));
      assert.equal(await line(page).filter({ visible: true }).count(), 0);
      assert.equal(await done(page).count(), 0);
      await unlock();
      await endedElsewhere(view);
      await settled(page);
      assert.equal(await line(page).filter({ visible: true }).count(), 0);
      await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: new URL(address).origin });
      assert.equal(await clipboard(page), KEY, "the words were true");
    });
  }

  await t.test("Home looks again when somebody comes back, and every tab hears that it is done", async (t) => {
    const view = await open(t, browser, { allowed: false }), { page, context, address } = view;
    await copyKey(view);
    await lock(view);
    await signIn(view);
    await lock(view);
    const tab = await context.newPage();
    await tab.goto(address);
    for (const one of [tab, page]) await says(one);
    await page.bringToFront();
    await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: new URL(address).origin });
    assert.equal(await clipboard(page), KEY);
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await emptied(page);
    for (const one of [page, tab]) await line(one).waitFor({ state: "hidden" });
    assert.equal(await print(page), null);
  });

  await t.test("a page behind another one says so, and takes it back when somebody comes to it", async (t) => {
    const view = await open(t, browser), { page } = view;
    await copyKey(view);
    // For the driver every page is in front, so the test says that this one is not.
    await page.evaluate(() => {
      window.behind = true;
      const inFront = document.hasFocus.bind(document), read = navigator.clipboard.readText;
      document.hasFocus = () => !window.behind && inFront();
      navigator.clipboard.readText = () => window.behind ? Promise.reject(new DOMException("not focused", "NotAllowedError")) : read();
    });
    await endedElsewhere(view);
    await says(page);
    assert.equal(await clipboard(page), KEY);
    await page.evaluate(() => { window.behind = false; window.dispatchEvent(new Event("focus")); });
    await emptied(page);
    await line(page).waitFor({ state: "hidden" });
  });
});

test("what Home copied goes also when the page is left, and from a tab that stood at the sign-in picture", { timeout: 240_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());

  await t.test("Sign Out takes it back before the page loads again", async (t) => {
    const view = await open(t, browser), { page, context, address, home } = view;
    // A page that is not Home sees the same clipboard and the same notes.
    const beside = await context.newPage();
    await beside.goto(new URL("elastos-theme.js", address).href);
    await bringPageToFront(page);
    await copyKey(view);
    assert.deepEqual([await clipboard(beside), Boolean(await print(beside))], [KEY, true]);
    const next = gate(home, "GET /apps/home/");
    await menu(view, "home.leave");
    await agree(view, "Sign Out");
    await next.reached;
    assert.deepEqual([await clipboard(beside), await print(beside)], ["", null]);
    const loaded = page.waitForEvent("load");
    next.open();
    await loaded;
  });

  // Another tab stands at the sign-in picture all the time, and nobody looks at it.
  const withTab = async (t, options, { before } = {}) => {
    const view = await open(t, browser, options), { page, context, address } = view;
    if (before) await page.evaluate(async (text) => (await import("/apps/home/home-clipboard-host.js?v=home-31-1")).copyShownText(text), "an older copy");
    await lock(view);
    const tab = await context.newPage();
    tab.setDefaultTimeout(10_000);
    await tab.addInitScript(() => { if (window.top === window) Object.defineProperty(document, "hidden", { get: () => !window.inView }); });
    await tab.goto(address);
    await picture(tab).waitFor();
    if (before) await says(tab);
    await settled(tab);
    return { ...view, tab };
  };
  const comesTo = async (tab) => {
    await tab.bringToFront();
    await tab.evaluate(() => { window.inView = true; document.dispatchEvent(new Event("visibilitychange")); });
  };

  for (const before of [false, true]) for (const [entry, leave] of [["Lock Screen", lock], ["Sign Out", signOut]]) {
    await t.test(`a tab that stood at the sign-in picture ${before ? "with an older copy " : ""}says so after ${entry}`, async (t) => {
      const view = await withTab(t, { allowed: false }, { before }), { page, tab } = view;
      await bringPageToFront(page);
      await signIn(view);
      await copyKey(view);
      await settled(tab);
      assert.equal(await line(tab).filter({ visible: true }).count(), 0, "it is still that person's own copy");
      await leave(view);
      await says(tab);
    });
  }

  await t.test("a tab with an open form says so, too", async (t) => {
    const view = await withTab(t, { allowed: false, guests: true }), { page, tab } = view;
    await press(tab, tab.getByRole("button", { name: "Create account", exact: true }));
    await tab.locator("#home-unlock-name").fill("Sam");
    await bringPageToFront(page);
    await signIn(view);
    await copyKey(view);
    await lock(view);
    await says(tab);
    assert.equal(await tab.locator("#home-unlock-name").inputValue(), "Sam");
  });

  // While a form is open, another tab copies and its sign-in ends.
  const endsBehind = async (page) => {
    await page.evaluate(async (text) => (await import("/apps/home/home-clipboard-host.js?v=home-31-1")).copyShownText(text), KEY);
    await asks(page);
  };
  const comesBack = async (page) => {
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await settled(page);
  };
  const asks = async (page) => {
    const answered = page.waitForResponse("**/api/apps/home/summary*");
    await comesBack(page);
    await (await answered).finished();
    await settled(page);
  };
  // A wallet on a phone can sign in here. Only the wallet's own answers are invented.
  const PHONE_WALLET = { status: { wallet_signin_connectors: ["wallet-walletconnect"], walletconnect_signin_available: true } };
  const phoneAnswers = async (page) => {
    await page.route(/\/api\/auth\/(wallet\/signin|wallet-methods)\/begin$/, (route) => route.fulfill({ json: { ceremony_id: "phone", expires_at: Date.now() / 1000 + 180, attempt_token: "phone", instance_id: "phone" } }));
    await page.route("**/api/auth/wallet/signin/phone", (route) => route.fulfill({ json: { stage: "code", news: 0, uri: URI, qr: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==" } }));
  };
  const pairs = async (page) => {
    await phoneAnswers(page);
    await press(page, picture(page));
    await press(page, page.getByRole("button", { name: "WalletConnect" }));
    await page.getByRole("button", { name: "Copy link", exact: true }).waitFor();
  };
  const copiesLink = async (page) => {
    await press(page, page.getByRole("button", { name: "Copy link", exact: true }));
    await page.getByRole("button", { name: "Copied", exact: true }).waitFor();
  };

  for (const [size, options] of [["computer", DESK], ["phone", PHONE]]) for (const [form, state, opens, field] of [
    ["Create account", { guests: true }, (page) => press(page, page.getByRole("button", { name: "Create account", exact: true })), "#home-unlock-name"],
    ["Recover", {}, (page) => press(page, page.locator("#home-recover-owner")), "#home-owner-recovery-code"],
    ["the choice of a sign-in", PHONE_WALLET, (page) => press(page, picture(page))],
    ["the link for a phone wallet", PHONE_WALLET, pairs],
    ["the first page of a new Home", {}, async (page, home) => { Object.assign(home, { registered: false, name: "", kek: "none" }); await page.reload(); }, "#home-unlock-name"],
  ]) await t.test(`${size}: a person sees it with ${form} open`, async (t) => {
    const view = await open(t, browser, { allowed: false, options, ...state }), { page, home } = view;
    await endedElsewhere(view);
    await opens(page, home);
    const typed = field && page.locator(field);
    if (typed) {
      await typed.fill("Sam");
      await typed.focus();
    }
    await endsBehind(page);
    await says(page);
    await says(page, done(page));
    if (process.env.SMOKE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/form-${size}-${form.replaceAll(" ", "-")}.png`, animations: "disabled" });
    if (typed) assert.deepEqual([await typed.inputValue(), await typed.evaluate((node) => node === document.activeElement)], ["Sam", true]);
    await press(page, done(page));
    assert.equal(await line(page).filter({ visible: true }).count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement === document.body), false, "the keyboard stands on something");
    if (typed) assert.equal(await typed.inputValue(), "Sam");
  });

  await t.test("the words go with the form and stand at the picture again", async (t) => {
    const view = await open(t, browser, { allowed: false, ...PHONE_WALLET }), { page } = view;
    await endedElsewhere(view);
    await press(page, picture(page));
    await endsBehind(page);
    await says(page);
    // Home's next answer would say it anew. The words do not wait for it.
    await page.route("**/api/apps/home/summary*", () => {});
    await press(page, page.getByRole("button", { name: "Cancel", exact: true }));
    await page.locator(".signin-dialog").waitFor({ state: "detached" });
    await says(page);
  });

  await t.test("the link for a phone wallet stays, because nobody who left has copied it", async (t) => {
    const view = await open(t, browser, PHONE_WALLET), { page } = view;
    await endedElsewhere(view);
    await pairs(page);
    await copiesLink(page);
    // Nobody else's copy is here and a form is open, so there is nothing to ask Home.
    for (const _ of [1, 2]) await comesBack(page);
    assert.deepEqual([await clipboard(page), await print(page), await looks(page)], [URI, null, 0]);
    // Also at the next sign-in picture.
    await page.reload();
    await picture(page).waitFor();
    await settled(page);
    assert.deepEqual([await clipboard(page), await looks(page)], [URI, 0]);
  });

  await t.test("the link that a signed-in person copies to add a wallet goes with them", async (t) => {
    const view = await open(t, browser), { page } = view;
    await phoneAnswers(page);
    await page.evaluate(async () => {
      const address = performance.getEntriesByType("resource").find(({ name }) => name.includes("/shell-auth.js")).name;
      void (await import(address)).manageWalletSignin({ action: "add", loadConnected: async () => [] });
    });
    await pressTopPageControl(page.locator(".signin-dialog").getByRole("button", { name: /WalletConnect/ }));
    await copiesLink(page);
    assert.equal(await clipboard(page), URI);
    await page.waitForFunction(() => localStorage.getItem("elastos.home.copied/v1"));
    await endedElsewhere(view);
    await emptied(page);
  });

  await t.test("the link of the sign-in picture replaces what somebody else copied, and the words about it go", async (t) => {
    const view = await open(t, browser, { allowed: false, ...PHONE_WALLET }), { page, context, address } = view;
    await copyKey(view);
    await endedElsewhere(view);
    await says(page);
    await pairs(page);
    await says(page);
    await copiesLink(page);
    assert.equal(await line(page).filter({ visible: true }).count(), 0);
    await comesBack(page);
    assert.deepEqual([await line(page).filter({ visible: true }).count(), await print(page)], [0, null]);
    await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: new URL(address).origin });
    assert.equal(await clipboard(page), URI);
  });

  await t.test("a tab takes it back when the sign-in ran out and the other tab is closed", async (t) => {
    const view = await withTab(t), { page, tab, home } = view;
    await bringPageToFront(page);
    await signIn(view);
    await copyKey(view);
    await page.close();
    home.session = "";
    await comesTo(tab);
    await emptied(tab);
    await tab.waitForFunction(() => !localStorage.getItem("elastos.home.copied/v1"));
  });

  await t.test("a late answer from before does not take what somebody copied since", async (t) => {
    const view = await withTab(t), { page, tab } = view;
    const older = await late(tab, "/api/apps/home/summary");
    await comesTo(tab);
    await older.reached;
    await bringPageToFront(page);
    await signIn(view);
    await copyKey(view);
    await tab.bringToFront();
    const answered = tab.waitForResponse("**/api/apps/home/summary*");
    older.open();
    await (await answered).finished();
    await settled(tab);
    assert.deepEqual([await clipboard(tab), await looks(tab)], [KEY, 0]);
  });
});

test("the sign-in picture greets the owner and keeps nobody else's name", { timeout: 240_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const greeting = async (page) => (await page.locator("#home-unlock-greeting").filter({ visible: true }).allInnerTexts()).map((words) => words.replace(/^Good \w+, /, ""));
  const kept = (page, name) => page.evaluate((name) => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]).includes(name), name);
  // What the next person finds: the picture itself, and the same after they load the page again or open another tab.
  const finds = async ({ page, context, address }, names) => {
    assert.deepEqual(await greeting(page), names);
    await page.reload();
    await picture(page).waitFor();
    assert.deepEqual(await greeting(page), names);
    const tab = await context.newPage();
    await tab.goto(address);
    await picture(tab).waitFor();
    assert.deepEqual(await greeting(tab), names);
    assert.equal(await tab.title(), "Home · ElastOS");
    await tab.close();
  };

  for (const [entry, leave] of [["Lock Screen", lock], ["Sign Out", signOut]]) {
    await t.test(`a guest's name goes with them after ${entry}`, async (t) => {
      const view = await open(t, browser, { ...SAM, role: "guest" }), { page } = view;
      await leave(view);
      assert.ok(!(await page.locator("#home-unlock").innerText()).includes("Sam"));
      assert.equal(await page.locator("#home-unlock-monogram").innerText(), "e");
      assert.equal(await page.locator("#home-unlock-person").getAttribute("aria-label"), "Sign in");
      // Notices, search, recent files and windows stand in the desktop's own page, and that is gone.
      assert.equal(await page.locator("#home-desktop > *").count(), 0);
      await finds(view, []);
      assert.equal(await kept(page, "Sam"), false);
    });

    for (const role of ["guest", "admin"]) await t.test(`the owner of this Home is greeted, also after a second ${role} used it and chose ${entry}`, async (t) => {
      const view = await open(t, browser), { page } = view;
      await leave(view);
      await finds(view, ["Maya"]);
      await signIn(view, { ...SAM, role });
      await leave(view);
      await finds(view, ["Maya"]);
      assert.equal(await kept(page, "Sam"), false);
      // The owner's own new name is taken.
      await signIn(view, { person: "person:local:one", role: "admin", name: "Maya Lind" });
      await leave(view);
      await finds(view, ["Maya Lind"]);
    });
  }

  await t.test("a guest's name that an earlier version kept is not shown, and goes", async (t) => {
    const view = await open(t, browser, { ...SAM, role: "guest" }), { page } = view;
    await lock(view);
    await page.evaluate(() => { localStorage.setItem("elastos.home.person/v1", "Sam"); localStorage.removeItem("elastos.home.person-of/v1"); });
    await finds(view, []);
    await signIn(view);
    assert.equal(await kept(page, "Sam"), false);
  });

  for (const [name, status, title] of [
    ["has no owner yet", { registered: false }, "Welcome to your Home"],
    ["waits for its first owner to finish", { registered: true, status: { setup_completed: false, owner_setup_pending: true } }, "Resume setup"],
  ]) await t.test(`a Home that ${name} forgets the owner before, and greets the next one`, async (t) => {
    const view = await open(t, browser), { page, home } = view;
    await lock(view);
    // A look that failed says nothing about an owner.
    home.refuse["GET /api/auth/passkey/status"] = [500, ""];
    await page.reload();
    await page.locator("#home-unlock-face-status").filter({ hasText: /./ }).waitFor();
    await finds(view, ["Maya"]);
    Object.assign(home, { kek: "none", name: "", ...status });
    await page.reload();
    await page.locator("#home-unlock-title").getByText(title, { exact: true }).waitFor();
    assert.equal(await kept(page, "Maya"), false);
    Object.assign(home, { ...RESTARTED, locked: false, status: {} });
    await page.reload();
    await finds(view, []);
    await signIn(view, { ...SAM, role: "admin" });
    await lock(view);
    await finds(view, ["Sam"]);
  });

  await t.test("the name that a new guest typed does not stand in the form for the next one", async (t) => {
    const view = await open(t, browser, { guests: true }), { page } = view, name = page.locator("#home-unlock-name");
    const createAccount = page.getByRole("button", { name: "Create account", exact: true });
    await lock(view);
    await press(page, createAccount);
    await name.fill("Sam");
    Object.assign(view.home, { ...SAM, role: "guest" });
    await name.press("Enter");
    await ready(view.desktop);
    await page.locator("#home-unlock").waitFor({ state: "hidden" });
    await lock(view);
    await press(page, createAccount);
    assert.equal(await name.inputValue(), "");
  });
});

// The switcher of a phone and the list of tabs show what a page showed last.
test("what stands under Recovery in System goes with the window", { timeout: 120_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const view = await open(t, browser), system = await openSystem(view);
  // The parts of the page itself: the test holds them after the window is gone.
  const [password, again, asks, key, renewal] = await Promise.all(["#recovery-password", "#recovery-password-repeat", "#recovery-pending", "#ai-provider-key", "#identity-key-next"]
    .map((at) => system.locator(at).elementHandle()));
  await password.fill("a password of nobody");
  await again.fill("a password of nobody");
  const kit = { schema: "elastos.full-recovery-bundle/v1", principal_id: "person:local:other", localhost_root: "localhost://Users/other/" };
  await system.locator("#recovery-import").setInputFiles({ name: "kit.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(kit)) });
  await system.locator("#recovery-pending").waitFor();
  await key.evaluate((node) => { node.value = "a key of nobody"; });
  await renewal.evaluate((node) => {
    const files = new DataTransfer();
    files.items.add(new File(["{}"], "renewal.json"));
    node.files = files.files;
  });
  await endedElsewhere(view);
  assert.deepEqual([await password.evaluate((node) => node.value), await again.evaluate((node) => node.value), await asks.evaluate((node) => node.hidden),
    await key.evaluate((node) => node.value), await renewal.evaluate((node) => node.files.length)], ["", "", true, "", 0]);
  assert.deepEqual(view.errors, []);
});

test("a page that nobody looks at closes the windows when another tab ends the sign-in", { timeout: 120_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  for (const [entry, leave] of [["Lock Screen", lock], ["Sign Out", signOut]]) await t.test(entry, async (t) => {
    const view = await open(t, browser), { context, address } = view;
    await context.clock.install();
    const behind = await context.newPage();
    // For the driver every page is in view. A page behind another one does not look at Home by itself.
    await behind.addInitScript(() => { if (window.top === window) Object.defineProperty(document, "hidden", { get: () => window.isBehind === true }); });
    await behind.goto(address);
    await ready(behind);
    await behind.waitForLoadState("networkidle");
    await behind.evaluate(() => { window.isBehind = true; document.dispatchEvent(new Event("visibilitychange")); });
    // After a minute it asks Home for no news either.
    await context.clock.fastForward(61_000);
    await behind.evaluate(() => fetch("/api/auth/passkey/status"));
    await view.page.bringToFront();
    await leave(view);
    await picture(behind).waitFor();
    assert.equal(await behind.locator("#home-desktop").isVisible(), false);
    assert.equal(await behind.title(), "Home · ElastOS");
  });
});

// Home's answer from before the sign-in ended arrives after it.
async function late(page, path) {
  let open, arrived;
  const opened = new Promise((done) => { open = done; }), reached = new Promise((done) => { arrived = done; });
  await firstRequest(page, `**${path}*`, async (route) => {
    const response = await route.fetch();
    arrived();
    await opened;
    await route.fulfill({ response }).catch(() => {}); // The page may have left the question.
  });
  return { reached, open };
}

test("a page that nobody looks at asks Home anew when another tab ends the sign-in", { timeout: 240_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const start = async (t) => {
    const view = await open(t, browser), behind = await view.context.newPage();
    behind.setDefaultTimeout(10_000);
    await behind.addInitScript(() => { if (window.top === window) Object.defineProperty(document, "hidden", { get: () => true }); });
    return { ...view, behind, opened: async () => {
      await behind.goto(view.address);
      await ready(behind);
      await behind.waitForLoadState("networkidle");
    } };
  };
  const closes = async ({ behind }) => {
    await picture(behind).waitFor();
    assert.equal(await behind.locator("#home-desktop").isVisible(), false);
  };
  const look = (page) => page.evaluate(() => window.dispatchEvent(new Event("home:session-check")));
  const leaves = async (view) => { await view.page.bringToFront(); await lock(view); };

  await t.test("right after it asked", async (t) => {
    const view = await start(t), { behind } = view;
    await view.opened();
    // No time passes for this page after its last question.
    await behind.evaluate(() => { const now = Date.now() + 2000; Date.now = () => now; });
    await Promise.all([behind.waitForResponse("**/api/auth/passkeys"), look(behind)]);
    await leaves(view);
    await closes(view);
  });

  await t.test("while an older question is under way", async (t) => {
    const view = await start(t), { behind } = view;
    await view.opened();
    const older = await late(behind, "/api/auth/passkeys");
    await behind.evaluate(() => { const now = Date.now() + 2000; Date.now = () => now; });
    await look(behind);
    await older.reached;
    await leaves(view);
    await closes(view);
    older.open();
    await settled(behind);
    await closes(view);
  });

  await t.test("after a summary that already named nobody", async (t) => {
    const view = await start(t), { behind } = view;
    await view.opened();
    await firstRequest(behind, "**/api/apps/home/summary*", async (route) => {
      const response = await route.fetch();
      await route.fulfill({ response, json: { ...await response.json(), authority: { signed_in: false } } });
    });
    await behind.evaluate(() => window.dispatchEvent(new Event("online")));
    await behind.locator('body[data-home-authority="unsigned"]').waitFor();
    await leaves(view);
    await closes(view);
  });

  await t.test("again when Home did not answer", async (t) => {
    const view = await start(t), { behind } = view;
    await view.context.clock.install();
    await view.opened();
    await firstRequest(behind, "**/api/auth/passkeys", (route) => route.abort());
    // After a minute it asks Home for no news either.
    await behind.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await view.context.clock.fastForward(61_000);
    await settled(behind);
    const failed = behind.waitForEvent("requestfailed", (request) => request.url().endsWith("/api/auth/passkeys"));
    await leaves(view);
    await failed;
    await view.context.clock.fastForward(11_000);
    await closes(view);
  });

  for (const [name, path] of [
    ["before its code is there", "/apps/home/home-shell-host.js"],
    ["before its sign-in is renewed, and its next question gets no answer", "/api/auth/sessions/refresh"],
    ["before it knows who is signed in", "/api/apps/home/summary"],
    ["before its desktop is there", "/api/apps/home/launch"],
  ]) await t.test(`while it opens, ${name}`, async (t) => {
    const view = await start(t), { behind } = view;
    const answer = await late(behind, path);
    const unanswered = path === "/api/auth/sessions/refresh";
    if (unanswered) {
      await view.context.clock.install();
      await firstRequest(behind, "**/api/auth/passkeys", (route) => route.abort());
    }
    const failed = unanswered && behind.waitForEvent("requestfailed", (request) => request.url().endsWith("/api/auth/passkeys"));
    // Home takes long to start what apps need, so this page does not look at Home a second time.
    await behind.route("**/api/apps/home/runtime/ensure", () => {});
    // What it asks first is answered while Maya is still signed in.
    const known = Promise.all(["/api/auth/sessions/refresh", "/api/apps/home/summary"].filter((first) => first !== path)
      .map((first) => behind.waitForResponse(`**${first}`)));
    const goes = behind.goto(view.address);
    await answer.reached;
    await known;
    if (path.startsWith("/api/")) await behind.waitForFunction(() => window.homeFirstAnswers?.size === 0);
    await leaves(view);
    await behind.waitForFunction(() => !localStorage.getItem("elastos.home.sign-in-ends/v1"));
    answer.open();
    await goes;
    if (unanswered) {
      await failed;
      await view.context.clock.fastForward(11_000);
    }
    await closes(view);
  });
});

// System's real page in the real Home: what it tells Home, and what Home does then.
test("the windows close at once when somebody removes the passkey they signed in with", { timeout: 120_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const MINE = "proof:passkey:one";
  const start = async (t) => {
    const key = { principal_id: "person:local:one", proof_binding_id: MINE, display_name: "Maya", role: "admin", current: true };
    const view = await open(t, browser, {
      layout: { taskbar: ["wallet", "system"], desktop: {}, desktopLabels: {}, desktopHidden: [], desktopIconsVisible: true, firstWishDue: false },
      answers: {
        "GET /api/apps/system/summary": () => makeSystemSummary(makeAppearanceRecord(), { proofBindingId: MINE }),
        "GET /api/auth/passkeys": (_body, home) => home.session
          ? { passkeys: [key, { ...key, proof_binding_id: "proof:passkey:two", current: false }] } : [401, ""],
        // The Runtime ends every sign-in of this passkey before it answers. Its channel for news
        // stays open and quiet, so nothing else tells Home either.
        [`POST /api/auth/passkeys/${encodeURIComponent(MINE)}/revoke`]: (_body, home) => {
          home.session = "";
          home.hold["GET /api/apps/home/events"] = new Promise(() => {});
          return { status: "revoked" };
        },
      },
    });
    const { page, desktop } = view;
    await pressIcon(desktop, "wallet");
    await desktop.getByRole("button", { name: "Copy key" }).waitFor();
    const system = await openSystem(view, "account");
    await press(page, system.locator(`[data-passkey-revoke="${MINE}"]`));
    const remove = system.getByRole("dialog", { name: "Remove passkey?", exact: true }).getByRole("button", { name: "Remove passkey", exact: true });
    await remove.waitFor();
    // Home's last look was long ago, and from the next one on no time passes. Its own looks, one
    // every ten seconds, all lie within the second after that one: only what System says closes the windows.
    await page.evaluate(() => { const now = Date.now() + 2000; Date.now = () => now; });
    return { ...view, remove };
  };
  const look = (page) => page.evaluate(() => window.dispatchEvent(new Event("home:session-check")));
  const closes = async ({ page, home, errors }) => {
    await picture(page).waitFor();
    assert.equal(home.session, "");
    assert.equal(await page.locator("#home-desktop").isVisible(), false);
    assert.deepEqual(errors, []);
  };

  await t.test("right after Home looked", async (t) => {
    const view = await start(t), { page } = view;
    await Promise.all([page.waitForResponse("**/api/auth/passkeys"), look(page)]);
    await settled(page);
    await press(page, view.remove);
    await closes(view);
  });

  await t.test("while an older look is under way", async (t) => {
    const view = await start(t), { page } = view;
    const older = await late(page, "/api/auth/passkeys");
    await look(page);
    await older.reached;
    await press(page, view.remove);
    await closes(view);
    older.open();
    await settled(page);
    await closes(view);
  });
});
