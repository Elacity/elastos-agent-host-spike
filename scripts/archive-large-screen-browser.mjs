#!/usr/bin/env node
// A person opens an archive from Library in Home's own page and uses Archive on the larger screen, in a real browser at
// desktop and phone size: they look into it, find a file, choose it with the keyboard, and copy it out.
// scripts/v3-acceptance/path-26-archive-on-the-larger-screen.py starts the installed Home, puts the files there, and
// calls this.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { contentOf, fileIn, openFolder, outside, readyDesktop, screensOf, shown } from "./lib/home-place.mjs";

const [base] = process.argv.slice(2);
assert(base, "usage: archive-large-screen-browser.mjs <Home address>");
const { name, id, key, count } = JSON.parse(readFileSync(0, "utf8")); // from the test, which made the account
const sizes = { desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } };
const wait = { timeout: 60000 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

// Each size is a browser of its own, as a phone is: Home puts back the windows of the one that had them.
const told = []; // what Archive's page said to Home, and Home's answers
async function signIn(size, signCount) {
  const context = await browser.newContext({ viewport: size });
  const page = await context.newPage();
  page.on("response", async (response) => {
    if (!response.url().includes("/screen/say?")) return;
    const answer = await response.text().catch(() => "");
    told.push(`${response.request().postData()} ${response.status()} ${answer}`.slice(0, 300));
  });
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: id, isResidentCredential: true, rpId: "localhost", privateKey: key, signCount,
    userHandle: Buffer.from(name).toString("base64"),
  } });
  assert((await page.goto(`${base}/home/`)).ok());
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  const signedIn = page.waitForResponse((r) => r.url().endsWith("/api/auth/passkey/authenticate/complete"), wait);
  await page.locator("#home-unlock-person").click();
  assert((await signedIn).ok(), `${name} can sign in`);
  return { page, shell: await readyDesktop(page, wait) };
}

async function fits(frame, what) {
  const [across] = await outside(frame);
  assert(across <= 1, `${what} does not scroll sideways: ${across}`);
}

async function useArchive({ page, shell }, size, phone) {
  const files = await openFolder(page, shell, "Downloads", wait);
  await fileIn(files, "Trip.zip").dblclick(wait);
  const holder = screensOf(shell, "archive-manager").last();
  await holder.waitFor({ state: "visible", ...wait });
  const frame = await shown(await contentOf(holder, wait), wait);
  const on = (dataId) => frame.locator(`[data-id="${dataId}"]`).first();
  const sees = (words) => frame.getByText(words).first().waitFor({ state: "visible", ...wait });
  await sees(/24 items in this archive/);
  await fits(frame, "Archive");
  // A table on a desktop, and a list on a phone. It says how long it is before its rows come.
  const list = frame.locator('[data-id="items"] .s-rows-view');
  await list.locator(".s-row").filter({ hasText: "plan.txt" }).first().waitFor({ state: "visible", ...wait });
  // With the keyboard alone: find a file, open it, choose it, and copy it out.
  await on("search").locator("input").focus();
  await page.keyboard.type("plan");
  await sees(/1 of 24 items found/);
  const rows = list.locator(".s-row:not(.s-head)");
  for (const end = Date.now() + wait.timeout; ;) {
    const texts = await rows.allTextContents();
    if (texts.length === 1 && texts[0].includes("plan.txt")) break;
    assert(Date.now() < end, `the search shows ${texts}`);
    await page.waitForTimeout(100);
  }
  await list.focus();
  await page.keyboard.press("Home");
  await page.keyboard.press("Enter");
  await sees(`${name} takes the train`);
  await fits(frame, "a file in the archive");
  if (phone) {
    assert.equal(await list.isVisible(), false, "a phone shows one pane at a time");
    await frame.locator(".s-back").press("Enter");
    await list.waitFor({ state: "visible", ...wait });
  }
  // The list of places opens as a dialog of its own, in front of this one.
  const dialog = frame.locator('dialog[data-id="archive.extract"]');
  const extract = on("extract");
  // On a phone it is back a moment after the list.
  await extract.waitFor({ state: "visible", ...wait });
  // Called off, the question copies nothing.
  await extract.press("Enter");
  await dialog.getByText("Extract from Trip.zip").waitFor({ state: "visible", ...wait });
  await fits(frame, "the question before a copy");
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "hidden", ...wait });
  assert.equal(await frame.getByText(/copied to/).count(), 0, "nothing is copied when the person says no");
  await extract.press("Enter");
  await dialog.getByRole("combobox", { name: /Copy to/ }).press("ArrowDown");
  await frame.getByRole("option", { name: "Pictures" }).click();
  await dialog.getByRole("combobox", { name: /Copy to/ }).getByText("Pictures").waitFor({ state: "visible", ...wait });
  await dialog.getByRole("button", { name: "Extract", exact: true }).press("Enter");
  await sees(/1 item copied to Pictures\./);
  const copied = await openFolder(page, shell, "Pictures", wait);
  await fileIn(copied, "day one").waitFor({ state: "visible", ...wait });
  console.log(`PASS Archive at ${size.width}x${size.height}`);
  return frame;
}

let page, shell;
try {
  for (const [at, [kind, size]] of Object.entries(sizes).entries()) {
    ({ page, shell } = await signIn(size, count + at * 100));
    await useArchive({ page, shell }, size, kind === "phone");
    await page.context().close();
  }
} catch (error) {
  const archive = shell && screensOf(shell, "archive-manager").last();
  const shown = await archive?.innerText({ timeout: 5000 }).catch(() => "nothing");
  const keyboard = await archive?.evaluate((node) => {
    let at = node.ownerDocument.activeElement;
    while (at?.shadowRoot?.activeElement) at = at.shadowRoot.activeElement;
    return at?.closest("[data-id]")?.dataset.id;
  }, null, { timeout: 5000 }).catch(() => "?");
  console.error(`the keyboard is on ${keyboard}, and Home heard last: ${told.slice(-5).join(" | ")}`);
  console.error(`Archive's window showed at ${page?.viewportSize()?.width}: ${shown ?? "no window"}`);
  throw error;
} finally {
  await browser.close();
}
