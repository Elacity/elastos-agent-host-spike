#!/usr/bin/env node
// The owner in a real browser on their installed Home: set the passphrase, lock
// Home, unlock it, change the passphrase, sign out and come back. Every step is a click or typed text
// on Home's own page. Path 8 of scripts/v3-acceptance runs this.
import assert from "node:assert/strict";
import { pointerOnTopPageControl, pressTopPageControl } from "./lib/home-top-page-press.mjs";
import { isDrawn, readyDesktop, systemInFront } from "./lib/home-place.mjs";
import { openSection } from "./lib/journey.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base, first] = process.argv.slice(2);
let phrase = first;
assert(base && phrase, "usage: home-keys-installed-browser.mjs <Home URL> <passphrase>");
const { chromium } = requireProductSmokePlaywright();
let browser;
try {
  browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}
const page = await (await browser.newContext({ viewport: { width: 1440, height: 900 } })).newPage();
let step = "start";
const told = [];
page.on("console", (message) => told.push(`${message.type()}: ${message.text()}`));
page.on("response", (answer) => {
  const { pathname } = new URL(answer.url());
  if (pathname.startsWith("/api/auth/") || answer.status() >= 400) told.push(`${answer.status()} ${pathname}`);
});
const wait = { timeout: 60000 };
const keys = page.locator("#home-keys");
const words = keys.locator("p[role=status]");
const main = keys.locator("button:not([type=button])");
// All of its words: "Unlock Home" has these in it, and is the other button.
const lock = main.filter({ hasText: /^Lock Home$/ });
const fields = keys.locator("input[type=password]");
// After a change the page loads again. What that cuts off is asked once more, on the page as it is then.
const steady = async (ask) => {
  for (let tries = 0; ; tries += 1) {
    try {
      return await ask();
    } catch (error) {
      if (tries === 20 || !/context was destroyed|Failed to fetch|Cannot find context|[Ff]rame (was|got) detached|Target page, context or browser has been closed/
        .test(error.message)) throw error;
      await page.waitForLoadState().catch(() => {});
      await new Promise((done) => setTimeout(done, 200));
    }
  }
};
// What Home itself says, asked without a session: the page may not decide this.
const state = () => steady(() =>
  page.evaluate(async () => (await fetch("/api/auth/home/lock-status", { cache: "no-store" })).json()));
const becomes = async (locked, when) => {
  for (let tries = 0; tries < 300; tries += 1) {
    const now = await state();
    // A new Home without a passphrase says that it is not locked either.
    if (now.locked === locked && now.kek_backend === "passphrase-argon2id") return;
    await page.waitForTimeout(200);
  }
  assert.fail(`${when}: Home says ${JSON.stringify(await state())}`);
};
const menu = (item) => steady(async () => {
  const shell = await readyDesktop(page, wait);
  const list = shell.locator('[data-panel="home-menu"]');
  if (!await list.isVisible()) {
    // Right after a sheet of the top page has gone, the browser still sends a press to the page above the desktop.
    const logo = shell.locator('[data-id="bar.home"]');
    await pointerOnTopPageControl(logo, wait);
    await logo.click();
  }
  await list.locator(`[data-id="${item}"]`).click(wait);
  return shell;
});
// An open Home greets the person and then loads its page again. What is pressed before that is gone with the old page.
const markPage = () => page.evaluate(() => { window.pageBefore = true; });
const loadedAgain = () => steady(() => page.waitForFunction(() => document.body && !window.pageBefore, null, wait));
const card = async () => {
  await keys.waitFor({ state: "visible", ...wait });
  await main.filter({ hasText: "Unlock Home" }).waitFor(wait);
};
const mistype = async () => {
  await card();
  await fields.first().fill("not the passphrase");
  await main.click();
  await page.waitForFunction(() => {
    const said = document.querySelector("#home-keys p[role=status]")?.textContent || "";
    return said && !said.startsWith("Home is locked");
  }, null, wait);
  const refusal = await words.innerText();
  assert.equal((await state()).locked, true, "a wrong passphrase opened Home");
  return refusal;
};
const unlock = async () => {
  await card();
  await markPage();
  await fields.first().fill(phrase);
  await main.click();
  // Home takes four tries in a minute, and the card says how long to wait. This test is faster than a person.
  const limit = await steady(async () => (await page.waitForFunction(() => {
    const dialog = document.querySelector("#home-keys");
    const said = dialog?.querySelector("p[role=status]")?.textContent || "";
    if (dialog && !dialog.open) return { said: "" };
    return said.startsWith("Too many Home unlock attempts.") ? { said } : null;
  }, null, wait)).jsonValue());
  if (limit.said) {
    const seconds = Number(limit.said.match(/Try again in (\d+) seconds\.$/)[1]);
    assert(seconds <= 300, limit.said);
    await page.waitForTimeout((seconds + 1) * 1000);
    await fields.first().fill(phrase);
    await main.click();
  }
  await becomes(false, "after the passphrase");
  await loadedAgain();
  await keys.waitFor({ state: "hidden", ...wait });
};

