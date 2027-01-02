import assert from "node:assert/strict";
import test, { after, before, describe } from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { DESK, NEVER, PHONE, PHRASE, RESTARTED, fits, openDoor, words } from "./lib/home-door-fixture.mjs";

// A wrong passphrase is a typing mistake first: the text stays and can be
// corrected. What to do about a lost one stands behind a line of its own.
const LOCKED = { ...RESTARTED, session: "auth:1", signIns: 1 };
const WRONG = "seven maple lanternz";
const NOT_IT = "That is not your passphrase. Look at what you typed and correct it.";
const said = (page) => page.locator("#keys-said").getByText(NOT_IT, { exact: true });

// Each case has this limit for itself. One limit for all of them together ended whichever case a busy machine had reached.
const CASE = { timeout: 120_000 };

describe("One wrong letter is one wrong letter", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());

  for (const [size, options] of [["computer", DESK], ["phone", PHONE]]) {
    test(`${size}: look, correct one letter, and be in`, CASE, async (t) => {
      const { home, page, desktop, errors } = await openDoor(t, browser, LOCKED, options);
      const field = page.getByRole("textbox", { name: "Home passphrase", exact: true });
      const eye = page.getByRole("button", { name: "Show the passphrase" });
      await field.and(page.locator(":focus")).waitFor();
      await field.fill(WRONG);
      await page.keyboard.press("Enter");
      await said(page).waitFor();
      assert.equal(await field.inputValue(), WRONG);
      assert.equal(await field.getAttribute("type"), "password", "it stays hidden until somebody asks");
      await page.getByText("Big and small letters count", { exact: true }).waitFor();
      await field.and(page.locator(":focus")).waitFor();
      const told = await words(page);
      assert.doesNotMatch(told, NEVER);
      assert.doesNotMatch(told, /folder|start a new Home|close|almost|letter wrong/i, "no disaster, and not a word about how close it was");
      assert.ok((await fits(page, eye)).height >= 44);
      await eye.click();
      assert.equal(await field.getAttribute("type"), "text");
      // Another slip: the eye stays open and the text stays there.
      await page.keyboard.press("End");
      await page.keyboard.type("z");
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => !document.querySelector("#home-keys form > button:not([type])").disabled);
      assert.deepEqual([await field.inputValue(), await field.getAttribute("type")], [`${WRONG}z`, "text"]);
      await page.keyboard.press("Backspace");
      await page.keyboard.press("Backspace");
      await page.keyboard.type("s");
      await page.keyboard.press("Enter");
      await desktop.locator('body[data-home-status="ready"] #desktop').waitFor();
      assert.deepEqual(home.asked, [["unlock", WRONG], ["unlock", `${WRONG}z`], ["unlock", PHRASE]], "Home checks each try itself");
      const kept = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }, document.querySelector("#keys-phrase").value]));
      assert.ok(!kept.includes("maple"), "the text is nowhere any more");
      assert.deepEqual(errors, []);
    });
  }

  test("Caps Lock is named while it is on", CASE, async (t) => {
    const { page } = await openDoor(t, browser, LOCKED);
    const field = page.locator("#keys-phrase"), reason = page.locator("#keys-reason");
    // The browser reports the state of the key with every other key.
    const key = (on) => field.evaluate((node, caps) => node.dispatchEvent(new KeyboardEvent("keydown", { key: "a", bubbles: true, modifierCapsLock: caps })), on);
    await field.waitFor();
    assert.equal(await reason.isVisible(), false);
    await key(true);
    await reason.getByText("Caps Lock is on", { exact: true }).waitFor();
    await key(false);
    assert.equal(await reason.isVisible(), false);
    await field.fill(WRONG);
    await key(true);
    await page.keyboard.press("Enter");
    await said(page).waitFor();
    await key(true);
    assert.equal(await reason.innerText(), "Caps Lock is on");
  });

  test("a passphrase that is too short costs no try, and the pause after too many tries is told", CASE, async (t) => {
    const pause = "Too many Home unlock attempts. Try again in 41 seconds.";
    const { home, page } = await openDoor(t, browser, LOCKED);
    const field = page.locator("#keys-phrase");
    await field.fill("seven map");
    await field.press("Enter");
    await said(page).waitFor();
    assert.deepEqual(home.asked, []);
    home.refuse["POST /api/auth/home/unlock"] = [429, pause];
    await field.fill(PHRASE);
    await field.press("Enter");
    await page.locator("#keys-said").getByText(pause, { exact: true }).waitFor();
    assert.equal(await field.inputValue(), PHRASE, "after the pause one press goes on");
    assert.equal(home.locked, true);
  });

  test("the hard case has its own door", CASE, async (t) => {
    const { page } = await openDoor(t, browser, LOCKED);
    const forgot = page.getByRole("button", { name: "Forgot the passphrase?" }), help = page.locator("#keys-lost");
    await forgot.waitFor();
    assert.equal(await help.isVisible(), false);
    assert.equal(await forgot.getAttribute("aria-expanded"), "false");
    await forgot.click();
    assert.equal(await forgot.getAttribute("aria-expanded"), "true");
    assert.equal(await help.innerText(), "Nobody can reset it, not even us. Stop Home and give its data folder (usually ~/Library/Application Support/elastos on a Mac, ~/.local/share/elastos on Linux) and the program ~/.local/bin/elastos other names. Then run the install command again and choose “I already have a Home” with your Recovery Kit. "
      + "Keep the old folder: it opens again if you find the passphrase.");
    await forgot.click();
    assert.equal(await help.isVisible(), false);
  });

  test("what was typed goes with the page", CASE, async (t) => {
    const { page } = await openDoor(t, browser, LOCKED);
    await page.locator("#keys-phrase").fill(WRONG);
    await page.evaluate(() => dispatchEvent(new PageTransitionEvent("pagehide", { persisted: true })));
    assert.equal(await page.locator("#keys-phrase").inputValue(), "");
  });
});
