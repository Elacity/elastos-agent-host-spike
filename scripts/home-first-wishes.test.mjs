import assert from "node:assert/strict";
import test, { after, before, describe } from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { Person } from "./lib/journey.mjs";
import { DESK, NEVER, PHONE, RESTARTED, fits, openDoor, words } from "./lib/home-door-fixture.mjs";

// Each case has this limit for itself. One limit for all of them together ended whichever case a busy machine had reached.
const CASE = { timeout: 120_000 };

// The first desktop asks what the person would like to do first. One press
// ends the question for good. The Recovery Kit is a reminder of its own.
const FIRST = { ...RESTARTED, locked: false, session: "auth:1", signIns: 1 };
const sheetOf = (desktop) => desktop.getByRole("dialog", { name: "What would you like to do first?", exact: true });
const ready = (desktop) => desktop.locator('body[data-home-status="ready"] #desktop').waitFor();
const told = (desktop) => desktop.locator('[data-panel="history"] [data-id^="news."]:not([data-id="news.clear"]) .desk-cell-label').allTextContents();

describe("What would you like to do first?", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());

  for (const [size, options] of [["computer", DESK], ["phone", PHONE]]) {
    test(`${size}: three wishes and a way past them`, CASE, async (t) => {
      const { page, desktop, errors } = await openDoor(t, browser, FIRST, options);
      const sheet = sheetOf(desktop);
      await sheet.waitFor();
      const lines = (await sheet.innerText()).split("\n").map((line) => line.trim()).filter(Boolean);
      assert.deepEqual(lines, ["What would you like to do first?", "Invite a friend", "Write to each other, just you two",
        "Bring in photos and files", "Only you can open them", "Ask the Assistant", "What you write stays on the computer that runs Home", "Just look around",
        "Home does not start with its computer. After a restart, open a terminal there and run: elastos home --browser"]);
      assert.doesNotMatch(lines.join("\n"), NEVER);
      const first = sheet.getByRole("button", { name: /^Invite a friend/ });
      await first.and(desktop.locator(":focus")).waitFor();
      for (const name of [/^Invite a friend/, /^Bring in photos and files/, /^Ask the Assistant/, "Just look around"]) {
        assert.ok((await fits(page, sheet.getByRole("button", { name }))).height >= 44);
      }
      // Tab stays among the four answers.
      for (let press = 0; press < 4; press += 1) await page.keyboard.press("Tab");
      await first.and(desktop.locator(":focus")).waitFor();
      assert.deepEqual(errors, []);
    });
  }

  for (const [name, target] of [["Invite a friend", "people"], ["Bring in photos and files", "library"], ["Just look around", ""]]) {
    test(`"${name}" ends the question for good`, CASE, async (t) => {
      const { home, page, desktop, errors } = await openDoor(t, browser, FIRST);
      const sheet = sheetOf(desktop);
      await sheet.getByRole("button", { name: new RegExp(`^${name}`) }).click();
      await sheet.waitFor({ state: "hidden" });
      if (target) {
        const app = desktop.locator(`section.window[data-target="${target}"]`);
        await app.waitFor();
        // Nothing lies over the app.
        assert.equal(await app.evaluate((node) => {
          const box = node.getBoundingClientRect();
          return [0.2, 0.5, 0.8].every((x) => node.contains(document.elementFromPoint(box.x + box.width * x, box.y + box.height / 2)));
        }), true);
      }
      await page.waitForFunction(() => true);
      await expectSaved(home, false);
      await page.reload();
      await ready(desktop);
      // An app that is open again asks for its news all the time, so the page is never silent.
      await page.waitForTimeout(3_000);
      assert.equal(await sheet.isVisible(), false);
      // Nothing else opened by itself.
      assert.equal(await desktop.locator('[data-rail="wallet"][data-shown="true"]').isVisible(), false);
      assert.equal(await desktop.locator('section.window[data-target="wallet"]').count(), 0);
      assert.deepEqual(home.launched.map(([launched]) => launched).filter((launched) => ![target, "wallet"].includes(launched)), []);
      assert.deepEqual(errors, []);
    });
  }

  // The journeys end a browser as no person does: nothing of its page is sent any more.
  test("a journey that looks around first goes on when Home has the answer", CASE, async (t) => {
    const { home, page, desktop } = await openDoor(t, browser, FIRST);
    await sheetOf(desktop).waitFor();
    await page.route("**/api/apps/home/state", async (route) => {
      await new Promise((later) => setTimeout(later, 1_000));
      await route.continue();
    });
    await new Person("Ada", new URL(page.url()).origin, "desk", page.context(), page).later();
    assert.equal(home.layout?.firstWishDue, false);
  });

  test("the Assistant opens in its own room", CASE, async (t) => {
    const { desktop } = await openDoor(t, browser, FIRST);
    await sheetOf(desktop).getByRole("button", { name: /^Ask the Assistant/ }).click();
    await desktop.locator('[data-rail="room"][data-shown="true"]').waitFor();
    assert.equal(await sheetOf(desktop).isVisible(), false);
  });

  test("a Home without other Homes and without models of its own promises neither", CASE, async (t) => {
    const { desktop, errors } = await openDoor(t, browser, { ...FIRST, summary: { other_homes: false,
      capsule_catalog: { schema: "elastos.capsules.catalog/v1", model_catalog_state: "unconfigured", capsules: [], counts: {}, policy: {} } } });
    const sheet = sheetOf(desktop);
    await sheet.getByRole("button", { name: /^Bring in photos/ }).and(desktop.locator(":focus")).waitFor();
    const said = await sheet.innerText();
    assert.doesNotMatch(said, /Invite a friend|stays on the computer/);
    assert.match(said, /Ask the Assistant\s+With an online model and a key of your own/);
    assert.deepEqual(errors, []);
  });

  test("Escape looks around, and a wish without its app is not there", CASE, async (t) => {
    const { home, page, desktop } = await openDoor(t, browser, { ...FIRST, targets: [{ target: "library", title: "Library", description: "Library", role: "app", target_kind: "app", attach_kind: "screen", route: "" }] });
    const sheet = sheetOf(desktop);
    await sheet.getByRole("button", { name: /^Bring in photos/ }).and(desktop.locator(":focus")).waitFor();
    assert.equal(await sheet.getByRole("button").count(), 2);
    await page.keyboard.press("Escape");
    await sheet.waitFor({ state: "hidden" });
    await expectSaved(home, false);
  });

  test("a Home that somebody already uses is not asked", CASE, async (t) => {
    const layout = { taskbar: [], desktop: {}, desktopLabels: {}, desktopHidden: [], desktopIconsVisible: true };
    const { page, desktop } = await openDoor(t, browser, { ...FIRST, layout });
    await ready(desktop);
    await page.waitForLoadState("networkidle");
    assert.equal(await sheetOf(desktop).isVisible(), false);
  });

  test("a kit that was not saved comes back as a reminder, each time the desktop opens, until it is saved", CASE, async (t) => {
    const { home, page, desktop } = await openDoor(t, browser, { ...FIRST, kit: false });
    await sheetOf(desktop).getByRole("button", { name: "Just look around" }).click();
    const notice = desktop.locator(".home-reminder");
    assert.equal(await notice.isVisible(), false, "nothing lies beside the first question");
    await desktop.locator('[data-id="bar.clock"]').click();
    await desktop.locator('[data-panel="history"] [data-id^="news."]:not([data-id="news.clear"]) .desk-cell-label').first().waitFor();
    assert.deepEqual(await told(desktop), ["Save your Recovery Kit"]);
    for (let day = 0; day < 2; day += 1) {
      await page.reload();
      await notice.getByText("Save your Recovery Kit", { exact: true }).filter({ visible: true }).waitFor();
      assert.match(await notice.innerText(), /It brings back your name, your people and your Wallet\./);
    }
    // The button goes to System, which saves the kit after a fresh check.
    await notice.getByRole("button", { name: "Save", exact: true }).click();
    await desktop.locator('section.window[data-target="system"]').waitFor();
    assert.equal(home.kit, false, "the desktop itself saves nothing");
    home.kit = true;
    await page.reload();
    await ready(desktop);
    await page.waitForTimeout(3_000);
    assert.equal(await notice.isVisible(), false);
    await desktop.locator('[data-id="bar.clock"]').click();
    await desktop.locator('[data-panel="history"]').waitFor();
    assert.deepEqual(await told(desktop), []);
  });
});

async function expectSaved(home, due) {
  for (let tries = 0; home.layout?.firstWishDue !== due && tries < 100; tries += 1) await new Promise((next) => setTimeout(next, 50));
  assert.equal(home.layout?.firstWishDue, due, "Home keeps the answer for this person");
}
