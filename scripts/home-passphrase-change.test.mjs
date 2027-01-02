import assert from "node:assert/strict";
import test from "node:test";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { DESK, NEVER, PHONE, PHRASE, RESTARTED, fits, gate, openDoor, openSystem, words } from "./lib/home-door-fixture.mjs";
import { jsonResponse, makeAppearanceRecord, makeSystemSummary, startSystemFixtureServer } from "./system-uiux-fixture.mjs";

// System > Security has the button, and Home's own page asks for the passphrases.
const OPEN = { ...RESTARTED, locked: false, session: "auth:1", signIns: 1,
  layout: { desktopIconsVisible: true, firstWishAnswered: true } };
const NEW = "eight copper kettles";
const CHANGE = "POST /api/auth/home/change-passphrase";
const browserFor = async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  return browser;
};
const changes = (home) => home.asked.filter(([what]) => what === "change").map(([, body]) => body);
const fingers = (home) => home.asked.filter(([what]) => what === "finger");

const press = (system) => system.locator("#passphrase-change").click();
async function openSheet(t, browser, state = {}, options = DESK) {
  const view = await openDoor(t, browser, { ...OPEN, ...state }, options);
  const system = await openSystem(view);
  await press(system);
  const sheet = view.page.locator("#home-passphrase");
  await sheet.waitFor();
  const field = (name) => sheet.getByRole("textbox", { name, exact: true });
  return { ...view, system, sheet, now: field("Passphrase you have now"), next: field("New passphrase"), again: field("New passphrase again"),
    said: sheet.locator("#pass-said"), go: sheet.getByRole("button", { name: "Change the passphrase", exact: true }),
    close: sheet.locator("#pass-close"), eye: sheet.getByRole("button", { name: "Show the passphrases" }) };
}
const type = async ({ now, next, again }, old = PHRASE, one = NEW, two = one) => {
  await now.fill(old);
  await next.fill(one);
  await again.fill(two);
};
const says = async ({ page, said }, text) => page.waitForFunction(([node, text]) => node.textContent.includes(text), [await said.elementHandle(), text]);

