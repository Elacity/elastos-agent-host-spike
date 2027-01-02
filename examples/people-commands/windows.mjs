#!/usr/bin/env node
// Opens two Homes side by side in browser windows, signed in, with the app of this folder open in both. They stay open
// until you close them. `two_homes.py --show` starts the Homes and calls this. With a folder in TALK_PICTURES it plays a
// video call by itself, takes a picture of each window there and ends.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "../../scripts/product-smoke-browser.mjs";
import { pressIcon, readyDesktop } from "../../scripts/lib/home-place.mjs";

const people = JSON.parse(readFileSync(0, "utf8")); // from the script, which made the two accounts
const pictures = process.env.TALK_PICTURES || "";
const wait = { state: "visible", timeout: 60000 };
const app = (page) => page.locator("section.window .desk-screen").last();
const button = (page, name) => app(page).getByRole("button", { name, exact: true });
const shows = (page, words) => app(page).getByText(words).first().isVisible();

// A screen can be replaced while somebody presses. Then they press again, on the new one.
async function press(page, name, done) {
  for (const end = Date.now() + 90000; Date.now() < end;) {
    if (await done()) return;
    await button(page, name).click({ timeout: 2000 }).catch(() => {});
    await page.waitForTimeout(1500);
  }
  await page.screenshot({ path: join(pictures, "failed.png") });
  throw new Error(`"${name}" did nothing. The app shows: ${await app(page).innerText()}`);
}

async function open(person, left) {
  const { chromium } = requireProductSmokePlaywright();
  const browser = await chromium.launch({
    ...productSmokeLaunchOptions(), headless: Boolean(pictures), args: [`--window-position=${left},40`, "--window-size=760,900"],
  });
  const context = await browser.newContext(pictures ? { viewport: { width: 760, height: 900 } } : { viewport: null });
  const page = await context.newPage();
  const refused = [];
  page.on("response", async (response) => {
    if (!response.ok()) refused.push(`${response.status()} ${new URL(response.url()).pathname} ${await response.text().catch(() => "")}`);
  });
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: person.id, isResidentCredential: true, rpId: "localhost", privateKey: person.key, signCount: person.count,
    userHandle: Buffer.from(person.name).toString("base64"),
  } });
  assert((await page.goto(`${person.home}/home/`)).ok(), `${person.name}'s Home answers`);
  await page.locator("#home-unlock-person").waitFor(wait);
  await page.locator("#home-unlock-person").click();
  await page.waitForFunction(() => document.body.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, { timeout: 60000 });
  const shell = await readyDesktop(page, wait);
  await pressIcon(shell, person.target, wait);
  try {
    const field = app(page).getByRole("textbox", { name: "Contact", exact: true });
    await app(page).getByText("With did:key").or(field).first().waitFor(wait);
    if (await field.isVisible()) {
      await field.fill(person.contact);
      await app(page).getByRole("button", { name: "Send", exact: true }).click();
      await app(page).getByText("With did:key").first().waitFor(wait);
    }
  } catch (error) {
    if (pictures) await page.screenshot({ path: join(pictures, `${person.name}-failed.png`) });
    console.error(`What Home refused in ${person.name}'s window:\n${refused.slice(-8).join("\n")}`);
    throw error;
  }
  return { browser, page, name: person.name };
}

const [ann, bob] = [await open(people[0], 0), await open(people[1], 780)];
console.log("Both Homes are open. An app asks in Inbox before it does something for the first time.");
if (!pictures) {
  await Promise.all([ann, bob].map(({ page }) => page.waitForEvent("close", { timeout: 0 })));
} else {
  const reach = "Let my contacts reach me";
  for (const { page } of [ann, bob]) {
    await press(page, reach, async () => await button(page, reach).count() === 0);
    await app(page).getByRole("combobox", { name: "Page" }).selectOption("calls");
  }
  await press(ann.page, "Video call", () => shows(ann.page, "You call them"));
  await press(bob.page, "Answer", () => shows(bob.page, "In a call"));
  await press(ann.page, "Share my screen", () => shows(ann.page, "They see your screen"));
  for (const [page, sound] of [[ann.page, "660 Hz for 3"], [bob.page, "440 Hz for 3"]]) {
    await app(page).getByText(sound).first().waitFor(wait);
  }
  for (const { page, name } of [ann, bob]) await page.screenshot({ path: join(pictures, `${name}.png`) });
}
await Promise.all([ann.browser.close(), bob.browser.close()]);
