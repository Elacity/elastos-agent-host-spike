import assert from "node:assert/strict";
import test from "node:test";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { DESK, NEVER, PHONE, PHRASE, RESTARTED, fits, gate, openDoor, openSystem, words } from "./lib/home-door-fixture.mjs";
import { jsonResponse, makeAppearanceRecord, makeSystemSummary, startSystemFixtureServer } from "./system-uiux-fixture.mjs";

// The owner of a server lets Home open by itself. System > Security has the
// button, and Home's own page says what it means and asks for the passphrase.
const OPEN = { ...RESTARTED, locked: false, session: "auth:1", signIns: 1,
  layout: { desktopIconsVisible: true, firstWishAnswered: true } };
const ON = "POST /api/auth/home/open-by-itself";
const TITLE = "Open by itself after a restart";
const browserFor = async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  return browser;
};
const sent = (home, what) => home.asked.filter(([name]) => name === what).map(([, body]) => body);

const ask = (system) => system.locator("#opening-change").click();
async function openSheet(t, browser, state = {}, options = DESK) {
  const view = await openDoor(t, browser, { ...OPEN, ...state }, options);
  const system = await openSystem(view);
  await ask(system);
  const sheet = view.page.locator("#home-opens-itself");
  await sheet.waitFor();
  return { ...view, system, sheet, field: sheet.locator("#itself-phrase"), said: sheet.locator("#itself-said"),
    go: sheet.locator("form > button:not([type])"), close: sheet.locator("#itself-close") };
}
const says = async ({ page, said }, text) => page.waitForFunction(([node, text]) => node.textContent.includes(text), [await said.elementHandle(), text]);

test("a Home that opens by itself", { timeout: 180_000 }, async (t) => {
  const browser = await browserFor(t);

  for (const [size, options] of [["computer", DESK], ["phone", PHONE], ["small phone", { ...PHONE, viewport: { width: 320, height: 568 } }]]) {
    await t.test(`${size}: the owner reads what it means, and turns it on and off`, async (t) => {
      const view = await openSheet(t, browser, {}, options);
      const { home, page, sheet, field, go, close, system, errors } = view;
      const title = sheet.getByRole("heading", { name: TITLE, exact: true });
      await title.and(page.locator(":focus")).waitFor();
      const text = await sheet.innerText();
      for (const told of ["without your passphrase", "Whoever has this computer, its disk or a full backup of it can then open your Home too",
        "a computer that you carry with you", "stays open when you sign out", "Lock Screen still locks it"]) assert.ok(text.includes(told), told);
      assert.doesNotMatch(await words(page), NEVER);
      for (const part of [field, go, close]) {
        await part.scrollIntoViewIfNeeded();
        assert.ok((await fits(page, part)).height >= 44);
      }
      assert.equal(await sheet.evaluate((node) => node.scrollWidth <= node.clientWidth), true);
      await field.fill(PHRASE);
      await field.press("Enter");
      await sheet.getByRole("heading", { name: "Home opens by itself now", exact: true }).and(page.locator(":focus")).waitFor();
      assert.deepEqual(sent(home, "itself"), [{ passphrase: PHRASE, step_up_token: "one-time" }]);
      assert.deepEqual(sent(home, "finger"), ["home.opens-by-itself.on"]);
      await sheet.getByRole("button", { name: "Done", exact: true }).click();
      await sheet.waitFor({ state: "detached" });
      // System hears that the sheet has closed.
      await system.locator("#opening-change:focus").waitFor();
      assert.equal(await page.evaluate((kept) => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]).includes(kept), PHRASE), false);

      await ask(system);
      await sheet.getByRole("heading", { name: "This Home opens by itself", exact: true }).waitFor();
      assert.equal(await field.isVisible(), false, "making the lock stronger takes no passphrase");
      await sheet.getByRole("button", { name: "Turn it off", exact: true }).click();
      await sheet.getByRole("heading", { name: "Home waits for your passphrase again", exact: true }).waitFor();
      assert.deepEqual([home.itself, sent(home, "finger").length], [false, 1]);
      assert.doesNotMatch(await words(page), NEVER);
      assert.deepEqual(errors, []);
    });
  }

  await t.test("Cancel changes nothing, and nothing is on before the owner presses", async (t) => {
    const view = await openSheet(t, browser);
    await view.field.fill(PHRASE);
    await view.close.click();
    await view.sheet.waitFor({ state: "detached" });
    await ask(view.system);
    await view.sheet.waitFor();
    assert.equal(await view.field.inputValue(), "");
    assert.deepEqual([sent(view.home, "itself"), sent(view.home, "finger"), view.home.itself], [[], [], undefined]);
  });

  await t.test("a wrong passphrase keeps every letter and the confirmation", async (t) => {
    const view = await openSheet(t, browser);
    await view.field.fill("seven maple lantern");
    await view.go.click();
    await says(view, "That is not your passphrase");
    assert.equal(await view.field.inputValue(), "seven maple lantern");
    await view.field.fill(PHRASE);
    assert.equal(await view.said.textContent(), "", "what was said is gone with the words it was about");
    await view.go.click();
    await view.sheet.getByRole("heading", { name: "Home opens by itself now" }).waitFor();
    assert.equal(sent(view.home, "finger").length, 1, "one fingerprint for both tries");
  });

  await t.test("a refusal has Home's own words, and no answer is not called done", async (t) => {
    const view = await openSheet(t, browser, { noPlace: true });
    await view.field.fill(PHRASE);
    await view.go.click();
    await says(view, "cannot write beside its data folder");
    await view.page.route("**/api/auth/home/open-by-itself", (route) => route.abort());
    await view.go.click();
    await says(view, "Home gave no answer");
    assert.equal(await view.sheet.getByRole("heading", { name: TITLE }).isVisible(), true);
  });

  await t.test("the next person and a lock end it, and a late answer writes nothing", async (t) => {
    const view = await openSheet(t, browser);
    const held = gate(view.home, ON);
    await view.field.fill(PHRASE);
    await view.go.click();
    await held.reached;
    await view.page.evaluate(() => elastosSheet.retireAll());
    await view.sheet.waitFor({ state: "detached" });
    held.open();
    await view.page.waitForLoadState("networkidle");
    await ask(view.system);
    // What Home says at this press counts.
    await view.sheet.getByRole("heading", { name: "This Home opens by itself", exact: true }).waitFor();
    assert.equal(await view.said.textContent(), "");
  });

  await t.test("only System opens it, and not before there is a passphrase", async (t) => {
    const view = await openDoor(t, browser, OPEN);
    const system = await openSystem(view);
    // Whoever has the right of System and is not its page is no System.
    await view.page.evaluate(() => {
      const right = new URLSearchParams(new URL(document.querySelector('[data-frame="settings"]').dataset.route).hash.slice(1)).get("home_token");
      for (const type of ["home:choose-opening", "home:lock-facts"]) window.postMessage({ type, requestId: "one", homeToken: right }, location.origin);
    });
    await view.page.waitForLoadState("networkidle");
    assert.equal(await view.page.locator("#home-opens-itself").count(), 0);
    await system.locator("#opening-change").waitFor();
    view.home.kek = "legacy-plaintext";
    await ask(system);
    await system.getByText("Home could not open this. Try again.").waitFor();
    assert.equal(await view.page.locator("#home-opens-itself").count(), 0);
  });

  await t.test("a Home that could not open by itself says why beside its question", async (t) => {
    const why = "This Home could not open by itself, because its passphrase is another one now. Unlock it with your passphrase, and it opens by itself again after the next restart.";
    const view = await openDoor(t, browser, { ...RESTARTED, session: "auth:1", signIns: 1, stayedLocked: why });
    await view.page.getByText(why).waitFor();
    assert.doesNotMatch(await words(view.page), NEVER);
  });
});

