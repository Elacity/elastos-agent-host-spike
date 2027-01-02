import assert from "node:assert/strict";
import test, { after, before, describe } from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { DESK, NEVER, PHONE, PHRASE, RESTARTED, fits, openDoor, words } from "./lib/home-door-fixture.mjs";

// Each case has this limit for itself. One limit for all of them together ended whichever case a busy machine had reached.
const CASE = { timeout: 120_000 };

// The next morning: one calm picture with the person's name and one field. The
// finger comes after the arrow, and both are still needed.
const USED = { ...RESTARTED, locked: false, session: "auth:1", signIns: 1,
  layout: { taskbar: [], desktop: {}, desktopLabels: {}, desktopHidden: [], desktopIconsVisible: true } };
const ready = (desktop) => desktop.locator('body[data-home-status="ready"] #desktop').waitFor();
const greeting = (page) => page.locator("#home-unlock-greeting");
const field = (page) => page.getByRole("textbox", { name: "Home passphrase", exact: true });
const arrow = (page) => page.getByRole("button", { name: "Unlock Home", exact: true });
const at = (time) => new Date(`2026-12-25T${time}:00`);

// Yesterday somebody used Home here. In the night its computer started again.
async function nextDay(t, browser, { time = "08:05", signedIn = false, options = DESK, ...state } = {}) {
  const view = await openDoor(t, browser, { ...USED, ...state }, options);
  await ready(view.desktop);
  await view.page.waitForFunction(() => localStorage.getItem("elastos.home.person/v1") === "Maya");
  // Nobody's page is open in the night. An open one loads itself again when Home is locked behind it.
  const url = view.page.url();
  await view.page.route("**/night", (route) => route.fulfill({ contentType: "text/html", body: "<!doctype html>" }));
  await view.page.goto(new URL("/night", url).href);
  Object.assign(view.home, { locked: true, asked: [], ...(signedIn ? {} : { session: "" }) });
  await view.page.clock.setFixedTime(at(time));
  await view.page.goto(url);
  await field(view.page).and(view.page.locator(":focus")).waitFor();
  return view;
}