try {
  step = "create the passkey";
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  assert((await page.goto(`${base}/home/`)).ok(), "Home answers");
  await page.locator("#home-unlock-name").fill("Olga", wait);
  await page.locator("#home-unlock-primary").click();

  step = "set the passphrase";
  await keys.waitFor({ state: "visible", ...wait });
  await main.filter({ hasText: "Save the kit and open Home" }).waitFor(wait);
  await keys.getByRole("button", { name: "Write my own" }).click();
  // Hidden text is typed twice.
  await keys.getByRole("button", { name: "Show the passphrase", pressed: true }).click();
  await fields.nth(0).fill(phrase);
  await fields.nth(1).fill(`${phrase}!`);
  await main.click();
  assert.equal(await words.innerText(), "The two passphrases differ. Type them again.");
  assert.equal((await state()).kek_backend, "none", "a mistyped passphrase was taken");
  await fields.nth(0).fill(phrase);
  await fields.nth(1).fill(phrase);
  const kit = page.waitForEvent("download", wait);
  await main.click();
  assert.match((await kit).suggestedFilename(), /^Home Recovery Kit \d{1,2} [A-Z][a-z]+ \d{4}\.json$/);
  await markPage();
  await keys.getByRole("button", { name: "I have the file", exact: true }).click(wait);
  await becomes(false, "after the passphrase was set");
  await loadedAgain();
  await keys.waitFor({ state: "hidden", ...wait });

  step = "lock Home from its menu";
  await menu("home.keys");
  await lock.waitFor(wait);
  assert.equal((await state()).locked, false, "Home was locked before anybody pressed Lock Home");
  await markPage();
  await lock.click();
  await becomes(true, "after Lock Home");
  await loadedAgain();

  step = "unlock Home";
  const refusal = await mistype();
  assert.equal(refusal, "That is not your passphrase. Look at what you typed and correct it.");
  await unlock();

  step = "change the passphrase in System";
  const desktop = await menu("home.settings");
  const system = await systemInFront(desktop, wait);
  assert(isDrawn(system), "Home does not draw System as an app");
  // For this step the app opens Home's own card, which has the button.
  await openSection(system, "Security", wait);
  await system.getByRole("button", { name: "Lock Home or change the passphrase", exact: true }).click(wait);
  await keys.waitFor({ state: "visible", ...wait });
  await keys.getByRole("button", { name: "Change passphrase", exact: true }).click(wait);
  const sheet = page.locator("#home-passphrase");
  await sheet.waitFor({ state: "visible", ...wait });
  for (const [field, text] of [["now", phrase], ["new", `${phrase} again`], ["again", `${phrase} again`]]) {
    await sheet.locator(`#pass-${field}`).fill(text);
  }
  await page.keyboard.press("Enter");
  // It counts with the tries at the lock, and says how long to wait.
  const pause = await (await page.waitForFunction(() => {
    const said = document.querySelector("#pass-said").textContent;
    if (document.querySelector("#pass-title").textContent === "Your new passphrase is set") return { said: "" };
    return said.startsWith("Too many Home unlock attempts.") ? { said } : null;
  }, null, wait)).jsonValue();
  if (pause.said) {
    await page.waitForTimeout((Number(pause.said.match(/Try again in (\d+) seconds\.$/)[1]) + 1) * 1000);
    await page.keyboard.press("Enter");
  }
  await sheet.getByRole("heading", { name: "Your new passphrase is set", exact: true }).waitFor(wait);
  assert.equal((await state()).locked, false, "the change locked Home");
  await sheet.getByRole("button", { name: "Done", exact: true }).click();
  // The card that led here comes back.
  await keys.getByRole("button", { name: "Cancel", exact: true }).click(wait);
  await keys.waitFor({ state: "hidden", ...wait });
  phrase = `${phrase} again`;

  step = "sign out";
  await menu("home.leave");
  // System is still open, so Home asks first. Nobody is signed out before the answer.
  const leave = page.getByRole("dialog", { name: "Sign Out?" });
  await leave.waitFor({ state: "visible", ...wait });
  assert.equal(await page.evaluate(() => document.body.dataset.homeAuthority), "signed", "Home signed out before the answer");
  await pressTopPageControl(leave.getByRole("button", { name: "Sign Out", exact: true }), wait);
  await page.waitForFunction(() => document.body && document.body.dataset.homeAuthority !== "signed", null, wait);
  // Nobody is signed in any more, so Home closes its keys by itself.
  await becomes(true, "after the last person signed out");

  step = "sign in again";
  // A Home that knows its people shows a clock with the person's own button.
  await page.locator("#home-unlock-person").click(wait);
  await unlock();

  step = "lock the screen from the menu";
  await menu("home.lock");
  // System was open and comes back with its person. Then Home asks first here as well.
  const asks = page.getByRole("dialog", { name: "Lock Screen?" }), again = main.filter({ hasText: /^Unlock Home$/ });
  await again.or(asks).first().waitFor({ state: "visible", ...wait });
  if (await asks.isVisible()) {
    assert.equal((await state()).locked, false, "Home was locked before the answer");
    await pressTopPageControl(asks.getByRole("button", { name: "Lock Screen", exact: true }), wait);
  }
  await becomes(true, "after Lock Screen");
  await card();
  console.log("sets the passphrase, locks Home, is refused with a wrong passphrase, unlocks it, changes the passphrase, signs out, which locks "
    + "Home, comes back and locks the screen");
} catch (error) {
  const shown = await page.evaluate(() => document.querySelector("#home-keys")?.innerText).catch(() => "");
  // What the person has in front of them in System, when it is open.
  const said = (await page.locator('section.window[data-target="system"]').last().innerText({ timeout: 2000 }).catch(() => ""))
    .replace(/\s+/g, " ").slice(0, 700);
  console.error(`at "${step}": ${error.stack || error}\nthe passphrase card says: ${shown}\nSystem says: ${said}\n${told.slice(-25).join("\n")}`);
  const folder = process.env.SMOKE_SCREENSHOTS;
  if (folder) await page.screenshot({ path: `${folder}/home-keys-stopped.png` }).catch(() => {});
  process.exitCode = 1;
} finally {
  await browser.close();
}