test("another passphrase for a Home", { timeout: 180_000 }, async (t) => {
  const browser = await browserFor(t);

  for (const [size, options] of [["computer", DESK], ["phone", PHONE], ["small phone", { ...PHONE, viewport: { width: 320, height: 568 } }]]) {
    await t.test(`${size}: with the keyboard, from the first field to Done`, async (t) => {
      const view = await openSheet(t, browser, {}, options);
      const { home, page, sheet, now, next, again, go, close, system, errors } = view;
      await now.and(page.locator(":focus")).waitFor();
      assert.doesNotMatch(await words(page), NEVER);
      await page.keyboard.type(PHRASE);
      await page.keyboard.press("Tab");
      await page.keyboard.press("Tab");
      await next.and(page.locator(":focus")).waitFor();
      await page.keyboard.type("eight cop");
      await sheet.getByText("3 more letters", { exact: true }).waitFor();
      await page.keyboard.type("per kettles");
      await sheet.getByText("Long enough", { exact: true }).waitFor();
      await page.keyboard.press("Tab");
      await again.and(page.locator(":focus")).waitFor();
      await page.keyboard.type(NEW);
      for (const part of [now, next, again, go, close]) {
        await part.scrollIntoViewIfNeeded();
        assert.ok((await fits(page, part)).height >= 44);
      }
      assert.equal(await sheet.evaluate((node) => node.scrollWidth <= node.clientWidth), true);
      await page.keyboard.press("Enter");
      const title = sheet.getByRole("heading", { name: "Your new passphrase is set", exact: true });
      await title.and(page.locator(":focus")).waitFor();
      assert.deepEqual(changes(home), [{ passphrase: PHRASE, new_passphrase: NEW, step_up_token: "one-time" }]);
      assert.deepEqual(fingers(home), [["finger", "home.passphrase.change", {}]]);
      const text = await sheet.innerText();
      for (const told of ["the old one does not", "Recovery Kit that you saved before still works", "You do not need a new one", "Everybody stays signed in",
        "Tell the other owners", "Copies of Home’s folder from before still open with the old passphrase"]) assert.ok(text.includes(told), told);
      assert.doesNotMatch(text, NEVER);
      assert.equal(await go.isVisible(), false);
      await page.keyboard.press("Tab");
      await sheet.getByRole("button", { name: "Done", exact: true }).and(page.locator(":focus")).waitFor();
      await page.keyboard.press("Enter");
      await sheet.waitFor({ state: "detached" });
      // System takes the keyboard back.
      await system.locator("#passphrase-change:focus").waitFor();
      assert.equal(await page.evaluate((kept) => kept.some((text) => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]).includes(text)), [PHRASE, NEW]), false);
      assert.deepEqual(errors, []);
    });
  }

  await t.test("what Home needs no try for is said before it is asked", async (t) => {
    const view = await openSheet(t, browser);
    await type(view, PHRASE, "too short");
    await view.go.click();
    await says(view, "12 to 128 letters");
    await type(view, PHRASE, NEW, `${NEW}!`);
    await view.go.click();
    await says(view, "The two new passphrases differ");
    await type(view, PHRASE, PHRASE);
    await view.go.click();
    await says(view, "the one you have now");
    assert.deepEqual([changes(view.home), fingers(view.home)], [[], []]);
    // Whoever sees the letters types them once.
    await view.eye.click();
    assert.equal(await view.again.isVisible(), false);
    assert.deepEqual([await view.now.getAttribute("type"), await view.next.getAttribute("type")], ["text", "text"]);
    await view.next.fill(NEW);
    assert.equal(await view.said.textContent(), "", "what was said is gone with the words it was about");
    await view.next.press("Enter");
    await view.sheet.getByRole("heading", { name: "Your new passphrase is set" }).waitFor();
  });

  await t.test("a wrong passphrase keeps every letter and the confirmation", async (t) => {
    const view = await openSheet(t, browser);
    const { home, now, next, again, go, page, sheet } = view;
    await type(view, "seven maple lantern");
    await go.click();
    await says(view, "not the passphrase you have now");
    await now.and(page.locator(":focus")).waitFor();
    assert.deepEqual([await now.inputValue(), await next.inputValue(), await again.inputValue()], ["seven maple lantern", NEW, NEW]);
    assert.ok(await sheet.getByRole("button", { name: "I forgot the passphrase", exact: true }).isVisible(), "there is a way without the old one");
    await now.press("End");
    await page.keyboard.type("s");
    await page.keyboard.press("Enter");
    await sheet.getByRole("heading", { name: "Your new passphrase is set" }).waitFor();
    assert.equal(fingers(home).length, 1, "one fingerprint for both tries");
  });

  await t.test("a confirmation that ran out is asked for again", async (t) => {
    const view = await openSheet(t, browser);
    view.home.refuse[CHANGE] = [428, "Home needs your fingerprint, face or PIN again. Press the button once more."];
    await type(view);
    await view.go.click();
    await says(view, "Press the button once more");
    await view.go.click();
    await view.sheet.getByRole("heading", { name: "Your new passphrase is set" }).waitFor();
    assert.equal(fingers(view.home).length, 2);
  });

  await t.test("without the fingerprint nothing is sent", async (t) => {
    const view = await openSheet(t, browser);
    await view.page.evaluate(() => { window.device = "closed"; });
    await type(view);
    await view.go.click();
    await says(view, "Home did not go on");
    assert.deepEqual(changes(view.home), []);
    assert.equal(await view.next.inputValue(), NEW);
    assert.equal(await view.go.isEnabled(), true);
  });

  await t.test("too many tries and a note from Home are read as Home says them", async (t) => {
    const view = await openSheet(t, browser, { note: "Home could not save this change in its security record." });
    const pause = "Too many Home unlock attempts. Try again in 42 seconds.";
    view.home.refuse[CHANGE] = [429, pause];
    await type(view);
    await view.go.click();
    await says(view, pause);
    await view.go.and(view.page.locator(":focus")).waitFor();
    await view.go.click();
    await view.sheet.getByText("could not save this change in its security record").waitFor();
  });

  await t.test("no answer is not a no", async (t) => {
    const view = await openSheet(t, browser);
    await view.page.route("**/api/auth/home/change-passphrase", (route) => route.abort());
    await type(view);
    await view.go.click();
    await says(view, "it may have the old passphrase or the new one");
    assert.equal(await view.sheet.getByRole("heading", { name: "Change the passphrase" }).isVisible(), true);
  });

  await t.test("the sheet waits for the answer, whatever is pressed", async (t) => {
    const view = await openSheet(t, browser);
    const { home, page, sheet, now, next, close } = view, held = gate(home, CHANGE);
    await type(view);
    await view.go.click();
    await held.reached;
    assert.equal(await close.isDisabled(), true);
    for (const field of [now, next]) assert.equal(await field.evaluate((node) => node.readOnly), true, "what is sent is what stands there");
    for (let presses = 0; presses < 3; presses += 1) await page.keyboard.press("Escape");
    assert.equal(await sheet.evaluate((node) => node.open), true);
    held.open();
    await sheet.getByRole("heading", { name: "Your new passphrase is set" }).waitFor();
    assert.equal(changes(home).length, 1);
  });

  await t.test("which passphrase to try after a change that nobody is sure of stays to be read", async (t) => {
    const view = await openSheet(t, browser);
    view.home.refuse[CHANGE] = [409, "Home could not finish changing the passphrase. Lock Home and open it with the new passphrase. If it does not open, use the old one."];
    await type(view);
    const held = gate(view.home, CHANGE);
    await view.go.click();
    await held.reached;
    view.home.locked = true;
    held.open();
    await says(view, "If it does not open, use the old one");
    const summary = () => view.page.waitForResponse((answer) => answer.url().endsWith("/api/apps/home/summary") && answer.status() === 423);
    await Promise.all([summary(), view.page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")))]);
    await summary();
    assert.equal(await view.sheet.isVisible(), true, "the page asked Home twice and stayed");
    await says(view, "If it does not open, use the old one");
  });

  await t.test("a change that locked Home is read before the lock shows itself", async (t) => {
    const note = "Home locked itself, because its apps did not take the new key. Open it with the new passphrase.";
    const view = await openSheet(t, browser, { note });
    await type(view);
    const held = gate(view.home, CHANGE);
    await view.go.click();
    await held.reached;
    view.home.locked = true;
    held.open();
    await view.sheet.getByText("Open it with the new passphrase").waitFor();
    await view.sheet.getByText("Tell the other owners the new passphrase now. They need it to open this Home.").waitFor();
    assert.equal(await view.sheet.getByText("Everybody stays signed in").count(), 0, "it is locked already");
    const summary = () => view.page.waitForResponse((answer) => answer.url().endsWith("/api/apps/home/summary") && answer.status() === 423);
    await Promise.all([summary(), view.page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")))]);
    await summary();
    assert.equal(await view.sheet.isVisible(), true, "the page asked Home twice and stayed");
    const loaded = view.page.waitForEvent("domcontentloaded");
    await view.close.click();
    await loaded;
    await view.page.locator("#home-unlock-keys #keys-phrase").waitFor();
  });

  await t.test("Cancel and Escape change nothing and keep nothing", async (t) => {
    const view = await openSheet(t, browser);
    await type(view);
    await view.close.click();
    await view.sheet.waitFor({ state: "detached" });
    await press(view.system);
    await view.sheet.waitFor();
    assert.equal(await view.now.inputValue(), "");
    await view.page.keyboard.press("Escape");
    await view.sheet.waitFor({ state: "detached" });
    assert.deepEqual(changes(view.home), []);
  });

  await t.test("the next person and a lock end it, and a late answer writes nothing", async (t) => {
    const view = await openSheet(t, browser);
    const held = gate(view.home, CHANGE);
    await type(view);
    await view.go.click();
    await held.reached;
    await view.page.evaluate(() => elastosSheet.retireAll());
    await view.sheet.waitFor({ state: "detached" });
    held.open();
    await press(view.system);
    await view.sheet.waitFor();
    await view.page.waitForLoadState("networkidle");
    assert.equal(await view.sheet.getByRole("heading", { name: "Change the passphrase" }).isVisible(), true);
    assert.equal(await view.said.textContent(), "");
  });

  await t.test("only System opens it", async (t) => {
    const view = await openDoor(t, browser, OPEN);
    await openSystem(view);
    // Whoever has the right of System and is not its page is no System.
    await view.page.evaluate(() => {
      const right = new URLSearchParams(new URL(document.querySelector('[data-frame="settings"]').dataset.route).hash.slice(1)).get("home_token");
      window.postMessage({ type: "home:change-passphrase", requestId: "one", homeToken: right }, location.origin);
    });
    await view.page.waitForLoadState("networkidle");
    assert.equal(await view.page.locator("#home-passphrase").count(), 0);
  });

  await t.test("a Home without a passphrase gets its first one on the usual sheet", async (t) => {
    const view = await openDoor(t, browser, OPEN);
    const system = await openSystem(view);
    view.home.kek = "legacy-plaintext";
    await press(system);
    await view.page.getByRole("dialog", { name: "Keep your Home safe", exact: true }).waitFor();
    assert.equal(await view.page.locator("#home-passphrase").count(), 0);
  });
});

test("System > Security shows the way to it to an owner only", { timeout: 60_000 }, async (t) => {
  const browser = await browserFor(t);
  for (const role of ["admin", "guest"]) {
    const server = await startSystemFixtureServer({
      title: "Passphrase",
      hostScript: `window.asked = []; window.addEventListener("message", ({ source, data }) => {
        if (data?.type !== "home:change-passphrase") return;
        asked.push(Object.keys(data).sort());
        const error = asked.length === 1 ? "it did not load" : undefined;
        // The sheet of Home's page took the keyboard.
        document.body.tabIndex = -1;
        document.body.focus();
        source.postMessage({ type: "home:shell-response", requestId: data.requestId, result: true, error, status: 0 }, "*");
      });`,
      onApiRequest({ response, url }) {
        if (url.pathname !== "/api/apps/system/summary") return false;
        const summary = makeSystemSummary(makeAppearanceRecord({}));
        summary.access.role = role;
        jsonResponse(response, summary);
        return true;
      },
    });
    t.after(() => server.close());
    const page = await (await browser.newContext({ ...PHONE })).newPage();
    await page.goto(`${server.baseUrl}/fixture?settings=security`);
    const system = page.frameLocator("iframe");
    await system.locator("#security-title").waitFor({ state: "attached" });
    const button = system.getByRole("button", { name: "Change passphrase", exact: true });
    if (role === "guest") {
      await page.waitForLoadState("networkidle");
      assert.equal(await button.isVisible(), false);
      continue;
    }
    await button.waitFor();
    await button.press("Enter");
    await system.locator("#passphrase-status").getByText("Home could not open this. Try again.").waitFor();
    await button.press("Enter");
    await page.waitForFunction(() => asked.length === 2);
    await button.and(system.locator(":focus")).waitFor();
    assert.equal(await system.locator("#passphrase-status").textContent(), "");
    assert.deepEqual(await page.evaluate(() => asked), Array(2).fill(["homeToken", "requestId", "type"]), "no passphrase passes through System");
  }
});