describe("Good morning, Maya", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());

  for (const [size, options] of [["computer", DESK], ["phone", PHONE]]) {
    test(`${size}: the name, one field, and one sentence that says why`, CASE, async (t) => {
      const { home, page, desktop, errors } = await nextDay(t, browser, { options });
      assert.equal(await greeting(page).innerText(), "Good morning, Maya");
      assert.equal(await page.locator("#home-unlock-monogram").innerText(), "M");
      const shown = (await page.locator("#home-unlock").innerText()).split("\n").map((line) => line.trim()).filter(Boolean);
      assert.deepEqual(shown.slice(shown.indexOf("Good morning, Maya")).filter((line) => !["Home keys", "Home passphrase", "Unlock Home"].includes(line)),
        ["Good morning, Maya", "Home was restarted, so it asks once.", "Forgot the passphrase?", "Recover", "Not me"]);
      assert.doesNotMatch(await words(page), NEVER);
      const why = page.getByText("Home was restarted, so it asks once.");
      assert.equal(await page.locator("#home-keys").getAttribute("aria-describedby"), await why.getAttribute("id"));
      for (const part of [field(page), arrow(page), page.getByRole("button", { name: "Show the passphrase" }), page.getByRole("button", { name: "Forgot the passphrase?" })]) {
        assert.ok((await fits(page, part)).height >= 44);
      }
      for (const part of [greeting(page), why, page.getByRole("button", { name: "Not me" })]) await fits(page, part);
      await page.keyboard.type(PHRASE);
      assert.deepEqual(home.asked, [], "nothing is sent while somebody types");
      await page.keyboard.press("Enter");
      await ready(desktop);
      // The finger first, then the passphrase. Neither is left out.
      assert.deepEqual(home.asked, [["sign-in"], ["unlock", PHRASE]]);
      assert.deepEqual(errors, []);
    });
  }

  test("a wrong letter needs no second finger", CASE, async (t) => {
    const { home, page, desktop } = await nextDay(t, browser);
    await field(page).fill("seven maple lanternz");
    await arrow(page).click();
    await page.getByText("That is not your passphrase. Look at what you typed and correct it.").waitFor();
    assert.equal(await field(page).inputValue(), "seven maple lanternz");
    assert.equal(await page.getByText("Home was restarted, so it asks once.").isVisible(), false);
    await fits(page, page.getByText("Big and small letters count"));
    await field(page).press("Backspace");
    await page.keyboard.type("s");
    await arrow(page).click();
    await ready(desktop);
    assert.deepEqual(home.asked, [["sign-in"], ["unlock", "seven maple lanternz"], ["unlock", PHRASE]]);
  });

  test("a closed device window keeps the text, and without the finger nothing is opened", CASE, async (t) => {
    const { home, page, desktop } = await nextDay(t, browser);
    await page.evaluate(() => { window.device = "closed"; });
    await field(page).fill(PHRASE);
    await arrow(page).click();
    await page.locator("#home-unlock-face-status").getByText(/^No passkey was used\./).waitFor();
    assert.deepEqual([home.asked, home.locked], [[], true]);
    assert.equal(await field(page).inputValue(), PHRASE);
    await page.evaluate(() => { window.device = ""; });
    await arrow(page).click();
    await ready(desktop);
    assert.deepEqual(home.asked, [["sign-in"], ["unlock", PHRASE]]);
  });

  test("a Home that does not answer keeps the text, and the arrow tries again", CASE, async (t) => {
    const { home, page, desktop } = await nextDay(t, browser, { signedIn: true });
    let stopped = true;
    await page.route("**/api/auth/home/unlock", (route) => stopped ? route.abort("connectionrefused") : route.fallback());
    await field(page).fill(PHRASE);
    await arrow(page).click();
    await page.getByText("Home is not responding. Check that ElastOS is running, then try again.").waitFor();
    assert.equal(await field(page).inputValue(), PHRASE);
    stopped = false;
    await arrow(page).click();
    await ready(desktop);
    assert.deepEqual(home.asked, [["unlock", PHRASE]]);
  });

  test("a Home that opened with a complaint goes on to its desktop", CASE, async (t) => {
    const { home, page, desktop } = await nextDay(t, browser, { signedIn: true });
    home.refuse["POST /api/auth/home/unlock"] = [503, "Home could not open its files for apps. Try again."];
    await field(page).fill(PHRASE);
    home.locked = false;
    await arrow(page).click();
    await ready(desktop);
  });

  test("who signs in with the picture finds the same field, and who is still signed in types only the passphrase", CASE, async (t) => {
    for (const signedIn of [false, true]) {
      const { home, page, desktop } = await nextDay(t, browser, { signedIn });
      if (!signedIn) {
        await page.getByRole("button", { name: "Sign in as Maya" }).click();
        await page.waitForFunction(() => document.body?.dataset.homeAuthority === "signed");
      }
      // Home says so until it has looked whether it is locked. It does not go on saying that a closed Home opens.
      await page.getByText("Opening Home").filter({ visible: true }).first().waitFor({ state: "hidden", timeout: 5_000 });
      await field(page).fill(PHRASE);
      await field(page).press("Enter");
      await ready(desktop);
      assert.deepEqual(home.asked, signedIn ? [["unlock", PHRASE]] : [["sign-in"], ["unlock", PHRASE]]);
    }
  });

  test("the greeting follows the clock", CASE, async (t) => {
    for (const [time, said] of [["05:00", "Good morning"], ["12:00", "Good afternoon"], ["18:30", "Good evening"], ["02:00", "Good evening"]]) {
      const { page } = await nextDay(t, browser, { time });
      assert.equal(await greeting(page).innerText(), `${said}, Maya`);
    }
  });

  test("Home tells nobody a name, and \"Not me\" makes this browser forget it", CASE, async (t) => {
    // Another browser at the same Home knows no name.
    const other = await openDoor(t, browser, RESTARTED);
    await field(other.page).waitFor();
    assert.equal(await greeting(other.page).isVisible(), false);
    assert.equal(await other.page.locator("#home-unlock-monogram").innerText(), "e");
    assert.ok(!(await other.page.content()).includes("Maya"));
    const { page } = await nextDay(t, browser);
    await page.getByRole("button", { name: "Not me" }).click();
    for (let time = 0; time < 2; time += 1) {
      assert.equal(await greeting(page).isVisible(), false);
      assert.ok(!(await page.content()).includes("Maya"));
      assert.equal(await page.evaluate(() => JSON.stringify({ ...localStorage }).includes("Maya")), false);
      await page.reload();
      await field(page).waitFor();
    }
  });

  test("after Lock Screen it does not speak of a restart", CASE, async (t) => {
    const { page, desktop } = await openDoor(t, browser, USED);
    await desktop.getByRole("button", { name: "ElastOS menu" }).click();
    await desktop.getByRole("menuitem", { name: "Lock Screen" }).click();
    await page.getByText("Home was locked, so it asks once.").waitFor();
    await field(page).fill(PHRASE);
    await field(page).press("Enter");
    await ready(desktop);
  });

  test("only the owner opens Home: a guest reads so, and the arrow asks for another finger", CASE, async (t) => {
    const { home, page, desktop } = await nextDay(t, browser, { guest: true });
    await field(page).fill(PHRASE);
    await arrow(page).click();
    await page.getByText("Sign in with the owner passkey.").waitFor();
    assert.equal(home.locked, true);
    home.guest = false;
    await arrow(page).click();
    await ready(desktop);
    assert.deepEqual(home.asked, [["sign-in"], ["unlock", PHRASE], ["sign-in"], ["unlock", PHRASE]]);
  });

  test("Recover takes the field away, and the way back brings it", CASE, async (t) => {
    const { page } = await nextDay(t, browser);
    await field(page).fill(PHRASE);
    await page.getByRole("button", { name: "Recover this Home with your Recovery Kit" }).click();
    await page.getByLabel("Code from the terminal").waitFor();
    assert.equal(await page.locator("#home-keys").evaluate((node) => node.open), false, "recovery can ask its own question");
    await page.getByRole("button", { name: "Back to sign in" }).click();
    await field(page).waitFor();
    assert.equal(await field(page).inputValue(), "");
  });
});
