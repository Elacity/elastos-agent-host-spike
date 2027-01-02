#!/usr/bin/env node
// A person uses People in Home's own page, in a real browser: from the icon to a contact request in Inbox, or from the
// icon to their own ID on the clipboard and to Chat with a contact.
// scripts/v3-acceptance/path-17-people.py starts the installed Homes and calls this.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { copyProfileId } from "./lib/journey.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { openScreen, readyDesktop } from "./lib/home-place.mjs";

const [base, what, other] = process.argv.slice(2);
assert(base && ["accept", "write"].includes(what) && other, "usage: people-installed-browser.mjs <Home address> accept|write <the other person's name>");
const shots = process.env.SMOKE_SCREENSHOTS || "";
const { name, id, key, count } = JSON.parse(readFileSync(0, "utf8")); // from the test, which made the account
const wait = { state: "visible", timeout: 60000 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

let step = "sign in";
const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await context.newPage();
const button = (label) => screen.getByRole("button", { name: label, exact: typeof label === "string" });
const contact = () => screen.getByRole("listbox", { name: "Contacts" }).getByRole("option", { name: new RegExp(`^${other}\\b`) });
let screen;

const desktop = () => readyDesktop(page, wait);

async function openPeople(shell) {
  // Home brings back the windows that were open, so there may be one already. Its icon would put that away.
  screen = await openScreen(shell, "people", { wait });
  // Another window can stand over the tabs. Whoever is there already presses nothing.
  const tab = screen.getByRole("tab", { name: /^People/ });
  if (await tab.getAttribute("aria-selected", wait) !== "true") await tab.click(wait);
  // The app goes on where the person left it: on a phone one contact has the whole window.
  const [contacts, back] = [screen.getByRole("heading", { name: /^Contacts \(/ }), button("Contacts")];
  await contacts.or(back).first().waitFor(wait);
  if (await back.isVisible()) await back.click(wait);
  await contacts.waitFor(wait);
  const { scrollWidth, innerWidth } = await screen.fit();
  assert(scrollWidth - innerWidth <= 1, `the screen does not scroll sideways: ${scrollWidth - innerWidth}`);
}

async function refusedName() {
  const field = screen.getByRole("textbox", { name: "Your name", exact: true });
  const original = await field.inputValue(wait);
  const long = "x".repeat(200);
  await field.fill(long, wait);
  await button("Save").click(wait);
  await screen.getByRole("alert").filter({ hasText: /^Choose another name/ }).waitFor(wait);
  assert.equal(await field.inputValue(wait), long, "the refused name was lost");
  await field.fill(original, wait);
  await button("Save").click(wait);
  await screen.getByRole("status").filter({ hasText: /^Profile saved\.$/ }).waitFor(wait);
  assert.equal(await field.inputValue(wait), original, "the refused name came back");
}

try {
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: id, isResidentCredential: true, rpId: "localhost", privateKey: key, signCount: count,
    userHandle: Buffer.from(name).toString("base64"),
  } });
  assert((await page.goto(`${base}/home/`)).ok(), "Home answers");
  await page.locator("#home-unlock-person").waitFor(wait);
  await page.locator("#home-unlock-person").click();
  const shell = await desktop();

  step = "open People by its icon";
  await openPeople(shell);
  if (what === "accept") {
    step = "open Inbox from People";
    await screen.getByText(`${other} wants to be your contact.`).waitFor(wait);
    await button("Answer in Inbox").click();
    const inbox = await openScreen(shell, "inbox", { press: false, wait });
    step = "accept the request in Inbox";
    const title = `${other} wants to add you`;
    const request = inbox.getByText(title, { exact: true }).filter({ visible: true }).first();
    await request.waitFor(wait);
    const add = { name: `Add ${other.split(" ")[0]}`, exact: true };
    const accept = inbox.getByRole("button", add).filter({ visible: true }).first();
    if (!await accept.isVisible()) await request.click();
    await accept.waitFor(wait);
    // Inbox gives the reader 700 ms before it takes a press on a new card.
    await page.waitForTimeout(700);
    await accept.click();
    const question = inbox.getByRole("dialog");
    await question.getByText(title).first().waitFor(wait);
    // Home's question takes no yes in its first half second, so that no press meets it by chance.
    await page.waitForTimeout(700);
    await question.getByRole("button", add).click();
    await question.waitFor({ state: "hidden", timeout: 60000 });
    step = "see the new contact in People";
    await openPeople(shell);
    await contact().waitFor(wait);
  } else {
    step = "copy the own ID";
    await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: base });
    await copyProfileId(page, screen, () => screen.getByText("Give it to somebody who wants to add you.").waitFor(wait));
    step = "see the new number in the open Profile";
    const number = screen.locator('[data-id="me.number.is"]');
    assert.equal(await number.count(), 0);
    console.log("Profile open");
    await number.waitFor(wait);
    console.log("Profile number", await number.innerText());
    step = "correct a refused name in the same field";
    await refusedName();
    step = "use People on a phone";
    await page.setViewportSize({ width: 390, height: 844 });
    await page.reload();
    await openPeople(await desktop());
    await contact().click();
    await screen.locator('[data-id="person.chat"]').waitFor(wait);
    await page.locator('section.window[data-target="people"] [data-action="close"]').click(wait);
    await page.locator('section.window[data-target="people"]').waitFor({ state: "hidden", timeout: 60000 });
    step = "write to a contact";
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.reload();
    await openPeople(await desktop());
    await contact().click();
    await screen.locator('[data-id="person.chat"]').click();
    const chat = await openScreen(await desktop(), "chat-room", { press: false, wait });
    await chat.getByRole("heading", { name: other, exact: true }).waitFor(wait);
    await chat.getByRole("status").filter({ hasText: /^Direct message$/ }).waitFor(wait);
    await chat.getByRole("textbox", { name: "Message", exact: true }).waitFor(wait);
  }
  console.log(`PASS ${name} ${what}`);
} catch (error) {
  if (shots) await page.screenshot({ path: `${shots}/people-installed-${what}.png` }).catch(() => {});
  const seen = await page.evaluate(() => document.body.innerText.trim().slice(0, 600)).catch(() => "");
  console.error(`${step}: ${error.message}. The page shows: ${JSON.stringify(seen)}`);
  process.exitCode = 1;
} finally {
  await browser.close();
}