test("System > Security says how it is now, to an owner only", { timeout: 60_000 }, async (t) => {
  const browser = await browserFor(t);
  for (const role of ["admin", "guest"]) {
    const server = await startSystemFixtureServer({
      title: "Opening",
      hostScript: `window.asked = []; window.facts = { passphrase: true, opensByItself: false, notCovered: "" }; window.held = null;
      window.addEventListener("message", ({ source, data }) => {
        const answer = (result) => source.postMessage({ type: "home:shell-response", requestId: data.requestId, result, status: 0 }, "*");
        if (data?.type === "home:lock-facts") {
          const said = { ...facts };
          if (window.hold) return void (window.held = () => answer(said));
          answer(said);
        }
        if (data?.type !== "home:choose-opening") return;
        asked.push(Object.keys(data).sort());
        facts.opensByItself = !facts.opensByItself;
        answer(true);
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
    const row = system.locator("#opening");
    if (role === "guest") {
      await page.waitForLoadState("networkidle");
      assert.equal(await row.isVisible(), false);
      continue;
    }
    await row.getByText("Off. After a restart Home waits for your passphrase.").waitFor();
    assert.equal(await system.locator("#lock-gap").isVisible(), false);
    await page.evaluate(() => { facts.notCovered = "The lock does not cover everything yet. Whoever can read this computer's disk can read your keys for online AI."; });
    await row.getByRole("button", { name: "Turn on", exact: true }).press("Enter");
    await row.getByText("On. After a restart Home opens without your passphrase.").waitFor();
    await system.getByText("The lock does not cover everything yet.").waitFor();
    assert.doesNotMatch(await system.locator("#passphrase").innerText(), NEVER);
    // Home finished it meanwhile, and nobody pressed anything.
    await page.evaluate(() => { facts.notCovered = ""; });
    await system.locator("#lock-gap").waitFor({ state: "hidden" });
    // An answer to an earlier question comes after the one that counts.
    await page.evaluate(() => { window.hold = true; });
    await row.getByRole("button", { name: "Turn off", exact: true }).click();
    await page.waitForFunction(() => held);
    await page.evaluate(() => { window.late = held; window.held = null; window.hold = false; facts.opensByItself = false; facts.notCovered = ""; });
    await row.getByRole("button").click();
    // The press turns it on. Nothing sets that by hand: a press that came after it would turn it off again.
    await page.waitForFunction(() => asked.length === 3 && facts.opensByItself);
    await row.getByRole("button", { name: "Turn off", exact: true }).waitFor();
    await page.evaluate(() => late());
    await page.waitForTimeout(100);
    assert.equal(await row.getByRole("button").textContent(), "Turn off");
    assert.equal(await system.locator("#lock-gap").isVisible(), false);
  }
});
