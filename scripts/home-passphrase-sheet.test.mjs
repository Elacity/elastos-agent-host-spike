import assert from "node:assert/strict";
import test, { after, before, describe } from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { DESK, NEVER, PHONE, PHRASE, brightness, fits, hasTheFile, openDoor, words } from "./lib/home-door-fixture.mjs";

// Each case has this limit for itself. One limit for all of them together ended whichever case a busy machine had reached.
const CASE = { timeout: 120_000 };

// The sheet on which a new Home gets its passphrase, straight after the first page.
const goOn = (sheet) => sheet.getByRole("button", { name: "Save the kit and open Home", exact: true });
const sheetOf = (page) => page.getByRole("dialog", { name: "Keep your Home safe", exact: true });

async function signUp(page) {
  await page.getByRole("textbox", { name: "What should your friends call you?" }).fill("Maya");
  await page.keyboard.press("Enter");
  const sheet = sheetOf(page);
  await sheet.waitFor();
  return sheet;
}

describe("Keep your Home safe", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());

  for (const [size, options] of [["computer", DESK], ["phone", PHONE]]) {
    test(`${size}: an own passphrase in one field, and no app before it`, CASE, async (t) => {
      const { home, page, desktop, errors } = await openDoor(t, browser, {}, options);
      // Every state of the page between the first page and the sheet.
      await page.getByRole("textbox", { name: "What should your friends call you?" }).waitFor();
      await page.evaluate(() => {
        window.seen = [];
        const look = () => window.seen.push(document.querySelector("#home-unlock").hidden && !document.querySelector("#home-keys").open);
        new MutationObserver(look).observe(document.body, { subtree: true, childList: true, attributes: true });
      });
      const sheet = await signUp(page);
      await page.locator("#home-unlock").waitFor({ state: "hidden" });
      assert.deepEqual(await page.evaluate(() => [window.seen.length > 0, window.seen.includes(true)]), [true, false], "no app is seen before the sheet");
      assert.ok(await brightness(page, [0.04, 0.5, 0.96]) > 60, "the landscape stands behind the sheet");
      assert.doesNotMatch(await words(page), NEVER);
      assert.equal(await sheet.getByRole("button", { name: "Cancel" }).isVisible(), false);
      await page.keyboard.press("Escape");
      assert.equal(await sheet.isVisible(), true, "a new Home goes on with a passphrase");
      await sheet.getByRole("button", { name: "Write my own" }).click();
      const field = sheet.getByRole("textbox", { name: "Home passphrase", exact: true }), eye = sheet.getByRole("button", { name: "Show the passphrase" });
      for (const part of [sheet, field, eye, goOn(sheet)]) assert.ok((await fits(page, part)).height >= 44);
      await field.fill("sommarhus-7");
      await sheet.getByText("1 more letter").waitFor();
      assert.equal(await goOn(sheet).isDisabled(), true);
      await field.press("Enter");
      await field.fill(PHRASE);
      await sheet.getByText("Long enough").waitFor();
      // A press that fails first is the one to report. No wait in this file ends its case by itself before that.
      const loaded = page.waitForEvent("domcontentloaded");
      loaded.catch(() => {});
      await field.press("Enter");
      await hasTheFile(page);
      await loaded;
      await desktop.locator('body[data-home-status="ready"] #desktop').waitFor();
      assert.deepEqual(home.asked.slice(1, 3), [["wrap-keys", PHRASE], ["unlock", PHRASE]]);
      assert.equal(home.locked, false);
      assert.deepEqual(errors, []);
    });
  }

  for (const [size, options] of [["computer", DESK], ["phone", PHONE], ["small phone", { ...PHONE, viewport: { width: 320, height: 568 } }]]) {
    test(`${size}: Home offers a strong passphrase, and one word from the paper shows that it was written down`, CASE, async (t) => {
      const { home, page, desktop, errors } = await openDoor(t, browser, {}, options);
      const sheet = await signUp(page), ready = sheet.locator("#keys-ready"), button = goOn(sheet);
      const proof = sheet.getByRole("textbox", { name: "Written down? Type the last word", exact: true });
      await proof.and(page.locator(":focus")).waitFor();
      const phrase = await ready.innerText();
      assert.match(phrase, /^[a-z]{3,6}(-[a-z]{3,6}){4}$/);
      assert.match(await proof.evaluate((node) => node.getAttribute("aria-describedby").split(" ").map((id) => document.getElementById(id).textContent).join(" ")),
        /^[a-z-]+ Home made this strong one for you\. Write it down now\.$/, "a screen reader hears the passphrase with the question");
      assert.doesNotMatch(await words(page), NEVER);
      assert.deepEqual(await ready.evaluate((node) => [node.scrollWidth <= node.clientWidth, node.scrollHeight <= node.clientHeight]), [true, true], "all of it can be read");
      await fits(page, ready);
      if (size !== "small phone") for (const part of [sheet, proof, button]) assert.ok((await fits(page, part)).height >= 44);
      // The button waits for the right word, and so does Enter.
      assert.equal(await button.isDisabled(), true);
      await proof.fill("nothing");
      await proof.press("Enter");
      await proof.blur();
      await sheet.getByRole("status").getByText("That is not the last word.").waitFor();
      assert.equal(home.asked.length, 1);
      // The eye hides it from somebody who looks over the shoulder.
      await sheet.getByRole("button", { name: "Show the passphrase" }).click();
      assert.match(await ready.innerText(), /^•+$/);
      await sheet.getByRole("button", { name: "Show the passphrase" }).click();
      assert.equal(await ready.innerText(), phrase);
      // A phone writes a capital letter first. It is the same word on the paper.
      const word = phrase.split("-").at(-1);
      await proof.fill(word[0].toUpperCase() + word.slice(1));
      await sheet.getByText("Right", { exact: true }).waitFor();
      const loaded = page.waitForEvent("domcontentloaded");
      loaded.catch(() => {});
      await proof.press("Enter");
      await hasTheFile(page);
      await loaded;
      await desktop.locator('body[data-home-status="ready"] #desktop').waitFor();
      assert.deepEqual(home.asked.slice(1, 3), [["wrap-keys", phrase], ["unlock", phrase]]);
      assert.equal(await page.evaluate((kept) => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]).includes(kept), phrase), false, "nothing keeps it");
      assert.deepEqual(errors, []);
    });
  }

  test("the offered words come evenly from the browser's random source", CASE, async (t) => {
    const { page } = await openDoor(t, browser);
    const drawn = await page.evaluate(async () => {
      const { readyPassphrase } = await import("./home-passphrase-words.js");
      const real = crypto.getRandomValues.bind(crypto), draw = (number) => {
        crypto.getRandomValues = (into) => into.fill(number);
        return readyPassphrase().split("-");
      };
      const every = Array.from({ length: 2048 }, (_, number) => draw(number)[0]);
      const over = draw(2048 * 31 + 5);
      crypto.getRandomValues = real;
      return { every, over, two: [readyPassphrase(), readyPassphrase()] };
    });
    assert.equal(new Set(drawn.every).size, 2048, "each number gives a word of its own");
    assert.ok(drawn.every.every((word) => /^[a-z]{3,6}$/.test(word)));
    assert.deepEqual(new Set(drawn.over), new Set([drawn.every[5]]));
    assert.notEqual(drawn.two[0], drawn.two[1]);
  });

  test("without the words the owner writes their own", CASE, async (t) => {
    const { page, home } = await openDoor(t, browser);
    await page.route("**/home-passphrase-words.js", (route) => route.abort());
    const sheet = await signUp(page), field = sheet.getByRole("textbox", { name: "Home passphrase", exact: true });
    await field.and(page.locator(":focus")).waitFor();
    assert.equal(await sheet.getByRole("button", { name: /ready one|my own/ }).isVisible(), false);
    await field.fill(PHRASE);
    const loaded = page.waitForEvent("domcontentloaded");
    loaded.catch(() => {});
    await field.press("Enter");
    await hasTheFile(page);
    await loaded;
    assert.deepEqual(home.asked.slice(1, 3), [["wrap-keys", PHRASE], ["unlock", PHRASE]]);
  });

  test("when Home cannot take it, the owner reads why, can leave, and is asked again next time", CASE, async (t) => {
    const { home, page, desktop } = await openDoor(t, browser, { refuse: { "POST /api/auth/home/wrap-keys": [409, "The wallet did not answer."] } });
    const sheet = await signUp(page);
    await sheet.getByRole("button", { name: "Write my own" }).click();
    const field = sheet.getByRole("textbox", { name: "Home passphrase", exact: true });
    await field.fill(PHRASE);
    await goOn(sheet).click();
    await sheet.getByRole("status").getByText("The wallet did not answer. Without a passphrase you cannot create your Profile or save a kit. Home asks again when you reload.").waitFor();
    assert.equal(await field.inputValue(), PHRASE, "what the owner wrote is still there");
    await sheet.getByRole("button", { name: "Cancel" }).click();
    await desktop.locator('body[data-home-status="ready"] #desktop').waitFor();
    await page.waitForLoadState("networkidle");
    assert.equal(await sheet.isVisible(), false, "the same page asks once");
    assert.equal(home.kek, "none");
    await page.reload();
    await sheet.waitFor();
  });
});
