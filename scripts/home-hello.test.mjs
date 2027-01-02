import assert from "node:assert/strict";
import test, { after, before, describe } from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { DESK, NEVER, PHONE, brightness, fits, openDoor, words } from "./lib/home-door-fixture.mjs";

// The first page of a new Home: one question, and Enter goes on.
const QUESTION = "What should your friends call you?";

// Each case has this limit for itself. One limit for all of them together ended whichever case a busy machine had reached.
const CASE = { timeout: 120_000 };

describe("Hello, in one question", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());

  for (const [size, options] of [["computer", DESK], ["phone", PHONE]]) {
    test(`${size}: the name is ready to type, and Enter makes the owner's passkey`, CASE, async (t) => {
      const { home, page, errors } = await openDoor(t, browser, {}, options);
      const card = page.getByRole("dialog", { name: "Welcome to your Home", exact: true });
      const name = card.getByRole("textbox", { name: QUESTION, exact: true });
      await name.and(page.locator(":focus")).waitFor();
      assert.match(await name.evaluate((node) => document.getElementById(node.getAttribute("aria-describedby")).textContent),
        /Then your fingerprint, face or PIN\. That is your key from now on\./, "a screen reader hears which window comes next");
      assert.deepEqual((await card.innerText()).split("\n").map((line) => line.trim()).filter(Boolean),
        ["Welcome to your Home", QUESTION, "Continue", "Then your fingerprint, face or PIN. That is your key from now on.", "I already have a Home"]);
      assert.doesNotMatch(await words(page), NEVER);
      // Above and below the card, which is dark itself and fills the middle of a phone.
      assert.ok(await brightness(page, [0.05, 0.15, 0.85]) > 40, "the landscape stands behind the question");
      for (const part of [card, name, card.getByRole("button", { name: "Continue" }), card.getByRole("button", { name: "I already have a Home" })]) {
        assert.ok((await fits(page, part)).height >= 43.5);
      }
      await page.keyboard.press("Enter");
      await card.getByRole("status").getByText("Type your name first.", { exact: true }).waitFor();
      assert.deepEqual(home.asked, [], "an empty name asks Home for nothing");
      await page.keyboard.type("Maya");
      await page.keyboard.press("Enter");
      await page.locator("#home-keys").waitFor();
      // The same request as before: the first person who makes a passkey is the owner.
      assert.deepEqual(home.asked[0], ["register", { purpose: "create", public_name: "Maya" }]);
      assert.equal(home.registered, true);
      assert.equal(await page.evaluate(() => window.deviceAsked), 1, "the device asked for the finger once");
      assert.deepEqual(errors, []);
    });
  }

  test("whoever has a Home finds the Recovery Kit behind a quiet line, and comes back", CASE, async (t) => {
    const { home, page, errors } = await openDoor(t, browser);
    const other = page.locator("#home-enrollment-switch");
    await page.getByRole("textbox", { name: QUESTION }).waitFor();
    assert.deepEqual(await page.locator(".home-unlock-card").locator("input:visible, button:visible").evaluateAll((nodes) => nodes.map((node) => node.id)),
      ["home-unlock-name", "home-unlock-primary", "home-enrollment-switch"], "Tab goes from top to bottom");
    // A press that fails first is the one to report. No wait in this file ends its case by itself before that.
    const picker = page.waitForEvent("filechooser");
    picker.catch(() => {});
    await other.press("Enter");
    await picker;
    await page.getByLabel("Recovery Kit", { exact: true }).waitFor();
    assert.match(await page.locator("#home-recovery-kit").innerText(), /Recovery removes this account’s other passkeys and wallet sign-in methods\./);
    assert.equal(await page.getByRole("textbox", { name: QUESTION }).isVisible(), false);
    assert.equal(await other.innerText(), "Back");
    await other.press("Enter");
    await page.getByRole("textbox", { name: QUESTION }).and(page.locator(":focus")).waitFor();
    assert.deepEqual(home.asked, []);
    assert.deepEqual(errors, []);
  });

  test("a closed device window leaves nothing behind, and the same button goes on", CASE, async (t) => {
    const { home, page } = await openDoor(t, browser);
    await page.evaluate(() => { window.device = "closed"; });
    await page.getByRole("textbox", { name: QUESTION }).fill("Maya");
    await page.keyboard.press("Enter");
    await page.getByRole("status").getByText(/^No passkey was saved\./).waitFor();
    assert.equal(home.registered, false);
    assert.equal(await page.locator("#home-enrollment-switch").isDisabled(), true, "one setup is not changed into another");
    await page.evaluate(() => { window.device = ""; });
    await page.getByRole("button", { name: "Resume setup" }).click();
    await page.locator("#home-keys").waitFor();
    assert.deepEqual(home.asked.filter(([what]) => what === "register").map(([, intent]) => intent.public_name), ["Maya", "Maya"]);
  });

  test("the sign-in picture takes Enter too", CASE, async (t) => {
    const { home, page } = await openDoor(t, browser, { registered: true, name: "Maya", kek: "passphrase-argon2id", kit: true });
    await page.locator("#home-unlock-person:focus").waitFor();
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => document.body?.dataset.homeAuthority === "signed");
    assert.deepEqual(home.asked, [["sign-in"]]);
  });
});
